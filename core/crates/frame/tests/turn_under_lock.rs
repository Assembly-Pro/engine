//! A frame turn must finish while every worker of rayon's global pool is blocked on a lock the
//! turning thread holds: a decoder cache turns phone frames under its lock while render workers
//! wait on it. Turning on the global pool deadlocked vertical phone-footage exports.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use assembly_frame::VideoFrame;

#[test]
fn a_turn_under_a_lock_the_global_pool_waits_on_finishes() {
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
            let f = VideoFrame::rgba8(64, 48, vec![7; 64 * 48 * 4]).rotated(1);
            done_tx.send((f.width, f.height)).unwrap();
            drop(guard);
        })
    };
    let turned = done_rx.recv_timeout(Duration::from_secs(20));
    assert_eq!(turned, Ok((48, 64)), "the turn waited on the blocked global pool (deadlock)");
    holder.join().unwrap();
}

/// A render worker (of any rayon pool) that holds a decoder cache's lock must finish its turn
/// without running its pool's queued jobs meanwhile: those wait for the lock it holds. `install`
/// on the turn pool from that worker let it pick them up while it waited, and vertical phone
/// exports froze at 0% CPU (T-11, 2026-11-28).
#[test]
fn a_turn_on_a_render_worker_holding_a_lock_finishes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let held = Arc::new(AtomicBool::new(false));
    let render = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        render.install(|| {
            held.store(true, Ordering::SeqCst);
            // a render job queued on this worker that waits for the "lock" this worker holds
            let waiter = held.clone();
            rayon::spawn(move || {
                while waiter.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            let f = VideoFrame::rgba8(64, 48, vec![7; 64 * 48 * 4]).rotated(1);
            held.store(false, Ordering::SeqCst);
            let _ = done_tx.send((f.width, f.height));
        });
    });
    let turned = done_rx.recv_timeout(Duration::from_secs(20));
    assert_eq!(turned, Ok((48, 64)), "the turn ran the worker's queued job while holding the lock (deadlock)");
}
