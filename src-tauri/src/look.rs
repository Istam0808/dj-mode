//! How the main window looks: the theme, the layout, the size of the
//! library's font and the clock; the user's own themes (a JSON file each in
//! `themes` of the app data folder); and the main window itself, opened with
//! its theme known before the page draws anything.
//!
//! The colours of a user theme are worked out by the page (`derive` in
//! `src/lib/look.ts`) and kept here worked out: at the next start they are
//! needed before any of the page's code runs. The windows for the screen and
//! the singer have no theme.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::window::Color;
use tauri::{AppHandle, Manager, State, WebviewWindowBuilder};

use crate::commands::CmdResult;
use crate::AppState;

const WINDOW: &str = "main";
const FOLDER: &str = "themes";
/// The theme files this version writes and reads.
const FORMAT: u32 = 1;
/// More than a theme file can need, in bytes and in colours.
const MAX_FILE: usize = 64 * 1024;
const MAX_COLORS: usize = 64;
const MAX_NAME: usize = 40;

/// The built-in themes, each with the colour behind its page: `--bg` of
/// `src/themes.css`, for the window before the page is there.
const BASES: [(&str, Color); 4] = [
    ("night", Color(0x08, 0x09, 0x0d, 0xff)),
    ("contrast", Color(0x00, 0x00, 0x00, 0xff)),
    ("day", Color(0xdf, 0xe3, 0xea, 0xff)),
    ("amber", Color(0x0d, 0x09, 0x06, 0xff)),
];
/// The colours of a theme: what `src/themes.css` sets, without the "--". The
/// page's other variables (fonts, corners) are not a theme's to change.
const TOKENS: &[&str] = &[
    "bg", "panel", "panel-2", "raised", "line",
    "text", "muted", "dim",
    "green", "red", "yellow",
    "deck-a", "deck-b", "deck-c", "deck-d",
    "on-accent", "ink", "shadow",
    "mix", "selected",
    "violet", "violet-text", "video", "video-text",
    "sampler", "pink", "orange", "orange-text",
    "knob", "knob-edge", "slot", "thumb-1", "thumb-2",
    "wave-bg", "wave-line", "wave-low", "wave-mid", "wave-high",
    "part-grey", "part-break", "ruler", "ruler-2", "anchor",
    "jog-1", "jog-2", "jog-label",
];
const LAYOUTS: &[&str] = &["simple", "normal", "live"];
const CLOCKS: &[&str] = &["system", "24", "12"];

const NOT_A_THEME: &str = "Это не файл темы DJ Mode";
const NEWER: &str = "Файл темы сделан в более новой версии";
const TOO_BIG: &str = "Файл слишком большой для темы";
const NO_THEME: &str = "Такой темы нет";

/// Strings, not enums: an unknown word from a newer version must not make
/// the settings unreadable. `cleaned` checks them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LookSettings {
    /// A built-in theme or a user theme's id.
    pub theme: String,
    /// The built-in theme under it (a built-in one is its own).
    pub base: String,
    /// The colours of a user theme, all of them worked out ("bg": "#101418");
    /// empty for a built-in one.
    pub vars: BTreeMap<String, String>,
    pub layout: String,
    /// The library's font size, in pixels.
    pub library_font: u8,
    pub clock: String,
}

impl Default for LookSettings {
    fn default() -> Self {
        LookSettings { theme: "night".into(), base: "night".into(), vars: BTreeMap::new(), layout: "normal".into(), library_font: 13, clock: "system".into() }
    }
}

impl LookSettings {
    /// Unknown words (from another version or an edited file) back to what
    /// works, colours that are not colours of a theme dropped.
    pub fn cleaned(&self) -> Self {
        let d = LookSettings::default();
        let known = |v: &str, list: &[&str], other: String| if list.contains(&v) { v.to_string() } else { other };
        let (theme, base, vars) = if is_id(&self.theme) {
            let base = if is_base(&self.base) { self.base.clone() } else { d.base };
            let vars = self.vars.iter().filter(|(k, _)| TOKENS.contains(&k.as_str())).filter_map(|(k, v)| Some((k.clone(), color(v)?))).collect();
            (self.theme.clone(), base, vars)
        } else {
            let theme = if is_base(&self.theme) { self.theme.clone() } else { d.theme };
            (theme.clone(), theme, BTreeMap::new())
        };
        LookSettings {
            theme,
            base,
            vars,
            layout: known(&self.layout, LAYOUTS, d.layout),
            library_font: self.library_font.clamp(11, 18),
            clock: known(&self.clock, CLOCKS, d.clock),
        }
    }
}

