//! Writing a film: an MP4 file with one H.264 picture and one AAC sound
//! (ISO/IEC 14496-12, -14 and -15).
//!
//! A recording has to outlive a crash, so it goes to the disk in fragments
//! of two seconds, each whole in itself: a file cut off anywhere plays up to
//! its last fragment. At the end one index of everything is added and the
//! file becomes an ordinary MP4, which every player and site takes:
//!
//! ```text
//! recording   ftyp  free  moov(empty)  moof mdat  moof mdat …
//! finished    ftyp  mdat(all of it, headers and old index too)  moov
//! ```

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::time::{SystemTime, UNIX_EPOCH};

/// Ticks in a second of the picture's track, the usual ones: milliseconds
/// and every frame rate come out whole.
const TICKS: u64 = 90_000;
/// The movie's own clock, for the lengths in its headers.
const MOVIE_TICKS: u64 = 1000;
/// Samples in one AAC frame.
pub const AAC_FRAME: u64 = 1024;
/// How long the last picture stays when nothing says otherwise (1/30 s).
const LAST_PICTURE: u64 = TICKS / 30;
/// A fragment ends at a key picture. When none comes it ends all the same
/// after this many seconds: a crash must not cost more.
const MAX_FRAGMENT_SECS: u64 = 5;
/// Seconds from 1904, where the format's calendar begins, to 1970.
const FROM_1904: u64 = 2_082_844_800;

const PICTURE_TRACK: u32 = 1;
const SOUND_TRACK: u32 = 2;
/// "Needs no other picture", and "needs others, no place to start from".
const KEY: u32 = 0x0200_0000;
const NOT_KEY: u32 = 0x0101_0000;

/// Where a film is written.
pub trait Disk: Write + Seek {
    /// Cut the file off here.
    fn set_len(&mut self, len: u64) -> io::Result<()>;
    /// Wait until all of it is on the disk itself.
    fn sync(&mut self) -> io::Result<()>;
}

impl Disk for File {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        File::set_len(self, len)
    }
    fn sync(&mut self) -> io::Result<()> {
        match self.sync_data() {
            // (A disk over a network may not be able to: it keeps the order
            // as well as it does. 25: "no such request" for this device.)
            Err(e) if e.kind() == io::ErrorKind::Unsupported || e.kind() == io::ErrorKind::InvalidInput || cfg!(unix) && e.raw_os_error() == Some(25) => Ok(()),
            done => done,
        }
    }
}

/// What a film is made of.
#[derive(Clone, Debug)]
pub struct Head {
    pub width: u16,
    pub height: u16,
    /// How to decode the picture (an AVCDecoderConfigurationRecord).
    pub avcc: Vec<u8>,
    /// How to decode the sound (an AudioSpecificConfig).
    pub asc: [u8; 2],
    pub rate: u32,
}

struct Shot {
    /// In `TICKS` from the start of the film.
    start: u64,
    size: u32,
    key: bool,
}

/// Samples of one track that lie in the file one after another.
struct Chunk {
    at: u64,
    samples: u32,
}

/// What became of a film.
#[derive(Debug)]
pub struct Finished {
    pub secs: f64,
    /// 0: there was nothing to keep.
    pub bytes: u64,
    /// The first thing that went wrong. What is on the disk plays all the
    /// same, up to there.
    pub error: Option<io::Error>,
}

pub struct Mp4Writer<D: Disk> {
    disk: D,
    head: Head,
    created: u64,
    /// Where the film itself starts: a small empty box, room for the header
    /// it gets at the end.
    data_at: u64,
    /// The end of what is whole in the file.
    end: u64,
    fragments: u32,
    /// Every picture and the size of every sound frame; the first `…_in` of
    /// them are in the file, the bytes of the rest wait here.
    shots: Vec<Shot>,
    shots_in: usize,
    picture: Vec<u8>,
    sounds: Vec<u32>,
    sounds_in: usize,
    sound: Vec<u8>,
    picture_chunks: Vec<Chunk>,
    sound_chunks: Vec<Chunk>,
}

