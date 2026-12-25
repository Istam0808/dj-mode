//! Recording the picture with the hall's sound into a film (MP4). The main
//! window draws and compresses the picture (src/video/avout.ts) and hands it
//! over with the time each frame was drawn at; the sound is a copy of the
//! engine's master. A thread puts both on one time line, the sound's, and
//! writes the file.
//!
//! One session makes one picture and one sound. The file takes its [`Seat`]
//! in it and has a zero of its own there, so another [`Sink`] beside it (a
//! live stream) would neither start the encoders again nor wait for the file.

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::{AacFrames, LiveInput, RecordTap};
use serde::{Deserialize, Serialize};
use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::CmdResult;
use crate::mp4::{Disk, Head, Mp4Writer, AAC_FRAME};
use crate::{recorder, settings, AppState};

const FPS: u32 = 30;
const SOUND_KBPS: u32 = 160;
const STATUS_EVERY: f64 = 250.0;
/// How often the thread looks for sound and pictures.
const TURN: Duration = Duration::from_millis(10);
/// Without sound for this long (another card, a stopped engine) the film
/// goes on with silence, ms.
const GAP: f64 = 300.0;
/// How much of what one drain says about the two clocks is believed.
const SMOOTH: f64 = 0.02;
/// The clocks do not part by this much in a moment: sound was lost, ms.
const ASTRAY: f64 = 1000.0;
/// More silence than this was never missed: the computer slept, ms.
const SLEPT: f64 = 10_000.0;
/// Picture and sound wait for each other this long, to go out in order, ms.
const HOLD: f64 = 500.0;
/// Silence that brings the last of the sound out of its encoder, seconds.
const TAIL_SECS: f64 = 0.1;
/// The window has this long to send its first picture, ms.
const PATIENCE: f64 = 5000.0;
/// After a stop the window's encoder may still hold pictures. They are over
/// when none came for so long, ms, and in any case after the second number.
const LATE: (f64, f64) = (400.0, 2000.0);
/// Below so many pictures a second for so long, ms, something covers the
/// window.
const SLOW: (f64, f64) = (15.0, 3000.0);
/// Batches from the window that may wait for a slow disk.
const QUEUE: usize = 64;
/// With those full, the window keeps so much of the picture itself
/// (`SENDING` in src/video/capture.ts); then it leaves frames out. And after
/// the second time it is told to begin anew.
const SPARE: (Duration, Duration) = (Duration::from_secs(2), Duration::from_secs(5));
/// That something was lost stays on show for so long, ms.
const REGRET: f64 = 10_000.0;

const COVERED: &str = "Окно DJ Mode свёрнуто или закрыто другим: картинка идёт рывками";
const BEHIND: &str = "Диск не успевает записывать видео: часть записи пропущена";
const GAPS: &str = "Видео сохранено, но диск не успевал его записывать: часть записи пропущена";
const NO_PICTURE: &str = "Картинка не приходит из окна программы";
const NEW_FORMAT: &str = "Кодер сменил формат посреди записи";
const NOTHING: &str = "Запись видео остановлена раньше первого кадра — сохранять нечего";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The picture's height: 720 or 1080.
    pub size: u32,
    /// Mix the default input (a microphone) in.
    pub microphone: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { size: 720, microphone: false }
    }
}

impl Settings {
    pub fn cleaned(self) -> Self {
        Settings { size: if self.size == 1080 { 1080 } else { 720 }, ..self }
    }

    fn capture(&self, session: u32) -> Capture {
        let (width, height, kbps) = if self.size == 1080 { (1920, 1080, 6000) } else { (1280, 720, 4500) };
        Capture { session, width, height, fps: FPS, kbps }
    }
}

/// What the window is to draw and compress.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capture {
    session: u32,
    width: u16,
    height: u16,
    fps: u32,
    kbps: u32,
}

/// Where a session's film goes, as the window names it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outlet {
    File,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStatus {
    name: String,
    folder: String,
    secs: f64,
    bytes: u64,
}

/// The event `video-out`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// `None`: nobody needs the picture.
    capture: Option<Capture>,
    file: Option<FileStatus>,
    /// Pictures a second that come.
    fps: f64,
    note: Option<&'static str>,
}

/// The event `video-out-ended`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ended {
    sink: Outlet,
    /// Empty: there was nothing to keep.
    file: String,
    folder: String,
    secs: f64,
    bytes: u64,
    error: Option<String>,
}

// ----------------------------------------------------------- pictures --

/// A compressed picture from the window, or (`config`) how to read them.
#[derive(Clone, Debug, PartialEq)]
struct Packet {
    /// When it was drawn, ms on the session's clock.
    at: f64,
    key: bool,
    config: bool,
    data: Vec<u8>,
}

/// What `pack` of src/video/avframes.ts makes, little endian: length (u32),
/// flags (u8: 1 a key picture, 2 a configuration), time (f64), the bytes.
fn unpack(mut b: &[u8]) -> Option<Vec<Packet>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let (head, rest) = b.split_at_checked(13)?;
        let len = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
        let at = f64::from_le_bytes(head[5..].try_into().ok()?);
        let (data, rest) = rest.split_at_checked(len)?;
        if !at.is_finite() || head[4] > 3 {
            return None;
        }
        out.push(Packet { at, key: head[4] & 1 != 0, config: head[4] & 2 != 0, data: data.to_vec() });
        b = rest;
    }
    Some(out)
}

/// How the pictures come.
#[derive(Default)]
struct Pace {
    first: Option<f64>,
    /// Those of the last two seconds.
    times: VecDeque<f64>,
    slow_since: Option<f64>,
}

impl Pace {
    fn picture(&mut self, clock: f64) {
        self.first.get_or_insert(clock);
        self.times.push_back(clock);
    }

    /// Pictures a second now, and whether there have been too few for a while.
    fn now(&mut self, clock: f64) -> (f64, bool) {
        const SPAN: f64 = 2000.0;
        while self.times.front().is_some_and(|t| clock - t >= SPAN) {
            self.times.pop_front();
        }
        let Some(first) = self.first else { return (0.0, false) };
        let fps = self.times.len() as f64 * 1000.0 / (clock - first).clamp(500.0, SPAN);
        let slow = fps < SLOW.0 && clock - first >= SPAN;
        self.slow_since = if slow { self.slow_since.or(Some(clock)) } else { None };
        ((fps * 10.0).round() / 10.0, self.slow_since.is_some_and(|t| clock - t >= SLOW.1))
    }
}

// --------------------------------------------------------------- time --

/// Where the pictures belong in the sound. The sound is the film's clock:
/// the card that plays it and the computer's own clock, by which the
/// pictures are drawn, drift apart by seconds in a night. (All in ms.)
struct Timing {
    /// Sound so far.
    heard: f64,
    /// The session's clock less the sound's, smoothed: sound comes in blocks.
    skew: Option<f64>,
    /// When the last of the sound came.
    last: f64,
    /// Where the last picture is.
    shown: Option<f64>,
}

impl Timing {
    fn new(clock: f64) -> Timing {
        Timing { heard: 0.0, skew: None, last: clock, shown: None }
    }

    /// So much sound came until now.
    fn sound(&mut self, clock: f64, ms: f64) {
        self.heard += ms;
        self.last = clock;
        let now = clock - self.heard;
        match &mut self.skew {
            Some(skew) if (now - *skew).abs() < ASTRAY => *skew += SMOOTH * (now - *skew),
            skew => *skew = Some(now),
        }
    }

    /// Some of the sound never came: what comes next says anew where the
    /// pictures are, at once and not bit by bit.
    fn lost(&mut self) {
        self.skew = None;
    }

    /// The silence to put in for sound that does not come.
    fn missing(&mut self, clock: f64) -> f64 {
        if clock - self.last <= GAP {
            return 0.0;
        }
        let skew = self.skew.get_or_insert(self.last - self.heard);
        let missing = clock - *skew - self.heard;
        if missing > SLEPT {
            *skew = clock - self.heard;
            self.last = clock;
            return 0.0;
        }
        missing.max(0.0)
    }

    fn silence(&mut self, ms: f64) {
        self.heard += ms;
    }

