//! Settings: schema, persistence, defaults, migration, validation, and every engine-side behaviour
//! the settings drive.

use std::path::Path;

use assembly_project::{ItemId, Label, ParamValue};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};

use crate::Session;
use crate::autosave::Preferences;
use crate::media_test_util::tmp_dir;
use crate::settings::{self, Kind};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn set(s: &mut Session, key: &str, value: Value) {
    s.execute("prefs.set", json!({"key": key, "value": value})).unwrap_or_else(|e| panic!("{key}: {e}"));
}

fn write_png(path: &Path, w: u32, h: u32) {
    image::RgbaImage::from_pixel(w, h, image::Rgba([200, 40, 40, 255])).save(path).unwrap();
}

/// Import a `w`×`h` PNG; returns its item.
fn import_png(s: &mut Session, dir: &Path, name: &str, w: u32, h: u32) -> ItemId {
    let p = dir.join(name);
    write_png(&p, w, h);
    let r = s.execute("file.import", json!({"paths": [p.to_string_lossy()]})).unwrap();
    ItemId(r["items"][0].as_u64().unwrap_or_else(|| panic!("{r}")))
}

#[test]
fn categories_follow_premiere_order() {
    let ids: Vec<&str> = settings::categories().iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "general",
            "appearance",
            "audio",
            "audioHardware",
            "autoSave",
            "color",
            "graphics",
            "labels",
            "media",
            "mediaAnalysis",
            "mediaCache",
            "memory",
            "playback",
            "plugins",
            "timeline",
            "trim",
            "ai",
            "updates"
        ]
    );
}

#[test]
fn every_schema_key_exists_with_a_valid_default() {
    let p = Preferences::default();
    let keys = p.keys();
    let fields = settings::fields();
    assert!(fields.len() > 140, "{} fields", fields.len());
    let mut seen = std::collections::HashSet::new();
    for (cat, f) in fields {
        assert!(seen.insert(f.key), "duplicate {}", f.key);
        assert!(f.key.starts_with(&format!("{cat}.")), "{} is not under {cat}", f.key);
        let v = p.get(f.key).unwrap_or_else(|| panic!("no preference {}", f.key));
        assert!(keys.iter().any(|k| k == f.key), "{} not a leaf key", f.key);
        settings::validate(f.key, &v).unwrap_or_else(|e| panic!("default of {}: {e}", f.key));
        match f.kind {
            Kind::Bool => assert!(v.is_boolean(), "{}", f.key),
            Kind::Int { .. } | Kind::Float { .. } => assert!(v.is_number(), "{}", f.key),
            Kind::Duration { unit_key } => assert!(v.is_number() && p.get(unit_key).is_some(), "{}", f.key),
            _ => {}
        }
        if let Some(by) = f.enabled_by {
            assert!(p.get(by).is_some_and(|v| v.is_boolean()), "{} enabled by {by}", f.key);
        }
    }
    // The reference editor's factory defaults
    assert_eq!(p.get("timeline.videoTransitionDuration"), Some(json!(30.0)));
    assert_eq!(p.get("timeline.videoTransitionUnit"), Some(json!("frames")));
    assert_eq!(p.get("timeline.stillImageDuration"), Some(json!(5.0)));
    assert_eq!(p.get("playback.stepManyFrames"), Some(json!(5)));
    assert_eq!(p.get("media.indeterminateTimebase"), Some(json!("29.97df")));
    assert_eq!(p.get("labels.colors.violet.color"), Some(json!("#380ea7")));
    assert_eq!(p.get("labels.defaults.movie"), Some(json!("Iris")));
    assert_eq!(p.get("audioHardware.bufferSize"), Some(json!(512)));
    assert_eq!(p.version, settings::PREFS_VERSION);
}

