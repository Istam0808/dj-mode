//! Slides: pictures from a folder on the video screen, one after another by
//! the clock or by the bars of the music: for tracks without a picture of
//! their own, or (switched on) over films too. The window draws them; here
//! is which one it shows, and when. The folder is only read on a thread of
//! its own: it may be on a slow or sleeping disk.

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use dj_engine::EngineSnapshot;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::AppState;

pub const PICTURES: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];
const MAX_FILES: usize = 2000;
/// A bar with nothing playing (or without a grid), seconds.
const BAR_SECS: f64 = 2.0;
/// The slowest bar there is (40 BPM): one that lasts longer is a deck going
/// round inside it.
const SLOWEST_BAR: f64 = 6.0;
/// Slides never follow each other faster, seconds.
const SHORTEST: f64 = 1.0;
/// A folder without pictures is looked into again after this long.
const LOOK_AGAIN: f64 = 10.0;

pub const NO_FOLDER: &str = "Слайды: выберите папку в окне «ВИДЕО»";
const GONE: &str = "Папка со слайдами не найдена";
const CLOSED: &str = "Нет доступа к папке со слайдами";
const EMPTY: &str = "В папке со слайдами нет картинок JPG, PNG, WebP, GIF или BMP";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Unit {
    #[default]
    Secs,
    Bars,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub folder: Option<String>,
    /// A new slide every so many `unit`s.
    pub every: f64,
    pub unit: Unit,
    /// How long one takes to come in over the other, seconds.
    pub fade: f64,
    pub shuffle: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { folder: None, every: 8.0, unit: Unit::Secs, fade: 1.0, shuffle: false }
    }
}

impl Settings {
    pub fn cleaned(mut self) -> Self {
        let d = Settings::default();
        let or = |v: f64, d: f64| if v.is_finite() { v } else { d };
        self.folder = self.folder.filter(|f| !f.trim().is_empty());
        self.every = match self.unit {
            Unit::Secs => or(self.every, d.every).clamp(2.0, 600.0),
            Unit::Bars => or(self.every, d.every).round().clamp(1.0, 64.0),
        };
        // Half of a slide's time at most: it stands still, too.
        self.fade = or(self.fade, d.fade).clamp(0.0, 5.0_f64.min(self.quiet() / 2.0));
        self
    }

    /// How long a slide stays with nothing playing, seconds.
    fn quiet(&self) -> f64 {
        match self.unit {
            Unit::Secs => self.every,
            Unit::Bars => self.every * BAR_SECS,
        }
    }
}

/// What the windows show.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideView {
    /// Switched on: over films, too.
    pub on: bool,
    pub path: Option<String>,
    /// The one after it, to have it ready.
    pub next: Option<String>,
    pub count: usize,
    pub problem: Option<String>,
}

/// The pictures, and where the show is in them.
pub struct Show {
    /// By name.
    files: Vec<String>,
    /// The slide on the screen, then what follows (numbers in `files`).
    order: VecDeque<usize>,
    /// The order is shuffled.
    shuffled: bool,
    rng: u64,
    /// When the slide came (seconds on the app's clock).
    since: f64,
    /// The bar the music is in, and how many have gone by under this slide.
    bar: Option<i64>,
    passed: u32,
    /// Shown over everything: 0 by hand or by a script, else for the event
    /// of the schedule with this id.
    on: Option<u64>,
    problem: Option<String>,
    /// All of them were shown: time to look into the folder again.
    round: bool,
    /// The slides are on the screen, one way or the other.
    active: bool,
    /// The folder `files` is of, and the one being read now.
    folder: Option<String>,
    reading: Option<String>,
    /// What the windows got last.
    sent: Option<SlideView>,
}

impl Default for Show {
    fn default() -> Self {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        Show {
            files: Vec::new(),
            order: VecDeque::new(),
            shuffled: false,
            rng: seed | 1,
            since: 0.0,
            bar: None,
            passed: 0,
            on: None,
            problem: None,
            round: false,
            active: false,
            folder: None,
            reading: None,
            sent: None,
        }
    }
}

