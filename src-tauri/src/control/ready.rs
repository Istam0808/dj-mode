//! Ready mappings: a file says what the controls of a known controller send
//! and what they do, so it works when it is plugged in. Some come with the
//! app (`controllers/*.json`, written from the makers' own documents), others
//! are imported and kept in the data folder.
//!
//! The DJ's own rows sit on top: a row for the same control replaces the
//! ready one, the rest stays. For a controller mapped by hand before there
//! were ready mappings the ready one starts switched off.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager, State};

use super::hid::{HidMap, HidPart};
use super::midi::{Device, MidiMap, Scheme, Slot};
use super::script::Stmt;
use super::Runtime;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

const BUILT_IN: &[&str] = &[
    include_str!("../../controllers/ddj-400.json"),
    include_str!("../../controllers/ddj-flx4.json"),
    include_str!("../../controllers/inpulse-300.json"),
    include_str!("../../controllers/apc-mini-mk2.json"),
    include_str!("../../controllers/launchpad-mini-mk3.json"),
    include_str!("../../controllers/launchpad-x.json"),
];

const FORMAT: &str = "dj-mode-controller";
const VERSION: u64 = 1;
const FOLDER: &str = "controllers";
const MAX_BYTES: u64 = 1 << 20;
const MAX_ROWS: usize = 2000;
/// Commands sent to a device when it starts or stops being used.
const MAX_MESSAGES: usize = 16;
const MAX_MESSAGE: usize = 64;
/// Characters in a row's texts. `{}` is filled in for each of its rows: a
/// small file must not grow into gigabytes.
const MAX_SCRIPT: usize = 2000;
const MAX_LABEL: usize = 200;
const MAX_ARG: usize = 64;
/// Steps per turn of a jog nobody measured.
const TURN: u32 = 512;
const TURNS: std::ops::RangeInclusive<u32> = 20..=100_000;

const NOT_OURS: &str = "Это не файл маппинга DJ Mode";
const TOO_BIG: &str = "Слишком большой файл";
const BAD_COMMAND: &str = "В файле недопустимая команда для устройства";
const TOO_LONG: &str = "слишком длинный скрипт или название";

// ---------------------------------------------------------------- file --

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub title: String,
    pub url: String,
}

/// A mapping file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct File {
    format: String,
    version: u64,
    pub id: String,
    pub name: String,
    pub maker: String,
    pub source: Option<Source>,
    /// Somebody tried it on the device itself.
    pub tested: bool,
    pub note: String,
    /// Steps of the jog per turn.
    pub turn: Option<u32>,
    pub midi: Option<MidiPart>,
    pub hid: Option<HidPart>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MidiPart {
    #[serde(rename = "match")]
    ports: Match,
    /// Instead of `match` on Windows, where ports are named differently.
    match_windows: Option<Match>,
    /// System exclusive messages in hex: before the first light, and when
    /// the device is let go.
    init: Vec<String>,
    exit: Vec<String>,
    scheme: Option<SchemeFile>,
    rows: Vec<RowFile>,
}

/// Which ports are the device: the name has one of `any` and none of `not`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Match {
    any: Vec<String>,
    not: Vec<String>,
}

impl Match {
    fn fits(&self, port: &str) -> bool {
        self.any.iter().any(|w| !w.is_empty() && port.contains(w.as_str())) && !self.not.iter().any(|w| port.contains(w.as_str()))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum SchemeFile {
    Palette { colors: Vec<String> },
    Sysex { bytes: String, max: u8 },
}

/// A row, or a run of them written as one: see [`expand`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowFile {
    #[serde(flatten)]
    map: MidiMap,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    step: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deck_step: Option<i32>,
}

/// The rows a file's row stands for: `count` of them, each `step` numbers
/// further, for `decks` decks, each `deckStep` channels further. `{}` in the
/// script and the label is the row's own of `args`, or its number from 1;
/// `{turn}` the jog's steps per turn.
fn expand(row: &RowFile, turn: u32) -> CmdResult<Vec<MidiMap>> {
    let count = row.count.unwrap_or(1);
    let decks = row.decks.unwrap_or(1);
    if !(1..=128).contains(&count) || !(1..=2).contains(&decks) || (!row.args.is_empty() && row.args.len() != count as usize) {
        return Err("count — 1…128, decks — 1 или 2, args — по одному на строку".into());
    }
    let light = row.map.light.iter().flat_map(|l| [&l.color, &l.idle]).flatten();
    if !fits_in(&row.map.script, &row.map.label) || row.args.iter().chain(light).any(|a| longer(a, MAX_ARG)) {
        return Err(TOO_LONG.into());
    }
    let mut out = Vec::new();
    for d in 0..decks {
        let channel = row.map.channel as i64 + d as i64 * row.deck_step.unwrap_or(0) as i64;
        for i in 0..count {
            let number = row.map.number as i64 + i as i64 * row.step.unwrap_or(1) as i64;
            if !(0..16).contains(&channel) || !(0..128).contains(&number) {
                return Err("канал 0…15, номер 0…127".into());
            }
            let arg = row.args.get(i as usize).cloned().unwrap_or_else(|| (i + 1).to_string());
            let fill = |s: &str| s.replace("{turn}", &turn.to_string()).replace("{}", &arg);
            let mut m = row.map.clone();
            m.device = String::new();
            (m.channel, m.number) = (channel as u8, number as u8);
            (m.script, m.label) = (fill(&m.script), fill(&m.label));
            if !fits_in(&m.script, &m.label) {
                return Err(TOO_LONG.into());
            }
            if decks == 2 {
                m.deck = Some(d as usize);
            }
            out.push(m);
        }
    }
    Ok(out)
}

fn longer(s: &str, chars: usize) -> bool {
    s.chars().nth(chars).is_some()
}

fn fits_in(script: &str, label: &str) -> bool {
    !longer(script, MAX_SCRIPT) && !longer(label, MAX_LABEL)
}

/// "F0 00 7F F7" → a system exclusive message.
fn sysex(hex: &str) -> CmdResult<Vec<u8>> {
    let slots = message(hex)?;
    slots.into_iter().map(|s| if let Slot::Byte(b) = s { Ok(b) } else { Err(BAD_COMMAND.into()) }).collect()
}

fn message(hex: &str) -> CmdResult<Vec<Slot>> {
    let slot = |w: &str| match w {
        "n" => Some(Slot::Number),
        "r" => Some(Slot::Color(0)),
        "g" => Some(Slot::Color(1)),
        "b" => Some(Slot::Color(2)),
        _ if w.len() == 2 => u8::from_str_radix(w, 16).ok().map(Slot::Byte),
        _ => None,
    };
    let list: Vec<Slot> = hex.split_whitespace().map(slot).collect::<Option<_>>().ok_or(BAD_COMMAND)?;
    let ends = list.first() == Some(&Slot::Byte(0xF0)) && list.last() == Some(&Slot::Byte(0xF7));
    let inside = list.len() > 2 && list[1..list.len() - 1].iter().all(|s| !matches!(s, Slot::Byte(b) if *b > 0x7F));
    if !ends || !inside || list.len() > MAX_MESSAGE {
        return Err(BAD_COMMAND.into());
    }
    Ok(list)
}

/// A file that was read and checked.
#[derive(Clone, Debug)]
pub struct Ready {
    pub file: File,
    pub imported: bool,
    init: Vec<Vec<u8>>,
    exit: Vec<Vec<u8>>,
    scheme: Option<Arc<Scheme>>,
}

/// Read a mapping file. What is wrong with it is said in words.
pub fn parse(text: &str, imported: bool) -> CmdResult<Ready> {
    let raw: Value = serde_json::from_str(text).map_err(|_| NOT_OURS)?;
    if raw["format"] != FORMAT {
        return Err(NOT_OURS.into());
    }
    match raw["version"].as_u64() {
        Some(v) if v > VERSION => return Err("Файл сделан в более новой версии программы".into()),
        Some(VERSION) => {}
        _ => return Err(NOT_OURS.into()),
    }
    let file: File = serde_json::from_value(raw.clone()).map_err(|e| {
        log::warn!("mapping file: {e}");
        // Which row it is, if it is one of them.
        let bad = |rows: &Value, ok: fn(&Value) -> bool| rows.as_array().and_then(|l| l.iter().position(|r| !ok(r)));
        let row = bad(&raw["midi"]["rows"], |r| RowFile::deserialize(r).is_ok()).or_else(|| bad(&raw["hid"]["rows"], |r| HidMap::deserialize(r).is_ok()));
        row.map_or_else(|| NOT_OURS.to_string(), |i| format!("Строка {}: чего-то не хватает или значение недопустимо", i + 1))
    })?;
    check(file, imported)
}

fn check(mut file: File, imported: bool) -> CmdResult<Ready> {
    if file.midi.is_none() && file.hid.is_none() {
        return Err(NOT_OURS.into());
    }
    let line = |s: &str, n: usize| s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect::<String>();
    file.name = line(&file.name, 64);
    file.maker = line(&file.maker, 64);
    file.note = line(&file.note, 600);
    file.id = slug(if file.id.is_empty() { &file.name } else { &file.id });
    if file.name.is_empty() {
        file.name.clone_from(&file.id);
    }
    file.turn = file.turn.filter(|t| TURNS.contains(t));
    if let Some(s) = &mut file.source {
        s.title = line(&s.title, 200);
        // A link is shown as where the mapping comes from.
        if !s.url.starts_with("https://") || s.url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            s.url.clear();
        }
    }
    let mut ready = Ready { imported, init: Vec::new(), exit: Vec::new(), scheme: None, file };
    if let Some(m) = &ready.file.midi {
        let mut rows = 0;
        for (i, r) in m.rows.iter().enumerate() {
            let label = line(&r.map.label, 40);
            let name = if label.is_empty() { format!("Строка {}", i + 1) } else { format!("Строка {} («{label}»)", i + 1) };
            let list = expand(r, TURN).map_err(|e| format!("{name}: {e}"))?;
            rows += list.len();
            if rows > MAX_ROWS {
                return Err(TOO_BIG.into());
            }
            for x in &list {
                super::check_map(&name, x)?;
            }
        }
        if m.init.len() + m.exit.len() > MAX_MESSAGES {
            return Err(BAD_COMMAND.into());
        }
        ready.init = m.init.iter().map(|h| sysex(h)).collect::<CmdResult<_>>()?;
        ready.exit = m.exit.iter().map(|h| sysex(h)).collect::<CmdResult<_>>()?;
        ready.scheme = m.scheme.as_ref().map(scheme).transpose()?.map(Arc::new);
    }
    if let Some(h) = &ready.file.hid {
        if h.rows.len() > MAX_ROWS {
            return Err(TOO_BIG.into());
        }
        if let Some(i) = h.rows.iter().position(|r| !fits_in(&r.script, &r.label)) {
            return Err(format!("Строка {}: {TOO_LONG}", i + 1));
        }
        h.check()?;
    }
    Ok(ready)
}

