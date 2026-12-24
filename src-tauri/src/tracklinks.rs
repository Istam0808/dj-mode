//! Links between tracks: "after this one, that one goes well", as the DJ
//! said. They come first in the picks (see `suggest`), and here is what to
//! show of them for a track, with what played near it in past sets.
//! (`link` is another thing: a track by its web address.)

use std::collections::HashSet;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{check_deck, letter, CmdResult};
use crate::db::Db;
use crate::library::{now, LibraryTrack};
use crate::{lists, AppState, DeckSlot};

/// "Near" is this many plays before or after.
const REACH: usize = 5;
/// Tracks that played near, shown at most.
const MAX_NEAR: usize = 8;

const ITSELF: &str = "Нельзя связать трек с самим собой";

/// What the DJ linked to a track, and what played near it. Only what the
/// library has: links of files that are gone stay in the database.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackLinks {
    /// They go well after it.
    direct: Vec<LibraryTrack>,
    /// It goes well after them.
    backward: Vec<LibraryTrack>,
    /// Not linked, but played up to [`REACH`] tracks before or after it in
    /// past sets, most often first.
    near: Vec<Near>,
}

#[derive(Serialize)]
pub struct Near {
    track: LibraryTrack,
    times: u32,
}

fn links_view(db: &Db, path: &str) -> TrackLinks {
    let (direct, backward) = db.links_of(path);
    let linked: HashSet<&String> = direct.iter().chain(&backward).collect();
    let near = db.played_near(path, REACH).into_iter().filter(|(p, _)| !linked.contains(p));
    let near = near.filter_map(|(p, times)| Some(Near { track: db.track(&p)?, times })).take(MAX_NEAR).collect();
    let known = |paths: &[String]| paths.iter().filter_map(|p| db.track(p)).collect();
    TrackLinks { direct: known(&direct), backward: known(&backward), near }
}

/// The links changed: the picks and the menus look again.
fn tell(app: &AppHandle) {
    let _ = app.emit("track-links", ());
}

#[tauri::command(async)]
pub fn track_links(state: State<AppState>, path: String) -> TrackLinks {
    links_view(&state.db, &path)
}

/// `to` go well after `from`. A track among them that is `from` itself is
/// left out. Returns how many links are new.
#[tauri::command(async)]
pub fn track_link(app: AppHandle, state: State<AppState>, from: String, to: Vec<String>) -> CmdResult<usize> {
    let to = others(&from, to)?;
    // (A file dropped on a deck may be new to the library.)
    let all: Vec<String> = std::iter::once(&from).chain(&to).cloned().collect();
    lists::add_known(&app, &state, &all);
    let n = state.db.link_tracks(&from, &to, now());
    if n > 0 {
        tell(&app);
    }
    Ok(n)
}

fn others(from: &str, mut to: Vec<String>) -> CmdResult<Vec<String>> {
    let asked = !to.is_empty();
    to.retain(|p| p != from);
    if asked && to.is_empty() {
        return Err(ITSELF.into());
    }
    Ok(to)
}

/// Forget the link, whichever way it points.
#[tauri::command(async)]
pub fn track_unlink(app: AppHandle, state: State<AppState>, a: String, b: String) -> bool {
    let gone = state.db.unlink_tracks(&a, &b);
    if gone {
        tell(&app);
    }
    gone
}

// ---------------------------------------------------------- for scripts --

struct OnDeck {
    path: String,
    title: String,
}

fn on_deck(decks: &[DeckSlot], deck: usize) -> CmdResult<OnDeck> {
    let slot = &decks[deck];
    let m = slot.meta.as_ref().ok_or_else(|| format!("На деке {} нет трека", letter(deck)))?;
    if slot.sample.is_some() {
        return Err(format!("На деке {} файл банка для скретча: связать можно только треки", letter(deck)));
    }
    Ok(OnDeck { path: m.path.clone(), title: m.title.clone() })
}

/// The tracks of two decks, from the first to the second.
fn pair(decks: &[DeckSlot], from: usize, to: usize) -> CmdResult<(OnDeck, OnDeck)> {
    let (a, b) = (on_deck(decks, from)?, on_deck(decks, to)?);
    if a.path == b.path {
        return Err(ITSELF.into());
    }
    Ok((a, b))
}

fn linked(db: &Db, a: &OnDeck, b: &OnDeck) -> bool {
    let (direct, backward) = db.links_of(&a.path);
    direct.contains(&b.path) || backward.contains(&b.path)
}

/// Link two tracks or forget it: what to say, and whether it changed
/// anything.
fn set(db: &Db, a: &OnDeck, b: &OnDeck, on: bool, when: u64) -> (String, bool) {
    if !on {
        let gone = db.unlink_tracks(&a.path, &b.path);
        return (if gone { "Связь убрана" } else { "Эти треки не связаны" }.into(), gone);
    }
    let new = db.link_tracks(&a.path, std::slice::from_ref(&b.path), when) > 0;
    (if new { format!("Связано: «{}» → «{}»", a.title, b.title) } else { "Уже связаны".into() }, new)
}

