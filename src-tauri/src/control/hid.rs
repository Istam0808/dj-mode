//! HID controllers: devices that send reports of their own instead of MIDI.
//!
//! Off by default, and only what the DJ picks is opened. Keyboards, mice,
//! touchpads and security keys are neither listed nor opened, whatever else
//! the same device can do: see [`allowed`]. What the bits of a report mean
//! is learned by moving a control ([`super::hid_learn`]) or comes with a
//! mapping file; the scripts run the same way as for MIDI.
//!
//! One thread lists and opens the devices (on a Mac the system's manager
//! belongs to the thread that made it), each open one is read by its own.
#![cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]

use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use super::hid_learn::{around, Found, Learner, Phase};
use super::midi::{Act, Fader};
use super::run::{Effect, Input};
use super::script::Stmt;
use super::{run, Runtime};
use crate::{AppState, UI_DECKS};

type CmdResult<T> = Result<T, String>;

const FILE: &str = "hid.json";
/// Bytes in a report, at most.
const MAX_REPORT: u16 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HidMode {
    /// Down while it is not 0.
    Button,
    /// `min`…`max` as 0…1.
    Fader,
    /// Counts on and round: the difference to the last report.
    Counter,
    /// Signed steps in each report.
    Delta,
}

fn yes() -> bool {
    true
}

/// A control: where it is in the reports, and what it runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HidMap {
    /// The device's id; empty in a mapping file.
    #[serde(default)]
    pub device: String,
    /// The report's number; 0 for a device that has only one kind.
    #[serde(default)]
    pub report: u8,
    /// First bit, from the first data byte (the report's number is not
    /// data), the lowest bit of a byte first.
    pub at: u16,
    /// Bits, 1…16.
    pub len: u8,
    pub mode: HidMode,
    #[serde(default)]
    pub min: u16,
    #[serde(default)]
    pub max: u16,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub deck: Option<usize>,
    pub script: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "yes")]
    pub takeover: bool,
}

impl HidMap {
    /// Both read some bit of the same reports.
    fn overlaps(&self, o: &HidMap) -> bool {
        let end = |m: &HidMap| m.at as u32 + m.len as u32;
        self.report == o.report && (self.at as u32) < end(o) && (o.at as u32) < end(self)
    }

    fn check(&self, name: &str) -> CmdResult<()> {
        if !(1..=16).contains(&self.len) || self.at as u32 + self.len as u32 > MAX_REPORT as u32 * 8 {
            return Err(format!("{name}: длина 1…16 бит, байт 0…{}", MAX_REPORT - 1));
        }
        if self.mode == HidMode::Fader && self.min >= self.max {
            return Err(format!("{name}: «до» должно быть больше «от»"));
        }
        if self.deck.is_some_and(|d| d >= UI_DECKS) {
            return Err(format!("{name}: нет такой деки"));
        }
        super::check_script(name, &self.script)
    }
}

fn check_rows(rows: &[HidMap]) -> CmdResult<()> {
    rows.iter().enumerate().try_for_each(|(i, m)| m.check(&super::row_name(i, &m.label)))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HidSettings {
    pub enabled: bool,
    /// Ids of the devices to open.
    pub picked: Vec<String>,
    pub maps: Vec<HidMap>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Stored {
    enabled: bool,
    picked: Vec<String>,
    maps: Vec<HidMap>,
    /// What picked devices are called, for when they are not plugged in.
    names: BTreeMap<String, String>,
}

/// The HID part of a mapping file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HidPart {
    vendor: u16,
    product: u16,
    /// 0: any.
    #[serde(default)]
    usage_page: u16,
    #[serde(default)]
    usage: u16,
    #[serde(default)]
    pub rows: Vec<HidMap>,
    #[serde(default)]
    outputs: Vec<HidOutput>,
}

/// A report with lights, sent when something in it changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HidOutput {
    report: u8,
    /// Data bytes, without the report's number.
    len: u16,
    /// What they are before the lights; the rest is 0.
    init: Vec<u8>,
    leds: Vec<HidLed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HidLed {
    byte: u16,
    /// Only this bit of it (then any `on` but 0 sets it).
    bit: Option<u8>,
    on: u8,
    off: u8,
    /// Bytes for red, green and blue instead of `byte`, each 0…`on`.
    rgb: Option<[u16; 3]>,
    /// "#rrggbb" when lit; a hot cue shines in its own.
    color: Option<String>,
    deck: Option<usize>,
    script: String,
}

impl Default for HidLed {
    fn default() -> Self {
        HidLed { byte: 0, bit: None, on: 127, off: 0, rgb: None, color: None, deck: None, script: String::new() }
    }
}

impl HidLed {
    fn draw(&self, data: &mut [u8], on: bool, own: Option<[u8; 3]>) {
        if let Some(at) = self.rgb {
            let c = own.or_else(|| crate::cues::rgb(self.color.as_deref()?)).unwrap_or([255; 3]);
            for (at, c) in at.into_iter().zip(c) {
                if let Some(b) = data.get_mut(at as usize) {
                    *b = if on { (c as f64 / 255.0 * self.on as f64).round() as u8 } else { self.off };
                }
            }
            return;
        }
        let Some(b) = data.get_mut(self.byte as usize) else { return };
        let v = if on { self.on } else { self.off };
        match self.bit {
            Some(bit) if v != 0 => *b |= 1 << bit,
            Some(bit) => *b &= !(1 << bit),
            None => *b = v,
        }
    }
}

impl HidPart {
    pub fn same_device(&self, o: &HidPart) -> bool {
        let of = |p: &HidPart| (p.vendor, p.product, p.usage_page, p.usage);
        of(self) == of(o)
    }

    fn fits(&self, d: &Device) -> bool {
        (self.vendor, self.product) == (d.vendor, d.product)
            && (self.usage_page == 0 || self.usage_page == d.usage_page)
            && (self.usage == 0 || self.usage == d.usage)
    }

    /// Rows and lights are what they should be.
    pub fn check(&self) -> CmdResult<()> {
        check_rows(&self.rows)?;
        for o in &self.outputs {
            let inside = |b: u16| b < o.len;
            let ok = (1..=MAX_REPORT).contains(&o.len) && o.init.len() <= o.len as usize && self.outputs.len() <= 16 && o.leds.len() <= 1024;
            let led = |l: &HidLed| {
                l.rgb.map_or(inside(l.byte), |c| c.into_iter().all(inside))
                    && l.bit.is_none_or(|b| b < 8)
                    && l.deck.is_none_or(|d| d < UI_DECKS)
                    && l.color.as_deref().is_none_or(|c| crate::cues::rgb(c).is_some())
            };
            if !ok || !o.leds.iter().all(led) {
                return Err("В файле неверно описана подсветка".into());
            }
            for l in &o.leds {
                super::check_script("Подсветка", &l.script)?;
            }
        }
        Ok(())
    }
}

/// `len` bits from bit `at`, the lowest first. None: the report is shorter.
pub fn extract(data: &[u8], at: u16, len: u8) -> Option<u32> {
    let end = at as usize + len as usize;
    if end > data.len() * 8 {
        return None;
    }
    Some((at as usize..end).enumerate().fold(0, |v, (i, b)| v | ((data[b / 8] >> (b % 8) & 1) as u32) << i))
}

/// A field that says steps, as a signed number.
fn signed(v: u32, len: u8) -> i32 {
    around(0, v, len)
}

/// A fader's value as 0…1; its middle is the middle, also where no whole
/// number is.
fn level(m: &HidMap, v: u32) -> f64 {
    let x = ((v as f64 - m.min as f64) / (m.max as f64 - m.min as f64)).clamp(0.0, 1.0);
    let x = if m.invert { 1.0 - x } else { x };
    if (x - 0.5).abs() <= 0.004 {
        0.5
    } else {
        x
    }
}

// ------------------------------------------------------------- filter --

/// A device as the system lists it: one entry per use it declares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    path: CString,
    vendor: u16,
    product: u16,
    usage_page: u16,
    usage: u16,
    interface: i32,
    /// On USB or Bluetooth: something plugged in, not a part of the computer.
    outside: bool,
    name: String,
    maker: String,
    /// Only to tell what belongs together; never kept or shown.
    serial: String,
}