fn scheme(s: &SchemeFile) -> CmdResult<Scheme> {
    match s {
        SchemeFile::Palette { colors } => {
            let list: Vec<[u8; 3]> = colors.iter().map(|c| crate::cues::rgb(c)).collect::<Option<_>>().unwrap_or_default();
            if list.len() != 128 {
                return Err("В палитре нужно 128 цветов вида #rrggbb".into());
            }
            Ok(Scheme::Palette(list))
        }
        SchemeFile::Sysex { bytes, max } => {
            let bytes = message(bytes)?;
            if !(1..=127).contains(max) {
                return Err(BAD_COMMAND.into());
            }
            Ok(Scheme::Sysex { bytes, max: *max })
        }
    }
}

/// A name for the file: a…z, 0…9 and dashes.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.chars().take(48).collect::<String>().trim_end_matches('-').to_string();
    if out.is_empty() {
        "mapping".into()
    } else {
        out
    }
}

impl Ready {
    fn fits_on(&self, port: &str, windows: bool) -> bool {
        self.file.midi.as_ref().is_some_and(|m| match &m.match_windows {
            Some(w) if windows => w.fits(port),
            _ => m.ports.fits(port),
        })
    }

    fn fits(&self, port: &str) -> bool {
        self.fits_on(port, cfg!(windows))
    }

    /// Its own port names fit the other one: both are for one device.
    fn meets(&self, o: &Ready) -> bool {
        let names = |m: &MidiPart| m.ports.any.iter().chain(m.match_windows.iter().flat_map(|w| &w.any)).any(|n| o.fits(n));
        self.file.midi.as_ref().is_some_and(names) || self.file.hid.as_ref().zip(o.file.hid.as_ref()).is_some_and(|(a, b)| a.same_device(b))
    }

    fn rows(&self, turn: u32) -> Vec<MidiMap> {
        let rows = self.file.midi.iter().flat_map(|m| &m.rows);
        rows.flat_map(|r| expand(r, turn).unwrap_or_default()).collect()
    }
}

// --------------------------------------------------------------- store --

/// The mappings known, and what the DJ chose about them.
#[derive(Default)]
pub struct Store {
    folder: PathBuf,
    /// Imported ones first: with the same device they win.
    files: Vec<Ready>,
    /// Switched on or off; not here: the device was never seen.
    pub on: BTreeMap<String, bool>,
    /// Steps per turn, as measured.
    pub turns: BTreeMap<String, u32>,
    /// Copied into the DJ's own rows: those need the device in the state the
    /// file puts it in, even with the file itself off.
    pub adopted: BTreeSet<String>,
}

