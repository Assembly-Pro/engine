//! The built-in demo project (`file.openDemoProject`): one 91 s showreel sequence, "Assembly Pro
//! Demo", of ten 9 s lessons. Scenes 1-9 are native motion graphics built from the command lists
//! in `demo_scenes/scene-NN.json` (`kit.*` entries are the hint language, see `demo_kit`); lesson
//! 10, the finale "Assembled", is an edit of three more (`scene-10a/b/c.json`, with a gap before
//! the end card and its hint `scene-10d.json`) with the nine lesson scenes nested again as tiles
//! (see `real_edit`). The reel has no sound. Each scene starts
//! at a sequence marker ("1 Bounce" ...) named from its lesson file (`demo_lessons/lesson-NN.json`,
//! see `demo_check`). The lessons are described in
//! apps/editor/docs/motion-lessons-v2-pitch-20261103.md.
//!
//! Everything is built with the same commands the app runs, so it is deterministic and needs no
//! files and no demo footage.

use std::sync::Arc;

use assembly_media::MediaSource;
use assembly_media::generators::GeneratorSource;
use assembly_project::{BinId, ItemId, ItemKind, Label, MediaClip, MediaRef, Project};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::{EngineError, MediaPool, Result, Session};

/// Add a generator-backed media item to the project and the pool.
pub fn add_generator(p: &mut Project, pool: &MediaPool, src: GeneratorSource, name: &str, label: Label, bin: Option<BinId>) -> ItemId {
    let info = {
        let mut i = src.info().clone();
        i.name = name.to_string();
        i
    };
    let g = src.generator.clone();
    let id = p.add_item(
        name,
        label,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(g),
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        }),
        bin,
    );
    pool.insert(id, Arc::new(src.with_name(name)));
    id
}

pub const PROJECT_NAME: &str = "Assembly Pro Demo";
/// Length of every scene, seconds.
pub const SCENE_SECONDS: f64 = 9.0;
/// Extra composition time after each scene's cut (transition handle), seconds.
const HANDLE: f64 = 0.5;

/// Command lists for scenes 1-9 (see the module docs).
const SCENES: [&str; 9] = [
    include_str!("demo_scenes/scene-01.json"),
    include_str!("demo_scenes/scene-02.json"),
    include_str!("demo_scenes/scene-03.json"),
    include_str!("demo_scenes/scene-04.json"),
    include_str!("demo_scenes/scene-05.json"),
    include_str!("demo_scenes/scene-06.json"),
    include_str!("demo_scenes/scene-07.json"),
    include_str!("demo_scenes/scene-08.json"),
    include_str!("demo_scenes/scene-09.json"),
];

fn ticks(seconds: f64) -> i64 {
    Tick::from_seconds_f64(seconds).0
}

fn run(s: &mut Session, id: &str, p: Value) -> Result<Value> {
    s.execute(id, p)
}

fn id_of(v: &Value, key: &str) -> Result<u64> {
    v[key].as_u64().ok_or_else(|| EngineError::Other(format!("demo: no `{key}` in {v}")))
}

/// Replaces the session's project with the demo (no unsaved-changes check: the caller does it).
/// Returns the reel sequence.
pub fn open(s: &mut Session) -> Result<ItemId> {
    run(s, "file.newProject", json!({"name": PROJECT_NAME, "force": true}))?;
    let journal = s.journal.len();
    let seq = build(s)?;
    s.journal.truncate(journal);
    s.demo_hints = Default::default();
    s.history = Default::default();
    s.history.limit = 200;
    s.state.selection.clear();
    s.state.project_selection.clear();
    s.set_playhead(Tick::ZERO);
    s.revision += 1;
    s.saved_revision = s.revision;
    s.events.push(crate::Event::ProjectChanged { revision: s.revision });
    s.events.push(crate::Event::OpenSequence(seq));
    Ok(seq)
}

/// Runs a scene file's commands in its composition: one batch, or ordered batches (an array of
/// arrays). `kit.*` entries are expanded first (`demo_kit`); long batches run 128 at a time.
fn scene_commands(s: &mut Session, item: u64, scene: &Value, label: &str) -> Result<()> {
    let commands = &scene["commands"];
    let batches: Vec<&Value> = if commands[0].is_array() { commands.as_array().map(|a| a.iter().collect()).unwrap_or_default() } else { vec![commands] };
    for batch in batches {
        let batch: Vec<Value> = batch.as_array().map(|a| a.iter().flat_map(crate::demo_kit::expand).collect()).unwrap_or_default();
        // One `podcast.graphic.command` takes at most 128 operations.
        for chunk in batch.chunks(128) {
            run(s, "podcast.graphic.command", json!({"item": item, "timeTicks": 0, "commands": chunk}))
                .map_err(|e| EngineError::Other(format!("demo scene {label}: {e}")))?;
        }
    }
    Ok(())
}

