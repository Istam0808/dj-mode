//! Clean voices: found by the optional network (see [`crate::neural`]), one
//! track at a time, and kept on disk, so the next time a track is split with
//! its voice at once.
//!
//! A voice is a FLAC of 16 bits at the track's own rate, as the stems hold
//! it. It is named after the file, its size and date: a changed file has
//! another name, and the old voice goes when room is needed.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, SystemTime};

use dj_engine::decode::{self, DecodeError};
use dj_engine::encode::{self, Format};
use dj_engine::stems::Job;
use dj_engine::vocal::{self, MAX_SECS};
use dj_engine::{meta, Track};
use serde::Serialize;

use crate::cache;

/// Part of every voice's name. Bump when [`dj_engine::vocal`] makes voices
/// that are better than the ones kept.
const VERSION: u32 = 1;
/// How often one that waits looks whether it is its turn.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// The network's voice of a track, as the stems hold it. `None`: cancelled.
pub type Made = Result<Option<Vec<i16>>, String>;

// ------------------------------------------------------------- on disk --

/// The voice's file for the track file with this [`cache::key`]; `model`
/// names the network.
pub fn name_of(key: &str, model: &str) -> String {
    format!("{:016x}.flac", cache::fnv1a(&[key.as_bytes(), model.as_bytes(), &VERSION.to_le_bytes()]))
}

/// …for the track file `path` as it is now.
fn name(path: &Path, model: &str) -> Option<String> {
    cache::key(path).map(|k| name_of(&k, model))
}

/// The voice kept as `name`, if there is one and it fits `track`. One that
/// does not is deleted.
pub fn read(dir: &Path, name: &str, track: &Track, cancel: &AtomicBool) -> Option<Vec<i16>> {
    let file = dir.join(name);
    if !file.is_file() {
        return None;
    }
    let want = track.frames() * 2;
    let mut out: Vec<i16> = Vec::with_capacity(want);
    let res = decode::stream_file(&file, &|| cancel.load(Relaxed), &mut |rate, sound| {
        if rate != track.sample_rate || out.len() + sound.len() > want {
            return Err(io::Error::other("it is of another track"));
        }
        out.extend(sound.iter().map(|x| (x * 32768.0).round() as i16));
        Ok(())
    });
    match res {
        Ok(_) if out.len() == want => {
            used(&file);
            Some(out)
        }
        Err(DecodeError::Cancelled) => None,
        res => {
            log::warn!("the voice {name} does not fit its track, deleted ({} of {want} samples, {:?})", out.len(), res.err());
            let _ = fs::remove_file(&file);
            None
        }
    }
}

/// The voice is used now: the last to go when room is needed.
fn used(file: &Path) {
    if let Err(e) = fs::File::options().write(true).open(file).and_then(|f| f.set_modified(SystemTime::now())) {
        log::warn!("{}: {e}", file.display());
    }
}