impl<D: Disk> Mp4Writer<D> {
    /// A film in an empty file.
    pub fn new(disk: D, head: Head) -> io::Result<Mp4Writer<D>> {
        let created = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) + FROM_1904;
        let mut w = Mp4Writer {
            disk,
            head,
            created,
            data_at: 0,
            end: 0,
            fragments: 0,
            shots: Vec::new(),
            shots_in: 0,
            picture: Vec::new(),
            sounds: Vec::new(),
            sounds_in: 0,
            sound: Vec::new(),
            picture_chunks: Vec::new(),
            sound_chunks: Vec::new(),
        };
        let mut out = Vec::new();
        // (iso5: the fragments count their bytes from their own start.)
        boxed(&mut out, b"ftyp", |b| {
            b.extend(b"isom");
            u32s(b, &[0x200]);
            b.extend(b"isomiso5avc1mp41mp42");
        });
        w.data_at = out.len() as u64;
        boxed(&mut out, b"free", |b| b.extend([0; 8]));
        out.extend(w.index(false));
        w.append(&out)?;
        Ok(w)
    }

    /// Fragments on the disk: with one, there is something to play.
    pub fn fragments(&self) -> u32 {
        self.fragments
    }

    /// Bytes in the file and on their way to it.
    pub fn bytes(&self) -> u64 {
        self.end + (self.picture.len() + self.sound.len()) as u64
    }

    /// The length of the sound so far, which is the film's.
    pub fn secs(&self) -> f64 {
        self.sounds.len() as f64 * AAC_FRAME as f64 / self.head.rate as f64
    }

    fn sound_ticks(&self) -> u64 {
        to_scale(self.sounds.len() as u64 * AAC_FRAME, self.head.rate as u64, TICKS)
    }

    /// The next picture (NAL units, each after its length in four bytes),
    /// shown from `ms` of the film on. The first has to be a key picture; it
    /// is shown from the very start, so that both tracks begin at nought.
    /// On an error the film can still be finished.
    pub fn video(&mut self, ms: f64, key: bool, data: &[u8]) -> io::Result<()> {
        let start = match self.shots.last() {
            Some(last) => ((ms * TICKS as f64 / 1000.0).round() as u64).max(last.start + 1),
            None if key => 0,
            None => return Err(io::Error::new(io::ErrorKind::InvalidInput, "a film starts with a key picture")),
        };
        let waiting = &self.shots[self.shots_in..];
        let full = waiting.first().is_some_and(|s| start - s.start >= MAX_FRAGMENT_SECS * TICKS);
        // Kept before the disk is asked: what could not be written waits.
        let done = if full || (key && !waiting.is_empty()) { self.flush(Some(start)) } else { Ok(()) };
        self.shots.push(Shot { start, size: data.len() as u32, key });
        self.picture.extend_from_slice(data);
        done
    }

    /// The next frame of the sound; each follows right after the last one.
    pub fn audio(&mut self, data: &[u8]) -> io::Result<()> {
        let waiting = (self.sounds.len() - self.sounds_in) as u64;
        // (Only when the pictures have stopped coming.)
        let done = if waiting * AAC_FRAME >= (MAX_FRAGMENT_SECS + 1) * self.head.rate as u64 { self.flush(None) } else { Ok(()) };
        self.sounds.push(data.len() as u32);
        self.sound.extend_from_slice(data);
        done
    }

    /// Close the film: the last picture stays until the sound ends, and the
    /// file becomes an ordinary MP4. After a write error too: then without
    /// what could not be written.
    pub fn finish(mut self) -> Finished {
        let first = self.flush(Some(self.last_tick())).err();
        if first.is_some() {
            // The room its bytes took may be enough for the index.
            self.shots.truncate(self.shots_in);
            self.sounds.truncate(self.sounds_in);
        }
        if self.fragments == 0 {
            return Finished { secs: 0.0, bytes: 0, error: first };
        }
        let second = self.close().err();
        Finished { secs: self.secs(), bytes: self.end, error: first.or(second) }
    }

    /// Where the last picture ends: with the sound. (Only a picture from
    /// after the end of the sound has a length of its own.)
    fn last_tick(&self) -> u64 {
        let sound = self.sound_ticks();
        match self.shots.last() {
            Some(s) if s.start >= sound => s.start + LAST_PICTURE,
            _ => sound,
        }
    }

    /// Write at the end of the file. What does not fit is taken back, so the
    /// file is whole again.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let done = self.disk.seek(SeekFrom::Start(self.end)).and_then(|_| self.disk.write_all(bytes)).and_then(|_| self.disk.flush());
        match done {
            Ok(()) => self.end += bytes.len() as u64,
            Err(_) => {
                let _ = self.disk.set_len(self.end);
            }
        }
        done
    }

    fn patch(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        self.disk.seek(SeekFrom::Start(at))?;
        self.disk.write_all(bytes)?;
        self.disk.flush()
    }

    /// What waits, as a fragment. `next`: when the picture after these
    /// starts. Without it the last one waits on, for how long it stays is
    /// not known yet.
    fn flush(&mut self, next: Option<u64>) -> io::Result<()> {
        let shots = &self.shots[self.shots_in..];
        let shots = if next.is_some() { shots } else { &shots[..shots.len().saturating_sub(1)] };
        let sounds = &self.sounds[self.sounds_in..];
        if shots.is_empty() && sounds.is_empty() {
            return Ok(());
        }
        let picture: usize = shots.iter().map(|s| s.size as usize).sum();
        let mut out = Vec::with_capacity(picture + self.sound.len() + 1024 + shots.len() * 12 + sounds.len() * 4);
        // Where each track's bytes start, counted from this fragment: known
        // once its header is there.
        let (mut picture_at, mut sound_at) = (None, None);
        boxed(&mut out, b"moof", |b| {
            full(b, b"mfhd", 0, 0, |b| u32s(b, &[self.fragments + 1]));
            if let Some(first) = shots.first() {
                boxed(b, b"traf", |b| {
                    full(b, b"tfhd", 0, 0x02_0000, |b| u32s(b, &[PICTURE_TRACK]));
                    full(b, b"tfdt", 1, 0, |b| u64s(b, &[first.start]));
                    // Offset; then for each its length, size and kind.
                    full(b, b"trun", 0, 0x701, |b| {
                        u32s(b, &[shots.len() as u32]);
                        picture_at = Some(b.len());
                        u32s(b, &[0]);
                        for (k, s) in shots.iter().enumerate() {
                            let end = self.shots.get(self.shots_in + k + 1).map(|n| n.start).or(next).unwrap_or(s.start + LAST_PICTURE);
                            u32s(b, &[(end - s.start) as u32, s.size, if s.key { KEY } else { NOT_KEY }]);
                        }
                    });
                });
            }
            if !sounds.is_empty() {
                boxed(b, b"traf", |b| {
                    full(b, b"tfhd", 0, 0x02_0000, |b| u32s(b, &[SOUND_TRACK]));
                    full(b, b"tfdt", 1, 0, |b| u64s(b, &[self.sounds_in as u64 * AAC_FRAME]));
                    full(b, b"trun", 0, 0x201, |b| {
                        u32s(b, &[sounds.len() as u32]);
                        sound_at = Some(b.len());
                        u32s(b, &[0]);
                        u32s(b, sounds);
                    });
                    rolling(b, sounds.len());
                });
            }
        });
        let data = out.len() + 8;
        for (at, start) in [(picture_at, data), (sound_at, data + picture)] {
            if let Some(at) = at {
                out[at..at + 4].copy_from_slice(&(start as u32).to_be_bytes());
            }
        }
        boxed(&mut out, b"mdat", |b| {
            b.extend_from_slice(&self.picture[..picture]);
            b.extend_from_slice(&self.sound);
        });
        let (shots, sounds) = (shots.len(), sounds.len());
        let at = self.end + data as u64;
        self.append(&out)?;
        self.fragments += 1;
        if shots > 0 {
            self.picture_chunks.push(Chunk { at, samples: shots as u32 });
            self.shots_in += shots;
            self.picture.drain(..picture);
        }
        if sounds > 0 {
            self.sound_chunks.push(Chunk { at: at + picture as u64, samples: sounds as u32 });
            self.sounds_in += sounds;
            self.sound.clear();
        }
        Ok(())
    }

    /// From fragments to an ordinary file, in an order that leaves something
    /// to play at every moment.
    fn close(&mut self) -> io::Result<()> {
        let at = self.end;
        let mut index = self.index(true);
        // First as a box players pass over: half an index would confuse them.
        index[4..8].copy_from_slice(b"free");
        self.append(&index)?;
        // The rest makes sense only with the index really on the disk.
        if let Err(e) = self.disk.sync() {
            let _ = self.disk.set_len(at);
            self.end = at;
            return Err(e);
        }
        // Now there are two, and the first with its fragments still counts…
        self.patch(at + 4, b"moov")?;
        // …until all of that is hidden inside the film's data.
        let mut header = Vec::new();
        u32s(&mut header, &[1]);
        header.extend(b"mdat");
        u64s(&mut header, &[at - self.data_at]);
        self.patch(self.data_at, &header)?;
        self.disk.sync()
    }

    /// The film's index: `whole`, or the empty one ahead of the fragments.
    fn index(&self, whole: bool) -> Vec<u8> {
        let (picture_len, sound_len) = if whole { (self.last_tick(), self.sounds.len() as u64 * AAC_FRAME) } else { (0, 0) };
        let rate = self.head.rate as u64;
        let picture_ms = to_scale(picture_len, TICKS, MOVIE_TICKS);
        let sound_ms = to_scale(sound_len, rate, MOVIE_TICKS);
        let mut out = Vec::with_capacity(1024 + if whole { self.shots.len() * 12 + self.sounds.len() * 4 } else { 0 });
        boxed(&mut out, b"moov", |b| {
            full(b, b"mvhd", 1, 0, |b| {
                u64s(b, &[self.created; 2]);
                u32s(b, &[MOVIE_TICKS as u32]);
                u64s(b, &[picture_ms.max(sound_ms)]);
                // At its own speed, at full volume.
                u32s(b, &[0x1_0000, 0x0100_0000, 0, 0]);
                u32s(b, &STRAIGHT);
                u32s(b, &[0; 6]);
                u32s(b, &[SOUND_TRACK + 1]);
            });
            self.track(b, PICTURE_TRACK, picture_ms, TICKS, picture_len, |b| {
                full(b, b"vmhd", 0, 1, |b| u32s(b, &[0, 0]));
                source(b);
                self.picture_table(b, whole, picture_len);
            });
            self.track(b, SOUND_TRACK, sound_ms, rate, sound_len, |b| {
                full(b, b"smhd", 0, 0, |b| u32s(b, &[0]));
                source(b);
                self.sound_table(b, whole);
            });
            if !whole {
                // There are fragments to come, and what holds for each of
                // their samples when they do not say.
                boxed(b, b"mvex", |b| {
                    full(b, b"trex", 0, 0, |b| u32s(b, &[PICTURE_TRACK, 1, LAST_PICTURE as u32, 0, NOT_KEY]));
                    full(b, b"trex", 0, 0, |b| u32s(b, &[SOUND_TRACK, 1, AAC_FRAME as u32, 0, KEY]));
                });
            }
        });
        out
    }

    fn track(&self, b: &mut Vec<u8>, id: u32, ms: u64, scale: u64, len: u64, media: impl FnOnce(&mut Vec<u8>)) {
        let picture = id == PICTURE_TRACK;
        boxed(b, b"trak", |b| {
            // Switched on, part of the film.
            full(b, b"tkhd", 1, 3, |b| {
                u64s(b, &[self.created; 2]);
                u32s(b, &[id, 0]);
                u64s(b, &[ms]);
                u32s(b, &[0, 0, 0, if picture { 0 } else { 0x0100_0000 }]);
                u32s(b, &STRAIGHT);
                let size = if picture { [self.head.width, self.head.height] } else { [0, 0] };
                u32s(b, &size.map(|n| (n as u32) << 16));
            });
            if !picture {
                // From its first sample on, at its own speed. This together
                // with the groups of `rolling` says that there is nothing to
                // skip: players of Apple's drop the first 2112 samples of
                // AAC otherwise, and the sound runs 44 ms ahead.
                boxed(b, b"edts", |b| full(b, b"elst", 0, 0, |b| u32s(b, &[1, ms as u32, 0, 0x1_0000])));
            }
            boxed(b, b"mdia", |b| {
                full(b, b"mdhd", 1, 0, |b| {
                    u64s(b, &[self.created; 2]);
                    u32s(b, &[scale as u32]);
                    u64s(b, &[len]);
                    // Language: "und", none in particular.
                    u16s(b, &[0x55C4, 0]);
                });
                full(b, b"hdlr", 0, 0, |b| {
                    u32s(b, &[0]);
                    b.extend(if picture { b"vide" } else { b"soun" });
                    u32s(b, &[0; 3]);
                    b.extend(if picture { &b"Video\0"[..] } else { b"Sound\0" });
                });
                boxed(b, b"minf", media);
            });
        });
    }

    fn picture_table(&self, b: &mut Vec<u8>, whole: bool, len: u64) {
        let shots = if whole { &self.shots[..] } else { &[] };
        boxed(b, b"stbl", |b| {
            full(b, b"stsd", 0, 0, |b| {
                u32s(b, &[1]);
                boxed(b, b"avc1", |b| {
                    u16s(b, &[0, 0, 0, 1]);
                    u32s(b, &[0; 4]);
                    u16s(b, &[self.head.width, self.head.height]);
                    // 72 dots an inch, one picture in a sample, no name.
                    u32s(b, &[0x48_0000, 0x48_0000, 0]);
                    u16s(b, &[1]);
                    b.extend([0; 32]);
                    u16s(b, &[24, 0xFFFF]);
                    boxed(b, b"avcC", |b| b.extend_from_slice(&self.head.avcc));
                });
            });
            let ends = shots.iter().skip(1).map(|s| s.start).chain([len]);
            runs(b, b"stts", shots.iter().zip(ends).map(|(s, end)| (end - s.start) as u32), |n, _, value| [n, value]);
            full(b, b"stss", 0, 0, |b| {
                let keys: Vec<u32> = shots.iter().zip(1..).filter(|(s, _)| s.key).map(|(_, n)| n).collect();
                u32s(b, &[keys.len() as u32]);
                u32s(b, &keys);
            });
            let sizes: Vec<u32> = shots.iter().map(|s| s.size).collect();
            places(b, &sizes, if whole { &self.picture_chunks } else { &[] });
        });
    }

    fn sound_table(&self, b: &mut Vec<u8>, whole: bool) {
        let sounds = if whole { &self.sounds[..] } else { &[] };
        let bytes: u64 = sounds.iter().map(|&s| s as u64).sum();
        let bits = (bytes * 8 * self.head.rate as u64).checked_div(sounds.len() as u64 * AAC_FRAME).unwrap_or(0) as u32;
        boxed(b, b"stbl", |b| {
            full(b, b"stsd", 0, 0, |b| {
                u32s(b, &[1]);
                boxed(b, b"mp4a", |b| {
                    u16s(b, &[0, 0, 0, 1]);
                    // Two channels of 16 bits (as everyone writes it).
                    u32s(b, &[0, 0, 2 << 16 | 16, 0, self.head.rate << 16]);
                    full(b, b"esds", 0, 0, |b| {
                        // Descriptors within descriptors: a tag, the length
                        // of what is in it, and that.
                        let mut how = vec![0x40, 0x15, 0, 0, 0];
                        u32s(&mut how, &[bits, bits]);
                        how.extend([0x05, 2]);
                        how.extend(self.head.asc);
                        let mut whole = vec![0, 0, 0, 0x04, how.len() as u8];
                        whole.extend(how);
                        whole.extend([0x06, 1, 0x02]);
                        b.extend([0x03, whole.len() as u8]);
                        b.extend(whole);
                    });
                });
            });
            runs(b, b"stts", sounds.iter().map(|_| AAC_FRAME as u32), |n, _, value| [n, value]);
            places(b, sounds, if whole { &self.sound_chunks } else { &[] });
            // One kind of frame: whole with the one before it.
            full(b, b"sgpd", 1, 0, |b| {
                b.extend(b"roll");
                u32s(b, &[2, 1]);
                b.extend((-1i16).to_be_bytes());
            });
            if whole {
                rolling(b, sounds.len());
            }
        });
    }
}

