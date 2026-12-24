//! Layouts for TouchOSC: a remote for the phone or tablet that is ready to
//! use, saved as a `.tosc` file.
//!
//! The file is one zlib stream of XML: a tree of nodes with properties,
//! values and messages. It is written from a description of the format, not
//! from anyone's file; the app itself was not at hand to try it.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Layout {
    Phone,
    Tablet,
}

/// x, y, width, height, in the parent.
type Rect = [i32; 4];
type Color = [u8; 3];

const BACK: Color = [0x08, 0x09, 0x0d];
const PANEL: Color = [0x23, 0x27, 0x33];
const TEXT: Color = [0xe6, 0xe9, 0xf0];
const DECKS: [Color; 2] = [[0x35, 0xc8, 0xff], [0xff, 0x9f, 0x2e]];
const GREEN: Color = [0x3e, 0xe0, 0x8f];
const YELLOW: Color = [0xff, 0xd2, 0x3d];
const GAP: i32 = 8;

enum Prop {
    Bool(bool),
    Int(i32),
    Float(i32),
    Text(String),
    /// With its opacity.
    Color(Color, bool),
    Rect(Rect),
}

/// What goes over the network when `var` of a node changes, or comes back.
struct Osc {
    addr: String,
    var: &'static str,
    kind: &'static str,
    send: bool,
    receive: bool,
}

struct Node {
    kind: &'static str,
    props: Vec<(&'static str, Prop)>,
    /// Beside `touch`, which every node has: its value and what it is first.
    value: Option<(&'static str, &'static str)>,
    osc: Option<Osc>,
    children: Vec<Node>,
}

impl Node {
    fn new(kind: &'static str, name: &str, frame: Rect, color: Color) -> Node {
        use Prop::*;
        let container = matches!(kind, "GROUP" | "PAGER");
        let mut props = vec![
            ("background", Bool(true)),
            ("color", Color(color, true)),
            ("cornerRadius", Float(1)),
            ("frame", Rect(frame)),
            ("grabFocus", Bool(!container)),
            ("interactive", Bool(true)),
            ("locked", Bool(false)),
            ("name", Text(name.into())),
            ("orientation", Int(0)),
            ("outline", Bool(true)),
            ("outlineStyle", Int(!container as i32)),
            ("pointerPriority", Int(0)),
            ("shape", Int(1)),
            ("visible", Bool(true)),
        ];
        let value = match kind {
            "BUTTON" => {
                props.extend([("buttonType", Int(0)), ("press", Bool(true)), ("release", Bool(true)), ("valuePosition", Bool(false))]);
                Some(("x", "0"))
            }
            "LABEL" => {
                props.extend([("font", Int(0)), ("textAlignH", Int(2)), ("textAlignV", Int(2)), ("textClip", Bool(true)), ("textLength", Int(0))]);
                props.extend([("textColor", Color(TEXT, true)), ("textSize", Int(16))]);
                Some(("text", ""))
            }
            "FADER" => {
                props.extend([("bar", Bool(true)), ("barDisplay", Int(0)), ("cursor", Bool(true)), ("cursorDisplay", Int(0))]);
                props.extend([("grid", Bool(false)), ("gridColor", Color(PANEL, true)), ("gridSteps", Int(10))]);
                props.extend([("response", Int(0)), ("responseFactor", Int(100))]);
                Some(("x", "0"))
            }
            "PAGER" => {
                props.extend([("tabLabels", Bool(true)), ("tabbar", Bool(true)), ("tabbarDoubleTap", Bool(false)), ("tabbarSize", Int(TABS))]);
                props.extend([("textSizeOff", Int(14)), ("textSizeOn", Int(14))]);
                Some(("page", "0"))
            }
            _ => None,
        };
        Node { kind, props, value, osc: None, children: Vec::new() }
    }