    /// The place of a picture drawn at `at`, after all before it. `None`: no
    /// sound yet to tell it by.
    fn place(&mut self, at: f64) -> Option<f64> {
        let place = (at - self.skew?).max(self.shown.map_or(0.0, |s| s + 1.0));
        self.shown = Some(place);
        Some(place)
    }
}

/// A piece of the film at its time in the sound, ms.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Picture { at: f64, key: bool, data: Vec<u8> },
    Sound { at: f64, data: Vec<u8> },
}

/// Pictures and sound on their way out, each in its own order.
#[derive(Default)]
struct Line {
    pictures: VecDeque<(f64, bool, Vec<u8>)>,
    sounds: VecDeque<(f64, Vec<u8>)>,
}

impl Line {
    /// The next piece by time, once nothing earlier can come: the other kind
    /// has got as far, or keeps silent for too long. `all`: nothing will.
    fn next(&mut self, all: bool) -> Option<Piece> {
        let long = |first: f64, last: f64| all || last - first > HOLD;
        let picture = match (self.pictures.front(), self.sounds.front()) {
            (Some(p), Some(s)) => p.0 < s.0,
            (Some(p), None) if long(p.0, self.pictures.back()?.0) => true,
            (None, Some(s)) if long(s.0, self.sounds.back()?.0) => false,
            _ => return None,
        };
        if picture {
            self.pictures.pop_front().map(|(at, key, data)| Piece::Picture { at, key, data })
        } else {
            self.sounds.pop_front().map(|(at, data)| Piece::Sound { at, data })
        }
    }
}

// -------------------------------------------------------------- sinks --

/// Takes a film as it is made. The first picture is a key one.
trait Sink {
    /// `ms`: from the film's start.
    fn picture(&mut self, ms: f64, key: bool, data: &[u8]) -> io::Result<()>;
    /// Each frame of sound follows right after the last, from the start on.
    fn sound(&mut self, data: &[u8]) -> io::Result<()>;
}

/// A sink's place in the session: its film begins at the first key picture
/// after it came, with the frame of sound heard as that one appears.
struct Seat<S> {
    sink: S,
    zero: Option<f64>,
    /// The last frame of sound before the film began.
    before: Option<(f64, Vec<u8>)>,
}

impl<S: Sink> Seat<S> {
    fn new(sink: S) -> Seat<S> {
        Seat { sink, zero: None, before: None }
    }

    fn take(&mut self, piece: &Piece) -> io::Result<()> {
        match (piece, self.zero) {
            (Piece::Sound { data, .. }, Some(_)) => self.sink.sound(data),
            (Piece::Sound { at, data }, None) => {
                self.before = Some((*at, data.clone()));
                Ok(())
            }
            (Piece::Picture { at, key, data }, Some(zero)) => self.sink.picture(at - zero, *key, data),
            (Piece::Picture { at, key: true, data }, None) => {
                let Some((zero, sound)) = self.before.take() else { return Ok(()) };
                self.zero = Some(zero);
                self.sink.sound(&sound)?;
                self.sink.picture(at - zero, true, data)
            }
            (Piece::Picture { .. }, None) => Ok(()),
        }
    }
}

/// The file. Until there is something in it to play it is called `….part`:
/// whatever is found under its own name after a crash can be opened.
struct FileSink<D: Disk> {
    path: PathBuf,
    part: PathBuf,
    /// It has its own name.
    named: bool,
    /// The fragments in it when that was last tried.
    tried: u32,
    /// Until the first picture says how the film is to be read.
    disk: Option<D>,
    writer: Option<Mp4Writer<D>>,
}

/// What became of the file.
#[derive(Debug, PartialEq)]
struct Saved {
    /// Its name; empty if there was nothing to keep.
    file: String,
    secs: f64,
    bytes: u64,
    error: Option<String>,
}

fn part_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Why the disk would not take it.
fn disk_words(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "на диске кончилось место".into(),
        io::ErrorKind::FileTooLarge => "этот диск не принимает такие большие файлы".into(),
        _ => e.to_string(),
    }
}

impl FileSink<File> {
    fn create(path: &Path) -> io::Result<FileSink<File>> {
        let part = part_of(path);
        Ok(FileSink { disk: Some(File::create(&part)?), path: path.into(), part, named: false, tried: 0, writer: None })
    }
}

impl<D: Disk> FileSink<D> {
    fn open(&mut self, head: Head) -> io::Result<()> {
        if let Some(disk) = self.disk.take() {
            self.writer = Some(Mp4Writer::new(disk, head)?);
        }
        Ok(())
    }

    /// Its own name, once there is something to play. If that does not work
    /// it is tried again with the next fragment, and with the file closed.
    fn name(&mut self) {
        let fragments = self.writer.as_ref().map_or(u32::MAX, |w| w.fragments());
        if self.named || fragments == self.tried {
            return;
        }
        self.tried = fragments;
        match std::fs::rename(&self.part, &self.path) {
            Ok(()) => self.named = true,
            Err(e) => log::warn!("video file: {e}"),
        }
    }

    fn finish(mut self) -> Saved {
        let done = self.writer.take().map(Mp4Writer::finish);
        drop(self.disk.take());
        let done = match done {
            Some(done) if done.bytes > 0 => done,
            nothing => {
                let _ = std::fs::remove_file(if self.named { &self.path } else { &self.part });
                let error = nothing.and_then(|d| d.error).map(|e| format!("Запись видео не сохранена: {}", disk_words(&e)));
                return Saved { file: String::new(), secs: 0.0, bytes: 0, error };
            }
        };
        self.name();
        let file = name_of(if self.named { &self.path } else { &self.part });
        let error = done.error.map(|e| format!("Файл видео не закрылся как следует, но открывается: {}", disk_words(&e)));
        Saved { file, secs: done.secs, bytes: done.bytes, error }
    }
}

impl<D: Disk> Sink for FileSink<D> {
    fn picture(&mut self, ms: f64, key: bool, data: &[u8]) -> io::Result<()> {
        let Some(w) = &mut self.writer else { return Ok(()) };
        let done = w.video(ms, key, data);
        self.name();
        done
    }

    fn sound(&mut self, data: &[u8]) -> io::Result<()> {
        let Some(w) = &mut self.writer else { return Ok(()) };
        let done = w.audio(data);
        self.name();
        done
    }
}

// --------------------------------------------------------------- film --

/// One picture and one sound becoming a film. Errors are in words.
struct Film<D: Disk> {
    /// The picture's width and height.
    size: (u16, u16),
    enc: AacFrames,
    /// The engine's rate.
    rate: u32,
    /// Frames of sound the encoder has made.
    frames: u64,
    timing: Timing,
    line: Line,
    /// Came before the first sound, which says when they were.
    early: VecDeque<Packet>,
    /// How the pictures are read.
    avcc: Option<Vec<u8>>,
    /// Where the sound ends, ms.
    end: Option<f64>,
    seat: Seat<FileSink<D>>,
    /// The disk took no more.
    broken: bool,
}

impl<D: Disk> Film<D> {
    fn new(clock: f64, size: (u16, u16), enc: AacFrames, rate: u32, sink: FileSink<D>) -> Film<D> {
        Film {
            size,
            enc,
            rate,
            frames: 0,
            timing: Timing::new(clock),
            line: Line::default(),
            early: VecDeque::new(),
            avcc: None,
            end: None,
            seat: Seat::new(sink),
            broken: false,
        }
    }

    fn encode(&mut self, sound: &[f32]) -> Result<(), String> {
        let Film { enc, frames, line, end, .. } = self;
        let ms = AAC_FRAME as f64 * 1000.0 / enc.rate() as f64;
        enc.encode(sound, &mut |f| {
            let at = *frames as f64 * ms;
            if end.is_none_or(|end| at < end) {
                line.sounds.push_back((at, f.to_vec()));
            }
            *frames += 1;
        })
        .map_err(|e| format!("Запись видео остановлена: кодер звука не справился ({e})"))
    }

    fn ms(&self, sound: &[f32]) -> f64 {
        (sound.len() / 2) as f64 * 1000.0 / self.rate as f64
    }