/// The picture as it is: neither turned nor scaled.
const STRAIGHT: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

fn to_scale(n: u64, from: u64, to: u64) -> u64 {
    ((n as u128 * to as u128 + from as u128 / 2) / from as u128) as u64
}

fn u16s(b: &mut Vec<u8>, list: &[u16]) {
    list.iter().for_each(|n| b.extend(n.to_be_bytes()));
}

fn u32s(b: &mut Vec<u8>, list: &[u32]) {
    list.iter().for_each(|n| b.extend(n.to_be_bytes()));
}

fn u64s(b: &mut Vec<u8>, list: &[u64]) {
    list.iter().for_each(|n| b.extend(n.to_be_bytes()));
}

/// A box: its size, its name, and what `inside` puts there.
fn boxed(b: &mut Vec<u8>, name: &[u8; 4], inside: impl FnOnce(&mut Vec<u8>)) {
    let at = b.len();
    u32s(b, &[0]);
    b.extend(name);
    inside(b);
    let size = (b.len() - at) as u32;
    b[at..at + 4].copy_from_slice(&size.to_be_bytes());
}

fn full(b: &mut Vec<u8>, name: &[u8; 4], version: u8, flags: u32, inside: impl FnOnce(&mut Vec<u8>)) {
    boxed(b, name, |b| {
        u32s(b, &[(version as u32) << 24 | flags]);
        inside(b);
    });
}

