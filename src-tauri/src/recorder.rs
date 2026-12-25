//! Recording the mix: the engine copies the master into a ring buffer, a
//! writer thread turns it into a WAV or FLAC file, and the status thread
//! notes which tracks were heard when, for a .cue sheet and a text
//! tracklist beside the recording.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::encode::{self, Format, Quality};
use dj_engine::meta::TrackMeta;
use dj_engine::{DeckSnapshot, EngineSnapshot, LiveInput, MixerCmd, RecordTap};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{settings, AppState, DeckSlot, UI_DECKS};

type CmdResult<T> = Result<T, String>;

/// Louder than this ends the wait for sound (about −66 dB).
const SOUND: f32 = 0.0005;
/// A track counts as played once heard this long.
const MIN_HEARD_SECS: f64 = 8.0;
/// A channel this far down (fader × crossfader) is not heard.
const HEARD_GAIN: f32 = 0.05;
/// WAV sizes are 32-bit: start a new part before 4 GiB.
const WAV_PART_BYTES: u64 = 4_000_000_000;
const STATUS_EVERY: Duration = Duration::from_millis(250);
/// When splitting per track, the writer holds this much back: a track is
/// known only once heard for a while, and the cut goes where it came in.
const SPLIT_DELAY_SECS: f64 = MIN_HEARD_SECS + 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// What the audience hears.
    #[default]
    Master,
    /// What the DJ hears in the headphones (cue mix).
    Headphones,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordSettings {
    /// Folder for recordings; `None`: Music/DJ Mode.
    pub folder: Option<String>,
    pub format: Format,
    /// 16 or 24, for WAV and FLAC.
    pub bits: u32,
    /// For the compressed formats.
    pub quality: Quality,
    /// Start the file at the first sound, not at the press of REC.
    pub wait_for_sound: bool,
    /// Write a .cue sheet and a .txt tracklist beside the recording.
    pub tracklist: bool,
    pub source: Source,
    /// A new file for every track in the tracklist.
    pub split: bool,
    /// Start recording when music starts playing (the UI does this).
    pub auto_start: bool,
    /// Mix the default input (a microphone) into the recording.
    pub microphone: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        RecordSettings {
            folder: None,
            format: Format::Flac,
            bits: 24,
            quality: Quality::High,
            wait_for_sound: true,
            tracklist: true,
            source: Source::Master,
            split: false,
            auto_start: false,
            microphone: false,
        }
    }
}

// ---------------------------------------------------------- tracklist --

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Seconds into the recording when the track came in.
    pub secs: f64,
    pub artist: String,
    pub title: String,
}

impl Entry {
    /// `Artist — Title`, or what there is of it.
    pub fn name(&self) -> String {
        match (self.artist.is_empty(), self.title.is_empty()) {
            (false, false) => format!("{} — {}", self.artist, self.title),
            (true, _) => self.title.clone(),
            (false, true) => self.artist.clone(),
        }
    }