    /// The master as it came, at the engine's `rate`.
    fn sound(&mut self, clock: f64, data: &[f32], rate: u32) -> Result<(), String> {
        if rate != self.rate {
            self.rate = rate;
            self.enc.set_input_rate(rate);
        }
        self.timing.sound(clock, self.ms(data));
        self.encode(data)
    }

    /// Frames of silence to put in for sound that does not come.
    fn missing(&mut self, clock: f64) -> usize {
        (self.timing.missing(clock) * self.rate as f64 / 1000.0) as usize
    }

    /// Those (the microphone may be in them).
    fn silence(&mut self, data: &[f32]) -> Result<(), String> {
        self.timing.silence(self.ms(data));
        self.encode(data)
    }

    fn picture(&mut self, p: Packet) {
        self.early.push_back(p);
    }

    /// Hand on what is ready. `all`: nothing else will come.
    fn flow(&mut self, all: bool) -> Result<(), String> {
        while let Some(p) = self.early.front() {
            if p.config {
                match &self.avcc {
                    Some(known) if *known != p.data => {
                        // (What follows cannot be read any more.)
                        self.early.clear();
                        return Err(NEW_FORMAT.into());
                    }
                    Some(_) => {}
                    None => {
                        let head = Head { width: self.size.0, height: self.size.1, avcc: p.data.clone(), asc: self.enc.config(), rate: self.enc.rate() };
                        self.avcc = Some(p.data.clone());
                        self.seat.sink.open(head).map_err(|e| self.full(e))?;
                    }
                }
                self.early.pop_front();
                continue;
            }
            if self.avcc.is_none() {
                // Nobody has said how to read it.
                self.early.pop_front();
                continue;
            }
            let Some(at) = self.timing.place(p.at) else { break };
            let Some(p) = self.early.pop_front() else { break };
            if self.end.is_none_or(|end| at < end) {
                self.line.pictures.push_back((at, p.key, p.data));
            }
        }
        while let Some(piece) = self.line.next(all) {
            self.seat.take(&piece).map_err(|e| self.full(e))?;
        }
        Ok(())
    }

    fn full(&mut self, e: io::Error) -> String {
        self.broken = true;
        format!("Запись видео остановлена: {}", disk_words(&e))
    }

    /// There is a picture in it.
    fn begun(&self) -> bool {
        self.seat.zero.is_some()
    }

    fn so_far(&self) -> (f64, u64) {
        self.seat.sink.writer.as_ref().filter(|_| self.begun()).map_or((0.0, 0), |w| (w.secs(), w.bytes()))
    }

    /// The sound ends here; pictures from before may still come.
    fn close_sound(&mut self) -> Result<(), String> {
        self.end = Some(self.timing.heard);
        self.encode(&vec![0.0; (TAIL_SECS * self.rate as f64) as usize * 2])
    }

    fn finish(mut self) -> Saved {
        let last = if self.broken { Ok(()) } else { self.flow(true) };
        let saved = self.seat.sink.finish();
        Saved { error: last.err().or(saved.error), ..saved }
    }
}

// ------------------------------------------------------------ session --

/// A recording under way, shared by its thread and the commands.
struct Session {
    id: u32,
    started: Instant,
    path: PathBuf,
    pictures: SyncSender<Vec<Packet>>,
    stop: AtomicBool,
    /// The app is closing: no picture will come any more.
    hurry: AtomicBool,
    /// The window cannot go on, and why.
    failed: Mutex<Option<String>>,
    /// How often the disk was so far behind that something was lost.
    lost: AtomicU32,
    status: Mutex<Status>,
}

impl Session {
    fn new(capture: Capture, path: PathBuf) -> (Session, Receiver<Vec<Packet>>) {
        let (pictures, rx) = sync_channel(QUEUE);
        let folder = path.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned();
        let file = FileStatus { name: name_of(&path), folder, secs: 0.0, bytes: 0 };
        let session = Session {
            id: capture.session,
            started: Instant::now(),
            path,
            pictures,
            stop: AtomicBool::new(false),
            hurry: AtomicBool::new(false),
            failed: Mutex::new(None),
            lost: AtomicU32::new(0),
            status: Mutex::new(Status { capture: Some(capture), file: Some(file), ..Status::default() }),
        };
        (session, rx)
    }

    /// Ms since it began.
    fn clock(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn end(&self) {
        self.stop.store(true, Relaxed);
    }

    fn fail(&self, message: String) {
        self.failed.lock().unwrap().get_or_insert(message);
        self.end();
    }

    /// The disk was too slow, and `what` is not in the film.
    fn lose(&self, what: &str) {
        self.lost.fetch_add(1, Relaxed);
        log::warn!("video recording: the disk is behind, {what} lost");
    }

    /// Hand over a batch of pictures. While the disk is behind it waits, and
    /// the window draws fewer.
    fn push(&self, mut batch: Vec<Packet>) -> CmdResult<()> {
        let from = Instant::now();
        let mut lost = false;
        loop {
            batch = match self.pictures.try_send(batch) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return Ok(()),
                Err(TrySendError::Full(b)) => b,
            };
            let waited = from.elapsed();
            if waited >= SPARE.0 && !lost {
                lost = true;
                self.lose("pictures are");
            }
            if waited >= SPARE.1 {
                return Err("Диск не успевает записывать видео".into());
            }
            thread::sleep(TURN);
        }
    }
}

/// What a session needs of the rest of the app.
struct Hall<'a> {
    /// A copy of the master from now on, and its rate; `None`: not now.
    tap: &'a dyn Fn() -> Option<(RecordTap, u32)>,
    untap: &'a dyn Fn(),
    /// The engine's rate now.
    rate: &'a dyn Fn() -> u32,
    tell: &'a dyn Fn(&Status),
    /// For the first picture, ms.
    patience: f64,
}

/// Take in sound and pictures until told to stop. An error ends the film
/// where it is.
fn record<D: Disk>(s: &Session, pictures: &Receiver<Vec<Packet>>, film: &mut Film<D>, mic: &mut Option<LiveInput>, hall: &Hall) -> Result<(), String> {
    let mut tap: Option<RecordTap> = None;
    let mut rate = film.rate;
    let mut fresh = false;
    let mut pace = Pace::default();
    // What was lost by the last look, and when that was seen.
    let (mut lost, mut regret) = (0, None);
    let mut buf: Vec<f32> = Vec::with_capacity(1 << 16);
    let (begun, mut told) = (s.clock(), 0.0);
    loop {
        // (Asked before the sound is taken: all until the stop is in.)
        let stop = s.stop.load(Relaxed);
        if tap.is_none() && !stop {
            if let Some((t, r)) = (hall.tap)() {
                (tap, rate, fresh) = (Some(t), r, true);
            }
        }
        buf.clear();
        if let Some(t) = &mut tap {
            let closed = t.closed();
            if t.full() {
                s.lose("sound is");
                film.timing.lost();
            }
            while t.drain(&mut buf, 1 << 16) > 0 {}
            if fresh && !buf.is_empty() {
                // The card may have changed while the tap was asked for; now
                // that it runs, its rate is known for sure.
                fresh = false;
                rate = match (hall.rate)() {
                    0 => rate,
                    r => r,
                };
            }
            if closed {
                tap = None;
            }
        }
        let clock = s.clock();
        let silent = buf.is_empty();
        if silent {
            buf.resize(film.missing(clock) * 2, 0.0);
        }
        if !buf.is_empty() {
            let rate = if silent { film.rate } else { rate };
            if let Some(m) = mic {
                m.mix_into(&mut buf, rate, 1.0);
            }
            if silent {
                film.silence(&buf)?;
            } else {
                film.sound(clock, &buf, rate)?;
            }
        }
        for p in pictures.try_iter().flatten() {
            if !p.config {
                pace.picture(clock);
            }
            film.picture(p);
        }
        film.flow(false)?;
        if let Some(why) = s.failed.lock().unwrap().take() {
            return Err(why);
        }
        if stop {
            return Ok(());
        }
        if !film.begun() && clock - begun > hall.patience {
            return Err(NO_PICTURE.into());
        }
        if clock - told >= STATUS_EVERY {
            told = clock;
            let now = s.lost.load(Relaxed);
            if now != lost {
                (lost, regret) = (now, Some(clock));
            }
            let status = {
                let mut st = s.status.lock().unwrap();
                let (fps, slow) = pace.now(clock);
                let behind = regret.is_some_and(|t| clock - t < REGRET);
                (st.fps, st.note) = (fps, if behind { Some(BEHIND) } else { slow.then_some(COVERED) });
                if let Some(f) = &mut st.file {
                    (f.secs, f.bytes) = film.so_far();
                }
                st.clone()
            };
            (hall.tell)(&status);
        }
        thread::sleep(TURN);
    }
}

