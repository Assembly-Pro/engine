//! The last script failure per 3D scene project item, so the inspector status line can show
//! "failed at 0:12" for whatever rendered the scene (Program preview, export).
//!
//! Contract: whoever renders a scene calls [`report`] with the project item id after each
//! load / frame (`Err` with the `SceneError::Script` message, `Ok` on success); the UI reads
//! [`failure`].
// ponytail: one process-wide map keyed by item id (render workers run on other threads and
// have no session); item ids from two open projects can collide. Key by project too if that matters.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

static FAILURES: Mutex<BTreeMap<u64, String>> = Mutex::new(BTreeMap::new());

/// Record the outcome of loading / rendering scene `item`: `Err(msg)` keeps the message,
/// `Ok` clears it.
pub fn report(item: u64, outcome: Result<(), &str>) {
    let mut m = FAILURES.lock().unwrap_or_else(PoisonError::into_inner);
    match outcome {
        Ok(()) => m.remove(&item),
        Err(msg) => m.insert(item, msg.to_string()),
    };
}

/// The last failure message of scene `item` (`failed at frame N: …` / `failed during setup: …`).
pub fn failure(item: u64) -> Option<String> {
    FAILURES.lock().unwrap_or_else(PoisonError::into_inner).get(&item).cloned()
}

// ponytail: one entry per distinct script, never evicted (a few KB each); bound it if Chat
// writes thousands of scripts in one session.
static SCHEMAS: Mutex<BTreeMap<u64, String>> = Mutex::new(BTreeMap::new());

/// Record the controls schema (JSON) the helper reported for a script, keyed by
/// `Scene3d::schema_key` (render workers and background probes have no session; the engine's
/// poll writes it into scenes whose schema is still unknown).
pub fn report_schema(key: u64, json: &str) {
    SCHEMAS.lock().unwrap_or_else(PoisonError::into_inner).insert(key, json.to_string());
}

/// The last controls schema reported for `key`.
pub fn schema(key: u64) -> Option<String> {
    SCHEMAS.lock().unwrap_or_else(PoisonError::into_inner).get(&key).cloned()
}

/// The scene frame `N` of a `failed at frame N: …` message.
pub fn failed_frame(msg: &str) -> Option<u32> {
    msg.strip_prefix("failed at frame ")?.split(':').next()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_and_clears() {
        report(u64::MAX - 7, Err("failed at frame 12: boom"));
        assert_eq!(failure(u64::MAX - 7).as_deref(), Some("failed at frame 12: boom"));
        assert_eq!(failed_frame("failed at frame 12: boom"), Some(12));
        assert_eq!(failed_frame("failed during setup: x"), None);
        report(u64::MAX - 7, Ok(()));
        assert_eq!(failure(u64::MAX - 7), None);
    }
}