    fn with(mut self, props: impl IntoIterator<Item = (&'static str, Prop)>) -> Node {
        for (key, p) in props {
            self.props.retain(|x| x.0 != key);
            self.props.push((key, p));
        }
        self
    }

    fn says(mut self, addr: &str, var: &'static str, kind: &'static str, send: bool, receive: bool) -> Node {
        self.osc = Some(Osc { addr: addr.into(), var, kind, send, receive });
        self
    }

    fn holding(mut self, children: Vec<Node>) -> Node {
        self.children = children;
        self
    }
}

/// Height of the pager's tabs.
const TABS: i32 = 40;

fn dim(c: Color) -> Color {
    c.map(|x| x / 4)
}

/// Text that stands there, or comes from `addr`.
fn label(name: &str, frame: Rect, size: i32, from: Option<&str>) -> Node {
    let mut n = Node::new("LABEL", name, frame, BACK).with([
        ("background", Prop::Bool(false)),
        ("outline", Prop::Bool(false)),
        ("interactive", Prop::Bool(false)),
        ("grabFocus", Prop::Bool(false)),
        ("textSize", Prop::Int(size)),
    ]);
    match from {
        Some(addr) => n.says(addr, "text", "STRING", false, true),
        None => {
            n.value = None;
            n
        }
    }
}

/// A button: what shows its state, its name, and over them, seen through,
/// what is pressed. One node for all would go dark as the finger leaves:
/// its own 0 comes after the program's 1.
fn button(out: &mut Vec<Node>, frame: Rect, text: &str, addr: &str, color: Color, lamp: bool) {
    let back = Node::new("BUTTON", &format!("{addr} lamp"), frame, if lamp { color } else { dim(color) });
    let back = back.with([("interactive", Prop::Bool(false)), ("grabFocus", Prop::Bool(false))]);
    out.push(if lamp { back.says(addr, "x", "FLOAT", false, true) } else { back });
    out.push(label(text, frame, 18, None));
    let press = Node::new("BUTTON", addr, frame, color).with([("background", Prop::Bool(false)), ("outline", Prop::Bool(false))]);
    out.push(press.says(addr, "x", "FLOAT", true, false));
}

/// A fader with its name above it; `lying`: from left to right.
fn fader(out: &mut Vec<Node>, [x, y, w, h]: Rect, text: &str, addr: &str, color: Color, lying: bool) {
    out.push(label(text, [x, y, w, 20], 13, None));
    let f = Node::new("FADER", addr, [x, y + 22, w, h - 22], color).with([("orientation", Prop::Int(lying as i32))]);
    out.push(f.says(addr, "x", "FLOAT", true, true));
}

/// `n` places side by side across `w`.
fn row(x: i32, y: i32, w: i32, h: i32, n: i32) -> impl Iterator<Item = Rect> {
    let each = (w - (n - 1) * GAP) / n;
    (0..n).map(move |i| [x + i * (each + GAP), y, each, h])
}

/// Everything of one deck but its mixer channel, from (`x`, 0) down,
/// `w` wide and about 720 high.
fn deck(out: &mut Vec<Node>, d: usize, x: i32, w: i32) {
    let p = format!("/dj/{}", super::osc::deck_name(d));
    let own = DECKS[d];
    out.push(label("title", [x, 8, w, 36], 18, Some(&format!("{p}/title"))));
    let mut halves = row(x, 48, w, 56, 2);
    out.extend(["bpm_text", "time_text"].into_iter().zip(&mut halves).map(|(what, r)| label(what, r, 34, Some(&format!("{p}/{what}")))));
    // Top, height, and what is side by side there: its name, action, colour
    // and whether it shows a state.
    type Row<'a> = (i32, i32, &'a [(&'a str, &'a str, Color, bool)]);
    let rows: [Row; 7] = [
        (112, 110, &[("CUE", "cue", DECKS[1], true), ("PLAY", "play", GREEN, true)]),
        (230, 64, &[("SYNC", "sync", DECKS[0], true), ("PFL", "pfl", YELLOW, true)]),
        (302, 88, &[("1", "hotcue/1", own, true), ("2", "hotcue/2", own, true), ("3", "hotcue/3", own, true), ("4", "hotcue/4", own, true)]),
        (398, 88, &[("5", "hotcue/5", own, true), ("6", "hotcue/6", own, true), ("7", "hotcue/7", own, true), ("8", "hotcue/8", own, true)]),
        (494, 72, &[("½", "loop_halve", GREEN, true), ("Луп 4", "loop/4", GREEN, true), ("×2", "loop_double", GREEN, true), ("Выход", "loop_exit", GREEN, true)]),
        (574, 72, &[("−4 доли", "jump/-4", own, false), ("+4 доли", "jump/4", own, false)]),
        (654, 64, &[("Темп 0", "tempo/0", own, true)]),
    ];
    for (y, h, buttons) in rows {
        for ((text, action, color, lamp), r) in buttons.iter().zip(row(x, y, w, h, buttons.len() as i32)) {
            button(out, r, text, &format!("{p}/{action}"), *color, *lamp);
        }
    }
}

/// The mixer of decks A and B, from (`x`, 0) down, `w` wide and about 750
/// high.
fn mixer(out: &mut Vec<Node>, x: i32, w: i32) {
    for (d, side) in row(x, 8, w, 0, 2).enumerate() {
        let p = format!("/dj/{}", super::osc::deck_name(d));
        let rows = [
            (8, [("Гейн", "gain"), ("Фильтр", "filter"), ("Громк.", "volume")]),
            (284, [("Низ", "eq_low"), ("Серед.", "eq_mid"), ("Верх", "eq_high")]),
        ];
        for (y, faders) in rows {
            for ((text, action), r) in faders.into_iter().zip(row(side[0], y, side[2], 268, 3)) {
                fader(out, r, text, &format!("{p}/{action}"), DECKS[d], false);
            }
        }
    }
    fader(out, [x, 562, w, 90], "A — кроссфейдер — B", "/dj/mix/crossfader", TEXT, true);
    fader(out, [x, 662, w, 82], "Громкость мастера", "/dj/mix/master_volume", TEXT, true);
}

fn tree(layout: Layout) -> Node {
    let root = |w, h| Node::new("GROUP", "DJ Mode", [0, 0, w, h], BACK);
    match layout {
        Layout::Phone => {
            let (w, h) = (400, 800);
            let page = |name: &str, color: Color, fill: &dyn Fn(&mut Vec<Node>)| {
                let mut on = Vec::new();
                fill(&mut on);
                let tab = [
                    ("tabLabel", Prop::Text(name.into())),
                    ("tabColorOff", Prop::Color(dim(color), true)),
                    ("tabColorOn", Prop::Color(color, true)),
                    ("textColorOff", Prop::Color(TEXT, true)),
                    ("textColorOn", Prop::Color(BACK, true)),
                ];
                Node::new("GROUP", name, [0, TABS, w, h - TABS], BACK).with(tab).holding(on)
            };
            let pages = vec![
                page("A", DECKS[0], &|on| deck(on, 0, GAP, w - 2 * GAP)),
                page("B", DECKS[1], &|on| deck(on, 1, GAP, w - 2 * GAP)),
                page("Микс", TEXT, &|on| mixer(on, GAP, w - 2 * GAP)),
            ];
            root(w, h).holding(vec![Node::new("PAGER", "pager", [0, 0, w, h], BACK).holding(pages)])
        }
        Layout::Tablet => {
            let mut on = Vec::new();
            deck(&mut on, 0, 8, 328);
            mixer(&mut on, 344, 336);
            deck(&mut on, 1, 688, 328);
            root(1024, 768).holding(on)
        }
    }
}

// ----------------------------------------------------------------- XML --

fn cdata(out: &mut String, tag: &str, text: &str) {
    let _ = write!(out, "<{tag}><![CDATA[{}]]></{tag}>", text.replace("]]>", ""));
}

fn flag(on: bool) -> u8 {
    on as u8
}

/// One value of a message, taken from the node or as it stands.
fn partial(out: &mut String, kind: &str, conversion: &str, value: &str) {
    let _ = write!(out, "<partial><type>{kind}</type><conversion>{conversion}</conversion>");
    cdata(out, "value", value);
    out.push_str("<scaleMin>0</scaleMin><scaleMax>1</scaleMax></partial>");
}

/// `id` counts the nodes: the same layout is the same file every time.
fn write_node(out: &mut String, n: &Node, id: &mut u32) {
    *id += 1;
    let _ = write!(out, "<node ID='{id:08x}-646a-4d6f-8465-{id:012x}' type='{}'><properties>", n.kind);
    let mut props: Vec<_> = n.props.iter().collect();
    props.sort_by_key(|p| p.0);
    for (key, p) in props {
        let kind = match p {
            Prop::Bool(_) => 'b',
            Prop::Int(_) => 'i',
            Prop::Float(_) => 'f',
            Prop::Text(_) => 's',
            Prop::Color(..) => 'c',
            Prop::Rect(_) => 'r',
        };
        let _ = write!(out, "<property type='{kind}'>");
        cdata(out, "key", key);
        let _ = match p {
            Prop::Bool(on) => write!(out, "<value>{}</value>", flag(*on)),
            Prop::Int(i) | Prop::Float(i) => write!(out, "<value>{i}</value>"),
            Prop::Text(s) => {
                cdata(out, "value", s);
                Ok(())
            }
            Prop::Color(c, seen) => {
                let [r, g, b] = c.map(|x| x as f32 / 255.0);
                write!(out, "<value><r>{r:.4}</r><g>{g:.4}</g><b>{b:.4}</b><a>{}</a></value>", flag(*seen))
            }
            Prop::Rect([x, y, w, h]) => write!(out, "<value><x>{x}</x><y>{y}</y><w>{w}</w><h>{h}</h></value>"),
        };
        out.push_str("</property>");
    }
    out.push_str("</properties><values>");
    for (key, first) in n.value.into_iter().chain([("touch", "false")]) {
        out.push_str("<value>");
        cdata(out, "key", key);
        out.push_str("<locked>0</locked><lockedDefaultCurrent>0</lockedDefaultCurrent>");
        cdata(out, "default", first);
        out.push_str("<defaultPull>0</defaultPull></value>");
    }
    out.push_str("</values>");
    if let Some(o) = &n.osc {
        let _ = write!(
            out,
            "<messages><osc><enabled>1</enabled><send>{}</send><receive>{}</receive><feedback>0</feedback><noDuplicates>0</noDuplicates><connections>1111111111</connections><triggers><trigger>",
            flag(o.send),
            flag(o.receive)
        );
        cdata(out, "var", o.var);
        out.push_str("<condition>ANY</condition></trigger></triggers><path>");
        partial(out, "CONSTANT", "STRING", &o.addr);
        out.push_str("</path><arguments>");
        partial(out, "VALUE", o.kind, o.var);
        out.push_str("</arguments></osc></messages>");
    }
    if !n.children.is_empty() {
        out.push_str("<children>");
        for c in &n.children {
            write_node(out, c, id);
        }
        out.push_str("</children>");
    }
    out.push_str("</node>");
}

fn xml(layout: Layout) -> String {
    let mut out = String::from("<?xml version='1.0' encoding='UTF-8'?><lexml version='5'>");
    write_node(&mut out, &tree(layout), &mut 0);
    out.push_str("</lexml>");
    out
}

/// The layout as a `.tosc` file.
pub fn file(layout: Layout) -> io::Result<Vec<u8>> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(xml(layout).as_bytes())?;
    z.finish()
}