impl Info {
    fn id(&self) -> String {
        format!("{:04x}:{:04x}:{:04x}.{:04x}:{}", self.vendor, self.product, self.usage_page, self.usage, self.interface)
    }

    fn unit(&self) -> (u16, u16, &str) {
        (self.vendor, self.product, &self.serial)
    }
}

/// May this entry be opened? A joystick, a gamepad or something of the
/// maker's own; and nothing in the same device types, points or signs in:
/// a pointer, mouse, keyboard, keypad, touchpad or security key anywhere in
/// it puts all of it out of bounds, volume keys and phone buttons (a
/// headset) or power keys the interface they are on.
fn allowed(all: &[Info], x: &Info) -> bool {
    let private = |i: &Info| matches!((i.usage_page, i.usage), (0x01, 0x01 | 0x02 | 0x06 | 0x07) | (0x0D, _) | (0xF1D0, _));
    let system = |i: &Info| matches!((i.usage_page, i.usage), (0x01, 0x80) | (0x0B, _) | (0x0C, _));
    let wanted = matches!((x.usage_page, x.usage), (0x01, 0x04 | 0x05 | 0x08) | (0xFF00.., _));
    // (`x` itself is looked at too, in case it is not in the list.)
    let mut unit = all.iter().filter(|i| i.unit() == x.unit()).chain([x]);
    x.outside && wanted && !unit.any(|i| private(i) || (i.interface == x.interface && system(i)))
}

/// What to list, one entry per path, and how many devices are left out.
fn sort_out(all: &[Info]) -> (Vec<Info>, usize) {
    let mut found: Vec<Info> = Vec::new();
    for x in all.iter().filter(|x| allowed(all, x)) {
        if !found.iter().any(|f| f.path == x.path) {
            found.push(x.clone());
        }
    }
    let mut hidden: Vec<_> = all.iter().filter(|x| x.outside && !found.iter().any(|f| f.unit() == x.unit())).map(Info::unit).collect();
    hidden.sort_unstable();
    hidden.dedup();
    let hidden = hidden.len();
    (found, hidden)
}

/// The device puts a number in front of its reports.
fn numbered(descriptor: &[u8]) -> bool {
    let mut i = 0;
    while let Some(&b) = descriptor.get(i) {
        if b & 0xFC == 0x84 {
            return true;
        }
        i += if b == 0xFE { 3 + descriptor.get(i + 1).copied().unwrap_or(0) as usize } else { 1 + [0, 1, 2, 4][b as usize & 3] };
    }
    false
}

/// Why a device did not open, in words.
fn open_error(name: &str, e: &str, mac: bool) -> String {
    if mac && (e.contains("not permitted") || e.to_ascii_lowercase().contains("0xe00002e2")) {
        return format!(
            "macOS не разрешила открыть «{name}». Системные настройки → Конфиденциальность и безопасность → Мониторинг ввода: включите DJ Mode и перезапустите программу. Если DJ Mode уже в списке — удалите из него и добавьте заново"
        );
    }
    format!("Не удалось открыть «{name}»: возможно, его держит другая программа. Закройте её и подключите контроллер снова")
}

// ------------------------------------------------------------- runtime --

/// A plugged-in device that may be opened.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    id: String,
    name: String,
    maker: String,
    vendor: u16,
    product: u16,
    usage_page: u16,
    usage: u16,
}

impl From<&Info> for Device {
    fn from(i: &Info) -> Device {
        Device { id: i.id(), name: i.name.clone(), maker: i.maker.clone(), vendor: i.vendor, product: i.product, usage_page: i.usage_page, usage: i.usage }
    }
}

struct Row {
    /// The row's number, a ready one's with an "r".
    id: String,
    map: HidMap,
    stmt: Stmt,
}

struct Output {
    spec: HidOutput,
    stmts: Vec<Option<Stmt>>,
    sent: Option<Vec<u8>>,
}

impl Output {
    /// The report, its number first. `lit`: a light's state and own colour.
    fn draw(&self, lit: impl Fn(&HidLed, &Stmt) -> (bool, Option<[u8; 3]>)) -> Vec<u8> {
        let mut out = vec![self.spec.report];
        out.extend(&self.spec.init);
        out.resize(1 + self.spec.len as usize, 0);
        for (l, stmt) in self.spec.leds.iter().zip(&self.stmts) {
            let (on, own) = stmt.as_ref().map_or((false, None), |s| lit(l, s));
            l.draw(&mut out[1..], on, own);
        }
        out
    }

    fn dark(&self) -> Vec<u8> {
        self.draw(|_, _| (false, None))
    }
}

/// The HID side of the runtime: settings, what is plugged in, what runs.
#[derive(Default)]
pub struct HidRun {
    settings: HidSettings,
    names: BTreeMap<String, String>,
    present: Vec<Device>,
    hidden: usize,
    /// Why devices did not open, by id.
    errors: BTreeMap<String, String>,
    rows: HashMap<String, Vec<Row>>,
    /// The mapping file in force, by device.
    files: HashMap<String, String>,
    outputs: HashMap<String, Vec<Output>>,
    /// The last report, by device, which of several alike, and number.
    last: HashMap<(String, usize, u8), Vec<u8>>,
}

impl HidRun {
    pub fn load(dir: &Path) -> HidRun {
        let s: Stored = super::read_stored(dir, FILE);
        HidRun { settings: HidSettings { enabled: s.enabled, picked: s.picked, maps: s.maps }, names: s.names, ..HidRun::default() }
    }

    pub fn save(&self, dir: &Path) -> CmdResult<()> {
        let s = self.settings.clone();
        let stored = Stored { enabled: s.enabled, picked: s.picked, maps: s.maps, names: self.names.clone() };
        super::replace(&dir.join(FILE), &serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?)
    }

    /// Remember what the picked devices are called. True: something new.
    fn learn_names(&mut self) -> bool {
        let picked: Vec<(String, String)> =
            self.present.iter().filter(|d| self.settings.picked.contains(&d.id)).map(|d| (d.id.clone(), d.name.clone())).collect();
        picked.into_iter().fold(false, |news, (id, name)| self.names.insert(id, name.clone()) != Some(name) || news)
    }

    /// The plugged-in device a mapping file is for.
    pub fn connected(&self, p: &HidPart) -> Option<String> {
        self.present.iter().find(|d| p.fits(d)).map(|d| d.id.clone())
    }

    pub fn in_force(&self, device: &str, file: &str) -> bool {
        self.file(device) == Some(file)
    }

    pub fn file(&self, device: &str) -> Option<&str> {
        self.files.get(device).map(String::as_str)
    }

