//! Native show defaults. Explicit publication is separate from episode saves and history.
//! The library is owned by session persistence; imported source packages are never written.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Result, Session, commands::bad};

const INSPECT: &str = "podcast.showProfiles.inspect";
const PUBLISH: &str = "podcast.showProfiles.publish";
const FILE: &str = "show-profiles.json";
const MAX_LIBRARY: usize = 8 * 1024 * 1024;
const MAX_DEFAULTS: usize = 64 * 1024;
const MAX_SHOWS: usize = 512;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Library {
    version: u32,
    #[serde(deserialize_with = "unique_profiles")]
    profiles: BTreeMap<String, Profile>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    display_name: String,
    revision: u64,
    defaults: Value,
}

// Reject duplicate IDs instead of silently dropping a stored profile on the next write.
fn unique_profiles<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<BTreeMap<String, Profile>, D::Error> {
    struct Profiles;
    impl<'de> serde::de::Visitor<'de> for Profiles {
        type Value = BTreeMap<String, Profile>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("at most 512 uniquely identified show profiles")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> std::result::Result<Self::Value, M::Error> {
            let mut profiles = BTreeMap::new();
            while let Some((id, profile)) = map.next_entry::<String, Profile>()? {
                if profiles.len() >= MAX_SHOWS || profiles.insert(id, profile).is_some() {
                    return Err(serde::de::Error::custom("duplicate show ID or too many profiles"));
                }
            }
            Ok(profiles)
        }
    }
    deserializer.deserialize_map(Profiles)
}

fn text<'a>(value: &'a Value, field: &str, command: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty() && key.trim() == *key && key.len() <= 512 && !key.chars().any(char::is_control))
        .ok_or_else(|| bad(command, format!("{field} must be exact nonempty text of at most 512 bytes")))
}

pub fn validate_defaults(value: &Value, command: &str) -> Result<()> {
    let object = value.as_object().ok_or_else(|| bad(command, "defaults must contain brand and/or graphics objects"))?;
    if object.keys().any(|key| !matches!(key.as_str(), "brand" | "graphics")) {
        return Err(bad(command, "defaults can contain only brand and graphics"));
    }
    if let Some(brand) = object.get("brand") {
        let brand = brand.as_object().ok_or_else(|| bad(command, "brand must be an object"))?;
        if brand.keys().any(|key| key != "accent")
            || brand.get("accent").is_some_and(|accent| {
                !accent.as_str().is_some_and(|text| text.len() == 7 && text.starts_with('#') && text.bytes().skip(1).all(|c| c.is_ascii_hexdigit()))
            })
        {
            return Err(bad(command, "brand supports only accent in #rrggbb format"));
        }
    }
    if let Some(graphics) = object.get("graphics") {
        let graphics = graphics.as_object().ok_or_else(|| bad(command, "graphics must be an object"))?;
        for (field, values) in graphics {
            if !matches!(field.as_str(), "tiers" | "enabled" | "defaultStyle") {
                return Err(bad(command, "unsupported graphics defaults field"));
            }
            let values = values.as_object().filter(|m| m.len() <= 256).ok_or_else(|| bad(command, "graphics maps must have at most 256 entries"))?;
            for (kind, value) in values {
                let valid = !kind.is_empty()
                    && kind.len() <= 128
                    && kind.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                    && match field.as_str() {
                        "tiers" => value.as_u64().is_some_and(|tier| (1..=3).contains(&tier)),
                        "enabled" => value.is_boolean(),
                        "defaultStyle" => value.as_str().is_some_and(|style| !style.is_empty() && style.len() <= 256 && !style.chars().any(char::is_control)),
                        _ => false,
                    };
                if !valid {
                    return Err(bad(command, format!("invalid graphics {field} entry")));
                }
            }
        }
    }
    if serde_json::to_vec(value).map_err(|e| bad(command, e.to_string()))?.len() > MAX_DEFAULTS {
        return Err(bad(command, "defaults exceed 64 KiB"));
    }
    Ok(())
}

