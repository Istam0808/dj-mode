//! Cue points, loops, beat grid and colour that Serato DJ keeps in the tags
//! of the audio files themselves: "Serato Markers2" (hot cues, saved loops,
//! the track's colour) and "Serato BeatGrid". MP3, AIFF and WAV hold them
//! in ID3v2 GEOB frames; FLAC and Ogg in Vorbis comments, and MP4 in
//! freeform atoms, as base64 of the same frame.

use std::io::{Seek, SeekFrom};
use std::path::Path;

use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::{Frame, FrameFlags, GeneralEncapsulatedObject, Id3v2Tag};
use lofty::mp4::{AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::probe::Probe;

/// A hot cue.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    /// Pad, from 0.
    pub index: usize,
    pub secs: f64,
    pub color: [u8; 3],
    pub name: String,
}

/// A saved loop.
#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub index: usize,
    pub start: f64,
    pub end: f64,
    pub name: String,
    pub locked: bool,
}

/// What Serato keeps for a track.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Serato {
    pub cues: Vec<Cue>,
    pub loops: Vec<Loop>,
    /// The track's colour (None: Serato's default, white).
    pub color: Option<[u8; 3]>,
    /// Grid markers: seconds, and how many beats to the next marker (the
    /// last one has the tempo from there instead).
    pub grid: Vec<(f64, u32)>,
    pub grid_bpm: Option<f64>,
}

impl Serato {
    pub fn is_empty(&self) -> bool {
        self.cues.is_empty() && self.loops.is_empty() && self.color.is_none() && self.grid_bpm.is_none()
    }

    /// The grid markers as tempo markers: seconds and the BPM from there
    /// to the next.
    pub fn tempo_markers(&self) -> Vec<(f64, f64)> {
        let Some(bpm) = self.grid_bpm else { return Vec::new() };
        self.grid
            .iter()
            .enumerate()
            .map(|(i, &(t, beats))| match self.grid.get(i + 1) {
                Some(&(next, _)) if next > t && beats > 0 => (t, 60.0 * beats as f64 / (next - t)),
                _ => (t, bpm),
            })
            .collect()
    }
}

/// Serato's points in the file at `path`, if it has any.
pub fn read(path: &Path) -> Option<Serato> {
    let probe = Probe::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).guess_file_type().ok()?;
    let kind = probe.file_type()?;
    let mut file = probe.into_inner();
    file.seek(SeekFrom::Start(0)).ok()?;
    let opts = ParseOptions::new().read_properties(false).read_cover_art(false).parsing_mode(ParsingMode::Relaxed);
    let (markers, grid) = match kind {
        FileType::Mpeg => id3(lofty::mpeg::MpegFile::read_from(&mut file, opts).ok()?.id3v2()?),
        FileType::Aiff => id3(lofty::iff::aiff::AiffFile::read_from(&mut file, opts).ok()?.id3v2()?),
        FileType::Wav => id3(lofty::iff::wav::WavFile::read_from(&mut file, opts).ok()?.id3v2()?),
        FileType::Flac => vorbis(lofty::flac::FlacFile::read_from(&mut file, opts).ok()?.vorbis_comments()?),
        FileType::Vorbis => vorbis(lofty::ogg::VorbisFile::read_from(&mut file, opts).ok()?.vorbis_comments()),
        FileType::Mp4 => mp4(lofty::mp4::Mp4File::read_from(&mut file, opts).ok()?.ilst()?),
        _ => return None,
    };
    let mut s = Serato::default();
    if let Some(m) = markers {
        markers2(&m, &mut s);
    }
    if let Some(g) = grid {
        beatgrid(&g, &mut s);
    }
    (!s.is_empty()).then_some(s)
}

const MARKERS2: &str = "Serato Markers2";
const BEATGRID: &str = "Serato BeatGrid";

/// The two frames' contents from ID3v2 GEOB frames.
fn id3(tag: &Id3v2Tag) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let (mut markers, mut grid) = (None, None);
    for frame in tag {
        let Frame::Binary(b) = frame else { continue };
        if frame.id_str() != "GEOB" {
            continue;
        }
        let Ok(geob) = GeneralEncapsulatedObject::parse(&b.data, ParsingMode::Relaxed, FrameFlags::default()) else { continue };
        match geob.descriptor.as_deref() {
            Some(MARKERS2) => markers = Some(geob.data),
            Some(BEATGRID) => grid = Some(geob.data),
            _ => {}
        }
    }
    (markers, grid)
}

fn vorbis(c: &VorbisComments) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let markers = c.get("SERATO_MARKERS_V2").or_else(|| c.get("SERATO_MARKERS2"));
    (markers.and_then(|v| wrapped(v, MARKERS2)), c.get("SERATO_BEATGRID").and_then(|v| wrapped(v, BEATGRID)))
}

