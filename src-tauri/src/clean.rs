//! The track cleaner: stretches of a track cut out, played several times
//! or censored (backwards, without the voice, silent). The file itself is
//! never changed: the edits are kept with the track's points, and "save
//! as a new track" makes a FLAC from them, with the tags, hot cues, loops,
//! Automix points, key, a hand-set grid, timed lyrics and the video
//! editor's overlays carried over.

use std::fs;
use std::path::{Path, PathBuf};

use dj_engine::edit::{self, Edit};
use dj_engine::encode::{self, Format};
use dj_engine::track::STREAM_AFTER_SECS;
use dj_engine::{decode, meta, stems, Beatgrid, Track};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::cues::{self, Poi};
use crate::library::{self, Library};
use crate::overlay::{self, Overlay};
use crate::AppState;

/// Music either side of a stretch the voice is taken out of: the split
/// needs some to tell the voice from the rest.
const VOICE_CONTEXT_SECS: f64 = 1.0;

/// Why this track cannot be edited, if it cannot.
fn why_not(path: &Path, duration: f64) -> Option<&'static str> {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    match ext.as_str() {
        "zip" => Some("Караоке в ZIP не правится: графика CD+G не пойдёт за правками"),
        "mp4" | "m4v" | "mov" | "webm" | "mkv" => Some("Видео не правится: картинка не пойдёт за правками"),
        _ if duration > STREAM_AFTER_SECS => Some("Треки длиннее 20 минут не правятся"),
        _ => None,
    }
}

fn duration_of(st: &AppState, path: &str) -> f64 {
    st.db.track(path).map(|t| t.duration).filter(|d| *d > 0.0).unwrap_or_else(|| meta::read_meta(Path::new(path)).duration)
}