    /// Copy a file's rows into the DJ's own, except where one is already.
    pub fn adopt(&mut self, device: &str, rows: Vec<HidMap>) {
        let own: Vec<HidMap> = self.settings.maps.iter().filter(|m| m.device == device).cloned().collect();
        let new = rows.into_iter().filter(|m| !own.iter().any(|o| o.overlaps(m)));
        self.settings.maps.extend(new.map(|m| HidMap { device: device.into(), ..m }));
    }

    /// What a plugged-in device runs, for a file. `base`: the file it runs.
    pub fn export(&self, device: &str, base: Option<&HidPart>) -> Option<HidPart> {
        let d = self.present.iter().find(|d| d.id == device)?;
        let rows: Vec<HidMap> = self.rows.get(device)?.iter().map(|r| HidMap { device: String::new(), ..r.map.clone() }).collect();
        if rows.is_empty() {
            return None;
        }
        let outputs = base.map(|b| b.outputs.clone()).unwrap_or_default();
        Some(HidPart { vendor: d.vendor, product: d.product, usage_page: d.usage_page, usage: d.usage, rows, outputs })
    }

    /// Fields that mean something in every report, changed or not.
    fn deltas(&self) -> HashMap<String, Vec<Field>> {
        let of = |rows: &Vec<Row>| rows.iter().filter(|r| r.map.mode == HidMode::Delta).map(|r| (r.map.report, r.map.at, r.map.len)).collect();
        self.rows.iter().map(|(d, rows)| (d.clone(), of(rows))).collect()
    }

    /// Some light shows a colour.
    pub fn colored(&self) -> bool {
        self.outputs.values().flatten().any(|o| o.spec.leds.iter().any(|l| l.rgb.is_some()))
    }

    fn view(&self) -> HidView {
        let picked = |id: &String| self.settings.picked.contains(id);
        let mut devices: Vec<HidDevice> = Vec::new();
        for d in &self.present {
            // (Two alike share the line.)
            if !devices.iter().any(|x| x.id == d.id) {
                let error = self.errors.get(&d.id).cloned();
                devices.push(HidDevice { id: d.id.clone(), name: d.name.clone(), maker: d.maker.clone(), connected: true, picked: picked(&d.id), error });
            }
        }
        for id in &self.settings.picked {
            if !devices.iter().any(|x| x.id == *id) {
                let name = self.names.get(id).unwrap_or(id).clone();
                devices.push(HidDevice { id: id.clone(), name, maker: String::new(), connected: false, picked: true, error: None });
            }
        }
        HidView { settings: self.settings.clone(), supported: SUPPORTED, devices, hidden: self.hidden }
    }

    /// New rows for the devices that are there now; gives the lights to put
    /// out. (Called with the ready mappings chosen: `Runtime::hid_rebuild`.)
    fn set_outputs(&mut self, new: HashMap<String, Vec<Output>>) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for (device, old) in &self.outputs {
            let same = new.get(device).is_some_and(|n| n.iter().map(|o| &o.spec).eq(old.iter().map(|o| &o.spec)));
            if !same {
                out.extend(old.iter().map(|o| (device.clone(), o.dark())));
            }
        }
        self.outputs = new;
        out
    }
}

/// A place in a report: its number, the first bit, how many.
type Field = (u8, u16, u8);

impl Runtime {
    /// Put together what the HID devices run. Gives reports to send;
    /// `news`: a mapping met its device for the first time.
    pub fn hid_rebuild(&mut self, news: &mut bool) -> Vec<(String, Vec<u8>)> {
        let (mut rows, mut files, mut outputs) = (HashMap::new(), HashMap::new(), HashMap::new());
        for d in self.hid.present.clone() {
            let own: Vec<(String, HidMap)> =
                self.hid.settings.maps.iter().enumerate().filter(|(_, m)| m.device == d.id).map(|(i, m)| (i.to_string(), m.clone())).collect();
            let fits = |p: Option<&HidPart>| p.is_some_and(|p| p.fits(&d));
            let on = self.ready.choose(|r| fits(r.file.hid.as_ref()), |_| !own.is_empty(), news);
            let mut list = own.clone();
            if let Some((id, part)) = on.and_then(|i| Some((self.ready.id(i)?, self.ready.hid_part(i)?.clone()))) {
                files.insert(d.id.clone(), id);
                let free = |m: &HidMap| !own.iter().any(|(_, o)| o.overlaps(m));
                list.extend(part.rows.into_iter().enumerate().filter(|(_, m)| free(m)).map(|(i, m)| (format!("r{i}"), m)));
            }
            let list: Vec<Row> = list.into_iter().filter_map(|(id, map)| Some(Row { id, stmt: self.parsed(&map.script)?, map })).collect();
            rows.insert(d.id.clone(), list);
            // Only for one that is open: the lights of a device let go of go
            // out. A copied mapping keeps its lights, own rows have none.
            let lit = on.or_else(|| self.ready.adopted_part(|p| fits(Some(p))).filter(|_| !own.is_empty()));
            if let Some(part) = lit.and_then(|i| self.ready.hid_part(i)).filter(|_| self.hid.settings.enabled && self.hid.settings.picked.contains(&d.id)).cloned() {
                let list = part.outputs.into_iter().map(|spec| Output { stmts: spec.leds.iter().map(|l| self.parsed(&l.script)).collect(), spec, sent: None });
                outputs.insert(d.id.clone(), list.collect::<Vec<_>>());
            }
        }
        (self.hid.rows, self.hid.files) = (rows, files);
        self.hid.set_outputs(outputs)
    }

    /// A report from a device (`unit`: which of several alike). The first
    /// one only says how things stand: a fader does not jump, a button that
    /// is down stays silent.
    pub fn hid_in(&mut self, device: &str, unit: usize, report: u8, data: &[u8]) -> Vec<Effect> {
        let before = self.hid.last.insert((device.to_string(), unit, report), data.to_vec());
        let mut todo = Vec::new();
        for r in self.hid.rows.get(device).into_iter().flatten().filter(|r| r.map.report == report) {
            let m = &r.map;
            let id = format!("hid:{device}:{unit}:{}", r.id);
            let Some(v) = extract(data, m.at, m.len) else { continue };
            let Some(was) = before.as_deref().and_then(|b| extract(b, m.at, m.len)) else {
                if m.mode == HidMode::Fader {
                    // Where it stands, so that it can be seen to pass the value.
                    self.faders.insert(id, Fader { x: level(m, v), at: self.world.now, took: false });
                }
                continue;
            };
            let steps = |s: i32| (s != 0).then_some(Act::Input(Input::Rel(if m.invert { -s } else { s } as f64)));
            let act = match m.mode {
                HidMode::Button => match (was != 0, v != 0) {
                    (false, true) => Some(Act::Press),
                    (true, false) => Some(Act::Release),
                    _ => None,
                },
                HidMode::Fader => (was != v).then(|| Act::Input(Input::Abs(level(m, v)))),
                HidMode::Counter => steps(around(was, v, m.len)),
                HidMode::Delta => steps(signed(v, m.len)),
            };
            todo.extend(act.map(|act| (id, r.stmt.clone(), m.deck.unwrap_or(0), m.takeover, act)));
        }
        todo.into_iter().flat_map(|(id, stmt, deck, takeover, act)| self.run_act(&id, &stmt, deck, takeover, act)).collect()
    }