/// For scripts: the track of deck `to` goes well after that of `from`.
/// `on` None: link them, or forget it if they are. The text to show.
pub(crate) fn link_decks(app: &AppHandle, from: usize, to: usize, on: Option<bool>) -> Result<String, String> {
    check_deck(from)?;
    check_deck(to)?;
    let st = app.state::<AppState>();
    let (a, b) = pair(&st.decks.lock().unwrap(), from, to)?;
    let on = on.unwrap_or_else(|| !linked(&st.db, &a, &b));
    if on {
        lists::add_known(app, &st, &[a.path.clone(), b.path.clone()]);
    }
    let (text, changed) = set(&st.db, &a, &b, on, now());
    if changed {
        tell(app);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{memory, track};
    use dj_engine::meta::TrackMeta;

    #[test]
    fn what_is_shown_of_a_track() {
        let db = memory();
        let names: Vec<String> = (0..12).map(|i| format!("/m/{i}.mp3")).collect();
        let p = |i: usize| names[i].clone();
        // Track 11 was deleted; 0 is asked about.
        db.merge_folder("/m", &names[..11].iter().map(|n| track(n, "/m")).collect::<Vec<_>>());
        db.link_tracks(&p(0), &[p(1), p(11)], 10);
        db.link_tracks(&p(2), &[p(0)], 20);
        let set = [1, 3, 11, 4, 5, 0, 6, 7, 8, 9, 10];
        for (i, n) in set.iter().enumerate() {
            db.log_play(&p(*n), 1_800_000_000 + i as u64 * 200, 0);
        }
        db.log_play(&p(5), 1_800_100_000, 0);
        db.log_play(&p(0), 1_800_100_200, 0);

        let v = links_view(&db, &p(0));
        let paths = |v: &[LibraryTrack]| v.iter().map(|t| t.path.clone()).collect::<Vec<_>>();
        assert_eq!((paths(&v.direct), paths(&v.backward)), (vec![p(1)], vec![p(2)]), "the file that is gone is not shown");
        let near: Vec<(String, u32)> = v.near.iter().map(|n| (n.track.path.clone(), n.times)).collect();
        // Neither what is linked nor what is gone; the latest first.
        assert_eq!(near, [(p(5), 2), (p(10), 1), (p(9), 1), (p(8), 1), (p(7), 1), (p(6), 1), (p(4), 1), (p(3), 1)]);
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!((&json["near"][0]["times"], &json["near"][0]["track"]["path"]), (&2.into(), &p(5).into()));
        assert_eq!(json["direct"][0]["title"], "Title /m/1.mp3");

        // No more than fits.
        let more: Vec<String> = (0..10).map(|i| format!("/n/{i}.mp3")).collect();
        db.merge_folder("/n", &more.iter().map(|n| track(n, "/n")).collect::<Vec<_>>());
        for (k, n) in more[..5].iter().chain([&p(3)]).chain(&more[5..]).enumerate() {
            db.log_play(n, 1_800_200_000 + k as u64 * 200, 0);
        }
        assert_eq!(links_view(&db, &p(3)).near.len(), MAX_NEAR);
        let none = links_view(&db, "/none");
        assert!(none.direct.is_empty() && none.backward.is_empty() && none.near.is_empty());
    }

    #[test]
    fn a_track_is_not_linked_to_itself() {
        let v = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(others("/a", v(&["/a"])).unwrap_err(), "Нельзя связать трек с самим собой");
        assert_eq!(others("/a", v(&["/b", "/a", "/c"])).unwrap(), ["/b", "/c"], "left out of a selection");
        assert!(others("/a", vec![]).unwrap().is_empty());
    }

    #[test]
    fn scripts_link_the_tracks_of_two_decks() {
        let slot = |path: &str, title: &str| DeckSlot { meta: Some(TrackMeta { path: path.into(), title: title.into(), ..TrackMeta::default() }), ..DeckSlot::default() };
        let sample = DeckSlot { sample: Some((0, 1)), ..slot("/s", "Ahh") };
        let decks = [slot("/a", "Harbour"), slot("/b", "Tides"), DeckSlot::default(), sample];
        let why = |from, to| pair(&decks, from, to).err().unwrap();
        assert_eq!((why(0, 2), why(2, 0)), ("На деке C нет трека".into(), "На деке C нет трека".into()));
        assert!(why(3, 0).starts_with("На деке D файл банка для скретча"));
        assert_eq!(why(1, 1), ITSELF);

        let db = memory();
        let (a, b) = pair(&decks, 0, 1).unwrap();
        assert!(!linked(&db, &a, &b));
        assert_eq!(set(&db, &a, &b, true, 1), ("Связано: «Harbour» → «Tides»".into(), true));
        assert_eq!(set(&db, &a, &b, true, 2), ("Уже связаны".into(), false));
        assert_eq!(db.links_of("/a").0, ["/b"]);
        // Seen from either end, and forgotten from either.
        assert!(linked(&db, &a, &b) && linked(&db, &b, &a));
        assert_eq!(set(&db, &b, &a, false, 3), ("Связь убрана".into(), true));
        assert_eq!(set(&db, &a, &b, false, 4), ("Эти треки не связаны".into(), false));
    }
}