impl Show {
    /// Below `n` (xorshift: the order need not be secret, only different).
    fn random(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n.max(1) as u64) as usize
    }

    fn shuffle(&mut self, list: &mut [usize]) {
        for i in (1..list.len()).rev() {
            let j = self.random(i + 1);
            list.swap(i, j);
        }
    }

    /// Keep the next slide known: after the last one a new round starts.
    fn fill(&mut self) {
        while !self.files.is_empty() && self.order.len() < 2 {
            let last = self.order.back().copied();
            let mut all: Vec<usize> = (0..self.files.len()).collect();
            if self.shuffled {
                self.shuffle(&mut all);
                // Never the same one twice running.
                if all.len() > 1 && Some(all[0]) == last {
                    let other = 1 + self.random(all.len() - 1);
                    all.swap(0, other);
                }
            }
            self.round |= last.is_some();
            self.order.extend(all);
        }
    }

    /// The pictures there are now. The one on the screen stays, if it is
    /// still among them.
    fn set_files(&mut self, files: Vec<String>, shuffle: bool) {
        if files == self.files && shuffle == self.shuffled {
            return;
        }
        let at = self.shown().and_then(|p| files.iter().position(|f| *f == p));
        self.files = files;
        self.shuffled = shuffle;
        self.order.clear();
        if let Some(at) = at {
            let mut rest: Vec<usize> = match shuffle {
                true => (0..self.files.len()).filter(|&i| i != at).collect(),
                false => (at + 1..self.files.len()).collect(),
            };
            if shuffle {
                self.shuffle(&mut rest);
            }
            self.order.push_back(at);
            self.order.extend(rest);
        }
        self.fill();
    }

    fn nth(&self, i: usize) -> Option<String> {
        self.order.get(i).and_then(|&f| self.files.get(f)).cloned()
    }

    fn shown(&self) -> Option<String> {
        self.nth(0)
    }

    /// A slide starts its time.
    fn restart(&mut self, now: f64) {
        (self.since, self.passed) = (now, 0);
    }

    /// One look, at `now` (seconds on a steady clock), in `bar` of the music
    /// if any plays; true: another slide now.
    pub fn step(&mut self, now: f64, bar: Option<i64>, s: &Settings) -> bool {
        let due = match bar.filter(|_| s.unit == Unit::Bars) {
            Some(b) => {
                let every = s.every.max(1.0);
                let line = self.bar.is_some_and(|was| was != b);
                self.bar = Some(b);
                self.passed += line as u32;
                // On a round bar; in a loop none may come: then after a
                // while. (Inside one bar: by the clock.)
                let bars = line && (b.rem_euclid(every as i64) == 0 || self.passed as f64 >= 2.0 * every);
                (bars || now - self.since >= every * SLOWEST_BAR) && now - self.since >= SHORTEST
            }
            None => {
                self.bar = None;
                now - self.since >= s.quiet()
            }
        };
        if self.files.is_empty() {
            // Pictures may be put there yet, or the disk plugged in.
            if now - self.since >= LOOK_AGAIN {
                self.restart(now);
                self.round = true;
            }
            return false;
        }
        if !due {
            return false;
        }
        self.restart(now);
        let was = self.order.pop_front();
        self.fill();
        self.order.front().copied() != was
    }

    /// Switch it on or off: the event that had it on till now, if it lost it.
    fn set_on(&mut self, on: Option<u64>) -> Option<u64> {
        let was = std::mem::replace(&mut self.on, on);
        was.filter(|&w| w != 0 && self.on != was)
    }

    /// An event of the schedule wants it on. What the DJ switched on stays
    /// the DJ's: the event's end will not switch it off.
    fn event_on(&mut self, id: u64) -> Option<u64> {
        if self.on == Some(0) { None } else { self.set_on(Some(id)) }
    }

    /// An event is over: only its own is switched off.
    fn event_off(&mut self, id: u64) -> bool {
        self.on == Some(id) && {
            self.on = None;
            true
        }
    }

    /// The settings or the switch may have changed; `chosen`: they are what
    /// tracks without a picture show. True: look into the folder.
    fn follow(&mut self, now: f64, chosen: bool, s: &Settings) -> bool {
        let was = std::mem::replace(&mut self.active, chosen || self.on.is_some());
        if !self.active {
            return false;
        }
        if !was {
            self.restart(now);
            self.bar = None;
        }
        let moved = self.folder != s.folder;
        if moved {
            self.folder.clone_from(&s.folder);
            self.problem = None;
        }
        if self.folder.is_none() {
            self.set_files(Vec::new(), s.shuffle);
            self.problem = Some(NO_FOLDER.into());
            return false;
        }
        if !moved {
            // (The pictures of another folder stay until its own are here.)
            self.set_files(self.files.clone(), s.shuffle);
        }
        moved || !was
    }

    /// The folder to read, unless that is under way.
    fn start_reading(&mut self) -> Option<String> {
        if self.reading == self.folder {
            return None;
        }
        self.reading.clone_from(&self.folder);
        self.reading.clone()
    }

    /// What was in `folder` (it may no longer be the one): what is wrong
    /// with it, if that is news, and for whom the slides are on.
    fn found(&mut self, folder: &str, found: Result<Vec<String>, String>, now: f64, shuffle: bool) -> Option<(u64, String)> {
        if self.reading.as_deref() == Some(folder) {
            self.reading = None;
        }
        if self.folder.as_deref() != Some(folder) {
            return None;
        }
        let problem = found.as_ref().err().cloned();
        let was = self.shown();
        self.set_files(found.unwrap_or_default(), shuffle);
        if self.shown() != was {
            self.restart(now);
        }
        let old = std::mem::replace(&mut self.problem, problem.clone());
        self.on.zip(problem.filter(|p| old.as_ref() != Some(p)))
    }

    fn view(&self) -> SlideView {
        let shown = |i| self.nth(i).filter(|_| self.active);
        SlideView { on: self.on.is_some(), path: shown(0), next: shown(1), count: self.files.len(), problem: self.problem.clone() }
    }
}