impl Store {
    pub fn load(data: &Path) -> Store {
        let folder = data.join(FOLDER);
        let mut files: Vec<Ready> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| match read(&p) {
                // (By its name in the folder: that is what removing deletes.)
                Ok(r) if p.file_stem().is_some_and(|s| *s == *r.file.id) => Some(r),
                Ok(_) => {
                    log::warn!("{}: the id inside is another one, left out", p.display());
                    None
                }
                Err(e) => {
                    log::warn!("{}: {e}", p.display());
                    None
                }
            })
            .collect();
        files.sort_by(|a, b| a.file.name.cmp(&b.file.name));
        files.extend(built_in());
        Store { folder, files, ..Store::default() }
    }

    fn get(&self, id: &str) -> CmdResult<&Ready> {
        self.files.iter().find(|r| r.file.id == id).ok_or_else(|| "Такого маппинга нет".into())
    }

    fn turn(&self, r: &Ready) -> u32 {
        self.turns.get(&r.file.id).copied().or(r.file.turn).unwrap_or(TURN)
    }

    /// The file in force among those that fit a device. Seen for the first
    /// time, one is switched on, unless the DJ has mapped the device already
    /// (`mapped`, by hand); `news`: that was decided now.
    pub(super) fn choose(&mut self, fits: impl Fn(&Ready) -> bool, mapped: impl Fn(&Ready) -> bool, news: &mut bool) -> Option<usize> {
        for (i, r) in self.files.iter().enumerate().filter(|(_, r)| fits(r)) {
            let on = *self.on.entry(r.file.id.clone()).or_insert_with(|| {
                *news = true;
                !mapped(r)
            });
            if on {
                return Some(i);
            }
        }
        None
    }

    pub(super) fn id(&self, i: usize) -> Option<String> {
        Some(self.files.get(i)?.file.id.clone())
    }

    /// A file for a HID device whose rows were copied.
    pub(super) fn adopted_part(&self, fits: impl Fn(&HidPart) -> bool) -> Option<usize> {
        self.files.iter().position(|r| self.adopted.contains(&r.file.id) && r.file.hid.as_ref().is_some_and(&fits))
    }

    pub(super) fn hid_part(&self, i: usize) -> Option<&HidPart> {
        self.files.get(i)?.file.hid.as_ref()
    }

    /// The other files for the device of this one.
    fn rivals(&self, id: &str, devices: &[Device]) -> CmdResult<Vec<String>> {
        let r = self.get(id)?;
        let here = |x: &Ready| devices.iter().any(|d| r.fits(&d.name) && x.fits(&d.name));
        Ok(self.files.iter().filter(|x| x.file.id != id && (here(x) || x.meets(r) || r.meets(x))).map(|x| x.file.id.clone()).collect())
    }

    /// Switch a mapping. On: the others for the same device go off.
    fn switch(&mut self, id: &str, on: bool, devices: &[Device]) -> CmdResult<()> {
        for x in self.rivals(id, devices)?.into_iter().filter(|_| on) {
            self.on.insert(x, false);
        }
        self.on.insert(id.into(), on);
        Ok(())
    }

    /// Give an imported file an id: not a built-in one, and that of an older
    /// import only when it is the same mapping, imported again.
    fn name_import(&self, r: &mut Ready) {
        let taken = |id: &str, name: &str| self.files.iter().any(|x| x.file.id == id && (!x.imported || x.file.name != name));
        let base = if self.files.iter().any(|x| !x.imported && x.file.id == r.file.id) { format!("{}-import", r.file.id) } else { r.file.id.clone() };
        let mut id = base.clone();
        let mut n = 2;
        while taken(&id, &r.file.name) {
            id = format!("{base}-{n}");
            n += 1;
        }
        r.file.id = id;
    }

    /// Keep a file in the data folder and in the list.
    fn add(&mut self, mut r: Ready, devices: &[Device]) -> CmdResult<String> {
        self.name_import(&mut r);
        let id = r.file.id.clone();
        std::fs::create_dir_all(&self.folder).map_err(|e| format!("Не удалось сохранить: {e}"))?;
        write(&self.folder.join(format!("{id}.json")), &r.file)?;
        self.files.retain(|x| x.file.id != id);
        self.files.insert(0, r);
        // Asked for: it is used at once.
        self.switch(&id, true, devices)?;
        Ok(id)
    }

    fn remove(&mut self, id: &str, devices: &[Device]) -> CmdResult<()> {
        if !self.get(id)?.imported {
            return Err("Встроенный маппинг удалить нельзя, его можно выключить".into());
        }
        let rivals = self.rivals(id, devices)?;
        match std::fs::remove_file(self.folder.join(format!("{id}.json"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Не удалось удалить: {e}")),
            _ => {}
        }
        self.files.retain(|x| x.file.id != id);
        // Those that made way for it are decided about anew.
        if self.on.remove(id) == Some(true) {
            rivals.iter().for_each(|x| {
                self.on.remove(x);
            });
        }
        self.turns.remove(id);
        self.adopted.remove(id);
        Ok(())
    }
}

fn built_in() -> impl Iterator<Item = Ready> {
    BUILT_IN.iter().filter_map(|t| parse(t, false).inspect_err(|e| log::error!("a built-in mapping: {e}")).ok())
}

fn read(path: &Path) -> CmdResult<Ready> {
    let cannot = |e: std::io::Error| format!("Не удалось открыть файл: {e}");
    let meta = std::fs::metadata(path).map_err(cannot)?;
    if !meta.is_file() {
        return Err(NOT_OURS.into());
    }
    if meta.len() > MAX_BYTES {
        return Err(TOO_BIG.into());
    }
    let bytes = std::fs::read(path).map_err(cannot)?;
    parse(std::str::from_utf8(&bytes).map_err(|_| NOT_OURS)?.trim_start_matches('\u{feff}'), true)
}

fn write(path: &Path, file: &File) -> CmdResult<()> {
    let text = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    super::replace(path, &text)
}

// ------------------------------------------------------------- runtime --

/// A control of a connected device, ready to run.
pub struct Row {
    /// What holds it pressed: "midi:<device>:<row>", ready rows with an "r".
    pub id: String,
    pub device: String,
    pub map: MidiMap,
    pub stmt: Stmt,
    pub scheme: Option<Arc<Scheme>>,
    /// The light it is, for not sending the same twice.
    pub led: String,
}

impl Row {
    fn new(id: String, device: &str, map: MidiMap, stmt: Stmt, scheme: Option<Arc<Scheme>>) -> Row {
        let led = format!("{device}|{:?}|{}|{}", map.kind, map.channel, map.number);
        Row { id, device: device.into(), map, stmt, scheme, led }
    }

    /// It is lit in colours.
    pub fn colored(&self) -> bool {
        self.map.led && self.scheme.is_some() && self.map.light.as_ref().is_some_and(|l| l.color.is_some() || l.idle.is_some())
    }
}

/// What changed when the rows were put together again.
#[derive(Default, Debug, PartialEq)]
pub struct Change {
    /// For the devices: lights out, then goodbye, then hello.
    pub out: Vec<(String, Vec<u8>)>,
    /// Something to keep: a mapping met its device for the first time.
    pub news: bool,
}

impl Runtime {
    /// Put together what the connected devices run.
    pub fn rebuild(&mut self, devices: &[Device]) -> Change {
        let mut change = Change::default();
        let mut rows = Vec::new();
        let mut driving = BTreeMap::new();
        for d in devices {
            let named = self.midi_maps.iter().any(|m| m.device == d.name);
            // Rows for any device are the DJ's for this one if it has their controls.
            let any = |r: &Ready| {
                let rows = r.rows(TURN);
                self.midi_maps.iter().any(|m| m.device.is_empty() && rows.iter().any(|x| x.same_control(m)))
            };
            let on = self.ready.choose(|r| r.fits(&d.name), |r| named || any(r), &mut change.news);
            // The DJ's own copy of a file still needs the device as the file has it.
            let file = on.or_else(|| self.ready.files.iter().position(|r| named && self.ready.adopted.contains(&r.file.id) && r.fits(&d.name)));
            let scheme = file.and_then(|i| self.ready.files[i].scheme.clone());
            let own: Vec<(String, MidiMap)> =
                self.midi_maps.iter().enumerate().filter(|(_, m)| m.device.is_empty() || m.device == d.name).map(|(i, m)| (format!("midi:{}:{i}", d.name), m.clone())).collect();
            let ready: Vec<(String, MidiMap)> = on
                .map(|i| self.ready.files[i].rows(self.ready.turn(&self.ready.files[i])))
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .filter(|(_, m)| !own.iter().any(|(_, o)| o.same_control(m)))
                .map(|(i, m)| (format!("midi:{}:r{i}", d.name), m))
                .collect();
            for (id, map) in own.into_iter().chain(ready) {
                if let Some(stmt) = self.parsed(&map.script) {
                    rows.push(Row::new(id, &d.name, map, stmt, scheme.clone()));
                }
            }
            // (Without its output the device hears nothing yet.)
            if let Some(i) = file.filter(|_| d.output) {
                driving.insert(d.name.clone(), i);
            }
        }
        let connected = |name: &str| devices.iter().any(|d| d.name == name);
        let lit: HashSet<&str> = rows.iter().filter(|r| r.map.led).map(|r| r.led.as_str()).collect();
        for r in self.active.iter().filter(|r| connected(&r.device) && !lit.contains(r.led.as_str())) {
            change.out.extend(dark(r));
        }
        let ids: BTreeMap<String, String> = driving.iter().map(|(d, i)| (d.clone(), self.ready.files[*i].file.id.clone())).collect();
        for (device, (id, exit)) in &self.driving {
            if connected(device) && ids.get(device) != Some(id) {
                change.out.extend(exit.iter().map(|m| (device.clone(), m.clone())));
            }
        }
        for (device, i) in &driving {
            if self.driving.get(device).map(|(id, _)| id) != ids.get(device) {
                change.out.extend(self.ready.files[*i].init.iter().map(|m| (device.clone(), m.clone())));
            }
        }
        self.driving = driving.into_iter().map(|(d, i)| (d, (self.ready.files[i].file.id.clone(), self.ready.files[i].exit.clone()))).collect();
        self.halves.retain(|(d, ..), _| connected(d));
        self.active = rows;
        change
    }

    /// The app closes: every light out, every device as it was.
    pub fn farewell(&self) -> Vec<(String, Vec<u8>)> {
        let mut out: Vec<_> = self.active.iter().filter_map(dark).collect();
        for (device, (_, exit)) in &self.driving {
            out.extend(exit.iter().map(|m| (device.clone(), m.clone())));
        }
        out
    }

    /// The mappings for the window.
    fn ready_views(&self, devices: &[Device]) -> Vec<ReadyView> {
        self.ready.files.iter().map(|r| self.ready_view(r, devices)).collect()
    }

    fn ready_view(&self, r: &Ready, devices: &[Device]) -> ReadyView {
        let f = &r.file;
        let port = devices.iter().find(|d| r.fits(&d.name)).map(|d| d.name.clone());
        let hid = f.hid.as_ref().and_then(|p| self.hid.connected(p));
        // Plugged in: what runs now, since another file may have the device.
        let on = match (&port, &hid) {
            (None, None) => self.ready.on.get(&f.id).copied().unwrap_or(true),
            (port, hid) => port.as_ref().is_some_and(|d| self.in_force(r, d)) || hid.as_ref().is_some_and(|h| self.hid.in_force(h, &f.id)),
        };
        let turn = self.ready.turn(r);
        let jog = f.midi.iter().flat_map(|m| &m.rows).any(|r| r.map.script.contains("{turn}"));
        ReadyView {
            id: f.id.clone(),
            name: f.name.clone(),
            maker: f.maker.clone(),
            source: f.source.clone(),
            tested: f.tested,
            note: f.note.clone(),
            imported: r.imported,
            kind: if f.midi.is_some() { "midi" } else { "hid" },
            device: port.or(hid),
            on,
            turn: jog.then_some(turn),
            measured: self.ready.turns.contains_key(&f.id),
            rows: r.rows(turn),
            hid_rows: f.hid.as_ref().map(|h| h.rows.clone()).unwrap_or_default(),
        }
    }

    /// `r` is what the ready rows of this port come from: the first of the
    /// fitting ones that is on.
    fn in_force(&self, r: &Ready, port: &str) -> bool {
        let first = self.ready.files.iter().find(|x| x.fits(port) && self.ready.on.get(&x.file.id) == Some(&true));
        first.is_some_and(|x| x.file.id == r.file.id)
    }

    /// Copy a mapping's rows into the DJ's own, for the port it fits.
    fn adopt(&mut self, id: &str, devices: &[Device]) -> CmdResult<()> {
        let r = self.ready.get(id)?;
        let (rows, name, hid) = (r.rows(self.ready.turn(r)), r.file.name.clone(), r.file.hid.clone());
        let port = devices.iter().find(|d| r.fits(&d.name)).map(|d| d.name.clone());
        let hid_device = hid.as_ref().and_then(|h| self.hid.connected(h));
        if port.is_none() && hid_device.is_none() {
            return Err(format!("Подключите «{name}», чтобы скопировать маппинг"));
        }
        if let Some(port) = port {
            // What the DJ already mapped by hand stays.
            let own: Vec<MidiMap> = self.midi_maps.iter().filter(|m| m.device.is_empty() || m.device == port).cloned().collect();
            let new = rows.into_iter().filter(|m| !own.iter().any(|o| o.same_control(m))).map(|m| MidiMap { device: port.clone(), ..m });
            self.midi_maps.extend(new);
        }
        if let (Some(device), Some(h)) = (hid_device, hid) {
            self.hid.adopt(&device, h.rows);
        }
        self.ready.adopted.insert(id.into());
        // (Nor may another file step in for it.)
        self.ready.switch(id, true, devices)?;
        self.ready.switch(id, false, devices)
    }

    /// What `device` runs now, as a file.
    fn export(&self, device: &str, name: &str) -> CmdResult<File> {
        let name = name.trim();
        let name = if name.is_empty() { device } else { name };
        let port = self.active.iter().any(|r| r.device == device);
        let base = match (port, self.driving.get(device)) {
            (true, Some((id, _))) => self.ready.get(id).ok(),
            (true, None) => None,
            (false, _) => self.hid.file(device).and_then(|id| self.ready.get(id).ok()),
        };
        let mut f = File {
            format: FORMAT.into(),
            version: VERSION,
            id: slug(name),
            name: name.into(),
            maker: base.map(|b| b.file.maker.clone()).unwrap_or_default(),
            source: base.and_then(|b| b.file.source.clone()),
            turn: base.filter(|_| port).map(|b| self.ready.turn(b)),
            ..File::default()
        };
        if port {
            let rows = self.active.iter().filter(|r| r.device == device);
            let one = |m: &MidiMap| RowFile { map: MidiMap { device: String::new(), ..m.clone() }, count: None, step: None, args: Vec::new(), decks: None, deck_step: None };
            let known = base.and_then(|b| b.file.midi.clone());
            let ports = Match { any: vec![device.into()], not: Vec::new() };
            f.midi = Some(MidiPart { rows: rows.map(|r| one(&r.map)).collect(), ..known.unwrap_or(MidiPart { ports, ..MidiPart::default() }) });
        } else {
            f.hid = self.hid.export(device, base.and_then(|b| b.file.hid.as_ref()));
        }
        if f.midi.is_none() && f.hid.is_none() {
            return Err("У этого контроллера ещё нет маппинга: подключите его и назначьте кнопки".into());
        }
        // The same checks an import makes: a file that comes back.
        check(f, true).map(|r| r.file)
    }
}

/// The message that puts a row's light out.
fn dark(r: &Row) -> Option<(String, Vec<u8>)> {
    let bytes = r.map.led.then(|| r.map.dark_message(r.scheme.as_deref())).flatten()?;
    Some((r.device.clone(), bytes))
}

// ------------------------------------------------------------ commands --

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyView {
    id: String,
    name: String,
    maker: String,
    source: Option<Source>,
    tested: bool,
    note: String,
    imported: bool,
    kind: &'static str,
    /// The connected device it fits.
    device: Option<String>,
    on: bool,
    /// Steps of the jog per turn, for a controller that has one.
    turn: Option<u32>,
    measured: bool,
    rows: Vec<MidiMap>,
    hid_rows: Vec<HidMap>,
}

#[tauri::command]
pub fn controllers_ready(state: State<AppState>) -> Vec<ReadyView> {
    let devices = state.midi.devices();
    state.control.lock().unwrap().ready_views(&devices)
}

/// Change the mappings and everything that hangs on them.
fn change<T>(app: &AppHandle, f: impl FnOnce(&mut Runtime, &[Device]) -> CmdResult<T>) -> CmdResult<T> {
    let mut done = Err(String::new());
    super::rebuild(app, |rt, devices| {
        done = f(rt, devices);
        // Rows come and go: let go of what they held.
        let mut effects = rt.release_all("midi:");
        effects.extend(rt.release_all("hid:"));
        rt.faders.clear();
        (effects, done.is_ok())
    })?;
    done
}

#[tauri::command]
pub fn controller_ready_set(app: AppHandle, id: String, on: bool) -> CmdResult<()> {
    change(&app, |rt, devices| rt.ready.switch(&id, on, devices))
}

/// Steps per turn of the controller's jog, as measured; 0: forget them.
#[tauri::command]
pub fn controller_turn(app: AppHandle, id: String, steps: u32) -> CmdResult<()> {
    if steps != 0 && steps < *TURNS.start() {
        return Err("Джог не двигался — попробуйте ещё раз".into());
    }
    if steps > *TURNS.end() {
        return Err("Слишком много шагов: поверните джог ровно на один оборот".into());
    }
    change(&app, |rt, _| {
        rt.ready.get(&id)?;
        if steps == 0 {
            rt.ready.turns.remove(&id);
        } else {
            rt.ready.turns.insert(id.clone(), steps);
        }
        Ok(())
    })
}

/// Copy a ready mapping into the DJ's own rows; all of those come back.
#[tauri::command]
pub fn controller_adopt(app: AppHandle, id: String) -> CmdResult<Vec<MidiMap>> {
    change(&app, |rt, devices| {
        rt.adopt(&id, devices)?;
        Ok(rt.midi_maps.clone())
    })
}

#[tauri::command]
pub fn controller_import(app: AppHandle, path: String) -> CmdResult<ReadyView> {
    let file = read(Path::new(&path))?;
    let id = change(&app, |rt, devices| rt.ready.add(file, devices))?;
    let st = app.state::<AppState>();
    let devices = st.midi.devices();
    let rt = st.control.lock().unwrap();
    let r = rt.ready.get(&id)?;
    Ok(rt.ready_view(r, &devices))
}

#[tauri::command]
pub fn controller_remove(app: AppHandle, id: String) -> CmdResult<()> {
    change(&app, |rt, devices| rt.ready.remove(&id, devices))
}

/// Save what a controller (a MIDI port or a HID id) runs as a file.
#[tauri::command]
pub fn controller_export(state: State<AppState>, path: String, device: String, name: String) -> CmdResult<()> {
    let mut path = PathBuf::from(path);
    if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("json")) {
        path.as_mut_os_string().push(".json");
    }
    let file = state.control.lock().unwrap().export(&device, &name)?;
    write(&path, &file)
}