/// A session from its start to the closed file.
fn run<D: Disk>(s: &Session, pictures: Receiver<Vec<Packet>>, sink: FileSink<D>, mut mic: Option<LiveInput>, hall: &Hall) -> Ended {
    let size = s.status().capture.map_or((0, 0), |c| (c.width, c.height));
    let rate = match (hall.rate)() {
        0 => 48000,
        r => r,
    };
    let (saved, error) = match AacFrames::new(rate, SOUND_KBPS) {
        Err(e) => (sink.finish(), Some(format!("Запись видео не началась: кодер звука не запустился ({e})"))),
        Ok(enc) => {
            let mut film = Film::new(s.clock(), size, enc, rate, sink);
            let done = record(s, &pictures, &mut film, &mut mic, hall);
            (hall.untap)();
            drop(mic);
            let status = {
                let mut st = s.status.lock().unwrap();
                (st.capture, st.note) = (None, None);
                st.clone()
            };
            (hall.tell)(&status);
            if !film.broken {
                if let Err(e) = film.close_sound() {
                    log::warn!("{e}");
                }
                if done.is_ok() {
                    last_pictures(s, &pictures, &mut film);
                }
            }
            (film.finish(), done.err())
        }
    };
    let error = error.or(saved.error).or_else(|| match saved.bytes {
        0 => Some(NOTHING.into()),
        _ => (s.lost.load(Relaxed) > 0).then(|| GAPS.into()),
    });
    let folder = s.path.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned();
    Ended { sink: Outlet::File, file: saved.file, folder, secs: saved.secs, bytes: saved.bytes, error }
}

/// After the end of the sound: the pictures from before it that the window
/// has yet to send.
fn last_pictures<D: Disk>(s: &Session, pictures: &Receiver<Vec<Packet>>, film: &mut Film<D>) {
    let from = s.clock();
    let mut last = from;
    while !s.hurry.load(Relaxed) && s.clock() - last < LATE.0 && s.clock() - from < LATE.1 {
        for p in pictures.try_iter().flatten() {
            last = s.clock();
            let after = p.at >= from;
            film.picture(p);
            if after {
                return;
            }
        }
        thread::sleep(TURN);
    }
}

/// The session's thread.
fn session(app: AppHandle, s: Arc<Session>, pictures: Receiver<Vec<Packet>>, sink: FileSink<File>, mic: Option<LiveInput>) {
    let st = app.state::<AppState>();
    let rate = || st.engine.snapshot().sample_rate;
    let hall = Hall {
        tap: &|| match rate() {
            0 => None,
            r => Some((st.engine.video_tap_start()?, r)),
        },
        untap: &|| {
            st.engine.video_tap_stop();
        },
        rate: &rate,
        tell: &|status| {
            let _ = app.emit("video-out", status);
        },
        patience: PATIENCE,
    };
    let ended = run(&s, pictures, sink, mic, &hall);
    match &ended.error {
        Some(e) => log::warn!("video recording ended after {:.1} s, {} bytes: {e}", ended.secs, ended.bytes),
        None => log::info!("video recorded: {:.1} s, {} bytes", ended.secs, ended.bytes),
    }
    st.video_out.session.lock().unwrap().take_if(|cur| Arc::ptr_eq(cur, &s));
    let _ = app.emit("video-out-ended", ended);
    let _ = app.emit("video-out", Status::default());
}

#[derive(Default)]
pub struct VideoOut {
    session: Mutex<Option<Arc<Session>>>,
    sessions: AtomicU32,
    /// A start is under way (the microphone may take its time).
    starting: Mutex<()>,
}

impl VideoOut {
    fn current(&self) -> Option<Arc<Session>> {
        self.session.lock().unwrap().clone()
    }

    /// A film is being recorded.
    pub fn on(&self) -> bool {
        self.session.lock().unwrap().is_some()
    }

    /// Whether `path` is the file being recorded.
    pub fn writes(&self, path: &Path) -> bool {
        let Some(s) = self.current() else { return false };
        let Ok(path) = path.canonicalize() else { return false };
        [s.path.clone(), part_of(&s.path)].iter().any(|p| p.canonicalize().is_ok_and(|p| p == path))
    }
}

fn start(app: &AppHandle, stamp: &str) -> CmdResult<Status> {
    let st = app.state::<AppState>();
    let Ok(_turn) = st.video_out.starting.try_lock() else { return Err("Запись видео уже начинается".into()) };
    if st.video_out.on() {
        return Err("Запись видео уже идёт".into());
    }
    let snap = st.engine.snapshot();
    if !snap.running || snap.sample_rate == 0 {
        return Err("Звук не работает — запись не с чего делать".into());
    }
    let (record, wanted) = {
        let s = st.settings.lock().unwrap();
        (s.record.clone(), s.video_out.clone().cleaned())
    };
    let dir = recorder::folder(app, &record)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Папка для записи недоступна: {e}"))?;
    let mic = match wanted.microphone {
        true => Some(LiveInput::open().map_err(|e| format!("Микрофон не открылся ({e}). Снимите «Подмешивать микрофон» в панели «Видео» или подключите вход"))?),
        false => None,
    };
    let stem = recorder::free_stem(&dir, &format!("DJ Mode {}", recorder::clean_stamp(stamp)), "mp4");
    let path = dir.join(format!("{stem}.mp4"));
    let sink = FileSink::create(&path).map_err(|e| format!("Не удалось создать файл: {}", disk_words(&e)))?;
    let part = sink.part.clone();
    let id = st.video_out.sessions.fetch_add(1, Relaxed) + 1;
    let (s, pictures) = Session::new(wanted.capture(id), path);
    let s = Arc::new(s);
    let status = s.status();
    *st.video_out.session.lock().unwrap() = Some(s.clone());
    let _ = app.emit("video-out", &status);
    let app2 = app.clone();
    if let Err(e) = thread::Builder::new().name("video-out".into()).spawn(move || session(app2, s, pictures, sink, mic)) {
        *st.video_out.session.lock().unwrap() = None;
        let _ = std::fs::remove_file(part);
        let _ = app.emit("video-out", Status::default());
        return Err(e.to_string());
    }
    log::info!("recording video, {} lines", wanted.size);
    Ok(status)
}

/// Wait until the session is over.
fn wait_for_end(st: &AppState, s: &Arc<Session>, at_most: Duration) {
    let t = Instant::now();
    while st.video_out.current().is_some_and(|cur| Arc::ptr_eq(&cur, s)) && t.elapsed() < at_most {
        thread::sleep(TURN);
    }
}

/// On quit: a moment to close the file.
pub fn shutdown(app: &AppHandle) {
    let st = app.state::<AppState>();
    let Some(s) = st.video_out.current() else { return };
    s.hurry.store(true, Relaxed);
    s.end();
    wait_for_end(&st, &s, Duration::from_secs(5));
}

// ----------------------------------------------------------- commands --

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct View {
    settings: Settings,
    status: Status,
}

#[tauri::command]
pub fn video_out_get(state: State<AppState>) -> View {
    View { settings: state.settings.lock().unwrap().video_out.clone(), status: state.video_out.current().map(|s| s.status()).unwrap_or_default() }
}

#[tauri::command]
pub fn video_out_set(state: State<AppState>, settings: Settings) -> CmdResult<()> {
    if state.video_out.on() {
        return Err("Идёт запись видео: сменить можно после неё".into());
    }
    let mut s = state.settings.lock().unwrap();
    s.video_out = settings.cleaned();
    settings::save(&state.paths.data, &s);
    Ok(())
}