/// Where new tracks go: Music/DJ Mode/Правки.
fn folder(app: &AppHandle) -> PathBuf {
    let music = app.path().audio_dir().or_else(|_| app.path().home_dir().map(|h| h.join("Music"))).unwrap_or_default();
    music.join("DJ Mode").join("Правки")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanInfo {
    pub edits: Vec<Edit>,
    pub why_not: Option<&'static str>,
    /// Where "save as a new track" puts it.
    pub folder: String,
}

#[tauri::command]
pub fn clean_get(app: AppHandle, state: State<AppState>, path: String) -> CleanInfo {
    let p = Path::new(&path);
    CleanInfo {
        edits: cues::load_edits(&state.paths.data, p),
        why_not: why_not(p, duration_of(&state, &path)),
        folder: folder(&app).to_string_lossy().into_owned(),
    }
}

/// Keep the edits for the track (none: forget them).
#[tauri::command]
pub fn clean_save(state: State<AppState>, path: String, edits: Vec<Edit>) -> Result<Vec<Edit>, String> {
    let edits = edit::check(&edits, duration_of(&state, &path))?;
    cues::save_edits(&state.paths.data, Path::new(&path), &edits);
    Ok(edits)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    pub path: String,
    pub title: String,
    /// Seconds.
    pub length: f64,
}

/// A new track from the edits, in the library (`label`: what goes in
/// brackets after the title, "Clean" say).
#[tauri::command]
pub async fn clean_export(app: AppHandle, path: String, edits: Vec<Edit>, label: String) -> Result<Exported, String> {
    tauri::async_runtime::spawn_blocking(move || export(&app, Path::new(&path), &edits, &label)).await.map_err(|e| e.to_string())?
}

fn export(app: &AppHandle, path: &Path, edits: &[Edit], label: &str) -> Result<Exported, String> {
    let st = app.state::<AppState>();
    let dir = folder(app);
    let made = make(path, edits, label, &dir)?;
    carry(&st.paths.data, path, &made.path, &made.edits);
    log::info!("clean: {} edits → {} ({:.1} s)", made.edits.len(), made.path.display(), made.length);

    let own = dir.to_string_lossy().into_owned();
    let library_folder = st.db.folders().into_iter().find(|f| made.path.starts_with(f)).unwrap_or(own);
    let tracks = library::read_tracks(std::slice::from_ref(&made.path), &library_folder, &st.paths.cache, &st.paths.data);
    st.db.import(&Library { folders: vec![library_folder], tracks });
    let _ = app.emit("library-changed", ());
    Ok(Exported { path: made.path.to_string_lossy().into_owned(), title: made.title, length: made.length })
}

/// A new file made from the edits.
struct Made {
    path: PathBuf,
    title: String,
    length: f64,
    /// The edits as checked (in order, inside the track).
    edits: Vec<Edit>,
}

/// The edited track as a FLAC in `dir`, with the original's tags.
fn make(path: &Path, edits: &[Edit], label: &str, dir: &Path) -> Result<Made, String> {
    let m = meta::read_meta(path);
    if let Some(w) = why_not(path, m.duration) {
        return Err(w.into());
    }
    let label: String = label.trim().trim_matches(['(', ')']).chars().take(40).collect();
    let label = if label.trim().is_empty() { "Edit".to_string() } else { label };
    let track = decode::decode_file(path).map_err(|e| format!("Трек не читается: {e}"))?;
    let src = track.as_slice().ok_or("Трек слишком длинный")?;
    let edits = edit::check(edits, track.duration())?;
    if edits.is_empty() {
        return Err("Правок нет: отметьте, что вырезать, повторить или запикать".into());
    }
    let rate = track.sample_rate;
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).max(1);
    let frames = src.len() / 2;
    let reach = (VOICE_CONTEXT_SECS * rate as f64) as usize;
    let mut without_voice = |a: usize, b: usize| -> Option<Vec<f32>> {
        let (wa, wb) = (a.saturating_sub(reach), (b + reach).min(frames));
        let around = Track::new(rate, src.get(wa * 2..wb * 2)?.to_vec());
        let parts = stems::separate(&around, threads, &stems::Job::default())?;
        let voice = parts.render(&around, stems::VOCAL);
        let music = around.as_slice()?;
        Some((a - wa..b - wa).flat_map(|i| [music[i * 2] - voice[i * 2], music[i * 2 + 1] - voice[i * 2 + 1]]).collect())
    };
    let out = edit::render(src, rate, &edits, &mut without_voice);
    let length = (out.len() / 2) as f64 / rate as f64;
    drop(track);

    let name = if m.title.trim().is_empty() { meta::names_from_file(path).1 } else { m.title.trim().to_string() };
    let title = format!("{name} ({label})");
    let file = if m.artist.trim().is_empty() { title.clone() } else { format!("{} - {title}", m.artist.trim()) };
    fs::create_dir_all(dir).map_err(|e| format!("Папка {} не создаётся: {e}", dir.display()))?;
    let dest = dir.join(format!("{}.flac", safe_name(&file)));
    if dest == path {
        return Err("Это и есть сохранённая правка — дайте новой другое название".into());
    }
    let part = dir.join(format!(".{}.part.flac", safe_name(&file)));
    let written = (|| -> std::io::Result<()> {
        let mut w = encode::create(&part, Format::Flac, 24, rate)?;
        for chunk in out.chunks(rate as usize * 2) {
            w.write(chunk)?;
        }
        w.finish()?;
        fs::rename(&part, &dest)
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(format!("Файл не записался: {e}"));
    }
    if let Err(e) = meta::copy_tags(path, &dest, &title) {
        log::warn!("clean: tags not copied to {}: {e}", dest.display());
    }
    Ok(Made { path: dest, title, length, edits })
}

/// A file name from a title: no characters Windows or macOS refuse.
fn safe_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { ' ' } else { c }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s: String = s.chars().take(150).collect();
    let s = s.trim_matches(['.', ' ']).to_string();
    if s.is_empty() { "Правка".into() } else { s }
}

