//! Automatic scratches: which patterns there are (built in and the DJ's
//! own), which pad plays which, and playing them. The engine does the sound
//! (see [`dj_engine::scratch`]).

use std::sync::Mutex;

use dj_engine::scratch::{built_in, Pattern, PatternError, Stroke};
use dj_engine::{DeckCmd, ScratchRun};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{check_deck, letter, CmdResult, NO_ANSWER};
use crate::{settings, AppState};

pub const PADS: usize = 8;
/// The DJ's own patterns kept at most.
const MAX_USER: usize = 64;
const NAME_CHARS: usize = 24;
/// The run the pattern editor plays (those of the pads are 0…7).
const TRY: u32 = 100;

/// A pattern of the DJ's own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PatternDef {
    /// Empty: a new one.
    pub id: String,
    pub name: String,
    pub strokes: Vec<Stroke>,
    /// Where the fader is closed: from, to (beats).
    pub closed: Vec<[f64; 2]>,
}

impl PatternDef {
    fn compiled(&self) -> CmdResult<Pattern> {
        Pattern::new(&self.strokes, &self.closed).map_err(|e| refusal(&e).to_string())
    }
}

fn refusal(e: &PatternError) -> &'static str {
    match e {
        PatternError::Empty => "В скретче нет ни одного движения",
        PatternError::TooMany => "Слишком много точек",
        PatternError::BadStroke => "Движение в скретче — от 1/64 до 16 долей, не дальше 4 долей пластинки",
        PatternError::TooLong => "Скретч длиннее 16 долей",
        PatternError::TooFast => "Слишком быстрое движение: не больше 8 долей пластинки за долю",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The pattern on each pad, by id.
    pub pads: Vec<String>,
    /// The track is heard under the scratch.
    pub over: bool,
    /// Start on the beat.
    pub quantize: bool,
    pub user: Vec<PatternDef>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { pads: own_pads(), over: false, quantize: true, user: Vec::new() }
    }
}

/// The built-in patterns, each on the pad of its place.
fn own_pads() -> Vec<String> {
    built_in().iter().take(PADS).map(|b| b.id.to_string()).collect()
}

fn is_built_in(id: &str) -> bool {
    built_in().iter().any(|b| b.id == id)
}

/// On one line, trimmed, not too long.
fn clean_name(name: &str) -> String {
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_CHARS).collect();
    name.trim_end().to_string()
}

impl Settings {
    /// Only what can be played, and a pattern on each of the pads.
    pub fn cleaned(mut self) -> Settings {
        let mut seen = std::collections::HashSet::new();
        self.user.retain(|p| !p.id.is_empty() && !is_built_in(&p.id) && p.compiled().is_ok() && seen.insert(p.id.clone()));
        self.user.truncate(MAX_USER);
        for p in &mut self.user {
            p.name = clean_name(&p.name);
        }
        let mut pads = own_pads();
        for (pad, id) in pads.iter_mut().zip(&self.pads) {
            if self.knows(id) {
                pad.clone_from(id);
            }
        }
        self.pads = pads;
        self
    }

    fn knows(&self, id: &str) -> bool {
        is_built_in(id) || self.user.iter().any(|p| p.id == id)
    }

    fn pattern(&self, id: &str) -> CmdResult<Pattern> {
        if let Some(b) = built_in().iter().find(|b| b.id == id) {
            return Pattern::new(b.strokes, b.closed).map_err(|e| refusal(&e).to_string());
        }
        self.user.iter().find(|p| p.id == id).ok_or("Нет такого скретча")?.compiled()
    }

    fn change(&mut self, c: Change) -> CmdResult<()> {
        if let Some(pads) = c.pads {
            if pads.len() != PADS {
                return Err(format!("Нужно {PADS} пэдов"));
            }
            self.pads = pads;
        }
        self.over = c.over.unwrap_or(self.over);
        self.quantize = c.quantize.unwrap_or(self.quantize);
        Ok(())
    }