#[cfg(test)]
mod tests {
    use super::super::midi::{decode, same_device, Kind, Mode};
    use super::super::{run, Effect};
    use super::*;
    use crate::commands::DeckAction as D;

    /// With the built-in files, nothing plugged in, a track on every deck.
    fn runtime() -> Runtime {
        let mut rt = Runtime::new(Vec::new(), Vec::new());
        rt.ready = Store::load(Path::new("/no/such/folder"));
        rt.world.decks.iter_mut().for_each(|d| {
            d.loaded = true;
            d.hot_colors = crate::cues::PAD_COLORS;
        });
        rt
    }

    /// A device plugged in, with its other end as this system names it.
    fn port(name: &str) -> Device {
        let other = if cfg!(windows) { name.replace("MIDIIN", "MIDIOUT") } else { name.replace(" Out", " In") };
        Device { name: name.into(), output: same_device(name, &other) }
    }

    fn send(rt: &mut Runtime, device: &str, bytes: &[u8]) -> Vec<Effect> {
        rt.midi_in(device, &decode(bytes).unwrap())
    }

    fn own(device: &str, kind: Kind, number: u8, mode: Mode, script: &str) -> MidiMap {
        let (script, label) = (script.into(), String::new());
        MidiMap { device: device.into(), kind, channel: 0, number, mode, deck: Some(0), script, label, takeover: true, led: false, light: None }
    }

