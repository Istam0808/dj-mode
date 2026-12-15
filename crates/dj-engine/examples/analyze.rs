//! Decode and analyse audio files from the command line:
//! `cargo run -p dj-engine --release --example analyze -- song.mp3 …`

use std::path::Path;
use std::time::Instant;

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: analyze <audio files…>");
        std::process::exit(2);
    }
    for f in files {
        let path = Path::new(&f);
        let meta = dj_engine::meta::read_meta(path);
        let t0 = Instant::now();
        let track = match dj_engine::decode::decode_file(path) {
            Ok(t) => t,
            Err(e) => {
                println!("{f}: {e}");
                continue;
            }
        };
        let decode = t0.elapsed();
        let t1 = Instant::now();
        let (a, wf) = dj_engine::analysis::analyze(&track);
        let analyse = t1.elapsed();
        println!("{}", path.file_name().unwrap().to_string_lossy());
        println!("  tags      : {} — {}", meta.artist, meta.title);
        println!("  audio     : {:.1} s, {} Hz", track.duration(), track.sample_rate);
        match a.grid {
            Some(g) => println!("  bpm       : {:.2}  (first beat {:.3} s)", g.bpm, g.first_beat),
            None => println!("  bpm       : —"),
        }
        match a.key {
            Some(k) => println!("  key       : {} / {}", k.name(), k.camelot()),
            None => println!("  key       : —"),
        }
        println!("  loudness  : {:.1} dBFS, first sound {:.3} s", a.loudness_db, a.first_sound);
        println!("  waveform  : {} bins at {:.1}/s", wf.bins(), wf.rate);
        println!("  time      : decode {decode:.0?}, analyse {analyse:.0?}");
    }
}