/// Keep `voice` as `name`: there only once it is whole.
pub fn write(dir: &Path, name: &str, voice: &[i16], rate: u32) -> io::Result<()> {
    static N: AtomicUsize = AtomicUsize::new(0);
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}.{}.tmp", N.fetch_add(1, Relaxed)));
    let res = (|| {
        // (The writer's dither moves a sample by one step at most, and the
        // hi-hat takes up the difference: the parts still add up.)
        let mut w = encode::create(&tmp, Format::Flac, 16, rate)?;
        let mut buf = Vec::with_capacity(1 << 16);
        for piece in voice.chunks(1 << 16) {
            buf.clear();
            buf.extend(piece.iter().map(|&v| v as f32 / 32768.0));
            w.write(&buf)?;
        }
        w.finish()?;
        fs::rename(&tmp, dir.join(name))
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Every voice kept: when it was last used, how big it is, and its file.
fn kept(dir: &Path) -> Vec<(SystemTime, u64, PathBuf)> {
    let Ok(files) = fs::read_dir(dir) else { return Vec::new() };
    files
        .flatten()
        .filter_map(|f| {
            let path = f.path();
            let md = f.metadata().ok().filter(|m| m.is_file())?;
            path.extension().is_some_and(|x| x == "flac").then(|| (md.modified().unwrap_or(SystemTime::UNIX_EPOCH), md.len(), path))
        })
        .collect()
}

/// What they take.
pub fn bytes(dir: &Path) -> u64 {
    kept(dir).iter().map(|v| v.1).sum()
}

/// Delete the ones not used for longest until the rest take no more than
/// `limit`; `keep` stays in any case.
pub fn trim(dir: &Path, limit: u64, keep: Option<&str>) {
    let mut all = kept(dir);
    all.sort();
    let mut total: u64 = all.iter().map(|v| v.1).sum();
    for (_, size, path) in all {
        if total <= limit {
            break;
        }
        if keep.is_some_and(|k| path.file_name().is_some_and(|n| n == k)) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => total -= size,
            Err(e) => log::warn!("{}: {e}", path.display()),
        }
    }
}

/// Delete all of them.
pub fn clear(dir: &Path) {
    trim(dir, 0, None);
}

/// At start: what was being written when the app was last closed.
pub fn tidy(dir: &Path) {
    let Ok(files) = fs::read_dir(dir) else { return };
    for path in files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "tmp")) {
        let _ = fs::remove_file(path);
    }
}

// --------------------------------------------------------------- turns --

/// The lock, if it is free (one left by a panic is).
pub(crate) fn free(lock: &Mutex<()>) -> Option<MutexGuard<'_, ()>> {
    match lock.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Whose turn it is: one network runs at a time, for its memory and for the
/// processor's sake. A deck goes before the tracks prepared for later.
#[derive(Default)]
pub struct Voices {
    turn: Mutex<()>,
    /// Decks that wait.
    decks: AtomicUsize,
    batch: Mutex<Batch>,
}

/// The tracks to prepare.
#[derive(Default)]
struct Batch {
    running: bool,
    /// The app closes: no more of them.
    closed: bool,
    queue: VecDeque<String>,
    done: usize,
    total: usize,
    title: String,
    /// What is being made. Not here any more: it was stopped.
    job: Option<Arc<Job>>,
    /// The network is at it.
    turn: bool,
}

/// For the window: "3 of 12 — Title".
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preparing {
    done: usize,
    total: usize,
    title: String,
}