    /// The Launchpads' ports as this system names them.
    const PAD_X: &str = if cfg!(windows) { "MIDIIN2 (LPX MIDI)" } else { "Launchpad X LPX MIDI Out" };
    const PAD_MINI: &str = if cfg!(windows) { "MIDIIN2 (LPMiniMK3 MIDI)" } else { "Launchpad Mini MK3 LPMiniMK3 MIDI Out" };

    /// A file with these parts of it, as JSON.
    fn file(id: &str, midi: &str) -> String {
        format!(r#"{{"format":"dj-mode-controller","version":1,"id":"{id}","name":"Pult {id}","midi":{midi}}}"#)
    }

    const PLAY: &str = r#"{"match":{"any":["Pult"]},"rows":[{"kind":"note","channel":0,"number":1,"mode":"button","script":"play","deck":0}]}"#;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("djmode-ready-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_built_in_files_are_sound() {
        let mut ids = BTreeSet::new();
        for text in BUILT_IN {
            let r = parse(text, false).unwrap();
            let f = &r.file;
            let id = f.id.as_str();
            assert!(ids.insert(id.to_string()), "{id} twice");
            assert!(text.contains(&format!("\"id\": \"{id}\"")), "{id}: not a clean id");
            assert!(!f.tested, "{id}: nobody has tried it");
            assert!(f.source.as_ref().is_some_and(|s| s.url.starts_with("https://") && !s.title.is_empty()), "{id}: where it is from");
            assert!(!f.name.is_empty() && !f.maker.is_empty() && !f.note.is_empty(), "{id}");
            let rows = r.rows(TURN);
            assert!(rows.len() > 60, "{id}: {}", rows.len());
            for (i, a) in rows.iter().enumerate() {
                assert!(!a.label.is_empty() && !a.label.contains('{') && !a.script.contains('{'), "{id}: {a:?}");
                // One message, one row; also not the low half of a fader.
                let low = |m: &MidiMap| (m.kind == Kind::Cc14).then(|| (m.channel, m.number + 32));
                for b in &rows[i + 1..] {
                    assert!(!a.same_control(b), "{id}: {} and {}", a.label, b.label);
                    let clash = |x: &MidiMap, y: &MidiMap| low(x) == Some((y.channel, y.number)) && y.kind == Kind::Cc;
                    assert!(!clash(a, b) && !clash(b, a), "{id}: {} and {}", a.label, b.label);
                }
                // A light that would never show anything is a mistake.
                let w = run::World::default();
                let stmt = super::super::script::parse(&a.script).unwrap();
                let idle = a.light.as_ref().is_some_and(|l| l.idle.is_some()) && r.scheme.is_some();
                assert!(!a.led || idle || run::light(&w, &stmt, a.deck.unwrap_or(0)).is_some(), "{id}: {} has no light", a.label);
                for on in [Some(true), Some(false), None] {
                    if let Some(m) = a.led_message(on, None, r.scheme.as_deref()).filter(|_| a.led) {
                        let data = if m[0] == 0xF0 { &m[1..m.len() - 1] } else { &m[1..] };
                        assert!(data.iter().all(|b| *b < 0x80), "{id}: {m:02X?}");
                    }
                }
            }
        }
        assert_eq!(built_in().count(), BUILT_IN.len());
    }

    #[test]
    fn a_ddj_400_works_when_it_is_plugged_in() {
        let mut rt = runtime();
        assert!(rt.rebuild(&[port("DDJ-400")]).news, "met for the first time");
        assert_eq!(rt.ready.on.get("ddj-400"), Some(&true));
        assert!(!rt.rebuild(&[port("DDJ-400")]).news);
        assert_eq!(send(&mut rt, "DDJ-400", &[0x90, 0x0B, 0x7F]), [Effect::Deck(0, D::TogglePlay)]);
        assert_eq!(send(&mut rt, "DDJ-400", &[0x91, 0x0B, 0x7F]), [Effect::Deck(1, D::TogglePlay)]);
        assert!(send(&mut rt, "Other", &[0x90, 0x0B, 0x7F]).is_empty());
        // The tempo fader's middle, in two halves.
        assert!(send(&mut rt, "DDJ-400", &[0xB0, 0x00, 0x40]).is_empty());
        let e = send(&mut rt, "DDJ-400", &[0xB0, 0x20, 0x00]);
        assert!(matches!(e.first(), Some(Effect::Deck(0, D::SetTempo(t))) if t.abs() < 1e-9), "{e:?}");
        // Eight pads of a page, on the pads' own channels.
        rt.world.decks[1].hot_cues[7] = true;
        assert_eq!(send(&mut rt, "DDJ-400", &[0x9A, 0x07, 0x7F]), [Effect::Deck(1, D::HotCueDelete(7))]);
        // Lights: as the message that came.
        let leds = rt.midi_leds();
        assert!(leds.contains(&("DDJ-400".into(), vec![0x90, 0x0B, 0])));
        assert!(leds.contains(&("DDJ-400".into(), vec![0x99, 0x07, 127])));
        rt.world.decks[0].playing = true;
        assert_eq!(rt.midi_leds(), [("DDJ-400".to_string(), vec![0x90, 0x0B, 127])]);
        // Unplugged: nothing runs.
        rt.rebuild(&[]);
        assert!(send(&mut rt, "DDJ-400", &[0x90, 0x0B, 0x7F]).is_empty());
    }