/// By name as people count: "2.jpg" before "10.jpg".
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let (n, m) = (digits(a), digits(b));
        if n > 0 && m > 0 {
            let (x, y) = (a[..n].trim_start_matches('0'), b[..m].trim_start_matches('0'));
            let by_number = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
            if by_number != Ordering::Equal {
                return by_number;
            }
            (a, b) = (&a[n..], &b[m..]);
            continue;
        }
        let (mut x, mut y) = (a.chars(), b.chars());
        match (x.next(), y.next()) {
            (Some(p), Some(q)) if p == q => (a, b) = (x.as_str(), y.as_str()),
            (p, q) => return p.cmp(&q),
        }
    }
}

/// The pictures right in `folder`, by name.
fn list(folder: &Path) -> Result<Vec<String>, String> {
    let dir = std::fs::read_dir(folder).map_err(|e| if e.kind() == ErrorKind::PermissionDenied { CLOSED } else { GONE })?;
    let mut found: Vec<(String, String)> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let picture = Path::new(&name).extension().and_then(|x| x.to_str()).is_some_and(|x| PICTURES.contains(&x.to_ascii_lowercase().as_str()));
            let path = e.path();
            (picture && !name.starts_with('.') && path.is_file()).then_some(())?;
            Some((name.to_lowercase(), path.into_os_string().into_string().ok()?))
        })
        .collect();
    if found.is_empty() {
        return Err(EMPTY.into());
    }
    found.sort_by(|a, b| natural(&a.0, &b.0).then_with(|| a.1.cmp(&b.1)));
    found.truncate(MAX_FILES);
    Ok(found.into_iter().map(|f| f.1).collect())
}

/// Look into the folder, on a thread. (One that hangs is not waited for: a
/// new folder gets a thread of its own.)
fn read(app: &AppHandle) {
    let st = app.state::<AppState>();
    let Some(folder) = st.video.slides.lock().unwrap().start_reading() else { return };
    let handle = app.clone();
    let spawned = std::thread::Builder::new().name("slides".into()).spawn(move || {
        let found = list(Path::new(&folder));
        let st = handle.state::<AppState>();
        let shuffle = st.settings.lock().unwrap().video.slides.shuffle;
        let now = st.started.elapsed().as_secs_f64();
        let news = st.video.slides.lock().unwrap().found(&folder, found, now, shuffle);
        if let Some((owner, why)) = news {
            log::warn!("slides: {why}");
            tell_problem(&handle, owner, &why);
        }
        tell(&handle);
    });
    if let Err(e) = spawned {
        log::warn!("slides: {e}");
        st.video.slides.lock().unwrap().reading = None;
    }
}

