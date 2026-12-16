//! On-disk cache of analysis results, keyed by file path, size and mtime,
//! so a track is analysed once and loads instantly afterwards.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dj_engine::analysis::{Analysis, Waveform};
use serde::{Deserialize, Serialize};

/// Bump when analysis algorithms change, to invalidate old results.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    analysis: Analysis,
    waveform_rate: f64,
}

/// FNV-1a, 64 bit: tiny and stable across versions and platforms.
pub(crate) fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in *p {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn key(path: &Path) -> Option<String> {
    let md = fs::metadata(path).ok()?;
    let mtime = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let h = fnv1a(&[
        path.to_string_lossy().as_bytes(),
        &md.len().to_le_bytes(),
        &mtime.to_le_bytes(),
        &VERSION.to_le_bytes(),
    ]);
    Some(format!("{h:016x}"))
}

fn files(dir: &Path, path: &Path) -> Option<(PathBuf, PathBuf)> {
    let k = key(path)?;
    Some((dir.join(format!("{k}.json")), dir.join(format!("{k}.wf"))))
}

/// Analysis only (cheap): used to fill BPM/key columns in the browser.
pub fn load_analysis(dir: &Path, path: &Path) -> Option<Analysis> {
    let (json, _) = files(dir, path)?;
    let entry: Entry = serde_json::from_slice(&fs::read(json).ok()?).ok()?;
    Some(entry.analysis)
}

pub fn load(dir: &Path, path: &Path) -> Option<(Analysis, Waveform)> {
    let (json, wf) = files(dir, path)?;
    let entry: Entry = serde_json::from_slice(&fs::read(json).ok()?).ok()?;
    let data = fs::read(wf).ok()?;
    Some((entry.analysis, Waveform { rate: entry.waveform_rate, data }))
}

pub fn store(dir: &Path, path: &Path, analysis: &Analysis, waveform: &Waveform) {
    let Some((json, wf)) = files(dir, path) else { return };
    let entry = Entry { analysis: analysis.clone(), waveform_rate: waveform.rate };
    let ok = serde_json::to_vec(&entry)
        .ok()
        .map(|b| fs::write(&json, b).is_ok() && fs::write(&wf, &waveform.data).is_ok())
        .unwrap_or(false);
    if !ok {
        log::warn!("could not cache analysis for {}", path.display());
    }
}