/// Where a track's data is: in this very file.
fn source(b: &mut Vec<u8>) {
    boxed(b, b"dinf", |b| {
        full(b, b"dref", 0, 0, |b| {
            u32s(b, &[1]);
            full(b, b"url ", 0, 1, |_| {});
        });
    });
}

/// A table of runs of equal values. `row`: how long a run is, its number of
/// the first in it (from 1), and the value.
fn runs<const N: usize>(b: &mut Vec<u8>, name: &[u8; 4], values: impl Iterator<Item = u32>, row: impl Fn(u32, u32, u32) -> [u32; N]) {
    let mut list: Vec<(u32, u32, u32)> = Vec::new();
    for (value, n) in values.zip(1..) {
        match list.last_mut() {
            Some(last) if last.2 == value => last.0 += 1,
            _ => list.push((1, n, value)),
        }
    }
    full(b, name, 0, 0, |b| {
        u32s(b, &[list.len() as u32]);
        list.iter().for_each(|&(len, first, value)| u32s(b, &row(len, first, value)));
    });
}

/// The sizes of a track's samples and where they lie.
fn places(b: &mut Vec<u8>, sizes: &[u32], chunks: &[Chunk]) {
    runs(b, b"stsc", chunks.iter().map(|c| c.samples), |_, first, samples| [first, samples, 1]);
    full(b, b"stsz", 0, 0, |b| {
        u32s(b, &[0, sizes.len() as u32]);
        u32s(b, sizes);
    });
    // (Ahead of fragments the table is empty, and then it has to be the
    // short kind: QuickTime does not open the file otherwise.)
    full(b, if chunks.is_empty() { b"stco" } else { b"co64" }, 0, 0, |b| {
        u32s(b, &[chunks.len() as u32]);
        chunks.iter().for_each(|c| u64s(b, &[c.at]));
    });
}

/// These `n` frames of sound are all of the one kind there is.
fn rolling(b: &mut Vec<u8>, n: usize) {
    full(b, b"sbgp", 0, 0, |b| {
        b.extend(b"roll");
        u32s(b, &[1, n as u32, 1]);
    });
}

