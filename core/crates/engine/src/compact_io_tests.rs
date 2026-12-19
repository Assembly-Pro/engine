//! Compact agent reads (`compact: true`): podcast.graphic.inspect, podcast.graphic.command and
//! sequence.inspect keep their old shape by default and get small, path-safe, seconds-based
//! answers on request.
use serde_json::{Value, json};

use crate::Session;

const SECOND: i64 = assembly_time::TICKS_PER_SECOND;

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
    s
}

/// A graphic with a keyed, blurred title precomposed into "Inner": (item, title layer).
fn graphic(s: &mut Session) -> (u64, u64) {
    let r = s.execute("podcast.graphic.new", json!({"time":0,"duration":2,"commands":[{"id":"layer.newText","params":{"text":"Hello"}}]})).unwrap();
    let (item, title) = (r["item"].as_u64().unwrap(), r["layer"].as_u64().unwrap());
    let ops = json!([
        {"id":"prop.addKey","params":{"layer":title,"path":"transform/opacity","time":0.0,"value":0.0}},
        {"id":"prop.addKey","params":{"layer":title,"path":"transform/opacity","time":0.5,"value":100.0}},
        {"id":"effect.apply","params":{"layer":title,"effect":"Gaussian Blur"}},
        {"id":"prop.set","params":{"layer":title,"path":"effects/#1/blurriness","value":7.0}},
        {"id":"layer.newSolid","params":{"name":"Back","color":"#203040"}},
    ]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":ops})).unwrap();
    (item, title)
}

/// Put clips on V1 at their times, so per-track reads (gaps, a track's shared look) are checked.
fn to_v1(s: &mut Session, clips: &[(u64, i64)]) {
    let moves: Vec<Value> = clips.iter().map(|(c, t)| json!({"clip":c,"track":"V1","time":t})).collect();
    s.execute("timeline.move", json!({"moves":moves})).unwrap();
}

fn size(v: &Value) -> usize {
    v.to_string().len()
}

#[test]
fn compact_graphic_inspect_names_animation_and_effects_with_paths_commands_take() {
    let mut s = session();
    let (item, title) = graphic(&mut s);
    let full = s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    assert!(full["composition"].is_object() && full["layers"][0]["properties"].is_array(), "the default shape stays");
    let out = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true})).unwrap();
    assert!(out.get("composition").is_none(), "{out}");
    assert_eq!(out["item"], item);
    let row = out["comps"][0]["layers"].as_array().unwrap().iter().find(|l| l["id"] == title).unwrap().clone();
    assert_eq!(row["kind"], "Text");
    assert_eq!(row["text"], "Hello");
    let fade = row["anim"].as_array().unwrap().iter().find(|a| a["name"] == "Opacity").unwrap().clone();
    assert_eq!(fade["keys"], json!([[0.0, 0.0], [0.5, 100.0]]));
    assert_eq!(row["effects"][0]["name"], "Gaussian Blur");
    assert_eq!(row["effects"][0]["set"], json!({"blurriness": 7.0}));
    // The paths it prints are the paths podcast.graphic.command takes.
    let blur = format!("{}/blurriness", row["effects"][0]["path"].as_str().unwrap());
    let ops = json!([{"id":"prop.set","params":{"layer":title,"path":blur,"value":3.0}},{"id":"prop.addKey","params":{"layer":title,"path":fade["path"],"time":1.0,"value":50.0}}]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":ops})).unwrap();
    let again = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true})).unwrap();
    let row = again["comps"][0]["layers"].as_array().unwrap().iter().find(|l| l["id"] == title).unwrap().clone();
    assert_eq!(row["effects"][0]["set"]["blurriness"], 3.0);
    assert_eq!(row["anim"][0]["keys"].as_array().unwrap().len(), 3);
    assert!(size(&out) * 5 <= size(&full), "compact {} vs full {}", size(&out), size(&full));
    // One layer in detail.
    let one = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true,"layer":title})).unwrap();
    assert!(one["comps"][0]["layers"][0]["props"].as_array().unwrap().iter().any(|p| p[0] == "transform/position"), "{one}");
    let err = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true,"layer":999_999})).unwrap_err().to_string();
    assert!(err.contains("compPath"), "{err}");
    // A static anchor point is in the row, not only in `layer` detail.
    s.execute(
        "podcast.graphic.command",
        json!({"item":item,"commands":[{"id":"prop.set","params":{"layer":title,"path":"transform/anchor","value":[40,10,0]}}]}),
    )
    .unwrap();
    let out = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true})).unwrap();
    let row = out["comps"][0]["layers"].as_array().unwrap().iter().find(|l| l["id"] == title).unwrap().clone();
    assert_eq!(row["anchor"], json!([40.0, 10.0, 0.0]), "{row}");
    // A non-boolean `compact` is an error, not a silent full read.
    for v in [json!("true"), json!(1)] {
        assert!(s.execute("podcast.graphic.inspect", json!({"item":item,"compact":v})).is_err());
        assert!(s.execute("sequence.inspect", json!({"compact":v})).is_err());
        assert!(s.execute("podcast.graphic.command", json!({"item":item,"compact":v,"commands":[]})).is_err());
    }
}