/// Whoever switched the slides on may not have the video panel open.
fn tell_problem(app: &AppHandle, owner: u64, why: &str) {
    if owner == 0 {
        crate::control::note(app, why);
    } else {
        let _ = app.emit("schedule-problem", why);
    }
}

/// Tell the windows what to show, if that is news. On another thread:
/// letting them read a picture asks the disk about it.
fn tell(app: &AppHandle) {
    static ONE: Mutex<()> = Mutex::new(());
    // (Usually it is no news.)
    let news = |show: &Show| show.sent.as_ref() != Some(&show.view());
    if !news(&app.state::<AppState>().video.slides.lock().unwrap()) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // One at a time: what comes last is how things stand.
        let _one = ONE.lock().unwrap();
        let st = app.state::<AppState>();
        let view = {
            let show = st.video.slides.lock().unwrap();
            if !news(&show) {
                return;
            }
            show.view()
        };
        // These two pictures, never the folder.
        for p in [&view.path, &view.next].into_iter().flatten() {
            let _ = app.asset_protocol_scope().allow_file(p);
        }
        st.video.slides.lock().unwrap().sent = Some(view.clone());
        let _ = app.emit("video-slide", view);
    });
}

/// What the windows show now (and may read).
pub fn view(st: &AppState) -> SlideView {
    st.video.slides.lock().unwrap().sent.clone().unwrap_or_default()
}

/// The slides are switched on over films.
pub fn is_on(st: &AppState) -> bool {
    st.video.slides.lock().unwrap().on.is_some()
}

/// The video settings may have changed, or the switch: start or stop, look
/// into another folder.
pub fn settings_changed(app: &AppHandle) {
    let st = app.state::<AppState>();
    let (chosen, s) = {
        let all = st.settings.lock().unwrap();
        (all.video.source == "slides", all.video.slides.clone())
    };
    let now = st.started.elapsed().as_secs_f64();
    let look = st.video.slides.lock().unwrap().follow(now, chosen, &s);
    if look {
        read(app);
    }
    tell(app);
}

/// Switched on or off by the DJ or a script (`None`: the other way round).
/// Why nothing will be seen, if so.
pub fn by_hand(app: &AppHandle, on: Option<bool>) -> Option<String> {
    let st = app.state::<AppState>();
    let (on, lost) = {
        let mut show = st.video.slides.lock().unwrap();
        let on = on.unwrap_or(show.on.is_none());
        (on, show.set_on(on.then_some(0)))
    };
    settings_changed(app);
    if let Some(event) = lost {
        crate::schedule::gone(app, event);
    }
    no_folder(&st).filter(|_| on)
}

/// An event of the schedule shows them. The event that had them on till
/// now, and why nothing will be seen, if so.
pub fn by_event(app: &AppHandle, id: u64) -> (Option<u64>, Option<String>) {
    let st = app.state::<AppState>();
    let lost = st.video.slides.lock().unwrap().event_on(id);
    settings_changed(app);
    (lost, no_folder(&st))
}

/// The event is over.
pub fn event_over(app: &AppHandle, id: u64) {
    if app.state::<AppState>().video.slides.lock().unwrap().event_off(id) {
        settings_changed(app);
    }
}

fn no_folder(st: &AppState) -> Option<String> {
    let none = st.settings.lock().unwrap().video.slides.folder.is_none();
    none.then(|| NO_FOLDER.into())
}

/// The bar the audience is in: of the deck heard loudest.
fn bar_heard(st: &AppState, snap: &EngineSnapshot) -> Option<i64> {
    let heard = snap.heard();
    let (i, d) = heard.iter().enumerate().filter(|(_, d)| d.loaded && d.playing && d.out_gain > 0.0).max_by(|a, b| a.1.out_gain.total_cmp(&b.1.out_gain))?;
    let slots = st.decks.lock().unwrap();
    let slot = slots.get(i).filter(|s| s.track_id == d.track_id)?;
    let shift = slot.structure.as_ref().map_or(0, |s| s.shift);
    Some(bar_at(slot.grid.as_ref()?, shift, d.position))
}

/// The bar at `position` seconds, where beat `shift` opens one.
fn bar_at(grid: &dj_engine::Beatgrid, shift: u8, position: f64) -> i64 {
    ((grid.beat_at(position) - shift as f64) / 4.0).floor() as i64
}