/// A user's theme: the file `themes/<id>.json`, and what is exported.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Theme {
    /// The format's number; also what tells a theme from any other JSON.
    pub dj_mode_theme: u32,
    /// Goes by the file's name when read; empty in an export.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub base: String,
    /// Only what differs from the base. (Names a later version added stay
    /// in the file; `LookSettings::cleaned` puts none of them to use.)
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookView {
    pub look: LookSettings,
    pub themes: Vec<Theme>,
}

fn is_base(s: &str) -> bool {
    BASES.iter().any(|(name, _)| *name == s)
}

/// A user theme's id is a file name here, so nothing else will do.
fn is_id(s: &str) -> bool {
    s.strip_prefix('t').is_some_and(|h| h.len() == 8 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// What the name of a colour looks like: a CSS variable without its "--".
fn is_name(s: &str) -> bool {
    s.len() <= 32 && s.starts_with(|c: char| c.is_ascii_lowercase()) && s.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// `#rrggbb`, in small letters.
fn color(s: &str) -> Option<String> {
    let hex = s.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

/// A theme fit to be kept, or what is wrong with it.
fn check(mut t: Theme) -> CmdResult<Theme> {
    if t.dj_mode_theme != FORMAT {
        return Err(NEWER.into());
    }
    // What a file says may be long: only its start goes into the message.
    let short = |s: &str| s.chars().take(32).collect::<String>();
    let name: String = t.name.chars().filter(|c| !c.is_control()).collect();
    t.name = name.trim().chars().take(MAX_NAME).collect::<String>().trim_end().to_string();
    if t.name.is_empty() {
        return Err("У темы нет названия".into());
    }
    if !is_base(&t.base) {
        return Err(format!("Неизвестная основа темы: «{}»", short(&t.base)));
    }
    if t.colors.len() > MAX_COLORS {
        return Err("В теме слишком много цветов".into());
    }
    for (k, v) in &mut t.colors {
        if !is_name(k) {
            return Err(format!("Неверное имя цвета в теме: «{}»", short(k)));
        }
        *v = color(v).ok_or_else(|| format!("Неверный цвет в теме: {k} «{}», нужно вида #1a2b3c", short(v)))?;
    }
    Ok(t)
}

/// A theme from the bytes of a file.
fn parse(bytes: &[u8]) -> CmdResult<Theme> {
    // Editors on Windows like to put a byte order mark first.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| NOT_A_THEME)?;
    // The number first: a newer format may have another shape.
    match v.get("djModeTheme").and_then(|n| n.as_u64()) {
        None | Some(0) => return Err(NOT_A_THEME.into()),
        Some(n) if n > FORMAT as u64 => return Err(NEWER.into()),
        Some(_) => {}
    }
    check(serde_json::from_value(v).map_err(|_| NOT_A_THEME)?)
}

fn read(file: &Path) -> CmdResult<Theme> {
    let mut bytes = Vec::new();
    std::fs::File::open(file).and_then(|f| f.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)).map_err(|e| format!("Файл темы не открылся: {e}"))?;
    if bytes.len() > MAX_FILE {
        return Err(TOO_BIG.into());
    }
    parse(&bytes)
}

fn not_saved(e: impl std::fmt::Display) -> String {
    format!("Тема не сохранилась: {e}")
}

/// The file of the theme `id` (any other string: no such theme).
fn file(data: &Path, id: &str) -> CmdResult<PathBuf> {
    if is_id(id) {
        Ok(data.join(FOLDER).join(format!("{id}.json")))
    } else {
        Err(NO_THEME.into())
    }
}

/// An id no theme has yet.
fn new_id(data: &Path, name: &str) -> String {
    let mut now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    loop {
        let h = crate::cache::fnv1a(&[name.as_bytes(), &now.to_le_bytes()]);
        let id = format!("t{:08x}", (h ^ (h >> 32)) as u32);
        if !data.join(FOLDER).join(format!("{id}.json")).exists() {
            return id;
        }
        now += 1;
    }
}

/// The user's themes by name; files that are not themes are left alone.
fn list(data: &Path) -> Vec<Theme> {
    let Ok(dir) = std::fs::read_dir(data.join(FOLDER)) else { return Vec::new() };
    let mut out = Vec::new();
    for path in dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")) {
        let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let theme = if is_id(&id) { read(&path) } else { Err("не имя темы (загрузите файл в настройках)".into()) };
        match theme {
            Ok(t) => out.push(Theme { id, ..t }),
            Err(e) => log::warn!("theme {} skipped: {e}", path.display()),
        }
    }
    out.sort_by_cached_key(|t| (t.name.to_lowercase(), t.id.clone()));
    out
}

/// Keep a theme (one without an id: as a new one).
fn save(data: &Path, theme: Theme) -> CmdResult<Theme> {
    let mut theme = check(theme)?;
    if theme.id.is_empty() {
        theme.id = new_id(data, &theme.name);
    }
    let file = file(data, &theme.id)?;
    let bytes = serde_json::to_vec_pretty(&theme).map_err(not_saved)?;
    // Write beside, then move into place: a crash never leaves half a file.
    let tmp = file.with_extension("json.tmp");
    std::fs::create_dir_all(data.join(FOLDER)).and_then(|_| std::fs::write(&tmp, bytes)).and_then(|_| std::fs::rename(&tmp, &file)).map_err(not_saved)?;
    Ok(theme)
}

fn delete(data: &Path, id: &str) -> CmdResult<()> {
    match std::fs::remove_file(file(data, id)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Тема не удалилась: {e}")),
        _ => Ok(()),
    }
}

/// Always a new theme, even if the same file was imported before.
fn import(data: &Path, from: &Path) -> CmdResult<Theme> {
    save(data, Theme { id: String::new(), ..read(from)? })
}

fn export(data: &Path, id: &str, to: &Path) -> CmdResult<()> {
    let file = file(data, id)?;
    if !file.is_file() {
        return Err(NO_THEME.into());
    }
    let theme = Theme { id: String::new(), ..read(&file)? };
    let bytes = serde_json::to_vec_pretty(&theme).map_err(not_saved)?;
    std::fs::write(to, bytes).map_err(not_saved)
}

/// The colour behind the page.
fn background(look: &LookSettings) -> Color {
    let own = look.vars.get("bg").and_then(|c| c.parse().ok());
    own.unwrap_or_else(|| BASES.iter().find(|(name, _)| *name == look.base).map_or(BASES[0].1, |(_, c)| *c))
}

/// Runs before the page is read: `index.html` takes the theme from here, and
/// the page's code the rest.
fn boot_script(look: &LookSettings) -> serde_json::Result<String> {
    Ok(format!("window.__DJ_LOOK__ = {};", serde_json::to_string(look)?))
}

/// Open the main window (the config only describes it: `create` is off), in
/// the colours of the theme from its first moment.
pub fn open_main(app: &AppHandle, look: &LookSettings) -> tauri::Result<()> {
    let config = app.config().app.windows.iter().find(|w| w.label == WINDOW).cloned().ok_or(tauri::Error::WindowNotFound)?;
    WebviewWindowBuilder::from_config(app, &config)?.background_color(background(look)).initialization_script(boot_script(look)?).build()?;
    Ok(())
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn look_get(state: State<AppState>) -> LookView {
    let look = state.settings.lock().unwrap().look.cleaned();
    LookView { look, themes: list(&state.paths.data) }
}

#[tauri::command]
pub fn look_set(app: AppHandle, state: State<AppState>, look: LookSettings) -> CmdResult<()> {
    let look = look.cleaned();
    // Seen at the window's edges while it is resized. Not `set_theme`: on
    // macOS that is the whole app, the window for the screen too.
    if let Some(Err(e)) = app.get_webview_window(WINDOW).map(|w| w.set_background_color(Some(background(&look)))) {
        log::warn!("window colour: {e}");
    }
    let mut all = state.settings.lock().unwrap();
    all.look = look;
    crate::settings::save(&state.paths.data, &all);
    Ok(())
}

#[tauri::command]
pub fn theme_save(state: State<AppState>, theme: Theme) -> CmdResult<Theme> {
    save(&state.paths.data, theme)
}

#[tauri::command]
pub fn theme_delete(state: State<AppState>, id: String) -> CmdResult<()> {
    delete(&state.paths.data, &id)
}

#[tauri::command]
pub fn theme_import(state: State<AppState>, path: String) -> CmdResult<Theme> {
    import(&state.paths.data, Path::new(&path))
}

#[tauri::command]
pub fn theme_export(state: State<AppState>, id: String, path: String) -> CmdResult<()> {
    export(&state.paths.data, &id, Path::new(&path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-look-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn colors(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn theme(name: &str, list: &[(&str, &str)]) -> Theme {
        Theme { dj_mode_theme: 1, id: String::new(), name: name.into(), base: "day".into(), colors: colors(list) }
    }

    #[test]
    fn settings_without_a_look_or_with_unknown_words_open() {
        let dir = temp("settings");
        let load = |json: &str| {
            std::fs::write(dir.join("settings.json"), json).unwrap();
            settings::load(&dir)
        };
        // From before there were themes.
        let s = load(r#"{"audio":{"device":"Desk","bufferSize":256},"stems":"off"}"#);
        assert_eq!((s.audio.device.as_deref(), s.audio.buffer_size), (Some("Desk"), Some(256)));
        assert_eq!(s.look, LookSettings::default());
        assert_eq!(s.look.cleaned(), s.look, "the defaults are clean");
        assert_eq!((s.look.theme.as_str(), s.look.layout.as_str(), s.look.library_font, s.look.clock.as_str()), ("night", "normal", 13, "system"));

        // From a newer version: its words and fields mean nothing here.
        let s = load(r#"{"audio":{"device":"Desk"},"look":{"theme":"ocean","base":"ocean","layout":"huge","libraryFont":40,"clock":"swatch","glow":true}}"#);
        assert_eq!(s.audio.device.as_deref(), Some("Desk"), "the sound settings are not lost with it");
        assert_eq!(s.look.cleaned(), LookSettings { library_font: 18, ..LookSettings::default() });

        // Kept and read back as the page writes it.
        let json = r##"{"look":{"theme":"t0123abcd","base":"day","vars":{"bg":"#101418"},"layout":"live","libraryFont":15,"clock":"24"}}"##;
        let s = load(json);
        settings::save(&dir, &s);
        let back = settings::load(&dir).look;
        assert_eq!(back, s.look);
        assert_eq!(back.cleaned(), back);
        assert_eq!((back.layout.as_str(), back.library_font, back.vars["bg"].as_str()), ("live", 15, "#101418"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_look_is_cleaned() {
        let vars = colors(&[("bg", "#ABCDEF"), ("Deck", "#000000"), ("panel", "red"), ("text", "#fff"), ("x:y", "#000000"), ("line", "url(//x)")]);
        let own = LookSettings { theme: "t0123abcd".into(), base: "sea".into(), vars: vars.clone(), library_font: 3, ..Default::default() }.cleaned();
        assert_eq!((own.theme.as_str(), own.base.as_str(), own.library_font), ("t0123abcd", "night", 11));
        assert_eq!(own.vars, colors(&[("bg", "#abcdef")]), "only colours by their names");
        // A theme's colours only, all of them, however many others there are:
        // nothing else would ever take a font or a corner back.
        let all = colors(&TOKENS.iter().map(|t| (*t, "#123456")).collect::<Vec<_>>());
        let mut many = all.clone();
        many.extend((0..100).map(|i| (format!("a{i}"), "#000000".to_string())));
        many.extend(colors(&[("font-ui", "#000000"), ("radius", "#000000"), ("on-data", "#000000")]));
        assert_eq!(LookSettings { vars: many, ..own }.cleaned().vars, all);
        // A built-in theme has no colours of its own and is its own base.
        let day = LookSettings { theme: "day".into(), base: "amber".into(), vars, ..Default::default() }.cleaned();
        assert_eq!((day.theme.as_str(), day.base.as_str(), day.vars.len()), ("day", "day", 0));
        // An id is a file name: a path is not one.
        let sly = LookSettings { theme: "../../x".into(), base: "day".into(), ..Default::default() }.cleaned();
        assert_eq!(sly.theme, "night");
    }

    #[test]
    fn themes_are_checked() {
        let good = check(theme("  Море\n ", &[("deck-a", "#00AAFF"), ("wave-low2", "#010203")])).unwrap();
        assert_eq!((good.name.as_str(), good.colors["deck-a"].as_str()), ("Море", "#00aaff"));
        assert_eq!(check(theme(&"я".repeat(60), &[])).unwrap().name.chars().count(), 40);
        assert!(check(theme(" \t ", &[])).is_err(), "no name");
        for key in ["", "Bg", "1a", "-a", "a b", "a;b", "a_b", "цвет", &"a".repeat(33)] {
            assert!(check(theme("a", &[(key, "#000000")])).is_err(), "{key}");
        }
        assert!(check(theme("a", &[(&"a".repeat(32), "#000000")])).is_ok());
        for value in ["", "red", "#fff", "#12345", "#1234567", "#12345g", "123456", " #123456", "#12345678", "#ййй"] {
            assert!(check(theme("a", &[("bg", value)])).is_err(), "{value}");
        }
        assert!(check(Theme { base: "t0123abcd".into(), ..theme("a", &[]) }).is_err(), "only a built-in theme is a base");
        assert_eq!(check(Theme { dj_mode_theme: 2, ..theme("a", &[]) }), Err(NEWER.into()));
        let many = |n: usize| Theme { colors: (0..n).map(|i| (format!("c{i}"), "#000000".into())).collect(), ..theme("a", &[]) };
        assert!(check(many(64)).is_ok() && check(many(65)).is_err());
    }

    #[test]
    fn a_file_that_is_not_a_theme_says_so() {
        let p = |s: &str| parse(s.as_bytes());
        for s in ["", "bg: red", "[]", "{}", r#"{"name":"a","base":"day"}"#, r#"{"djModeTheme":"1","name":"a","base":"day"}"#, r#"{"djModeTheme":1,"name":"a"}"#, r#"{"djModeTheme":1,"name":"a","base":"day","colors":["red"]}"#] {
            assert_eq!(p(s), Err(NOT_A_THEME.into()), "{s}");
        }
        assert_eq!(p(r#"{"djModeTheme":2,"title":"another shape"}"#), Err(NEWER.into()));
        let t = p("\u{feff}{\"djModeTheme\":1,\"name\":\"a\",\"base\":\"day\"}").unwrap();
        assert_eq!((t.id.as_str(), t.colors.len()), ("", 0), "what may be left out is");

        let dir = temp("big");
        let f = dir.join("big.json");
        let json = |pad: usize| format!("{{\"djModeTheme\":1,\"name\":\"a\",\"base\":\"day\"{}}}", " ".repeat(pad));
        let bare = json(0).len();
        std::fs::write(&f, json(MAX_FILE - bare)).unwrap();
        assert!(read(&f).is_ok(), "64 KB");
        std::fs::write(&f, json(MAX_FILE - bare + 1)).unwrap();
        assert_eq!(read(&f), Err(TOO_BIG.into()));
        assert!(read(&dir.join("gone.json")).unwrap_err().contains("не открылся"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn themes_are_saved_listed_exported_and_imported() {
        let dir = temp("files");
        assert!(list(&dir).is_empty(), "no folder yet");
        let sea = save(&dir, theme("Море", &[("bg", "#001122")])).unwrap();
        assert!(is_id(&sea.id), "{}", sea.id);
        let again = save(&dir, theme("Море", &[("bg", "#001122")])).unwrap();
        assert_ne!(sea.id, again.id, "a new theme each time");
        let fire = save(&dir, theme("жар", &[])).unwrap();
        assert_eq!(list(&dir).iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["жар", "Море", "Море"], "by name, whatever the case");
        // Edited: the same file.
        let sea = save(&dir, Theme { name: "Океан".into(), ..sea }).unwrap();
        assert_eq!(list(&dir).len(), 3);
        assert!(list(&dir).contains(&sea));

        let out = dir.join("mine.json");
        export(&dir, &sea.id, &out).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!((raw["djModeTheme"].as_u64(), raw["id"].as_str(), raw["colors"]["bg"].as_str()), (Some(1), Some(""), Some("#001122")));
        let copy = import(&dir, &out).unwrap();
        assert_ne!(copy.id, sea.id);
        assert_eq!(Theme { id: sea.id.clone(), ..copy.clone() }, sea);

        delete(&dir, &sea.id).unwrap();
        delete(&dir, &sea.id).unwrap();
        assert_eq!(export(&dir, &sea.id, &out), Err(NO_THEME.into()));
        let mut left: Vec<String> = list(&dir).into_iter().map(|t| t.id).collect();
        let mut want = vec![again.id, fire.id, copy.id];
        left.sort();
        want.sort();
        assert_eq!(left, want);
        assert_eq!(std::fs::read_dir(dir.join(FOLDER)).unwrap().count(), 3, "no temporary files left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ids_from_the_page_cannot_leave_the_folder() {
        let dir = temp("ids");
        let outside = dir.join("settings.json");
        std::fs::write(&outside, "{}").unwrap();
        for id in ["../settings", "..", "", "t0123abc", "t0123abcde", "t0123ABCD", "x0123abcd", "t../../ab", "night"] {
            assert_eq!(delete(&dir, id), Err(NO_THEME.into()), "{id}");
            assert_eq!(export(&dir, id, &dir.join("out.json")), Err(NO_THEME.into()), "{id}");
            if !id.is_empty() {
                assert_eq!(save(&dir, Theme { id: id.into(), ..theme("a", &[]) }), Err(NO_THEME.into()), "{id}");
            }
        }
        assert_eq!(std::fs::read(&outside).unwrap(), b"{}");
        assert!(!dir.join("out.json").exists() && !dir.join(FOLDER).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_broken_file_among_the_themes_is_skipped() {
        let dir = temp("broken");
        let good = save(&dir, theme("Море", &[])).unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.join(FOLDER).join(name), text).unwrap();
        put("t00000001.json", "{\"djModeTheme\":1,");
        put("t00000002.json", r#"{"djModeTheme":9,"name":"a","base":"day"}"#);
        put("t00000003.json", r##"{"djModeTheme":1,"name":"a","base":"day","colors":{"bg":"red"}}"##);
        put("copy of mine.json", r#"{"djModeTheme":1,"name":"a","base":"day"}"#);
        put("notes.txt", "hello");
        assert_eq!(list(&dir), std::slice::from_ref(&good));
        // The id is the file's name, whatever the file says.
        put("t00000004.json", r#"{"djModeTheme":1,"id":"../x","name":"a","base":"day"}"#);
        assert_eq!(list(&dir).iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["t00000004", good.id.as_str()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_window_has_the_colour_of_the_theme() {
        let look = |theme: &str| LookSettings { theme: theme.into(), ..Default::default() }.cleaned();
        assert_eq!(background(&look("night")), Color(8, 9, 13, 255));
        assert_eq!(background(&look("day")), Color(0xdf, 0xe3, 0xea, 255));
        let own = LookSettings { theme: "t0123abcd".into(), base: "amber".into(), ..Default::default() };
        assert_eq!(background(&own), background(&look("amber")), "no colour of its own: the base's");
        assert_eq!(background(&LookSettings { vars: colors(&[("bg", "#102030")]), ..own }), Color(0x10, 0x20, 0x30, 255));
    }

    #[test]
    fn the_window_colours_are_those_of_the_style_sheet() {
        let css = include_str!("../../src/themes.css");
        for (name, color) in BASES {
            let block = css.split_once(&format!("[data-theme=\"{name}\"] {{")).and_then(|(_, rest)| rest.split_once('}')).expect(name).0;
            let bg = block.split_once("--bg:").and_then(|(_, rest)| rest.split_once(';')).expect(name).0;
            assert_eq!(bg.parse(), Ok(color), "{name}");
            let set: Vec<&str> = block.split("--").skip(1).filter_map(|v| v.split_once(':')).map(|(token, _)| token).collect();
            assert_eq!(set, TOKENS, "{name}");
        }
        assert_eq!(css.matches("--bg:").count(), BASES.len(), "a theme the app does not know");
    }

    #[test]
    fn the_page_gets_the_look_before_it_draws() {
        let look = LookSettings { theme: "t0123abcd".into(), base: "day".into(), vars: colors(&[("bg", "#102030")]), layout: "live".into(), ..Default::default() };
        let script = boot_script(&look).unwrap();
        let json = script.strip_prefix("window.__DJ_LOOK__ = ").and_then(|s| s.strip_suffix(';')).expect("one assignment");
        assert_eq!(serde_json::from_str::<LookSettings>(json).unwrap(), look);
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!((v["libraryFont"].as_u64(), v["vars"]["bg"].as_str()), (Some(13), Some("#102030")), "named as the page reads them");
    }

    /// With `create` on, Tauri would open a second main window by itself,
    /// in the wrong colour and before the settings are read.
    #[test]
    fn the_config_leaves_the_main_window_to_us() {
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let windows = config["app"]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!((windows[0]["label"].as_str(), windows[0]["create"].as_bool()), (Some(WINDOW), Some(false)));
    }
}