#[test]
fn compact_graphic_inspect_lists_nested_comps_once_and_follows_comp_path() {
    let mut s = session();
    let (item, title) = graphic(&mut s);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":[{"id":"layer.precompose","params":{"layers":[title],"name":"Inner"}}]})).unwrap();
    let out = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true})).unwrap();
    let comps = out["comps"].as_array().unwrap();
    assert_eq!(comps.len(), 2, "{out}");
    assert_eq!(comps[1]["name"], "Inner");
    let pre = comps[0]["layers"].as_array().unwrap().iter().find(|l| l["kind"] == "Composition").unwrap();
    assert_eq!(pre["comp"], comps[1]["id"]);
    assert_eq!(comps[1]["layers"][0]["text"], "Hello");
    let inner = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true,"compPath":[pre["id"]]})).unwrap();
    assert_eq!(inner["comps"].as_array().unwrap().len(), 1);
    assert_eq!(inner["comps"][0]["id"], comps[1]["id"]);
    assert_eq!(inner["compPath"], json!([pre["id"]]));
    // A bad compPath names the inspect, not podcast.graphic.command.
    let inner_title = comps[1]["layers"][0]["id"].clone();
    let err = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true,"compPath":[inner_title]})).unwrap_err().to_string();
    assert!(err.contains("podcast.graphic.inspect") && !err.contains("podcast.graphic.command"), "{err}");
}

#[test]
fn compact_graphic_command_drops_the_selection_echo() {
    let mut s = session();
    let (item, title) = graphic(&mut s);
    let ops = json!([{"id":"keys.selectAll","params":{"layers":[title]}},{"id":"keys.easyEase","params":{}}]);
    let full = s.execute("podcast.graphic.command", json!({"item":item,"commands":ops})).unwrap();
    assert_eq!(full["selectedKeys"].as_array().unwrap().len(), 2, "the default shape stays: {full}");
    let small = s.execute("podcast.graphic.command", json!({"item":item,"commands":ops,"compact":true})).unwrap();
    assert_eq!(small, json!({"item":item,"results":full["results"]}));
}