    /// When it came in: `0:03:05`.
    pub fn clock(&self) -> String {
        let s = self.secs.max(0.0) as u64;
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Watch {
    track_id: u64,
    /// Recording time it has been heard since.
    since: Option<f64>,
    logged: bool,
}

/// What the tracklist needs to know about a deck at one moment.
pub struct DeckNow<'a> {
    pub track_id: u64,
    pub heard: bool,
    pub meta: Option<&'a TrackMeta>,
    /// A file of a scratch bank: an instrument, not a track of the mix.
    pub sample: bool,
}

/// The decks for the tracklist. `heard`: as the audience hears them (in the
/// sandbox, not the rehearsal); `samples`: see `scratch_bank::State::sampled`.
pub fn decks_now<'a>(slots: &'a [DeckSlot], heard: &[DeckSnapshot], samples: &[bool]) -> Vec<DeckNow<'a>> {
    slots
        .iter()
        .zip(heard)
        .zip(samples)
        .map(|((slot, d), &sample)| DeckNow {
            track_id: if d.loaded { d.track_id } else { 0 },
            heard: d.playing && d.out_gain > HEARD_GAIN,
            meta: slot.meta.as_ref().filter(|_| slot.track_id == d.track_id),
            sample,
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Tracklist {
    pub entries: Vec<Entry>,
    watch: [Watch; UI_DECKS],
}

impl Tracklist {
    /// Note the decks at recording time `now`; returns the tracks added.
    pub fn update(&mut self, now: f64, decks: &[DeckNow]) -> Vec<Entry> {
        let mut added = Vec::new();
        for (w, d) in self.watch.iter_mut().zip(decks) {
            if d.sample {
                // The track it is over comes back, and is not a new one.
                w.since = None;
                continue;
            }
            if w.track_id != d.track_id {
                *w = Watch { track_id: d.track_id, ..Watch::default() };
            }
            if d.track_id == 0 || w.logged {
                continue;
            }
            if !d.heard {
                w.since = None;
                continue;
            }
            let since = *w.since.get_or_insert(now);
            if now - since >= MIN_HEARD_SECS {
                w.logged = true;
                let (artist, title) = match d.meta {
                    Some(m) => (m.artist.clone(), if m.title.is_empty() { file_stem(&m.path) } else { m.title.clone() }),
                    None => (String::new(), String::new()),
                };
                let at = self.entries.partition_point(|e| e.secs <= since);
                let e = Entry { secs: since, artist, title };
                self.entries.insert(at, e.clone());
                added.push(e);
            }
        }
        added
    }
}

/// A track's name as part of a file name, safe on both systems.
fn safe_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(60).collect::<String>().trim_end_matches(['.', ' ']).to_string()
}

fn file_stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn cue_text(s: &str) -> String {
    s.replace('"', "'").replace(['\r', '\n'], " ")
}

/// mm:ss:ff, 75 frames a second.
fn cue_time(secs: f64) -> String {
    let f = (secs.max(0.0) * 75.0).round() as u64;
    format!("{:02}:{:02}:{:02}", f / 75 / 60, f / 75 % 60, f % 75)
}

/// A .cue sheet over the recording's parts (`(file name, start seconds)`).
pub fn cue_sheet(title: &str, parts: &[(String, f64)], entries: &[Entry]) -> String {
    let mut out = format!("PERFORMER \"DJ Mode\"\nTITLE \"{}\"\n", cue_text(title));
    let mut n = 0;
    for (k, (file, start)) in parts.iter().enumerate() {
        let end = parts.get(k + 1).map_or(f64::INFINITY, |p| p.1);
        let kind = if file.ends_with(".mp3") { "MP3" } else { "WAVE" };
        out += &format!("FILE \"{}\" {kind}\n", cue_text(file));
        let mut inside: Vec<&Entry> = entries.iter().filter(|e| e.secs >= *start && e.secs < end).collect();
        // Every part starts with a track: the first track, or the one still
        // playing from the part before.
        let carried = entries.iter().rev().find(|e| e.secs < *start);
        let first_at_start = inside.first().is_some_and(|e| e.secs - start < 1.0 / 75.0);
        let lead = if first_at_start || (k == 0 && inside.is_empty()) { None } else if k == 0 { inside.first().copied() } else { carried };
        let mut tracks: Vec<(f64, &Entry)> = Vec::new();
        if let Some(e) = lead {
            tracks.push((*start, e));
            if k == 0 {
                inside.remove(0);
            }
        }
        tracks.extend(inside.into_iter().map(|e| (e.secs, e)));
        for (at, e) in tracks {
            n += 1;
            out += &format!("  TRACK {n:02} AUDIO\n");
            if !e.title.is_empty() {
                out += &format!("    TITLE \"{}\"\n", cue_text(&e.title));
            }
            if !e.artist.is_empty() {
                out += &format!("    PERFORMER \"{}\"\n", cue_text(&e.artist));
            }
            out += &format!("    INDEX 01 {}\n", cue_time(at - start));
        }
    }
    out
}

/// One line per track: `0:00:00  Artist — Title`.
pub fn tracklist_text(entries: &[Entry]) -> String {
    entries.iter().map(|e| format!("{}  {}\n", e.clock(), e.name())).collect()
}

/// Seconds from the mm:ss:ff of a .cue sheet (minutes may pass 99).
fn cue_secs(s: &str) -> Option<f64> {
    let mut parts = s.trim().split(':').map(|p| p.parse::<u32>().ok());
    let (m, s, f) = (parts.next()??, parts.next()??, parts.next()??);
    (parts.next().is_none() && s < 60 && f < 75).then_some(m as f64 * 60.0 + s as f64 + f as f64 / 75.0)
}

/// The tracks of a .cue sheet, as [`cue_sheet`] writes it. `None` for a
/// recording in several files: the times start anew in each.
pub fn parse_cue(text: &str) -> Option<Vec<Entry>> {
    let mut files = 0;
    let mut tracks: Vec<(Option<f64>, Entry)> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let (word, rest) = line.trim().split_once(char::is_whitespace).unwrap_or((line.trim(), ""));
        let rest = rest.trim();
        let text = || rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(rest).to_string();
        match (word.to_ascii_uppercase().as_str(), tracks.last_mut()) {
            ("FILE", _) => files += 1,
            ("TRACK", _) => tracks.push((None, Entry { secs: 0.0, artist: String::new(), title: String::new() })),
            // (Before the first track they are about the whole sheet.)
            ("TITLE", Some((_, e))) => e.title = text(),
            ("PERFORMER", Some((_, e))) => e.artist = text(),
            ("INDEX", Some((at, _))) => {
                if let Some(("01" | "1", time)) = rest.split_once(char::is_whitespace) {
                    *at = cue_secs(time);
                }
            }
            _ => {}
        }
    }
    (files == 1).then(|| tracks.into_iter().filter_map(|(at, e)| Some(Entry { secs: at?, ..e })).collect())
}

// ------------------------------------------------------------ session --

/// One recording, shared by the writer thread and the status thread.
pub struct Session {
    folder: PathBuf,
    stem: String,
    ext: &'static str,
    tracklist_files: bool,
    split: bool,
    /// Cuts asked for by the tracklist: timeline frame and track name.
    splits: Mutex<Vec<(u64, String)>>,
    sample_rate: u32,
    frames: AtomicU64,
    bytes: AtomicU64,
    waiting: AtomicBool,
    dropped_at_start: u64,
    tracklist: Mutex<Tracklist>,
    /// File names of the parts and where each starts (seconds).
    parts: Mutex<Vec<(String, f64)>>,
    error: Mutex<Option<String>>,
    last_status: Mutex<Instant>,
}