    /// A device was unplugged or closed: let go of what it held.
    fn hid_gone(&mut self, device: &str, unit: usize) -> Vec<Effect> {
        self.hid.last.retain(|(d, u, _), _| (d.as_str(), *u) != (device, unit));
        self.release_all(&format!("hid:{device}:{unit}:"))
    }

    /// The device said these while its controls were being learned.
    fn hid_seen(&mut self, device: &str, unit: usize, last: &HashMap<u8, Vec<u8>>) {
        self.hid.last.extend(last.iter().map(|(n, d)| ((device.to_string(), unit, *n), d.clone())));
    }

    /// Reports with lights that changed since the devices last got them.
    pub fn hid_lights(&mut self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        if self.closing {
            return out;
        }
        for (device, list) in &mut self.hid.outputs {
            for o in list {
                let now = o.draw(|l, s| {
                    let deck = l.deck.unwrap_or(0);
                    (run::light(&self.world, s, deck) == Some(true), run::light_color(&self.world, s, deck))
                });
                if o.sent.as_ref() != Some(&now) {
                    out.push((device.clone(), now.clone()));
                    o.sent = Some(now);
                }
            }
        }
        out
    }

    /// Every light out, before the app closes.
    pub fn hid_farewell(&self) -> Vec<(String, Vec<u8>)> {
        self.hid.outputs.iter().flat_map(|(d, list)| list.iter().map(|o| (d.clone(), o.dark()))).collect()
    }
}

// ------------------------------------------------------------- devices --

const SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

/// An open device: its id, and which of several alike.
type Port = (String, usize);

/// The open devices, shared by the threads.
#[derive(Default)]
pub struct Hid {
    /// Reports go to the window too (its monitor line).
    watch: AtomicBool,
    /// A control is being learned, on this one of several devices alike.
    learner: Mutex<Option<(usize, Learner)>>,
    /// Where reports for the open devices go; without it a device closes.
    open: Mutex<HashMap<Port, Sender<Vec<u8>>>>,
    deltas: Mutex<HashMap<String, Vec<Field>>>,
    /// Something for the thread to do now.
    wake: (Mutex<bool>, Condvar),
    readers: AtomicUsize,
    closing: AtomicBool,
}

impl Hid {
    fn wake(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_all();
    }

    /// Until something changes, or for `d`.
    fn wait(&self, d: Option<Duration>) {
        let mut on = self.wake.0.lock().unwrap();
        let until = d.map(|d| Instant::now() + d);
        while !*on {
            on = match until.map(|u| u.saturating_duration_since(Instant::now())) {
                Some(left) if left.is_zero() => break,
                Some(left) => self.wake.1.wait_timeout(on, left).unwrap().0,
                None => self.wake.1.wait(on).unwrap(),
            };
        }
        *on = false;
    }

    /// Send reports (number first) to every open device with that id.
    pub fn send(&self, reports: &[(String, Vec<u8>)]) {
        if reports.is_empty() {
            return;
        }
        let open = self.open.lock().unwrap();
        for (device, bytes) in reports {
            for (_, to) in open.iter().filter(|((d, _), _)| d == device) {
                let _ = to.send(bytes.clone());
            }
        }
    }

    /// The rows changed (see [`HidRun::deltas`]).
    pub fn follow(&self, rt: &Runtime) {
        *self.deltas.lock().unwrap() = rt.hid.deltas();
    }

    /// Does a report that is the same as the last one still say something?
    fn repeats(&self, device: &str, report: u8, data: &[u8]) -> bool {
        let deltas = self.deltas.lock().unwrap();
        deltas.get(device).is_some_and(|l| l.iter().any(|(n, at, len)| *n == report && extract(data, *at, *len).is_some_and(|v| v != 0)))
    }
}