fn mp4(ilst: &Ilst) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let get = |name: &'static str, what: &str| {
        let atom = ilst.get(&AtomIdent::Freeform { mean: "com.serato.dj".into(), name: name.into() })?;
        atom.data().find_map(|d| match d {
            AtomData::UTF8(s) => wrapped(s, what),
            AtomData::Unknown { data, .. } => wrapped(&String::from_utf8_lossy(data), what),
            _ => None,
        })
    };
    (get("markersv2", MARKERS2), get("beatgrid", BEATGRID))
}

/// Outside ID3, a frame is base64 of its MIME type, file name and
/// description (each ending in a zero), then its contents. (The contents
/// alone, not wrapped, are taken too: they start with the version.)
fn wrapped(value: &str, description: &str) -> Option<Vec<u8>> {
    let raw = base64(value.as_bytes());
    if raw.first() == Some(&1) {
        return Some(raw);
    }
    let mut parts = raw.splitn(4, |&b| b == 0);
    let (_mime, _file, desc, data) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (desc == description.as_bytes()).then(|| data.to_vec())
}

/// "Serato Markers2": a version (1, 1), then base64 of a version and
/// entries — a name ending in a zero, a big-endian length, the data.
fn markers2(frame: &[u8], s: &mut Serato) {
    let Some(text) = frame.strip_prefix(&[1, 1]) else { return };
    let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())];
    let data = base64(text);
    let Some(mut rest) = data.strip_prefix(&[1, 1]) else { return };
    while let Some(end) = rest.iter().position(|&b| b == 0) {
        if end == 0 || rest.len() < end + 5 {
            break;
        }
        let name = &rest[..end];
        let len = u32::from_be_bytes([rest[end + 1], rest[end + 2], rest[end + 3], rest[end + 4]]) as usize;
        let Some(body) = rest.get(end + 5..end + 5 + len) else { break };
        rest = &rest[end + 5 + len..];
        let ms = |at: usize| body.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64 / 1000.0);
        let text = |at: usize| {
            let t = body.get(at..).unwrap_or_default();
            String::from_utf8_lossy(&t[..t.iter().position(|&b| b == 0).unwrap_or(t.len())]).into_owned()
        };
        match name {
            b"CUE" if body.len() >= 12 => s.cues.push(Cue {
                index: body[1] as usize,
                secs: ms(2).unwrap_or_default(),
                color: [body[7], body[8], body[9]],
                name: text(12),
            }),
            b"LOOP" if body.len() >= 20 => s.loops.push(Loop {
                index: body[1] as usize,
                start: ms(2).unwrap_or_default(),
                end: ms(6).unwrap_or_default(),
                locked: body[19] != 0,
                name: text(20),
            }),
            b"COLOR" if body.len() >= 4 => {
                let c = [body[1], body[2], body[3]];
                s.color = (c != [0xff; 3]).then_some(c);
            }
            _ => {}
        }
    }
}

/// "Serato BeatGrid": a version (1, 0), the number of markers, each but the
/// last a position (seconds, f32) and the beats to the next (u32), the last
/// a position and its tempo (f32); then one more byte.
fn beatgrid(frame: &[u8], s: &mut Serato) {
    let Some(body) = frame.strip_prefix(&[1, 0]) else { return };
    let word = |at: usize| body.get(at..at + 4).map(|b| [b[0], b[1], b[2], b[3]]);
    let Some(n) = word(0).map(u32::from_be_bytes) else { return };
    if n == 0 || body.len() < 4 + 8 * n as usize {
        return;
    }
    for i in 0..n as usize {
        let (Some(t), Some(v)) = (word(4 + 8 * i), word(8 + 8 * i)) else { return };
        let t = f32::from_be_bytes(t) as f64;
        if i + 1 < n as usize {
            s.grid.push((t, u32::from_be_bytes(v)));
        } else {
            let bpm = f32::from_be_bytes(v) as f64;
            if !(t.is_finite() && bpm.is_finite() && bpm > 0.0) {
                s.grid.clear();
                return;
            }
            s.grid.push((t, 0));
            s.grid_bpm = Some(bpm);
        }
    }
}