impl Voices {
    fn batch(&self) -> MutexGuard<'_, Batch> {
        self.batch.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait for a deck's turn; `None` if cancelled before.
    pub fn deck_turn(&self, cancel: &AtomicBool) -> Option<MutexGuard<'_, ()>> {
        self.decks.fetch_add(1, Relaxed);
        let turn = loop {
            if cancel.load(Relaxed) {
                break None;
            }
            if let Some(t) = free(&self.turn) {
                break Some(t);
            }
            // The batch gives way, and comes back to its track.
            let batch = self.batch();
            if let Some(job) = batch.job.as_ref().filter(|_| batch.turn) {
                job.cancel.store(true, Relaxed);
            }
            drop(batch);
            thread::sleep(LOOK_EVERY);
        };
        self.decks.fetch_sub(1, Relaxed);
        turn
    }

    /// Nobody is at the network, and nobody will be while this is held.
    pub fn idle(&self) -> Option<MutexGuard<'_, ()>> {
        free(&self.turn)
    }

    /// The batch's turn for `job`; `None` if it was stopped.
    fn batch_turn(&self, job: &Arc<Job>) -> Option<MutexGuard<'_, ()>> {
        loop {
            if self.decks.load(Relaxed) == 0 {
                if let Some(t) = free(&self.turn) {
                    let mut b = self.batch();
                    b.turn = b.is(job);
                    return b.turn.then_some(t);
                }
            }
            if !self.batch().is(job) {
                return None;
            }
            thread::sleep(LOOK_EVERY);
        }
    }

    /// How the batch stands; `None`: there is none.
    pub fn preparing(&self) -> Option<Preparing> {
        let b = self.batch();
        (b.running && b.total > 0).then(|| Preparing { done: b.done, total: b.total, title: b.title.clone() })
    }

    /// More tracks to prepare. True: nobody is at it, so [`Shop::prepare`]
    /// has to be started.
    pub fn add(&self, paths: Vec<String>) -> bool {
        let mut b = self.batch();
        if b.closed {
            return false;
        }
        let mut waiting: HashSet<String> = b.queue.iter().cloned().collect();
        for p in paths {
            if waiting.insert(p.clone()) {
                b.queue.push_back(p);
                b.total += 1;
            }
        }
        !b.queue.is_empty() && !std::mem::replace(&mut b.running, true)
    }

    /// No more of the batch.
    pub fn stop(&self) {
        let mut b = self.batch();
        b.queue.clear();
        (b.done, b.total) = (0, 0);
        if let Some(job) = b.job.take() {
            job.cancel.store(true, Relaxed);
        }
    }

    /// …ever.
    pub fn close(&self) {
        self.batch().closed = true;
        self.stop();
    }

    pub fn closed(&self) -> bool {
        self.batch().closed
    }

    /// The batch's thread is gone.
    pub fn over(&self) {
        let mut b = self.batch();
        *b = Batch { closed: b.closed, ..Batch::default() };
    }

    /// The next one. `None`: that was all, and the batch is over.
    fn next(&self, title: &dyn Fn(&str) -> String) -> Option<(String, Arc<Job>)> {
        let path = {
            let mut b = self.batch();
            let Some(p) = b.queue.pop_front() else {
                *b = Batch { closed: b.closed, ..Batch::default() };
                return None;
            };
            p
        };
        let title = title(&path);
        let job = Arc::new(Job::default());
        let mut b = self.batch();
        if b.total > 0 {
            (b.title, b.job) = (title, Some(job.clone()));
        } else {
            // Stopped in between: this one is not wanted either.
            job.cancel.store(true, Relaxed);
        }
        Some((path, job))
    }

    /// Another go at the same track, after a deck went first.
    fn again(&self, old: &Arc<Job>) -> Option<Arc<Job>> {
        let mut b = self.batch();
        if !b.is(old) {
            return None;
        }
        let job = Arc::new(Job::default());
        (b.job, b.turn) = (Some(job.clone()), false);
        Some(job)
    }

    /// Done with a track, whatever came of it.
    fn finished(&self, job: &Arc<Job>) {
        let mut b = self.batch();
        if b.is(job) {
            (b.job, b.turn) = (None, false);
            b.done += 1;
        }
    }
}

impl Batch {
    fn is(&self, job: &Arc<Job>) -> bool {
        self.job.as_ref().is_some_and(|j| Arc::ptr_eq(j, job))
    }
}

// ---------------------------------------------------------- making them --

/// What making voices needs of the app (tests bring their own).
pub struct Shop<'a> {
    pub voices: &'a Voices,
    /// Where they are kept.
    pub dir: &'a Path,
    /// Names the network (see [`name`]).
    pub model: &'a str,
    /// Bytes they may take.
    pub limit: &'a (dyn Fn() -> u64 + Sync),
    /// The network is there and wanted.
    pub on: &'a (dyn Fn() -> bool + Sync),
    pub network: &'a (dyn Fn(&Track, &Job) -> Made + Sync),
    /// The voices on disk, or the batch, changed.
    pub news: &'a (dyn Fn() + Sync),
}

/// How a batch ended.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Files that could not be read.
    pub failed: usize,
    /// Tracks longer than the network takes.
    pub long: usize,
    /// It ended early: the next voice would push out the first ones.
    pub full: bool,
    /// …the disk does not take them.
    pub unwritten: bool,
}