pub fn start(app: AppHandle) {
    if SUPPORTED {
        #[cfg(any(target_os = "macos", windows))]
        let _ = std::thread::Builder::new().name("hid".into()).spawn(move || system::run(&app));
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = app;
}

/// The app closes: let every device go. (Their lights are out already.)
pub fn shutdown(app: &AppHandle) {
    let hid = &app.state::<AppState>().hid;
    hid.closing.store(true, Ordering::Relaxed);
    hid.open.lock().unwrap().clear();
    hid.wake();
    let start = Instant::now();
    while hid.readers.load(Ordering::Relaxed) > 0 && start.elapsed() < Duration::from_millis(200) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(any(target_os = "macos", windows))]
mod system {
    use std::sync::mpsc::{channel, Receiver, TryRecvError};
    use std::sync::Arc;

    use hidapi::{BusType, HidApi, HidDevice as Handle};

    use super::*;

    const LIST_EVERY: Duration = Duration::from_secs(2);
    /// How long a read waits; lights go out in between, ms.
    const READ_MS: i32 = 10;
    /// Between two reports for the window's monitor line.
    const SHOW_EVERY: Duration = Duration::from_millis(67);

    struct Opened {
        id: String,
        unit: usize,
        gone: Arc<AtomicBool>,
    }

    /// The thread "hid": idle until HID is switched on, and from then on
    /// the only one that lists and opens.
    pub fn run(app: &AppHandle) {
        let hid = &app.state::<AppState>().hid;
        let mut api: Option<HidApi> = None;
        let mut open: HashMap<CString, Opened> = HashMap::new();
        let mut failed: HashMap<CString, (String, String)> = HashMap::new();
        while !hid.closing.load(Ordering::Relaxed) {
            let on = pass(app, &mut api, &mut open, &mut failed);
            hid.wait(on.then_some(LIST_EVERY));
        }
    }

    /// What is plugged in; made on this thread, which on a Mac owns the
    /// system's manager from then on.
    fn list(api: &mut Option<HidApi>) -> Vec<Info> {
        let done = match api {
            Some(a) => a.refresh_devices(),
            None => HidApi::new().map(|a| *api = Some(a)),
        };
        if let Err(e) = done {
            log::warn!("HID: {e}");
        }
        let text = |s: Option<&str>| s.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect::<String>();
        let info = |d: &hidapi::DeviceInfo| {
            let (vendor, product) = (d.vendor_id(), d.product_id());
            let name = Some(text(d.product_string())).filter(|n| !n.is_empty());
            Info {
                path: d.path().to_owned(),
                vendor,
                product,
                usage_page: d.usage_page(),
                usage: d.usage(),
                interface: d.interface_number(),
                outside: matches!(d.bus_type(), BusType::Usb | BusType::Bluetooth),
                name: name.unwrap_or_else(|| format!("HID {vendor:04x}:{product:04x}")),
                maker: text(d.manufacturer_string()),
                serial: d.serial_number().unwrap_or_default().to_string(),
            }
        };
        api.iter().flat_map(|a| a.device_list()).map(info).collect()
    }

    /// Follow the settings and what is plugged in. False: switched off.
    fn pass(app: &AppHandle, api: &mut Option<HidApi>, open: &mut HashMap<CString, Opened>, failed: &mut HashMap<CString, (String, String)>) -> bool {
        let st = app.state::<AppState>();
        let settings = st.control.lock().unwrap().hid.settings.clone();
        let all = if settings.enabled { list(api) } else { Vec::new() };
        let (found, hidden) = sort_out(&all);
        let wanted = |path: &CString, id: &String| settings.picked.contains(id) && found.iter().any(|f| f.path == *path);
        open.retain(|path, o| {
            let keep = wanted(path, &o.id) && !o.gone.load(Ordering::Relaxed);
            if !keep {
                st.hid.open.lock().unwrap().remove(&(o.id.clone(), o.unit));
            }
            keep
        });
        failed.retain(|path, (id, _)| wanted(path, id));

        // The rows first, so that they are there when the reports come.
        let mut present: Vec<Device> = found.iter().map(Device::from).collect();
        present.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        let mut changed = {
            let rt = st.control.lock().unwrap();
            rt.hid.present != present || rt.hid.hidden != hidden
        };
        if changed {
            let done = super::super::rebuild(app, |rt, _| {
                (rt.hid.present, rt.hid.hidden) = (present, hidden);
                (Vec::new(), rt.hid.learn_names())
            });
            if let Err(e) = done {
                log::warn!("HID: {e}");
            }
        }

        for f in &found {
            let id = f.id();
            if !settings.picked.contains(&id) || open.contains_key(&f.path) || failed.contains_key(&f.path) {
                continue;
            }
            // Once more, right before: a keyboard is never opened.
            let Some(a) = api.as_ref().filter(|_| allowed(&all, f)) else { continue };
            changed = true;
            match a.open_path(&f.path) {
                Ok(port) => {
                    log::info!("HID: {} open", f.name);
                    let unit = (0..).find(|u| !open.values().any(|o| o.id == id && o.unit == *u)).unwrap_or(0);
                    open.insert(f.path.clone(), read(app, port, id, unit));
                }
                Err(e) => {
                    log::warn!("HID: {}: {e}", f.name);
                    failed.insert(f.path.clone(), (id, open_error(&f.name, &e.to_string(), cfg!(target_os = "macos"))));
                }
            }
        }
        let errors: BTreeMap<String, String> = failed.values().cloned().collect();
        let view = {
            let mut rt = st.control.lock().unwrap();
            changed |= rt.hid.errors != errors;
            rt.hid.errors = errors;
            rt.hid.view()
        };
        if changed {
            let _ = app.emit("hid-devices", view);
        }
        settings.enabled
    }

    /// Give an open device to a thread of its own.
    fn read(app: &AppHandle, port: Handle, id: String, unit: usize) -> Opened {
        let hid = &app.state::<AppState>().hid;
        let gone = Arc::new(AtomicBool::new(false));
        let opened = Opened { id: id.clone(), unit, gone: gone.clone() };
        let mut descriptor = [0u8; 4096];
        let numbered = match port.get_report_descriptor(&mut descriptor) {
            Ok(n) => numbered(&descriptor[..n.min(descriptor.len())]),
            Err(e) => {
                log::warn!("HID: no description of {id}'s reports: {e}");
                false
            }
        };
        let (to, orders) = channel();
        hid.open.lock().unwrap().insert((id.clone(), unit), to);
        // A device that was away has forgotten its lights.
        if let Some(list) = app.state::<AppState>().control.lock().unwrap().hid.outputs.get_mut(&id) {
            list.iter_mut().for_each(|o| o.sent = None);
        }
        hid.readers.fetch_add(1, Ordering::Relaxed);
        let reader = Reader { app: app.clone(), port, id, unit, numbered, orders, last: HashMap::new(), learning: false, shown: Instant::now(), show: None };
        let done = std::thread::Builder::new().name("hid-read".into()).spawn({
            let gone = gone.clone();
            move || {
                reader.run();
                gone.store(true, Ordering::Relaxed);
            }
        });
        if done.is_err() {
            hid.readers.fetch_sub(1, Ordering::Relaxed);
            gone.store(true, Ordering::Relaxed);
        }
        opened
    }

    struct Reader {
        app: AppHandle,
        port: Handle,
        id: String,
        unit: usize,
        numbered: bool,
        orders: Receiver<Vec<u8>>,
        last: HashMap<u8, Vec<u8>>,
        learning: bool,
        shown: Instant,
        /// A report the window has yet to get.
        show: Option<(u8, Vec<u8>)>,
    }

    impl Reader {
        fn run(mut self) {
            let app = self.app.clone();
            let st = app.state::<AppState>();
            let mut buf = [0u8; 4096];
            'on: loop {
                let got = match self.port.read_timeout(&mut buf, READ_MS) {
                    Ok(0) => None,
                    Ok(n) if self.numbered => Some((buf[0], &buf[1..n])),
                    Ok(n) => Some((0, &buf[..n])),
                    Err(e) => {
                        log::info!("HID: {} is gone: {e}", self.id);
                        break;
                    }
                };
                self.report(&st, got);
                loop {
                    match self.orders.try_recv() {
                        Ok(bytes) => {
                            if let Err(e) = self.port.write(&bytes) {
                                log::debug!("HID: {}: {e}", self.id);
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        // Closed, and what was to be sent has been.
                        Err(TryRecvError::Disconnected) => break 'on,
                    }
                }
            }
            let effects = st.control.lock().unwrap().hid_gone(&self.id, self.unit);
            super::super::apply(&app, effects);
            let mine = st.hid.learner.lock().unwrap().take_if(|(unit, l)| *unit == self.unit && l.device == self.id);
            if mine.is_some() {
                self.tell(Phase::Failed("Контроллер отключился".into()));
            }
            st.hid.readers.fetch_sub(1, Ordering::Relaxed);
        }

        /// Some 100 times a second, with a report or without.
        fn report(&mut self, st: &AppState, got: Option<(u8, &[u8])>) {
            self.learn(st, got);
            let Some((n, data)) = got else { return self.show(st) };
            let new = self.last.get(&n).map(Vec::as_slice) != Some(data);
            if new {
                self.last.insert(n, data.to_vec());
                self.show = Some((n, data.to_vec()));
            }
            self.show(st);
            // Most devices say the same thing hundreds of times a second.
            if self.learning || !(new || st.hid.repeats(&self.id, n, data)) {
                return;
            }
            let effects = {
                let mut rt = st.control.lock().unwrap();
                rt.world.now = st.started.elapsed().as_secs_f64();
                rt.hid_in(&self.id, self.unit, n, data)
            };
            super::super::apply(&self.app, effects);
        }

        /// The reports go to the learner while there is one.
        fn learn(&mut self, st: &AppState, got: Option<(u8, &[u8])>) {
            let now = st.started.elapsed().as_secs_f64();
            let (was, mut phase) = (self.learning, None);
            {
                let mut learner = st.hid.learner.lock().unwrap();
                self.learning = false;
                if let Some((_, l)) = learner.as_mut().filter(|(unit, l)| *unit == self.unit && l.device == self.id) {
                    self.learning = true;
                    phase = l.begin(now, &self.last);
                    if let Some((n, data)) = got {
                        l.feed(now, n, data);
                    }
                    phase = phase.or_else(|| l.tick(now));
                }
                if matches!(phase, Some(Phase::Done(_) | Phase::Failed(_))) {
                    *learner = None;
                }
            }
            if self.learning && !was {
                let effects = st.control.lock().unwrap().release_all(&format!("hid:{}:", self.id));
                super::super::apply(&self.app, effects);
            }
            if was && !self.learning {
                st.control.lock().unwrap().hid_seen(&self.id, self.unit, &self.last);
            }
            if let Some(p) = phase {
                self.tell(p);
            }
        }

        fn tell(&self, p: Phase) {
            let _ = self.app.emit("hid-learn", Learning::new(&self.id, p));
        }

        fn show(&mut self, st: &AppState) {
            if !st.hid.watch.load(Ordering::Relaxed) {
                self.show = None;
            } else if self.shown.elapsed() >= SHOW_EVERY {
                if let Some((report, data)) = self.show.take() {
                    self.shown = Instant::now();
                    let hex = data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
                    let _ = self.app.emit("hid-in", Incoming { device: self.id.clone(), report, hex });
                }
            }
        }
    }
}

// ------------------------------------------------------------ commands --

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HidDevice {
    id: String,
    name: String,
    maker: String,
    connected: bool,
    picked: bool,
    /// Why it did not open.
    error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HidView {
    settings: HidSettings,
    supported: bool,
    devices: Vec<HidDevice>,
    /// Keyboards, mice and the like, not listed.
    hidden: usize,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Incoming {
    device: String,
    report: u8,
    hex: String,
}

/// How learning goes (event `hid-learn`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Learning {
    device: String,
    phase: &'static str,
    found: Option<Found>,
    error: Option<String>,
}

impl Learning {
    fn new(device: &str, p: Phase) -> Learning {
        let (phase, found, error) = match p {
            Phase::Quiet => ("quiet", None, None),
            Phase::Move => ("move", None, None),
            Phase::Done(f) => ("done", Some(f), None),
            Phase::Failed(e) => ("failed", None, Some(e)),
        };
        Learning { device: device.into(), phase, found, error }
    }
}

#[tauri::command]
pub fn hid_get(state: State<AppState>) -> HidView {
    state.control.lock().unwrap().hid.view()
}

#[tauri::command]
pub fn hid_set(app: AppHandle, state: State<AppState>, mut settings: HidSettings) -> CmdResult<()> {
    check_rows(&settings.maps)?;
    settings.picked.sort();
    settings.picked.dedup();
    super::rebuild(&app, |rt, _| {
        // Rows moved: let go of what the old ones held.
        let effects = rt.release_all("hid:");
        rt.hid.settings = settings;
        rt.hid.learn_names();
        rt.faders.retain(|id, _| !id.starts_with("hid:"));
        (effects, true)
    })?;
    // The thread opens and closes, and tells the window how that went.
    state.hid.wake();
    let view = state.control.lock().unwrap().hid.view();
    let _ = app.emit("hid-devices", view);
    Ok(())
}

/// Find a control of an open device by moving it; None: stop.
#[tauri::command]
pub fn hid_learn(state: State<AppState>, device: Option<String>) -> CmdResult<()> {
    let learner = match device {
        Some(id) => {
            let unit = state.hid.open.lock().unwrap().keys().filter(|(d, _)| *d == id).map(|(_, u)| *u).min();
            Some((unit.ok_or("Контроллер не открыт: отметьте его в списке и подключите")?, Learner::new(id)))
        }
        None => None,
    };
    *state.hid.learner.lock().unwrap() = learner;
    Ok(())
}

/// Reports also go to the window, for its monitor.
#[tauri::command]
pub fn hid_watch(state: State<AppState>, on: bool) {
    state.hid.watch.store(on, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::DeckAction as D;

    fn info(usage_page: u16, usage: u16, interface: i32) -> Info {
        Info { path: CString::new(format!("{usage_page}/{usage}/{interface}")).unwrap(), vendor: 0x17CC, product: 0x1500, usage_page, usage, interface, outside: true, name: "Pult".into(), ..Info::default() }
    }

    #[test]
    fn what_is_never_opened() {
        let open = |list: &[Info]| sort_out(list).0.iter().map(|i| (i.usage_page, i.usage)).collect::<Vec<_>>();
        // A joystick, a gamepad, the maker's own.
        for (page, usage) in [(1, 4), (1, 5), (1, 8), (0xFF00, 1), (0xFFFF, 0x21)] {
            assert_eq!(open(&[info(page, usage, 0)]), [(page, usage)]);
        }
        // A pointer, a mouse, a keyboard, a keypad, a touchpad, a security
        // key, a screen's buttons, a lamp.
        for (page, usage) in [(1, 1), (1, 2), (1, 6), (1, 7), (0x0D, 5), (0xF1D0, 1), (0x80, 1), (1, 0x80), (0x0C, 1), (0x59, 1), (0, 0)] {
            assert!(open(&[info(page, usage, 0)]).is_empty(), "{page:x} {usage:x}");
        }
        // Whatever else is in the same device, on any of its interfaces.
        for private in [(1, 2), (1, 6), (1, 7), (0x0D, 1), (0xF1D0, 1)] {
            assert!(open(&[info(0xFF00, 1, 0), info(private.0, private.1, 1), info(1, 4, 2)]).is_empty(), "{private:?}");
        }
        // A headset: its volume keys and its own page are one interface.
        assert!(open(&[info(0x0C, 1, 3), info(0xFF00, 1, 3)]).is_empty());
        assert_eq!(open(&[info(0x0C, 1, 3), info(0xFF00, 1, 2)]), [(0xFF00, 1)], "a controller with volume keys beside");
        // Another device of the same make does not matter.
        let keyboard = Info { serial: "2".into(), path: CString::new("k").unwrap(), ..info(1, 6, 0) };
        let all = [info(0xFF00, 1, 0), keyboard.clone()];
        assert_eq!((open(&all).len(), sort_out(&all).1), (1, 1), "one listed, one hidden");
        // A part of the computer.
        assert_eq!(sort_out(&[Info { outside: false, ..info(0xFF00, 1, 0) }]), (Vec::new(), 0));
        // Asked about by itself, a keyboard is still a keyboard.
        assert!(!allowed(&[], &keyboard));
        // Two uses of one path are one device; its serial number is nowhere.
        let two = [Info { serial: "S3CRET".into(), path: c"p".into(), ..info(1, 4, 0) }, Info { serial: "S3CRET".into(), path: c"p".into(), ..info(0xFF00, 1, 0) }];
        let (found, hidden) = sort_out(&two);
        assert_eq!((found.len(), hidden, found[0].id().as_str()), (1, 0, "17cc:1500:0001.0004:0"));
        assert!(!format!("{:?}", Device::from(&found[0])).contains("S3CRET"));
    }

    #[test]
    fn why_it_did_not_open() {
        let e = "hidapi error: hid_open_path: failed to open IOHIDDevice from mach entry: (0xE00002E2) (iokit/common) not permitted";
        assert!(open_error("Pult", e, true).starts_with("macOS не разрешила открыть «Pult». Системные настройки → "));
        assert!(open_error("Pult", e, false).starts_with("Не удалось открыть «Pult»"));
        assert!(open_error("Pult", "(0xE00002C5) (iokit/common) exclusive access and device already open", true).contains("другая программа"));
    }

    #[test]
    fn numbered_reports() {
        // Usage Page (Vendor), Usage 1, Collection, [Report ID 1], Report Size 8…
        assert!(numbered(&[0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x01, 0x75, 0x08, 0xC0]));
        assert!(!numbered(&[0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x75, 0x08, 0xC0]));
        // 0x85 as a value, or in a long item, is no item of its own.
        assert!(!numbered(&[0x26, 0x85, 0x85, 0x09, 0x85, 0xFE, 0x02, 0x10, 0x85, 0x85, 0xC0]));
        assert!(!numbered(&[]) && !numbered(&[0xFE]));
    }

    #[test]
    fn bits_of_a_report() {
        let d = [0b1010_0001, 0x34, 0x12, 0xFF];
        assert_eq!((extract(&d, 0, 1), extract(&d, 1, 1), extract(&d, 5, 1)), (Some(1), Some(0), Some(1)));
        assert_eq!(extract(&d, 4, 4), Some(0b1010));
        assert_eq!(extract(&d, 8, 16), Some(0x1234), "the low byte first");
        assert_eq!(extract(&d, 4, 8), Some(0x4A), "across bytes");
        assert_eq!((extract(&d, 24, 8), extract(&d, 25, 8), extract(&[], 0, 1)), (Some(255), None, None));
        assert_eq!((signed(3, 8), signed(0xFD, 8), signed(0xF, 4), signed(0xFFFE, 16)), (3, -3, -1, -2));
        assert_eq!((around(254, 1, 8), around(1, 254, 8), around(15, 0, 4)), (3, -3, 1));
    }

    fn row(at: u16, len: u8, mode: HidMode, script: &str) -> HidMap {
        let max = ((1u32 << len) - 1) as u16;
        HidMap { device: String::new(), report: 0, at, len, mode, min: 0, max, invert: false, deck: Some(0), script: script.into(), label: String::new(), takeover: false }
    }

    const ID: &str = "17cc:1500:ff00.0001:0";

    /// With these rows of the DJ's own, for a device that is plugged in.
    fn runtime(rows: Vec<HidMap>) -> Runtime {
        let mut rt = Runtime::new(Vec::new(), Vec::new());
        rt.world.decks.iter_mut().for_each(|d| d.loaded = true);
        rt.hid.present = vec![Device::from(&info(0xFF00, 1, 0))];
        rt.hid.settings = HidSettings { enabled: true, picked: vec![ID.into()], maps: rows.into_iter().map(|m| HidMap { device: ID.into(), ..m }).collect() };
        rt.hid_rebuild(&mut false);
        rt
    }

    #[test]
    fn a_controller() {
        let mut rt = runtime(vec![
            row(0, 1, HidMode::Button, "cue"),
            row(8, 8, HidMode::Fader, "volume"),
            row(16, 8, HidMode::Counter, "browse"),
            row(24, 8, HidMode::Delta, "browse"),
            HidMap { report: 2, ..row(0, 1, HidMode::Button, "play") },
        ]);
        assert!(rt.hid_in(ID, 0, 0, &[1, 200, 250, 0]).is_empty(), "how things stand");
        assert!(rt.hid_in(ID, 0, 0, &[0, 200, 250, 0]).is_empty(), "let go of without a press");
        assert_eq!(rt.hid_in(ID, 0, 0, &[1, 200, 250, 0]), [Effect::Deck(0, D::CueDown)]);
        assert!(rt.hid_in(ID, 0, 0, &[1, 200, 250, 0]).is_empty(), "still down");
        assert_eq!(rt.hid_in(ID, 0, 0, &[0, 200, 250, 0]), [Effect::Deck(0, D::CueUp)]);
        let e = rt.hid_in(ID, 0, 0, &[0, 0, 250, 0]);
        assert!(matches!(e.first(), Some(Effect::Deck(0, D::SetVolume(v))) if *v == 0.0), "{e:?}");
        let browse = |by| vec![Effect::Ui(run::Ui::Browse { by })];
        assert_eq!(rt.hid_in(ID, 0, 0, &[0, 0, 1, 0]), browse(7), "past the end of the counter");
        assert_eq!(rt.hid_in(ID, 0, 0, &[0, 0, 1, 0xFE]), browse(-2));
        assert_eq!(rt.hid_in(ID, 0, 0, &[0, 0, 1, 0xFE]), browse(-2), "steps count in every report");
        // Other reports, other devices, one that is cut short.
        assert!(rt.hid_in(ID, 0, 2, &[0]).is_empty());
        assert_eq!(rt.hid_in(ID, 0, 2, &[1]), [Effect::Deck(0, D::TogglePlay)]);
        assert!(rt.hid_in("other", 0, 0, &[0, 9, 9, 9]).is_empty());
        assert!(rt.hid_in(ID, 0, 0, &[]).is_empty());
        // Two alike: each has its own last report and holds its own.
        rt.hid_in(ID, 0, 0, &[0, 0, 1, 0]);
        rt.hid_in(ID, 1, 0, &[0, 0, 9, 0]);
        assert!(rt.hid_in(ID, 0, 0, &[0, 0, 1, 0]).is_empty());
        rt.hid_in(ID, 0, 0, &[1, 0, 1, 0]);
        assert!(rt.hid_gone(ID, 1).is_empty());
        assert_eq!(rt.hid_gone(ID, 0), [Effect::Deck(0, D::CueUp)], "unplugged while it was held");
        assert!(rt.hid_in(ID, 0, 0, &[1, 0, 1, 0]).is_empty(), "plugged in again: the first report");
    }

    #[test]
    fn faders_stand_in_the_middle_and_take_over() {
        let m = row(0, 8, HidMode::Fader, "volume");
        assert_eq!((level(&m, 0), level(&m, 127), level(&m, 128), level(&m, 255)), (0.0, 0.5, 0.5, 1.0));
        let m = HidMap { min: 100, max: 1100, invert: true, ..m };
        assert_eq!((level(&m, 0), level(&m, 100), level(&m, 350), level(&m, 5000)), (1.0, 1.0, 0.75, 0.0));
        // The volume is at 100 %, the fader below: nothing until it gets there.
        let mut rt = runtime(vec![HidMap { takeover: true, ..row(0, 8, HidMode::Fader, "volume") }]);
        for v in [20, 60, 200] {
            assert!(rt.hid_in(ID, 0, 0, &[v]).is_empty(), "{v}");
        }
        assert!(!rt.hid_in(ID, 0, 0, &[252]).is_empty());
        // From the first report on it is known where it came from.
        let mut rt = runtime(vec![HidMap { takeover: true, ..row(0, 8, HidMode::Fader, "filter") }]);
        assert!(rt.hid_in(ID, 0, 0, &[20]).is_empty());
        assert!(!rt.hid_in(ID, 0, 0, &[220]).is_empty(), "swept past the middle");
    }

    #[test]
    fn after_learning_nothing_jumps() {
        let mut rt = runtime(vec![row(0, 8, HidMode::Counter, "browse")]);
        rt.hid_in(ID, 0, 0, &[10]);
        rt.hid_seen(ID, 0, &HashMap::from([(0, vec![100])]));
        assert_eq!(rt.hid_in(ID, 0, 0, &[101]), [Effect::Ui(run::Ui::Browse { by: 1 })]);
    }

    /// A mapping file with a button, a fader and two reports of lights.
    const FILE: &str = r##"{"format":"dj-mode-controller","version":1,"id":"hid-pult","name":"HID Pult","hid":{
        "vendor":6092,"product":5376,"usagePage":65280,"usage":1,
        "rows":[{"at":0,"len":1,"mode":"button","script":"play","deck":0},{"at":8,"len":16,"mode":"fader","max":4095,"script":"volume","deck":0}],
        "outputs":[
            {"report":128,"len":4,"init":[7],"leds":[{"byte":1,"bit":3,"script":"play","deck":0},{"byte":2,"script":"sync","on":90,"off":5,"deck":0}]},
            {"report":129,"len":3,"leds":[{"rgb":[2,1,0],"on":100,"script":"hotcue 1","deck":0}]}]}}"##;

    #[test]
    fn a_mapping_file() {
        let mut rt = runtime(Vec::new());
        let dir = std::env::temp_dir().join(format!("djmode-hid-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("controllers")).unwrap();
        std::fs::write(dir.join("controllers/hid-pult.json"), FILE).unwrap();
        rt.ready = super::super::ready::Store::load(&dir);
        let mut news = false;
        assert!(rt.hid_rebuild(&mut news).is_empty() && news);
        assert!(rt.hid.in_force(ID, "hid-pult"));
        rt.hid_in(ID, 0, 0, &[0, 0, 0]);
        assert_eq!(rt.hid_in(ID, 0, 0, &[1, 0, 0]), [Effect::Deck(0, D::TogglePlay)]);
        // Lights: the number, what is always there, the lights; only changes.
        assert!(rt.wants_colors());
        rt.world.decks[0].hot_colors[0] = [255, 0, 128];
        let to = |b: &[u8]| (ID.to_string(), b.to_vec());
        assert_eq!(rt.hid_lights(), [to(&[128, 7, 0, 5, 0]), to(&[129, 0, 0, 0])]);
        assert!(rt.hid_lights().is_empty());
        (rt.world.decks[0].playing, rt.world.decks[0].hot_cues[0]) = (true, true);
        assert_eq!(rt.hid_lights(), [to(&[128, 7, 8, 5, 0]), to(&[129, 50, 0, 100])]);
        // The own row stands for the ready one that reads the same bits.
        rt.hid.settings.maps = vec![HidMap { device: ID.into(), ..row(12, 4, HidMode::Fader, "filter") }];
        assert!(rt.hid_rebuild(&mut news).is_empty(), "the lights stay as they are");
        let scripts = |rt: &Runtime| rt.hid.rows[ID].iter().map(|r| r.map.script.clone()).collect::<Vec<_>>();
        assert_eq!(scripts(&rt), ["filter", "play"]);
        // Out as a file, and in again.
        let part = rt.hid.export(ID, Some(&HidPart { outputs: Vec::new(), rows: Vec::new(), vendor: 0, product: 0, usage_page: 0, usage: 0 })).unwrap();
        part.check().unwrap();
        assert!(part.fits(&rt.hid.present[0]) && part.rows.iter().all(|m| m.device.is_empty()));
        assert_eq!(serde_json::from_str::<HidPart>(&serde_json::to_string(&part).unwrap()).unwrap(), part);
        // Not picked any more: its lights go out before it is closed.
        rt.hid.settings.picked.clear();
        assert_eq!(rt.hid_rebuild(&mut news), [to(&[128, 7, 0, 5, 0]), to(&[129, 0, 0, 0])]);
        assert!(rt.hid_lights().is_empty());
        // Copied into the own rows, except where one is.
        rt.hid.adopt(ID, rt.ready.hid_part(0).unwrap().rows.clone());
        assert_eq!(rt.hid.settings.maps.iter().map(|m| (m.device.as_str(), m.script.as_str())).collect::<Vec<_>>(), [(ID, "filter"), (ID, "play")]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn what_is_wrong_with_a_file() {
        let good: serde_json::Value = serde_json::from_str(FILE).unwrap();
        let with = |at: &str, v: serde_json::Value| {
            let mut f = good.clone();
            *f.pointer_mut(at).unwrap() = v;
            super::super::ready::parse(&f.to_string(), true).map(|_| ()).unwrap_err()
        };
        assert!(with("/hid/rows/0/script", "plai".into()).starts_with("Строка 1: "));
        assert!(with("/hid/rows/0/len", 17.into()).contains("1…16 бит"));
        assert!(with("/hid/rows/1/max", 0.into()).contains("больше"));
        assert!(with("/hid/rows/1/mode", "knob".into()).starts_with("Строка 2: "));
        for (at, v) in [("/hid/outputs/0/len", 0), ("/hid/outputs/0/len", 2), ("/hid/outputs/0/leds/0/bit", 8), ("/hid/outputs/1/leds/0/rgb/0", 3)] {
            assert_eq!(with(at, v.into()), "В файле неверно описана подсветка", "{at} {v}");
        }
    }

    #[test]
    fn settings_and_what_the_window_sees() {
        let dir = std::env::temp_dir().join(format!("djmode-hid-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let none = HidRun::load(&dir);
        assert!(!none.settings.enabled, "off until it is asked for");
        let mut rt = runtime(vec![row(0, 1, HidMode::Button, "play")]);
        rt.hid.settings.picked.push("dead:beef:ff00.0001:0".into());
        rt.hid.names.insert("dead:beef:ff00.0001:0".into(), "Старый".into());
        assert!(rt.hid.learn_names() && !rt.hid.learn_names());
        assert_eq!(rt.hid.names.get(ID).map(String::as_str), Some("Pult"), "for when it is not there");
        rt.hid.errors.insert(ID.into(), "занят".into());
        rt.hid.hidden = 2;
        rt.hid.save(&dir).unwrap();
        let v = serde_json::to_value(rt.hid.view()).unwrap();
        assert_eq!((v["hidden"].as_u64(), v["devices"].as_array().unwrap().len()), (Some(2), 2));
        assert_eq!((&v["devices"][0]["error"], &v["devices"][0]["connected"]), (&"занят".into(), &true.into()));
        assert_eq!((&v["devices"][1]["name"], &v["devices"][1]["connected"]), (&"Старый".into(), &false.into()));
        assert_eq!(v["settings"]["maps"][0]["mode"], "button");
        // Kept, and a row nobody can read does not take the others with it.
        let path = dir.join(super::FILE);
        let text = std::fs::read_to_string(&path).unwrap().replace("\"maps\": [", "\"maps\": [{\"mode\":\"laser\"},");
        std::fs::write(&path, text).unwrap();
        let again = HidRun::load(&dir);
        assert_eq!((again.settings, again.names), (rt.hid.settings.clone(), rt.hid.names.clone()));
        let kept = std::fs::read_to_string(dir.join(format!("{}.bad", super::FILE))).unwrap();
        assert!(kept.contains("laser"), "the next save writes over it");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_window_gets_what_was_found() {
        let f = Found { report: 0, at: 21, len: 1, mode: HidMode::Button, min: 0, max: 1 };
        let v = serde_json::to_value(Learning::new(ID, Phase::Done(f))).unwrap();
        assert_eq!(v, serde_json::json!({"device": ID, "phase": "done", "found": {"report": 0, "at": 21, "len": 1, "mode": "button", "min": 0, "max": 1}, "error": null}));
        assert_eq!(serde_json::to_value(Learning::new(ID, Phase::Failed("нет".into()))).unwrap()["error"], "нет");
    }

    #[test]
    fn repeated_reports_and_waiting() {
        let hid = Hid::default();
        let rt = runtime(vec![row(8, 8, HidMode::Delta, "browse"), row(0, 1, HidMode::Button, "play")]);
        hid.follow(&rt);
        assert!(hid.repeats(ID, 0, &[1, 2]) && !hid.repeats(ID, 0, &[1, 0]) && !hid.repeats(ID, 1, &[1, 2]) && !hid.repeats("x", 0, &[1, 2]));
        // Woken before it began to wait: it does not wait.
        hid.wake();
        hid.wait(None);
        let start = Instant::now();
        hid.wait(Some(Duration::from_millis(20)));
        assert!(start.elapsed() >= Duration::from_millis(20));
    }
}
