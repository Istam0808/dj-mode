//! The library database (library.db, SQLite, in the app data folder):
//! folders and tracks, and what the DJ adds to them. One connection, used
//! from any thread behind a mutex; every change is its own small write, so
//! analysing a track does not rewrite the whole library.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::library::{self, Library, LibraryTrack};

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
];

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

    pub fn add_folder(&self, folder: &str) {
        self.run("add folder", |c| {
            c.execute(
                "INSERT OR IGNORE INTO folders (path, pos) VALUES (?1, (SELECT COALESCE(MAX(pos), 0) + 1 FROM folders))",
                [folder],
            )
        });
    }

    /// Forget a folder and its tracks (the files stay where they are).
    pub fn remove_folder(&self, folder: &str) {
        self.run("remove folder", |c| {
            let tx = c.transaction()?;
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
                    "INSERT INTO tracks (path, title, artist, album, genre, year, duration, bpm, key, camelot, folder, added, analyzed)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                     ON CONFLICT(path) DO UPDATE SET
                        title = excluded.title, artist = excluded.artist, album = excluded.album,
                        genre = excluded.genre, year = excluded.year, duration = excluded.duration,
                        bpm = excluded.bpm, key = excluded.key, camelot = excluded.camelot,
                        folder = excluded.folder, analyzed = excluded.analyzed",
                )?;
                for t in fresh {
                    up.execute(params![
                        t.path, t.title, t.artist, t.album, t.genre, t.year, t.duration, t.bpm, t.key, t.camelot,
                        folder, t.added, t.analyzed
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
    /// hand wins over the detected one). Returns the updated track.
    pub fn set_analysis(&self, path: &str, bpm: Option<f64>, key: Option<String>, camelot: Option<String>) -> Option<LibraryTrack> {
        let n = self.run("analysis", |c| {
            c.execute(
                "UPDATE tracks SET analyzed = 1, bpm = COALESCE(?2, bpm), key = COALESCE(?3, key), camelot = COALESCE(?4, camelot)
                 WHERE path = ?1",
                params![path, bpm, key, camelot],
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
    fn analysis_updates_one_track() {
        let db = memory();
        db.merge_folder("/m", &[track("/m/a.mp3", "/m"), track("/m/long.mp3", "/m")]);
        db.run("long", |c| c.execute("UPDATE tracks SET duration = 900 WHERE path = '/m/long.mp3'", []));
        assert_eq!(db.unanalyzed(), [("/m/a.mp3".to_string(), 200.0), ("/m/long.mp3".to_string(), 900.0)]);
        let t = db.set_analysis("/m/a.mp3", Some(124.0), Some("Am".into()), Some("8A".into())).unwrap();
        assert!(t.analyzed);
        assert_eq!((t.bpm, t.camelot.as_deref()), (Some(124.0), Some("8A")));
        assert_eq!(db.unanalyzed().len(), 1);
        assert!(db.set_analysis("/nowhere.mp3", None, None, None).is_none());
        assert!(db.set_bpm("/m/a.mp3", 124.0).is_none(), "no change, no event");
        assert_eq!(db.set_bpm("/m/a.mp3", 125.5).unwrap().bpm, Some(125.5));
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
