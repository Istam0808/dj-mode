//! Karaoke censoring: words the audience should not read or hear. On the
//! screens they turn to stars; in the sound the voice (when the track is
//! split into stems) or the whole deck goes quiet while they are sung,
//! found by the lyrics' times.

use std::sync::Arc;

use dj_engine::{Censor, DeckCmd};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::video::DeckMedia;
use crate::{settings, AppState};

/// Most words kept.
const MAX_WORDS: usize = 500;
/// Silence around a word whose time the lyrics give.
const PAD_TIMED: f64 = 0.06;
/// Around a word placed by its line's time alone (a guess).
const PAD_GUESSED: f64 = 0.25;

/// How a word of the list matches a sung word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Matching {
    /// The whole word.
    Word,
    /// Its start (the word and its endings).
    #[default]
    Start,
    /// Anywhere in it.
    Part,
}

/// What censoring does to the sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sound {
    /// Nothing.
    Off,
    /// The voice goes (with stems; without them, everything).
    #[default]
    Voice,
    /// Everything goes.
    Mute,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub on: bool,
    /// The words, as the DJ wrote them.
    pub words: Vec<String>,
    pub matching: Matching,
    /// Stars instead of the words on the screens.
    pub screen: bool,
    pub sound: Sound,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { on: true, words: Vec::new(), matching: Matching::default(), screen: true, sound: Sound::default() }
    }
}

/// A word made comparable: lower case, "ё" as "е", letters and digits only.
fn plain(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).map(|c| if c == 'ё' { 'е' } else { c }).collect()
}

impl Settings {
    /// As kept: each word once, plain, not too many.
    pub fn cleaned(mut self) -> Settings {
        let mut seen = std::collections::HashSet::new();
        self.words = self
            .words
            .iter()
            .flat_map(|w| w.split([',', ';', '\n']))
            .map(|w| w.trim().to_string())
            .filter(|w| !plain(w).is_empty() && seen.insert(plain(w)))
            .take(MAX_WORDS)
            .collect();
        self
    }

    fn list(&self) -> Vec<String> {
        if !self.on {
            return Vec::new();
        }
        self.words.iter().map(|w| plain(w)).filter(|w| !w.is_empty()).collect()
    }
}

/// Matches a word against the list.
struct Matcher {
    words: Vec<String>,
    matching: Matching,
}

impl Matcher {
    fn new(s: &Settings) -> Matcher {
        Matcher { words: s.list(), matching: s.matching }
    }

    fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    fn hits(&self, token: &str) -> bool {
        let t = plain(token);
        !t.is_empty()
            && self.words.iter().any(|w| match self.matching {
                Matching::Word => t == *w,
                Matching::Start => t.starts_with(w.as_str()),
                Matching::Part => t.contains(w.as_str()),
            })
    }
}

/// The words of `text`: where each starts (in chars) and the word.
fn tokens(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut start = 0;
    for (i, c) in text.chars().enumerate() {
        if c.is_alphanumeric() {
            if cur.is_empty() {
                start = i;
            }
            cur.push(c);
        } else if !cur.is_empty() {
            out.push((start, std::mem::take(&mut cur)));
        }
    }
    if !cur.is_empty() {
        out.push((start, cur));
    }
    out
}

