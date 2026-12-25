//! Scratch banks: files on pads, each put on a deck at a place of its own
//! to be scratched. The track that was on the deck is put aside and comes
//! back where it stood (scratch_banks.json in the app data folder).
//!
//! Locks: `scratch_bank` is the last one taken: it may be taken with the
//! decks held, and nothing (but the engine's queue) while it is held.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use dj_engine::stems::{Gains, ALL_ON};
use dj_engine::{Beatgrid, CuePoint, CueSet, DeckCmd, DeckSnapshot, Engine, HOT_CUES};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State as Managed};

use crate::commands::{self, check_deck, letter, CmdResult, How};
use crate::{cues, AppState, DeckSlot, UI_DECKS};

pub const PADS: usize = 8;
const MAX_BANKS: usize = 32;
const NAME_CHARS: usize = 24;
const NOTHING_ASIDE: &str = "Прежнего трека нет";
const FILE: &str = "scratch_banks.json";
/// What was in a file that could not be read.
const BAD: &str = "scratch_banks.bad.json";

/// Where a file starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LoadPoint {
    #[default]
    Start,
    /// The file's own cue point.
    Cue,
    Hot { index: usize },
    Time { secs: f64 },
}

impl LoadPoint {
    /// In seconds; a point the file does not have is its start.
    pub fn secs(self, cues: Option<&CueSet>) -> f64 {
        match self {
            LoadPoint::Start => 0.0,
            LoadPoint::Cue => cues.and_then(|c| c.cue).unwrap_or(0.0),
            LoadPoint::Hot { index } => cues.and_then(|c| *c.hot_cues.get(index)?).unwrap_or(0.0),
            LoadPoint::Time { secs } => secs,
        }
    }

    fn cleaned(self) -> LoadPoint {
        match self {
            LoadPoint::Hot { index } if index >= HOT_CUES => LoadPoint::Start,
            LoadPoint::Time { secs } if !secs.is_finite() || secs < 0.0 => LoadPoint::Start,
            at => at,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pad {
    pub path: String,
    pub name: String,
    /// "#rrggbb"; none: the pad's own.
    pub color: Option<String>,
    pub at: LoadPoint,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Bank {
    pub name: String,
    pub pads: Vec<Option<Pad>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Banks {
    pub active: usize,
    pub banks: Vec<Bank>,
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

impl Pad {
    /// None without a file.
    fn cleaned(self) -> Option<Pad> {
        if self.path.trim().is_empty() {
            return None;
        }
        let named = |name: &str| cues::Label { name: name.to_string(), color: self.color.clone() }.cleaned();
        let mut label = named(&self.name);
        if label.name.is_empty() {
            label = named(&stem(&self.path));
        }
        Some(Pad { name: label.name, color: label.color, at: self.at.cleaned(), path: self.path })
    }
}

impl Banks {
    /// At least one bank, eight pads in each, and one of them active.
    fn cleaned(mut self) -> Banks {
        if self.banks.is_empty() {
            self.banks.push(Bank::default());
        }
        self.banks.truncate(MAX_BANKS);
        for (i, b) in self.banks.iter_mut().enumerate() {
            let name: String = b.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_CHARS).collect();
            b.name = if name.is_empty() { format!("Банк {}", i + 1) } else { name.trim_end().to_string() };
            b.pads.resize(PADS, None);
            for p in &mut b.pads {
                *p = p.take().and_then(Pad::cleaned);
            }
        }
        self.active = self.active.min(self.banks.len() - 1);
        self
    }

    fn pad(&self, bank: usize, pad: usize) -> Option<&Pad> {
        self.banks.get(bank)?.pads.get(pad)?.as_ref()
    }

    fn next(&mut self) {
        self.active = (self.active + 1) % self.banks.len().max(1);
    }
}

pub fn load(dir: &Path) -> Banks {
    let bytes = match std::fs::read(dir.join(FILE)) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("{FILE} unreadable: {e}");
                // It cannot be copied, only moved: saving would replace it.
                let _ = std::fs::rename(dir.join(FILE), dir.join(BAD));
            }
            return Banks::default().cleaned();
        }
    };
    serde_json::from_slice::<Banks>(&bytes).unwrap_or_else(|e| {
        log::warn!("{FILE} unreadable, kept as {BAD}: {e}");
        if let Err(e) = std::fs::write(dir.join(BAD), &bytes) {
            log::warn!("could not keep a copy of it: {e}");
        }
        Banks::default()
    })
    .cleaned()
}

fn save(dir: &Path, banks: &Banks) -> CmdResult<()> {
    let bytes = serde_json::to_vec_pretty(banks).map_err(|e| e.to_string())?;
    // Write beside, then move into place: a crash never leaves half a file.
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, dir.join(FILE))).map_err(|e| format!("Банки не сохранились: {e}"))
}

/// The DJ's track, while a sample is on its deck: all there is to know
/// about it, so it comes back at once.
#[derive(Clone)]
pub struct Stash {
    slot: DeckSlot,
    /// None: the engine had not got to it yet.
    at: Option<Stood>,
    /// None: its last changes are still being saved.
    kept: Option<Kept>,
}

/// How the track stood.
#[derive(Clone)]
struct Stood {
    cues: CueSet,
    position: f64,
    tempo: f64,
    key_shift: f64,
    stem_gains: Gains,
}

/// What the data folder has on a track. The browser can change it while the
/// track is put aside: the points, the BPM.
#[derive(Clone, PartialEq)]
struct Kept {
    cues: Option<CueSet>,
    labels: Vec<cues::Label>,
    grid: Option<Beatgrid>,
}

impl Kept {
    fn read(data: &Path, path: &Path) -> Kept {
        Kept { cues: cues::load(data, path), labels: cues::load_labels(data, path), grid: cues::load_grid(data, path) }
    }
}

impl Stash {
    fn path(&self) -> Option<PathBuf> {
        self.slot.meta.as_ref().map(|m| PathBuf::from(&m.path))
    }