/// Reading a film back, for the tests: written from the standard, apart
/// from the code above.
#[cfg(test)]
pub mod check {
    use std::ops::Range;

    #[derive(Clone, Debug, PartialEq)]
    pub struct Sample {
        /// In the track's own ticks.
        pub start: u64,
        pub len: u64,
        pub key: bool,
        pub data: Range<usize>,
    }

    #[derive(Debug, Default)]
    pub struct Track {
        pub scale: u64,
        /// As its header says it.
        pub len: u64,
        /// The one entry of its edit list, if it has that: how long, and
        /// from where in the track.
        pub edit: Option<[u64; 2]>,
        /// Samples said to need the one before them.
        pub rolling: u64,
        pub samples: Vec<Sample>,
    }

    impl Track {
        /// Where its last sample ends, in seconds.
        pub fn secs(&self) -> f64 {
            self.samples.last().map_or(0.0, |s| (s.start + s.len) as f64 / self.scale as f64)
        }
    }

    #[derive(Debug, Default)]
    pub struct Film {
        pub fragmented: bool,
        /// In milliseconds, as the header says it.
        pub ms: u64,
        pub picture: Track,
        pub sound: Track,
    }

    fn n(b: &[u8], at: usize, bytes: usize) -> u64 {
        b[at..at + bytes].iter().fold(0, |n, &x| n << 8 | x as u64)
    }

    /// The boxes in `range`: name and where their insides are. One that
    /// goes past the end is left out (`cut`: allowed at the very end).
    pub fn boxes(b: &[u8], range: Range<usize>, cut: bool) -> Vec<(String, Range<usize>)> {
        let (mut at, mut out) = (range.start, Vec::new());
        while at + 8 <= range.end {
            let name = String::from_utf8_lossy(&b[at + 4..at + 8]).into_owned();
            let (size, head) = match n(b, at, 4) {
                1 => (n(b, at + 8, 8), 16),
                size => (size, 8),
            };
            assert!(size >= head, "{name} at {at} says {size} bytes");
            let end = at + size as usize;
            if end > range.end {
                assert!(cut, "{name} at {at} goes past the end: {end} of {}", range.end);
                return out;
            }
            out.push((name, at + head as usize..end));
            at = end;
        }
        assert!(cut || at == range.end, "{} bytes over", range.end - at);
        out
    }

    fn all(b: &[u8], range: &Range<usize>, name: &str) -> Vec<Range<usize>> {
        boxes(b, range.clone(), false).into_iter().filter(|x| x.0 == name).map(|x| x.1).collect()
    }

    fn one(b: &[u8], range: &Range<usize>, path: &str) -> Range<usize> {
        path.split('/').fold(range.clone(), |r, name| {
            let found = all(b, &r, name);
            assert_eq!(found.len(), 1, "{name} in {path}");
            found[0].clone()
        })
    }

    /// A table of `width` numbers of four bytes in a row, after its count.
    fn table<const N: usize>(b: &[u8], r: &Range<usize>, width: usize) -> Vec<[u64; N]> {
        let count = n(b, r.start + 4, 4) as usize;
        let row = N * width;
        assert_eq!(r.len(), 8 + count * row, "a table of its size");
        (0..count).map(|k| std::array::from_fn(|i| n(b, r.start + 8 + k * row + i * width, width))).collect()
    }

    /// How many samples are in the group of those that need the one before.
    fn rolling(b: &[u8], range: &Range<usize>) -> u64 {
        all(b, range, "sbgp").iter().fold(0, |sum, r| {
            assert_eq!((&b[r.start + 4..r.start + 8], r.len()), (&b"roll"[..], 20));
            assert_eq!((n(b, r.start + 8, 4), n(b, r.start + 16, 4)), (1, 1));
            sum + n(b, r.start + 12, 4)
        })
    }

    fn of_track(b: &[u8], trak: &Range<usize>) -> Track {
        let head = one(b, trak, "mdia/mdhd");
        assert_eq!(b[head.start], 1);
        let table_at = one(b, trak, "mdia/minf/stbl");
        let edit = all(b, trak, "edts").first().map(|r| {
            let list = one(b, r, "elst");
            assert_eq!((n(b, list.start, 8), n(b, list.start + 16, 4), list.len()), (1, 0x1_0000, 20));
            [n(b, list.start + 8, 4), n(b, list.start + 12, 4)]
        });
        if let Some(r) = all(b, &table_at, "sgpd").first() {
            assert_eq!(b[r.clone()], [&[1, 0, 0, 0][..], b"roll", &[0, 0, 0, 2, 0, 0, 0, 1, 0xFF, 0xFF]].concat());
        }
        let mut t = Track { scale: n(b, head.start + 20, 4), len: n(b, head.start + 24, 8), edit, rolling: rolling(b, &table_at), samples: Vec::new() };
        let part = |name| one(b, &table_at, name);
        let mut at = 0;
        let lens: Vec<u64> = table::<2>(b, &part("stts"), 4).into_iter().flat_map(|[count, len]| std::iter::repeat_n(len, count as usize)).collect();
        let sizes = part("stsz");
        assert_eq!(n(b, sizes.start + 4, 4), 0);
        let count = n(b, sizes.start + 8, 4) as usize;
        assert_eq!((sizes.len(), lens.len()), (12 + count * 4, count));
        let keys = all(b, &table_at, "stss").first().map(|r| table::<1>(b, r, 4));
        let runs = table::<3>(b, &part("stsc"), 4);
        let mut sample = 0;
        // The short kind of table, or the long one: never an empty long one,
        // the system's players refuse it.
        let chunks = match all(b, &table_at, "co64").first() {
            Some(r) => table::<1>(b, r, 8),
            None => table::<1>(b, &part("stco"), 4),
        };
        assert_eq!(chunks.is_empty(), !all(b, &table_at, "stco").is_empty());
        for (k, [chunk]) in chunks.into_iter().enumerate() {
            let run = runs.iter().rev().find(|r| r[0] <= k as u64 + 1).unwrap();
            assert_eq!(run[2], 1);
            let mut place = chunk as usize;
            for _ in 0..run[1] {
                let size = n(b, sizes.start + 12 + sample * 4, 4) as usize;
                let key = keys.as_ref().is_none_or(|k| k.contains(&[sample as u64 + 1]));
                t.samples.push(Sample { start: at, len: lens[sample], key, data: place..place + size });
                at += lens[sample];
                place += size;
                sample += 1;
            }
        }
        assert_eq!(sample, count, "every sample is in a chunk");
        t
    }