    /// Keep a pattern (a new one, or over the one with its id), on a pad
    /// too if asked. Returns its id.
    fn keep(&mut self, mut p: PatternDef, pad: Option<usize>) -> CmdResult<String> {
        if is_built_in(&p.id) {
            return Err("Встроенный скретч не меняется — сохраните копию".into());
        }
        if pad.is_some_and(|i| i >= PADS) {
            return Err("Нет такого пэда".into());
        }
        p.compiled()?;
        p.name = clean_name(&p.name);
        let at = self.user.iter().position(|u| u.id == p.id);
        if at.is_none() && self.user.len() >= MAX_USER {
            return Err(format!("Больше {MAX_USER} скретчей не сохранить"));
        }
        if at.is_none() {
            // (Also one deleted while the editor had it open.)
            let n = (1..).find(|n| !self.knows(&format!("u{n}"))).unwrap_or(0);
            p.id = format!("u{n}");
        }
        if p.name.is_empty() {
            p.name = "Без названия".into();
        }
        let id = p.id.clone();
        match at {
            Some(i) => self.user[i] = p,
            None => self.user.push(p),
        }
        if let Some(i) = pad {
            self.pads[i].clone_from(&id);
        }
        Ok(id)
    }

    /// (A pad it was on gets the built-in of its place: see `cleaned`.)
    fn forget(&mut self, id: &str) -> CmdResult<()> {
        if is_built_in(id) {
            return Err("Встроенный скретч не удалить".into());
        }
        self.user.retain(|p| p.id != id);
        Ok(())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Change {
    pads: Option<Vec<String>>,
    over: Option<bool>,
    quantize: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatternView {
    id: String,
    name: String,
    built_in: bool,
    strokes: Vec<Stroke>,
    closed: Vec<[f64; 2]>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    patterns: Vec<PatternView>,
    pads: Vec<String>,
    over: bool,
    quantize: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    id: String,
    view: View,
}

fn view(s: &Settings) -> View {
    let ours = built_in().iter().map(|b| PatternView { id: b.id.into(), name: b.name.into(), built_in: true, strokes: b.strokes.to_vec(), closed: b.closed.to_vec() });
    let own = s.user.iter().cloned().map(|p| PatternView { id: p.id, name: p.name, built_in: false, strokes: p.strokes, closed: p.closed });
    View { patterns: ours.chain(own).collect(), pads: s.pads.clone(), over: s.over, quantize: s.quantize }
}

fn current(st: &AppState) -> Settings {
    st.settings.lock().unwrap().scratch.clone()
}

/// Tell the scripts and the window how things stand (never with the
/// settings locked).
pub fn tell(app: &AppHandle) {
    // One at a time: the last to speak has looked last.
    static TELLING: Mutex<()> = Mutex::new(());
    let _turn = TELLING.lock().unwrap_or_else(|e| e.into_inner());
    let st = app.state::<AppState>();
    let s = current(&st);
    {
        let w = &mut st.control.lock().unwrap().world.scratch;
        (w.over, w.quantize) = (s.over, s.quantize);
    }
    let _ = app.emit("scratch-changed", view(&s));
}

/// Change the settings, save them, and tell everyone.
fn change<T>(app: &AppHandle, f: impl FnOnce(&mut Settings) -> CmdResult<T>) -> CmdResult<(T, View)> {
    let st = app.state::<AppState>();
    let (out, v) = {
        let mut all = st.settings.lock().unwrap();
        let mut s = all.scratch.clone();
        let out = f(&mut s)?;
        all.scratch = s.cleaned();
        settings::save(&st.paths.data, &all);
        (out, view(&all.scratch))
    };
    tell(app);
    Ok((out, v))
}

pub fn set_over(app: &AppHandle, on: bool) -> CmdResult<()> {
    change(app, |s| s.change(Change { over: Some(on), ..Change::default() })).map(|_| ())
}

pub fn set_quantize(app: &AppHandle, on: bool) -> CmdResult<()> {
    change(app, |s| s.change(Change { quantize: Some(on), ..Change::default() })).map(|_| ())
}

fn send(st: &AppState, deck: usize, cmd: DeckCmd) -> CmdResult<()> {
    if st.engine.deck(deck, cmd) {
        Ok(())
    } else {
        Err(NO_ANSWER.into())
    }
}

/// Play `pattern` on the deck as run `id`, over and over until it is let go.
fn play(st: &AppState, deck: usize, id: u32, pattern: Pattern, s: &Settings) -> CmdResult<()> {
    if st.decks.lock().unwrap()[deck].track.is_none() {
        return Err(format!("На деке {} нет трека", letter(deck)));
    }
    send(st, deck, DeckCmd::ScratchPlay(Box::new(ScratchRun { id, pattern, over: s.over, quantize: s.quantize })))
}

/// A pad of the SCRATCH page went down or up.
pub fn press(st: &AppState, deck: usize, pad: usize, down: bool) -> CmdResult<()> {
    check_deck(deck)?;
    if !down {
        return send(st, deck, DeckCmd::ScratchEnd(pad as u32));
    }
    let s = current(st);
    let pattern = s.pattern(s.pads.get(pad).ok_or("Нет такого пэда")?)?;
    play(st, deck, pad as u32, pattern, &s)
}

pub fn stop(st: &AppState, deck: usize) -> CmdResult<()> {
    check_deck(deck)?;
    send(st, deck, DeckCmd::ScratchStop)
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn scratch_get(state: State<AppState>) -> View {
    view(&current(&state))
}

#[tauri::command]
pub fn scratch_set(app: AppHandle, change: Change) -> CmdResult<View> {
    self::change(&app, |s| s.change(change)).map(|(_, v)| v)
}

#[tauri::command]
pub fn scratch_save(app: AppHandle, pattern: PatternDef, pad: Option<usize>) -> CmdResult<Saved> {
    change(&app, |s| s.keep(pattern, pad)).map(|(id, view)| Saved { id, view })
}

#[tauri::command]
pub fn scratch_delete(app: AppHandle, id: String) -> CmdResult<View> {
    change(&app, |s| s.forget(&id)).map(|(_, v)| v)
}

#[tauri::command]
pub fn scratch_pad(state: State<AppState>, deck: usize, pad: usize, down: bool) -> CmdResult<()> {
    press(&state, deck, pad, down)
}

#[tauri::command]
pub fn scratch_stop(state: State<AppState>, deck: usize) -> CmdResult<()> {
    stop(&state, deck)
}

/// The pattern editor: play this over and over, or (none) let it go.
#[tauri::command]
pub fn scratch_try(state: State<AppState>, deck: usize, pattern: Option<PatternDef>) -> CmdResult<()> {
    check_deck(deck)?;
    match pattern {
        Some(p) => play(&state, deck, TRY, p.compiled()?, &current(&state)),
        None => send(&state, deck, DeckCmd::ScratchEnd(TRY)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mine(id: &str, name: &str) -> PatternDef {
        serde_json::from_value(json!({
            "id": id, "name": name, "builtIn": false,
            "strokes": [{ "beats": 0.5, "travel": 0.5, "curve": "smooth" }, { "beats": 0.5, "travel": -0.5, "curve": "late" }],
            "closed": [[0.2, 0.25]],
        }))
        .unwrap()
    }

    fn with(user: Vec<PatternDef>) -> Settings {
        Settings { user, ..Settings::default() }
    }

    #[test]
    fn a_new_install_has_the_built_in_patterns_on_the_pads() {
        let s = Settings::default();
        assert_eq!(s.pads, ["baby", "chirp", "transformer", "flare", "crab", "tear", "scribble", "cut"]);
        assert!(s.quantize && !s.over);
        assert_eq!(s.clone().cleaned(), s);
        for id in &s.pads {
            s.pattern(id).unwrap();
        }
        // As the window gets it.
        let v = serde_json::to_value(view(&with(vec![mine("u1", "Мой")]).cleaned())).unwrap();
        assert_eq!(v["patterns"].as_array().unwrap().len(), 9);
        assert_eq!(v["patterns"][0]["id"], "baby");
        assert_eq!(v["patterns"][0]["builtIn"], true);
        assert_eq!(
            v["patterns"][8],
            json!({ "id": "u1", "name": "Мой", "builtIn": false, "closed": [[0.2, 0.25]],
                "strokes": [{ "beats": 0.5, "travel": 0.5, "curve": "smooth" }, { "beats": 0.5, "travel": -0.5, "curve": "late" }] })
        );
        assert_eq!((&v["over"], &v["quantize"]), (&json!(false), &json!(true)));
    }

    #[test]
    fn broken_settings_are_put_right() {
        let mut fast = mine("u3", "Быстрый");
        fast.strokes[0].travel = 4.5;
        let s = Settings {
            pads: vec!["cut".into(), "u1".into(), "gone".into(), "u3".into()],
            user: vec![mine("u1", "  Мой \n скретч  с очень длинным названием"), mine("u1", "двойник"), fast, mine("", "без id"), mine("baby", "чужое имя"), PatternDef { id: "u4".into(), ..PatternDef::default() }],
            ..Settings::default()
        }
        .cleaned();
        assert_eq!(s.user.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["u1"]);
        assert_eq!(s.user[0].name, "Мой скретч с очень длинн");
        assert_eq!(s.pads, ["cut", "u1", "transformer", "flare", "crab", "tear", "scribble", "cut"]);
        assert_eq!(with((0..70).map(|i| mine(&format!("u{i}"), "x")).collect()).cleaned().user.len(), MAX_USER);
        // Written by a version that knew less of it.
        let old: Settings = serde_json::from_str(r#"{ "over": true, "pads": ["cut"] }"#).unwrap();
        let old = old.cleaned();
        assert!(old.over && old.quantize);
        assert_eq!((old.pads.len(), old.pads[0].as_str(), old.pads[1].as_str()), (8, "cut", "chirp"));
    }

    #[test]
    fn own_patterns_are_kept_changed_and_deleted() {
        let mut s = Settings::default();
        assert_eq!(s.keep(mine("", ""), Some(2)).unwrap(), "u1");
        assert_eq!((s.pads[2].as_str(), s.user[0].name.as_str()), ("u1", "Без названия"));
        assert_eq!(s.keep(mine("", "Второй"), None).unwrap(), "u2");
        assert_eq!(s.keep(mine("u1", "Первый"), None).unwrap(), "u1");
        assert_eq!(s.user.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Первый", "Второй"]);
        // Deleted while the editor had it open: a new one.
        assert_eq!(s.keep(mine("u77", "Третий"), None).unwrap(), "u3");
        s.forget("u1").unwrap();
        s = s.cleaned();
        assert_eq!(s.pads[2], "transformer", "the built-in of the pad's place");
        assert!(s.pattern("u1").is_err());
        s.pattern("u2").unwrap();
        // A pad it cannot go on leaves everything as it was.
        let before = s.clone();
        assert!(s.keep(mine("", "Мимо"), Some(8)).is_err());
        assert!(s.change(Change { pads: Some(vec!["cut".into()]), ..Change::default() }).is_err());
        assert_eq!(s, before);
        s.change(serde_json::from_value(json!({ "quantize": false })).unwrap()).unwrap();
        assert!(!s.quantize && !s.over);
        s.change(serde_json::from_value(json!({ "pads": vec!["u2"; 8], "over": true })).unwrap()).unwrap();
        assert_eq!(s.clone().cleaned(), s);
        assert_eq!(s.pads, ["u2"; 8]);
    }

    #[test]
    fn what_cannot_be_kept_is_said_in_words() {
        let mut s = Settings::default();
        assert_eq!(s.keep(mine("chirp", "Мой"), None).unwrap_err(), "Встроенный скретч не меняется — сохраните копию");
        assert_eq!(s.forget("chirp").unwrap_err(), "Встроенный скретч не удалить");
        let mut p = mine("", "Мой");
        p.strokes = vec![Stroke { beats: 9.0, ..p.strokes[0] }; 2];
        assert_eq!(s.keep(p.clone(), None).unwrap_err(), "Скретч длиннее 16 долей");
        p.strokes = vec![Stroke { beats: 0.25, travel: 3.0, ..p.strokes[0] }];
        assert_eq!(s.keep(p.clone(), None).unwrap_err(), "Слишком быстрое движение: не больше 8 долей пластинки за долю");
        p.strokes = vec![Stroke { beats: 0.125, travel: 0.0, ..p.strokes[0] }; 65];
        assert_eq!(s.keep(p.clone(), None).unwrap_err(), "Слишком много точек");
        p.strokes.clear();
        assert_eq!(s.keep(p, None).unwrap_err(), "В скретче нет ни одного движения");
        assert!(s.user.is_empty());
        for i in 0..MAX_USER {
            s.keep(mine("", &i.to_string()), None).unwrap();
        }
        assert_eq!(s.keep(mine("", "Лишний"), None).unwrap_err(), "Больше 64 скретчей не сохранить");
        s.keep(mine("u64", "Не новый"), None).unwrap();
    }
}
