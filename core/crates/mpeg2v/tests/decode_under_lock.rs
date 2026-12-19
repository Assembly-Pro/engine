//! MPEG-2 slice decoding must finish while every worker of rayon's global pool is blocked on a
//! lock the decoding thread holds: a media source decodes under its lock while render workers
//! wait on it. Decoding slice rows on the global pool deadlocked exports of MPEG-2 footage.

mod common;

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use common::Spec;

const SMALL: Spec = Spec {
    name: "m2v_lock_320x180",
    lavfi: "testsrc2=size=320x180:rate=30",
    frames: 2,
    enc: &["-c:v", "mpeg2video", "-g", "1", "-b:v", "4M"],
    pix_fmt: "yuv420p",
};

#[test]
fn a_decode_under_a_lock_the_global_pool_waits_on_finishes() {
    let ff = assembly_testkit::require_ffmpeg!();
    let es = std::fs::read(common::make(&ff, &SMALL).expect("fixture")).unwrap();
    let lock = Arc::new(Mutex::new(()));
    let (done_tx, done_rx) = mpsc::channel();
    let holder = {
        let lock = lock.clone();
        std::thread::spawn(move || {
            let guard = lock.lock().unwrap();
            // every global worker blocks on the lock this thread holds
            for _ in 0..rayon::current_num_threads() {
                let lock = lock.clone();
                rayon::spawn(move || drop(lock.lock().unwrap()));
            }
            std::thread::sleep(Duration::from_millis(200));
            let mut d = assembly_mpeg2v::Decoder::new();
            d.set_threads(true);
            let mut n = 0;
            for (i, r) in assembly_mpeg2v::access_units(&es).iter().enumerate() {
                n += d.decode(&es[r.clone()], i as i64).map_or(0, |v| v.len());
            }
            n += d.flush().len();
            done_tx.send(n).unwrap();
            drop(guard);
        })
    };
    let decoded = done_rx.recv_timeout(Duration::from_secs(20));
    assert_eq!(decoded, Ok(2), "slice decoding waited on the blocked global pool (deadlock)");
    holder.join().unwrap();
}

/// A render worker (of any rayon pool) that holds a source's lock must finish decoding without
/// running its pool's queued jobs meanwhile: those wait for the lock it holds (`install` from a
/// worker lets it pick them up while it waits; same family as T-11).
#[test]
fn a_decode_on_a_render_worker_holding_a_lock_finishes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let ff = assembly_testkit::require_ffmpeg!();
    let es = std::fs::read(common::make(&ff, &SMALL).expect("fixture")).unwrap();
    let held = Arc::new(AtomicBool::new(false));
    let render = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        render.install(|| {
            held.store(true, Ordering::SeqCst);
            let waiter = held.clone();
            rayon::spawn(move || {
                while waiter.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            let mut d = assembly_mpeg2v::Decoder::new();
            d.set_threads(true);
            let mut n = 0;
            for (i, r) in assembly_mpeg2v::access_units(&es).iter().enumerate() {
                n += d.decode(&es[r.clone()], i as i64).map_or(0, |v| v.len());
            }
            n += d.flush().len();
            held.store(false, Ordering::SeqCst);
            let _ = done_tx.send(n);
        });
    });
    let decoded = done_rx.recv_timeout(Duration::from_secs(20));
    assert_eq!(decoded, Ok(2), "the decode ran the worker's queued job while holding the lock (deadlock)");
}
