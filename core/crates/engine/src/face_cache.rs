//! Faces found on a program frame, kept per source file and source time, so a caption call or a rebuild that
//! looks at the same frames again reuses them instead of rendering and searching each frame again (faces do not
//! change when captions change).
//!
//! A frame is cached only when one footage file clip is all that is drawn there (one enabled clip on the enabled
//! video tracks, no transition over it; a nest of such a sequence too, as on a review timeline of shorts): the key
//! is that clip's source time plus everything that places its picture in the frame (each clip's effects and their
//! time, speed and hold settings on the way down, the frame sizes and the render scale). Any other frame (pages,
//! titles, several layers) is looked at as before. The faces are the face finder's own boxes (shares of the
//! frame) before any filtering, so the results are the same as a fresh look. Kept in memory for the process and
//! on disk at `<media cache>/Faces/<file>.<key>.json` (none in tests, on the web).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use assembly_project::{MediaRef, Sequence, TrackItem};
use assembly_time::Tick;

use crate::Session;

/// Bump when what a key covers or the stored faces change (old files are then ignored).
const VERSION: u32 = 1;

/// Per cache file: the faces by frame key, and whether it has entries not yet written.
static FILES: Mutex<Option<HashMap<PathBuf, (HashMap<String, Vec<[f32; 4]>>, bool)>>> = Mutex::new(None);

/// The cache file and the key of the frame at `t` of `q`, rendered `scale` times its size; None when the frame is
/// not one footage clip alone (seen directly or through nested sequences of one clip each), or there is no cache here.
pub(crate) fn key(s: &Session, q: &Sequence, t: Tick, scale: f32) -> Option<(PathBuf, String)> {
    if cfg!(test) || cfg!(target_arch = "wasm32") {
        return None;
    }
    let mut chain = format!("{}x{}|{scale:.5}", q.settings.width, q.settings.height);
    let path = leaf(s, q, t, 0, &mut chain)?;
    Some((cache_file(s, &path)?, format!("{:016x}", fnv(&chain))))
}

/// The footage file drawn alone at `t` of `q` (through nests of one clip, at most 4 deep); `chain` gets each clip's
/// look on the way down and the footage's source time.
fn leaf(s: &Session, q: &Sequence, t: Tick, depth: usize, chain: &mut String) -> Option<String> {
    if depth > 4 || !q.stacks.is_empty() {
        return None;
    }
    let mut on: Vec<(&assembly_project::Track, &TrackItem)> = vec![];
    for tr in q.video_tracks.iter().filter(|tr| tr.enabled) {
        on.extend(tr.items.iter().filter(|c| c.enabled && c.start <= t && t < c.end()).map(|c| (tr, c)));
    }
    let [(tr, c)] = on[..] else { return None };
    if tr.transitions.iter().any(|x| x.start <= t && t < x.start + x.duration) {
        return None;
    }
    // the clip as it draws, less where it sits on the timeline and what does not change the picture
    let mut look = serde_json::to_value(c).ok()?;
    let o = look.as_object_mut()?;
    for k in [
        "id",
        "item",
        "name",
        "label",
        "start",
        "duration",
        "source_in",
        "link",
        "group",
        "markers",
        "gain_db",
        "essential",
        "source_channels",
        "maintain_pitch",
    ] {
        o.remove(k);
    }
    let at = c.source_time_at(t);
    chain.push_str(&format!("|{}|{}|{look}", at.0, c.effect_time_at(t).0));
    let item = s.project.item(c.item)?;
    if let Some(nest) = item.as_sequence() {
        chain.push_str(&format!("|nest {}x{}", nest.settings.width, nest.settings.height));
        return leaf(s, nest, at, depth + 1, chain);
    }
    match &item.as_media()?.media {
        MediaRef::File { path } => Some(path.clone()),
        _ => None,
    }
}

/// The faces cached for `key` in `file`.
pub(crate) fn get(file: &PathBuf, key: &str) -> Option<Vec<[f32; 4]>> {
    let mut g = FILES.lock().ok()?;
    let files = g.get_or_insert_with(HashMap::new);
    let entry = files.entry(file.clone()).or_insert_with(|| (load(file), false));
    entry.0.get(key).cloned()
}

/// Keeps the faces found for `key` (written by [`flush`]).
pub(crate) fn put(file: PathBuf, key: String, faces: Vec<[f32; 4]>) {
    let Ok(mut g) = FILES.lock() else { return };
    let files = g.get_or_insert_with(HashMap::new);
    let entry = files.entry(file.clone()).or_insert_with(|| (load(&file), false));
    entry.0.insert(key, faces);
    entry.1 = true;
}

/// Writes the cache files with new entries.
pub(crate) fn flush() {
    let Ok(mut g) = FILES.lock() else { return };
    for (file, (map, dirty)) in g.iter_mut().flatten() {
        if !*dirty {
            continue;
        }
        let _ = file.parent().map(std::fs::create_dir_all);
        let tmp = file.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_string(map).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, file).is_ok() {
            *dirty = false;
        }
    }
}

fn load(file: &PathBuf) -> HashMap<String, Vec<[f32; 4]>> {
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// `<media cache>/Faces/<file name>.<real path, size, modified time>.json`.
fn cache_file(s: &Session, path: &str) -> Option<PathBuf> {
    // the file itself (a link to it, or the same file reached another way, shares its faces)
    let real = std::fs::canonicalize(path).map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned());
    let m = std::fs::metadata(&real).ok()?;
    let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let h = fnv(&format!("{real}\n{}\n{t}\n{VERSION}", m.len()));
    let name = std::path::Path::new(path).file_name().map_or_else(|| "media".into(), |n| n.to_string_lossy().into_owned());
    let dir = s.media_cache_dir().or_else(|| crate::autosave::default_data_dir().map(|d| d.join("Media Cache")))?;
    Some(dir.join("Faces").join(format!("{name}.{h:016x}.json")))
}

fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}
