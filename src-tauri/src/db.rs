//! The library database (library.db, SQLite, in the app data folder):
//! folders and tracks, and what the DJ adds to them. One connection, used
//! from any thread behind a mutex; every change is its own small write, so
//! analysing a track does not rewrite the whole library.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::Serialize;

use crate::library::{self, Library, LibraryTrack};
use crate::suggest::Sound;

pub const FILE: &str = "library.db";

/// Schema changes, in order. `PRAGMA user_version` counts those applied.
const MIGRATIONS: &[&str] = &[
    // 1: folders and tracks.
    "CREATE TABLE folders (
        path TEXT PRIMARY KEY,
        pos  INTEGER NOT NULL
    );
    CREATE TABLE tracks (
        path        TEXT PRIMARY KEY,
        title       TEXT NOT NULL DEFAULT '',
        artist      TEXT NOT NULL DEFAULT '',
        album       TEXT NOT NULL DEFAULT '',
        genre       TEXT NOT NULL DEFAULT '',
        year        INTEGER,
        duration    REAL NOT NULL DEFAULT 0,
        bpm         REAL,
        key         TEXT,
        camelot     TEXT,
        folder      TEXT NOT NULL DEFAULT '',
        added       INTEGER NOT NULL DEFAULT 0,
        analyzed    INTEGER NOT NULL DEFAULT 0,
        rating      INTEGER NOT NULL DEFAULT 0,
        color       TEXT,
        comment     TEXT NOT NULL DEFAULT '',
        plays       INTEGER NOT NULL DEFAULT 0,
        last_played INTEGER
    );
    CREATE INDEX tracks_folder ON tracks(folder);",
    // 2: playlists (and the Sidelist), play history.
    "CREATE TABLE lists (
        id      INTEGER PRIMARY KEY,
        name    TEXT NOT NULL,
        kind    TEXT NOT NULL DEFAULT 'playlist',
        rule    TEXT,
        pos     INTEGER NOT NULL DEFAULT 0,
        created INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE list_items (
        list INTEGER NOT NULL REFERENCES lists(id) ON DELETE CASCADE,
        pos  INTEGER NOT NULL,
        path TEXT NOT NULL
    );
    CREATE INDEX list_items_list ON list_items(list, pos);
    CREATE INDEX list_items_path ON list_items(path);
    CREATE TABLE history (
        id     INTEGER PRIMARY KEY,
        path   TEXT NOT NULL,
        played INTEGER NOT NULL,
        deck   INTEGER
    );
    CREATE INDEX history_played ON history(played);
    INSERT INTO lists (name, kind, pos) VALUES ('Sidelist', 'sidelist', 0);",
    // 3: the Automix queue.
    "INSERT INTO lists (name, kind, pos) VALUES ('Automix', 'automix', 0);",
    // 4: the karaoke singers' queue, and who sang what.
    "CREATE TABLE karaoke (
        id     INTEGER PRIMARY KEY,
        pos    INTEGER NOT NULL,
        singer TEXT NOT NULL DEFAULT '',
        path   TEXT NOT NULL,
        key    INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE karaoke_sung (
        id     INTEGER PRIMARY KEY,
        singer TEXT NOT NULL,
        path   TEXT NOT NULL,
        at     INTEGER NOT NULL
    );
    CREATE INDEX karaoke_sung_at ON karaoke_sung(at);",
    // 5: how each track sounds, for transition picks.
    "CREATE TABLE sound (
        path    TEXT PRIMARY KEY,
        energy  REAL NOT NULL,
        low     REAL NOT NULL,
        mid     REAL NOT NULL,
        high    REAL NOT NULL,
        density REAL NOT NULL
    );",
    // 6: tracks the DJ linked: `b` goes well after `a`.
    "CREATE TABLE track_links (
        a     TEXT NOT NULL,
        b     TEXT NOT NULL,
        added INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (a, b)
    ) WITHOUT ROWID;
    CREATE INDEX track_links_b ON track_links(b);",
];

/// Plays further apart than this (seconds) are not of one mix.
const SET_GAP: i64 = 1800;

/// The longest singer's name kept.
pub const SINGER_CHARS: usize = 40;
/// How far a karaoke song's key can be moved, in semitones either way.
pub const KARAOKE_KEY: i32 = 6;

/// A song waiting in the karaoke queue, and who sings it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KaraokeEntry {
    pub id: i64,
    pub singer: String,
    pub path: String,
    /// Semitones up or down for the singer.
    pub key: i32,
    /// The song's title and artist: from the library, else from the file
    /// name.
    pub title: String,
    pub artist: String,
}

/// A song sung.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KaraokeSung {
    pub singer: String,
    pub path: String,
    /// Unix seconds.
    pub at: u64,
}

/// A singer's name as kept: spaces collapsed, not too long.
pub fn singer_name(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(SINGER_CHARS).collect()
}

/// A playlist as the sidebar shows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListView {
    pub id: i64,
    pub name: String,
    /// "sidelist", "automix", "playlist" or "filter".
    pub kind: String,
    pub count: u32,
    /// A filter's rule (JSON, read by the browser).
    pub rule: Option<String>,
}

/// One play: the file and when it came in (Unix seconds).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Play {
    pub path: String,
    pub played: u64,
}

/// A day with plays ("2026-12-16", local time) and how many.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDay {
    pub day: String,
    pub count: u32,
}

const COLUMNS: &str = "path, title, artist, album, genre, year, duration, bpm, key, camelot, folder, added, \
                       analyzed, rating, color, comment, plays, last_played";