/// Start recording. `stamp` is the local date and time from the window, for
/// the file name.
#[tauri::command]
pub async fn video_out_start(app: AppHandle, sink: Outlet, stamp: String) -> CmdResult<Status> {
    let Outlet::File = sink;
    blocking(move || start(&app, &stamp)).await
}

/// Stop, and wait for the file (`video-out-ended` tells of it).
#[tauri::command]
pub async fn video_out_stop(app: AppHandle, sink: Outlet) -> CmdResult<()> {
    let Outlet::File = sink;
    blocking(move || {
        let st = app.state::<AppState>();
        if let Some(s) = st.video_out.current() {
            s.end();
            wait_for_end(&st, &s, Duration::from_secs(20));
        }
        Ok(())
    })
    .await
}

/// The session's clock now, ms.
#[tauri::command]
pub fn video_out_clock(state: State<AppState>) -> CmdResult<f64> {
    state.video_out.current().map(|s| s.clock()).ok_or_else(|| "Запись видео уже закончилась".into())
}

/// Compressed pictures, for the session in the header `x-session`.
#[tauri::command]
pub async fn video_out_push(app: AppHandle, request: Request<'_>) -> CmdResult<()> {
    let id = request.headers().get("x-session").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u32>().ok());
    // (Late ones of an earlier session are of no use to this one.)
    let Some(s) = app.state::<AppState>().video_out.current().filter(|s| Some(s.id) == id) else { return Ok(()) };
    let batch = match request.body() {
        InvokeBody::Raw(b) => unpack(b),
        // (How bytes come where the web view cannot send them as they are.)
        InvokeBody::Json(v) => serde_json::from_value::<Vec<u8>>(v.clone()).ok().and_then(|b| unpack(&b)),
    };
    let batch = batch.ok_or("Картинка дошла повреждённой")?;
    // Mostly there is room, and no thread has to wait for it.
    match s.pictures.try_send(batch) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => Ok(()),
        Err(TrySendError::Full(batch)) => blocking(move || s.push(batch)).await,
    }
}