    /// With what was changed in the data folder since it was put aside.
    fn caught_up(mut self, data: &Path) -> Stash {
        let (Some(path), Some(was)) = (self.path(), self.kept.take()) else { return self };
        let now = Kept::read(data, &path);
        if (&now.cues, &now.labels) != (&was.cues, &was.labels) {
            self.slot.hot_labels.clone_from(&now.labels);
            if let Some(at) = &mut self.at {
                at.cues = now.cues.unwrap_or_default();
            }
        }
        if let (true, Some(a), Some(w)) = (now.grid != was.grid, &self.slot.analysis, &self.slot.waveform) {
            let settled = crate::phrases::settle(now.grid, a, w);
            (self.slot.grid, self.slot.structure) = (settled.grid, settled.structure);
        }
        self
    }

    fn title(&self) -> String {
        self.slot.meta.as_ref().map(|m| if m.title.is_empty() { stem(&m.path) } else { m.title.clone() }).unwrap_or_default()
    }

    /// Decoded and analysed to the end: it can go straight back on a deck.
    fn whole(&self) -> bool {
        self.at.is_some() && self.slot.analysis.is_some() && self.slot.track.as_ref().is_some_and(|t| t.is_complete())
    }
}

pub struct State {
    pub banks: Banks,
    pub stash: [Option<Stash>; UI_DECKS],
    /// Every sample put on a deck, by track id. None is ever taken out: the
    /// deck's slot and the engine's snapshot change at different moments, and
    /// one just replaced is seen a little longer.
    samples: HashSet<u64>,
}

impl State {
    pub fn load(dir: &Path) -> State {
        State { banks: load(dir), stash: Default::default(), samples: HashSet::new() }
    }

    /// Which of the decks have a sample on them, as the engine has it.
    pub fn sampled(&self, decks: &[DeckSnapshot]) -> Vec<bool> {
        decks.iter().map(|d| d.loaded && self.samples.contains(&d.track_id)).collect()
    }

    /// A sample (`track_id`) is about to take the deck: put its track aside,
    /// if it is the DJ's own (a sample over a sample keeps what is aside).
    /// `snap`: the deck as the engine has it. Returns the track's file and
    /// cue points when they are still to be saved.
    pub fn put_aside(&mut self, deck: usize, slot: &mut DeckSlot, snap: Option<&DeckSnapshot>, track_id: u64) -> Option<(PathBuf, CueSet)> {
        self.samples.insert(track_id);
        if slot.sample.is_some() || slot.track.is_none() {
            return None;
        }
        let mut slot = std::mem::take(slot);
        let at = snap.filter(|d| d.loaded && d.track_id == slot.track_id).map(|d| Stood { cues: cues::from_snapshot(d), position: d.position, tempo: d.tempo, key_shift: d.key_shift, stem_gains: d.stem_gains });
        let edited = slot.cues_dirty.take().is_some();
        let unsaved = slot.meta.as_ref().zip(at.as_ref()).filter(|_| edited).map(|(m, at)| (PathBuf::from(&m.path), at.cues));
        self.stash[deck] = Some(Stash { slot, at, kept: None });
        unsaved
    }

    /// All of the track put aside is saved: from here on, what changes in the
    /// data folder was changed by somebody else (see `Stash::caught_up`).
    pub fn saved(&mut self, deck: usize, data: &Path) {
        if let Some(s) = self.stash[deck].as_mut().filter(|s| s.kept.is_none()) {
            s.kept = s.path().map(|p| Kept::read(data, &p));
        }
    }

    /// The track put aside (`aside`: as in the stash, caught up) is back on
    /// the deck, where it stood and paused, as load `generation`. If it was
    /// still being read when it was put aside, it has to be read again: its
    /// file, and how it stood. `sync`: the deck's tempo is not its own.
    fn bring_back(&mut self, e: &Engine, deck: usize, slot: &mut DeckSlot, aside: Stash, generation: u64, sync: bool) -> CmdResult<Option<(String, Option<Stood>)>> {
        // (Another one by now, or none: somebody was faster.)
        self.stash[deck].take_if(|s| s.slot.track_id == aside.slot.track_id).ok_or(NOTHING_ASIDE)?;
        let whole = aside.whole();
        let Stash { slot: old, at, .. } = aside;
        if let Some(at) = &at {
            e.deck(deck, DeckCmd::SetKeyShift(at.key_shift));
            if !sync {
                e.deck(deck, DeckCmd::SetTempo(at.tempo));
            }
        }
        let (Some(at), Some(track), Some(analysis), true) = (&at, old.track.clone(), &old.analysis, whole) else {
            return Ok(old.meta.map(|m| (m.path, at)));
        };
        let track_id = old.track_id;
        // Its cue point may be gone by now: then it has the usual one.
        let auto_cue = at.cues.cue.is_none().then(|| commands::first_cue(old.grid, analysis.first_sound));
        e.deck(deck, DeckCmd::Load(track));
        e.restore_cues(deck, track_id, &at.cues);
        e.deck(deck, DeckCmd::SetBeatgrid { track_id, grid: old.grid.map(Box::new), auto_cue });
        if let Some(parts) = &old.stems {
            e.deck(deck, DeckCmd::SetStems(parts.clone()));
        }
        e.deck(deck, DeckCmd::SetStemGains(at.stem_gains));
        e.deck(deck, DeckCmd::Seek(at.position));
        crate::stems::cancel(slot);
        *slot = DeckSlot { generation, wanted: generation, ..old };
        Ok(None)
    }

    /// The names of a track put aside changed with its cue points.
    pub fn relabel(&mut self, deck: usize, path: &Path, labels: Vec<cues::Label>) {
        if let Some(s) = self.stash[deck].as_mut().filter(|s| s.slot.meta.as_ref().is_some_and(|m| Path::new(&m.path) == path)) {
            s.slot.hot_labels = labels;
        }
    }
}