/// Lyrics with the listed words in stars; the times ("[01:02.50]",
/// "<01:02.80>") and tags stay as they are.
fn starred(text: &str, m: &Matcher) -> String {
    if m.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let mut close = None;
    let flush = |word: &mut String, out: &mut String| {
        if m.hits(word) {
            out.extend(word.chars().map(|_| '*'));
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if let Some(end) = close {
            out.push(c);
            if c == end || c == '\n' {
                close = None;
            }
            continue;
        }
        if c.is_alphanumeric() {
            word.push(c);
            continue;
        }
        flush(&mut word, &mut out);
        out.push(c);
        close = match c {
            '[' => Some(']'),
            '<' => Some('>'),
            _ => None,
        };
    }
    flush(&mut word, &mut out);
    out
}

/// "mm:ss.xx" (or "mm:ss:xx") in seconds.
fn time(s: &str) -> Option<f64> {
    let (m, rest) = s.split_once(':')?;
    let rest = rest.replacen(':', ".", 1);
    let (m, sec): (f64, f64) = (m.trim().parse().ok()?, rest.trim().parse().ok()?);
    (m >= 0.0 && sec >= 0.0).then_some(m * 60.0 + sec)
}

/// A timed line: when it starts, and its text with any word times.
struct Line {
    t: f64,
    raw: String,
}

fn lines(lrc: &str) -> Vec<Line> {
    let mut offset = 0.0;
    let mut out = Vec::new();
    for row in lrc.lines() {
        let row = row.trim_start();
        if let Some(v) = row.strip_prefix("[offset:").or_else(|| row.strip_prefix("[OFFSET:")) {
            offset = v.trim_end_matches(']').trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            continue;
        }
        let mut times = Vec::new();
        let mut rest = row;
        while let Some(after) = rest.strip_prefix('[') {
            let Some((tag, more)) = after.split_once(']') else { break };
            let Some(t) = time(tag) else { break };
            times.push(t);
            rest = more;
        }
        out.extend(times.into_iter().map(|t| Line { t, raw: rest.to_string() }));
    }
    for l in &mut out {
        l.t = (l.t - offset).max(0.0);
    }
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    // Word times move with the offset too.
    for l in &mut out {
        l.raw = shift_words(&l.raw, offset);
    }
    out
}

/// A line's text with its word times moved earlier by `offset`.
fn shift_words(raw: &str, offset: f64) -> String {
    if offset == 0.0 {
        return raw.to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.split_once('>').and_then(|(tag, more)| Some((time(tag)?, more))) {
            Some((t, more)) => {
                let t = (t - offset).max(0.0);
                out.push_str(&format!("<{:02}:{:05.2}>", (t / 60.0) as u32, t % 60.0));
                rest = more;
            }
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The line's text in timed pieces: (start, text), the first maybe
/// untimed (from the line's start).
fn pieces(line: &Line) -> (Vec<(f64, String)>, bool) {
    let mut out = Vec::new();
    let mut rest = line.raw.as_str();
    let mut at = line.t;
    let mut timed = false;
    while let Some(i) = rest.find('<') {
        let tag = rest[i + 1..].split_once('>').and_then(|(tag, more)| Some((time(tag)?, more)));
        let Some((t, more)) = tag else { break };
        out.push((at, rest[..i].to_string()));
        (at, rest, timed) = (t, more, true);
    }
    out.push((at, rest.to_string()));
    out.retain(|(_, text)| !text.trim().is_empty());
    // Word times far from the line's own (a line given several times
    // keeps the first one's): placed by length instead.
    if timed && out.first().is_some_and(|p| (p.0 - line.t).abs() > 2.0) {
        let text: String = out.into_iter().map(|p| p.1).collect();
        return (vec![(line.t, text)], false);
    }
    (out, timed)
}

/// When the listed words are sung, by the lyrics' times: seconds of the
/// track, in order and apart. Exact when the lyrics time each word; else
/// each word gets its share of the line by length.
pub fn zones(lrc: &str, s: &Settings) -> Vec<(f64, f64)> {
    let m = Matcher::new(s);
    if m.is_empty() || s.sound == Sound::Off {
        return Vec::new();
    }
    let lines = lines(lrc);
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let end = lines.get(i + 1).map_or(line.t + 5.0, |n| n.t.max(line.t));
        let (parts, timed) = pieces(line);
        for (k, (start, text)) in parts.iter().enumerate() {
            let chars = text.chars().count().max(1) as f64;
            let (span, pad) = if timed {
                let next = parts.get(k + 1).map_or(end.min(start + 1.0 + chars * 0.08), |p| p.0);
                ((next - start).max(0.1), PAD_TIMED)
            } else {
                // Sung at about 11 letters a second, not past the next line.
                ((end - start).min(chars * 0.09 + 0.8).max(0.3), PAD_GUESSED)
            };
            for (at, word) in tokens(text) {
                if m.hits(&word) {
                    let len = word.chars().count() as f64;
                    let a = start + span * at as f64 / chars - pad;
                    let b = start + span * (at as f64 + len) / chars + pad;
                    out.push((a.max(0.0), b));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for z in out {
        match merged.last_mut() {
            Some(last) if z.0 <= last.1 + 0.05 => last.1 = last.1.max(z.1),
            _ => merged.push(z),
        }
    }
    merged
}

fn current(st: &AppState) -> Settings {
    st.settings.lock().unwrap().censor.clone()
}

/// The deck's media as the screens get it: lyrics in stars where asked.
pub fn shown(st: &AppState, mut m: DeckMedia) -> DeckMedia {
    let s = current(st);
    if s.screen {
        let matcher = Matcher::new(&s);
        if !matcher.is_empty() {
            m.lyrics = m.lyrics.map(|l| starred(&l, &matcher));
        }
    }
    m
}

/// Tell the engine when the deck's track is to be quiet.
pub fn send(st: &AppState, deck: usize, m: &DeckMedia) {
    let s = current(st);
    let zones = m.lyrics.as_deref().map(|l| zones(l, &s)).unwrap_or_default();
    if !zones.is_empty() {
        log::info!("censoring deck {deck}: {} stretches, {}", zones.len(), if s.sound == Sound::Voice { "the voice" } else { "everything" });
    }
    let censor = (!zones.is_empty()).then(|| Arc::new(Censor { track_id: m.track_id, zones, voice: s.sound == Sound::Voice }));
    st.engine.deck(deck, DeckCmd::SetCensor(censor));
}

/// The settings changed: the screens and the decks follow.
fn refresh(app: &AppHandle, st: &AppState) {
    let media = st.video.all_media();
    for (deck, m) in media.into_iter().enumerate() {
        if m.path.is_empty() {
            continue;
        }
        send(st, deck, &m);
        crate::video::announce(app, deck, shown(st, m));
    }
    let _ = app.emit("censor-settings", current(st));
}

fn store(app: &AppHandle, st: &AppState, s: Settings) {
    {
        let mut all = st.settings.lock().unwrap();
        all.censor = s;
        settings::save(&st.paths.data, &all);
    }
    refresh(app, st);
}

/// Censoring on or off (the action language's `censor`).
pub fn set_on(app: &AppHandle, on: bool) {
    let st = app.state::<AppState>();
    let s = Settings { on, ..current(&st) };
    store(app, &st, s);
}

/// Censoring is on (with words to censor).
pub fn is_on(st: &AppState) -> bool {
    current(st).on
}

#[tauri::command]
pub fn censor_get(state: State<AppState>) -> Settings {
    current(&state)
}

#[tauri::command]
pub fn censor_set(app: AppHandle, state: State<AppState>, settings: Settings) -> Settings {
    let s = settings.cleaned();
    store(&app, &state, s.clone());
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(words: &[&str], matching: Matching) -> Settings {
        Settings { words: words.iter().map(|w| w.to_string()).collect(), matching, ..Settings::default() }
    }

    #[test]
    fn words_turn_to_stars_and_times_stay() {
        let s = with(&["Darn", "хрен"], Matching::Start);
        let m = Matcher::new(&s);
        let lrc = "[ar:Darn Band]\n[00:01.00]Oh darn it, darned again\n[00:04.00]<00:04.00>Хрен <00:04.50>знает, ХРЕНОВО\n";
        assert_eq!(
            starred(lrc, &m),
            "[ar:Darn Band]\n[00:01.00]Oh **** it, ****** again\n[00:04.00]<00:04.00>**** <00:04.50>знает, *******\n"
        );
        // A whole word only.
        let m = Matcher::new(&with(&["darn"], Matching::Word));
        assert_eq!(starred("darn darned undarn", &m), "**** darned undarn");
        // Anywhere in a word; "ё" is "е".
        let m = Matcher::new(&with(&["дарн", "ёж"], Matching::Part));
        assert_eq!(starred("Андарны ежи", &m), "******* ***");
        // Off: as it was.
        let off = Settings { on: false, ..with(&["darn"], Matching::Word) };
        assert_eq!(starred("darn", &Matcher::new(&off)), "darn");
    }

    #[test]
    fn the_time_of_a_word_comes_from_the_lyrics() {
        let s = with(&["darn"], Matching::Word);
        // Timed words: exact, a little either side.
        let z = zones("[00:10.00]<00:10.00>oh <00:10.40>darn <00:10.90>it\n[00:14.00]next", &s);
        assert_eq!(z.len(), 1);
        assert!((z[0].0 - 10.34).abs() < 1e-9 && (z[0].1 - 10.86).abs() < 1e-9, "{z:?}");
        // Lines only: the word's share of the line, more either side.
        let z = zones("[00:20.00]oh darn it\n[00:30.00]next", &s);
        assert_eq!(z.len(), 1);
        let span: f64 = 10.0f64.min(10.0 * 0.09 + 0.8);
        let (a, b) = (20.0 + span * 3.0 / 10.0 - PAD_GUESSED, 20.0 + span * 7.0 / 10.0 + PAD_GUESSED);
        assert!((z[0].0 - a).abs() < 1e-9 && (z[0].1 - b).abs() < 1e-9, "{z:?} vs {a} {b}");
        // The offset moves everything (a positive one: sooner), words too;
        // a line given twice is censored twice; close words merge.
        let z = zones("[offset:+500]\n[00:10.00][00:40.00]<00:10.40>darn <00:10.70>darn\n[00:50.00]x", &s);
        assert_eq!(z.len(), 2, "{z:?}");
        assert!((z[0].0 - (9.9 - PAD_TIMED)).abs() < 1e-9, "{z:?}");
        assert!(z[1].0 > 39.0 && z[1].1 < 41.5, "{z:?}");
        // Nothing to censor, or sound left alone.
        assert!(zones("[00:01.00]fine words", &s).is_empty());
        assert!(zones("[00:01.00]darn", &Settings { sound: Sound::Off, ..s.clone() }).is_empty());
        assert!(zones("darn without times", &s).is_empty());
    }

    #[test]
    fn the_list_is_kept_clean() {
        let s = Settings { words: vec!["  Darn, heck ".into(), "darn".into(), "".into(), "!!".into(), "ёлки\nпалки".into()], ..Settings::default() }.cleaned();
        assert_eq!(s.words, ["Darn", "heck", "ёлки", "палки"]);
        let s: Settings = serde_json::from_str(r#"{"words":["a"],"matching":"part","sound":"mute"}"#).unwrap();
        assert!(s.on && s.screen && s.matching == Matching::Part && s.sound == Sound::Mute);
    }
}