fn track_from(r: &Row) -> rusqlite::Result<LibraryTrack> {
    Ok(LibraryTrack {
        path: r.get(0)?,
        title: r.get(1)?,
        artist: r.get(2)?,
        album: r.get(3)?,
        genre: r.get(4)?,
        year: r.get(5)?,
        duration: r.get(6)?,
        bpm: r.get(7)?,
        key: r.get(8)?,
        camelot: r.get(9)?,
        folder: r.get(10)?,
        added: r.get(11)?,
        analyzed: r.get(12)?,
        rating: r.get(13)?,
        color: r.get(14)?,
        comment: r.get(15)?,
        plays: r.get(16)?,
        last_played: r.get(17)?,
    })
}

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    /// Open (or create) the database in `dir`, bringing over the library of
    /// older versions the first time. If the file cannot be opened the
    /// library still works for this run, in memory.
    pub fn open(dir: &Path) -> Db {
        let path = dir.join(FILE);
        let fresh = !path.exists();
        let db = match Db::open_at(&path) {
            Ok(db) => db,
            Err(e) => {
                log::error!("could not open the library database {}: {e}", path.display());
                Db::open_at(Path::new(":memory:")).expect("in-memory database")
            }
        };
        if fresh {
            if let Some(old) = library::load_old(dir) {
                db.import(&old);
                let kept = dir.join(format!("{}.bak", library::OLD_FILE));
                if let Err(e) = std::fs::rename(dir.join(library::OLD_FILE), &kept) {
                    log::warn!("could not set the old library file aside: {e}");
                }
                log::info!("moved {} tracks into the library database", old.tracks.len());
            }
        }
        db
    }

    pub fn open_at(path: &Path) -> rusqlite::Result<Db> {
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut conn)?;
        Ok(Db { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run `f`, logging (not raising) a database error.
    fn run<T>(&self, what: &str, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Option<T> {
        match f(&mut self.conn()) {
            Ok(v) => Some(v),
            Err(e) => {
                log::warn!("library database, {what}: {e}");
                None
            }
        }
    }

    /// Everything the browser shows.
    pub fn library(&self) -> Library {
        self.run("read", |c| {
            let folders = c
                .prepare("SELECT path FROM folders ORDER BY pos")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let tracks = c
                .prepare(&format!("SELECT {COLUMNS} FROM tracks"))?
                .query_map([], track_from)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Library { folders, tracks })
        })
        .unwrap_or_default()
    }

    pub fn folders(&self) -> Vec<String> {
        self.run("folders", |c| {
            c.prepare("SELECT path FROM folders ORDER BY pos")?.query_map([], |r| r.get(0))?.collect()
        })
        .unwrap_or_default()
    }

    pub fn track(&self, path: &str) -> Option<LibraryTrack> {
        self.run("track", |c| {
            c.query_row(&format!("SELECT {COLUMNS} FROM tracks WHERE path = ?1"), [path], track_from).optional()
        })
        .flatten()
    }

    /// Store what the DJ edited on a track (tags, rating, colour); the row's
    /// folder, dates and play counts stay.
    pub fn update_track(&self, t: &LibraryTrack) -> Option<LibraryTrack> {
        let n = self.run("update track", |c| {
            c.execute(
                "UPDATE tracks SET title = ?2, artist = ?3, album = ?4, genre = ?5, year = ?6, bpm = ?7, key = ?8,
                    camelot = ?9, comment = ?10, rating = ?11, color = ?12 WHERE path = ?1",
                params![t.path, t.title, t.artist, t.album, t.genre, t.year, t.bpm, t.key, t.camelot, t.comment, t.rating, t.color],
            )
        })?;
        if n == 0 {
            return None;
        }
        self.track(&t.path)
    }

    pub fn add_folder(&self, folder: &str) {
        self.run("add folder", |c| {
            c.execute(
                "INSERT OR IGNORE INTO folders (path, pos) VALUES (?1, (SELECT COALESCE(MAX(pos), 0) + 1 FROM folders))",
                [folder],
            )
        });
    }

    /// Forget a folder and its tracks (the files stay where they are).
    /// Tracks in a playlist stay, on their own.
    pub fn remove_folder(&self, folder: &str) {
        self.run("remove folder", |c| {
            let tx = c.transaction()?;
            tx.execute(
                "UPDATE tracks SET folder = '' WHERE folder = ?1 AND path IN (SELECT path FROM list_items)",
                [folder],
            )?;
            tx.execute("DELETE FROM tracks WHERE folder = ?1", [folder])?;
            tx.execute("DELETE FROM folders WHERE path = ?1", [folder])?;
            tx.commit()
        });
    }

    /// Bring a folder in line with a fresh scan: tracks gone from it are
    /// dropped, new ones added, tags refreshed. What the DJ set (date added,
    /// rating, colour, comment, plays) is kept.
    pub fn merge_folder(&self, folder: &str, fresh: &[LibraryTrack]) {
        self.run("merge folder", |c| {
            let tx = c.transaction()?;
            let found: HashSet<&str> = fresh.iter().map(|t| t.path.as_str()).collect();
            let old: Vec<String> = tx
                .prepare("SELECT path FROM tracks WHERE folder = ?1")?
                .query_map([folder], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            {
                let mut del = tx.prepare("DELETE FROM tracks WHERE path = ?1")?;
                for p in old.iter().filter(|p| !found.contains(p.as_str())) {
                    del.execute([p])?;
                }
                let mut up = tx.prepare(
                    "INSERT INTO tracks (path, title, artist, album, genre, year, duration, bpm, key, camelot, folder, added, analyzed, comment)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                     ON CONFLICT(path) DO UPDATE SET
                        title = excluded.title, artist = excluded.artist, album = excluded.album,
                        genre = excluded.genre, year = excluded.year, duration = excluded.duration,
                        bpm = excluded.bpm, key = excluded.key, camelot = excluded.camelot,
                        folder = excluded.folder, analyzed = excluded.analyzed",
                )?;
                for t in fresh {
                    up.execute(params![
                        t.path, t.title, t.artist, t.album, t.genre, t.year, t.duration, t.bpm, t.key, t.camelot,
                        folder, t.added, t.analyzed, t.comment
                    ])?;
                }
            }
            tx.execute(
                "INSERT OR IGNORE INTO folders (path, pos) VALUES (?1, (SELECT COALESCE(MAX(pos), 0) + 1 FROM folders))",
                [folder],
            )?;
            tx.commit()
        });
    }

    /// Store tracks as they are (moving the old library in, imports).
    pub fn import(&self, lib: &Library) {
        self.run("import", |c| {
            let tx = c.transaction()?;
            {
                let mut f = tx.prepare(
                    "INSERT OR IGNORE INTO folders (path, pos) VALUES (?1, (SELECT COALESCE(MAX(pos), 0) + 1 FROM folders))",
                )?;
                for folder in &lib.folders {
                    f.execute([folder])?;
                }
                let mut ins = tx.prepare(&format!(
                    "INSERT OR REPLACE INTO tracks ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"
                ))?;
                for t in &lib.tracks {
                    ins.execute(params![
                        t.path, t.title, t.artist, t.album, t.genre, t.year, t.duration, t.bpm, t.key, t.camelot,
                        t.folder, t.added, t.analyzed, t.rating, t.color, t.comment, t.plays, t.last_played
                    ])?;
                }
            }
            tx.commit()
        });
    }

    /// Record analysis results; `bpm` is the tempo to show (a grid set by
    /// hand wins over the detected one), `secs` the length as counted, for a
    /// file that does not say it. Returns the updated track.
    pub fn set_analysis(&self, path: &str, secs: f64, bpm: Option<f64>, key: Option<String>, camelot: Option<String>) -> Option<LibraryTrack> {
        let n = self.run("analysis", |c| {
            c.execute(
                "UPDATE tracks SET analyzed = 1, bpm = COALESCE(?2, bpm), key = COALESCE(?3, key), camelot = COALESCE(?4, camelot),
                    duration = CASE WHEN duration > 0 THEN duration ELSE ?5 END
                 WHERE path = ?1",
                params![path, bpm, key, camelot, secs],
            )
        })?;
        (n > 0).then(|| self.track(path)).flatten()
    }

    /// Show a new tempo (a grid set by hand). Returns the track if it changed.
    pub fn set_bpm(&self, path: &str, bpm: f64) -> Option<LibraryTrack> {
        let n = self.run("bpm", |c| {
            c.execute("UPDATE tracks SET bpm = ?2 WHERE path = ?1 AND (bpm IS NULL OR bpm != ?2)", params![path, bpm])
        })?;
        (n > 0).then(|| self.track(path)).flatten()
    }

    /// Tracks that were never analysed, with their length, shortest first
    /// (so the browser fills in quickly).
    pub fn unanalyzed(&self) -> Vec<(String, f64)> {
        self.run("unanalyzed", |c| {
            c.prepare("SELECT path, duration FROM tracks WHERE analyzed = 0 ORDER BY duration")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .unwrap_or_default()
    }
}

impl Db {
    // ------------------------------------------------------------ lists --

    pub fn lists(&self) -> Vec<ListView> {
        self.run("lists", |c| {
            c.prepare(
                "SELECT l.id, l.name, l.kind, (SELECT COUNT(*) FROM list_items i WHERE i.list = l.id), l.rule
                 FROM lists l ORDER BY l.kind != 'automix', l.kind != 'sidelist', l.pos, l.id",
            )?
            .query_map([], |r| {
                Ok(ListView { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, count: r.get(3)?, rule: r.get(4)? })
            })?
            .collect()
        })
        .unwrap_or_default()
    }

    pub fn sidelist(&self) -> Option<i64> {
        self.run("sidelist", |c| c.query_row("SELECT id FROM lists WHERE kind = 'sidelist'", [], |r| r.get(0)).optional())
            .flatten()
    }

    /// Every file the library has.
    pub fn paths(&self) -> Vec<String> {
        self.run("paths", |c| c.prepare("SELECT path FROM tracks")?.query_map([], |r| r.get(0))?.collect()).unwrap_or_default()
    }

    /// The playlist with this name, if any.
    pub fn playlist_named(&self, name: &str) -> Option<i64> {
        self.run("playlist by name", |c| {
            c.query_row("SELECT id FROM lists WHERE kind = 'playlist' AND name = ?1 ORDER BY id LIMIT 1", [name], |r| r.get(0)).optional()
        })
        .flatten()
    }

    /// The Automix queue.
    pub fn automix_list(&self) -> Option<i64> {
        self.run("automix", |c| c.query_row("SELECT id FROM lists WHERE kind = 'automix'", [], |r| r.get(0)).optional())
            .flatten()
    }

    /// Put files first in a list (those already in it move up).
    pub fn list_put_first(&self, id: i64, paths: &[String]) -> usize {
        let anchor = self.list_paths(id).into_iter().find(|p| !paths.contains(p));
        let n = self.list_add(id, paths);
        if let Some(a) = anchor {
            self.list_move(id, paths, Some(&a));
        }
        n
    }

    pub fn create_list(&self, name: &str) -> Option<i64> {
        self.run("create list", |c| {
            c.execute(
                "INSERT INTO lists (name, kind, pos, created) VALUES (?1, 'playlist', (SELECT COALESCE(MAX(pos), 0) + 1 FROM lists), ?2)",
                params![name, library::now()],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    /// A smart folder: a rule the browser applies to the whole library.
    pub fn create_filter(&self, name: &str, rule: &str) -> Option<i64> {
        self.run("create filter", |c| {
            c.execute(
                "INSERT INTO lists (name, kind, rule, pos, created) VALUES (?1, 'filter', ?2, (SELECT COALESCE(MAX(pos), 0) + 1 FROM lists), ?3)",
                params![name, rule, library::now()],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn set_filter(&self, id: i64, name: &str, rule: &str) -> bool {
        self.run("set filter", |c| {
            c.execute("UPDATE lists SET name = ?2, rule = ?3 WHERE id = ?1 AND kind = 'filter'", params![id, name, rule])
        })
        .is_some_and(|n| n > 0)
    }

    /// Rename a playlist (not the Sidelist).
    pub fn rename_list(&self, id: i64, name: &str) -> bool {
        self.run("rename list", |c| {
            c.execute("UPDATE lists SET name = ?2 WHERE id = ?1 AND kind NOT IN ('sidelist', 'automix')", params![id, name])
        })
            .is_some_and(|n| n > 0)
    }

    /// Delete a playlist (not the Sidelist) and its items.
    pub fn delete_list(&self, id: i64) -> bool {
        self.run("delete list", |c| c.execute("DELETE FROM lists WHERE id = ?1 AND kind NOT IN ('sidelist', 'automix')", [id]))
            .is_some_and(|n| n > 0)
    }

    pub fn list_name(&self, id: i64) -> Option<String> {
        self.run("list name", |c| c.query_row("SELECT name FROM lists WHERE id = ?1", [id], |r| r.get(0)).optional()).flatten()
    }

    /// The files of a list, in order.
    pub fn list_paths(&self, id: i64) -> Vec<String> {
        self.run("list items", |c| list_paths(c, id)).unwrap_or_default()
    }

    /// Of these files, those the library does not know yet.
    pub fn unknown(&self, paths: &[String]) -> Vec<String> {
        self.run("unknown", |c| {
            let mut q = c.prepare("SELECT 1 FROM tracks WHERE path = ?1")?;
            let mut out = Vec::new();
            for p in paths {
                if !q.exists([p])? {
                    out.push(p.clone());
                }
            }
            Ok(out)
        })
        .unwrap_or_default()
    }

    /// Add files at the end of a list, skipping those already in it.
    /// Returns how many were added.
    pub fn list_add(&self, id: i64, paths: &[String]) -> usize {
        self.run("add to list", |c| {
            let tx = c.transaction()?;
            let kind: Option<String> = tx.query_row("SELECT kind FROM lists WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            if !matches!(kind.as_deref(), Some("playlist" | "sidelist" | "automix")) {
                return Ok(0);
            }
            let mut have: HashSet<String> = list_paths(&tx, id)?.into_iter().collect();
            let fresh: Vec<&String> = paths.iter().filter(|p| have.insert((*p).clone())).collect();
            {
                let mut ins = tx.prepare(
                    "INSERT INTO list_items (list, pos, path) VALUES (?1, (SELECT COALESCE(MAX(pos), 0) + 1 FROM list_items WHERE list = ?1), ?2)",
                )?;
                for p in &fresh {
                    ins.execute(params![id, p])?;
                }
            }
            tx.commit()?;
            Ok(fresh.len())
        })
        .unwrap_or(0)
    }

    /// Take files out of a list.
    pub fn list_remove(&self, id: i64, paths: &[String]) {
        let gone: HashSet<&str> = paths.iter().map(String::as_str).collect();
        self.reorder(id, |items| items.retain(|p| !gone.contains(p.as_str())));
    }

    /// Move files (in their current order) to just before `before`, or to
    /// the end.
    pub fn list_move(&self, id: i64, paths: &[String], before: Option<&str>) {
        let moving: HashSet<&str> = paths.iter().map(String::as_str).collect();
        self.reorder(id, |items| {
            let (moved, mut rest): (Vec<String>, Vec<String>) = items.drain(..).partition(|p| moving.contains(p.as_str()));
            let at = before.and_then(|b| rest.iter().position(|p| p == b)).unwrap_or(rest.len());
            rest.splice(at..at, moved);
            *items = rest;
        });
    }

    pub fn list_clear(&self, id: i64) {
        self.reorder(id, Vec::clear);
    }

    /// Shuffle a list once (a fair shuffle seeded from the clock).
    pub fn list_shuffle(&self, id: i64) {
        let mut seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1)
            | 1;
        self.reorder(id, |items| {
            for i in (1..items.len()).rev() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                items.swap(i, (seed % (i as u64 + 1)) as usize);
            }
        });
    }

    /// Rewrite a list's order.
    fn reorder(&self, id: i64, f: impl FnOnce(&mut Vec<String>)) {
        self.run("reorder list", |c| {
            let tx = c.transaction()?;
            let mut items = list_paths(&tx, id)?;
            f(&mut items);
            write_list(&tx, id, &items)?;
            tx.commit()
        });
    }

    // ---------------------------------------------------------- history --

    /// Note a play: history, play count, and out of the Sidelist. Returns
    /// the updated track (if in the library) and whether the Sidelist changed.
    pub fn log_play(&self, path: &str, when: u64, deck: usize) -> (Option<LibraryTrack>, bool) {
        let side = self
            .run("log play", |c| {
                let tx = c.transaction()?;
                tx.execute("INSERT INTO history (path, played, deck) VALUES (?1, ?2, ?3)", params![path, when, deck])?;
                tx.execute(
                    "UPDATE tracks SET plays = plays + 1, last_played = MAX(COALESCE(last_played, 0), ?2) WHERE path = ?1",
                    params![path, when],
                )?;
                let n = tx.execute(
                    "DELETE FROM list_items WHERE path = ?1 AND list IN (SELECT id FROM lists WHERE kind = 'sidelist')",
                    [path],
                )?;
                tx.commit()?;
                Ok(n > 0)
            })
            .unwrap_or(false);
        (self.track(path), side)
    }

    /// Days with plays, newest first.
    pub fn history_days(&self, limit: u32) -> Vec<HistoryDay> {
        self.run("history days", |c| {
            c.prepare(
                "SELECT date(played, 'unixepoch', 'localtime') AS d, COUNT(*) FROM history GROUP BY d ORDER BY d DESC LIMIT ?1",
            )?
            .query_map([limit], |r| Ok(HistoryDay { day: r.get(0)?, count: r.get(1)? }))?
            .collect()
        })
        .unwrap_or_default()
    }

    /// The plays of one day ("2026-12-16"), in order.
    pub fn history_day(&self, day: &str) -> Vec<Play> {
        self.run("history day", |c| {
            c.prepare(
                "SELECT path, played FROM history WHERE date(played, 'unixepoch', 'localtime') = ?1 ORDER BY played, id",
            )?
            .query_map([day], |r| Ok(Play { path: r.get(0)?, played: r.get(1)? }))?
            .collect()
        })
        .unwrap_or_default()
    }

    /// Files played since `since` (Unix seconds).
    pub fn played_since(&self, since: u64) -> HashSet<String> {
        self.run("played since", |c| {
            c.prepare("SELECT DISTINCT path FROM history WHERE played >= ?1")?.query_map([since], |r| r.get(0))?.collect()
        })
        .unwrap_or_default()
    }

    /// What came in after `path` in past sets (within half an hour), and
    /// how many times.
    pub fn mixed_after(&self, path: &str) -> HashMap<String, u32> {
        self.run("mixed after", |c| {
            c.prepare(
                "SELECT next, COUNT(*) FROM (
                    SELECT path, played,
                           LEAD(path) OVER (ORDER BY played, id) AS next,
                           LEAD(played) OVER (ORDER BY played, id) AS at
                    FROM history)
                 WHERE path = ?1 AND next IS NOT NULL AND next != path AND at - played <= 1800
                 GROUP BY next",
            )?
            .query_map([path], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })
        .unwrap_or_default()
    }

    /// Tracks within `reach` plays of `path` in the same set, and in how
    /// many of its plays, most often first (then the latest).
    pub fn played_near(&self, path: &str, reach: usize) -> Vec<(String, u32)> {
        let plays: Vec<(String, i64)> = self
            .run("played near", |c| {
                c.prepare("SELECT path, played FROM history ORDER BY played, id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
            })
            .unwrap_or_default();
        // How often, and the last time (as a place in the history).
        let mut near: HashMap<&str, (u32, usize)> = HashMap::new();
        let mut from = 0;
        for set in plays.chunk_by(|x, y| y.1 - x.1 <= SET_GAP) {
            for i in (0..set.len()).filter(|&i| set[i].0 == path) {
                let lo = i.saturating_sub(reach);
                let around = &set[lo..set.len().min(i + reach + 1)];
                let mut seen = HashSet::from([path]);
                // From the latest, so that a track played twice here has
                // its last play noted.
                for (k, (p, _)) in around.iter().enumerate().rev() {
                    if seen.insert(p) {
                        let e = near.entry(p).or_default();
                        *e = (e.0 + 1, e.1.max(from + lo + k));
                    }
                }
            }
            from += set.len();
        }
        let mut out: Vec<_> = near.into_iter().collect();
        out.sort_by_key(|&(_, (times, last))| std::cmp::Reverse((times, last)));
        out.into_iter().map(|(p, (times, _))| (p.to_string(), times)).collect()
    }

    // ----------------------------------------------------------- links --

    /// `b` tracks go well after `a`. Returns how many links are new.
    /// (Files gone from the library keep theirs: the folder may come back.)
    pub fn link_tracks(&self, a: &str, b: &[String], when: u64) -> usize {
        self.run("link tracks", |c| {
            let tx = c.transaction()?;
            let mut n = 0;
            {
                let mut ins = tx.prepare("INSERT OR IGNORE INTO track_links (a, b, added) VALUES (?1, ?2, ?3)")?;
                for b in b.iter().filter(|b| *b != a) {
                    n += ins.execute(params![a, b, when])?;
                }
            }
            tx.commit()?;
            Ok(n)
        })
        .unwrap_or(0)
    }

    /// Forget the link, whichever way it points. True if there was one.
    pub fn unlink_tracks(&self, a: &str, b: &str) -> bool {
        self.run("unlink tracks", |c| c.execute("DELETE FROM track_links WHERE (a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)", [a, b])).is_some_and(|n| n > 0)
    }

    /// Linked after `path`, and linked before it (without those in the
    /// first), newest first.
    pub fn links_of(&self, path: &str) -> (Vec<String>, Vec<String>) {
        self.run("links", |c| {
            let list = |sql: &str| c.prepare(sql)?.query_map([path], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>();
            let direct = list("SELECT b FROM track_links WHERE a = ?1 ORDER BY added DESC, b")?;
            let mut backward = list("SELECT a FROM track_links WHERE b = ?1 ORDER BY added DESC, a")?;
            backward.retain(|p| !direct.contains(p));
            Ok((direct, backward))
        })
        .unwrap_or_default()
    }
}

/// How tracks sound (for transition picks).
impl Db {
    pub fn set_sound(&self, path: &str, s: &Sound) {
        self.run("sound", |c| {
            c.execute(
                "INSERT OR REPLACE INTO sound (path, energy, low, mid, high, density) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![path, s.energy, s.low, s.mid, s.high, s.density],
            )
        });
    }

    pub fn sounds(&self) -> HashMap<String, Sound> {
        self.run("sounds", |c| {
            c.prepare("SELECT path, energy, low, mid, high, density FROM sound")?
                .query_map([], |r| {
                    let s = Sound { energy: r.get(1)?, low: r.get(2)?, mid: r.get(3)?, high: r.get(4)?, density: r.get(5)? };
                    Ok((r.get(0)?, s))
                })?
                .collect()
        })
        .unwrap_or_default()
    }

    /// Analysed tracks whose sound is not known yet.
    pub fn without_sound(&self) -> Vec<String> {
        self.run("without sound", |c| {
            c.prepare("SELECT path FROM tracks WHERE analyzed = 1 AND path NOT IN (SELECT path FROM sound)")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
        .unwrap_or_default()
    }
}

/// The karaoke queue.
impl Db {
    pub fn karaoke_queue(&self) -> Vec<KaraokeEntry> {
        self.run("karaoke queue", |c| karaoke_queue(c)).unwrap_or_default()
    }

    /// Put songs in the queue for `singer`: at the end, or `next` at the
    /// top. Returns the new entries' ids.
    pub fn karaoke_add(&self, singer: &str, paths: &[String], next: bool) -> Vec<i64> {
        let singer = singer_name(singer);
        self.run("karaoke add", |c| {
            let tx = c.transaction()?;
            let (lo, hi): (i64, i64) = tx.query_row("SELECT COALESCE(MIN(pos), 1), COALESCE(MAX(pos), 0) FROM karaoke", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut ids = Vec::new();
            {
                let mut ins = tx.prepare("INSERT INTO karaoke (pos, singer, path) VALUES (?1, ?2, ?3)")?;
                for (i, p) in paths.iter().enumerate() {
                    let pos = if next { lo - (paths.len() - i) as i64 } else { hi + 1 + i as i64 };
                    ins.execute(params![pos, singer, p])?;
                    ids.push(tx.last_insert_rowid());
                }
            }
            tx.commit()?;
            Ok(ids)
        })
        .unwrap_or_default()
    }

    /// Change who sings an entry and in which key.
    pub fn karaoke_edit(&self, id: i64, singer: &str, key: i32) -> bool {
        let key = key.clamp(-KARAOKE_KEY, KARAOKE_KEY);
        self.run("karaoke edit", |c| c.execute("UPDATE karaoke SET singer = ?2, key = ?3 WHERE id = ?1", params![id, singer_name(singer), key])).is_some_and(|n| n > 0)
    }

    /// Move an entry to just before `before`, or to the end.
    pub fn karaoke_move(&self, id: i64, before: Option<i64>) {
        self.run("karaoke move", |c| {
            let tx = c.transaction()?;
            let mut ids: Vec<i64> = karaoke_queue(&tx)?.into_iter().map(|e| e.id).filter(|&e| e != id).collect();
            if ids.len() == karaoke_queue(&tx)?.len() {
                return Ok(());
            }
            let at = before.and_then(|b| ids.iter().position(|&e| e == b)).unwrap_or(ids.len());
            ids.insert(at, id);
            {
                let mut up = tx.prepare("UPDATE karaoke SET pos = ?2 WHERE id = ?1")?;
                for (i, e) in ids.iter().enumerate() {
                    up.execute(params![e, i as i64 + 1])?;
                }
            }
            tx.commit()
        });
    }

    /// Take an entry out of the queue (to sing it, or not at all).
    pub fn karaoke_take(&self, id: i64) -> Option<KaraokeEntry> {
        self.run("karaoke take", |c| {
            let tx = c.transaction()?;
            let e = karaoke_queue(&tx)?.into_iter().find(|e| e.id == id);
            tx.execute("DELETE FROM karaoke WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(e)
        })
        .flatten()
    }

    pub fn karaoke_clear(&self) {
        self.run("karaoke clear", |c| c.execute("DELETE FROM karaoke", []));
    }

    /// `singer` has sung `path`.
    pub fn karaoke_sang(&self, singer: &str, path: &str, at: u64) {
        self.run("karaoke sang", |c| c.execute("INSERT INTO karaoke_sung (singer, path, at) VALUES (?1, ?2, ?3)", params![singer, path, at as i64]));
    }

    /// Who sang what since `since` (Unix seconds), the latest first.
    pub fn karaoke_sung(&self, since: u64) -> Vec<KaraokeSung> {
        self.run("karaoke sung", |c| {
            c.prepare("SELECT singer, path, at FROM karaoke_sung WHERE at >= ?1 ORDER BY at DESC, id DESC LIMIT 500")?
                .query_map([since as i64], |r| Ok(KaraokeSung { singer: r.get(0)?, path: r.get(1)?, at: r.get::<_, i64>(2)?.max(0) as u64 }))?
                .collect()
        })
        .unwrap_or_default()
    }
}

fn karaoke_queue(c: &Connection) -> rusqlite::Result<Vec<KaraokeEntry>> {
    c.prepare(
        "SELECT k.id, k.singer, k.path, k.key, COALESCE(t.title, ''), COALESCE(t.artist, '')
         FROM karaoke k LEFT JOIN tracks t ON t.path = k.path ORDER BY k.pos, k.id",
    )?
    .query_map([], |r| {
        let mut e = KaraokeEntry { id: r.get(0)?, singer: r.get(1)?, path: r.get(2)?, key: r.get(3)?, title: r.get(4)?, artist: r.get(5)? };
        if e.title.is_empty() {
            (e.artist, e.title) = dj_engine::meta::names_from_file(Path::new(&e.path));
        }
        Ok(e)
    })?
    .collect()
}

fn list_paths(c: &Connection, id: i64) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT path FROM list_items WHERE list = ?1 ORDER BY pos")?.query_map([id], |r| r.get(0))?.collect()
}

fn write_list(tx: &Transaction, id: i64, items: &[String]) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM list_items WHERE list = ?1", [id])?;
    let mut ins = tx.prepare("INSERT INTO list_items (list, pos, path) VALUES (?1, ?2, ?3)")?;
    for (i, p) in items.iter().enumerate() {
        ins.execute(params![id, i as i64 + 1, p])?;
    }
    Ok(())
}

fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let have: usize = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(have) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i + 1)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn track(path: &str, folder: &str) -> LibraryTrack {
        LibraryTrack {
            path: path.into(),
            title: format!("Title {path}"),
            artist: "Artist".into(),
            duration: 200.0,
            folder: folder.into(),
            added: 100,
            ..LibraryTrack::default()
        }
    }

    pub(crate) fn memory() -> Db {
        Db::open_at(Path::new(":memory:")).unwrap()
    }

    #[test]
    fn the_karaoke_queue_keeps_its_order_and_who_sang() {
        let db = memory();
        let p = |s: &str| vec![s.to_string()];
        let a = db.karaoke_add("  Anna   Lee ", &p("/k/one.zip"), false)[0];
        let b = db.karaoke_add("Bob", &["/k/two.zip".into(), "/k/three.zip".into()], false);
        let first = db.karaoke_add("Cleo", &p("/k/one.zip"), true)[0];
        let order = |db: &Db| db.karaoke_queue().iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(order(&db), [first, a, b[0], b[1]], "the same song twice is fine, `next` goes on top");
        assert_eq!(db.karaoke_queue()[1].singer, "Anna Lee");

        assert!(db.karaoke_edit(b[1], &"x".repeat(60), 9));
        let e = db.karaoke_queue().into_iter().find(|e| e.id == b[1]).unwrap();
        assert_eq!((e.singer.chars().count(), e.key), (SINGER_CHARS, KARAOKE_KEY));
        assert!(!db.karaoke_edit(999, "Nobody", 0));

        db.karaoke_move(b[1], Some(a));
        assert_eq!(order(&db), [first, b[1], a, b[0]]);
        db.karaoke_move(first, None);
        assert_eq!(order(&db), [b[1], a, b[0], first]);
        db.karaoke_move(999, Some(a));
        assert_eq!(order(&db), [b[1], a, b[0], first], "an unknown entry moves nothing");

        let took = db.karaoke_take(a).unwrap();
        assert_eq!((took.singer.as_str(), took.path.as_str()), ("Anna Lee", "/k/one.zip"));
        // Not in the library: the name comes from the file.
        assert_eq!((took.artist.as_str(), took.title.as_str()), ("", "one"));
        db.merge_folder("/k", &[track("/k/two.zip", "/k")]);
        let two = db.karaoke_queue().into_iter().find(|e| e.id == b[0]).unwrap();
        assert_eq!((two.artist.as_str(), two.title.as_str()), ("Artist", "Title /k/two.zip"), "from the library");
        assert!(db.karaoke_take(a).is_none());
        assert_eq!(order(&db), [b[1], b[0], first]);
        // Added at the end after moves: still last.
        let d = db.karaoke_add("Dee", &p("/k/four.zip"), false)[0];
        assert_eq!(order(&db).last(), Some(&d));
        db.karaoke_clear();
        assert!(db.karaoke_queue().is_empty());

        db.karaoke_sang("Anna Lee", "/k/one.zip", 100);
        db.karaoke_sang("Bob", "/k/two.zip", 200);
        let sung = db.karaoke_sung(150);
        assert_eq!(sung, [KaraokeSung { singer: "Bob".into(), path: "/k/two.zip".into(), at: 200 }]);
        assert_eq!(db.karaoke_sung(0).len(), 2);
    }

    #[test]
    fn a_rescan_keeps_what_the_dj_set_and_drops_missing_files() {
        let db = memory();
        db.merge_folder("/m", &[track("/m/a.mp3", "/m"), track("/m/b.mp3", "/m")]);
        db.add_folder("/m");
        db.merge_folder("/x", &[track("/x/c.mp3", "/x")]);
        assert_eq!(db.folders(), ["/m", "/x"]);
        db.run("rate", |c| c.execute("UPDATE tracks SET rating = 4, plays = 2 WHERE path = '/m/a.mp3'", []));

        let mut a = track("/m/a.mp3", "/m");
        a.title = "Renamed".into();
        a.added = 999;
        db.merge_folder("/m", &[a, track("/m/new.mp3", "/m")]);
        let lib = db.library();
        let mut paths: Vec<_> = lib.tracks.iter().map(|t| t.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, ["/m/a.mp3", "/m/new.mp3", "/x/c.mp3"]);
        let a = db.track("/m/a.mp3").unwrap();
        assert_eq!((a.title.as_str(), a.rating, a.plays, a.added), ("Renamed", 4, 2, 100));

        db.remove_folder("/m");
        assert_eq!(db.folders(), ["/x"]);
        assert_eq!(db.library().tracks.len(), 1);
    }

    #[test]
    fn edits_change_tags_but_not_counts() {
        let db = memory();
        let mut t = track("/m/a.mp3", "/m");
        t.comment = "from the file".into();
        db.merge_folder("/m", &[t.clone()]);
        db.log_play("/m/a.mp3", 100, 0);
        t.title = "New".into();
        t.rating = 4;
        t.color = Some("#ff4d5e".into());
        t.comment = "warm up".into();
        t.plays = 99;
        let back = db.update_track(&t).unwrap();
        assert_eq!((back.title.as_str(), back.rating, back.color.as_deref(), back.comment.as_str()), ("New", 4, Some("#ff4d5e"), "warm up"));
        assert_eq!(back.plays, 1, "play counts are not edited");
        // A rescan keeps what the DJ wrote.
        let mut fresh = track("/m/a.mp3", "/m");
        fresh.comment = "from the file".into();
        db.merge_folder("/m", &[fresh]);
        let t = db.track("/m/a.mp3").unwrap();
        assert_eq!((t.rating, t.comment.as_str()), (4, "warm up"));
        assert!(db.update_track(&track("/m/none.mp3", "/m")).is_none());
    }

    #[test]
    fn analysis_updates_one_track() {
        let db = memory();
        db.merge_folder("/m", &[track("/m/a.mp3", "/m"), track("/m/long.mp3", "/m")]);
        db.run("long", |c| c.execute("UPDATE tracks SET duration = 900 WHERE path = '/m/long.mp3'", []));
        assert_eq!(db.unanalyzed(), [("/m/a.mp3".to_string(), 200.0), ("/m/long.mp3".to_string(), 900.0)]);
        let t = db.set_analysis("/m/a.mp3", 199.0, Some(124.0), Some("Am".into()), Some("8A".into())).unwrap();
        assert!(t.analyzed);
        assert_eq!(t.duration, 200.0, "the length the file gives stays");
        assert_eq!((t.bpm, t.camelot.as_deref()), (Some(124.0), Some("8A")));
        assert_eq!(db.unanalyzed().len(), 1);
        assert!(db.set_analysis("/nowhere.mp3", 0.0, None, None, None).is_none());
        assert!(db.set_bpm("/m/a.mp3", 124.0).is_none(), "no change, no event");
        assert_eq!(db.set_bpm("/m/a.mp3", 125.5).unwrap().bpm, Some(125.5));
        // A recording made live, which does not say how long it is.
        db.merge_folder("/m", &[LibraryTrack { duration: 0.0, ..track("/m/live.webm", "/m") }]);
        assert_eq!(db.set_analysis("/m/live.webm", 0.0, None, None, None).unwrap().duration, 0.0, "not decoded");
        assert_eq!(db.set_analysis("/m/live.webm", 61.5, None, None, None).unwrap().duration, 61.5);
    }

    #[test]
    fn playlists_keep_order_and_skip_doubles() {
        let db = memory();
        let side = db.sidelist().unwrap();
        let id = db.create_list("Warm-up").unwrap();
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(db.list_add(id, &p(&["/a", "/b", "/c", "/a"])), 3);
        assert_eq!(db.list_add(id, &p(&["/b", "/d"])), 1);
        assert_eq!(db.list_paths(id), ["/a", "/b", "/c", "/d"]);
        db.list_move(id, &p(&["/d", "/a"]), Some("/c"));
        assert_eq!(db.list_paths(id), ["/b", "/a", "/d", "/c"]);
        db.list_move(id, &p(&["/b"]), None);
        assert_eq!(db.list_paths(id), ["/a", "/d", "/c", "/b"]);
        db.list_remove(id, &p(&["/d"]));
        assert_eq!(db.list_paths(id), ["/a", "/c", "/b"]);
        db.list_shuffle(id);
        let mut s = db.list_paths(id);
        s.sort();
        assert_eq!(s, ["/a", "/b", "/c"]);

        let lists = db.lists();
        assert_eq!(lists[0].kind, "automix", "the Automix queue comes first");
        assert_eq!(lists[1].kind, "sidelist", "then the Sidelist");
        let auto = db.automix_list().unwrap();
        db.list_add(auto, &["/m/a.mp3".into(), "/m/b.mp3".into()]);
        assert_eq!(db.list_put_first(auto, &["/m/c.mp3".into(), "/m/b.mp3".into()]), 1);
        assert_eq!(db.list_paths(auto), ["/m/b.mp3", "/m/c.mp3", "/m/a.mp3"].map(String::from), "next up, in queue order");
        assert!(!db.delete_list(auto) && !db.rename_list(auto, "x"), "the queue stays");
        assert_eq!((lists[2].name.as_str(), lists[2].count), ("Warm-up", 3));
        assert!(!db.rename_list(side, "x") && !db.delete_list(side), "the Sidelist stays");
        assert!(db.rename_list(id, "Peak"));
        assert_eq!(db.list_name(id).as_deref(), Some("Peak"));
        assert!(db.delete_list(id));
        assert!(db.list_paths(id).is_empty(), "items go with the list");
        assert_eq!(db.lists().len(), 2);

        let f = db.create_filter("House", r#"{"match":"all","conditions":[]}"#).unwrap();
        assert_eq!(db.list_add(f, &p(&["/a"])), 0, "a filter holds no files");
        assert!(db.set_filter(f, "Deep", "{}"));
        assert!(!db.set_filter(side, "x", "{}"));
        let l = db.lists().into_iter().find(|l| l.id == f).unwrap();
        assert_eq!((l.name.as_str(), l.kind.as_str(), l.rule.as_deref()), ("Deep", "filter", Some("{}")));
        assert_eq!(db.list_add(12345, &p(&["/a"])), 0, "no such list");
    }

    #[test]
    fn a_play_is_logged_counted_and_leaves_the_sidelist() {
        let db = memory();
        db.merge_folder("/m", &[track("/m/a.mp3", "/m")]);
        let side = db.sidelist().unwrap();
        db.list_add(side, &["/m/a.mp3".to_string(), "/m/b.mp3".to_string()]);
        let when = 1_800_000_000;
        let (t, changed) = db.log_play("/m/a.mp3", when, 0);
        let t = t.unwrap();
        assert!(changed);
        assert_eq!((t.plays, t.last_played), (1, Some(when)));
        assert_eq!(db.list_paths(side), ["/m/b.mp3"]);
        let (t, changed) = db.log_play("/m/b.mp3", when + 300, 1);
        assert!(t.is_none() && changed, "files outside the library are logged too");
        assert_eq!(db.history_days(10).iter().map(|d| d.count).sum::<u32>(), 2);
        let day = &db.history_days(10)[0].day;
        assert_eq!(db.history_day(day).len(), 2);
        assert_eq!(db.played_since(when + 1).len(), 1);
    }

    #[test]
    fn past_sets_say_what_came_in_next_and_sounds_are_kept() {
        let db = memory();
        let t = 1_800_000_000;
        for (path, at) in [("/a", 0), ("/b", 400), ("/a", 5000), ("/b", 5300), ("/a", 9000), ("/c", 9100), ("/a", 20000), ("/d", 30000)] {
            db.log_play(path, t + at, 0);
        }
        let next = db.mixed_after("/a");
        assert_eq!(next.get("/b"), Some(&2));
        assert_eq!(next.get("/c"), Some(&1));
        assert_eq!(next.get("/d"), None, "too long after: not a mix");
        assert_eq!(next.len(), 2);

        db.merge_folder("/m", &[track("/m/a.mp3", "/m"), track("/m/b.mp3", "/m")]);
        db.set_analysis("/m/a.mp3", 200.0, Some(124.0), None, None);
        db.set_analysis("/m/b.mp3", 200.0, Some(126.0), None, None);
        let s = Sound { energy: 6.5, low: 0.5, mid: 0.3, high: 0.2, density: 0.25 };
        db.set_sound("/m/a.mp3", &s);
        assert_eq!(db.sounds().get("/m/a.mp3"), Some(&s));
        assert_eq!(db.without_sound(), ["/m/b.mp3"]);
    }

    #[test]
    fn links_point_one_way_and_are_forgotten_both_ways() {
        let db = memory();
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(db.link_tracks("/a", &p(&["/b", "/a", "/c", "/b"]), 10), 2, "not to itself, and once");
        assert_eq!(db.link_tracks("/a", &p(&["/b", "/d"]), 20), 1);
        assert_eq!(db.link_tracks("/a", &p(&["/b"]), 30), 0, "linked already");
        db.link_tracks("/e", &p(&["/a"]), 40);
        db.link_tracks("/b", &p(&["/a"]), 50);
        assert_eq!(db.links_of("/a"), (p(&["/d", "/b", "/c"]), p(&["/e"])), "newest first; both ways counts as after");
        assert_eq!(db.links_of("/b"), (p(&["/a"]), p(&[])));
        assert_eq!(db.links_of("/c"), (p(&[]), p(&["/a"])));
        assert_eq!(db.links_of("/none"), (vec![], vec![]));

        assert!(db.unlink_tracks("/a", "/b"));
        assert_eq!(db.links_of("/b"), (vec![], vec![]), "both rows are gone");
        assert!(db.unlink_tracks("/c", "/a"), "from its other end too");
        assert_eq!(db.links_of("/a"), (p(&["/d"]), p(&["/e"])));
        assert!(!db.unlink_tracks("/a", "/b"));

        // A folder taken out and put back finds its links.
        db.merge_folder("/m", &[track("/m/x.mp3", "/m"), track("/m/y.mp3", "/m")]);
        db.link_tracks("/m/x.mp3", &p(&["/m/y.mp3"]), 60);
        db.remove_folder("/m");
        assert!(db.track("/m/y.mp3").is_none());
        assert_eq!(db.links_of("/m/x.mp3").0, ["/m/y.mp3"]);
    }

    #[test]
    fn what_played_near_in_past_sets() {
        let db = memory();
        let t = 1_800_000_000;
        let near = |db: &Db, path: &str, reach| db.played_near(path, reach);
        let play = |from: u64, set: &[&str]| {
            for (i, p) in set.iter().enumerate() {
                db.log_play(p, t + from + i as u64 * 300, 0);
            }
        };
        play(0, &["/1", "/2", "/x", "/3", "/4"]);
        assert_eq!(near(&db, "/x", 1), [("/3".to_string(), 1), ("/2".to_string(), 1)], "one either side, the latest first");
        assert_eq!(near(&db, "/x", 5).len(), 4, "never itself, and no further than the set");

        // Another day: near again, and once each however often it played.
        play(90_000, &["/3", "/x", "/3", "/5"]);
        assert_eq!(near(&db, "/x", 1), [("/3".to_string(), 2), ("/2".to_string(), 1)]);
        // A set in which it played twice counts twice.
        play(180_000, &["/x", "/5", "/x"]);
        assert_eq!(near(&db, "/x", 1)[..2], [("/5".to_string(), 2), ("/3".to_string(), 2)]);

        // Half an hour and a second later is another set.
        db.log_play("/late", t + 180_600 + 1801, 0);
        assert!(near(&db, "/x", 5).iter().all(|(p, _)| p != "/late"));
        assert!(near(&db, "/late", 5).is_empty() && near(&db, "/none", 5).is_empty());
        db.log_play("/x", t + 180_600 + 1801 + 1800, 0);
        assert!(near(&db, "/x", 5).contains(&("/late".to_string(), 1)));
    }

    #[test]
    fn a_library_from_before_the_links_gets_them() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..5] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 5).unwrap();
        conn.execute("INSERT INTO tracks (path, title, rating) VALUES ('/m/a.mp3', 'Kept', 4)", []).unwrap();
        migrate(&mut conn).unwrap();
        let version: usize = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(version, MIGRATIONS.len());
        let db = Db { conn: Mutex::new(conn) };
        let a = db.track("/m/a.mp3").unwrap();
        assert_eq!((a.title.as_str(), a.rating), ("Kept", 4));
        assert_eq!(db.link_tracks("/m/a.mp3", &["/m/b.mp3".into()], 1), 1);
        assert_eq!(db.links_of("/m/a.mp3").0, ["/m/b.mp3"]);
    }

    #[test]
    fn removing_a_folder_keeps_tracks_that_are_in_a_playlist() {
        let db = memory();
        db.merge_folder("/m", &[track("/m/a.mp3", "/m"), track("/m/b.mp3", "/m")]);
        let id = db.create_list("Keep").unwrap();
        db.list_add(id, &["/m/a.mp3".to_string()]);
        db.remove_folder("/m");
        let lib = db.library();
        assert_eq!(lib.tracks.len(), 1);
        assert_eq!((lib.tracks[0].path.as_str(), lib.tracks[0].folder.as_str()), ("/m/a.mp3", ""));
        assert_eq!(db.unknown(&["/m/a.mp3".into(), "/m/b.mp3".into()]), ["/m/b.mp3"]);
    }

    #[test]
    fn the_old_library_file_moves_in_once() {
        let dir = std::env::temp_dir().join(format!("djmode-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = r#"{"folders":["/m"],"tracks":[{"path":"/m/a.mp3","title":"A","artist":"X","album":"","genre":"",
            "year":null,"duration":10.0,"bpm":120.0,"key":"Am","camelot":"8A","folder":"/m","added":5},
            {"path":"/m/b.mp3","title":"B","artist":"","album":"","genre":"","year":2001,"duration":20.0,
            "bpm":null,"key":null,"camelot":null,"folder":"/m","added":6}]}"#;
        std::fs::write(dir.join(library::OLD_FILE), old).unwrap();
        let db = Db::open(&dir);
        let lib = db.library();
        assert_eq!(lib.folders, ["/m"]);
        assert_eq!(lib.tracks.len(), 2);
        let a = db.track("/m/a.mp3").unwrap();
        assert!(a.analyzed && !db.track("/m/b.mp3").unwrap().analyzed);
        assert_eq!(a.added, 5);
        assert!(!dir.join(library::OLD_FILE).exists());
        assert!(dir.join("library.json.bak").exists());
        drop(db);
        let again = Db::open(&dir);
        assert_eq!(again.library().tracks.len(), 2);
        drop(again);
        std::fs::remove_dir_all(&dir).ok();
    }
}