/// What became of a track of the batch.
#[derive(Debug, PartialEq)]
enum Did {
    /// Its voice is on disk, so many bytes.
    Kept(u64),
    /// Longer than the network takes.
    Long,
    /// It cannot be read.
    Failed,
    /// Its voice cannot be written.
    Unwritten,
    /// The batch was stopped, or the network does not work.
    Stopped,
}

impl Shop<'_> {
    /// Keep a voice, and no more of them than there is room for. (A deck
    /// that has it already does not care whether this works.)
    pub fn keep(&self, name: &str, voice: &[i16], rate: u32) {
        if let Err(e) = write(self.dir, name, voice, rate) {
            log::warn!("the voice {name} is not kept: {e}");
        }
        trim(self.dir, (self.limit)(), Some(name));
        (self.news)();
    }

    /// Make the voices of the batch, till there are no more.
    pub fn prepare(&self, title: &dyn Fn(&str) -> String) -> Outcome {
        let (mut out, mut bytes) = (Outcome::default(), 0);
        while let Some((path, job)) = self.voices.next(title) {
            (self.news)();
            let did = self.one(Path::new(&path), job);
            log::info!("the voice of {path}: {did:?}");
            match did {
                Did::Kept(size) => {
                    bytes += size;
                    // (Older ones go first. After them it is the turn of
                    // those just made.)
                    out.full = bytes + size > (self.limit)() && self.voices.preparing().is_some_and(|p| p.done < p.total);
                }
                Did::Failed => out.failed += 1,
                Did::Unwritten => out.unwritten = true,
                Did::Long => out.long += 1,
                Did::Stopped => {}
            }
            if out.full || out.unwritten || !(self.on)() {
                self.voices.stop();
            }
            (self.news)();
        }
        (self.news)();
        out
    }

    fn one(&self, path: &Path, mut job: Arc<Job>) -> Did {
        let did = self.make(path, &mut job);
        self.voices.finished(&job);
        did
    }

    fn make(&self, path: &Path, job: &mut Arc<Job>) -> Did {
        if !(self.on)() {
            return Did::Stopped;
        }
        let Some(name) = name(path, self.model) else { return Did::Failed };
        let file = self.dir.join(&name);
        let there = || fs::metadata(&file).ok().filter(|m| m.is_file()).map(|m| m.len());
        if let Some(size) = there() {
            used(&file);
            return Did::Kept(size);
        }
        let track = match sound(path, &job.cancel) {
            Ok(Some(t)) => t,
            Ok(None) => return Did::Long,
            Err(DecodeError::Cancelled) => return Did::Stopped,
            Err(e) => {
                log::warn!("{}: {e}", path.display());
                return Did::Failed;
            }
        };
        loop {
            let Some(turn) = self.voices.batch_turn(job) else { return Did::Stopped };
            if let Some(size) = there() {
                return Did::Kept(size); // made for a deck meanwhile
            }
            if !(self.on)() {
                return Did::Stopped;
            }
            match (self.network)(&track, job) {
                // (If the file was replaced meanwhile, this is not its voice.)
                Ok(Some(v)) if self::name(path, self.model).as_ref() == Some(&name) => {
                    self.keep(&name, &v, track.sample_rate);
                    return there().map_or(Did::Unwritten, Did::Kept);
                }
                Ok(Some(_)) => return Did::Failed,
                Ok(None) => {}
                Err(_) => return Did::Stopped,
            }
            drop(turn);
            match self.voices.again(job) {
                Some(j) => *job = j,
                None => return Did::Stopped,
            }
        }
    }
}