/// From the status thread: the next slide, when it is due.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    if !st.video.slides.lock().unwrap().active {
        return;
    }
    let s = st.settings.lock().unwrap().video.slides.clone();
    let bar = if s.unit == Unit::Bars { bar_heard(&st, snap) } else { None };
    let (changed, round) = {
        let mut show = st.video.slides.lock().unwrap();
        let changed = show.step(st.started.elapsed().as_secs_f64(), bar, &s);
        (changed, std::mem::take(&mut show.round))
    };
    if changed {
        tell(app);
    }
    if round {
        read(app);
    }
}

#[tauri::command]
pub fn video_slides(app: AppHandle, on: Option<bool>) {
    // (The panel shows what is wrong next to the button.)
    let _ = by_hand(&app, on);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn show(n: usize, shuffle: bool) -> Show {
        let mut s = Show { rng: 7, ..Show::default() };
        s.set_files((0..n).map(|i| format!("/s/{i}.jpg")).collect(), shuffle);
        s
    }

    fn at(s: &Show) -> usize {
        s.order[0]
    }

    fn secs(every: f64) -> Settings {
        Settings { every, ..Settings::default() }
    }

    fn bars(every: f64) -> Settings {
        Settings { every, unit: Unit::Bars, ..Settings::default() }
    }

    #[test]
    fn by_the_clock() {
        let mut s = show(3, false);
        assert_eq!((at(&s), s.nth(1).as_deref()), (0, Some("/s/1.jpg")));
        assert!(!s.step(7.9, None, &secs(8.0)));
        assert!(s.step(8.0, Some(4), &secs(8.0)), "the bars do not matter");
        assert_eq!(at(&s), 1);
        assert!(!s.step(15.9, None, &secs(8.0)) && s.step(16.1, None, &secs(8.0)));
        // The last one: the folder is looked into, and the first is next.
        assert!(std::mem::take(&mut s.round));
        assert_eq!((at(&s), s.nth(1).as_deref()), (2, Some("/s/0.jpg")));
        assert!(s.step(25.0, None, &secs(8.0)));
        assert_eq!((at(&s), s.round), (0, false));
    }

    #[test]
    fn on_the_bar_lines() {
        let mut s = show(9, false);
        let b = bars(4.0);
        // 120 BPM, two seconds a bar, from bar 2: changes at bars 4 and 8.
        let mut when = Vec::new();
        for t in 0..200 {
            let now = t as f64 * 0.1;
            let bar = 2 + (now / 2.0) as i64;
            if s.step(now, Some(bar), &b) {
                when.push((bar, (now * 10.0).round() as i64));
            }
        }
        assert_eq!(when, [(4, 40), (8, 120)]);
        // Before the first beat bars count down from zero.
        let mut s = show(9, false);
        assert!(!s.step(0.0, Some(-5), &b));
        assert!(s.step(2.0, Some(-4), &b));
        // Jumping about: never two in a second.
        assert!(!s.step(2.1, Some(16), &b) && !s.step(2.5, Some(32), &b));
        assert!(s.step(4.0, Some(16), &b));
    }

    #[test]
    fn a_loop_and_a_deck_that_stands_still() {
        // A loop of bars 5 and 6 never comes to a round one.
        let mut s = show(9, false);
        let b = bars(4.0);
        let mut when = Vec::new();
        for i in 0..20 {
            if s.step(i as f64 * 2.0, Some(5 + i % 2), &b) {
                when.push(i);
            }
        }
        assert_eq!(when, [8, 16], "after twice as many bars");
        // A loop inside one bar: by the clock, slowly.
        let mut s = show(9, false);
        let first = (0..100).find(|&i| s.step(i as f64, Some(5), &b));
        assert_eq!(first, Some(24));
        // Paused (no bar): a bar is two seconds.
        let mut s = show(9, false);
        assert!(!s.step(1.0, Some(5), &b));
        assert!(!s.step(7.9, None, &b) && s.step(8.0, None, &b));
        // The music goes on inside a bar: that is no bar line.
        assert!(!s.step(9.5, Some(8), &b));
        assert!(!s.step(11.0, Some(9), &b) && s.step(17.0, Some(12), &b));
    }

    #[test]
    fn shuffled_every_picture_once_a_round_and_none_twice_running() {
        let mut s = show(5, true);
        let mut seen = vec![at(&s)];
        for i in 1..500 {
            let next = s.nth(1);
            assert!(s.step(i as f64 * 8.0, None, &secs(8.0)));
            assert_eq!(s.shown(), next, "the one made ready comes");
            seen.push(at(&s));
        }
        assert!(seen.windows(2).all(|w| w[0] != w[1]));
        let rounds: Vec<&[usize]> = seen.chunks(5).collect();
        assert!(rounds.iter().all(|r| r.iter().collect::<HashSet<_>>().len() == 5));
        assert!(rounds.iter().any(|r| r != &rounds[0]), "a new order each time");
    }

    #[test]
    fn one_picture_or_none() {
        let mut s = show(1, true);
        assert!(!s.step(8.0, None, &secs(8.0)), "the same one stays");
        assert!(std::mem::take(&mut s.round), "others may have come");
        s.set_files(vec!["/s/0.jpg".into(), "/s/1.jpg".into()], true);
        assert_eq!((s.shown().as_deref(), s.nth(1).as_deref()), (Some("/s/0.jpg"), Some("/s/1.jpg")));
        let mut s = show(0, false);
        assert!(!s.step(9.0, None, &secs(8.0)) && !s.round);
        assert!(!s.step(10.0, None, &secs(8.0)) && s.round);
        assert_eq!(s.view(), SlideView::default());
    }

    #[test]
    fn new_pictures_join_and_the_one_shown_stays() {
        let mut s = show(3, false);
        s.step(8.0, None, &secs(8.0));
        let files = ["/s/0.jpg", "/s/00.jpg", "/s/1.jpg", "/s/2.jpg"].map(String::from).to_vec();
        s.set_files(files.clone(), false);
        assert_eq!((s.shown().as_deref(), s.nth(1).as_deref()), (Some("/s/1.jpg"), Some("/s/2.jpg")));
        s.set_files(files.clone(), true);
        assert_eq!(s.shown().as_deref(), Some("/s/1.jpg"));
        assert_eq!(s.order.iter().collect::<HashSet<_>>().len(), 4);
        // It is gone: another one.
        s.set_files(files[..1].to_vec(), true);
        assert_eq!(s.shown().as_deref(), Some("/s/0.jpg"));
    }

    #[test]
    fn an_event_switches_off_only_its_own() {
        let mut s = show(2, false);
        assert_eq!(s.event_on(3), None);
        assert!(!s.event_off(4) && s.on == Some(3));
        assert_eq!(s.event_on(5), Some(3), "event 3 is over");
        assert!(!s.event_off(3) && s.event_off(5) && s.on.is_none());
        // Switched on by hand: an event comes and goes, they stay.
        assert_eq!(s.set_on(Some(0)), None);
        assert_eq!(s.event_on(3), None);
        assert!(!s.event_off(3) && s.on == Some(0));
        s.set_on(None);
        // Switched off by hand: the event is over.
        s.event_on(3);
        assert_eq!(s.set_on(None), Some(3));
    }

    #[test]
    fn a_folder_is_read_when_it_is_wanted() {
        let at = |folder: &str| Settings { folder: Some(folder.into()), ..Settings::default() };
        let mut s = Show::default();
        // Not shown: not read, and nothing is told but how things stand.
        assert!(!s.follow(1.0, false, &at("/a")));
        assert_eq!(s.view(), SlideView::default());
        // Chosen, with no folder yet.
        assert!(!s.follow(1.0, true, &Settings::default()));
        assert_eq!((s.view().problem.as_deref(), s.start_reading()), (Some(NO_FOLDER), None));
        assert!(s.follow(2.0, true, &at("/a")));
        assert_eq!((s.view().problem, s.start_reading().as_deref()), (None, Some("/a")));
        assert_eq!(s.start_reading(), None, "under way");
        // Another folder meanwhile: what was in the first is no news.
        assert!(s.follow(3.0, true, &at("/b")));
        assert_eq!(s.start_reading().as_deref(), Some("/b"));
        assert_eq!(s.found("/a", Ok(vec!["/a/1.jpg".into()]), 4.0, false), None);
        assert_eq!((s.view().path, s.start_reading()), (None, None));
        assert_eq!(s.found("/b", Ok(vec!["/b/1.jpg".into(), "/b/2.jpg".into()]), 100.0, false), None);
        assert_eq!((s.view().path.as_deref(), s.view().next.as_deref(), s.view().count), (Some("/b/1.jpg"), Some("/b/2.jpg"), 2));
        assert!(!s.step(107.0, None, &at("/b")) && s.step(108.0, None, &at("/b")), "its time counts from then");
        // Any other setting: the same slide goes on.
        assert!(!s.follow(109.0, true, &Settings { shuffle: true, ..at("/b") }));
        assert_eq!((s.view().path.as_deref(), s.since), (Some("/b/2.jpg"), 108.0));
        // Off the screen, and back: the slide starts anew, the folder may
        // have changed.
        assert!(!s.follow(110.0, false, &at("/b")));
        assert_eq!((s.view().path, s.view().count), (None, 2));
        s.set_on(Some(0));
        assert!(s.follow(500.0, false, &at("/b")));
        assert_eq!((s.view().path.as_deref(), s.view().on, s.since), (Some("/b/2.jpg"), true, 500.0));
        // The disk is gone: said once, to who switched them on.
        assert_eq!(s.start_reading().as_deref(), Some("/b"));
        assert_eq!(s.found("/b", Err(GONE.into()), 501.0, false), Some((0, GONE.into())));
        assert_eq!((s.view().path, s.view().problem.as_deref()), (None, Some(GONE)));
        s.start_reading();
        assert_eq!(s.found("/b", Err(GONE.into()), 511.0, false), None);
        s.start_reading();
        assert_eq!(s.found("/b", Ok(vec!["/b/1.jpg".into()]), 521.0, false), None);
        assert_eq!((s.view().path.as_deref(), s.view().problem), (Some("/b/1.jpg"), None));
    }

    #[test]
    fn settings_are_checked() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.clone().cleaned(), s);
        let json = serde_json::to_value(bars(4.0)).unwrap();
        assert_eq!((&json["unit"], &json["every"], &json["shuffle"]), (&"bars".into(), &4.0.into(), &false.into()));
        let c = |every: f64, unit, fade: f64| {
            let s = Settings { every, unit, fade, folder: Some("  ".into()), ..Settings::default() }.cleaned();
            assert_eq!(s.folder, None);
            (s.every, s.fade)
        };
        assert_eq!(c(0.0, Unit::Secs, 9.0), (2.0, 1.0), "half of it at most");
        assert_eq!(c(9999.0, Unit::Secs, 9.0), (600.0, 5.0));
        assert_eq!(c(1.4, Unit::Bars, 3.0), (1.0, 1.0));
        assert_eq!(c(100.0, Unit::Bars, -1.0), (64.0, 0.0));
        assert_eq!(c(f64::NAN, Unit::Secs, f64::NAN), (8.0, 1.0));
    }

    #[test]
    fn the_folder_by_name_as_people_count() {
        let dir = std::env::temp_dir().join(format!("djmode-slides-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(list(&dir).unwrap_err(), GONE);
        std::fs::create_dir_all(dir.join("inside.jpg")).unwrap();
        assert_eq!(list(&dir).unwrap_err(), EMPTY);
        for name in ["10.JPG", "9.png", "a2.webp", "A10.gif", "a02.bmp", "Б.jpeg", ".hidden.jpg", "._9.png", "notes.txt", "film.mp4", "inside.jpg/deep.jpg"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let names: Vec<String> = list(&dir).unwrap().iter().map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["9.png", "10.JPG", "a02.bmp", "a2.webp", "A10.gif", "Б.jpeg"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bars_start_where_the_music_says() {
        let grid = dj_engine::Beatgrid::new(120.0, 1.0);
        assert_eq!([0.9, 1.0, 2.9, 3.1, 5.1].map(|t| bar_at(&grid, 0, t)), [-1, 0, 0, 1, 2]);
        // Beat 1 opens a bar.
        assert_eq!([1.0, 1.4, 1.6, 3.4, 3.6].map(|t| bar_at(&grid, 1, t)), [-1, -1, 0, 0, 1]);
    }
}