impl Session {
    fn new(folder: PathBuf, stem: String, s: &RecordSettings, sample_rate: u32, dropped_at_start: u64) -> Self {
        let ext = s.format.extension();
        let mut session = Session {
            parts: Mutex::new(Vec::new()),
            folder,
            stem,
            ext,
            tracklist_files: s.tracklist,
            split: s.split,
            splits: Mutex::new(Vec::new()),
            sample_rate,
            frames: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            waiting: AtomicBool::new(s.wait_for_sound),
            dropped_at_start,
            tracklist: Mutex::new(Tracklist::default()),
            error: Mutex::new(None),
            last_status: Mutex::new(Instant::now() - STATUS_EVERY),
        };
        let first = session.part_name(0, None);
        session.parts.get_mut().unwrap().push((first, 0.0));
        session
    }

    fn first_file(&self) -> String {
        self.parts.lock().unwrap()[0].0.clone()
    }

    fn secs(&self) -> f64 {
        self.frames.load(Relaxed) as f64 / self.sample_rate as f64
    }

    /// Whether `path` is a file this recording writes.
    pub fn writes(&self, path: &Path) -> bool {
        let Ok(path) = path.canonicalize() else { return false };
        self.parts.lock().unwrap().iter().any(|(name, _)| self.folder.join(name).canonicalize().is_ok_and(|p| p == path))
    }

    /// Name of file `k`: numbered (with the track's name) when splitting
    /// per track; otherwise the stem, then size parts.
    fn part_name(&self, k: usize, track: Option<&str>) -> String {
        let (stem, ext) = (&self.stem, self.ext);
        if self.split {
            match track.map(safe_name).filter(|t| !t.is_empty()) {
                Some(t) => format!("{stem} - {:02} - {t}.{ext}", k + 1),
                None => format!("{stem} - {:02}.{ext}", k + 1),
            }
        } else if k == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} - part {}.{ext}", k + 1)
        }
    }

    fn write_tracklist(&self) {
        if !self.tracklist_files {
            return;
        }
        let entries = self.tracklist.lock().unwrap().entries.clone();
        let parts = self.parts.lock().unwrap().clone();
        let cue = cue_sheet(&self.stem, &parts, &entries);
        let txt = tracklist_text(&entries);
        for (ext, text) in [("cue", cue), ("txt", txt)] {
            if let Err(e) = std::fs::write(self.folder.join(format!("{}.{ext}", self.stem)), text) {
                log::warn!("could not write the tracklist: {e}");
            }
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordStatus {
    recording: bool,
    waiting: bool,
    secs: f64,
    bytes: u64,
    file: String,
    folder: String,
    /// Frames lost because the disk could not keep up.
    dropped: u64,
    tracks: usize,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordStopped {
    file: String,
    folder: String,
    secs: f64,
    bytes: u64,
    /// Files it is in: more than one when split, or past 4 GiB of WAV.
    parts: usize,
    tracks: usize,
    error: Option<String>,
}

pub(crate) fn default_folder(app: &AppHandle) -> CmdResult<PathBuf> {
    let music = app.path().audio_dir().or_else(|_| app.path().home_dir()).map_err(|e| e.to_string())?;
    Ok(music.join("DJ Mode"))
}

pub(crate) fn folder(app: &AppHandle, s: &RecordSettings) -> CmdResult<PathBuf> {
    match &s.folder {
        Some(f) if !f.is_empty() => Ok(PathBuf::from(f)),
        _ => default_folder(app),
    }
}

/// A file name stem that does not clash with anything in `dir`.
pub(crate) fn free_stem(dir: &Path, base: &str, ext: &str) -> String {
    let taken = |stem: &str| ["cue", "txt", ext].iter().any(|e| dir.join(format!("{stem}.{e}")).exists());
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base} ({i})")).find(|s| !taken(s)).unwrap_or_else(|| base.to_string())
}

/// Keep the name to safe characters on both systems.
pub(crate) fn clean_stamp(stamp: &str) -> String {
    stamp.chars().filter(|c| c.is_ascii_digit() || *c == '-' || *c == ' ').take(32).collect::<String>().trim().to_string()
}

struct Output {
    writer: Box<dyn encode::MixWriter>,
    format: Format,
    bits: u32,
    quality: Quality,
    /// Start a new file before one passes this size (WAV only).
    part_bytes: u64,
    /// The microphone, mixed in.
    mic: Option<LiveInput>,
}

/// The files of a recording: writes in order, starting a new file at a
/// track split or before a WAV passes 4 GiB.
struct Files<'a> {
    session: &'a Session,
    writer: Box<dyn encode::MixWriter>,
    format: Format,
    bits: u32,
    quality: Quality,
    part_bytes: u64,
    /// Bytes in the files already closed.
    done_bytes: u64,
    /// Frames written, over all files.
    written: u64,
    /// Where the current file starts.
    part_start: u64,
}

impl Files<'_> {
    /// Write what is pending up to timeline frame `target`, cutting a new
    /// file at every split on the way.
    fn flush(&mut self, pending: &mut VecDeque<f32>, target: u64) -> std::io::Result<()> {
        loop {
            let split = {
                let mut s = self.session.splits.lock().unwrap();
                if s.first().is_some_and(|x| x.0 <= target) {
                    Some(s.remove(0))
                } else {
                    None
                }
            };
            let upto = split.as_ref().map_or(target, |x| x.0.max(self.written));
            let n = ((upto - self.written) as usize * 2).min(pending.len());
            if n > 0 {
                let (a, b) = pending.as_slices();
                let (a, b) = if a.len() >= n { (&a[..n], &b[..0]) } else { (a, &b[..n - a.len()]) };
                self.write(a)?;
                self.write(b)?;
                pending.drain(..n);
            }
            match split {
                // Nothing in this file yet: it becomes the track's file.
                Some(_) if self.written == self.part_start => {}
                Some((_, track)) => self.new_part(Some(&track))?,
                None => return Ok(()),
            }
        }
    }

    fn write(&mut self, data: &[f32]) -> std::io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let frame_bytes = 2 * self.bits as u64 / 8;
        if self.format == Format::Wav && self.writer.bytes() + (data.len() as u64 / 2) * frame_bytes > self.part_bytes {
            self.new_part(None)?;
        }
        self.writer.write(data)?;
        self.written += data.len() as u64 / 2;
        self.session.bytes.store(self.done_bytes + self.writer.bytes(), Relaxed);
        Ok(())
    }

    fn new_part(&mut self, track: Option<&str>) -> std::io::Result<()> {
        let k = self.session.parts.lock().unwrap().len();
        let name = self.session.part_name(k, track);
        self.done_bytes += self.writer.bytes();
        std::mem::replace(&mut self.writer, Box::new(NullWriter)).finish()?;
        self.writer = encode::create_with(&self.session.folder.join(&name), self.format, self.bits, self.quality, self.session.sample_rate)?;
        self.part_start = self.written;
        self.session.parts.lock().unwrap().push((name, self.written as f64 / self.session.sample_rate as f64));
        Ok(())
    }
}