/// The sound of a file for the network; `None` if it is too long for it.
fn sound(path: &Path, cancel: &AtomicBool) -> Result<Option<Track>, DecodeError> {
    let said = meta::read_meta(path).duration;
    if said > MAX_SECS {
        return Ok(None);
    }
    let (mut rate, mut out, mut long) = (0, Vec::new(), false);
    let res = decode::stream_file(path, &|| cancel.load(Relaxed), &mut |r, s| {
        let first = rate == 0;
        let expected = if first { (said.max(0.0) * r as f64) as usize } else { 0 };
        // (The length is the file's word: a set of many hours that does not
        // say so must not fill the memory.)
        long = !vocal::takes(expected.max((out.len() + s.len()) / 2), r);
        if long {
            return Err(io::Error::other("too long"));
        }
        if first {
            rate = r;
            out.reserve(expected * 2 + (1 << 16));
        }
        out.extend_from_slice(s);
        Ok(())
    });
    match res {
        _ if long => Ok(None),
        Ok(_) => Ok(Some(Track::new(rate, out))),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-voices-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn quiet(rate: u32, frames: usize) -> Track {
        Track::new(rate, vec![0.0; frames * 2])
    }

    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_voice_is_kept_and_comes_back() {
        let dir = folder("kept").join("stems");
        let mut voice: Vec<i16> = (0..30_000).map(|i| ((i as f32 * 0.013).sin() * 20_000.0) as i16).collect();
        voice[..4].copy_from_slice(&[i16::MAX, i16::MIN, 0, -1]);
        let track = quiet(48000, 15_000);
        assert_eq!(read(&dir, "a.flac", &track, &GO), None);
        write(&dir, "a.flac", &voice, 48000).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let back = read(&dir, "a.flac", &track, &GO).unwrap();
        assert!(back.len() == voice.len() && back.iter().zip(&voice).all(|(a, b)| (*a as i32 - *b as i32).abs() <= 1));
        // It counts as used now, so it is the last to go.
        let aged = || fs::File::options().write(true).open(dir.join("a.flac")).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        aged();
        assert!(read(&dir, "a.flac", &track, &GO).is_some() && kept(&dir)[0].0 > SystemTime::UNIX_EPOCH);
        // Cancelled, it is still there.
        write(&dir, "long.flac", &vec![9; 2_000_000], 48000).unwrap();
        assert_eq!(read(&dir, "long.flac", &quiet(48000, 1_000_000), &AtomicBool::new(true)), None);
        assert!(read(&dir, "long.flac", &quiet(48000, 1_000_000), &GO).is_some());
        fs::remove_file(dir.join("long.flac")).unwrap();
        // It is not taken for another track's, by its rate or its length.
        for other in [quiet(44100, 15_000), quiet(48000, 14_999), quiet(48000, 15_001)] {
            write(&dir, "a.flac", &voice, 48000).unwrap();
            assert_eq!(read(&dir, "a.flac", &other, &GO), None);
            assert!(!dir.join("a.flac").exists(), "of no use to anyone");
        }
        // Half a file.
        write(&dir, "a.flac", &voice, 48000).unwrap();
        let whole = fs::read(dir.join("a.flac")).unwrap();
        fs::write(dir.join("a.flac"), &whole[..whole.len() / 2]).unwrap();
        assert_eq!(read(&dir, "a.flac", &track, &GO), None);
        assert!(!dir.join("a.flac").exists());
        // What was being written when the app was closed.
        fs::write(dir.join("b.flac.0.tmp"), b"half").unwrap();
        write(&dir, "c.flac", &voice, 48000).unwrap();
        tidy(&dir);
        assert_eq!((fs::read_dir(&dir).unwrap().count(), dir.join("c.flac").exists()), (1, true));
        fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    #[test]
    fn its_name_is_the_files_as_it_is_now() {
        let dir = folder("name");
        let f = dir.join("a.mp3");
        assert_eq!(name(&f, "m"), None);
        fs::write(&f, b"one").unwrap();
        let first = name(&f, "m").unwrap();
        assert!(first.len() == 21 && first.ends_with(".flac"));
        assert_eq!(name(&f, "m").as_ref(), Some(&first));
        assert_ne!(name(&f, "another network").as_ref(), Some(&first));
        fs::write(&f, b"three").unwrap();
        assert_ne!(name(&f, "m"), Some(first));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_ones_not_used_for_longest_go_first() {
        let dir = folder("trim");
        let put = |n: &str, bytes: usize, age: u64| {
            fs::write(dir.join(n), vec![0; bytes]).unwrap();
            fs::File::options().write(true).open(dir.join(n)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        };
        let left = || {
            let mut v: Vec<String> = kept(&dir).into_iter().map(|k| k.2.file_name().unwrap().to_string_lossy().into_owned()).collect();
            v.sort();
            v.join(" ")
        };
        for (n, age) in [("a.flac", 40), ("b.flac", 30), ("c.flac", 20), ("d.flac", 10)] {
            put(n, 100, age);
        }
        put("notes.txt", 5000, 90);
        assert_eq!(bytes(&dir), 400);
        trim(&dir, 400, None);
        assert_eq!(left(), "a.flac b.flac c.flac d.flac");
        used(&dir.join("a.flac"));
        trim(&dir, 250, None);
        assert_eq!(left(), "a.flac d.flac");
        // The one just made stays, even if it is over the limit by itself.
        trim(&dir, 50, Some("d.flac"));
        assert_eq!(left(), "d.flac");
        clear(&dir);
        assert!(left().is_empty() && dir.join("notes.txt").exists(), "only voices");
        assert_eq!(bytes(&dir.join("nowhere")), 0);
        fs::remove_dir_all(&dir).ok();
    }

    // ------------------------------------------------------- the batch --

    /// A track file of so many seconds.
    fn song(dir: &Path, name: &str, secs: usize) -> String {
        let p = dir.join(name);
        let mut w = encode::create(&p, Format::Flac, 16, 8000).unwrap();
        for _ in 0..secs {
            w.write(&[0.0; 16_000]).unwrap();
        }
        w.finish().unwrap();
        p.to_string_lossy().into_owned()
    }

    fn voice_of(t: &Track, _: &Job) -> Made {
        Ok(Some(vec![7; t.frames() * 2]))
    }

    struct Room {
        dir: PathBuf,
        voices: Voices,
        on: AtomicBool,
        limit: u64,
        /// What the window heard of the batch.
        heard: Mutex<Vec<Option<Preparing>>>,
    }

    impl Room {
        fn new(name: &str) -> Room {
            Room { dir: folder(name), voices: Voices::default(), on: AtomicBool::new(true), limit: 1 << 30, heard: Mutex::default() }
        }

        fn run(&self, network: &(dyn Fn(&Track, &Job) -> Made + Sync)) -> Outcome {
            let dir = self.dir.join("stems");
            let shop = Shop {
                voices: &self.voices,
                dir: &dir,
                model: "m",
                limit: &|| self.limit,
                on: &|| self.on.load(Relaxed),
                network,
                news: &|| self.heard.lock().unwrap().push(self.voices.preparing()),
            };
            shop.prepare(&|p| Path::new(p).file_stem().unwrap().to_string_lossy().to_uppercase())
        }

        fn has(&self, path: &str) -> bool {
            name(Path::new(path), "m").is_some_and(|n| self.dir.join("stems").join(n).is_file())
        }
    }

    #[test]
    fn voices_are_made_ahead() {
        let r = Room::new("ahead");
        let [a, b] = ["a.flac", "b.flac"].map(|n| song(&r.dir, n, 1));
        let long = song(&r.dir, "long.flac", MAX_SECS as usize + 1);
        let bad = r.dir.join("bad.mp3").to_string_lossy().into_owned();
        fs::write(&bad, b"no sound here").unwrap();
        let gone = r.dir.join("gone.mp3").to_string_lossy().into_owned();
        let runs = AtomicUsize::new(0);
        let network = |t: &Track, j: &Job| {
            runs.fetch_add(1, Relaxed);
            voice_of(t, j)
        };
        assert!(r.voices.add(vec![a.clone(), long.clone(), bad, gone, a.clone(), b.clone()]));
        assert!(!r.voices.add(vec![b.clone()]), "it is running; and that one is waiting already");
        assert_eq!(r.voices.preparing(), Some(Preparing { done: 0, total: 5, title: String::new() }));
        assert_eq!(r.run(&network), Outcome { failed: 2, long: 1, ..Outcome::default() });
        assert!(r.has(&a) && r.has(&b) && !r.has(&long));
        assert_eq!((runs.load(Relaxed), r.voices.preparing()), (2, None));
        let heard = std::mem::take(&mut *r.heard.lock().unwrap());
        assert_eq!(heard[0], Some(Preparing { done: 0, total: 5, title: "A".into() }));
        assert_eq!(heard.last(), Some(&None));
        assert!(heard.contains(&Some(Preparing { done: 4, total: 5, title: "B".into() })));
        // What is there is not made again.
        assert!(r.voices.add(vec![a, b]));
        assert_eq!((r.run(&network), runs.load(Relaxed)), (Outcome::default(), 2));
        fs::remove_dir_all(&r.dir).ok();
    }

    #[test]
    fn a_batch_ends_when_there_is_no_sense_in_it() {
        let mut r = Room::new("ends");
        let songs = ["a.flac", "b.flac", "c.flac"].map(|n| song(&r.dir, n, 1));
        let left = |r: &Room| songs.iter().filter(|s| r.has(s)).count();
        let add = |r: &Room| assert!(r.voices.add(songs.to_vec()));
        // The network does not work, or is switched off.
        add(&r);
        let broken = |_: &Track, _: &Job| {
            r.on.store(false, Relaxed);
            Err("no".into())
        };
        assert_eq!((r.run(&broken), left(&r)), (Outcome::default(), 0));
        r.on.store(true, Relaxed);
        // Stopped by the DJ.
        add(&r);
        let stopped = |_: &Track, j: &Job| {
            r.voices.stop();
            assert!(j.cancel.load(Relaxed));
            Ok(None)
        };
        assert_eq!((r.run(&stopped), left(&r), r.voices.preparing()), (Outcome::default(), 0, None));
        // The disk does not take them.
        fs::write(r.dir.join("stems"), b"a file in the way").unwrap();
        add(&r);
        assert_eq!(r.run(&voice_of), Outcome { unwritten: true, ..Outcome::default() });
        fs::remove_file(r.dir.join("stems")).unwrap();
        // The third would push out the first.
        add(&r);
        r.run(&voice_of);
        assert_eq!(left(&r), 3);
        r.limit = bytes(&r.dir.join("stems")) / 3 * 2 + 50;
        clear(&r.dir.join("stems"));
        add(&r);
        assert_eq!((r.run(&voice_of), left(&r)), (Outcome { full: true, ..Outcome::default() }, 2));
        // The app closes: no more.
        r.voices.close();
        assert!(!r.voices.add(songs.to_vec()) && r.voices.closed());
        fs::remove_dir_all(&r.dir).ok();
    }

    #[test]
    fn a_deck_goes_first() {
        let r = Room::new("first");
        let a = song(&r.dir, "a.flac", 1);
        let (runs, deck_had_it) = (AtomicUsize::new(0), AtomicBool::new(false));
        let network = |t: &Track, j: &Job| {
            if runs.fetch_add(1, Relaxed) == 0 {
                while !j.cancel.load(Relaxed) {
                    thread::sleep(Duration::from_millis(5));
                }
                return Ok(None);
            }
            assert!(deck_had_it.load(Relaxed), "not before the deck");
            voice_of(t, j)
        };
        assert!(r.voices.add(vec![a.clone()]));
        thread::scope(|s| {
            let batch = s.spawn(|| r.run(&network));
            while runs.load(Relaxed) == 0 {
                thread::sleep(Duration::from_millis(5));
            }
            let turn = r.voices.deck_turn(&AtomicBool::new(false)).unwrap();
            assert!(r.voices.idle().is_none());
            deck_had_it.store(true, Relaxed);
            drop(turn);
            assert_eq!(batch.join().unwrap(), Outcome::default());
        });
        assert!(r.has(&a) && runs.load(Relaxed) == 2);
        // Nobody waits any more; one that is not wanted does not wait.
        let _turn = r.voices.idle().unwrap();
        assert!(r.voices.deck_turn(&AtomicBool::new(true)).is_none());
        assert_eq!(r.voices.decks.load(Relaxed), 0);
        fs::remove_dir_all(&r.dir).ok();
    }

    #[test]
    fn a_file_saved_anew_while_its_voice_is_made() {
        let r = Room::new("anew");
        let a = song(&r.dir, "a.flac", 1);
        let first = r.dir.join("stems").join(name(Path::new(&a), "m").unwrap());
        let network = |t: &Track, j: &Job| {
            song(&r.dir, "a.flac", 2);
            voice_of(t, j)
        };
        assert!(r.voices.add(vec![a.clone()]));
        assert_eq!(r.run(&network), Outcome { failed: 1, ..Outcome::default() });
        assert!(!r.has(&a) && !first.exists(), "it is the voice of neither");
        fs::remove_dir_all(&r.dir).ok();
    }

    /// At a high rate the same minutes take more memory (see
    /// [`vocal::takes`]): known by what the file says of itself.
    #[test]
    fn a_heavy_file_is_not_read_through() {
        let dir = folder("heavy");
        let path = dir.join("a.flac");
        let mut w = encode::create(&path, Format::Flac, 16, 96_000).unwrap();
        w.write(&[0.0; 96_000 * 2]).unwrap();
        w.finish().unwrap();
        let mut bytes = fs::read(&path).unwrap();
        for (secs, fits) in [(359u64, true), (361, false)] {
            // STREAMINFO: 36 bits of frames at the end of these eight.
            let at = 4 + 4 + 10;
            let old = u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap());
            assert_eq!(old >> 44, 96_000);
            bytes[at..at + 8].copy_from_slice(&((old >> 36 << 36) | (secs * 96_000)).to_be_bytes());
            fs::write(&path, &bytes).unwrap();
            assert!((meta::read_meta(&path).duration - secs as f64).abs() < 0.1);
            assert_eq!(sound(&path, &GO).unwrap().is_some(), fits, "{secs} s");
        }
        fs::remove_dir_all(&dir).ok();
    }

    /// The deck reads a file piece by piece as it plays, the batch at once:
    /// a voice made ahead has to be as long as the deck's track.
    #[test]
    fn the_deck_and_the_batch_read_a_file_alike() {
        let dir = folder("alike");
        for (name, format, rate) in [("a.wav", Format::Wav, 44100), ("b.flac", Format::Flac, 48000), ("c.ogg", Format::Ogg, 44100)] {
            let path = dir.join(name);
            let mut w = encode::create(&path, format, 16, rate).unwrap();
            w.write(&(0..200_002).map(|i| (i as f32 * 0.01).sin() * 0.3).collect::<Vec<_>>()).unwrap();
            w.finish().unwrap();
            let loading = decode::open(&path, &|| false).unwrap();
            let deck = loading.track().clone();
            loading.finish(&|| false).unwrap();
            let batch = sound(&path, &AtomicBool::new(false)).unwrap().unwrap();
            assert_eq!((batch.sample_rate, batch.frames()), (deck.sample_rate, deck.frames()), "{name}");
            assert!(batch.as_slice().unwrap() == deck.to_vec(), "{name}");
        }
        fs::remove_dir_all(&dir).ok();
    }
}