/// Base64 as Serato writes it: line breaks every so often, and the end not
/// always padded. Anything else is skipped.
fn base64(text: &[u8]) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(text.len() * 3 / 4), 0u32, 0);
    for v in text.iter().take_while(|&&c| c != b'=').filter_map(|&c| value(c)) {
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn base64_encode(data: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in data.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..=c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
            for _ in c.len()..3 {
                s.push('=');
            }
        }
        s
    }

    fn entry(name: &str, body: &[u8]) -> Vec<u8> {
        let mut e = name.as_bytes().to_vec();
        e.push(0);
        e.extend((body.len() as u32).to_be_bytes());
        e.extend(body);
        e
    }

    /// A "Serato Markers2" frame as Serato writes it.
    pub fn markers_frame() -> Vec<u8> {
        let mut payload = vec![1, 1];
        payload.extend(entry("COLOR", &[0, 0xcc, 0x00, 0x88]));
        let mut cue = vec![0, 0];
        cue.extend(1500u32.to_be_bytes());
        cue.extend([0, 0xcc, 0, 0, 0, 0]);
        cue.extend(b"Drop\0");
        payload.extend(entry("CUE", &cue));
        let mut cue = vec![0, 3];
        cue.extend(61_250u32.to_be_bytes());
        cue.extend([0, 0, 0xcc, 0, 0, 0, 0]);
        payload.extend(entry("CUE", &cue));
        let mut lp = vec![0, 1];
        lp.extend(8000u32.to_be_bytes());
        lp.extend(12_000u32.to_be_bytes());
        lp.extend([0xff, 0xff, 0xff, 0xff, 0, 0x27, 0xaa, 0xe1, 0, 1]);
        lp.extend("Луп\0".as_bytes());
        payload.extend(entry("LOOP", &lp));
        payload.extend(entry("BPMLOCK", &[0]));
        payload.push(0);
        // Lines of 72, the last group unpadded, then zeros to a fixed size.
        let text = base64_encode(&payload).trim_end_matches('=').to_string();
        let mut frame = vec![1, 1];
        for (i, c) in text.as_bytes().chunks(72).enumerate() {
            if i > 0 {
                frame.push(b'\n');
            }
            frame.extend(c);
        }
        frame.resize(frame.len().max(470), 0);
        frame
    }

    /// A "Serato BeatGrid" frame: 120 BPM from 0.5 s for 64 beats, then
    /// 126 BPM.
    pub fn grid_frame() -> Vec<u8> {
        let mut g = vec![1, 0];
        g.extend(2u32.to_be_bytes());
        g.extend(0.5f32.to_be_bytes());
        g.extend(64u32.to_be_bytes());
        g.extend(32.5f32.to_be_bytes());
        g.extend(126.0f32.to_be_bytes());
        g.push(0);
        g
    }

    pub fn expected() -> Serato {
        Serato {
            cues: vec![
                Cue { index: 0, secs: 1.5, color: [0xcc, 0, 0], name: "Drop".into() },
                Cue { index: 3, secs: 61.25, color: [0, 0xcc, 0], name: String::new() },
            ],
            loops: vec![Loop { index: 1, start: 8.0, end: 12.0, name: "Луп".into(), locked: true }],
            color: Some([0xcc, 0x00, 0x88]),
            grid: vec![(0.5, 64), (32.5, 0)],
            grid_bpm: Some(126.0),
        }
    }

    #[test]
    fn frames_are_read() {
        let mut s = Serato::default();
        markers2(&markers_frame(), &mut s);
        beatgrid(&grid_frame(), &mut s);
        assert_eq!(s, expected());
        assert_eq!(s.tempo_markers(), [(0.5, 120.0), (32.5, 126.0)]);
        // Damaged or foreign data: nothing, and no panic.
        for bad in [&b""[..], &[1, 1], &[1, 1, b'A'], &[2, 1, b'Q', b'Q'], &markers_frame()[..40]] {
            let mut s = Serato::default();
            markers2(bad, &mut s);
            beatgrid(bad, &mut s);
            assert!(s.cues.len() <= 1 && s.grid.is_empty());
        }
        let mut short = grid_frame();
        short.truncate(10);
        let mut s = Serato::default();
        beatgrid(&short, &mut s);
        assert!(s.grid.is_empty() && s.grid_bpm.is_none());
    }

    #[test]
    fn white_is_no_colour() {
        let mut payload = vec![1, 1];
        payload.extend(entry("COLOR", &[0, 0xff, 0xff, 0xff]));
        let mut frame = vec![1, 1];
        frame.extend(base64_encode(&payload).as_bytes());
        let mut s = Serato::default();
        markers2(&frame, &mut s);
        assert_eq!(s.color, None);
    }

    /// Outside ID3: the frame wrapped, then base64 with line breaks.
    pub fn wrapped_value(description: &str, frame: &[u8]) -> String {
        let mut raw = b"application/octet-stream\0\0".to_vec();
        raw.extend(description.as_bytes());
        raw.push(0);
        raw.extend(frame);
        let text = base64_encode(&raw);
        text.as_bytes().chunks(72).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn files_of_every_kind_are_read() {
        use lofty::config::WriteOptions;
        use lofty::id3::v2::{BinaryFrame, FrameId};
        use lofty::TextEncoding;
        let dir = std::env::temp_dir().join(format!("djmode-serato-tags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let audio: Vec<f32> = (0..48000 * 2).map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3).collect();
        let write = |name: &str, format: crate::encode::Format| {
            let path = dir.join(name);
            let mut w = crate::encode::create(&path, format, 16, 48000).unwrap();
            w.write(&audio).unwrap();
            w.finish().unwrap();
            path
        };

        // WAV, with an ID3v2 chunk (as MP3 and AIFF have the same frames).
        let wav = write("a.wav", crate::encode::Format::Wav);
        assert_eq!(read(&wav), None, "no tags, nothing");
        let id3 = || {
            let mut tag = Id3v2Tag::new();
            for (desc, data) in [(MARKERS2, markers_frame()), (BEATGRID, grid_frame())] {
                let geob = GeneralEncapsulatedObject::new(TextEncoding::Latin1, Some("application/octet-stream".into()), None, Some(desc.into()), data);
                let bytes = geob.as_bytes(WriteOptions::default()).unwrap();
                tag.insert(Frame::Binary(BinaryFrame::new(FrameId::Valid("GEOB".into()), bytes)));
            }
            tag
        };
        let mut f = lofty::iff::wav::WavFile::read_from(&mut std::fs::File::open(&wav).unwrap(), ParseOptions::new()).unwrap();
        f.set_id3v2(id3());
        f.save_to_path(&wav, WriteOptions::default()).unwrap();
        assert_eq!(read(&wav), Some(expected()));

        // MP3: silent MPEG-1 Layer III frames (128 kbit/s, 44.1 kHz), the
        // tag before them.
        let mp3 = dir.join("a.mp3");
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        std::fs::write(&mp3, frame.repeat(40)).unwrap();
        let mut f = lofty::mpeg::MpegFile::read_from(&mut std::fs::File::open(&mp3).unwrap(), ParseOptions::new()).unwrap();
        f.set_id3v2(id3());
        f.save_to_path(&mp3, WriteOptions::default()).unwrap();
        assert_eq!(read(&mp3), Some(expected()));

        // FLAC, with Vorbis comments.
        let flac = write("a.flac", crate::encode::Format::Flac);
        let mut f = lofty::flac::FlacFile::read_from(&mut std::fs::File::open(&flac).unwrap(), ParseOptions::new()).unwrap();
        let mut c = VorbisComments::default();
        c.push("SERATO_MARKERS_V2".into(), wrapped_value(MARKERS2, &markers_frame()));
        c.push("SERATO_BEATGRID".into(), wrapped_value(BEATGRID, &grid_frame()));
        f.set_vorbis_comments(c);
        f.save_to_path(&flac, WriteOptions::default()).unwrap();
        assert_eq!(read(&flac), Some(expected()));

        // Ogg, the grid not wrapped and only the markers' other key.
        let ogg = write("a.ogg", crate::encode::Format::Ogg);
        let mut f = lofty::ogg::VorbisFile::read_from(&mut std::fs::File::open(&ogg).unwrap(), ParseOptions::new()).unwrap();
        let c = f.vorbis_comments_mut();
        c.push("serato_markers2".into(), wrapped_value(MARKERS2, &markers_frame()));
        c.push("serato_beatgrid".into(), base64_encode(&grid_frame()));
        f.save_to_path(&ogg, WriteOptions::default()).unwrap();
        assert_eq!(read(&ogg), Some(expected()));

        // M4A, with freeform atoms (AAC from the system's encoder).
        if cfg!(target_os = "macos") {
            use lofty::mp4::Atom;
            let m4a = write("a.m4a", crate::encode::Format::Aac);
            let mut f = lofty::mp4::Mp4File::read_from(&mut std::fs::File::open(&m4a).unwrap(), ParseOptions::new()).unwrap();
            let mut ilst = f.ilst().cloned().unwrap_or_default();
            for (name, desc, frame) in [("markersv2", MARKERS2, markers_frame()), ("beatgrid", BEATGRID, grid_frame())] {
                let ident = AtomIdent::Freeform { mean: "com.serato.dj".into(), name: name.into() };
                ilst.insert(Atom::new(ident, AtomData::UTF8(wrapped_value(desc, &frame))));
            }
            f.set_ilst(ilst);
            f.save_to_path(&m4a, WriteOptions::default()).unwrap();
            assert_eq!(read(&m4a), Some(expected()));
        }

        // Not audio at all.
        std::fs::write(dir.join("x.mp3"), b"nothing here").unwrap();
        assert_eq!(read(&dir.join("x.mp3")), None);
        assert_eq!(read(&dir.join("missing.mp3")), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
