//! Long tracks on disk: the temporary files and the thread that keeps the
//! right chunks of them in memory.
//!
//! Every [`TICK_MS`] the thread looks at each streamed track: chunks a deck
//! played near (or asked for and did not have) in the last
//! [`RECENT_TICKS`] keep [`KEEP_BEHIND_SECS`] before them and
//! [`KEEP_AHEAD_SECS`] after them in memory, cue points keep
//! [`KEEP_AFTER_MARK_SECS`] after them, and the rest is let go. A deck reads
//! silence where a chunk is missing, which only happens for a moment after a
//! jump to a place with no cue point.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, Weak};
use std::time::Duration;

use crate::track::Track;

pub(crate) const KEEP_BEHIND_SECS: f64 = 20.0;
pub(crate) const KEEP_AHEAD_SECS: f64 = 40.0;
pub(crate) const KEEP_AFTER_MARK_SECS: f64 = 2.0;
/// Half a second.
pub(crate) const RECENT_TICKS: u32 = 50;
const TICK_MS: u64 = 10;

static TICK: AtomicU32 = AtomicU32::new(1 << 20);
static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static LIVE: Mutex<Vec<Weak<Track>>> = Mutex::new(Vec::new());
static STARTED: Once = Once::new();
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

/// The spill thread's clock, in ticks.
#[inline]
pub(crate) fn now() -> u32 {
    TICK.load(Ordering::Relaxed)
}

/// Where streamed tracks keep their temporary files (by default a folder
/// in the system's temporary directory). Files left there by a crash are
/// removed.
pub fn set_dir(dir: PathBuf) {
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|x| x == "pcm") {
                // An open file of another copy of the program cannot be
                // removed on Windows, and stays readable elsewhere.
                let _ = fs::remove_file(e.path());
            }
        }
    }
    *DIR.lock().unwrap() = Some(dir);
}

pub(crate) fn dir() -> PathBuf {
    DIR.lock().unwrap().clone().unwrap_or_else(|| std::env::temp_dir().join("dj-mode-stream"))
}

/// Let the spill thread look after `track`.
pub(crate) fn register(track: &Arc<Track>) {
    #[cfg(test)]
    if MANUAL.with(|m| m.get()) {
        return;
    }
    LIVE.lock().unwrap().push(Arc::downgrade(track));
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("track-spill".into()).spawn(run) {
            log::error!("cannot start the stream thread: {e}");
        }
    });
}

fn run() {
    let mut want = Vec::new();
    loop {
        std::thread::sleep(Duration::from_millis(TICK_MS));
        let now = TICK.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let live: Vec<Arc<Track>> = {
            let mut l = LIVE.lock().unwrap();
            l.retain(|w| w.strong_count() > 0);
            l.iter().filter_map(Weak::upgrade).collect()
        };
        for t in &live {
            if let Some(c) = t.chunks() {
                c.tend(t.sample_rate, now, &mut want);
            }
        }
        // A track let go of everywhere else is freed here, off the audio
        // thread.
        drop(live);
    }
}

/// A new file in `dir` that disappears when closed (or when the program
/// ends, however it ends).
pub(crate) fn temp_file(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let name = format!("{}-{}.pcm", std::process::id(), NEXT_FILE.fetch_add(1, Ordering::Relaxed));
    let path = dir.join(name);
    let mut o = OpenOptions::new();
    o.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        o.attributes(FILE_ATTRIBUTE_TEMPORARY).custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = o.open(&path)?;
    #[cfg(unix)]
    fs::remove_file(&path)?;
    Ok(file)
}

fn bytes(s: &[f32]) -> &[u8] {
    // SAFETY: any f32 is four plain bytes; the file is only read back here.
    unsafe { std::slice::from_raw_parts(s.as_ptr() as *const u8, std::mem::size_of_val(s)) }
}

fn bytes_mut(s: &mut [f32]) -> &mut [u8] {
    // SAFETY: as above, and any four bytes are some f32.
    unsafe { std::slice::from_raw_parts_mut(s.as_mut_ptr() as *mut u8, std::mem::size_of_val(s)) }
}

pub(crate) fn write_at(file: &File, data: &[f32], offset: u64) -> io::Result<()> {
    let buf = bytes(data);
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            match file.seek_write(&buf[done..], offset + done as u64) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

pub(crate) fn read_at(file: &File, out: &mut [f32], offset: u64) -> io::Result<()> {
    let buf = bytes_mut(out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            match file.seek_read(&mut buf[done..], offset + done as u64) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static MANUAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// For tests on this thread: streamed tracks are tended by hand, not by the
/// spill thread, and their files go to a test folder.
#[cfg(test)]
pub(crate) fn test_dir() -> Manual {
    MANUAL.with(|m| m.set(true));
    DIR.lock().unwrap().get_or_insert_with(|| std::env::temp_dir().join("dj-mode-stream-test"));
    Manual
}

#[cfg(test)]
pub(crate) struct Manual;

#[cfg(test)]
impl Drop for Manual {
    fn drop(&mut self) {
        MANUAL.with(|m| m.set(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_vanish_and_read_back() {
        let dir = std::env::temp_dir().join(format!("dj-spill-{}", std::process::id()));
        let f = temp_file(&dir).unwrap();
        let data: Vec<f32> = (0..1000).map(|i| i as f32 * 0.5).collect();
        write_at(&f, &data, 4000).unwrap();
        let mut back = vec![0.0f32; 1000];
        read_at(&f, &mut back, 4000).unwrap();
        assert_eq!(back, data);
        #[cfg(unix)]
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "no name on disk");
        drop(f);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "gone when closed");
        fs::remove_dir(&dir).unwrap();
    }
}