/// Move the master from the tap into files until the engine lets go of it,
/// then close the last file. `stop` asks the engine to stop (after an error).
fn pump(session: &Session, mut tap: RecordTap, out: Output, stop: &dyn Fn() -> bool) {
    let Output { writer, format, bits, quality, part_bytes, mut mic } = out;
    let mut files = Files { session, writer, format, bits, quality, part_bytes, done_bytes: 0, written: 0, part_start: 0 };
    let delay = if session.split { (SPLIT_DELAY_SECS * session.sample_rate as f64) as u64 } else { 0 };
    let mut pending = VecDeque::new();
    let mut buf = Vec::with_capacity(1 << 16);
    let mut failed = false;
    let mut stopped = false;
    let fail = |e: std::io::Error, failed: &mut bool| {
        session.error.lock().unwrap().get_or_insert(format!("Запись остановлена: {e}"));
        *failed = true;
    };
    loop {
        buf.clear();
        if tap.drain(&mut buf, 1 << 16) == 0 {
            if tap.closed() {
                if tap.drain(&mut buf, usize::MAX) == 0 {
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
        }
        if failed {
            // Keep emptying the buffer until the engine lets go.
            stopped = stopped || stop();
            continue;
        }
        // The first sound is the music's; the microphone is mixed in
        // either way, so it never falls behind.
        let sound_at = if session.waiting.load(Relaxed) { buf.iter().position(|x| x.abs() > SOUND) } else { Some(0) };
        if let Some(m) = &mut mic {
            m.mix_into(&mut buf, session.sample_rate, 1.0);
        }
        let data = match sound_at {
            Some(i) => {
                session.waiting.store(false, Relaxed);
                &buf[i & !1..]
            }
            None => continue,
        };
        // The recording's timeline runs on as audio comes in; the files
        // follow `delay` behind.
        let now = session.frames.fetch_add(data.len() as u64 / 2, Relaxed) + data.len() as u64 / 2;
        pending.extend(data.iter().copied());
        if let Err(e) = files.flush(&mut pending, now.saturating_sub(delay)) {
            fail(e, &mut failed);
            stopped = stop();
        }
    }
    if !failed {
        if let Err(e) = files.flush(&mut pending, session.frames.load(Relaxed)) {
            fail(e, &mut failed);
        }
    }
    if let Err(e) = files.writer.finish() {
        session.error.lock().unwrap().get_or_insert(format!("Файл записи не закрылся как следует: {e}"));
    }
}

/// After the last file is closed: the tracklist, and nothing left behind
/// by a recording that never heard a sound.
fn wrap_up(session: &Session) -> RecordStopped {
    session.write_tracklist();
    let stopped = RecordStopped {
        file: session.first_file(),
        folder: session.folder.to_string_lossy().into_owned(),
        secs: session.secs(),
        bytes: session.bytes.load(Relaxed),
        parts: session.parts.lock().unwrap().len(),
        tracks: session.tracklist.lock().unwrap().entries.len(),
        error: session.error.lock().unwrap().clone(),
    };
    // A recording that never heard a sound leaves nothing behind.
    if session.frames.load(Relaxed) == 0 && stopped.error.is_none() {
        for (name, _) in session.parts.lock().unwrap().iter() {
            let _ = std::fs::remove_file(session.folder.join(name));
        }
        for ext in ["cue", "txt"] {
            let _ = std::fs::remove_file(session.folder.join(format!("{}.{ext}", session.stem)));
        }
    }
    stopped
}

fn writer_loop(app: AppHandle, session: Arc<Session>, tap: RecordTap, out: Output) {
    let st = app.state::<AppState>();
    pump(&session, tap, out, &|| st.engine.record_stop());
    let stopped = wrap_up(&session);
    {
        let mut cur = st.recorder.lock().unwrap();
        if cur.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
            *cur = None;
        }
    }
    let _ = app.emit("record-stopped", stopped);
    let _ = app.emit("record-status", idle_status());
}

/// Stands in after a failed part switch, so the loop can wind down.
struct NullWriter;

impl encode::MixWriter for NullWriter {
    fn write(&mut self, _: &[f32]) -> std::io::Result<()> {
        Err(std::io::Error::other("no file"))
    }
    fn bytes(&self) -> u64 {
        0
    }
    fn finish(self: Box<Self>) -> std::io::Result<()> {
        Ok(())
    }
}

fn idle_status() -> RecordStatus {
    RecordStatus { recording: false, waiting: false, secs: 0.0, bytes: 0, file: String::new(), folder: String::new(), dropped: 0, tracks: 0 }
}

/// From the status thread, ~60 times a second: follow the decks for the
/// tracklist and tell the UI how the recording is going.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    let Some(session) = st.recorder.lock().unwrap().clone() else { return };
    let heard = snap.heard();
    let samples = st.scratch_bank.lock().unwrap().sampled(&heard);
    let added = {
        let decks = st.decks.lock().unwrap();
        let now = decks_now(&decks, &heard, &samples);
        let mut tl = session.tracklist.lock().unwrap();
        let added = tl.update(session.secs(), &now);
        // A new file for each new track (not the first, nor one that came
        // in before another already logged).
        if session.split {
            for e in &added {
                if e.secs > 1.0 && tl.entries.last() == Some(e) && tl.entries.len() > 1 {
                    let name = if e.artist.is_empty() { e.title.clone() } else { format!("{} - {}", e.artist, e.title) };
                    let frame = (e.secs * session.sample_rate as f64).round() as u64;
                    session.splits.lock().unwrap().push((frame, name));
                }
            }
        }
        !added.is_empty()
    };
    if added {
        session.write_tracklist();
    }
    let mut last = session.last_status.lock().unwrap();
    if last.elapsed() >= STATUS_EVERY {
        *last = Instant::now();
        let _ = app.emit(
            "record-status",
            RecordStatus {
                recording: true,
                waiting: session.waiting.load(Relaxed),
                secs: session.secs(),
                bytes: session.bytes.load(Relaxed),
                file: session.first_file(),
                folder: session.folder.to_string_lossy().into_owned(),
                dropped: snap.record_dropped.saturating_sub(session.dropped_at_start),
                tracks: session.tracklist.lock().unwrap().entries.len(),
            },
        );
    }
}