/// Where something on the screen from `start` to `end` of the original is in
/// the new track: without what was cut out of it, and in a repeated stretch
/// the first time only (unless it goes on past it). `None`: too little left.
fn stretch(edits: &[Edit], start: f64, end: f64) -> Option<(f64, f64)> {
    // Looked at a moment inside: edits and overlays both keep to the beats,
    // and an end right where an edit ends belongs to what is before it.
    const INSIDE: f64 = 1e-3;
    let cuts = || edits.iter().filter(|e| e.kind == edit::EditKind::Cut);
    let (mut a, mut b) = (start, end);
    for c in cuts() {
        if (c.start..c.end).contains(&(a + INSIDE)) {
            a = c.end;
        }
    }
    for c in cuts().rev() {
        if (c.start..c.end).contains(&(b - INSIDE)) {
            b = c.start;
        }
    }
    if b <= a {
        return None;
    }
    let moved = |t: f64, look: f64| Some(t + (edit::map(edits, look)? - look));
    let (s, e) = (moved(a, a + INSIDE)?.max(0.0), moved(b, b - INSIDE)?);
    (e - s >= overlay::SHORTEST - 1e-6).then_some((s, e))
}

/// The original's points, grid, key, lyrics and overlays, moved to where
/// they play in the new track.
fn carry(data: &Path, from: &Path, to: &Path, edits: &[Edit]) {
    let f = |t: f64| edit::map(edits, t);
    let poi = cues::load_poi(data, from);
    let moved = Poi {
        cue: poi.cue.and_then(f),
        hot_cues: poi.hot_cues.iter().map(|h| h.and_then(f)).collect(),
        hot_labels: poi.hot_labels.clone(),
        // A loop across an edit would not be the same loop.
        saved_loops: poi
            .saved_loops
            .iter()
            .map(|l| {
                let [a, b] = (*l)?;
                let (x, y) = (f(a)?, f(b)?);
                ((y - x - (b - a)).abs() < 1e-6).then_some([x, y])
            })
            .collect(),
        mix_in: poi.mix_in.and_then(f),
        mix_out: poi.mix_out.and_then(f),
    };
    cues::save_poi(data, to, &moved);
    if let Some(k) = cues::load_key(data, from) {
        cues::save_key(data, to, Some(&k));
    }
    // A constant grid set by hand, moved to its first beat still there:
    // it stays on the music only if what was cut or repeated is whole
    // beats long. Otherwise (and for a floating grid) the analysis finds
    // the new one.
    let whole = |g: &Beatgrid| {
        edits.iter().all(|e| {
            let beats = (e.end - e.start) / g.beat_len();
            matches!(e.kind, edit::EditKind::Censor { .. }) || (beats - beats.round()).abs() * g.beat_len() < 0.005
        })
    };
    if let Some(g) = cues::load_grid(data, from).filter(|g| !g.is_floating() && whole(g)) {
        let beat = g.beat_len();
        let first = (0..100_000).map(|n| (n, g.first_beat + n as f64 * beat)).find_map(|(n, t)| f(t).map(|x| x - n as f64 * beat));
        if let Some(fb) = first {
            cues::save_grid(data, to, Some(Beatgrid::new(g.bpm, fb)));
        }
    }
    if let (Some(text), crate::lyrics::Origin::File | crate::lyrics::Origin::Tag) = crate::lyrics::find(from) {
        if let Some(lrc) = remap_lrc(&text, &|t| edit::map_all(edits, t)) {
            if let Err(e) = fs::write(to.with_extension("lrc"), lrc) {
                log::warn!("clean: lyrics not written: {e}");
            }
        }
    }
    // (Failures are logged there.)
    if let Ok((overlays, _)) = overlay::find(data, &from.to_string_lossy()) {
        let moved: Vec<Overlay> = overlays.into_iter().filter_map(|o| stretch(edits, o.start, o.end).map(|(start, end)| Overlay { start, end, ..o })).collect();
        let _ = overlay::hand_over(data, &to.to_string_lossy(), &moved);
    }
}

/// `[mm:ss.xx]` or `<mm:ss.xx>` at the start of `s`: the time and the rest.
fn stamp_at(s: &str, open: char, close: char) -> Option<(f64, &str)> {
    let inner = s.strip_prefix(open)?;
    let end = inner.find(close)?;
    let (m, sec) = inner[..end].split_once(':')?;
    let (m, sec) = (m.trim().parse::<u32>().ok()?, sec.trim().parse::<f64>().ok()?);
    Some((m as f64 * 60.0 + sec, &inner[end + 1..]))
}