    /// `cut`: the file may break off anywhere.
    pub fn film(b: &[u8], cut: bool) -> Film {
        let top = boxes(b, 0..b.len(), cut);
        assert_eq!(top[0].0, "ftyp");
        let moov = &top.iter().find(|x| x.0 == "moov").expect("an index").1;
        let traks = all(b, moov, "trak");
        assert_eq!(traks.len(), 2);
        let kind = |r: &Range<usize>| b[one(b, r, "mdia/hdlr").start + 8..][..4].to_vec();
        assert_eq!((kind(&traks[0]), kind(&traks[1])), (b"vide".to_vec(), b"soun".to_vec()));
        let fragmented = !all(b, moov, "mvex").is_empty();
        let ms = n(b, one(b, moov, "mvhd").start + 24, 8);
        let mut film = Film { fragmented, ms, picture: of_track(b, &traks[0]), sound: of_track(b, &traks[1]) };
        if !fragmented {
            return film;
        }
        let mut number = 0;
        for pair in top.windows(2) {
            // (The whole pair, or the data of the fragment is not there.)
            let [(a, moof), (d, mdat)] = pair else { unreachable!() };
            if (a.as_str(), d.as_str()) != ("moof", "mdat") {
                continue;
            }
            number += 1;
            assert_eq!(n(b, one(b, moof, "mfhd").start + 4, 4), number, "numbered in order");
            for traf in all(b, moof, "traf") {
                let head = one(b, &traf, "tfhd");
                assert_eq!(n(b, head.start, 4), 0x02_0000);
                let t = match n(b, head.start + 4, 4) {
                    1 => &mut film.picture,
                    _ => &mut film.sound,
                };
                t.rolling += rolling(b, &traf);
                let mut at = n(b, one(b, &traf, "tfdt").start + 4, 8);
                let run = one(b, &traf, "trun");
                let flags = n(b, run.start, 4);
                let mut place = moof.start - 8 + n(b, run.start + 8, 4) as usize;
                let mut field = run.start + 12;
                for _ in 0..n(b, run.start + 4, 4) {
                    let mut next = |there: bool, usual: u64| {
                        if !there {
                            return usual;
                        }
                        field += 4;
                        n(b, field - 4, 4)
                    };
                    let len = next(flags & 0x100 != 0, 1024);
                    let size = next(flags & 0x200 != 0, 0) as usize;
                    let kind = next(flags & 0x400 != 0, 0);
                    assert!(place >= mdat.start && place + size <= mdat.end, "inside the fragment's data");
                    t.samples.push(Sample { start: at, len, key: kind & 0x1_0000 == 0, data: place..place + size });
                    at += len;
                    place += size;
                }
                assert_eq!(field, run.end);
            }
        }
        film
    }
}

#[cfg(test)]
mod tests {
    use super::check::{boxes, film, Film};
    use super::*;
    use std::io::Cursor;

    impl Disk for Cursor<Vec<u8>> {
        fn set_len(&mut self, len: u64) -> io::Result<()> {
            self.get_mut().truncate(len as usize);
            Ok(())
        }
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A disk with this much room, and all it ever held at the end of each
    /// write: what a crash there would leave.
    #[derive(Default)]
    struct Small {
        file: Cursor<Vec<u8>>,
        room: usize,
        past: Vec<Vec<u8>>,
    }