#[test]
fn compact_sequence_inspect_reads_clips_gaps_markers_and_captions_in_seconds() {
    let mut s = session();
    graphic(&mut s);
    let late = s.execute("podcast.graphic.new", json!({"time":5 * SECOND,"duration":2,"commands":[{"id":"layer.newText","params":{"text":"Later"}}]})).unwrap()
        ["clip"]
        .as_u64()
        .unwrap();
    let first = s.execute("sequence.inspect", json!({"compact":true})).unwrap()["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|t| t["clips"].as_array().unwrap())
        .find(|c| c["start"] == 0.0)
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    to_v1(&mut s, &[(first, 0), (late, 5 * SECOND)]);
    s.execute("markers.add", json!({"seconds":1,"name":"Beat"})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"text":"One","seconds":1,"durationSeconds":2})).unwrap();
    let full = s.execute("sequence.inspect", json!({})).unwrap();
    assert!(full["video"].is_array() && full["settings"].is_object(), "the default shape stays");
    let out = s.execute("sequence.inspect", json!({"compact":true})).unwrap();
    assert_eq!(out["size"], json!([320, 180]));
    let clips: Vec<&Value> = out["tracks"].as_array().unwrap().iter().flat_map(|t| t["clips"].as_array().unwrap()).collect();
    assert_eq!(clips.len(), 2, "{out}");
    let later = clips.iter().find(|c| c["start"] == 5.0).unwrap();
    assert_eq!(later["end"], 7.0);
    assert!(later.get("fx").is_none(), "untouched Motion/Opacity are left out: {later}");
    let track = out["tracks"].as_array().unwrap().iter().find(|t| t["track"] == "V1").unwrap();
    assert_eq!(track["clips"].as_array().unwrap().len(), 2, "{track}");
    assert_eq!(track["gaps"], json!([[2.0, 5.0]]));
    assert_eq!(out["markers"][0]["name"], "Beat");
    assert_eq!(out["markers"][0]["t"], 1.0);
    assert_eq!(out["captionTracks"][0]["count"], 1);
    assert!(out["captionTracks"][0].get("captions").is_none());
    let with = s.execute("sequence.inspect", json!({"compact":true,"captions":true})).unwrap();
    assert_eq!(with["captionTracks"][0]["captions"][0][3], "One");
    assert!(size(&out) * 5 <= size(&full), "compact {} vs full {}", size(&out), size(&full));
    let late = s.execute("sequence.inspect", json!({"compact":true,"from":4,"to":10})).unwrap();
    let starts: Vec<&Value> = late["tracks"].as_array().unwrap().iter().flat_map(|t| t["clips"].as_array().unwrap()).map(|c| &c["start"]).collect();
    assert_eq!(starts, [&json!(5.0)], "{late}");
    assert!(late.get("markers").is_none_or(|m| m.as_array().is_some_and(Vec::is_empty)), "{late}");
}

#[test]
fn compact_sequence_inspect_lists_changed_motion_once_per_track() {
    let mut s = session();
    let clips: Vec<u64> =
        [0, 3, 6].iter().map(|t| s.execute("podcast.graphic.new", json!({"time":t * SECOND,"duration":2})).unwrap()["clip"].as_u64().unwrap()).collect();
    to_v1(&mut s, &[(clips[0], 0), (clips[1], 3 * SECOND), (clips[2], 6 * SECOND)]);
    for clip in &clips[..2] {
        s.execute("effects.setParam", json!({"clip":clip,"effect":"motion","param":"scale","value":50.0})).unwrap();
    }
    let out = s.execute("sequence.inspect", json!({"compact":true})).unwrap();
    let track = out["tracks"].as_array().unwrap().iter().find(|t| t["clips"].as_array().unwrap().iter().any(|c| c["id"] == clips[0])).unwrap();
    let row = |id: u64| track["clips"].as_array().unwrap().iter().find(|c| c["id"] == id).cloned();
    assert_eq!(track["fx"], json!([{"fx":"motion","set":{"scale":50.0}}]), "{track}");
    assert!(row(clips[0]).unwrap().get("fx").is_none());
    assert_eq!(row(clips[2]).unwrap()["fx"], json!([]), "differs from the track's look: {track}");
    // A static Motion anchor change is listed (an untouched one is not).
    s.execute("effects.setParam", json!({"clip":clips[2],"effect":"motion","param":"anchor","value":[10.0,10.0]})).unwrap();
    let out = s.execute("sequence.inspect", json!({"compact":true})).unwrap();
    let c = out["tracks"].as_array().unwrap().iter().flat_map(|t| t["clips"].as_array().unwrap()).find(|c| c["id"] == clips[2]).unwrap().clone();
    assert_eq!(c["fx"], json!([{"fx":"motion","set":{"anchor":[10.0,10.0]}}]), "{c}");
}