/// The addresses the layouts show state on: buttons' lights and faders.
/// (The names and times go out anyway.)
pub fn addresses() -> Vec<String> {
    fn walk(n: &Node, out: &mut Vec<String>) {
        if let Some(o) = n.osc.as_ref().filter(|o| o.receive && o.kind == "FLOAT") {
            if !out.contains(&o.addr) {
                out.push(o.addr.clone());
            }
        }
        n.children.iter().for_each(|c| walk(c, out));
    }
    let mut out = Vec::new();
    for l in [Layout::Phone, Layout::Tablet] {
        walk(&tree(l), &mut out);
    }
    out
}

/// `path` with extension `ext`, unless it has it.
pub fn named(path: &Path, ext: &str) -> PathBuf {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
        return path.into();
    }
    let mut p = path.as_os_str().to_owned();
    p.push(".");
    p.push(ext);
    p.into()
}

#[tauri::command]
pub fn osc_layout_save(kind: Layout, path: String) -> Result<(), String> {
    file(kind).and_then(|b| std::fs::write(named(Path::new(&path), "tosc"), b)).map_err(|e| format!("Не удалось сохранить: {e}"))
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::io::Read;

    use quick_xml::events::Event;
    use rosc::OscType;

    use super::super::osc;
    use super::*;

    /// An element: its name, attributes, text and what is in it.
    #[derive(Debug, Default)]
    struct El {
        name: String,
        attrs: HashMap<String, String>,
        text: String,
        inner: Vec<El>,
    }

    impl El {
        fn get(&self, name: &str) -> &El {
            self.inner.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no <{name}> in <{}>", self.name))
        }

        fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a El> {
            self.inner.iter().filter(move |e| e.name == name)
        }

        fn num(&self, name: &str) -> i32 {
            self.get(name).text.parse().unwrap()
        }

        /// A node's property.
        fn prop(&self, key: &str) -> &El {
            let p = self.get("properties").all("property").find(|p| p.get("key").text == key);
            p.unwrap_or_else(|| panic!("no {key}")).get("value")
        }

        fn frame(&self) -> Rect {
            let f = self.prop("frame");
            ["x", "y", "w", "h"].map(|k| f.num(k))
        }

        /// All nodes with where they are on the page.
        fn nodes<'a>(&'a self, at: (i32, i32), out: &mut Vec<(&'a El, Rect)>) {
            let [x, y, w, h] = self.frame();
            let at = (at.0 + x, at.1 + y);
            out.push((self, [at.0, at.1, w, h]));
            for c in self.all("children").flat_map(|c| c.all("node")) {
                c.nodes(at, out);
            }
        }

        /// The address, and whether it sends and receives.
        fn osc(&self) -> Option<(&str, bool, bool)> {
            let o = self.all("messages").next()?.get("osc");
            Some((&o.get("path").get("partial").get("value").text, o.num("send") == 1, o.num("receive") == 1))
        }
    }

    fn parse(xml: &str) -> El {
        let mut r = quick_xml::Reader::from_str(xml);
        let mut open = vec![El::default()];
        loop {
            match r.read_event().unwrap() {
                Event::Start(e) => {
                    let attrs = e.attributes().map(|a| a.unwrap()).map(|a| (a.key.as_ref().to_string(), a.value.to_string())).collect();
                    open.push(El { name: e.name().as_ref().to_string(), attrs, ..El::default() });
                }
                Event::End(_) => {
                    let e = open.pop().unwrap();
                    open.last_mut().unwrap().inner.push(e);
                }
                Event::Text(t) => open.last_mut().unwrap().text.push_str(&t),
                Event::CData(t) => open.last_mut().unwrap().text.push_str(&t),
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(open.len(), 1, "every element is closed");
        open.pop().unwrap().inner.pop().unwrap()
    }

    /// The layout as another program would read the file.
    fn read(layout: Layout) -> El {
        let mut xml = String::new();
        flate2::read::ZlibDecoder::new(&file(layout).unwrap()[..]).read_to_string(&mut xml).unwrap();
        assert!(xml.starts_with("<?xml version='1.0' encoding='UTF-8'?><lexml version='5'><node ID='"));
        parse(&xml)
    }

    const BOTH: [Layout; 2] = [Layout::Phone, Layout::Tablet];

    #[test]
    fn the_file_is_well_made() {
        for l in BOTH {
            assert_eq!(file(l).unwrap(), file(l).unwrap(), "the same file every time");
            assert_eq!(file(l).unwrap()[0], 0x78, "a zlib stream");
            let doc = read(l);
            assert_eq!((doc.name.as_str(), doc.inner.len()), ("lexml", 1));
            let mut nodes = Vec::new();
            doc.get("node").nodes((0, 0), &mut nodes);
            let page = nodes[0].1;
            assert_eq!(page, if l == Layout::Phone { [0, 0, 400, 800] } else { [0, 0, 1024, 768] });
            let mut ids = HashSet::new();
            for (n, [x, y, w, h]) in &nodes {
                assert!(ids.insert(&n.attrs["ID"]) && n.attrs["ID"].len() == 36, "{l:?}: {}", n.attrs["ID"]);
                let what = &n.prop("name").text;
                assert!(*x >= 0 && *y >= 0 && x + w <= page[2] && y + h <= page[3] && *w >= 40 && *h >= 20, "{l:?} {what}: {:?}", n.frame());
                let keys: Vec<_> = n.get("properties").all("property").map(|p| &p.get("key").text).collect();
                assert!(keys.is_sorted() && keys.iter().collect::<HashSet<_>>().len() == keys.len(), "{what}: {keys:?}");
                for p in n.get("properties").all("property") {
                    let inside: Vec<_> = p.get("value").inner.iter().map(|e| e.name.as_str()).collect();
                    let want: &[&str] = match p.attrs["type"].as_str() {
                        "c" => &["r", "g", "b", "a"],
                        "r" => &["x", "y", "w", "h"],
                        "b" | "i" | "f" | "s" => &[],
                        other => panic!("type {other}"),
                    };
                    assert_eq!(inside, want, "{what}");
                }
                // Neither may be there with nothing in it.
                assert!(n.all("children").chain(n.all("messages")).all(|e| !e.inner.is_empty()), "{what}");
                let values: Vec<_> = n.get("values").all("value").map(|v| v.get("key").text.as_str()).collect();
                assert!(values.contains(&"touch"), "{what}");
                if let Some(o) = n.all("messages").next() {
                    let var = &o.get("osc").get("triggers").get("trigger").get("var").text;
                    assert!(values.contains(&var.as_str()) && *var == o.get("osc").get("arguments").get("partial").get("value").text, "{what}");
                }
            }
        }
    }

    #[test]
    fn every_address_does_something() {
        let info: HashSet<String> = osc::info_messages(&vec![osc::DeckInfo::default(); 2]).into_iter().map(|m| m.0).collect();
        let lit = addresses();
        for l in BOTH {
            let doc = read(l);
            let mut nodes = Vec::new();
            doc.get("node").nodes((0, 0), &mut nodes);
            let (mut sent, mut shown) = (HashSet::new(), HashSet::new());
            for (n, _) in &nodes {
                let Some((addr, send, receive)) = n.osc() else { continue };
                assert!(send || receive, "{addr}");
                if send {
                    let cmd = osc::command(addr, &[OscType::Float(1.0)]).unwrap_or_else(|| panic!("{addr} is not known"));
                    let fader = n.attrs["type"] == "FADER";
                    assert_eq!(matches!(cmd.act, osc::Act::Input(_)), fader, "{addr}: a level from a fader, a press from a button");
                    assert!(sent.insert(addr.to_string()), "{addr} twice");
                }
                if receive {
                    assert!(info.contains(addr) || lit.iter().any(|a| a == addr), "{addr}: nothing comes there");
                    assert_eq!(info.contains(addr), n.attrs["type"] == "LABEL", "{addr}");
                    assert!(shown.insert(addr.to_string()), "{addr} twice");
                }
            }
            for a in ["/dj/a/play", "/dj/b/hotcue/8", "/dj/a/loop/4", "/dj/b/jump/-4", "/dj/a/tempo/0", "/dj/b/volume", "/dj/mix/crossfader"] {
                assert!(sent.contains(a), "{l:?}: no {a}");
            }
            for a in ["/dj/a/title", "/dj/b/bpm_text", "/dj/a/time_text", "/dj/b/pfl", "/dj/mix/master_volume"] {
                assert!(shown.contains(a), "{l:?}: no {a}");
            }
        }
        for a in &lit {
            assert!(osc::command(a, &[]).is_some_and(|c| c.feedback.is_some()), "{a} has no state");
        }
        assert!(lit.len() < 100 && lit.iter().collect::<HashSet<_>>().len() == lit.len());
    }

    /// A press must reach the button, and its light must not go out with
    /// the finger.
    #[test]
    fn buttons_are_a_lamp_a_name_and_a_press() {
        for l in BOTH {
            let doc = read(l);
            let mut nodes = Vec::new();
            doc.get("node").nodes((0, 0), &mut nodes);
            let pages = if l == Layout::Phone { 3 } else { 1 };
            let touched: Vec<_> = nodes.iter().enumerate().filter(|(_, (n, _))| n.osc().is_some_and(|o| o.1)).collect();
            assert!(touched.len() > 40);
            for (i, (n, at)) in &touched {
                if n.attrs["type"] != "BUTTON" {
                    continue;
                }
                let (lamp, name) = (&nodes[i - 2], &nodes[i - 1]);
                assert_eq!((lamp.1, name.1, name.0.attrs["type"].as_str()), (*at, *at, "LABEL"));
                assert_eq!((lamp.0.prop("interactive").text.as_str(), name.0.prop("interactive").text.as_str()), ("0", "0"));
                assert_eq!((n.prop("background").text.as_str(), n.osc().unwrap().2), ("0", false));
                if let Some((addr, send, _)) = lamp.0.osc() {
                    assert!(addr == n.osc().unwrap().0 && !send);
                }
            }
            // On one page nothing to press lies over another.
            for (k, (_, (a, [x, y, w, h]))) in touched.iter().enumerate() {
                for (_, (b, [x2, y2, w2, h2])) in &touched[k + 1..] {
                    let over = x < &(x2 + w2) && x2 < &(x + w) && y < &(y2 + h2) && y2 < &(y + h);
                    let page = |n: &El| n.osc().map(|o| if n.attrs["type"] == "FADER" { "mix" } else { &o.0[..5] }.to_string());
                    assert!(!over || (pages > 1 && page(a) != page(b)), "{l:?}: {:?} over {:?}", a.osc(), b.osc());
                }
            }
        }
    }

    #[test]
    fn the_file_is_named_as_one() {
        assert_eq!(named(Path::new("/x/DJ Mode 1.0"), "tosc"), Path::new("/x/DJ Mode 1.0.tosc"));
        assert_eq!(named(Path::new("/x/a.TOSC"), "tosc"), Path::new("/x/a.TOSC"));
        assert_eq!(serde_json::from_str::<Layout>("\"tablet\"").unwrap(), Layout::Tablet);
    }
}