fn stamp(open: char, t: f64, close: char) -> String {
    let cs = (t.max(0.0) * 100.0).round() as u64;
    format!("{open}{:02}:{:02}.{:02}{close}", cs / 6000, cs / 100 % 60, cs % 100)
}

/// Timed lyrics moved with the edits: lines cut out go, lines in a
/// repeated stretch come each time, in order. `None` if nothing is timed.
fn remap_lrc(text: &str, places: &dyn Fn(f64) -> Vec<f64>) -> Option<String> {
    let mut offset = 0.0;
    for row in text.lines() {
        let r = row.trim().to_ascii_lowercase();
        if let Some(v) = r.strip_prefix("[offset:") {
            offset = v.trim_end_matches(']').trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
        }
    }
    let at = |t: f64| places((t - offset).max(0.0));
    let mut head = Vec::new();
    let mut timed: Vec<(f64, String)> = Vec::new();
    for row in text.lines() {
        let row = row.trim_end();
        if row.trim_start().to_ascii_lowercase().starts_with("[offset:") {
            continue;
        }
        let mut rest = row.trim_start();
        let mut times = Vec::new();
        while let Some((t, after)) = stamp_at(rest, '[', ']') {
            times.push(t);
            rest = after;
        }
        if times.is_empty() {
            if timed.is_empty() {
                head.push(row.to_string());
            }
            continue;
        }
        // Each time the line plays (several in a repeated stretch).
        for t in times {
            for (k, x) in at(t).into_iter().enumerate() {
                let mut line = stamp('[', x, ']');
                let mut s = rest;
                while let Some(i) = s.find('<') {
                    line.push_str(&s[..i]);
                    match stamp_at(&s[i..], '<', '>') {
                        Some((w, after)) => {
                            let ws = at(w);
                            if let Some(y) = ws.get(k).or(ws.last()) {
                                line.push_str(&stamp('<', *y, '>'));
                            }
                            s = after;
                        }
                        None => {
                            line.push('<');
                            s = &s[i + 1..];
                        }
                    }
                }
                line.push_str(s);
                timed.push((x, line));
            }
        }
    }
    if timed.is_empty() {
        return None;
    }
    timed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = head.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    for (_, l) in timed {
        out.push_str(&l);
        out.push('\n');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::edit::EditKind;

    #[test]
    fn lyrics_follow_the_edits() {
        let edits = edit::check(
            &[
                Edit { start: 10.0, end: 20.0, kind: EditKind::Cut },
                Edit { start: 30.0, end: 34.0, kind: EditKind::Repeat { times: 2 } },
            ],
            100.0,
        )
        .unwrap();
        let lrc = "[ar:Someone]\n[offset:+500]\n[00:05.50]first line\n[00:15.50]cut out\n[00:31.50]<00:31.50>la <00:32.50>la\n[00:40.50][00:45.50]twice\n";
        let out = remap_lrc(lrc, &|t| edit::map_all(&edits, t)).unwrap();
        assert_eq!(
            out,
            "[ar:Someone]\n[00:05.00]first line\n[00:21.00]<00:21.00>la <00:22.00>la\n[00:25.00]<00:25.00>la <00:26.00>la\n[00:34.00]twice\n[00:39.00]twice\n"
        );
        assert!(remap_lrc("just words, no times", &|t| vec![t]).is_none());
    }

    #[test]
    fn overlays_follow_the_edits() {
        let cut = |start, end| Edit { start, end, kind: EditKind::Cut };
        let twice = Edit { start: 30.0, end: 34.0, kind: EditKind::Repeat { times: 2 } };
        let hush = Edit { start: 50.0, end: 52.0, kind: EditKind::Censor { how: edit::Hide::Silence } };
        // 10 to 20 goes, in two cuts side by side; 30 to 34 plays twice.
        let edits = edit::check(&[cut(10.0, 15.0), cut(15.0, 20.0), twice, hush], 100.0).unwrap();
        for (what, from, to) in [
            ("before the cut", (2.0, 8.0), Some((2.0, 8.0))),
            ("as short as can be", (7.0, 7.0 + overlay::SHORTEST), Some((7.0, 7.1))),
            ("up to it", (2.0, 10.0), Some((2.0, 10.0))),
            ("into it", (8.0, 12.0), Some((8.0, 10.0))),
            ("across it", (8.0, 22.0), Some((8.0, 12.0))),
            ("in it", (11.0, 19.0), None),
            ("all of it", (10.0, 20.0), None),
            ("hardly out of it", (12.0, 20.05), None),
            ("out of it", (12.0, 22.0), Some((10.0, 12.0))),
            ("after it", (22.0, 25.0), Some((12.0, 15.0))),
            ("the repeated part", (30.0, 34.0), Some((20.0, 24.0))),
            ("in the repeated part", (31.0, 33.0), Some((21.0, 23.0))),
            ("up to its end", (28.0, 34.0), Some((18.0, 24.0))),
            ("over it", (28.0, 40.0), Some((18.0, 34.0))),
            ("right after it", (34.0, 40.0), Some((28.0, 34.0))),
            ("over a silenced word", (49.0, 53.0), Some((43.0, 47.0))),
        ] {
            let got = stretch(&edits, from.0, from.1);
            let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6;
            assert!(got.zip(to).map_or(got == to, |(g, t)| near(g, t)), "{what}: {got:?}, not {to:?}");
        }

        // With all the rest of an overlay as it was, under the new file.
        let data = std::env::temp_dir().join(format!("djmode-clean-overlays-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let list: Vec<Overlay> = serde_json::from_str(
            r##"[{"kind":"video","start":12,"end":22,"x":0.2,"y":0.3,"size":0.5,"fadeIn":1,"anim":"zoom","path":"/v/clip.mp4","from":3.5,"fill":"hold"},
                {"kind":"text","start":11,"end":19,"x":0.5,"y":0.5,"size":0.1,"text":"cut out"}]"##,
        )
        .unwrap();
        let (from, to) = (Path::new("/m/a.mp3"), Path::new("/m/a (Edit).flac"));
        overlay::save(&data, "/m/a.mp3", &list).unwrap();
        carry(&data, from, to, &edits);
        assert_eq!(overlay::load(&data, "/m/a (Edit).flac"), [Overlay { start: 10.0, end: 12.0, ..list[0].clone() }]);
        assert_eq!(overlay::load(&data, "/m/a.mp3"), list, "the original keeps its own");
        // Made again after the overlays were taken off: the copy has none.
        overlay::save(&data, "/m/a.mp3", &[]).unwrap();
        carry(&data, from, to, &edits);
        assert_eq!(overlay::load(&data, "/m/a (Edit).flac"), []);
        // Overlays the DJ put on the copy itself are not the original's to take.
        overlay::save(&data, "/m/a (Edit).flac", &list).unwrap();
        carry(&data, from, to, &edits);
        assert_eq!(overlay::load(&data, "/m/a (Edit).flac"), list);
        let _ = fs::remove_dir_all(&data);
    }

    /// A 10 s WAV whose left channel says where it is (t / 20), through
    /// cut, repeat and both kinds of censoring, comes back as a FLAC of the
    /// right length with the samples where they belong; the points move.
    #[test]
    fn a_track_is_edited_into_a_new_file() {
        let dir = std::env::temp_dir().join(format!("djmode-clean-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rate = 8000;
        let samples: Vec<f32> = (0..rate * 10).flat_map(|i| [i as f32 / rate as f32 / 20.0, 0.1]).collect();
        let src = dir.join("Someone - Tune.wav");
        crate::sampler::write_wav(&src, rate, &samples).unwrap();

        let edits = [
            Edit { start: 2.0, end: 3.0, kind: EditKind::Cut },
            Edit { start: 5.0, end: 6.0, kind: EditKind::Repeat { times: 3 } },
            Edit { start: 8.0, end: 8.5, kind: EditKind::Censor { how: edit::Hide::Silence } },
            Edit { start: 9.0, end: 9.5, kind: EditKind::Censor { how: edit::Hide::Voice } },
        ];
        let made = make(&src, &edits, "Edit", &dir.join("out")).unwrap();
        assert_eq!(made.path.file_name().unwrap().to_string_lossy(), "Someone - Tune (Edit).flac");
        assert_eq!(made.title, "Tune (Edit)");
        assert!((made.length - 11.0).abs() < 1e-3, "{}", made.length);
        assert_eq!(meta::read_meta(&made.path).title, "Tune (Edit)");

        let back = decode::decode_file(&made.path).unwrap();
        let out = back.as_slice().unwrap();
        assert_eq!(out.len() / 2, rate as usize * 11);
        let left = |t: f64| out[(t * rate as f64) as usize * 2] * 20.0;
        let near = |a: f32, b: f64| assert!((a as f64 - b).abs() < 2e-3, "{a} vs {b}");
        near(left(1.0), 1.0);
        near(left(2.5), 3.5); // after the cut
        near(left(4.5), 5.5); // first time
        near(left(5.5), 5.5); // second
        near(left(6.5), 5.5); // third
        near(left(7.5), 6.5);
        assert_eq!(left(9.25), 0.0, "silenced"); // 8.25 in the original
        // Without the voice: a steady tone has none, so it stays.
        let kept = left(10.25) as f64; // 9.25 in the original
        assert!((kept - 9.25).abs() < 0.2, "{kept}");
        assert!(out.iter().all(|x| x.is_finite()));

        // Points: hot cues, a loop, Automix, the grid (cut and repeat are
        // whole beats at 120 BPM).
        let data = dir.join("data");
        let poi = Poi {
            cue: Some(0.5),
            hot_cues: vec![Some(1.0), Some(2.5), Some(5.5), Some(9.0)],
            hot_labels: Vec::new(),
            saved_loops: vec![Some([5.0, 6.0]), Some([8.0, 9.0])],
            mix_in: None,
            mix_out: Some(9.5),
        };
        cues::save_poi(&data, &src, &poi);
        cues::save_grid(&data, &src, Some(Beatgrid::new(120.0, 2.25)));
        carry(&data, &src, &made.path, &made.edits);
        let moved = cues::load_poi(&data, &made.path);
        assert_eq!(moved.cue, Some(0.5));
        assert_eq!(&moved.hot_cues[..4], [Some(1.0), None, Some(4.5), Some(10.0)]);
        assert_eq!(&moved.saved_loops[..2], [None, Some([9.0, 10.0])], "a loop that was repeated is no longer one");
        assert_eq!(moved.mix_out, Some(10.5));
        let g = cues::load_grid(&data, &made.path).unwrap();
        assert_eq!((g.bpm, g.first_beat), (120.0, 1.25));
        // Not whole beats: the grid is left to the analysis.
        let odd = edit::check(&[Edit { start: 2.0, end: 2.3, kind: EditKind::Cut }], 10.0).unwrap();
        let other = dir.join("other.flac");
        carry(&data, &src, &other, &odd);
        assert!(cues::load_grid(&data, &other).is_none());

        // Nothing to do, or an edit past another: refused.
        assert!(make(&src, &[], "Edit", &dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(safe_name("AC/DC - Back: In Black? (Clean)"), "AC DC - Back In Black (Clean)");
        assert_eq!(safe_name(" ..."), "Правка");
        assert!(why_not(Path::new("/m/a.zip"), 100.0).is_some());
        assert!(why_not(Path::new("/m/a.mp3"), 30.0 * 60.0).is_some());
        assert!(why_not(Path::new("/m/a.m4a"), 200.0).is_none());
        assert!(why_not(Path::new("/m/a.opus"), 200.0).is_none());
        assert!(why_not(Path::new("/m/a.WebM"), 200.0).is_some_and(|w| w.starts_with("Видео")));
    }
}