/// On quit: stop a recording and give the writer a moment to close the file.
pub fn shutdown(app: &AppHandle) {
    let st = app.state::<AppState>();
    if st.recorder.lock().unwrap().is_none() {
        return;
    }
    st.engine.record_stop();
    let t = Instant::now();
    while st.recorder.lock().unwrap().is_some() && t.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(20));
    }
}

// ----------------------------------------------------------- commands --

/// Start recording the master. `stamp` is the local date and time from the
/// UI (`2026-12-16 21-30`), for the file name.
#[tauri::command]
pub fn record_start(app: AppHandle, state: State<AppState>, stamp: String) -> CmdResult<String> {
    let mut cur = state.recorder.lock().unwrap();
    if cur.is_some() {
        return Err("Запись уже идёт".into());
    }
    let snap = state.engine.snapshot();
    if !snap.running || snap.sample_rate == 0 {
        return Err("Звук не работает — запись не с чего делать".into());
    }
    let s = state.settings.lock().unwrap().record.clone();
    if !s.format.available() {
        return Err(format!("Формат {} на этой системе не пишется — выберите другой в настройках записи", s.format.extension()));
    }
    let dir = folder(&app, &s)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Папка для записи недоступна: {e}"))?;
    let ext = s.format.extension();
    let stem = free_stem(&dir, &format!("DJ Mode {}", clean_stamp(&stamp)), ext);
    let bits = if s.bits >= 24 { 24 } else { 16 };
    let session = Arc::new(Session::new(dir.clone(), stem, &s, snap.sample_rate, snap.record_dropped));
    let first = session.first_file();
    let writer = encode::create_with(&dir.join(&first), s.format, bits, s.quality, snap.sample_rate).map_err(|e| format!("Не удалось создать файл: {e}"))?;
    let mic = match s.microphone {
        true => Some(LiveInput::open().map_err(|e| format!("Микрофон не открылся ({e}). Снимите «микрофон» в настройках записи или подключите вход"))?),
        false => None,
    };
    state.engine.mixer(MixerCmd::RecordHeadphones(s.source == Source::Headphones));
    let tap = state.engine.record_start().ok_or("Аудиопоток занят, попробуйте ещё раз")?;
    *cur = Some(session.clone());
    drop(cur);
    let out = Output { writer, format: s.format, bits, quality: s.quality, part_bytes: WAV_PART_BYTES, mic };
    let app2 = app.clone();
    let spawned = thread::Builder::new()
        .name("recorder".into())
        .spawn(move || writer_loop(app2, session, tap, out));
    if let Err(e) = spawned {
        state.engine.record_stop();
        *state.recorder.lock().unwrap() = None;
        return Err(e.to_string());
    }
    Ok(first)
}