#[test]
fn prefs_persist_through_the_data_directory() {
    let dir = tmp_dir("prefs-persist");
    let mut s = Session::default();
    s.start_autosave(crate::autosave::AutosaveConfig::new(&dir)).unwrap();
    s.execute(
        "prefs.set",
        json!({"values": {"timeline.stillImageDuration": 3, "appearance.colorTheme": "light", "labels.colors.rose.name": "Hero", "audioHardware.sampleRate": "96000"}}),
    )
    .unwrap();
    s.shutdown();
    let file: Value = serde_json::from_slice(&std::fs::read(dir.join("preferences.json")).unwrap()).unwrap();
    assert_eq!(file["version"], settings::PREFS_VERSION);
    assert_eq!(file["timeline"]["stillImageDuration"], 3.0);

    let mut s2 = Session::default();
    s2.start_autosave(crate::autosave::AutosaveConfig::new(&dir)).unwrap();
    assert_eq!(s2.prefs.timeline.still_image_duration, 3.0);
    assert_eq!(s2.prefs.appearance.color_theme, "light");
    assert_eq!(s2.prefs.labels.name(Label::Rose), "Hero");
    assert_eq!(s2.prefs.audio_hardware.sample_rate, 96_000);
    let got = s2.execute("prefs.get", json!({"key": "labels.colors.rose.name"})).unwrap();
    assert_eq!(got, "Hero");
    s2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v1_preferences_migrate_and_bad_values_are_repaired() {
    let dir = tmp_dir("prefs-migrate");
    let path = dir.join("preferences.json");
    // a v1 file: only the old groups, no version
    let v1 = json!({
        "autoSave": {"enabled": false, "intervalMinutes": 9, "maxVersions": 3},
        "playback": {"prerollSeconds": 4, "postrollSeconds": 1},
        "trim": {"largeTrimOffset": 12, "playheadDeterminesLoop": true},
        "media": {"enableProxies": true},
        "guides": {"templates": [{"name": "T", "guides": [{"vertical": true, "position": 10.0}]}]}
    });
    std::fs::write(&path, serde_json::to_vec(&v1).unwrap()).unwrap();
    let p = Preferences::load(&path);
    assert_eq!(p.version, settings::PREFS_VERSION);
    assert!(!p.auto_save.enabled);
    assert_eq!((p.auto_save.interval_minutes, p.auto_save.max_versions), (9, 3));
    assert_eq!((p.playback.preroll_seconds, p.playback.postroll_seconds), (4.0, 1.0));
    assert_eq!(p.playback.step_many_frames, 5, "new key gets its default");
    assert_eq!((p.trim.large_trim_offset, p.trim.playhead_determines_loop), (12, true));
    assert!(p.media.enable_proxies);
    assert_eq!(p.media.default_media_scaling, "none");
    assert_eq!(p.guides.templates[0].name, "T");
    assert_eq!(p.timeline, settings::TimelinePrefs::default());
    assert_eq!(p.labels.colors.len(), 16);

    // values a hand-edited (or future) file may carry are repaired, not fatal
    let bad = json!({
        "version": 2,
        "timeline": {"autoScroll": "sideways", "stillImageDuration": -4, "stillImageUnit": "fortnights", "videoTransitionDuration": 1e9},
        "appearance": {"highlightColor": "blue"},
        "memory": {"frameCacheMb": 1},
        "labels": {"colors": {"violet": {"name": "Purple-ish", "color": "#zzzzzz"}, "nope": {"name": "x", "color": "#000000"}}},
        "unknownCategory": {"x": 1}
    });
    std::fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
    let p = Preferences::load(&path);
    assert_eq!(p.timeline.auto_scroll, "pageScroll");
    assert_eq!(p.timeline.still_image_unit, "seconds");
    assert_eq!(p.timeline.still_image_duration, 0.01);
    assert_eq!(p.timeline.video_transition_duration, 100_000.0);
    assert_eq!(p.appearance.highlight_color, settings::DEFAULT_HIGHLIGHT);
    assert_eq!(p.memory.frame_cache_mb, 64);
    assert_eq!(p.labels.name(Label::Violet), "Purple-ish");
    assert_eq!(p.labels.rgb(Label::Violet), Label::Violet.rgb());
    assert!(!p.labels.colors.contains_key("nope"));
    // a broken file falls back to defaults
    std::fs::write(&path, b"{not json").unwrap();
    assert_eq!(Preferences::load(&path), Preferences::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prefs_set_validates_and_reset_works_per_category() {
    let mut s = Session::default();
    let e = s.execute("prefs.set", json!({"key": "timeline.autoScroll", "value": "sideways"})).unwrap_err().to_string();
    assert!(e.contains("noScroll"), "{e}");
    assert!(s.execute("prefs.set", json!({"key": "appearance.highlightColor", "value": "blue"})).is_err());
    assert!(s.execute("prefs.set", json!({"key": "timeline.stillImageUnit", "value": "weeks"})).is_err());
    assert!(s.execute("prefs.set", json!({"key": "labels.defaults.movie", "value": "Chartreuse"})).is_err());
    assert!(s.execute("prefs.set", json!({"key": "nope.key", "value": 1})).is_err());
    // numeric choices accept numbers and strings; ints accept floats; ranges clamp
    set(&mut s, "audioHardware.bufferSize", json!("1024"));
    assert_eq!(s.prefs.audio_hardware.buffer_size, 1024);
    set(&mut s, "audioHardware.bufferSize", json!(256));
    assert_eq!(s.prefs.audio_hardware.buffer_size, 256);
    assert!(s.execute("prefs.set", json!({"key": "audioHardware.bufferSize", "value": 300})).is_err());
    set(&mut s, "playback.stepManyFrames", json!(12.0));
    assert_eq!(s.prefs.playback.step_many_frames, 12);
    set(&mut s, "memory.frameCacheMb", json!(10_000_000));
    assert_eq!(s.prefs.memory.frame_cache_mb, 65_536);
    set(&mut s, "labels.defaults.movie", json!("Rose"));
    set(&mut s, "timeline.autoScroll", json!("smoothScroll"));
    set(&mut s, "general.showToolTips", json!(false));
    s.prefs.general.recent_projects = vec!["/a.assembly".into()];
    // reset one category
    s.execute("prefs.reset", json!({"category": "timeline"})).unwrap();
    assert_eq!(s.prefs.timeline.auto_scroll, "pageScroll");
    assert_eq!(s.prefs.labels.defaults.movie, Label::Rose, "other categories keep their values");
    s.execute("prefs.reset", json!({"category": "general"})).unwrap();
    assert!(s.prefs.general.show_tool_tips);
    assert_eq!(s.prefs.general.recent_projects, ["/a.assembly"], "recent projects survive a reset");
    assert!(s.execute("prefs.reset", json!({"category": "nope"})).is_err());
    s.execute("prefs.reset", json!({})).unwrap();
    assert_eq!(s.prefs, Preferences::default());
}

#[test]
fn schema_command_describes_every_category() {
    let mut s = Session::default();
    let r = s.execute("prefs.schema", json!({})).unwrap();
    let cats = r["categories"].as_array().unwrap();
    assert_eq!(cats.len(), settings::categories().len());
    let tl = cats.iter().find(|c| c["id"] == "timeline").unwrap();
    assert_eq!(tl["command"], "app.settings.timeline");
    let auto = tl["fields"].as_array().unwrap().iter().find(|f| f["key"] == "timeline.autoScroll").unwrap();
    assert_eq!(auto["value"], "pageScroll");
    assert_eq!(auto["wired"], true);
    assert!(auto["kind"]["choices"].as_array().unwrap().iter().any(|c| c["value"] == "smoothScroll"));
    let one = s.execute("prefs.schema", json!({"category": "trim"})).unwrap();
    assert_eq!(one["categories"].as_array().unwrap().len(), 1);
    assert!(s.execute("prefs.schema", json!({"category": "nope"})).is_err());
}

#[test]
fn ai_category_defaults_and_key_redaction() {
    // The AI category and its fields are part of the schema.
    let cat = settings::category("ai").expect("ai category");
    for key in ["ai.provider", "ai.anthropicApiKey", "ai.model", "ai.maxTokens"] {
        assert!(settings::field(key).is_some(), "missing field {key}");
    }
    assert!(matches!(settings::field("ai.anthropicApiKey").unwrap().kind, Kind::Text));
    assert_eq!(cat.title, "AI");
    // Defaults.
    let p = Preferences::default();
    assert_eq!(p.ai.model, "claude-opus-5-5");
    assert_eq!(p.ai.provider, "claude", "dev default: the signed-in Claude Code CLI");
    assert_eq!(p.ai.max_tokens, 32000);
    assert!(p.ai.anthropic_api_key.is_empty());
    // The key must never leak through Debug.
    let mut p = Preferences::default();
    p.ai.anthropic_api_key = "sk-ant-secret-value".into();
    assert!(!format!("{p:?}").contains("sk-ant-secret-value"), "API key leaked through Debug");
    p.ai.deepgram_api_key = "dg-secret-value".into();
    assert!(!format!("{p:?}").contains("dg-secret-value"), "Deepgram key leaked through Debug");
    assert!(matches!(settings::field("ai.deepgramApiKey").unwrap().kind, Kind::Text));
    p.set("ai.deepgramApiKey", json!("dg-xyz")).unwrap();
    assert_eq!(p.ai.deepgram_api_key, "dg-xyz");
    // Setting through the prefs path round-trips and clamps Max Tokens to its range.
    p.set("ai.anthropicApiKey", json!("sk-ant-xyz")).unwrap();
    assert_eq!(p.ai.anthropic_api_key, "sk-ant-xyz");
    p.set("ai.provider", json!("codex")).unwrap();
    assert_eq!(p.ai.provider, "codex");
    assert!(p.set("ai.provider", json!("gpt")).is_err(), "provider is a closed choice");
    p.set("ai.maxTokens", json!(8000)).unwrap();
    assert_eq!(p.ai.max_tokens, 8000);
    p.set("ai.maxTokens", json!(10_000_000)).unwrap();
    assert_eq!(p.ai.max_tokens, 200_000, "Max Tokens clamps to its range");
}

#[test]
fn default_workspace_pref_defaults_round_trips_and_repairs() {
    let f = settings::field("general.defaultWorkspace").expect("general.defaultWorkspace field");
    assert!(matches!(f.kind, Kind::Choice(opts) if opts.iter().any(|o| o.0 == "Podcast") && opts.iter().any(|o| o.0 == "Editing")));
    assert!(settings::fields().iter().any(|(cat, f)| *cat == "general" && f.key == "general.defaultWorkspace"));
    let mut p = Preferences::default();
    assert_eq!(p.general.default_workspace, "Editing");
    p.set("general.defaultWorkspace", json!("Podcast")).unwrap();
    assert_eq!(p.general.default_workspace, "Podcast");
    assert_eq!(Preferences::from_value(p.to_value()).general.default_workspace, "Podcast");
    assert!(p.set("general.defaultWorkspace", json!("Nope")).is_err());
    // An unknown stored name is repaired to the default on load.
    let mut v = p.to_value();
    v["general"]["defaultWorkspace"] = json!("Nope");
    assert_eq!(Preferences::from_value(v).general.default_workspace, "Editing");
}

#[test]
fn still_image_default_duration_and_indeterminate_timebase() {
    let dir = tmp_dir("prefs-still");
    let mut s = demo();
    let rate = s.sequence_rate();
    set(&mut s, "media.indeterminateTimebase", json!("25"));
    let still = import_png(&mut s, &dir, "a.png", 64, 36);
    let m = s.project.item(still).unwrap().as_media().unwrap();
    assert_eq!(m.info.frame_rate(), FrameRate::FPS_25, "stills take the indeterminate media timebase");
    set(&mut s, "timeline.stillImageDuration", json!(3));
    let end = s.active_sequence().unwrap().duration();
    let r = s.execute("timeline.place", json!({"item": still.0, "track": "V1", "time": end.0})).unwrap();
    let clip = assembly_project::ClipId(r["clips"][0].as_u64().unwrap());
    let dur = s.active_sequence().unwrap().find_item(clip).unwrap().1.duration;
    assert_eq!(dur, rate.snap_nearest(Tick::from_seconds_f64(3.0)));
    // in frames
    s.execute("prefs.set", json!({"values": {"timeline.stillImageUnit": "frames", "timeline.stillImageDuration": 10}})).unwrap();
    let end = s.active_sequence().unwrap().duration();
    let r = s.execute("timeline.place", json!({"item": still.0, "track": "V1", "time": end.0})).unwrap();
    let clip = assembly_project::ClipId(r["clips"][0].as_u64().unwrap());
    assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.duration, rate.tick_of(10));
    // Source monitor insert of a still uses it too
    s.execute("source.open", json!({"item": still.0})).unwrap();
    let (_, range) = crate::commands::source_range(&s).unwrap();
    assert_eq!(range.duration, rate.tick_of(10));
    let _ = std::fs::remove_dir_all(&dir);
}

fn transition_duration(s: &Session, r: &Value) -> Tick {
    let id = r["transition"].as_u64().unwrap_or_else(|| panic!("{r}"));
    let q = s.active_sequence().unwrap();
    q.all_tracks().flat_map(|t| t.transitions.iter()).find(|t| t.id.0 == id).unwrap().duration
}

#[test]
fn default_transition_durations() {
    let mut s = demo();
    let rate = s.sequence_rate();
    let q = s.active_sequence().unwrap();
    let cut = q.video_tracks[0].items[2].start;
    let aclip = q.audio_tracks[0].items[1].id.0;
    set(&mut s, "timeline.videoTransitionDuration", json!(10));
    s.execute("playhead.set", json!({"time": cut.0})).unwrap();
    let r = s.execute("sequence.applyVideoTransition", json!({})).unwrap();
    assert_eq!(transition_duration(&s, &r), rate.tick_of(10));
    // audio: 0.5 seconds, snapped to frames
    s.execute("prefs.set", json!({"values": {"timeline.audioTransitionDuration": 0.5, "timeline.audioTransitionUnit": "seconds"}})).unwrap();
    let r = s.execute("sequence.applyAudioTransition", json!({"clip": aclip})).unwrap();
    assert_eq!(transition_duration(&s, &r), rate.snap_nearest(Tick::from_seconds_f64(0.5)));
    // explicit frames still win
    let cut2 = s.active_sequence().unwrap().video_tracks[0].items[3].start;
    s.execute("playhead.set", json!({"time": cut2.0})).unwrap();
    let r = s.execute("sequence.applyVideoTransition", json!({"frames": 4})).unwrap();
    assert_eq!(transition_duration(&s, &r), rate.tick_of(4));
}

#[test]
fn step_many_frames() {
    let mut s = demo();
    let rate = s.sequence_rate();
    s.execute("playhead.set", json!({"frame": 50})).unwrap();
    s.execute("playhead.stepForward5", json!({})).unwrap();
    assert_eq!(rate.frame_at(s.playhead()), 55);
    set(&mut s, "playback.stepManyFrames", json!(12));
    s.execute("playhead.stepForward5", json!({})).unwrap();
    assert_eq!(rate.frame_at(s.playhead()), 67);
    s.execute("playhead.stepBack5", json!({})).unwrap();
    s.execute("playhead.stepBack5", json!({})).unwrap();
    assert_eq!(rate.frame_at(s.playhead()), 43);
}

#[test]
fn label_defaults_names_and_colours() {
    let dir = tmp_dir("prefs-labels");
    let mut s = Session::default();
    let a = import_png(&mut s, &dir, "a.png", 32, 18);
    assert_eq!(s.project.item(a).unwrap().label, Label::Lavender);
    set(&mut s, "labels.defaults.still", json!("Yellow"));
    let b = import_png(&mut s, &dir, "b.png", 32, 18);
    assert_eq!(s.project.item(b).unwrap().label, Label::Yellow);
    set(&mut s, "labels.defaults.sequence", json!("Teal"));
    let r = s.execute("file.newSequence", json!({"name": "S"})).unwrap();
    let seq = ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!(s.project.item(seq).unwrap().label, Label::Teal);
    // movie / video-only / audio-only media
    let l = &s.prefs.labels;
    use assembly_media::MediaKind as K;
    assert_eq!(l.for_media(K::Movie, true, true), Label::Iris);
    assert_eq!(l.for_media(K::Movie, true, false), Label::Violet);
    assert_eq!(l.for_media(K::AudioOnly, false, true), Label::Caribbean);
    // editable names and colours
    s.execute("prefs.set", json!({"values": {"labels.colors.teal.name": "B-roll", "labels.colors.teal.color": "#00ff80"}})).unwrap();
    assert_eq!(s.prefs.labels.name(Label::Teal), "B-roll");
    assert_eq!(s.prefs.labels.rgb(Label::Teal), [0, 255, 128]);
    assert!(s.execute("prefs.set", json!({"key": "labels.colors.teal.color", "value": "green"})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_media_scaling() {
    let dir = tmp_dir("prefs-scaling");
    let mut s = demo();
    let (w, h) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).unwrap();
    let big = import_png(&mut s, &dir, "big.png", w * 2, h * 2);
    let place = |s: &mut Session| {
        let end = s.active_sequence().unwrap().duration();
        let r = s.execute("timeline.place", json!({"item": big.0, "track": "V1", "time": end.0})).unwrap();
        let c = assembly_project::ClipId(r["clips"][0].as_u64().unwrap());
        s.active_sequence().unwrap().find_item(c).unwrap().1.clone()
    };
    let none = place(&mut s);
    assert!(!none.scale_to_frame);
    assert_eq!(none.effect("motion").unwrap().params["scale"].value, ParamValue::Float(100.0));
    set(&mut s, "media.defaultMediaScaling", json!("scaleToFrameSize"));
    assert!(place(&mut s).scale_to_frame);
    set(&mut s, "media.defaultMediaScaling", json!("setToFrameSize"));
    let set_to = place(&mut s);
    assert!(!set_to.scale_to_frame);
    assert_eq!(set_to.effect("motion").unwrap().params["scale"].value, ParamValue::Float(50.0));
    // media already at frame size is left alone
    let fit = import_png(&mut s, &dir, "fit.png", w, h);
    let end = s.active_sequence().unwrap().duration();
    let r = s.execute("timeline.place", json!({"item": fit.0, "track": "V1", "time": end.0})).unwrap();
    let c = assembly_project::ClipId(r["clips"][0].as_u64().unwrap());
    let it = s.active_sequence().unwrap().find_item(c).unwrap().1.clone();
    assert_eq!(it.effect("motion").unwrap().params["scale"].value, ParamValue::Float(100.0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recent_projects_are_remembered() {
    let dir = tmp_dir("prefs-recent");
    let mut s = demo();
    let a = dir.join("a.assembly").to_string_lossy().into_owned();
    let b = dir.join("b.assembly").to_string_lossy().into_owned();
    s.execute("file.saveAs", json!({"path": a})).unwrap();
    s.execute("file.saveAs", json!({"path": b})).unwrap();
    s.execute("file.open", json!({"path": a})).unwrap();
    assert_eq!(s.prefs.general.recent_projects, [a.clone(), b.clone()]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--data-dir` (headless: a data folder, no preferences file) moved export presets but not the media cache.
#[test]
fn a_headless_data_dir_holds_the_media_cache() {
    let mut s = Session::default();
    assert_eq!(s.media_cache_dir(), None);
    s.data_dir = Some(std::path::PathBuf::from("/given/data"));
    assert_eq!(s.media_cache_dir(), Some(std::path::PathBuf::from("/given/data/Media Cache")));
}

#[test]
fn media_cache_location_policy_and_clean() {
    let dir = tmp_dir("prefs-cache");
    let mut s = Session::default();
    s.start_autosave(crate::autosave::AutosaveConfig::new(dir.join("data"))).unwrap();
    let cache = s.media_cache_dir().unwrap();
    assert_eq!(cache, dir.join("data").join("Media Cache"));
    // unsaved projects keep their previews in the media cache
    assert!(s.previews.dir().unwrap().starts_with(cache.join("Previews")), "{:?}", s.previews.dir());
    // a custom location moves them
    let custom = dir.join("cache2");
    set(&mut s, "mediaCache.location", json!(custom.to_string_lossy()));
    assert_eq!(s.media_cache_dir().unwrap(), custom);
    assert!(s.previews.dir().unwrap().starts_with(custom.join("Previews")));
    // stale files from earlier sessions
    let stale = custom.join("Previews").join("untitled-1-old");
    std::fs::create_dir_all(&stale).unwrap();
    let old = stale.join("0123456789abcdef0123456789abcdef.mov");
    std::fs::write(&old, vec![0u8; 1000]).unwrap();
    let ten_days = std::time::Duration::from_secs(10 * 86_400);
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - ten_days).unwrap();
    let fresh = stale.join("fedcba9876543210fedcba9876543210.wav");
    std::fs::write(&fresh, vec![0u8; 500]).unwrap();
    let mine = s.previews.dir().unwrap();
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("00000000000000000000000000000000.mov"), vec![0u8; 100]).unwrap();
    let info = s.execute("mediaCache.info", json!({})).unwrap();
    assert_eq!((info["files"].as_u64(), info["bytes"].as_u64()), (Some(3), Some(1600)));
    // "older than 5 days" removes only the old file
    let mut p = settings::MediaCachePrefs { management: "olderThan".into(), older_than_days: 5, ..Default::default() };
    assert_eq!(settings::enforce_policy(&custom, &p, Some(&mine), std::time::SystemTime::now()), (1, 1000));
    assert!(!old.exists() && fresh.exists());
    // "exceeds size" with a 0 GB limit removes everything but the open project's previews
    p.management = "exceedsSize".into();
    p.max_size_gb = 0;
    settings::enforce_policy(&custom, &p, Some(&mine), std::time::SystemTime::now());
    assert!(!fresh.exists() && !stale.exists());
    assert!(mine.join("00000000000000000000000000000000.mov").exists());
    // Delete… keeps the open project's files unless `all`
    let r = s.execute("mediaCache.clean", json!({})).unwrap();
    assert_eq!(r["files"], 0);
    let r = s.execute("mediaCache.clean", json!({"all": true})).unwrap();
    assert_eq!(r["files"], 1);
    s.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn output_mapping_and_smart_quotes() {
    let (l, r) = ([0.5f32, 0.25], [-0.5f32, 1.5]);
    let mut out = [9.0f32; 8];
    settings::map_output(&l, &r, &mut out, 4, [2, 3]);
    assert_eq!(out, [0.0, 0.0, 0.5, -0.5, 0.0, 0.0, 0.25, 1.0]);
    let mut st = [0.0f32; 4];
    settings::map_output(&l, &r, &mut st, 2, [1, 0]);
    assert_eq!(st, [-0.5, 0.5, 1.0, 0.25], "swapped");
    settings::map_output(&l, &r, &mut st, 2, [7, 9]);
    assert_eq!(st, [0.5, -0.5, 0.25, 1.0], "out-of-range mapping falls back to 1:1");
    let mut mono = [0.0f32; 2];
    settings::map_output(&l, &r, &mut mono, 1, [0, 1]);
    assert_eq!(mono, [0.0, 0.875]);
    assert_eq!(settings::smart_quotes(r#"He said "it's 'fine'" (ok)"#), "He said “it’s ‘fine’” (ok)");
}

#[test]
fn graphics_text_uses_the_text_settings() {
    let mut s = demo();
    // the text document of the native text layer graphics.newText made
    let doc = |s: &Session, r: &serde_json::Value| {
        let g = &s.project.podcast_graphics[&assembly_project::ItemId(r["item"].as_u64().unwrap())];
        let work = crate::podcast_graphics::load(g).unwrap();
        let l = work.project.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap().layers[0].clone();
        match &l.props.prop("text/sourceText").unwrap().value {
            assembly_motion_engine::keyframe::Value::Text(d) => (**d).clone(),
            v => panic!("not text: {v:?}"),
        }
    };
    let r = s.execute("graphics.newText", json!({"text": "\"Hi\""})).unwrap();
    let d = doc(&s, &r);
    assert_eq!(d.text, "“Hi”");
    assert!(d.ligatures);
    s.execute("prefs.set", json!({"values": {"graphics.smartQuotes": false, "graphics.ligatures": false, "graphics.defaultFont": "JetBrains Mono"}})).unwrap();
    let r = s.execute("graphics.newText", json!({"text": "\"Hi\"", "newClip": true})).unwrap();
    let d = doc(&s, &r);
    assert_eq!(d.text, "\"Hi\"");
    assert!(!d.ligatures);
    assert_eq!(d.font, "JetBrains Mono");
}

#[test]
fn old_transcription_prefs_still_load_and_import_never_transcribes() {
    // Prefs files from before the built-in speech-to-text was removed keep their other settings.
    let old =
        json!({"mediaAnalysis": {"analyzeImportedMedia": false, "autoTranscribe": true, "autoTranscribeScope": "allImported", "whisperModel": "whisper-tiny"}});
    let p = Preferences::from_value(old);
    assert!(!p.media_analysis.analyze_imported_media);
    let mut s = Session::default();
    for key in ["mediaAnalysis.autoTranscribe", "mediaAnalysis.whisperModel", "mediaAnalysis.defaultLanguage"] {
        assert!(s.execute("prefs.set", json!({"key": key, "value": true})).is_err(), "{key} is gone");
    }
    let dir = tmp_dir("prefs-transcribe");
    let mov = dir.join("talk.mov");
    crate::media_test_util::make_movie(&mov, assembly_media::DemoScene::OceanSunset, 64, 36, 24);
    s.execute("file.import", json!({"paths": [mov.to_string_lossy()]})).unwrap();
    assert!(s.project.transcripts.is_empty(), "the app has no speech recogniser");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hardware_decoding_setting_drives_the_decoder_switch() {
    let mut s = Session::default();
    assert_eq!(s.prefs.playback.hardware_decoding, "auto", "Auto by default");
    set(&mut s, "playback.hardwareDecoding", json!("off"));
    assert!(!assembly_codecs::hw::hardware_decoding(), "Off reaches the decoder registry");
    assert!(s.execute("prefs.set", json!({"key": "playback.hardwareDecoding", "value": "gpu"})).is_err());
    set(&mut s, "playback.hardwareDecoding", json!("auto"));
    assert!(assembly_codecs::hw::hardware_decoding());
    assert!(settings::field("playback.hardwareDecoding").is_some_and(|f| f.wired && matches!(f.kind, Kind::Choice(_))));
}

#[test]
fn exp028_rows_that_act_are_wired_and_adobe_only_rows_are_not() {
    // EXP-028: already acting before this change, flag flipped so the dialog shows them
    for k in [
        "audio.scrubAudio",
        "audio.maintainPitchShuttling",
        "audioHardware.defaultInput",
        "general.binsDoubleClick",
        "general.binsCmdDoubleClick",
        "general.binsOptDoubleClick",
        "media.importImageSequences",
        "timeline.outOfSyncUnlinked",
    ] {
        assert!(settings::field(k).is_some_and(|f| f.wired), "{k} is wired");
    }
    // vendor-only / no APPA equivalent: hidden from the dialog, value still kept
    for k in ["general.showEventIndicator", "audio.editInAuditionLocation", "media.writeXmpId", "playback.enableTransmit", "plugins.developerMode"] {
        assert!(settings::field(k).is_some_and(|f| !f.wired), "{k} is hidden");
    }
    let mut s = Session::default();
    set(&mut s, "media.writeXmpId", json!(false));
    assert_eq!(s.execute("prefs.get", json!({"key": "media.writeXmpId"})).unwrap(), json!(false));
}

#[test]
fn last_sequence_preset_reads_from_old_prefs_files() {
    let old: Preferences = serde_json::from_value(json!({"version": 2, "sequencePresets": []})).unwrap();
    assert_eq!(old.last_sequence_preset, "");
    let p = Preferences { last_sequence_preset: "2160p 25".into(), ..Default::default() };
    let back: Preferences = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    assert_eq!(back.last_sequence_preset, "2160p 25");
}

#[test]
fn timeline_look_and_navigation_prefs_default_validate_persist_and_repair() {
    // defaults keep today's timeline: split, clip line, fx badges, two-finger scroll, pinch zoom
    let d = settings::TimelinePrefs::default();
    assert!(d.split_video_audio && d.show_clip_line && d.show_fx_badges && d.pinch_zoom);
    assert_eq!((d.trackpad_up_down.as_str(), d.option_scroll.as_str()), ("scrollTracks", "zoomTime"));
    assert_eq!((d.zoom_speed, d.scroll_speed), (1.0, 1.0));
    for k in [
        "timeline.splitVideoAudio",
        "timeline.showClipLine",
        "timeline.showFxBadges",
        "timeline.trackpadUpDown",
        "timeline.pinchZoom",
        "timeline.optionScroll",
        "timeline.zoomSpeed",
        "timeline.scrollSpeed",
    ] {
        assert!(settings::field(k).is_some_and(|f| f.wired), "{k} is in the schema");
    }
    let mut s = Session::default();
    set(&mut s, "timeline.splitVideoAudio", json!(false));
    set(&mut s, "timeline.showClipLine", json!(false));
    set(&mut s, "timeline.showFxBadges", json!(false));
    set(&mut s, "timeline.trackpadUpDown", json!("zoomTime"));
    set(&mut s, "timeline.pinchZoom", json!(false));
    set(&mut s, "timeline.optionScroll", json!("scrollTime"));
    set(&mut s, "timeline.zoomSpeed", json!(2.5));
    set(&mut s, "timeline.scrollSpeed", json!(99.0));
    let t = &s.prefs.timeline;
    assert!(!t.split_video_audio && !t.show_clip_line && !t.show_fx_badges && !t.pinch_zoom);
    assert_eq!((t.trackpad_up_down.as_str(), t.option_scroll.as_str()), ("zoomTime", "scrollTime"));
    assert_eq!((t.zoom_speed, t.scroll_speed), (2.5, 4.0), "speeds clamp to 0.25 - 4");
    assert!(s.execute("prefs.set", json!({"key": "timeline.trackpadUpDown", "value": "spin"})).is_err());
    assert!(s.execute("prefs.set", json!({"key": "timeline.optionScroll", "value": "pan"})).is_err());

    // persisted, and an older file without the keys reads the defaults (serde default)
    let dir = tmp_dir("prefs-timeline-look");
    let path = dir.join("preferences.json");
    s.prefs.save(&path).unwrap();
    assert_eq!(Preferences::load(&path).timeline, s.prefs.timeline);
    std::fs::write(&path, serde_json::to_vec(&json!({"version": 2, "timeline": {"autoScroll": "noScroll"}})).unwrap()).unwrap();
    let p = Preferences::load(&path);
    assert!(p.timeline.split_video_audio && p.timeline.show_clip_line);
    std::fs::write(&path, serde_json::to_vec(&json!({"version": 2, "timeline": {"trackpadUpDown": "spin", "zoomSpeed": -3}})).unwrap()).unwrap();
    let p = Preferences::load(&path);
    assert_eq!((p.timeline.trackpad_up_down.as_str(), p.timeline.zoom_speed), ("scrollTracks", 0.25), "bad values are repaired");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn landscape_footage_fills_a_vertical_sequence_and_fit_picks_the_scaling() {
    let dir = tmp_dir("prefs-fit");
    let mut s = demo();
    let wide = import_png(&mut s, &dir, "wide.png", 1920, 1080);
    let tall = import_png(&mut s, &dir, "tall.png", 1080, 1920);
    let place = |s: &mut Session, item: ItemId, extra: Value| {
        let end = s.active_sequence().unwrap().duration();
        let mut p = json!({"item": item.0, "track": "V1", "time": end.0});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        let r = s.execute("timeline.place", p)?;
        let c = assembly_project::ClipId(r["clips"][0].as_u64().unwrap());
        Ok::<_, crate::EngineError>(s.active_sequence().unwrap().find_item(c).unwrap().1.clone())
    };
    let scale = |c: &assembly_project::TrackItem| c.effect("motion").unwrap().params.get("scale").map(|p| p.value.clone());
    // vertical footage on the landscape demo sequence keeps the old default (100 %)
    let kept = place(&mut s, tall, json!({})).unwrap();
    assert!(scale(&kept).is_none_or(|v| v == ParamValue::Float(100.0)), "{:?}", scale(&kept));
    s.execute("file.newSequence", json!({"name": "Vertical", "width": 1080, "height": 1920})).unwrap();
    // landscape on vertical: covers the frame by default (1920/1080 = 177.8 %, rounded up), never letterboxed
    assert_eq!(scale(&place(&mut s, wide, json!({})).unwrap()), Some(ParamValue::Float(177.8)));
    assert_eq!(scale(&place(&mut s, wide, json!({"fit": "fit"})).unwrap()), Some(ParamValue::Float(56.3)));
    assert!(scale(&place(&mut s, wide, json!({"fit": "none"})).unwrap()).is_none_or(|v| v == ParamValue::Float(100.0)));
    let follow = place(&mut s, wide, json!({"fit": "follow"})).unwrap();
    assert!(follow.effect("reframe").is_some(), "Reframe follows the subject");
    let err = place(&mut s, wide, json!({"fit": "blurry"})).unwrap_err().to_string();
    assert!(err.contains("fill, follow, fit, none"), "{err}");
    // the setting comes back after a one-off fit
    assert_eq!(s.prefs.media.default_media_scaling, "none");
    // placeMany passes fit through
    let r = s.execute("timeline.placeMany", json!({"clips": [{"item": wide.0, "track": "V1", "seconds": 0, "fit": "fit"}]})).unwrap();
    let c = assembly_project::ClipId(r["clips"][0][0].as_u64().unwrap());
    assert_eq!(scale(&s.active_sequence().unwrap().find_item(c).unwrap().1.clone()), Some(ParamValue::Float(56.3)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_reframe_fills_a_vertical_frame_instead_of_letterboxing() {
    let dir = tmp_dir("prefs-follow");
    let mut s = demo();
    let wide = import_png(&mut s, &dir, "wide.png", 1920, 1080);
    s.execute("file.newSequence", json!({"name": "Vertical", "width": 1080, "height": 1920})).unwrap();
    s.execute("timeline.place", json!({"item": wide.0, "track": "V1", "seconds": 0, "fit": "follow"})).unwrap();
    s.execute("playhead.set", json!({"seconds": 0.5})).unwrap();
    let img = s.render_program(0.125).expect("a frame");
    // the top and bottom rows show the picture (red), not black bars
    for y in [1, img.h / 2, img.h - 2] {
        let p = img.get(img.w / 2, y);
        assert!(p[0] > 0.3 && p[3] > 0.9, "row {y} of {}: {p:?}", img.h);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn color_theme_takes_built_ins_and_user_theme_files() {
    use crate::settings::validate;
    let k = "appearance.colorTheme";
    assert!(validate(k, &json!("kitty")).is_ok());
    assert!(validate(k, &json!("file:mint")).is_ok());
    for bad in ["purple", "file:", "file:../x", "file:a/b", "file:.hidden"] {
        assert!(validate(k, &json!(bad)).is_err(), "{bad}");
    }
    // only the theme takes file values
    assert!(validate("general.atStartup", &json!("file:mint")).is_err());
}

/// LARP-25: the old Slow / Normal / Fast choice (`larpSpeed`) loads as its multiplier; a file with the multiplier keeps
/// it; hostile multipliers clamp (NaN is Slow) on load and on `prefs.set`.
#[test]
fn larp_speed_migrates_to_a_multiplier_and_hostile_values_clamp() {
    use crate::autosave::{LARP_SPEED_FAST, LARP_SPEED_MAX, LARP_SPEED_MIN, larp_speed_x};
    for (v, want) in [
        (json!({}), 1.0),
        (json!({"larpSpeed": "slow"}), 1.0),
        (json!({"larpSpeed": "normal"}), 2.0),
        (json!({"larpSpeed": " Fast "}), LARP_SPEED_FAST),
        (json!({"larpSpeed": "warp 9"}), 1.0),
        (json!({"larpSpeed": 3}), 1.0),
        (json!({"larpSpeed": "fast", "larpSpeedX": 7.5}), 7.5),
        (json!({"larpSpeedX": 0}), LARP_SPEED_MIN),
        (json!({"larpSpeedX": -3}), LARP_SPEED_MIN),
        (json!({"larpSpeedX": 1e300}), LARP_SPEED_MAX),
        (json!({"larpSpeedX": 5000}), LARP_SPEED_MAX),
        (json!({"larpSpeedX": "fast"}), 1.0),
    ] {
        assert_eq!(Preferences::from_value(v.clone()).larp_speed_x, want, "{v}");
    }
    assert_eq!(Preferences::default().larp_speed_x, 1.0);
    assert!(Preferences::default().to_value().get("larpSpeed").is_none(), "the old key is gone once migrated");
    for (x, want) in [(f32::NAN, 1.0), (f32::INFINITY, LARP_SPEED_MAX), (f32::NEG_INFINITY, LARP_SPEED_MIN), (0.0, LARP_SPEED_MIN), (2.5, 2.5)] {
        assert_eq!(larp_speed_x(x), want, "{x}");
    }
    let mut p = Preferences::default();
    p.set("larpSpeedX", json!(250)).unwrap();
    assert_eq!(p.larp_speed_x, LARP_SPEED_MAX);
    p.set("larpSpeedX", json!(-1)).unwrap();
    assert_eq!(p.larp_speed_x, LARP_SPEED_MIN);
}
