//! Playback while a background reader works on the same clip (docs/perf-lanes/decoders.md).
//!
//! `cargo run --release -p assembly-platform --example background_readers -- <file.mp4> [frames]`
//!
//! A "playback" thread reads the clip forward at its frame rate from the start (one source, as
//! the media pool shares it with the monitors) while another thread reads elsewhere:
//!
//! - `alone`: nothing else.
//! - `thumbs, before`: thumbnails (a frame at a random far position every 100 ms) through the
//!   same source as plain requests: what thumbnail jobs did before this lane.
//! - `thumbs, after`: the same inside `with_background(true)`, as thumbnail jobs now run.
//! - `strip, after`: a filmstrip inside `with_background(true)`: thumbnails every 1/16 of the
//!   clip, forward from a random start, one every 100 ms (the frame server runs a clip's
//!   thumbnails in frame order, docs/perf-lanes/thumbdec.md).
//! - `export, before`: an export (exact decoding, sequential from the middle) through the same
//!   source: what an in-app export did before this lane.
//! - `export, after`: the export through a source of its own (`MediaPool::private_pool`).
//!
//! Reported: playback seeks (process-wide decoder restarts minus the export's own first one),
//! late frames (> one frame interval to get), latency, and process CPU per played frame.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use assembly_media::{FrameRequest, SharedSource};
use assembly_time::Tick;

/// Process CPU time (user + system) from `ps` (centisecond resolution).
fn cpu() -> f64 {
    let out = std::process::Command::new("ps").args(["-o", "time=", "-p", &std::process::id().to_string()]).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let mut secs = 0.0;
    for part in s.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().unwrap_or(0.0);
    }
    secs
}

#[derive(Clone, Copy, PartialEq)]
enum Other {
    Alone,
    ThumbsBefore,
    ThumbsAfter,
    StripAfter,
    ExportBefore,
    ExportAfter,
}

fn run(name: &str, open: &dyn Fn() -> SharedSource, frames: usize, other: Other) {
    let src = open();
    let info = src.info().clone();
    let rate = info.frame_rate();
    let n_src = rate.frame_at(info.duration).max(1) as usize;
    let interval = Duration::from_secs_f64(1.0 / rate.as_f64());
    let stop = Arc::new(AtomicBool::new(false));
    // the first frame decoded before the clock starts (session creation is not the point)
    src.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
    let export_src = if other == Other::ExportAfter { open() } else { src.clone() };
    let (g0, c0) = (assembly_codecs::gop_stats(), cpu());
    let bg = {
        let (src, stop) = (export_src, stop.clone());
        std::thread::spawn(move || {
            let mut k = 0usize;
            let mut seed = 0x9e37_79b9_7f4a_7c15u64;
            while !stop.load(Ordering::Relaxed) {
                match other {
                    Other::Alone => std::thread::sleep(Duration::from_millis(5)),
                    Other::ThumbsBefore | Other::ThumbsAfter => {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        let f = (seed % n_src as u64) as i64;
                        let req = FrameRequest { time: rate.tick_of(f), scale: 0.05 };
                        let _ = assembly_media::cancel::with_background(other == Other::ThumbsAfter, || src.video_frame(req));
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Other::StripAfter => {
                        if k.is_multiple_of(16) {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                        }
                        let f = ((seed % n_src as u64) as usize + (k % 16) * n_src / 16) % n_src;
                        let req = FrameRequest { time: rate.tick_of(f as i64), scale: 0.05 };
                        let _ = assembly_media::cancel::with_background(true, || src.video_frame(req));
                        k += 1;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Other::ExportBefore | Other::ExportAfter => {
                        let f = (n_src / 2 + k) % n_src;
                        let _exact = assembly_media::cancel::exact_decoding();
                        let _ = src.video_frame(FrameRequest::full(rate.tick_of(f as i64)));
                        k += 1;
                    }
                }
            }
            k
        })
    };
    let t0 = Instant::now();
    let mut lat = Vec::with_capacity(frames);
    for f in 1..frames {
        let due = t0 + interval * f as u32;
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let t = Instant::now();
        src.video_frame(FrameRequest::full(rate.tick_of((f % n_src) as i64))).unwrap();
        lat.push(t.elapsed().as_secs_f64() * 1e3);
    }
    stop.store(true, Ordering::Relaxed);
    let exported = bg.join().unwrap();
    let (g, c) = (assembly_codecs::gop_stats() - g0, cpu() - c0);
    let late = lat.iter().filter(|&&ms| ms > interval.as_secs_f64() * 1e3).count();
    let mean = lat.iter().sum::<f64>() / lat.len() as f64;
    lat.sort_by(f64::total_cmp);
    let p95 = lat[(lat.len() - 1) * 95 / 100];
    let max = lat[lat.len() - 1];
    // the private export source seeks its own decoder: first request, then each wrap to the start
    let own = if other == Other::ExportAfter { 1 + (n_src / 2 + exported.saturating_sub(1)) / n_src } else { 0 } as u64;
    println!(
        "{name:<16} playback seeks {:>4}  late {:>3}/{}  latency mean {mean:6.2} p95 {p95:6.2} max {max:7.2} ms  CPU {:6.2} ms/frame  bg {:>3} (restarts {:>3})  exported {exported}",
        g.seeks.saturating_sub(own),
        late,
        lat.len(),
        c * 1e3 / lat.len() as f64,
        g.background,
        g.background_seeks
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: background_readers <file> [frames] [rounds]");
    let frames: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(240);
    let rounds: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
    println!("hardware decoding: {:?}", assembly_platform::register());
    let bytes: Arc<[u8]> = std::fs::read(path).unwrap().into();
    let name = path.rsplit('/').next().unwrap_or(path).to_string();
    let open = || assembly_codecs::open_bytes(&name, bytes.clone()).unwrap();
    let probe = open();
    let v = probe.info().video.clone().unwrap();
    println!("{path}: {}x{} @ {:.3} fps, {frames} frames played per case", v.width, v.height, probe.info().frame_rate().as_f64());
    drop(probe);
    for round in 0..rounds {
        println!("round {}", round + 1);
        for (label, other) in [
            ("alone", Other::Alone),
            ("thumbs, before", Other::ThumbsBefore),
            ("thumbs, after", Other::ThumbsAfter),
            ("strip, after", Other::StripAfter),
            ("export, before", Other::ExportBefore),
            ("export, after", Other::ExportAfter),
        ] {
            run(label, &open, frames, other);
        }
    }
}