    #[test]
    fn steps_per_turn() {
        let mut rt = runtime();
        rt.rebuild(&[port("DDJ-FLX4")]);
        let jogs = |rt: &Runtime| rt.active.iter().filter(|r| r.map.script.starts_with("jog")).map(|r| r.map.script.clone()).collect::<BTreeSet<_>>();
        assert_eq!(jogs(&rt), ["jog 512".to_string()].into());
        let view = |rt: &Runtime, id: &str| rt.ready_views(&[port("DDJ-FLX4")]).into_iter().find(|v| v.id == id).unwrap();
        assert_eq!((view(&rt, "ddj-flx4").turn, view(&rt, "ddj-flx4").measured), (Some(512), false));
        assert_eq!(view(&rt, "launchpad-x").turn, None, "no jog");
        rt.ready.turns.insert("ddj-flx4".into(), 3600);
        rt.rebuild(&[port("DDJ-FLX4")]);
        assert_eq!(jogs(&rt), ["jog 3600".to_string()].into());
        let v = view(&rt, "ddj-flx4");
        assert_eq!((v.turn, v.measured, v.on, v.device.as_deref()), (Some(3600), true, true, Some("DDJ-FLX4")));
        assert_eq!((view(&rt, "ddj-400").on, view(&rt, "ddj-400").device), (true, None), "not here, but would work");
    }

    #[test]
    fn which_port_is_the_device() {
        let all: Vec<Ready> = built_in().collect();
        let on = |port: &str, windows| all.iter().filter(|r| r.fits_on(port, windows)).map(|r| r.file.id.as_str()).collect::<Vec<_>>();
        assert_eq!(on("DJControl Inpulse 300", false), ["inpulse-300"]);
        assert!(on("DJControl Inpulse 300 MK2", false).is_empty(), "another device");
        assert_eq!(on("APC mini mk2 Control", false), ["apc-mini-mk2"]);
        assert!(on("APC mini mk2 Notes", false).is_empty() && on("MIDIIN2 (APC mini mk2)", true).is_empty());
        // The Launchpads: their second interface, named in two ways.
        assert_eq!(on("Launchpad X LPX MIDI Out", false), ["launchpad-x"]);
        assert!(on("Launchpad X LPX DAW Out", false).is_empty());
        assert!(on("LPX MIDI", true).is_empty());
        assert_eq!(on("MIDIIN2 (LPX MIDI)", true), ["launchpad-x"]);
        assert_eq!(on("MIDIIN2 (LPMiniMK3 MIDI)", true), ["launchpad-mini-mk3"]);
        assert!(on("", false).is_empty() && on("Pult", false).is_empty());
    }

    #[test]
    fn own_rows_come_first() {
        let mut rt = runtime();
        rt.ready.on.insert("ddj-400".into(), true);
        rt.midi_maps = vec![own("DDJ-400", Kind::Note, 11, Mode::Button, "sync"), own("", Kind::Cc, 0, Mode::Fader, "volume")];
        rt.rebuild(&[port("DDJ-400")]);
        assert_eq!(send(&mut rt, "DDJ-400", &[0x90, 11, 127]), [Effect::Deck(0, D::SetSync(true))], "instead of play, not with it");
        assert_eq!(send(&mut rt, "DDJ-400", &[0x90, 12, 127]), [Effect::Deck(0, D::CueDown)], "the rest is there");
        // A fader read in 7 bits is the same one in 14.
        assert!(rt.active.iter().all(|r| r.map.script != "tempo" || r.map.deck == Some(1)));
        assert!(rt.active.iter().any(|r| r.id == "midi:DDJ-400:0") && rt.active.iter().any(|r| r.id.starts_with("midi:DDJ-400:r")));
    }

    #[test]
    fn a_controller_mapped_by_hand_is_left_alone() {
        let mut rt = runtime();
        rt.midi_maps = vec![own("DDJ-400", Kind::Note, 99, Mode::Button, "play")];
        assert!(rt.rebuild(&[port("DDJ-400")]).news);
        assert_eq!((rt.ready.on.get("ddj-400"), rt.active.len()), (Some(&false), 1));
        // The answer stays when the rows go.
        rt.midi_maps.clear();
        rt.rebuild(&[port("DDJ-400")]);
        assert_eq!(rt.active.len(), 0);
        // Rows for any device: these are for something else …
        rt.midi_maps = vec![own("", Kind::Note, 99, Mode::Button, "play")];
        rt.rebuild(&[port("DDJ-FLX4")]);
        assert_eq!(rt.ready.on.get("ddj-flx4"), Some(&true));
        // … and these are the controller's own buttons.
        rt.midi_maps.push(own("", Kind::Cc, 19, Mode::Fader, "volume"));
        rt.ready.on.clear();
        assert!(rt.rebuild(&[port("DDJ-FLX4")]).news);
        assert_eq!((rt.ready.on.get("ddj-flx4"), rt.active.len()), (Some(&false), 2));
    }

    #[test]
    fn the_effect_knob_of_a_ddj_flx4_goes_with_the_effect() {
        let mut rt = runtime();
        rt.rebuild(&[port("DDJ-FLX4")]);
        let mut turned = |on: [bool; 2]| {
            (rt.world.decks[0].fx_on[0], rt.world.decks[1].fx_on[0]) = (on[0], on[1]);
            assert!(send(&mut rt, "DDJ-FLX4", &[0xB4, 2, 127]).is_empty());
            let decks: Vec<usize> = send(&mut rt, "DDJ-FLX4", &[0xB4, 34, 127])
                .into_iter()
                .map(|e| match e {
                    Effect::Ui(run::Ui::FxParam { deck, index: 0, value: Some(1.0), by: None }) => deck,
                    e => panic!("{e:?}"),
                })
                .collect();
            decks
        };
        // One knob, two decks: that of the deck in the room stays as it is.
        assert_eq!(turned([true, false]), [0]);
        assert_eq!(turned([false, true]), [1]);
        assert_eq!(turned([true, true]), [0, 1]);
        assert_eq!(turned([false, false]), [0, 1], "set before it is switched on");
    }

    #[test]
    fn copied_into_the_own_rows() {
        let mut rt = runtime();
        let here = [port(PAD_X)];
        assert!(rt.adopt("launchpad-x", &[]).unwrap_err().contains("Launchpad X"), "not plugged in");
        rt.rebuild(&here);
        let ready = rt.active.len();
        rt.midi_maps = vec![own(&here[0].name, Kind::Note, 81, Mode::Button, "sync")];
        rt.adopt("launchpad-x", &here).unwrap();
        assert_eq!((rt.midi_maps.len(), rt.ready.on.get("launchpad-x")), (ready, Some(&false)));
        assert!(rt.midi_maps.iter().all(|m| m.device == here[0].name));
        // The pads must stay in the mode the rows are for, and in colour.
        let change = rt.rebuild(&here);
        assert!(change.out.iter().all(|(_, m)| m[..6] != [0xF0, 0, 0x20, 0x29, 2, 0x0C] || m[6] != 0x0E), "neither left nor entered again");
        assert_eq!(rt.active.len(), ready);
        assert!(rt.active.iter().all(|r| r.scheme.is_some()));
        // Without the rows there is nothing left to stay in it for.
        rt.midi_maps.clear();
        let out = rt.rebuild(&here).out;
        assert_eq!(out.last().unwrap().1, [0xF0, 0, 0x20, 0x29, 2, 0x0C, 0x0E, 0, 0xF7]);
    }