    impl Write for &mut Small {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let free = self.room - self.file.position() as usize;
            if free == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            // A full disk takes what fits.
            let n = self.file.write(&b[..b.len().min(free)])?;
            self.past.push(self.file.get_ref().clone());
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for &mut Small {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl Disk for &mut Small {
        fn set_len(&mut self, len: u64) -> io::Result<()> {
            Disk::set_len(&mut self.file, len)
        }
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub const AVCC: [u8; 19] = [1, 77, 0, 31, 0xFF, 0xE1, 0, 4, 0x67, 77, 0, 31, 1, 0, 4, 0x68, 0xEE, 0x3C, 0x80];

    fn head() -> Head {
        Head { width: 1280, height: 720, avcc: AVCC.to_vec(), asc: [0x11, 0x90], rate: 48000 }
    }

    /// Bytes that say which sample they are.
    fn bytes(kind: u8, k: usize, len: usize) -> Vec<u8> {
        (0..len).map(|i| kind ^ (k * 31 + i * 7) as u8).collect()
    }

    fn picture(k: usize) -> Vec<u8> {
        bytes(0x55, k, if k.is_multiple_of(60) { 900 } else { 60 + k % 50 })
    }

    fn sound(k: usize) -> Vec<u8> {
        bytes(0xAA, k, 40 + k % 30)
    }

    /// Feed `secs` of a film at 30 a second, a key picture every two
    /// seconds, some moments late as they come from a window.
    fn feed<D: Disk>(w: &mut Mp4Writer<D>, secs: f64) -> io::Result<()> {
        let (mut p, mut s) = (0, 0);
        loop {
            let (at, heard) = (p as f64 * 1000.0 / 30.0, s as f64 * 1024.0 / 48.0);
            if at.min(heard) >= secs * 1000.0 {
                return Ok(());
            }
            if heard <= at {
                w.audio(&sound(s))?;
                s += 1;
            } else {
                w.video(at + (p % 7) as f64, p % 60 == 0, &picture(p))?;
                p += 1;
            }
        }
    }

    /// Every sample has its own bytes, is where it should be in time, and
    /// neither overlaps the next nor leaves a hole.
    fn verify(b: &[u8], f: &Film) {
        for (k, s) in f.picture.samples.iter().enumerate() {
            assert_eq!(b[s.data.clone()], picture(k), "picture {k}");
            let at = if k == 0 { 0.0 } else { k as f64 * 3000.0 + (k % 7) as f64 * 90.0 };
            assert_eq!((s.start, s.key), (at as u64, k % 60 == 0), "picture {k}");
        }
        for (k, s) in f.sound.samples.iter().enumerate() {
            assert_eq!(b[s.data.clone()], sound(k), "sound {k}");
            assert_eq!((s.start, s.len), (k as u64 * 1024, 1024), "sound {k}");
        }
        for t in [&f.picture, &f.sound] {
            assert!(t.samples.windows(2).all(|w| w[0].start + w[0].len == w[1].start));
        }
        // Every frame of the sound is to be heard, from the first on: see
        // `track`.
        assert_eq!(f.sound.edit, Some([if f.fragmented { 0 } else { f.ms }, 0]));
        assert_eq!((f.sound.rolling, f.picture.rolling), (f.sound.samples.len() as u64, 0));
    }

    fn whole(secs: f64) -> Vec<u8> {
        let mut disk = Small { room: usize::MAX, ..Small::default() };
        let mut w = Mp4Writer::new(&mut disk, head()).unwrap();
        feed(&mut w, secs).unwrap();
        let done = w.finish();
        assert!(done.error.is_none());
        assert!((done.secs - secs).abs() < 0.03, "{}", done.secs);
        assert_eq!(done.bytes, disk.file.get_ref().len() as u64);
        disk.file.into_inner()
    }

    #[test]
    fn a_finished_film_is_an_ordinary_file() {
        let b = whole(10.0);
        // Three boxes: nothing of the fragments shows any more.
        let top: Vec<String> = boxes(&b, 0..b.len(), false).into_iter().map(|x| x.0).collect();
        assert_eq!(top, ["ftyp", "mdat", "moov"]);
        let f = film(&b, false);
        assert!(!f.fragmented);
        assert_eq!((f.picture.scale, f.sound.scale), (90000, 48000));
        assert_eq!((f.picture.samples.len(), f.sound.samples.len()), (300, 469));
        verify(&b, &f);
        // Picture and sound end together, and the headers say so.
        assert_eq!(f.sound.len, 469 * 1024);
        assert_eq!(f.picture.len, 469 * 1024 * 90000 / 48000);
        assert_eq!(f.ms, 10005);
        assert!((f.picture.secs() - f.sound.secs()).abs() < 1.0 / 90000.0);
        // The decoders get what they need.
        assert!(b.windows(4 + AVCC.len()).any(|w| w == [&b"avcC"[..], &AVCC].concat()));
        assert!(b.windows(4).any(|w| w == [0x05, 2, 0x11, 0x90]));
    }

    /// The parser of the decks' decoder, which is not ours, agrees.
    #[test]
    fn another_reader_finds_the_same() {
        use symphonia::core::codecs::CodecParameters;
        use symphonia::core::formats::probe::Hint;
        use symphonia::core::io::MediaSourceStream;
        let done = whole(10.0);
        let cut = {
            let mut disk = Small { room: usize::MAX, ..Small::default() };
            let mut w = Mp4Writer::new(&mut disk, head()).unwrap();
            feed(&mut w, 10.0).unwrap();
            drop(w);
            disk.file.into_inner()
        };
        // Broken off inside the last fragment: its header is there, but not
        // all of its data.
        let broken = cut[..cut.len() - 1000].to_vec();
        for (b, pictures, sounds) in [(done, 300, 469), (cut, 240, 376), (broken, 180, 282)] {
            let mine = film(&b, true);
            let stream = MediaSourceStream::new(Box::new(Cursor::new(b)), Default::default());
            let mut r = symphonia::default::get_probe().probe(&Hint::new(), stream, Default::default(), Default::default()).unwrap();
            let ids: Vec<u32> = r.tracks().iter().map(|t| t.id).collect();
            assert_eq!(ids, [1, 2]);
            assert!(matches!(&r.tracks()[0].codec_params, Some(CodecParameters::Video(v)) if (v.width, v.height) == (Some(1280), Some(720))));
            assert!(matches!(&r.tracks()[1].codec_params, Some(CodecParameters::Audio(a)) if a.sample_rate == Some(48000)));
            let mut got = [Vec::new(), Vec::new()];
            while let Ok(Some(p)) = r.next_packet() {
                got[p.track_id as usize - 1].push((p.pts.get() as u64, p.dur.get(), p.data.len()));
            }
            assert_eq!((got[0].len(), got[1].len()), (pictures, sounds));
            for (got, mine) in got.iter().zip([&mine.picture, &mine.sound]) {
                assert!(got.iter().zip(&mine.samples).all(|(g, m)| *g == (m.start, m.len, m.data.len())));
            }
        }
    }

    #[test]
    fn what_a_crash_leaves_plays() {
        let mut disk = Small { room: usize::MAX, ..Small::default() };
        let mut w = Mp4Writer::new(&mut disk, head()).unwrap();
        feed(&mut w, 9.0).unwrap();
        assert_eq!(w.fragments(), 4);
        let before = w.disk.past.len();
        let done = w.finish();
        assert!(done.error.is_none());
        // Killed after any write, also in the middle of the finish…
        let whole = disk.file.get_ref().len();
        for (k, b) in disk.past.iter().enumerate() {
            let f = film(b, true);
            verify(b, &f);
            if k > 0 {
                let secs = f.picture.secs();
                assert!(secs >= (k.min(4) * 2) as f64 - 0.01, "write {k}: {secs} s");
                assert!((f.sound.secs() - secs).abs() < 0.04, "write {k}: {} and {secs} s", f.sound.secs());
            }
            assert_eq!(f.fragmented, b.len() < whole || k + 1 < disk.past.len(), "write {k}");
        }
        assert!(disk.past.len() - before >= 4, "the last fragment, the index, two marks");
        // …or in the middle of a write.
        let b = &disk.past[3];
        let two = disk.past[2].len();
        for cut in (two..b.len()).step_by(97) {
            let f = film(&b[..cut], true);
            verify(b, &f);
            assert_eq!(f.picture.samples.len(), 120, "cut at {cut}");
        }
    }

    #[test]
    fn a_full_disk_keeps_what_was_written() {
        let all = whole(9.0).len();
        let (mut finished, mut left) = (0, 0);
        for room in (3000..all).step_by(1111) {
            let mut disk = Small { room, ..Small::default() };
            let mut w = Mp4Writer::new(&mut disk, head()).unwrap();
            let fed = feed(&mut w, 9.0);
            let fragments = w.fragments();
            let done = w.finish();
            let b = disk.file.get_ref();
            if done.bytes == 0 {
                assert!(fragments == 0 && done.error.is_some(), "room for {room}");
                continue;
            }
            assert_eq!(done.error.unwrap().kind(), io::ErrorKind::StorageFull);
            assert_eq!(b.len() as u64, done.bytes, "nothing half-written behind it");
            // The index fits into the room of the pictures that did not, or
            // the fragments stay as they are.
            let f = film(b, false);
            verify(b, &f);
            if f.fragmented { left += 1 } else { finished += 1 }
            assert!((f.picture.secs() - f.sound.secs()).abs() < 0.04);
            assert!((done.secs - f.sound.secs()).abs() < 1e-6);
            assert!(f.picture.samples.len() >= 60 * fragments as usize);
            assert!(fed.is_err() || fragments == 4);
        }
        assert!(finished > 5 && left > 0, "{finished} finished, {left} left in fragments");
    }

    #[test]
    fn pictures_that_stop_coming_leave_the_last_one() {
        let mut disk = Cursor::new(Vec::new());
        {
            let mut w = Mp4Writer::new(&mut disk, head()).unwrap();
            assert!(w.video(0.0, false, &picture(1)).is_err(), "nothing to start from");
            for k in 0..3 {
                w.video(k as f64 * 40.0, k == 0, &picture(k)).unwrap();
            }
            // Half a minute of sound alone goes to the disk all the same.
            for k in 0..1407 {
                w.audio(&sound(k)).unwrap();
            }
            assert!(w.fragments() >= 4);
            assert!(w.sounds.len() - w.sounds_in <= 48000 * 6 / 1024 + 1);
            // One more, at a time that is already past.
            w.video(80.0, false, &picture(3)).unwrap();
            w.video(30000.0, false, &picture(4)).unwrap();
            assert!(w.finish().error.is_none());
        }
        let b = disk.into_inner();
        let f = film(&b, false);
        let starts: Vec<u64> = f.picture.samples.iter().map(|s| s.start).collect();
        assert_eq!(starts, [0, 3600, 7200, 7201, 2_700_000]);
        assert!(f.picture.samples.iter().enumerate().all(|(k, s)| b[s.data.clone()] == picture(k)));
        assert!((f.picture.secs() - f.sound.secs()).abs() < 1.0 / 90000.0);
    }

    impl Disk for &mut Cursor<Vec<u8>> {
        fn set_len(&mut self, len: u64) -> io::Result<()> {
            Disk::set_len(*self, len)
        }
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A file with a hole of 5 GB in it, without the 5 GB.
    struct Sparse {
        hole: std::ops::Range<u64>,
        data: Vec<u8>,
        at: u64,
    }

    impl Sparse {
        fn place(&self) -> usize {
            assert!(!self.hole.contains(&self.at));
            (if self.at >= self.hole.end { self.at - (self.hole.end - self.hole.start) } else { self.at }) as usize
        }
    }

    impl Write for &mut Sparse {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let at = self.place();
            let end = at + b.len();
            if self.data.len() < end {
                self.data.resize(end, 0);
            }
            self.data[at..end].copy_from_slice(b);
            self.at += b.len() as u64;
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for &mut Sparse {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            let SeekFrom::Start(at) = to else { unreachable!() };
            self.at = at;
            Ok(at)
        }
    }

    impl Disk for &mut Sparse {
        fn set_len(&mut self, _: u64) -> io::Result<()> {
            unreachable!()
        }
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn past_four_gigabytes() {
        const GAP: u64 = 5 << 30;
        let mut disk = Sparse { hole: 0..0, data: Vec::new(), at: 0 };
        let mut w = Mp4Writer::new(&mut disk, head()).unwrap();
        // As if five gigabytes of fragments had gone before.
        w.disk.hole = w.end..w.end + GAP;
        w.end += GAP;
        feed(&mut w, 5.0).unwrap();
        let done = w.finish();
        assert!(done.error.is_none() && done.bytes > GAP);
        // The film's data is one box of 64-bit size with the hole in it…
        let mut b = disk.data;
        let at = b.windows(4).position(|w| w == b"mdat").unwrap();
        let size = u64::from_be_bytes(b[at + 4..at + 12].try_into().unwrap());
        assert_eq!((&b[at - 4..at], size > GAP), (&[0, 0, 0, 1][..], true));
        // …and without it every place in the tables is off by just the hole.
        b[at + 4..at + 12].copy_from_slice(&(size - GAP).to_be_bytes());
        let mut places = 0;
        for at in b.windows(4).enumerate().filter(|w| w.1 == b"co64").map(|w| w.0).collect::<Vec<_>>() {
            let count = u32::from_be_bytes(b[at + 8..at + 12].try_into().unwrap()) as usize;
            for field in (0..count).map(|k| at + 12 + k * 8) {
                let place = u64::from_be_bytes(b[field..field + 8].try_into().unwrap());
                assert!(place > GAP);
                b[field..field + 8].copy_from_slice(&(place - GAP).to_be_bytes());
                places += 1;
            }
        }
        assert_eq!(places, 6, "three fragments, two tracks");
        let f = film(&b, false);
        assert_eq!(f.picture.samples.len(), 150);
        verify(&b, &f);
    }
}