/// The window cannot draw or compress the picture: the session ends, and
/// says why.
#[tauri::command]
pub fn video_out_fail(state: State<AppState>, message: String) {
    if let Some(s) = state.video_out.current() {
        s.fail(message.chars().take(300).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::check;
    use std::io::{Seek, SeekFrom, Write};

    const AVCC: [u8; 19] = [1, 77, 0, 31, 0xFF, 0xE1, 0, 4, 0x67, 77, 0, 31, 1, 0, 4, 0x68, 0xEE, 0x3C, 0x80];

    /// A folder of the test's own.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-avout-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut all: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| name_of(&e.unwrap().path())).collect();
        all.sort();
        all
    }

    fn how(data: &[u8]) -> Packet {
        Packet { at: 0.0, key: false, config: true, data: data.to_vec() }
    }

    /// Picture `k` of a window that draws 30 a second; its bytes say which.
    fn picture(k: u32) -> Packet {
        Packet { at: k as f64 * 1000.0 / 30.0, key: k.is_multiple_of(60), config: false, data: [&[0, 0, 0, 4][..], &k.to_be_bytes()].concat() }
    }

    fn which(b: &[u8], s: &check::Sample) -> u32 {
        u32::from_be_bytes(b[s.data.clone()][4..].try_into().unwrap())
    }

    /// Picture and sound end together, and neither has a hole.
    fn even(f: &check::Film) {
        for t in [&f.picture, &f.sound] {
            assert!(t.samples.windows(2).all(|w| w[0].start + w[0].len == w[1].start));
        }
        assert!((f.picture.secs() - f.sound.secs()).abs() < 1e-4, "{} s of picture, {} s of sound", f.picture.secs(), f.sound.secs());
    }

    /// A film by a made-up clock: the engine's blocks, the window's pictures
    /// a little later than they were drawn, a turn every 10 ms.
    struct Night<D: Disk> {
        film: Film<D>,
        clock: f64,
        rate: u32,
        /// How far the card's clock is off, in parts of a million.
        ppm: f64,
        /// Frames of sound since the engine started last, and when that was.
        played: u64,
        since: f64,
        next: u32,
    }

    impl<D: Disk> Night<D> {
        fn new(rate: u32, sink: FileSink<D>) -> Night<D> {
            let mut film = Film::new(0.0, (1280, 720), AacFrames::new(rate, SOUND_KBPS).unwrap(), rate, sink);
            film.picture(how(&AVCC));
            Night { film, clock: 0.0, rate, ppm: 0.0, played: 0, since: 0.0, next: 0 }
        }

        /// On to `to` ms. `sound`: by ms on the clock; `None`: the engine
        /// stands still.
        fn on(&mut self, to: f64, sound: Option<&dyn Fn(f64) -> f32>) -> Result<(), String> {
            while self.clock < to {
                self.clock += 10.0;
                let per_ms = self.rate as f64 * (1.0 + self.ppm / 1e6) / 1000.0;
                let mut buf = Vec::new();
                while let Some(sound) = sound.filter(|_| (self.played + 512) as f64 <= (self.clock - self.since) * per_ms) {
                    buf.extend((0..512).flat_map(|i| [sound(self.since + (self.played + i) as f64 / per_ms); 2]));
                    self.played += 512;
                }
                if buf.is_empty() {
                    let silence = vec![0.0; self.film.missing(self.clock) * 2];
                    self.film.silence(&silence)?;
                } else {
                    self.film.sound(self.clock, &buf, self.rate)?;
                }
                while picture(self.next).at + 60.0 <= self.clock {
                    self.film.picture(picture(self.next));
                    self.next += 1;
                }
                self.film.flow(false)?;
            }
            Ok(())
        }

        /// The engine starts again, at another rate.
        fn restart(&mut self, rate: u32) {
            (self.rate, self.played, self.since) = (rate, 0, self.clock);
        }

        /// Stopped here; the last pictures come after that.
        fn stop(mut self) -> Saved {
            self.film.close_sound().unwrap();
            for k in self.next..self.next + 4 {
                self.film.picture(picture(k));
            }
            self.film.finish()
        }
    }

    fn hum(ms: f64) -> f32 {
        0.2 * (ms * 0.44 * std::f64::consts::TAU).sin() as f32
    }

    #[test]
    fn settings_of_other_versions() {
        let read = |s: &str| serde_json::from_str::<Settings>(s).unwrap().cleaned();
        assert_eq!(read("{}"), Settings { size: 720, microphone: false });
        assert_eq!(read(r#"{"size":1080,"microphone":true,"service":"youtube"}"#), Settings { size: 1080, microphone: true });
        assert_eq!(read(r#"{"size":2160}"#).size, 720);
        assert_eq!(read(r#"{"size":1080}"#).capture(3), Capture { session: 3, width: 1920, height: 1080, fps: 30, kbps: 6000 });
    }

    /// As src/lib/types.ts has them.
    #[test]
    fn the_window_gets_what_it_expects() {
        let (s, _rx) = Session::new(Settings::default().capture(3), Path::new("Миксы").join("DJ Mode 2026-12-24 21-30.mp4"));
        assert_eq!(
            serde_json::to_value(s.status()).unwrap(),
            serde_json::json!({
                "capture": { "session": 3, "width": 1280, "height": 720, "fps": 30, "kbps": 4500 },
                "file": { "name": "DJ Mode 2026-12-24 21-30.mp4", "folder": "Миксы", "secs": 0.0, "bytes": 0 },
                "fps": 0.0,
                "note": null,
            })
        );
        assert_eq!(serde_json::to_value(Status::default()).unwrap(), serde_json::json!({ "capture": null, "file": null, "fps": 0.0, "note": null }));
        let ended = Ended { sink: Outlet::File, file: "a.mp4".into(), folder: "Миксы".into(), secs: 1.5, bytes: 7, error: None };
        assert_eq!(serde_json::to_value(ended).unwrap(), serde_json::json!({ "sink": "file", "file": "a.mp4", "folder": "Миксы", "secs": 1.5, "bytes": 7, "error": null }));
        assert!(serde_json::from_str::<Outlet>("\"file\"").is_ok() && serde_json::from_str::<Outlet>("\"live\"").is_err());
    }

    #[test]
    fn pictures_come_as_the_window_packs_them() {
        // The bytes of src/video/avframes.test.ts.
        #[rustfmt::skip]
        let bytes = [
            4, 0, 0, 0,  2,  0, 0, 0, 0, 0, 0, 0, 0,  1, 0x4d, 0, 0x1f,
            5, 0, 0, 0,  1,  0, 0, 0, 0, 0, 0x4a, 0x93, 0x40,  0, 0, 0, 1, 0x65,
            0, 0, 0, 0,  0,  0, 0, 0, 0, 0, 0xcf, 0x93, 0x40,
        ];
        let packet = |at, key, config, data: &[u8]| Packet { at, key, config, data: data.to_vec() };
        let want = [packet(0.0, false, true, &[1, 0x4d, 0, 0x1f]), packet(1234.5, true, false, &[0, 0, 0, 1, 0x65]), packet(1267.75, false, false, &[])];
        assert_eq!(unpack(&bytes).unwrap(), want);
        assert_eq!(unpack(&[]), Some(vec![]));
        // Broken off anywhere but between two, it is refused as a whole.
        for n in 1..bytes.len() {
            assert_eq!(unpack(&bytes[..n]).is_some(), n == 17 || n == 35, "{n} bytes");
        }
        let mut odd = bytes;
        odd[4] = 9;
        assert_eq!(unpack(&odd), None);
        let mut never = bytes;
        never[5..13].copy_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(unpack(&never), None);
        let mut long = bytes;
        long[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(unpack(&long), None);
    }

    #[test]
    fn too_few_pictures_are_noticed_after_a_while() {
        let mut p = Pace::default();
        assert_eq!(p.now(9000.0), (0.0, false), "none yet: that is another matter");
        let mut said = Vec::new();
        // 30 a second for five seconds, 10 for eight, then 30 again.
        let mut next = 0.0;
        for t in (0..20_000).step_by(10).map(f64::from) {
            if t >= next {
                p.picture(t);
                next += if (5000.0..13_000.0).contains(&t) { 100.0 } else { 1000.0 / 30.0 };
            }
            let (fps, slow) = p.now(t);
            if t == 4000.0 {
                assert!((fps - 30.0).abs() < 1.0, "{fps}");
            }
            if said.last().is_none_or(|x: &(f64, bool)| x.1 != slow) {
                said.push((t, slow));
            }
        }
        let slow: Vec<bool> = said.iter().map(|x| x.1).collect();
        assert_eq!(slow, [false, true, false]);
        assert!((8000.0..10_500.0).contains(&said[1].0) && (13_000.0..15_000.0).contains(&said[2].0), "{said:?}");
    }

    #[test]
    fn a_card_with_a_clock_of_its_own_stays_with_the_picture() {
        for ppm in [200.0, -200.0] {
            let mut t = Timing::new(0.0);
            let (rate, block) = (48.0 * (1.0 + ppm / 1e6), 512.0);
            let (mut blocks, mut worst) = (0.0, 0.0f64);
            // An hour: 0.7 s apart at the end.
            for turn in 1..360_000 {
                let clock = turn as f64 * 10.0;
                let new = (clock * rate / block).floor() - blocks;
                if new > 0.0 {
                    blocks += new;
                    t.sound(clock, new * block / 48.0);
                }
                if turn % 3 == 0 {
                    let place = t.place(clock).unwrap();
                    worst = worst.max((place - clock * (1.0 + ppm / 1e6)).abs());
                }
                assert_eq!(t.missing(clock), 0.0);
            }
            assert!(worst < 10.0, "{ppm}: {worst} ms off");
        }
    }

    #[test]
    fn silence_stands_in_for_sound_that_does_not_come() {
        let mut t = Timing::new(1000.0);
        // Not one block from the start: from then on it is all silence.
        assert_eq!((t.place(1100.0), t.missing(1300.0)), (None, 0.0));
        let ms = t.missing(1310.0);
        assert_eq!(ms, 310.0);
        t.silence(ms);
        assert_eq!((t.missing(1310.0), t.missing(1320.0)), (0.0, 10.0));
        assert_eq!(t.place(1100.0), Some(100.0));
        // Pictures never go back, nor stand in one place.
        assert_eq!(t.place(1050.0), Some(101.0));
        // The computer slept for an hour: that is not in the film.
        assert_eq!(t.missing(3_600_000.0), 0.0);
        assert_eq!(t.place(3_600_000.0), Some(310.0));
        t.sound(3_600_010.0, 10.0);
        assert!((t.place(3_600_010.0).unwrap() - 320.0).abs() < 1.0);
        // Nor with sound on both sides of it.
        t.sound(7_200_000.0, 10.0);
        assert!((t.place(7_200_000.0).unwrap() - 330.0).abs() < 1.0);
        // Half a second of sound lost: the next picture is with the next sound.
        t.lost();
        t.sound(7_200_510.0, 10.0);
        assert!((t.place(7_200_510.0).unwrap() - 340.0).abs() < 1.0);
    }

    #[test]
    fn pictures_and_sound_go_out_in_order() {
        let mut l = Line::default();
        let at = |p: Option<Piece>| p.map(|p| match p {
            Piece::Picture { at, .. } => ('p', at),
            Piece::Sound { at, .. } => ('s', at),
        });
        l.sounds.extend([0.0, 21.0, 43.0].map(|t| (t, vec![])));
        assert_eq!(at(l.next(false)), None, "a picture may come before it");
        l.pictures.extend([21.0, 30.0].map(|t| (t, false, vec![])));
        let mut got: Vec<_> = std::iter::from_fn(|| at(l.next(false))).collect();
        // (Of the same moment the sound goes first.)
        assert_eq!(got, [('s', 0.0), ('s', 21.0), ('p', 21.0), ('p', 30.0)]);
        // Pictures that stay away do not hold up the sound for ever.
        l.sounds.extend([400.0, 600.0].map(|t| (t, vec![])));
        got = std::iter::from_fn(|| at(l.next(false))).collect();
        assert_eq!(got, [('s', 43.0)]);
        assert_eq!(std::iter::from_fn(|| at(l.next(true))).count(), 2);
    }

    #[test]
    fn a_film_begins_at_a_key_picture_with_a_zero_of_its_own() {
        #[derive(Default)]
        struct Notes(Vec<(char, f64, u8)>);
        impl Sink for Notes {
            fn picture(&mut self, ms: f64, _: bool, data: &[u8]) -> io::Result<()> {
                self.0.push(('p', ms, data[0]));
                Ok(())
            }
            fn sound(&mut self, data: &[u8]) -> io::Result<()> {
                self.0.push(('s', 0.0, data[0]));
                Ok(())
            }
        }
        // Two in one session; the second comes in the middle.
        let (mut first, mut second) = (Seat::new(Notes::default()), Seat::new(Notes::default()));
        for i in 0..12u8 {
            let t = i as f64 * 20.0;
            let pieces = [Piece::Sound { at: t, data: vec![i] }, Piece::Picture { at: t + 5.0, key: i % 4 == 1, data: vec![i] }];
            for p in &pieces {
                first.take(p).unwrap();
                if i >= 6 {
                    second.take(p).unwrap();
                }
            }
        }
        assert_eq!(first.sink.0[..4], [('s', 0.0, 1), ('p', 5.0, 1), ('s', 0.0, 2), ('p', 25.0, 2)]);
        assert_eq!(second.sink.0[..3], [('s', 0.0, 9), ('p', 5.0, 9), ('s', 0.0, 10)]);
        assert_eq!((first.sink.0.len(), second.sink.0.len()), (22, 6));
    }

    /// A click and the picture drawn at that moment are together in the
    /// file, read as a deck reads it; the card is another one by then.
    #[test]
    fn a_flash_and_its_click_stay_together() {
        let dir = folder("click");
        let path = dir.join("film.mp4");
        let mut n = Night::new(44100, FileSink::create(&path).unwrap());
        n.ppm = 150.0;
        const CLICKS: [f64; 2] = [1500.0, 6500.0];
        let sound = |ms: f64| if CLICKS.iter().any(|c| (ms - c).abs() < 0.5) { 0.9 } else { 0.0 };
        n.on(3000.0, Some(&sound)).unwrap();
        // Nothing for a second, then sound at another rate.
        n.on(4000.0, None).unwrap();
        n.restart(48000);
        n.on(8000.0, Some(&sound)).unwrap();
        let saved = n.stop();
        assert_eq!((saved.file.as_str(), &saved.error), ("film.mp4", &None));
        let b = std::fs::read(&path).unwrap();
        assert_eq!(saved.bytes, b.len() as u64);
        let f = check::film(&b, false);
        even(&f);
        assert!(!f.fragmented && (saved.secs - 8.0).abs() < 0.05, "{} s", saved.secs);
        assert_eq!(f.sound.scale, 44100, "as it began");
        // Every picture up to the stop, none from after it.
        let all: Vec<u32> = f.picture.samples.iter().map(|s| which(&b, s)).collect();
        assert_eq!(all, (0..all.len() as u32).collect::<Vec<_>>());
        assert!((238..=241).contains(&all.len()), "{}", all.len());

        let track = dj_engine::decode::decode_file(&path).unwrap();
        let left: Vec<f32> = track.as_slice().unwrap().iter().step_by(2).copied().collect();
        for (click, from) in CLICKS.into_iter().zip([0, 4 * 44100]) {
            let (i, peak) = left[from..].iter().take(4 * 44100).enumerate().fold((0, 0.0f32), |m, (i, x)| if x.abs() > m.1 { (i, x.abs()) } else { m });
            let heard = (from + i) as f64 / 44.1;
            let flash = f.picture.samples.iter().find(|s| picture(which(&b, s)).at + 0.1 >= click).unwrap();
            let seen = flash.start as f64 / 90.0;
            assert!(peak > 0.2 && (seen - heard).abs() < 15.0, "the click at {heard} ms ({peak}), the flash at {seen} ms");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn what_is_on_the_disk_after_a_crash_opens() {
        let dir = folder("crash");
        let mut n = Night::new(48000, FileSink::create(&dir.join("film.mp4")).unwrap());
        n.on(1500.0, Some(&hum)).unwrap();
        // Nothing to play yet, and the name says so.
        assert_eq!(names(&dir), ["film.mp4.part"]);
        n.on(7000.0, Some(&hum)).unwrap();
        assert_eq!(names(&dir), ["film.mp4"]);
        drop(n);
        let b = std::fs::read(dir.join("film.mp4")).unwrap();
        let f = check::film(&b, true);
        assert!(f.fragmented && f.picture.samples.len() == 180, "{}", f.picture.samples.len());
        assert!((f.picture.secs() - 6.0).abs() < 0.05 && (f.sound.secs() - f.picture.secs()).abs() < 0.05);
        // The decks open it as well.
        let secs = dj_engine::decode::decode_file(&dir.join("film.mp4")).unwrap().frames() as f64 / 48000.0;
        assert!((secs - 6.0).abs() < 0.06, "{secs}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A file on a disk with this much room, that takes nothing while `stuck`.
    struct Short {
        file: File,
        room: u64,
        stuck: Arc<AtomicBool>,
    }

    /// `film.mp4` on such a disk.
    fn short(dir: &Path, room: u64) -> (FileSink<Short>, Arc<AtomicBool>) {
        let stuck = Arc::new(AtomicBool::new(false));
        let FileSink { path, part, disk, .. } = FileSink::create(&dir.join("film.mp4")).unwrap();
        let disk = disk.map(|file| Short { file, room, stuck: stuck.clone() });
        (FileSink { path, part, named: false, tried: 0, disk, writer: None }, stuck)
    }

    impl Write for Short {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            while self.stuck.load(Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            let free = self.room.saturating_sub(self.file.stream_position()?) as usize;
            if free == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.file.write(&b[..b.len().min(free)])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Short {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl Disk for Short {
        fn set_len(&mut self, len: u64) -> io::Result<()> {
            self.file.set_len(len)
        }
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_full_disk_ends_the_film_and_keeps_it() {
        let dir = folder("full");
        for (room, left) in [(100_000, true), (700, false), (100, false)] {
            let path = dir.join("film.mp4");
            let mut n = Night::new(48000, short(&dir, room).0);
            let error = n.on(20_000.0, Some(&hum)).unwrap_err();
            assert_eq!(error, "Запись видео остановлена: на диске кончилось место");
            assert!(n.film.broken);
            let saved = n.film.finish();
            assert_eq!(saved.bytes > 0, left, "room for {room}: {saved:?}");
            if !left {
                assert_eq!((names(&dir), saved.file.as_str()), (vec![], ""), "nothing broken is left behind");
                continue;
            }
            let b = std::fs::read(&path).unwrap();
            assert_eq!(b.len() as u64, saved.bytes);
            let f = check::film(&b, false);
            assert!(f.picture.samples.len() >= 120 && (f.sound.secs() - saved.secs).abs() < 1e-6);
            assert!((f.picture.secs() - f.sound.secs()).abs() < 0.05);
            std::fs::remove_file(&path).unwrap();
        }
        // Stopped before the first fragment was due: only then it shows.
        let mut n = Night::new(48000, short(&dir, 5000).0);
        n.on(1000.0, Some(&hum)).unwrap();
        let saved = n.stop();
        assert_eq!((saved.error.as_deref(), saved.bytes, names(&dir)), (Some("Запись видео не сохранена: на диске кончилось место"), 0, vec![]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn another_format_in_the_middle_ends_the_film() {
        let dir = folder("format");
        let path = dir.join("film.mp4");
        let mut n = Night::new(48000, FileSink::create(&path).unwrap());
        n.on(2500.0, Some(&hum)).unwrap();
        // The same again is nothing new: a window that was loaded anew.
        n.film.picture(how(&AVCC));
        n.on(3000.0, Some(&hum)).unwrap();
        let mut other = AVCC;
        other[3] = 40;
        n.film.picture(how(&other));
        assert_eq!(n.on(3100.0, Some(&hum)).unwrap_err(), NEW_FORMAT);
        n.film.close_sound().unwrap();
        let saved = n.film.finish();
        assert_eq!((saved.file.as_str(), saved.error), ("film.mp4", None));
        let f = check::film(&std::fs::read(&path).unwrap(), false);
        even(&f);
        assert!((f.sound.secs() - 3.0).abs() < 0.05, "{} s are kept", f.sound.secs());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Where the made-up engine puts its samples.
    type Feed = Box<dyn FnMut(f32) + Send>;

    /// The sound card of the made-up engine.
    struct Card {
        /// What it runs at, and what the engine says of it: that comes with
        /// the first sound, later than the tap.
        rate: AtomicU32,
        said: AtomicU32,
        feed: Mutex<Option<Feed>>,
        /// Samples a tap holds, and how many were asked for.
        room: usize,
        taps: AtomicU32,
    }

    impl Card {
        fn new(rate: u32, room: usize) -> Card {
            Card { rate: rate.into(), said: rate.into(), feed: Mutex::new(None), room, taps: 0.into() }
        }

        /// Another one: the tap closes.
        fn change(&self, rate: u32) {
            let mut feed = self.feed.lock().unwrap();
            self.rate.store(rate, Relaxed);
            *feed = None;
        }

        /// The 10 ms up to the block `done`, of one long tone.
        fn play(&self, done: u32) {
            if let Some(put) = self.feed.lock().unwrap().as_mut() {
                let rate = self.rate.load(Relaxed);
                self.said.store(rate, Relaxed);
                for i in 0..rate / 50 {
                    put(hum(done as f64 * 10.0 + (i / 2) as f64 * 1000.0 / rate as f64));
                }
            }
        }
    }

    /// The thread itself, in real time: an engine that is a thread too, and
    /// `window` with the session. What it told, and how it ended.
    fn live<D: Disk>(sink: FileSink<D>, card: Card, patience: f64, window: impl FnOnce(&Session, &Card) + Send) -> (Vec<Status>, Ended) {
        let (s, pictures) = Session::new(Settings::default().capture(1), sink.path.clone());
        let told = Mutex::new(Vec::new());
        let over = AtomicBool::new(false);
        let ended = thread::scope(|scope| {
            scope.spawn(|| {
                let (start, mut done) = (Instant::now(), 0u32);
                while !over.load(Relaxed) {
                    while done < start.elapsed().as_millis() as u32 / 10 {
                        done += 1;
                        card.play(done);
                    }
                    thread::sleep(Duration::from_millis(3));
                }
            });
            let win = scope.spawn(|| {
                // (The first encoder of a process may take a second to load.)
                while card.feed.lock().unwrap().is_none() {
                    thread::sleep(Duration::from_millis(1));
                }
                window(&s, &card)
            });
            let hall = Hall {
                tap: &|| {
                    let (mut tx, tap) = RecordTap::pair(card.room);
                    card.taps.fetch_add(1, Relaxed);
                    let said = card.said.load(Relaxed);
                    *card.feed.lock().unwrap() = Some(Box::new(move |x| tx.push(x).unwrap_or(())));
                    Some((tap, said))
                },
                untap: &|| *card.feed.lock().unwrap() = None,
                rate: &|| card.said.load(Relaxed),
                tell: &|st| told.lock().unwrap().push(st.clone()),
                patience,
            };
            let ended = run(&s, pictures, sink, None, &hall);
            over.store(true, Relaxed);
            win.join().unwrap();
            ended
        });
        (told.into_inner().unwrap(), ended)
    }

    fn film_in(dir: &Path) -> FileSink<File> {
        FileSink::create(&dir.join("film.mp4")).unwrap()
    }

    /// Pictures drawn by the session's clock from now to `until`.
    fn draw(s: &Session, until: f64) -> u32 {
        s.push(vec![how(&AVCC)]).unwrap();
        let mut k = 0;
        while s.clock() < until {
            s.push(vec![Packet { at: s.clock(), ..picture(k) }]).unwrap();
            k += 1;
            thread::sleep(Duration::from_millis(33));
        }
        k
    }

    #[test]
    fn a_session_from_start_to_stop() {
        let dir = folder("session");
        let (told, ended) = live(film_in(&dir), Card::new(48000, 1 << 18), 5000.0, |s, _| {
            let k = draw(s, s.clock() + 1000.0);
            let at = s.clock();
            s.end();
            // The window hears of it, and brings the rest out of its encoder.
            thread::sleep(Duration::from_millis(150));
            s.push(vec![Packet { at: at - 1.0, ..picture(k) }]).unwrap();
        });
        assert_eq!((ended.file.as_str(), &ended.error, names(&dir)), ("film.mp4", &None, vec!["film.mp4".to_string()]));
        assert_eq!(ended.folder, dir.to_string_lossy());
        let b = std::fs::read(dir.join("film.mp4")).unwrap();
        let f = check::film(&b, false);
        even(&f);
        assert!((0.6..1.3).contains(&ended.secs) && (f.sound.secs() - ended.secs).abs() < 1e-6, "{} s", ended.secs);
        let all: Vec<u32> = f.picture.samples.iter().map(|s| which(&b, s)).collect();
        assert_eq!(all, (0..all.len() as u32).collect::<Vec<_>>());
        assert!(all.len() > 5);
        // The one that came after the stop is there: it is the last, close
        // to the end.
        let last = f.picture.samples.last().unwrap();
        assert!(last.len as f64 / 90_000.0 < 0.1, "the last picture stays for {} s", last.len as f64 / 90_000.0);
        // While it runs the window is told what to do; then to stop, with
        // the file still being closed.
        let (end, before) = told.split_last().unwrap();
        assert!(before.iter().all(|t| t.capture.is_some() && t.file.is_some() && t.note.is_none()) && before.len() >= 3);
        assert!(before.last().unwrap().file.as_ref().unwrap().secs > 0.2 && before.last().unwrap().fps > 5.0);
        assert!(end.capture.is_none() && end.file.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The card is another one in the middle, and the engine says so only
    /// once it plays: the film goes on with its sound, as fast as it was.
    #[test]
    fn a_card_changed_during_the_session_is_heard_on() {
        let dir = folder("card");
        let taps = AtomicU32::new(0);
        let (_, ended) = live(film_in(&dir), Card::new(44100, 1 << 18), 5000.0, |s, card| {
            draw(s, s.clock() + 700.0);
            card.change(48000);
            draw(s, s.clock() + 900.0);
            taps.store(card.taps.load(Relaxed), Relaxed);
            s.end();
        });
        assert_eq!((&ended.error, taps.load(Relaxed)), (&None, 2));
        let path = dir.join("film.mp4");
        let f = check::film(&std::fs::read(&path).unwrap(), false);
        even(&f);
        assert_eq!(f.sound.scale, 44100);
        let track = dj_engine::decode::decode_file(&path).unwrap();
        let left: Vec<f32> = track.as_slice().unwrap().iter().step_by(2).copied().collect();
        // Half a second near the start, and near the end: 440 Hz in both.
        for part in [&left[4410..][..22050], &left[left.len() - 26460..][..22050]] {
            let waves = part.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            let level = part.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((216..=224).contains(&waves) && level > 0.15, "{waves} waves, {level}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The disk takes nothing for a while: what that costs is said, during
    /// the recording and after it.
    #[test]
    fn what_a_stuck_disk_costs_is_told() {
        let dir = folder("stuck");
        // Pictures: more come than may wait. Sound: more than a tap holds.
        for sound in [false, true] {
            let (sink, stuck) = short(&dir, u64::MAX);
            let (told, ended) = live(sink, Card::new(48000, if sound { 1 << 14 } else { 1 << 20 }), 5000.0, |s, _| {
                draw(s, s.clock() + 400.0);
                assert_eq!(s.lost.load(Relaxed), 0);
                stuck.store(true, Relaxed);
                // A key picture ends a fragment: that is written now.
                s.push(vec![Packet { at: s.clock(), ..picture(0) }]).unwrap();
                thread::sleep(Duration::from_millis(500));
                thread::scope(|scope| {
                    if !sound {
                        scope.spawn(|| (1..=QUEUE as u32 + 1).for_each(|k| s.push(vec![Packet { at: s.clock(), ..picture(k + 60) }]).unwrap()));
                        let from = Instant::now();
                        while s.lost.load(Relaxed) == 0 && from.elapsed() < Duration::from_secs(4) {
                            thread::sleep(TURN);
                        }
                    }
                    stuck.store(false, Relaxed);
                });
                draw(s, s.clock() + 600.0);
                s.end();
            });
            assert_eq!((ended.error.as_deref(), ended.file.as_str()), (Some(GAPS), "film.mp4"), "sound: {sound}");
            let notes: Vec<_> = told.iter().filter(|t| t.capture.is_some()).map(|t| t.note).collect();
            assert!(notes[0].is_none() && notes.last() == Some(&Some(BEHIND)), "{notes:?}");
            // (Sound lost takes its time out of the film: they still end together.)
            even(&check::film(&std::fs::read(dir.join("film.mp4")).unwrap(), false));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_window_that_sends_nothing_or_gives_up() {
        let dir = folder("nothing");
        let live = |patience, window: fn(&Session, &Card)| live(film_in(&dir), Card::new(48000, 1 << 18), patience, window);
        let (_, ended) = live(300.0, |_, _| ());
        assert_eq!((ended.error.as_deref(), ended.file.as_str(), ended.bytes), (Some(NO_PICTURE), "", 0));
        assert_eq!(names(&dir), [""; 0], "an empty file is not left behind");
        // Stopped before the first picture.
        let (_, ended) = live(5000.0, |s, _| s.end());
        assert_eq!((ended.error.as_deref(), names(&dir)), (Some(NOTHING), vec![]));
        // It says what is wrong with it: its words, and the film so far.
        let (_, ended) = live(5000.0, |s, _| {
            draw(s, s.clock() + 600.0);
            s.fail("Кодер системы не справился".into());
            s.fail("и ещё раз".into());
        });
        assert_eq!((ended.error.as_deref(), ended.file.as_str()), (Some("Кодер системы не справился"), "film.mp4"));
        even(&check::film(&std::fs::read(dir.join("film.mp4")).unwrap(), false));
        std::fs::remove_dir_all(&dir).ok();
    }
}