/// Stop recording; `record-stopped` follows once the file is closed.
#[tauri::command]
pub fn record_stop(state: State<AppState>) {
    state.engine.record_stop();
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSettingsView {
    settings: RecordSettings,
    default_folder: String,
    /// Formats this system can write.
    formats: Vec<Format>,
}

#[tauri::command]
pub fn record_settings(app: AppHandle, state: State<AppState>) -> RecordSettingsView {
    RecordSettingsView {
        settings: state.settings.lock().unwrap().record.clone(),
        default_folder: default_folder(&app).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        formats: Format::ALL.into_iter().filter(|f| f.available()).collect(),
    }
}

#[tauri::command]
pub fn set_record_settings(state: State<AppState>, settings: RecordSettings) {
    let mut s = state.settings.lock().unwrap();
    let format = if settings.format.available() { settings.format } else { Format::Flac };
    s.record = RecordSettings { bits: if settings.bits >= 24 { 24 } else { 16 }, format, ..settings };
    settings::save(&state.paths.data, &s);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(artist: &str, title: &str) -> TrackMeta {
        TrackMeta { path: format!("/m/{title}.mp3"), title: title.into(), artist: artist.into(), ..Default::default() }
    }

    #[test]
    fn tracks_count_once_heard_long_enough() {
        let (a, b) = (meta("Ann", "One"), meta("Bob", "Two"));
        let mut t = Tracklist::default();
        let step = |t: &mut Tracklist, now: f64, ha: bool, hb: bool| {
            !t.update(now, &[DeckNow { track_id: 1, heard: ha, meta: Some(&a), sample: false }, DeckNow { track_id: 2, heard: hb, meta: Some(&b), sample: false }]).is_empty()
        };
        assert!(!step(&mut t, 0.0, true, false));
        assert!(step(&mut t, 8.0, true, false), "A logged after 8 s, at 0");
        // B peeks in for 3 s (not logged), then comes in for good at 60 s.
        step(&mut t, 30.0, true, true);
        step(&mut t, 33.0, true, false);
        step(&mut t, 60.0, true, true);
        assert!(!step(&mut t, 67.0, false, true));
        assert!(step(&mut t, 68.0, false, true));
        assert_eq!(t.entries.iter().map(|e| (e.secs, e.title.as_str())).collect::<Vec<_>>(), [(0.0, "One"), (60.0, "Two")]);
        // A new track on deck A counts again.
        t.update(70.0, &[DeckNow { track_id: 3, heard: true, meta: None, sample: false }, DeckNow { track_id: 2, heard: true, meta: Some(&b), sample: false }]);
        t.update(80.0, &[DeckNow { track_id: 3, heard: true, meta: None, sample: false }, DeckNow { track_id: 2, heard: true, meta: Some(&b), sample: false }]);
        assert_eq!(t.entries.len(), 3);
    }

    #[test]
    fn a_scratch_sample_is_no_track_of_the_mix() {
        let (a, ahh) = (meta("Ann", "One"), meta("", "ahh"));
        let mut t = Tracklist::default();
        let step = |t: &mut Tracklist, now: f64, sample: bool| {
            let d = if sample { DeckNow { track_id: 9, heard: true, meta: Some(&ahh), sample } } else { DeckNow { track_id: 1, heard: true, meta: Some(&a), sample } };
            t.update(now, &[d]).len()
        };
        step(&mut t, 0.0, false);
        assert_eq!(step(&mut t, 10.0, false), 1);
        // Twenty seconds of a sample over it, and the track is back.
        assert_eq!((step(&mut t, 20.0, true), step(&mut t, 40.0, true)), (0, 0));
        assert_eq!((step(&mut t, 41.0, false), step(&mut t, 60.0, false)), (0, 0), "not a second time");
        assert_eq!(t.entries.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["One"]);
    }

    #[test]
    fn cue_sheet_and_text() {
        let e = |secs: f64, artist: &str, title: &str| Entry { secs, artist: artist.into(), title: title.into() };
        let entries = [e(12.5, "Ann", "One \"live\""), e(185.04, "", "Two")];
        let cue = cue_sheet("DJ Mode 2026-12-16 21-30", &[("mix.flac".into(), 0.0)], &entries);
        assert_eq!(
            cue,
            "PERFORMER \"DJ Mode\"\nTITLE \"DJ Mode 2026-12-16 21-30\"\nFILE \"mix.flac\" WAVE\n\
             \x20 TRACK 01 AUDIO\n    TITLE \"One 'live'\"\n    PERFORMER \"Ann\"\n    INDEX 01 00:00:00\n\
             \x20 TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 03:05:03\n"
        );
        assert_eq!(tracklist_text(&entries), "0:00:12  Ann — One \"live\"\n0:03:05  Two\n");

        // Two WAV parts: the second starts with the track still playing.
        let parts = [("a.wav".to_string(), 0.0), ("a (2).wav".to_string(), 100.0)];
        let cue = cue_sheet("x", &parts, &[e(0.0, "", "One"), e(150.0, "", "Two")]);
        let idx: Vec<&str> = cue.lines().filter(|l| l.contains("INDEX") || l.starts_with("FILE")).collect();
        assert_eq!(idx, ["FILE \"a.wav\" WAVE", "    INDEX 01 00:00:00", "FILE \"a (2).wav\" WAVE", "    INDEX 01 00:00:00", "    INDEX 01 00:50:00"]);
    }

    #[test]
    fn a_cue_sheet_is_read_back() {
        let e = |secs: f64, artist: &str, title: &str| Entry { secs, artist: artist.into(), title: title.into() };
        let entries = [
            e(12.5, "Ann", "One \"live\""),
            e(185.04, "", "Two"),
            e(600.0, "Боб & <Ко>", ""),
            e(601.0, "", ""),
            e(7505.5, "  TITLE \"x\"", "INDEX 01\n00:00:00 🎧"),
        ];
        let got = parse_cue(&cue_sheet("DJ Mode", &[("mix.flac".into(), 0.0)], &entries)).unwrap();
        assert_eq!(got.len(), entries.len());
        for (i, (a, b)) in entries.iter().zip(&got).enumerate() {
            // What a sheet can hold: the first track at 0, 75ths of a
            // second, no double quotes and no line breaks.
            let secs = if i == 0 { 0.0 } else { a.secs };
            assert!((b.secs - secs).abs() <= 0.5 / 75.0 + 1e-9, "{b:?}");
            assert_eq!((&b.artist, &b.title), (&cue_text(&a.artist), &cue_text(&a.title)));
        }
        assert!(got[4].secs > 125.0 * 60.0, "past 99 minutes");
        assert_eq!(parse_cue(&cue_sheet("x", &[("a.wav".into(), 0.0)], &[])), Some(vec![]));
        // Over two files, or over none.
        let parts = [("a.wav".to_string(), 0.0), ("a (2).wav".to_string(), 100.0)];
        assert_eq!(parse_cue(&cue_sheet("x", &parts, &entries)), None);
        assert_eq!(parse_cue(""), None);
        // Other programs': a mark in front, Windows line ends, the gap
        // before a track, no quotes, times that are none.
        let other = "\u{feff}REM DATE 2026\r\nperformer \"VA\"\r\nFILE \"x.mp3\" MP3\r\n  TRACK 01 AUDIO\r\n    TITLE Untitled\r\n    INDEX 00 00:00:00\r\n    INDEX 01 00:02:37\r\n\
                     \x20 TRACK 02 AUDIO\r\n    TITLE \"Lost\"\r\n    INDEX 01 00:75:00\r\n  TRACK 03 AUDIO\r\n    TITLE \"No time\"\r\n";
        assert_eq!(parse_cue(other), Some(vec![e(2.0 + 37.0 / 75.0, "", "Untitled")]));
    }

    /// Silence, then a tone, through the tap into WAV parts, with a tracklist.
    #[test]
    fn records_from_the_first_sound_into_parts() {
        let dir = std::env::temp_dir().join(format!("djmode-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = RecordSettings { format: Format::Wav, bits: 16, ..RecordSettings::default() };
        let session = Session::new(dir.clone(), "mix".into(), &settings, 48000, 0);
        let (mut tx, tap) = RecordTap::pair(48000 * 2 * 4);
        let (silence, tone) = (12_000, 48_000 * 2 + 111);
        for _ in 0..silence * 2 {
            tx.push(0.0).unwrap();
        }
        for i in 0..tone {
            let x = 0.5 * (i as f32 * 0.05).sin() + 0.01;
            tx.push(x).unwrap();
            tx.push(-x).unwrap();
        }
        drop(tx); // the engine stops
        session.tracklist.lock().unwrap().entries.push(Entry { secs: 0.0, artist: "Ann".into(), title: "One".into() });
        session.tracklist.lock().unwrap().entries.push(Entry { secs: 1.5, artist: String::new(), title: "Two".into() });

        let writer = encode::create(&dir.join("mix.wav"), Format::Wav, 16, 48000).unwrap();
        // Parts of about a second each.
        pump(&session, tap, Output { writer, format: Format::Wav, bits: 16, quality: Quality::High, part_bytes: 48000 * 4 + 44, mic: None }, &|| true);
        let done = wrap_up(&session);

        assert_eq!((done.error, done.parts), (None, 3));
        assert!(session.writes(&dir.join("mix - part 2.wav")) && !session.writes(&dir.join("mix.cue")) && !session.writes(Path::new("/nowhere.wav")));
        assert_eq!(session.frames.load(Relaxed), tone as u64, "the silence before is left out");
        let parts = session.parts.lock().unwrap().clone();
        assert_eq!(parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["mix.wav", "mix - part 2.wav", "mix - part 3.wav"]);
        let mut total = 0;
        for (name, start) in &parts {
            let t = dj_engine::decode::decode_file(&dir.join(name)).unwrap();
            assert!((total as f64 / 48000.0 - start).abs() < 1e-9, "{name} starts where the last ended");
            if total == 0 {
                assert!((t.as_slice().unwrap()[0] - 0.01).abs() < 0.001, "begins at the first sound: {}", t.as_slice().unwrap()[0]);
            }
            total += t.frames();
        }
        assert_eq!(total, tone);
        assert_eq!(done.bytes, parts.iter().map(|p| std::fs::metadata(dir.join(&p.0)).unwrap().len()).sum::<u64>());
        let cue = std::fs::read_to_string(dir.join("mix.cue")).unwrap();
        assert!(cue.contains("FILE \"mix - part 2.wav\" WAVE\n  TRACK 02 AUDIO\n    TITLE \"One\""), "{cue}");
        assert_eq!(std::fs::read_to_string(dir.join("mix.txt")).unwrap(), "0:00:00  Ann — One\n0:00:01  Two\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_recording_that_never_heard_sound_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("djmode-rec-silent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = RecordSettings { format: Format::Flac, ..RecordSettings::default() };
        let session = Session::new(dir.clone(), "mix".into(), &settings, 44100, 0);
        let (mut tx, tap) = RecordTap::pair(1 << 16);
        for _ in 0..30_000 {
            tx.push(0.0).unwrap();
        }
        drop(tx);
        let writer = encode::create(&dir.join("mix.flac"), Format::Flac, 24, 44100).unwrap();
        pump(&session, tap, Output { writer, format: Format::Flac, bits: 24, quality: Quality::High, part_bytes: WAV_PART_BYTES, mic: None }, &|| true);
        let done = wrap_up(&session);
        assert_eq!((done.secs, done.error), (0.0, None));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn splits_into_a_file_per_track_where_it_came_in() {
        let dir = std::env::temp_dir().join(format!("djmode-rec-split-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = RecordSettings { format: Format::Wav, bits: 16, wait_for_sound: false, split: true, ..RecordSettings::default() };
        let sr = 1000;
        let session = Session::new(dir.clone(), "mix".into(), &settings, sr, 0);
        assert_eq!(session.first_file(), "mix - 01.wav");
        let (mut tx, tap) = RecordTap::pair(sr as usize * 2 * 40);
        for i in 0..30_000 {
            let x = (i as f32 / 30_000.0) * 0.5 + 0.1;
            tx.push(x).unwrap();
            tx.push(x).unwrap();
        }
        drop(tx);
        // As the tracklist would ask, 8 s after the track came in at 15 s.
        session.splits.lock().unwrap().push((15_000, "Bob - Two: \"live\"".into()));
        let writer = encode::create(&dir.join("mix - 01.wav"), Format::Wav, 16, sr).unwrap();
        pump(&session, tap, Output { writer, format: Format::Wav, bits: 16, quality: Quality::High, part_bytes: WAV_PART_BYTES, mic: None }, &|| true);
        let done = wrap_up(&session);
        assert_eq!(done.error, None);
        let parts = session.parts.lock().unwrap().clone();
        assert_eq!(parts, [("mix - 01.wav".to_string(), 0.0), ("mix - 02 - Bob - Two live.wav".to_string(), 15.0)]);
        let frames: Vec<usize> = parts.iter().map(|p| dj_engine::decode::decode_file(&dir.join(&p.0)).unwrap().frames()).collect();
        assert_eq!(frames, [15_000, 15_000]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_microphone_is_mixed_in() {
        let dir = std::env::temp_dir().join(format!("djmode-rec-mic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = RecordSettings { format: Format::Wav, bits: 16, wait_for_sound: false, ..RecordSettings::default() };
        let session = Session::new(dir.clone(), "mix".into(), &settings, 48000, 0);
        let (mut tx, tap) = RecordTap::pair(48000 * 2);
        let (mut mtx, mic) = LiveInput::pair(48000);
        for _ in 0..24_000 {
            tx.push(0.0).unwrap();
            tx.push(0.0).unwrap();
            mtx.push(0.25).unwrap();
            mtx.push(0.25).unwrap();
        }
        drop(tx);
        let mic = Some(mic);
        let writer = encode::create(&dir.join("mix.wav"), Format::Wav, 16, 48000).unwrap();
        pump(&session, tap, Output { writer, format: Format::Wav, bits: 16, quality: Quality::High, part_bytes: WAV_PART_BYTES, mic }, &|| true);
        wrap_up(&session);
        let t = dj_engine::decode::decode_file(&dir.join("mix.wav")).unwrap();
        // All of it arrived at once, so only the last ~60 ms is kept (live,
        // a backlog is skipped to keep the voice close).
        let voiced = t.as_slice().unwrap().iter().filter(|v| (*v - 0.25).abs() < 0.01).count() / 2;
        assert!((2000..4000).contains(&voiced), "the voice is in the file: {voiced} frames");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn names() {
        assert_eq!(clean_stamp("2026-12-16 21-30/../x"), "2026-12-16 21-30");
        assert_eq!(cue_time(61.5), "01:01:38");
        assert_eq!(safe_name("AC/DC — Back in Black?. "), "AC DC — Back in Black");
    }
}