    #[test]
    fn a_launchpad_is_put_into_its_mode_and_back() {
        let hello = vec![0xF0, 0, 0x20, 0x29, 2, 0x0D, 0x0E, 1, 0xF7];
        let bye = vec![0xF0, 0, 0x20, 0x29, 2, 0x0D, 0x0E, 0, 0xF7];
        let name = PAD_MINI;
        let mut rt = runtime();
        // Its output is not there yet, then it is.
        assert!(rt.rebuild(&[Device { output: false, ..port(name) }]).out.is_empty());
        assert_eq!(rt.rebuild(&[port(name)]).out, [(name.to_string(), hello.clone())]);
        assert!(rt.rebuild(&[port(name)]).out.is_empty(), "once");
        // Off: the lights first, then the mode.
        rt.ready.switch("launchpad-mini-mk3", false, &[port(name)]).unwrap();
        let out = rt.rebuild(&[port(name)]).out;
        assert!(out.len() > 64, "{}", out.len());
        assert_eq!(out.last().unwrap().1, bye);
        assert!(out[..out.len() - 1].iter().all(|(_, m)| m[6] == 3 && m[9..12] == [0, 0, 0] || m[0] == 0x90 || m[0] == 0xB0));
        // Plugged in again: hello again.
        rt.ready.switch("launchpad-mini-mk3", true, &[port(name)]).unwrap();
        rt.rebuild(&[]);
        assert_eq!(rt.rebuild(&[port(name)]).out, [(name.to_string(), hello)]);
        // The app closes.
        assert_eq!(rt.farewell().last().unwrap().1, bye);
        rt.closing = true;
        assert!(rt.midi_leds().is_empty(), "the lights stay out");
    }

    #[test]
    fn pads_in_the_colours_of_the_cues() {
        let mut rt = runtime();
        rt.rebuild(&[port("APC mini mk2")]);
        rt.world.decks[0].hot_cues = [true; dj_engine::HOT_CUES];
        assert!(rt.wants_colors());
        let leds = rt.midi_leds();
        // Rows 8 and 7, notes 56… and 48…; the eight standard colours are
        // eight different ones of the palette.
        let color = |leds: &[(String, Vec<u8>)], note: u8| leds.iter().find(|(_, m)| m[0] == 0x96 && m[1] == note).map(|(_, m)| m[2]);
        let got: Vec<u8> = (56..60).chain(48..52).filter_map(|n| color(&leds, n)).collect();
        assert_eq!(got, [4, 96, 109, 28, 36, 91, 116, 52]);
        // Of deck B nothing is set: the pads can still be made out.
        assert!((60..64).all(|n| color(&leds, n).is_some_and(|c| c != 0)));
        // A jump has no light of its own, only a colour to be found by.
        assert!(color(&leds, 24).is_some_and(|c| c != 0));
        // Another colour for one cue: one pad.
        rt.world.decks[0].hot_colors[2] = [0, 255, 0];
        assert_eq!(rt.midi_leds(), [("APC mini mk2".to_string(), vec![0x96, 58, 21])]);
        // On a Launchpad as red, green and blue.
        rt.rebuild(&[port(PAD_X)]);
        let leds = rt.midi_leds();
        assert!(leds.contains(&(PAD_X.into(), vec![0xF0, 0, 0x20, 0x29, 2, 0x0C, 3, 3, 83, 0, 127, 0, 0xF7])));
        assert!(leds.contains(&(PAD_X.into(), vec![0xF0, 0, 0x20, 0x29, 2, 0x0C, 3, 3, 81, 127, 38, 47, 0xF7])));
        // On a controller without colours nobody asks for them.
        rt.rebuild(&[port("DDJ-400")]);
        assert!(!rt.wants_colors());
    }