fn build(s: &mut Session) -> Result<ItemId> {
    let seq = run(s, "file.newSequence", json!({"name": PROJECT_NAME, "width": 1920, "height": 1080, "fps": 30, "video": 3, "audio": 2}))?;
    let seq = ItemId(id_of(&seq, "sequence")?);
    let lessons = crate::demo_check::lessons()?;
    let mut clips = vec![];
    for (i, text) in SCENES.iter().enumerate() {
        let scene: Value = serde_json::from_str(text).map_err(|e| EngineError::Other(format!("demo scene {}: {e}", i + 1)))?;
        let at = i as f64 * SCENE_SECONDS;
        s.set_playhead(Tick::from_seconds_f64(at));
        // The composition runs HANDLE past the cut so the dissolve into the next scene mixes
        // real frames (a transition needs media beyond the edit).
        let r = run(s, "podcast.graphic.new", json!({"time": ticks(at), "duration": SCENE_SECONDS + HANDLE}))?;
        let (item, clip) = (id_of(&r, "item")?, id_of(&r, "clip")?);
        run(s, "timeline.trim", json!({"clip": clip, "edge": "out", "mode": "regular", "delta": -ticks(HANDLE)}))?;
        let name = lessons.get(i).map(|l| l.marker()).unwrap_or_default();
        run(s, "clip.rename", json!({"clip": clip, "name": name}))?;
        scene_commands(s, item, &scene, &(i + 1).to_string())?;
        clips.push(clip);
    }
    real_edit(s, seq, 9.0 * SCENE_SECONDS, &mut clips)?;
    // Quick dissolves between scenes, on the cut.
    for clip in &clips[1..] {
        run(s, "sequence.applyVideoTransition", json!({"clip": clip, "edge": "in", "effect": "cross_dissolve", "frames": 12}))?;
    }
    for (i, lesson) in lessons.iter().enumerate() {
        run(s, "markers.add", json!({"time": ticks(i as f64 * SCENE_SECONDS), "name": lesson.marker(), "comment": lesson.task}))?;
    }
    s.set_playhead(Tick::ZERO);
    Ok(seq)
}

/// Lesson 10, "Assembled": three shots on V1, each its own composition (`scene-10a/b/c.json`:
/// Assembled, the timeline of nine tiles between the brackets; Squeeze, the brackets closing; End
/// card, the mark, the tagline and the credit), plus the tiles (see `tiles`).
const FINALE: [&str; 3] = [include_str!("demo_scenes/scene-10a.json"), include_str!("demo_scenes/scene-10b.json"), include_str!("demo_scenes/scene-10c.json")];
/// Lesson 10's editing task: a gap of `FINALE_GAP` seconds on V1 before the End card, with its
/// hint graphic (`scene-10d.json`, the clip "Hint gap") on V3 over it. V3's sync lock is off so
/// closing the gap on V1 is never blocked by the hint; `demo.light` lesson 10 turns it off.
const GAP_HINT: &str = include_str!("demo_scenes/scene-10d.json");
pub const FINALE_GAP: f64 = 1.0;
/// Where each finale shot's clip starts showing its composition (the half second before is the
/// handle a transition into it mixes), seconds. Shot keys are authored in composition time.
const FINALE_SOURCE_IN: f64 = 0.5;
/// The nested sequence holding the nine tiles, and its clips' names ("Tile 1" ...).
pub const TILES: &str = "Assembled tiles";
pub const TILE: &str = "Tile";
/// Tile size (percent of the scene) and the centres of the nine slots, left to right, top to bottom
/// (scene-10a.json draws the slots at the same places).
const TILE_SCALE: f64 = 17.5;
const TILE_X: [f64; 3] = [740.0, 1100.0, 1460.0];
const TILE_Y: [f64; 3] = [315.0, 555.0, 795.0];
/// Opacity of an unsolved lesson's tile (a ghost over its dashed slot); `demo.light` sets 100.
pub const TILE_GHOST: f64 = 35.0;