// ----------------------------------------------------------- the window --

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeckBank {
    /// The pad ([bank, pad]) whose file is on the deck.
    pad: Option<[usize; 2]>,
    /// The title of the track put aside for it.
    back: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BanksView {
    active: usize,
    banks: Vec<Bank>,
    decks: Vec<DeckBank>,
}

/// What is on each deck: the sample's pad, and its file.
type OnDecks = Vec<Option<((usize, usize), String)>>;

fn view(s: &State, on: &OnDecks) -> BanksView {
    let decks = (0..UI_DECKS).map(|d| DeckBank {
        // The pad may have got another file meanwhile, or be gone.
        pad: on.get(d).and_then(Option::as_ref).filter(|((b, p), path)| s.banks.pad(*b, *p).is_some_and(|x| x.path == *path)).map(|((b, p), _)| [*b, *p]),
        back: s.stash[d].as_ref().map(Stash::title),
    });
    BanksView { active: s.banks.active, banks: s.banks.banks.clone(), decks: decks.collect() }
}

fn now(st: &AppState) -> BanksView {
    let on: OnDecks = st.decks.lock().unwrap().iter().map(|s| s.sample.zip(s.meta.as_ref().map(|m| m.path.clone()))).collect();
    let bank = st.scratch_bank.lock().unwrap();
    view(&bank, &on)
}

/// Tell the scripts and the window how things stand (never with the decks
/// or the banks locked).
pub fn tell(app: &AppHandle) -> BanksView {
    // One at a time: the last to speak has looked last.
    static TELLING: Mutex<()> = Mutex::new(());
    let _turn = TELLING.lock().unwrap_or_else(|e| e.into_inner());
    let st = app.state::<AppState>();
    let v = now(&st);
    {
        let w = &mut st.control.lock().unwrap().world.scratch;
        for (d, x) in v.decks.iter().enumerate() {
            w.on[d] = x.pad.filter(|p| p[0] == v.active).map(|p| p[1]);
            w.back[d] = x.back.is_some();
        }
    }
    let _ = app.emit("scratch-banks-changed", &v);
    v
}

/// Change the banks, save them, and tell everyone.
fn change(app: &AppHandle, f: impl FnOnce(&mut Banks)) -> CmdResult<BanksView> {
    let st = app.state::<AppState>();
    {
        let mut s = st.scratch_bank.lock().unwrap();
        let mut banks = s.banks.clone();
        f(&mut banks);
        let banks = banks.cleaned();
        save(&st.paths.data, &banks)?;
        s.banks = banks;
    }
    Ok(tell(app))
}

pub fn next(app: &AppHandle) -> CmdResult<()> {
    change(app, Banks::next).map(|_| ())
}

// ------------------------------------------------------------ the decks --

/// In «По игле» the track is where the needle is: the place it should start
/// from, or stood at, would be lost.
fn not_held(deck: usize, now: Option<&DeckSnapshot>) -> CmdResult<()> {
    if now.is_some_and(DeckSnapshot::held_by_needle) {
        return Err(format!("Деку {} ведёт игла: сюда загрузить нельзя", letter(deck)));
    }
    Ok(())
}

/// Automix, karaoke, the schedule, the sandbox and a needle keep their decks.
fn not_reserved(st: &AppState, deck: usize) -> CmdResult<()> {
    if crate::online::reserved(st, deck) {
        return Err(format!("Дека {} занята (Automix, караоке, расписание или Sandbox)", letter(deck)));
    }
    not_held(deck, st.engine.snapshot().decks.get(deck))
}

fn playing(deck: usize) -> String {
    format!("Дека {} играет — сначала поставьте её на паузу", letter(deck))
}

/// A sample's file is open and about to take the deck: refused if the DJ
/// started the track on it meanwhile, or put the needle in charge of it.
/// `now`: the deck as the engine has it.
pub fn still_free(deck: usize, slot: &DeckSlot, now: Option<&DeckSnapshot>) -> CmdResult<()> {
    not_held(deck, now)?;
    let heard = slot.sample.is_none() && now.is_some_and(|d| d.loaded && d.playing && d.track_id == slot.track_id);
    if heard { Err(playing(deck)) } else { Ok(()) }
}

/// Whether a sample or a copy may go on the deck now: `own` is whether the
/// DJ's own track is on it (a sample may be replaced while it plays).
pub fn may_take(st: &AppState, deck: usize, own: bool) -> CmdResult<()> {
    not_reserved(st, deck)?;
    if own && st.engine.snapshot().decks.get(deck).is_some_and(|d| d.playing) {
        return Err(playing(deck));
    }
    Ok(())
}

/// The file of a pad of the active bank onto the deck, at its place.
pub fn put(app: &AppHandle, deck: usize, pad: usize) -> CmdResult<()> {
    check_deck(deck)?;
    let st = app.state::<AppState>();
    let (bank, p) = {
        let s = st.scratch_bank.lock().unwrap();
        (s.banks.active, s.banks.pad(s.banks.active, pad).cloned())
    };
    let p = p.ok_or_else(|| format!("Пэд {} пустой", pad + 1))?;
    let path = PathBuf::from(&p.path);
    if !path.is_file() {
        return Err(format!("Файл не найден: {}", file_name(&p.path)));
    }
    let (track_id, own, here) = {
        let decks = st.decks.lock().unwrap();
        let s = &decks[deck];
        (s.track_id, s.sample.is_none(), s.sample.is_some() && s.meta.as_ref().is_some_and(|m| m.path == p.path))
    };
    may_take(&st, deck, own)?;
    if here && again(&st, deck, track_id, (bank, pad), p.at.secs(cues::load(&st.paths.data, &path).as_ref())) {
        tell(app);
        return Ok(());
    }
    let play = !own && st.engine.snapshot().decks.get(deck).is_some_and(|d| d.playing);
    commands::load_on(app, deck, p.path, How { at: Some(p.at), play, sample: Some((bank, pad)), cues: None })
}

/// The file is on the deck already: only back to its place, playing on.
/// False if the deck has something else by now.
fn again(st: &AppState, deck: usize, track_id: u64, pad: (usize, usize), t: f64) -> bool {
    let mut decks = st.decks.lock().unwrap();
    let slot = &mut decks[deck];
    if slot.track_id != track_id || slot.sample.is_none() {
        return false;
    }
    // (Another sample still being opened comes too late.)
    slot.wanted = st.generation.fetch_add(1, Ordering::Relaxed) + 1;
    if slot.sample.replace(pad) != Some(pad) {
        // The same file from another pad: CUE goes to that pad's place.
        st.engine.deck(deck, DeckCmd::RestoreCue { track_id, point: CuePoint::Cue(t) });
    }
    st.engine.deck(deck, DeckCmd::Seek(t))
}

/// The track that was on the deck before the samples, back where it stood.
pub fn back(app: &AppHandle, deck: usize) -> CmdResult<()> {
    check_deck(deck)?;
    let st = app.state::<AppState>();
    let aside = st.scratch_bank.lock().unwrap().stash[deck].clone().ok_or(NOTHING_ASIDE)?;
    not_reserved(&st, deck)?;
    let mut aside = aside.caught_up(&st.paths.data);
    let mut muted = false;
    if let Some(at) = &mut aside.at {
        if crate::stems::mode(app) == crate::stems::Mode::Off {
            // Nothing muted that the window no longer shows.
            at.stem_gains = ALL_ON;
        }
        muted = at.stem_gains != ALL_ON;
    }
    let sync = st.engine.snapshot().decks.get(deck).is_some_and(|d| d.sync);
    let generation = st.generation.fetch_add(1, Ordering::Relaxed) + 1;
    let again = {
        let mut decks = st.decks.lock().unwrap();
        let mut bank = st.scratch_bank.lock().unwrap();
        bank.bring_back(&st.engine, deck, &mut decks[deck], aside, generation, sync)?
    };
    if let Some((path, at)) = again {
        let (position, cues) = at.map_or((0.0, None), |a| (a.position, Some(a.cues)));
        return commands::load_on(app, deck, path, How { at: Some(LoadPoint::Time { secs: position }), cues, ..How::default() });
    }
    commands::follow_up(app, deck, generation)?;
    if muted {
        // (Put aside before it was split: its parts are still asked for.)
        crate::stems::wanted(app, deck);
    }
    Ok(())
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn scratch_banks_get(state: Managed<AppState>) -> BanksView {
    now(&state)
}

/// All the banks at once, as the editor has them.
#[tauri::command]
pub fn scratch_banks_set(app: AppHandle, banks: Banks) -> CmdResult<BanksView> {
    if banks.banks.len() > MAX_BANKS {
        return Err(format!("Больше {MAX_BANKS} банков не сохранить"));
    }
    change(&app, |b| *b = banks)
}

#[tauri::command]
pub fn scratch_bank_load(app: AppHandle, deck: usize, pad: usize) -> CmdResult<()> {
    put(&app, deck, pad)
}

#[tauri::command]
pub fn scratch_bank_back(app: AppHandle, deck: usize) -> CmdResult<()> {
    back(&app, deck)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{copy_deck, take_deck, Left, Opened};
    use dj_engine::analysis::Analysis;
    use dj_engine::meta::TrackMeta;
    use dj_engine::{Beatgrid, Track};
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Instant;

    fn pad(path: &str, at: LoadPoint) -> Pad {
        Pad { path: path.into(), at, ..Pad::default() }
    }

    /// A data folder of the test's own.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-scratch-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_points_in_seconds() {
        let mut c = CueSet { cue: Some(1.5), ..CueSet::default() };
        c.hot_cues[2] = Some(7.0);
        let secs = |at: LoadPoint| at.secs(Some(&c));
        assert_eq!([secs(LoadPoint::Start), secs(LoadPoint::Cue), secs(LoadPoint::Hot { index: 2 }), secs(LoadPoint::Time { secs: 12.5 })], [0.0, 1.5, 7.0, 12.5]);
        // Points the file does not have.
        assert_eq!([secs(LoadPoint::Hot { index: 3 }), secs(LoadPoint::Hot { index: 99 })], [0.0, 0.0]);
        assert_eq!([LoadPoint::Cue.secs(None), LoadPoint::Hot { index: 0 }.secs(None)], [0.0, 0.0]);
        for (at, want) in [
            (LoadPoint::Start, json!({ "kind": "start" })),
            (LoadPoint::Cue, json!({ "kind": "cue" })),
            (LoadPoint::Hot { index: 0 }, json!({ "kind": "hot", "index": 0 })),
            (LoadPoint::Time { secs: 12.5 }, json!({ "kind": "time", "secs": 12.5 })),
        ] {
            assert_eq!(serde_json::to_value(at).unwrap(), want);
            assert_eq!(serde_json::from_value::<LoadPoint>(want).unwrap(), at);
        }
    }

    #[test]
    fn banks_are_put_right() {
        let b = Banks::default().cleaned();
        assert_eq!((b.active, b.banks.len(), b.banks[0].name.as_str(), b.banks[0].pads.len()), (0, 1, "Банк 1", 8));
        let messy = Pad { name: "  Ahh \n yeah ".into(), color: Some("#FF9F2E".into()), ..pad("/m/ahh.wav", LoadPoint::Hot { index: 8 }) };
        let plain = Pad { color: Some("red".into()), ..pad("/m/fresh.wav", LoadPoint::Time { secs: -1.0 }) };
        let long = Bank { name: "Очень длинное название банка для скретча".into(), pads: vec![Some(messy), Some(plain), Some(pad(" ", LoadPoint::Cue)), None] };
        let b = Banks { active: 7, banks: vec![long, Bank { name: " ".into(), pads: vec![None; 12] }] }.cleaned();
        assert_eq!(b.active, 1, "the last one there is");
        assert_eq!(b.banks[0].name, "Очень длинное название б");
        assert_eq!(b.banks[1], Bank { name: "Банк 2".into(), pads: vec![None; 8] });
        assert_eq!(b.banks[0].pads[0], Some(Pad { path: "/m/ahh.wav".into(), name: "Ahh yeah".into(), color: Some("#ff9f2e".into()), at: LoadPoint::Start }));
        assert_eq!(b.banks[0].pads[1], Some(Pad { path: "/m/fresh.wav".into(), name: "fresh".into(), color: None, at: LoadPoint::Start }));
        assert_eq!(b.banks[0].pads[2..], [const { None }; 6]);
        assert_eq!(b.clone().cleaned(), b);
        assert_eq!(Banks { active: 0, banks: vec![Bank::default(); 40] }.cleaned().banks.len(), MAX_BANKS);
        // Round and round.
        let mut b = b;
        b.next();
        assert_eq!(b.active, 0);
        b.next();
        assert_eq!(b.active, 1);
    }

    #[test]
    fn the_file_comes_back_as_saved_and_a_broken_one_is_kept_beside() {
        let dir = folder("file");
        assert_eq!(load(&dir), Banks::default().cleaned(), "a new install");
        let mine = Banks { active: 1, banks: vec![Bank::default(), Bank { name: "Голоса".into(), pads: vec![Some(pad("/m/ahh.wav", LoadPoint::Time { secs: 12.5 }))] }] }.cleaned();
        save(&dir, &mine).unwrap();
        assert_eq!(load(&dir), mine);
        assert!(!dir.join(BAD).exists() && !dir.join(format!("{FILE}.tmp")).exists());
        // As the window sends and an older version wrote it: what is not
        // there has its default.
        std::fs::write(dir.join(FILE), r#"{ "banks": [ { "name": "А", "pads": [ { "path": "/m/a.wav" }, null ] } ] }"#).unwrap();
        assert_eq!(load(&dir).banks[0].pads[0], Some(Pad { name: "a".into(), ..pad("/m/a.wav", LoadPoint::Start) }));
        std::fs::write(dir.join(FILE), "{ \"banks\": [").unwrap();
        assert_eq!(load(&dir), Banks::default().cleaned());
        save(&dir, &mine).unwrap();
        assert_eq!(std::fs::read(dir.join(BAD)).unwrap(), b"{ \"banks\": [");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The decks as the app and the engine have them, without a sound card.
    struct Booth {
        engine: Engine,
        slots: Vec<DeckSlot>,
        bank: State,
        generation: u64,
    }

    impl Booth {
        fn new() -> Booth {
            let bank = State { banks: Banks::default().cleaned(), stash: Default::default(), samples: HashSet::new() };
            Booth { engine: Engine::new(), slots: vec![DeckSlot::default(); UI_DECKS], bank, generation: 0 }
        }

        fn next(&mut self) -> u64 {
            self.generation += 1;
            self.generation
        }

        /// Let the engine play `secs`.
        fn run(&self, secs: f64) -> Vec<DeckSnapshot> {
            let mut out = vec![0.0; 480 * 2];
            for _ in 0..(secs * 100.0).ceil() as usize {
                self.engine.render_offline(48000, &mut out);
            }
            self.engine.snapshot().decks
        }

        fn load(&mut self, deck: usize, path: &str, secs: f64, cues: Option<CueSet>, how: How) -> Left {
            self.try_load(deck, path, secs, cues, how).unwrap()
        }

        fn try_load(&mut self, deck: usize, path: &str, secs: f64, cues: Option<CueSet>, how: How) -> CmdResult<Left> {
            let track = Arc::new(Track::new(48000, vec![0.1; (secs * 48000.0) as usize * 2]));
            let new = Opened { generation: self.next(), track, meta: TrackMeta { path: path.into(), ..TrackMeta::default() }, file_key: Some(format!("key of {path}")), cues, hot_labels: Vec::new() };
            let before = self.run(0.01);
            take_deck(&self.engine, deck, &mut self.slots[deck], &mut self.bank, new, &how, Some(&before[deck]))
        }

        /// As when its analysis is done.
        fn analysed(&mut self, deck: usize, grid: Beatgrid) {
            let slot = &mut self.slots[deck];
            slot.analysis = Some(Analysis { grid: Some(grid), key: None, first_sound: 0.0, loudness_db: -12.0 });
            slot.grid = Some(grid);
            self.engine.deck(deck, DeckCmd::SetBeatgrid { track_id: slot.track_id, grid: Some(Box::new(grid)), auto_cue: None });
        }

        fn back(&mut self, deck: usize) -> CmdResult<Option<(String, Option<Stood>)>> {
            let aside = self.bank.stash[deck].clone().ok_or(NOTHING_ASIDE)?;
            self.back_with(deck, aside)
        }

        fn back_with(&mut self, deck: usize, aside: Stash) -> CmdResult<Option<(String, Option<Stood>)>> {
            let generation = self.next();
            let sync = self.run(0.01)[deck].sync;
            self.bank.bring_back(&self.engine, deck, &mut self.slots[deck], aside, generation, sync)
        }
    }

    fn sample(pad: usize, at: LoadPoint, play: bool) -> How {
        How { at: Some(at), play, sample: Some((0, pad)), cues: None }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    fn parts(t: &Track) -> Arc<dj_engine::stems::Stems> {
        Arc::new(dj_engine::stems::separate(t, 2, &Default::default()).unwrap())
    }

    #[test]
    fn a_sample_takes_the_deck_and_the_track_comes_back_where_it_stood() {
        let mut b = Booth::new();
        b.load(0, "/m/track.mp3", 10.0, None, How::default());
        b.analysed(0, Beatgrid::new(120.0, 0.5));
        let id = b.slots[0].track_id;
        for c in [DeckCmd::SetQuantize(false), DeckCmd::Seek(3.0), DeckCmd::HotCue(1), DeckCmd::Seek(4.0), DeckCmd::SetTempo(0.05), DeckCmd::SetKeyShift(2.0)] {
            b.engine.deck(0, c);
        }
        b.slots[0].cues_dirty = Some(Instant::now());

        // A sample with a hot cue: it stands there, and CUE is there.
        let mut cues = CueSet { cue: Some(0.1), ..CueSet::default() };
        cues.hot_cues[2] = Some(0.4);
        let left = b.load(0, "/m/ahh.wav", 1.0, Some(cues), sample(3, LoadPoint::Hot { index: 2 }, false));
        let (path, unsaved) = left.unsaved.expect("the cue just set is not saved yet");
        assert_eq!((path.to_str().unwrap(), unsaved.hot_cues[1]), ("/m/track.mp3", Some(3.0)));
        assert!(left.gone.is_none() && left.banks_changed);
        let d = &b.run(0.05)[0];
        let first = b.slots[0].track_id;
        assert_eq!((d.track_id, b.bank.sampled(&b.run(0.01))[0], b.slots[0].sample), (first, true, Some((0, 3))));
        assert!(!d.playing && near(d.position, 0.4) && near(d.cue, 0.4), "{d:?}");
        assert_eq!(b.bank.stash[0].as_ref().unwrap().title(), "track");

        // Another one while it plays: it plays on, and what is aside stays.
        b.engine.deck(0, DeckCmd::Play);
        assert!(b.run(0.05)[0].playing);
        let left = b.load(0, "/m/fresh.wav", 1.0, None, sample(4, LoadPoint::Time { secs: 0.2 }, true));
        assert!(left.unsaved.is_none() && left.gone.is_none());
        let d = &b.run(0.05)[0];
        assert!(d.playing && d.position > 0.2 && d.position < 0.3, "{d:?}");
        assert_ne!(d.track_id, first);
        // The DJ turns things while the sample is on.
        b.engine.deck(0, DeckCmd::SetTempo(-0.3));

        assert!(b.back(0).unwrap().is_none(), "straight back, nothing to read");
        let d = &b.run(0.05)[0];
        assert_eq!((d.track_id, b.slots[0].track_id), (id, id));
        assert_eq!(b.slots[0].file_key.as_deref(), Some("key of /m/track.mp3"), "of the file it was read from");
        assert!(!d.playing && near(d.position, 4.0), "{d:?}");
        assert_eq!((d.tempo, d.key_shift, d.hot_cues[1], d.bpm), (0.05, 2.0, Some(3.0), Some(120.0)));
        assert_eq!((b.slots[0].sample, b.slots[0].cues_dirty, b.slots[0].generation), (None, None, b.generation));
        assert_eq!(b.back(0).err().as_deref(), Some("Прежнего трека нет"));
        assert_eq!(b.slots[0].track_id, id, "and nothing happened");
    }

    #[test]
    fn a_track_started_while_the_sample_was_opening_plays_on() {
        let mut b = Booth::new();
        b.load(0, "/m/track.mp3", 10.0, None, How::default());
        b.analysed(0, Beatgrid::new(120.0, 0.0));
        let id = b.slots[0].track_id;
        b.engine.deck(0, DeckCmd::Play);
        let e = b.try_load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false)).err();
        assert_eq!(e.as_deref(), Some("Дека A играет — сначала поставьте её на паузу"));
        let d = &b.run(0.1)[0];
        assert!(d.playing && d.position > 0.1, "{d:?}");
        assert_eq!((d.track_id, b.slots[0].track_id, b.slots[0].sample), (id, id, None));
        assert!(b.bank.stash[0].is_none() && b.slots[0].analysis.is_some());
        // Paused, it makes room; a sample that plays does so too.
        b.engine.deck(0, DeckCmd::Pause);
        b.load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, true));
        b.load(0, "/m/fresh.wav", 1.0, None, sample(1, LoadPoint::Start, true));
        assert!(b.run(0.05)[0].playing && b.bank.stash[0].is_some());
    }

    #[test]
    fn nothing_goes_on_a_deck_the_needle_holds() {
        let by_needle = |timecode_mode, timecode_locked| DeckSnapshot { timecode: Some(0.0), timecode_pos: Some(200.0), timecode_mode, timecode_locked, ..DeckSnapshot::default() };
        use dj_engine::TimecodeMode::*;
        // Its place counts, not whether it can be read right now.
        for held in [by_needle(Absolute, true), by_needle(Absolute, false)] {
            assert_eq!(not_held(0, Some(&held)), Err("Деку A ведёт игла: сюда загрузить нельзя".into()));
            assert!(still_free(0, &DeckSlot { sample: Some((0, 1)), ..DeckSlot::default() }, Some(&held)).is_err(), "nor when it took hold while the file was opening");
        }
        for free in [by_needle(Relative, true), by_needle(Smart, true), DeckSnapshot { timecode_pos: None, ..by_needle(Absolute, false) }, DeckSnapshot::default()] {
            assert_eq!(not_held(0, Some(&free)), Ok(()), "{free:?}");
        }
        assert_eq!(not_held(0, None), Ok(()));
    }

    #[test]
    fn what_was_changed_meanwhile_comes_back_with_the_track() {
        let data = folder("meanwhile");
        let p = Path::new("/m/track.mp3");
        let label = |name: &str| cues::Label { name: name.into(), color: None };
        let mut stored = cues::Poi { cue: Some(1.0), hot_cues: vec![Some(2.0), Some(3.0)], hot_labels: vec![label("Куплет"), label("Дроп")], ..cues::Poi::default() };
        cues::save_poi(&data, p, &stored);
        let mut b = Booth::new();
        let put_aside = |b: &mut Booth| {
            b.load(0, "/m/track.mp3", 10.0, cues::load(&data, p), How::default());
            b.analysed(0, Beatgrid::new(120.0, 0.5));
            b.slots[0].waveform = Some(Arc::new(dj_engine::analysis::Waveform { rate: 100.0, data: vec![0; 4000] }));
            b.slots[0].hot_labels = cues::load_labels(&data, p);
            b.engine.deck(0, DeckCmd::Seek(4.0));
            b.load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        };
        let come_back = |b: &mut Booth| {
            let aside = b.bank.stash[0].clone().unwrap().caught_up(&data);
            assert!(b.back_with(0, aside).unwrap().is_none());
            b.run(0.05).swap_remove(0)
        };
        // Nothing changed: as it was on the deck, saved or not.
        put_aside(&mut b);
        b.bank.saved(0, &data);
        b.bank.stash[0].as_mut().unwrap().at.as_mut().unwrap().cues.hot_cues[4] = Some(5.0);
        let d = come_back(&mut b);
        assert_eq!((d.cue, d.hot_cues[0], d.hot_cues[4], d.bpm), (1.0, Some(2.0), Some(5.0), Some(120.0)));

        // The points moved, renamed and taken away, another BPM.
        put_aside(&mut b);
        b.bank.saved(0, &data);
        stored = cues::Poi { cue: Some(1.5), hot_cues: vec![Some(2.5), None, Some(6.0)], hot_labels: vec![label("Вход")], ..cues::Poi::default() };
        cues::save_poi(&data, p, &stored);
        cues::save_grid(&data, p, Some(Beatgrid::new(100.0, 0.25)));
        let d = come_back(&mut b);
        assert_eq!((d.cue, &d.hot_cues[..3]), (1.5, &[Some(2.5), None, Some(6.0)][..]));
        assert_eq!((d.bpm, b.slots[0].grid.unwrap().first_beat), (Some(100.0), 0.25));
        assert_eq!(b.slots[0].hot_labels[..2], [label("Вход"), label("")]);
        assert!(near(d.position, 4.0) && !d.playing, "{d:?}");
        // The next edit on the deck keeps them on disk.
        cues::save(&data, p, &cues::from_snapshot(&d));
        assert_eq!(cues::load(&data, p).unwrap().hot_cues[..3], [Some(2.5), None, Some(6.0)]);

        // All of it taken away: the detected grid, and the usual cue point.
        put_aside(&mut b);
        b.bank.saved(0, &data);
        cues::save_poi(&data, p, &cues::Poi::default());
        cues::save_grid(&data, p, None);
        let d = come_back(&mut b);
        assert!(near(d.cue, 0.0) && d.hot_cues.iter().all(Option::is_none), "{d:?}");
        assert!(near(d.position, 4.0) && d.bpm == Some(120.0), "{d:?}");
        std::fs::remove_dir_all(&data).ok();
    }

    #[test]
    fn the_parts_and_their_levels_come_back_with_the_track() {
        let mut b = Booth::new();
        b.load(0, "/m/track.mp3", 2.0, None, How::default());
        b.analysed(0, Beatgrid::new(120.0, 0.0));
        let p = parts(b.slots[0].track.as_ref().unwrap());
        b.slots[0].stems = Some(p.clone());
        b.engine.deck(0, DeckCmd::SetStems(p.clone()));
        let levels = [0.0, 1.0, 0.5, 1.0, 1.0];
        b.engine.deck(0, DeckCmd::SetStemGains(levels));
        let d = &b.run(0.05)[0];
        assert!(d.stems && d.stem_gains == levels);
        b.load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        let d = &b.run(0.05)[0];
        assert!(!d.stems && d.stem_gains == ALL_ON && b.slots[0].stems.is_none(), "the sample is whole");
        b.back(0).unwrap();
        let d = &b.run(0.05)[0];
        assert!(d.stems && d.stem_gains == levels, "{d:?}");
        assert!(b.slots[0].stems.as_ref().is_some_and(|s| Arc::ptr_eq(s, &p)));
        // Given up, nothing keeps them.
        b.load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        drop(b.load(0, "/m/other.mp3", 1.0, None, How::default()));
        assert!(b.slots[0].stems.is_none() && b.bank.stash[0].is_none());
    }

    #[test]
    fn a_sample_over_a_sample_leaves_no_trace_either() {
        let mut b = Booth::new();
        b.load(0, "/m/track.mp3", 100.0, None, How::default());
        b.analysed(0, Beatgrid::new(120.0, 0.0));
        let (mut watch, mut tracks) = (Vec::new(), crate::recorder::Tracklist::default());
        let (start, mut clock) = (Instant::now(), 0.0);
        // The status thread for `secs`, all the time with what the engine
        // shows now.
        let mut ticks = |b: &Booth, secs: f64| {
            let decks = b.engine.snapshot().decks;
            let samples = b.bank.sampled(&decks);
            let (mut plays, mut later) = (0, 0);
            for _ in 0..(secs * 10.0) as usize {
                clock += 0.1;
                let seen = crate::lists::observe(&mut watch, &crate::lists::decks_now(&b.slots, &decks, &samples), start + std::time::Duration::from_secs_f64(clock), 1000);
                (plays, later) = (plays + seen.plays.len(), later + seen.sidelist.len());
                tracks.update(clock, &crate::recorder::decks_now(&b.slots, &decks, &samples));
            }
            (plays, later, tracks.entries.len())
        };
        b.engine.deck(0, DeckCmd::Play);
        b.run(0.1);
        assert_eq!(ticks(&b, 60.0), (1, 0, 1), "the track is played");
        b.engine.deck(0, DeckCmd::Pause);
        b.load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, true));
        b.run(0.05);
        assert_eq!(ticks(&b, 20.0), (0, 0, 1));
        // The next one is noted, and the engine still shows the one before.
        let shown = b.slots[0].track_id;
        b.load(0, "/m/fresh.wav", 1.0, None, sample(1, LoadPoint::Start, true));
        assert!(b.engine.snapshot().decks[0].track_id == shown && b.slots[0].track_id != shown);
        assert_eq!(ticks(&b, 0.2), (0, 0, 1));
        b.run(0.05);
        assert_eq!(ticks(&b, 20.0), (0, 0, 1));
        // The track is back and plays on: not a second time.
        b.back(0).unwrap();
        b.engine.deck(0, DeckCmd::Play);
        b.run(0.1);
        assert_eq!(ticks(&b, 60.0), (0, 0, 1));
    }

    #[test]
    fn a_track_put_aside_half_read_is_read_again() {
        let mut b = Booth::new();
        b.load(1, "/m/track.mp3", 10.0, None, How::default());
        b.engine.deck(1, DeckCmd::Seek(2.0));
        b.load(1, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        let on = b.slots[1].track_id;
        let (path, at) = b.back(1).unwrap().expect("not analysed yet");
        assert_eq!(path, "/m/track.mp3");
        let at = at.unwrap();
        assert!(near(at.position, 2.0));
        assert_eq!(b.slots[1].track_id, on, "until the load takes the deck");
        // The load that follows.
        let how = How { at: Some(LoadPoint::Time { secs: at.position }), cues: Some(at.cues), ..How::default() };
        let left = b.load(1, &path, 10.0, how.cues, how);
        assert!(left.banks_changed && b.slots[1].sample.is_none());
        let d = &b.run(0.05)[1];
        assert!(!d.playing && near(d.position, 2.0) && d.cue == 0.0, "{d:?}");
    }

    #[test]
    fn another_track_gives_up_the_one_aside() {
        let mut b = Booth::new();
        // On an empty deck there is nothing to put aside.
        b.load(2, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        assert!(b.bank.stash[2].is_none());
        let left = b.load(2, "/m/a.mp3", 2.0, None, How::default());
        assert!(left.gone.is_none() && left.banks_changed, "the pad's light goes out");
        assert!(!b.load(2, "/m/b.mp3", 2.0, None, How::default()).banks_changed);
        b.load(2, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        assert_eq!(b.bank.stash[2].as_ref().unwrap().title(), "b");
        let left = b.load(2, "/m/c.mp3", 2.0, None, How::default());
        assert_eq!(left.gone.unwrap().title(), "b");
        assert!(left.banks_changed && b.back(2).is_err());
    }

    #[test]
    fn a_copy_of_a_deck() {
        let mut b = Booth::new();
        let copy = |b: &mut Booth, from, to| {
            let g = b.next();
            copy_deck(&b.engine, &mut b.slots, &mut b.bank, from, to, g)
        };
        assert_eq!(copy(&mut b, 0, 1).err().unwrap(), "На деке A нет трека");
        b.load(0, "/m/a.mp3", 10.0, None, How::default());
        assert_eq!(copy(&mut b, 0, 1).err().unwrap(), "Дека A ещё загружается");
        b.analysed(0, Beatgrid::new(120.0, 0.0));
        b.slots[0].stems = Some(parts(b.slots[0].track.as_ref().unwrap()));
        b.slots[0].stems_job = Some(Default::default());
        b.slots[0].cues_dirty = Some(Instant::now());
        b.slots[0].hot_labels = vec![cues::Label { name: "Дроп".into(), color: None }];
        for c in [DeckCmd::Seek(3.0), DeckCmd::SetTempo(0.04), DeckCmd::Play] {
            b.engine.deck(0, c);
        }
        // Deck B has a sample over a track of its own: both go.
        b.load(1, "/m/b.mp3", 5.0, None, How::default());
        b.load(1, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        assert_eq!(copy(&mut b, 0, 1).unwrap().unwrap().title(), "b");
        let (x, y) = (&b.slots[0], &b.slots[1]);
        assert_eq!((y.track_id, y.meta.as_ref().unwrap().path.as_str(), y.grid, &y.hot_labels), (x.track_id, "/m/a.mp3", x.grid, &x.hot_labels));
        assert!(y.stems.is_some() && y.stems_job.is_none() && y.cues_dirty.is_none() && y.sample.is_none(), "what is under way stays with deck A");
        assert_eq!((y.generation, y.wanted), (b.generation, b.generation));
        let d = b.run(0.5);
        assert!(!b.bank.sampled(&d)[1], "a track of the mix");
        assert_eq!(d[1].track_id, d[0].track_id);
        assert!(d[1].playing && near(d[1].position, d[0].position), "{} {}", d[0].position, d[1].position);
        assert!(near(d[1].tempo, 0.04) && d[1].sync, "{:?}", d[1]);

        // The copy of a sample is a sample for the history.
        b.load(2, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        b.analysed(2, Beatgrid::new(120.0, 0.0));
        copy(&mut b, 2, 3).unwrap();
        assert_eq!((b.bank.sampled(&b.run(0.05)), b.slots[3].sample), (vec![false, false, true, true], None));
    }

    #[test]
    fn as_the_window_gets_it() {
        let mut b = Booth::new();
        let first = Bank { name: "Голоса".into(), pads: vec![Some(pad("/m/ahh.wav", LoadPoint::Hot { index: 0 }))] };
        b.bank.banks = Banks { active: 0, banks: vec![first] }.cleaned();
        b.load(0, "/m/track.mp3", 2.0, None, How::default());
        b.slots[0].meta.as_mut().unwrap().title = "Трек".into();
        b.load(0, "/m/ahh.wav", 1.0, None, sample(0, LoadPoint::Start, false));
        let on = |b: &Booth| -> OnDecks { b.slots.iter().map(|s| s.sample.zip(s.meta.as_ref().map(|m| m.path.clone()))).collect() };
        let v = serde_json::to_value(view(&b.bank, &on(&b))).unwrap();
        assert_eq!(v["active"], 0);
        assert_eq!(v["banks"][0]["pads"][0], json!({ "path": "/m/ahh.wav", "name": "ahh", "color": null, "at": { "kind": "hot", "index": 0 } }));
        assert_eq!(v["banks"][0]["pads"].as_array().unwrap().len(), 8);
        let nothing = json!({ "pad": null, "back": null });
        assert_eq!(v["decks"], json!([{ "pad": [0, 0], "back": "Трек" }, nothing, nothing, nothing]));
        // Another file on that pad now: the deck's is on none.
        b.bank.banks.banks[0].pads[0] = Some(pad("/m/fresh.wav", LoadPoint::Start));
        assert_eq!(view(&b.bank, &on(&b)).decks[0], DeckBank { pad: None, back: Some("Трек".into()) });
        b.bank.banks.banks.clear();
        assert_eq!(view(&b.bank, &on(&b)).decks[0].pad, None);
    }
}