fn read_library(directory: &Path, command: &str) -> Result<Library> {
    let file = match File::open(directory.join(FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Library { version: 1, profiles: BTreeMap::new() }),
        Err(error) => return Err(bad(command, format!("Cannot read show library: {error}"))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_LIBRARY as u64 + 1).read_to_end(&mut bytes).map_err(|e| bad(command, e.to_string()))?;
    if bytes.len() > MAX_LIBRARY {
        return Err(bad(command, "show library exceeds 8 MiB"));
    }
    let library: Library = serde_json::from_slice(&bytes).map_err(|e| bad(command, format!("Invalid show library; preserved without changes: {e}")))?;
    if library.version != 1 || library.profiles.len() > MAX_SHOWS {
        return Err(bad(command, "unsupported show library version or too many shows; preserved without changes"));
    }
    for (key, profile) in &library.profiles {
        text(&json!({"showId":key}), "showId", command)?;
        text(&json!({"displayName":profile.display_name}), "displayName", command)?;
        if profile.revision == 0 {
            return Err(bad(command, "invalid stored show revision"));
        }
        validate_defaults(&profile.defaults, command)?;
    }
    Ok(library)
}

fn response(id: &str, profile: Option<&Profile>) -> Value {
    json!({"version":1,"status":if profile.is_some(){"matched"}else{"missing"},"showId":id,
        "displayName":profile.map(|p|&p.display_name),"revision":profile.map_or(0, |p|p.revision),"defaults":profile.map(|p|&p.defaults)})
}

fn inspect_at(directory: &Path, id: &str) -> Result<Value> {
    let library = read_library(directory, INSPECT)?;
    Ok(response(id, library.profiles.get(id)))
}

fn inspect_name_at(directory: &Path, name: &str) -> Result<Value> {
    let library = read_library(directory, INSPECT)?;
    let mut matches = library.profiles.iter().filter(|(_, profile)| profile.display_name == name);
    match (matches.next(), matches.next()) {
        (Some((id, profile)), None) => Ok(response(id, Some(profile))),
        (first, _) => {
            Ok(json!({"version":1,"status":if first.is_some(){"ambiguous"}else{"missing"},"showId":null,"displayName":name,"revision":0,"defaults":null}))
        }
    }
}

fn publish_at(directory: &Path, id: Option<&str>, name: &str, revision: u64, defaults: &Value) -> Result<Value> {
    validate_defaults(defaults, PUBLISH)?;
    fs::create_dir_all(directory).map_err(|e| bad(PUBLISH, e.to_string()))?;
    // Keep a stable lock inode: never rename/remove this file. The OS releases it on crash.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("show-profiles.lock"))
        .map_err(|e| bad(PUBLISH, format!("Cannot open show library lock: {e}")))?;
    lock.try_lock().map_err(|e| bad(PUBLISH, format!("Cannot lock show library; retry after inspecting it: {e}")))?;
    let mut library = read_library(directory, PUBLISH)?;
    let generated;
    let key = if let Some(id) = id {
        id
    } else {
        if revision != 0 {
            return Err(bad(PUBLISH, "new show profiles require expectedRevision 0"));
        }
        if library.profiles.values().any(|profile| profile.display_name == name) {
            return Err(bad(PUBLISH, "show name already exists; inspect its exact identity before publishing"));
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| bad(PUBLISH, e.to_string()))?;
        generated = format!("show-{:x}-{:x}-{:x}", time.as_nanos(), std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        if library.profiles.contains_key(&generated) {
            return Err(bad(PUBLISH, "show identity collision; retry publication"));
        }
        &generated
    };
    let current = library.profiles.get(key).map_or(0, |profile| profile.revision);
    if current != revision {
        return Err(bad(PUBLISH, format!("show profile changed: expected revision {revision}, current revision {current}; inspect before publishing")));
    }
    if current == 0 && library.profiles.len() >= MAX_SHOWS {
        return Err(bad(PUBLISH, "show library is full"));
    }
    let next = current.checked_add(1).ok_or_else(|| bad(PUBLISH, "show revision is exhausted"))?;
    library.profiles.insert(key.to_string(), Profile { display_name: name.to_string(), revision: next, defaults: defaults.clone() });
    let bytes = serde_json::to_vec_pretty(&library).map_err(|e| bad(PUBLISH, e.to_string()))?;
    if bytes.len() > MAX_LIBRARY {
        return Err(bad(PUBLISH, "show library exceeds 8 MiB"));
    }
    assembly_format::atomic_write(&directory.join(FILE), &bytes).map_err(|e| bad(PUBLISH, format!("Cannot publish show defaults: {e}")))?;
    Ok(response(key, library.profiles.get(key)))
}

pub fn inspect(s: &mut Session, params: &Value) -> Result<Value> {
    inspect_for(s, params)
}

pub fn inspect_for(s: &Session, params: &Value) -> Result<Value> {
    let id = text(params, "showId", INSPECT)?;
    let persistence = s.persistence.as_ref().ok_or_else(|| bad(INSPECT, "native show library requires session persistence"))?;
    inspect_at(&persistence.data_dir, id)
}

pub fn inspect_by_exact_name(s: &Session, name: &str) -> Result<Value> {
    text(&json!({"displayName":name}), "displayName", INSPECT)?;
    let persistence = s.persistence.as_ref().ok_or_else(|| bad(INSPECT, "native show library requires session persistence"))?;
    inspect_name_at(&persistence.data_dir, name)
}

pub fn publish(s: &mut Session, params: &Value) -> Result<Value> {
    let id = if params.get("showId").is_some_and(|value| !value.is_null()) { Some(text(params, "showId", PUBLISH)?) } else { None };
    let name = text(params, "displayName", PUBLISH)?;
    let revision = params
        .get("expectedRevision")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad(PUBLISH, "expectedRevision must be an unsigned integer (0 creates a show profile)"))?;
    let defaults = params.get("defaults").ok_or_else(|| bad(PUBLISH, "defaults is required"))?;
    let persistence = s.persistence.as_ref().ok_or_else(|| bad(PUBLISH, "native show library requires session persistence"))?;
    publish_at(&persistence.data_dir, id, name, revision, defaults)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            Self(crate::temp_dir().join(format!("assembly-show-profiles-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))))
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn defaults() -> Value {
        json!({"brand":{"accent":"#12Abef"},"graphics":{"tiers":{"chart":1},"enabled":{"title_card":false},"defaultStyle":{"chart":"minimal"}}})
    }

    #[test]
    fn inspect_is_read_only_and_matches_exact_identity() {
        let dir = TestDir::new();
        assert_eq!(inspect_at(&dir.0, "show-a").unwrap()["revision"], 0);
        assert_eq!(inspect_name_at(&dir.0, "A Show").unwrap()["status"], "missing");
        assert!(!dir.0.exists());
        publish_at(&dir.0, Some("show-a"), "A Show", 0, &defaults()).unwrap();
        let before = fs::read(dir.0.join(FILE)).unwrap();
        assert_eq!(inspect_at(&dir.0, "show-a").unwrap()["defaults"], defaults());
        assert_eq!(inspect_at(&dir.0, "SHOW-A").unwrap()["status"], "missing");
        assert_eq!(inspect_name_at(&dir.0, "A Show").unwrap()["showId"], "show-a");
        assert_eq!(inspect_name_at(&dir.0, "a show").unwrap()["status"], "missing");
        assert_eq!(fs::read(dir.0.join(FILE)).unwrap(), before);
    }

    #[test]
    fn stable_id_create_revision_and_unrelated_show_preservation() {
        let dir = TestDir::new();
        let created = publish_at(&dir.0, None, "A Show", 0, &defaults()).unwrap();
        let id = created["showId"].as_str().unwrap();
        assert!(id.starts_with("show-"));
        assert!(publish_at(&dir.0, None, "A Show", 0, &defaults()).is_err());
        publish_at(&dir.0, Some("show-b"), "B Show", 0, &json!({})).unwrap();
        let before = fs::read(dir.0.join(FILE)).unwrap();
        assert!(publish_at(&dir.0, Some(id), "A Show", 0, &json!({})).is_err());
        assert_eq!(fs::read(dir.0.join(FILE)).unwrap(), before);
        assert_eq!(publish_at(&dir.0, Some(id), "Renamed Show", 1, &json!({})).unwrap()["revision"], 2);
        assert_eq!(inspect_name_at(&dir.0, "Renamed Show").unwrap()["showId"], id);
        assert_eq!(inspect_at(&dir.0, "show-b").unwrap()["revision"], 1);
    }

    #[test]
    fn ambiguous_names_never_select_a_profile() {
        let dir = TestDir::new();
        publish_at(&dir.0, Some("a"), "Same Name", 0, &defaults()).unwrap();
        publish_at(&dir.0, Some("b"), "Same Name", 0, &json!({})).unwrap();
        let result = inspect_name_at(&dir.0, "Same Name").unwrap();
        assert_eq!(result["status"], "ambiguous");
        assert!(result["showId"].is_null());
        assert!(result["defaults"].is_null());
    }

    #[test]
    fn malformed_unknown_version_and_oversized_libraries_are_preserved() {
        let dir = TestDir::new();
        fs::create_dir_all(&dir.0).unwrap();
        for bytes in [
            b"broken".to_vec(),
            br#"{"version":2,"profiles":{}}"#.to_vec(),
            br#"{"version":1,"profiles":{"a":{"displayName":"A","revision":1,"defaults":{}},"a":{"displayName":"B","revision":1,"defaults":{}}}}"#.to_vec(),
            vec![b' '; MAX_LIBRARY + 1],
        ] {
            fs::write(dir.0.join(FILE), &bytes).unwrap();
            assert!(inspect_at(&dir.0, "a").is_err());
            assert!(publish_at(&dir.0, Some("a"), "A", 0, &defaults()).is_err());
            assert_eq!(fs::read(dir.0.join(FILE)).unwrap(), bytes);
        }
    }

    #[test]
    fn lock_contention_rejects_without_overwriting_and_recovers() {
        let dir = TestDir::new();
        publish_at(&dir.0, Some("a"), "A", 0, &defaults()).unwrap();
        let lock = File::options().read(true).write(true).open(dir.0.join("show-profiles.lock")).unwrap();
        lock.try_lock().unwrap();
        let before = fs::read(dir.0.join(FILE)).unwrap();
        assert!(publish_at(&dir.0, Some("a"), "A", 1, &json!({})).is_err());
        assert_eq!(fs::read(dir.0.join(FILE)).unwrap(), before);
        assert_eq!(inspect_at(&dir.0, "a").unwrap()["revision"], 1);
        drop(lock);
        assert_eq!(publish_at(&dir.0, Some("a"), "A", 1, &json!({})).unwrap()["revision"], 2);
    }

    #[test]
    fn concurrent_updates_cannot_lose_a_revision() {
        let dir = TestDir::new();
        publish_at(&dir.0, Some("a"), "A", 0, &defaults()).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let workers: Vec<_> = (0..4)
            .map(|n| {
                let path = dir.0.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    publish_at(&path, Some("a"), "A", 1, &json!({"graphics":{"tiers":{"chart":n % 3 + 1}}})).is_ok()
                })
            })
            .collect();
        assert_eq!(workers.into_iter().filter_map(|worker| worker.join().ok()).filter(|success| *success).count(), 1);
        assert_eq!(inspect_at(&dir.0, "a").unwrap()["revision"], 2);
        assert!(!fs::read_dir(&dir.0).unwrap().any(|file| file.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    }

    #[test]
    fn hostile_params_and_unsupported_defaults_reject_before_writing() {
        let dir = TestDir::new();
        for value in [
            json!({"brand":{"path":"/source"}}),
            json!({"brand":{"accent":"#xyz123"}}),
            json!({"graphics":{"tiers":{"chart":4}}}),
            json!({"graphics":{"enabled":{"chart":1}}}),
            json!({"graphics":{"defaultStyle":{"chart":null}}}),
            json!({"graphics":{"unknown":{}}}),
            json!({"transcript":{}}),
            json!([]),
        ] {
            assert!(publish_at(&dir.0, Some("a"), "A", 0, &value).is_err());
            assert!(!dir.0.exists());
        }
        for value in [json!({}), json!({"showId":""}), json!({"showId":" A"}), json!({"showId":"a\n"}), json!({"showId":"a".repeat(513)})] {
            assert!(text(&value, "showId", INSPECT).is_err());
        }
    }
}