/// One finale shot built from `text` and placed on V1 at `at` for its `seconds`. Returns the clip
/// and the end time.
fn finale_scene(s: &mut Session, text: &str, at: f64) -> Result<(u64, f64)> {
    let scene: Value = serde_json::from_str(text).map_err(|e| EngineError::Other(format!("demo finale scene: {e}")))?;
    let name = scene["name"].as_str().unwrap_or_default().to_string();
    let length = scene["duration"].as_f64().ok_or_else(|| EngineError::Other(format!("demo scene {name}: no duration")))?;
    let seconds = scene["seconds"].as_f64().ok_or_else(|| EngineError::Other(format!("demo scene {name}: no seconds")))?;
    s.set_playhead(Tick::from_seconds_f64(at));
    let r = run(s, "podcast.graphic.new", json!({"time": ticks(at), "duration": length}))?;
    let (item, clip) = (id_of(&r, "item")?, id_of(&r, "clip")?);
    run(s, "timeline.trim", json!({"clip": clip, "edge": "out", "mode": "regular", "delta": -ticks(length - seconds)}))?;
    run(s, "timeline.slip", json!({"clip": clip, "delta": ticks(FINALE_SOURCE_IN)}))?;
    run(s, "clip.rename", json!({"item": item, "name": name}))?;
    run(s, "clip.rename", json!({"clip": clip, "name": name}))?;
    scene_commands(s, item, &scene, &name)?;
    Ok((clip, at + seconds))
}

/// Lesson 10 as the user finds it: Assembled and Squeeze cut together on V1, a gap, then the End
/// card; the gap's hint on V3 and the tiles over Assembled on V2. Pushes Assembled to `clips` (for
/// the dissolve from scene 9).
fn real_edit(s: &mut Session, seq: ItemId, at: f64, clips: &mut Vec<u64>) -> Result<()> {
    let (assembled, end) = finale_scene(s, FINALE[0], at)?;
    let (_, end2) = finale_scene(s, FINALE[1], end)?;
    // The hint lands in the empty gap on V1 first, then moves up to V3.
    let (hint, _) = finale_scene(s, GAP_HINT, end2)?;
    run(s, "timeline.move", json!({"moves": [{"clip": hint, "track": "V3", "time": ticks(end2)}]}))?;
    run(s, "timeline.setTrack", json!({"track": "V3", "syncLock": false}))?;
    finale_scene(s, FINALE[2], end2 + FINALE_GAP)?;
    clips.push(assembled);
    tiles(s, seq, at, end - at)
}

/// The nine tiles: a nested sequence ("Assembled tiles") on V2 over the Assembled shot. Tile N is
/// a second clip of lesson N's own scene item (found by its marker name, "1 Bounce"), not a copy,
/// so it always plays what the user made in that lesson; it runs up to the scene's last second.
/// Tiles start one after another; each sits at `TILE_GHOST` opacity until `demo.light` lights it.
fn tiles(s: &mut Session, seq: ItemId, at: f64, seconds: f64) -> Result<()> {
    let lessons = crate::demo_check::lessons()?;
    let scenes: Vec<Option<ItemId>> = lessons
        .iter()
        .take(9)
        .map(|l| {
            let name = l.marker();
            s.active_sequence().and_then(|q| q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == name).map(|c| c.item))
        })
        .collect();
    let nest = run(s, "file.newSequence", json!({"name": TILES, "width": 1920, "height": 1080, "fps": 30, "video": 9, "audio": 0}))?;
    let nest = id_of(&nest, "sequence")?;
    for (i, item) in scenes.iter().enumerate() {
        let Some(item) = item else { continue };
        let start = i as f64 * 0.12;
        let length = seconds - start;
        let r = run(
            s,
            "timeline.place",
            json!({"item": item.0, "track": format!("V{}", i + 1), "time": ticks(start), "sourceIn": ticks(SCENE_SECONDS - length), "duration": ticks(length)}),
        )?;
        let clip = r["clips"][0].as_u64().ok_or_else(|| EngineError::Other("demo: tile not placed".into()))?;
        let (x, y) = (TILE_X[i % 3], TILE_Y[i / 3]);
        run(s, "effects.setParam", json!({"clip": clip, "effect": "motion", "param": "scale", "value": TILE_SCALE}))?;
        run(s, "effects.setParam", json!({"clip": clip, "effect": "motion", "param": "position", "value": [x, y]}))?;
        run(s, "effects.setParam", json!({"clip": clip, "effect": "opacity", "param": "opacity", "value": TILE_GHOST}))?;
        run(s, "clip.rename", json!({"clip": clip, "name": format!("{TILE} {}", i + 1)}))?;
    }
    run(s, "sequence.open", json!({"item": seq.0}))?;
    run(s, "timeline.place", json!({"item": nest, "track": "V2", "time": ticks(at), "duration": ticks(seconds)}))?;
    Ok(())
}