    #[test]
    fn rows_written_as_one() {
        let row = |s: &str| serde_json::from_str::<RowFile>(s).unwrap();
        let base = r#""kind":"note","channel":7,"number":16,"mode":"button""#;
        let r = expand(&row(&format!(r#"{{{base},"script":"loop {{}}","label":"L {{}}","count":3,"step":2,"args":["1","2","4"],"decks":2,"deckStep":2}}"#)), 512).unwrap();
        let got: Vec<_> = r.iter().map(|m| (m.channel, m.number, m.deck, m.script.as_str(), m.label.as_str())).collect();
        assert_eq!(got[..3], [(7, 16, Some(0), "loop 1", "L 1"), (7, 18, Some(0), "loop 2", "L 2"), (7, 20, Some(0), "loop 4", "L 4")]);
        assert_eq!((got.len(), got[5]), (6, (9, 20, Some(1), "loop 4", "L 4")));
        let one = expand(&row(&format!(r#"{{{base},"script":"jog {{turn}}"}}"#)), 700).unwrap();
        assert_eq!((one.len(), one[0].script.as_str(), one[0].deck), (1, "jog 700", None));
        for bad in [r#""count":0"#, r#""count":500"#, r#""decks":3"#, r#""count":2,"args":["1"]"#, r#""count":8,"step":32"#, r#""decks":2,"deckStep":9"#, r#""count":8,"step":-4"#] {
            assert!(expand(&row(&format!(r#"{{{base},"script":"play",{bad}}}"#)), 512).is_err(), "{bad}");
        }
    }

    #[test]
    fn files_that_are_refused() {
        let no = |text: &str| parse(text, true).map(|_| ()).unwrap_err();
        for text in ["", "{}", "[1]", r#"{"format":"other","version":1}"#, r#"{"format":"dj-mode-controller"}"#, r#"{"format":"dj-mode-controller","version":1}"#] {
            assert_eq!(no(text), NOT_OURS, "{text}");
        }
        assert_eq!(no(r#"{"format":"dj-mode-controller","version":2,"midi":{}}"#), "Файл сделан в более новой версии программы");
        let rows = |r: &str| file("x", &format!(r#"{{"match":{{"any":["X"]}},"rows":[{r}]}}"#));
        let play = r#"{"kind":"note","channel":0,"number":1,"mode":"button","script":"play"}"#;
        let e = no(&rows(&format!(r#"{play},{{"kind":"note","channel":0,"number":2,"mode":"button","script":"plai","label":"Play"}}"#)));
        assert!(e.starts_with("Строка 2 («Play»): "), "{e}");
        let e = no(&rows(&format!(r#"{play},{{"kind":"nota","channel":0,"number":2,"mode":"button","script":"play"}}"#)));
        assert!(e.starts_with("Строка 2: "), "{e}");
        assert!(no(&rows(r#"{"kind":"cc14","channel":0,"number":40,"mode":"fader","script":"volume"}"#)).contains("0…31"));
        assert!(no(&rows(r##"{"kind":"note","channel":0,"number":4,"mode":"button","script":"play","led":true,"light":{"on":200}}"##)).contains("подсветки"));
        // Scripts nobody writes: too deep, or grown out of all bounds.
        let row = |script: &str, more: &str| rows(&format!(r#"{{"kind":"note","channel":0,"number":2,"mode":"button","script":"{script}"{more}}}"#));
        assert!(no(&row(&format!("{}play{}", "(".repeat(100_000), ")".repeat(100_000)), "")).contains(TOO_LONG));
        assert!(no(&row(&format!("{}play{}", "(".repeat(900), ")".repeat(900)), "")).contains("вложенных"));
        assert!(no(&row(&"{}".repeat(250_000), &format!(r#","args":["{}"]"#, "a".repeat(400_000)))).contains(TOO_LONG));
        let e = no(&row(&"{}".repeat(900), r#","args":["play;"]"#));
        assert!(e.contains(TOO_LONG), "within bounds until it is filled in: {e}");
        let e = no(&row("plai", &format!(r#","label":"{}""#, "я".repeat(150))));
        assert!(e.chars().count() < 120, "{e}");
        assert!(no(&row("play", &format!(r#","label":"{}""#, "я".repeat(300_000)))).chars().count() < 120);
        assert!(no(&row("play", &format!(r#","count":128,"light":{{"color":"{}"}}"#, "0".repeat(400_000)))).contains(TOO_LONG));
        // Too much of it.
        let many = [r#"{"kind":"note","channel":0,"number":0,"mode":"button","script":"play","count":128,"decks":2,"deckStep":1}"#; 8].join(",");
        assert_eq!(no(&rows(&many)), TOO_BIG);
        let dir = Dir::new("big");
        let path = dir.0.join("big.json");
        std::fs::write(&path, vec![b' '; MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(read(&path).unwrap_err(), TOO_BIG);
        std::fs::write(&path, [0xFF, 0xFE, 0]).unwrap();
        assert_eq!(read(&path).unwrap_err(), NOT_OURS);
        assert_eq!(read(&dir.0).unwrap_err(), NOT_OURS);
        assert!(read(&dir.0.join("none.json")).unwrap_err().starts_with("Не удалось открыть файл"));
        // Commands for the device: system exclusive and nothing else.
        let init = |list: &str| file("x", &format!(r#"{{"match":{{"any":["X"]}},"init":[{list}],"rows":[]}}"#));
        assert!(parse(&init(r#""F0 00 20 7F F7""#), true).is_ok());
        let long = format!(r#""F0 {} F7""#, vec!["00"; 63].join(" "));
        for bad in [r#""90 0B 7F""#, r#""F0 80 F7""#, r#""F0 F7""#, r#""F0 00""#, r#""F0 0 F7""#, r#""F0 n F7""#, r#""FF""#, r#""""#, &long, &vec![r#""F0 00 F7""#; 17].join(",")] {
            assert_eq!(no(&init(bad)), BAD_COMMAND, "{bad}");
        }
        let scheme = |s: &str| file("x", &format!(r#"{{"match":{{"any":["X"]}},"scheme":{s},"rows":[]}}"#));
        assert!(parse(&scheme(r#"{"type":"sysex","bytes":"F0 n r g b F7","max":127}"#), true).is_ok());
        assert_eq!(no(&scheme(r#"{"type":"sysex","bytes":"F0 n r g b F7","max":255}"#)), BAD_COMMAND);
        assert!(no(&scheme(r##"{"type":"palette","colors":["#000000"]}"##)).contains("128"));
        // A link that is no link is left out; unknown fields do not matter.
        let odd = file("Мой Pult №2!", PLAY).replace("\"midi\"", r#""more":1,"tested":true,"source":{"title":"T","url":"http://x"},"midi""#);
        let r = parse(&odd, true).unwrap();
        assert_eq!((r.file.id.as_str(), r.file.source.unwrap().url.as_str()), ("pult-2", ""));
        assert_eq!(slug("Пульт"), "mapping");
    }

    #[test]
    fn imported_files_are_kept() {
        let dir = Dir::new("import");
        let mut rt = runtime();
        rt.ready = Store::load(&dir.0);
        let count = rt.ready.files.len();
        let add = |rt: &mut Runtime, text: &str| rt.ready.add(parse(text, true).unwrap(), &[]).unwrap();
        // With the same device as a built-in one, and its id.
        let mine = file("ddj-400", &PLAY.replace("\"Pult\"", "\"DDJ-400\""));
        assert_eq!(add(&mut rt, &mine), "ddj-400-import");
        rt.rebuild(&[port("DDJ-400")]);
        assert_eq!(rt.active.len(), 1, "the imported one wins");
        let on = |rt: &Runtime, id: &str| rt.ready_views(&[port("DDJ-400")]).into_iter().find(|v| v.id == id).map(|v| (v.on, v.imported));
        assert_eq!((on(&rt, "ddj-400-import"), on(&rt, "ddj-400")), (Some((true, true)), Some((false, false))));
        // Switched over to the other one, and back.
        rt.ready.switch("ddj-400", true, &[port("DDJ-400")]).unwrap();
        rt.rebuild(&[port("DDJ-400")]);
        assert_eq!((on(&rt, "ddj-400-import"), on(&rt, "ddj-400")), (Some((false, true)), Some((true, false))));
        assert!(rt.active.len() > 60);
        // The same one again replaces itself, another of that id does not.
        assert_eq!(add(&mut rt, &mine), "ddj-400-import");
        assert_eq!(add(&mut rt, &file("a", PLAY)), "a");
        assert_eq!(add(&mut rt, &file("a", PLAY).replace("Pult a", "Other")), "a-2");
        assert_eq!(rt.ready.files.len(), count + 3);
        // Of two for one device only the last one is on, plugged in or not:
        // a restart does not swap them.
        assert_eq!((rt.ready.on.get("a"), rt.ready.on.get("a-2")), (Some(&false), Some(&true)));
        // Kept over a restart, with a damaged one beside them.
        std::fs::write(dir.0.join(FOLDER).join("bad.json"), "{").unwrap();
        std::fs::write(dir.0.join(FOLDER).join("moved.json"), file("b", PLAY)).unwrap();
        let again = Store::load(&dir.0);
        assert_eq!(again.files.len(), count + 3);
        assert!(again.files[..3].iter().all(|r| r.imported));
        // Only what was imported can go.
        assert!(rt.ready.remove("ddj-400", &[]).unwrap_err().contains("Встроенный"));
        assert!(rt.ready.remove("../a", &[]).is_err() && rt.ready.remove("nobody", &[]).is_err());
        rt.ready.remove("a-2", &[]).unwrap();
        assert!(!dir.0.join(FOLDER).join("a-2.json").exists());
        assert!(!rt.ready.on.contains_key("a-2"));
        // The one that made way for it works again.
        rt.rebuild(&[port("Pult")]);
        assert_eq!((rt.active.len(), rt.ready.on.get("a")), (1, Some(&true)));
        // Copied: the built-in one for the same device does not step in.
        rt.ready.switch("ddj-400-import", true, &[]).unwrap();
        rt.adopt("ddj-400-import", &[port("DDJ-400")]).unwrap();
        rt.rebuild(&[port("DDJ-400")]);
        assert_eq!((rt.active.len(), rt.midi_maps.len()), (1, 1));
    }

    #[test]
    fn a_file_goes_out_and_comes_back() {
        let dir = Dir::new("export");
        let mut rt = runtime();
        let name = PAD_X;
        assert!(rt.export(name, "X").unwrap_err().contains("подключите"));
        rt.ready.on.insert("launchpad-x".into(), true);
        rt.midi_maps = vec![own(name, Kind::Note, 81, Mode::Button, "sync"), own("Other", Kind::Note, 1, Mode::Button, "play")];
        rt.rebuild(&[port(name)]);
        let path = dir.0.join("mine.json");
        write(&path, &rt.export(name, "  Мой  Launchpad ").unwrap()).unwrap();
        let back = read(&path).unwrap();
        assert_eq!((back.file.name.as_str(), back.file.id.as_str(), back.file.tested), ("Мой Launchpad", "launchpad", false));
        let built_in = rt.ready.get("launchpad-x").unwrap();
        assert_eq!((&back.init, &back.exit, &back.scheme), (&built_in.init, &built_in.exit, &built_in.scheme));
        assert!(back.fits_on("Launchpad X LPX MIDI Out", false) && back.fits_on("MIDIIN2 (LPX MIDI)", true), "for the same ports");
        assert_eq!(back.rows(TURN).len(), built_in.rows(TURN).len(), "the own row stands for the ready one");
        // As the only one it runs the same.
        let before: BTreeSet<String> = rt.active.iter().map(|r| format!("{:?}", MidiMap { device: String::new(), ..r.map.clone() })).collect();
        let mut other = runtime();
        other.ready.folder = dir.0.join(FOLDER);
        other.ready.add(back, &[]).unwrap();
        other.rebuild(&[port(name)]);
        assert_eq!(other.active.iter().map(|r| format!("{:?}", r.map)).collect::<BTreeSet<_>>(), before);
        // A controller nobody has a file for: by its port.
        rt.midi_maps = vec![own("Pult", Kind::Cc, 1, Mode::Fader, "volume")];
        rt.rebuild(&[port("Pult")]);
        let f = check(rt.export("Pult", "").unwrap(), true).unwrap();
        assert_eq!((f.file.name.as_str(), f.rows(TURN).len(), f.fits("Pult")), ("Pult", 1, true));
    }
}
