//! The demo's lessons (apps/editor/docs/motion-lessons-v2-pitch-20261103.md):
//! `demo.check` (is lesson N solved? a query), `demo.hint` (the next authored hint) and
//! `demo.light` (light or dim square N in the finale, with tile N and lesson N's hints; one undo
//! step).
//!
//! One lesson = four files, so lessons can be worked on independently:
//! - `src/demo_lessons/lesson-NN.json`: title, task sentence (the marker comment), three hints and
//!   the `check` spec (the lesson's own thresholds, read only by its check function);
//! - `src/demo_scenes/scene-NN.json`: the unfinished starting scene (commands run by `demo.rs`;
//!   `kit.*` entries are the shared hint language, see `demo_kit`); its hint layers are named
//!   `Hint ...`;
//! - `src/demo_check/lesson_NN.rs`: `check()`, which measures the scene and returns a verdict;
//! - `tests/demo_try/try-NN.json` (solved) and `near-NN.json` (almost solved), used by the tests.
//!
//! Verdicts and hints come only from this code and authored text, never from the Assistant.

use assembly_motion_engine as ec;
use assembly_project::ItemId;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq};
use crate::{EngineError, Result, Session};

mod lesson_01;
mod lesson_02;
mod lesson_03;
mod lesson_04;
mod lesson_05;
mod lesson_06;
mod lesson_07;
mod lesson_08;
mod lesson_09;
mod lesson_10;

/// One lesson's authored data (`demo_lessons/lesson-NN.json`).
#[derive(Clone, Debug, Deserialize)]
pub struct Lesson {
    pub n: usize,
    pub title: String,
    /// The task sentence (also the lesson marker's comment).
    pub task: String,
    #[serde(default)]
    pub hints: Vec<String>,
    /// Thresholds for the lesson's check function; its shape is the lesson's own.
    #[serde(default)]
    pub check: Value,
}

impl Lesson {
    /// Marker and scene clip name, e.g. "1 Bouncing logo".
    pub fn marker(&self) -> String {
        format!("{} {}", self.n, self.title)
    }
}

const FILES: [&str; 10] = [
    include_str!("../demo_lessons/lesson-01.json"),
    include_str!("../demo_lessons/lesson-02.json"),
    include_str!("../demo_lessons/lesson-03.json"),
    include_str!("../demo_lessons/lesson-04.json"),
    include_str!("../demo_lessons/lesson-05.json"),
    include_str!("../demo_lessons/lesson-06.json"),
    include_str!("../demo_lessons/lesson-07.json"),
    include_str!("../demo_lessons/lesson-08.json"),
    include_str!("../demo_lessons/lesson-09.json"),
    include_str!("../demo_lessons/lesson-10.json"),
];

/// A lesson check: `Ok` with the verdict, or `Err` with a sentence saying what is missing
/// (reported as not solved).
type Check = fn(&Session, &Lesson) -> std::result::Result<Verdict, String>;
const CHECKS: [Check; 10] = [
    lesson_01::check,
    lesson_02::check,
    lesson_03::check,
    lesson_04::check,
    lesson_05::check,
    lesson_06::check,
    lesson_07::check,
    lesson_08::check,
    lesson_09::check,
    lesson_10::check,
];

/// The ten lessons, in order.
pub fn lessons() -> Result<Vec<Lesson>> {
    FILES
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let l: Lesson = serde_json::from_str(text).map_err(|e| EngineError::Other(format!("demo lesson {}: {e}", i + 1)))?;
            if l.n != i + 1 {
                return Err(EngineError::Other(format!("demo lesson {}: file says n = {}", i + 1, l.n)));
            }
            Ok(l)
        })
        .collect()
}

/// A check's result. `found` is a templated sentence over measured values.
pub struct Verdict {
    pub solved: bool,
    pub found: String,
}

/// The verdict of a lesson whose check is not written yet.
pub(crate) fn no_check_yet() -> std::result::Result<Verdict, String> {
    Ok(Verdict { solved: false, found: "This lesson has no check yet.".into() })
}

/// The finale shots (lesson 10) that hold the progress squares `Light 1`..`Light 9`. Every video
/// clip with one of these names in the open sequence is lit; none means `demo.light` lights no
/// square.
pub const FINALE_SHOTS: [&str; 3] = ["Assembled", "Squeeze", "End card"];
/// Opacity of a lit / dim square.
const LIT: f64 = 100.0;
const DIM: f64 = 20.0;
/// Layers whose names start with this are a lesson scene's hints (turned off once solved).
pub const HINT_PREFIX: &str = "Hint ";

// ---------- measuring ----------

/// A lesson's scene composition, loaded for sampling the way the renderer evaluates it
/// (parents, expressions and eases included). Times are seconds from the scene's start.
pub struct Scene {
    work: ec::Session,
    comp: ec::project::ItemId,
}

/// A layer as seen on screen at one time, in composition pixels.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    /// Where the layer's anchor point is.
    pub anchor: [f64; 2],
    /// World rotation, degrees (clockwise, unwrapped).
    pub rotation: f64,
    /// Painted size along the layer's own axes (scale and parents applied, tilt not).
    pub width: f64,
    pub height: f64,
}

impl Scene {
    /// The scene of `lesson`: the motion graphic clip named after its marker ("1 Bouncing logo").
    pub fn of(s: &Session, lesson: &Lesson) -> std::result::Result<Scene, String> {
        let name = lesson.marker();
        let item = s
            .active_sequence()
            .and_then(|q| q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == name && s.project.podcast_graphics.contains_key(&c.item)))
            .map(|c| c.item)
            .ok_or_else(|| format!("The clip \"{name}\" is not in the open sequence."))?;
        Self::item(s, item)
    }

    /// Any motion graphic item's root composition.
    pub fn item(s: &Session, item: ItemId) -> std::result::Result<Scene, String> {
        let graphic = s.project.podcast_graphics.get(&item).ok_or("That clip is not a motion graphic.")?;
        let work = crate::podcast_graphics::load(graphic).map_err(|e| e.to_string())?;
        Ok(Scene { work, comp: ec::project::ItemId(graphic.comp) })
    }

    pub fn comp(&self) -> std::result::Result<&ec::project::Comp, String> {
        self.work.project.comp(self.comp).ok_or_else(|| "The scene has no composition.".into())
    }

    pub fn layer(&self, name: &str) -> std::result::Result<&ec::project::Layer, String> {
        self.comp()?.layer_by_name(name).ok_or_else(|| format!("There is no layer named \"{name}\"."))
    }

    /// The renderer's evaluation context at `t` seconds, for measurements [`Pose`] does not cover.
    pub fn ctx(&self, t: f64) -> std::result::Result<ec::render::EvalCtx<'_>, String> {
        let time = ec::time::Tick(assembly_time::Tick::from_seconds_f64(t).0);
        Ok(ec::render::EvalCtx { expr: Some(crate::podcast_graphics::EXPR), ..ec::render::EvalCtx::new(&self.work.project, self.comp, self.comp()?, time) })
    }

    pub fn pose(&self, layer: &str, t: f64) -> std::result::Result<Pose, String> {
        let ctx = self.ctx(t)?;
        let l = self.layer(layer)?;
        let m = ctx.world_matrix(l);
        let anchor = l.transform().map(|tr| ctx.v3(l, tr, "anchor", [0.0; 3])).unwrap_or([0.0; 3]);
        let a = m.apply(ec::geom::vec3(anchor[0], anchor[1], anchor[2]));
        let m = m.0;
        let (sx, sy) = (m[0][0].hypot(m[1][0]), m[0][1].hypot(m[1][1]));
        let (w, h) = ec::render::source_size(&self.work.project, l);
        let b = ec::render::content_bounds(&ctx, l).unwrap_or([0.0, 0.0, f64::from(w), f64::from(h)]);
        Ok(Pose { anchor: [a.x, a.y], rotation: m[1][0].atan2(m[0][0]).to_degrees(), width: (b[2] - b[0]).abs() * sx, height: (b[3] - b[1]).abs() * sy })
    }
}

/// Degrees away from upright, 0-180.
pub fn tilt(rotation: f64) -> f64 {
    let r = rotation.rem_euclid(360.0);
    r.min(360.0 - r)
}

/// `from`, `from + step`, ... up to `to` (at most 10 000 samples; none for a bad step).
pub fn samples(from: f64, to: f64, step: f64) -> Vec<f64> {
    if !(step >= 0.001 && from.is_finite() && to.is_finite()) {
        return vec![];
    }
    (0..10_000).map(|k| from + f64::from(k) * step).take_while(|t| *t <= to + 1e-9).collect()
}

/// Read a lesson's `check` spec into its own type.
pub fn spec<T: serde::de::DeserializeOwned>(lesson: &Lesson) -> std::result::Result<T, String> {
    serde_json::from_value(lesson.check.clone()).map_err(|e| format!("Lesson {}'s check spec is malformed: {e}", lesson.n))
}

// ---------- commands ----------

const CHECK: &str = "demo.check";
const HINT: &str = "demo.hint";
const LIGHT: &str = "demo.light";

/// The lesson whose 9 s scene is under the playhead (1-10).
fn playhead_lesson(s: &Session) -> usize {
    let n = (s.playhead().seconds() / crate::demo::SCENE_SECONDS).floor();
    if n.is_finite() && n > 0.0 { (n as usize).saturating_add(1).min(10) } else { 1 }
}

fn lesson_p(s: &Session, p: &Value, cmd: &str) -> Result<Lesson> {
    let n = match p.get("lesson") {
        None | Some(Value::Null) => playhead_lesson(s),
        Some(v) => v.as_u64().filter(|n| (1..=10).contains(n)).map(|n| n as usize).ok_or_else(|| bad(cmd, "lesson must be 1-10"))?,
    };
    lessons()?.into_iter().nth(n - 1).ok_or_else(|| bad(cmd, "no such lesson"))
}

fn verdict(s: &Session, lesson: &Lesson) -> Value {
    let check = CHECKS.get(lesson.n.saturating_sub(1)).copied().unwrap_or(|_, _| no_check_yet());
    let (solved, found) = match check(s, lesson) {
        Ok(v) => (v.solved, v.found),
        Err(e) => (false, e),
    };
    let message = if solved { format!("Lesson {}: solved. {found}", lesson.marker()) } else { format!("Lesson {}: not yet. {found}", lesson.marker()) };
    json!({"lesson": lesson.n, "title": lesson.title, "task": lesson.task, "solved": solved, "found": found, "message": message})
}

fn check(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("lesson").and_then(Value::as_str) == Some("all") {
        let all: Vec<Value> = lessons()?.iter().map(|l| verdict(s, l)).collect();
        let solved = all.iter().filter(|v| v["solved"] == true).count();
        return Ok(json!({"lessons": all, "solved": solved, "message": format!("Lessons solved: {solved} of {}.", all.len())}));
    }
    let lesson = lesson_p(s, p, CHECK)?;
    Ok(verdict(s, &lesson))
}

fn hint(s: &mut Session, p: &Value) -> Result<Value> {
    let lesson = lesson_p(s, p, HINT)?;
    let of = lesson.hints.len();
    let slot = s.demo_hints.get_mut(lesson.n - 1).ok_or_else(|| bad(HINT, "no such lesson"))?;
    if of == 0 {
        return Ok(json!({"lesson": lesson.n, "hint": 0, "of": 0, "text": "", "message": format!("Lesson {} has no hints yet.", lesson.n)}));
    }
    let k = (usize::from(*slot) + 1).min(of);
    *slot = u8::try_from(k).unwrap_or(u8::MAX);
    let text = lesson.hints.get(k - 1).cloned().unwrap_or_default();
    Ok(json!({"lesson": lesson.n, "hint": k, "of": of, "text": text, "message": format!("Hint {k} of {of}: {text}")}))
}

/// The motion graphic items of every finale shot in the open sequence.
fn finale_items(s: &Session) -> Vec<ItemId> {
    let Some(q) = s.active_sequence() else { return vec![] };
    let mut items: Vec<ItemId> = q
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter(|c| FINALE_SHOTS.contains(&c.name.as_str()) && s.project.podcast_graphics.contains_key(&c.item))
        .map(|c| c.item)
        .collect();
    items.sort();
    items.dedup();
    items
}

/// `graphic` after `f` ran on its loaded composition; None when nothing changed.
fn changed_graphic(
    graphic: &assembly_project::PodcastGraphic,
    f: impl FnOnce(&mut ec::Session) -> Result<()>,
) -> Result<Option<assembly_project::PodcastGraphic>> {
    let mut work = crate::podcast_graphics::load(graphic)?;
    f(&mut work)?;
    let mut out = graphic.clone();
    crate::podcast_graphics::save(&mut out, &work)?;
    Ok((&out != graphic).then_some(out))
}

/// Light (or dim) lesson N everywhere it shows, as one undo step:
/// - square N: `Light N` at 100 (or 20) in every finale shot;
/// - lesson N's scene (its clip "N Title"): the eye of every `Hint ...` layer off (or on);
/// - tile N: every clip named "Tile N" (`demo::TILE`, in any sequence) at opacity 100 (or the
///   ghost's `demo::TILE_GHOST`).
///
/// Lesson 10 has no square or tile: its hints are clips ("Hint gap"), turned off (or on).
fn light(s: &mut Session, p: &Value) -> Result<Value> {
    let n = p.get("lesson").and_then(Value::as_u64).filter(|n| (1..=10).contains(n)).ok_or_else(|| bad(LIGHT, "lesson must be 1-10"))?;
    let on = p.get("on").and_then(Value::as_bool).ok_or_else(|| bad(LIGHT, "on must be true or false"))?;
    if n == 10 {
        return light_finale_hints(s, on);
    }
    let items = finale_items(s);
    let mut graphics = vec![];
    for item in &items {
        let Some(graphic) = s.project.podcast_graphics.get(item) else { continue };
        let set = json!({"layer": format!("Light {n}"), "path": "transform/opacity", "value": if on { LIT } else { DIM }});
        if let Some(g) = changed_graphic(graphic, |work| work.execute_checked("prop.set", set).map(|_| ()).map_err(|e| bad(LIGHT, e.to_string())))? {
            graphics.push((*item, g));
        }
    }
    // Lesson N's hints.
    let lesson = lessons()?.into_iter().nth((n - 1) as usize).ok_or_else(|| bad(LIGHT, "no such lesson"))?;
    let marker = lesson.marker();
    let scene = s.active_sequence().and_then(|q| q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == marker).map(|c| c.item));
    if let Some((item, graphic)) = scene.and_then(|i| s.project.podcast_graphics.get(&i).map(|g| (i, g))) {
        // Every composition of the scene, nested ones included (scenes 6, 8 and 9 precompose).
        let hide = |work: &mut ec::Session| {
            let comps: Vec<(u64, Vec<u64>)> = work
                .project
                .comps()
                .map(|(id, c)| (id.0, c.layers.iter().filter(|l| l.name.starts_with(HINT_PREFIX)).map(|l| l.id.0).collect::<Vec<u64>>()))
                .filter(|(_, hints)| !hints.is_empty())
                .collect();
            for (comp, hints) in comps {
                work.execute_checked("layer.setSwitch", json!({"comp": comp, "layers": hints, "switch": "video", "value": !on}))
                    .map_err(|e| bad(LIGHT, e.to_string()))?;
            }
            Ok(())
        };
        if let Some(g) = changed_graphic(graphic, hide)? {
            graphics.push((item, g));
        }
    }
    // Tile N's opacity, in whichever sequence holds it.
    let tile = format!("{} {n}", crate::demo::TILE);
    let opacity = if on { 100.0 } else { crate::demo::TILE_GHOST };
    let tiles: Vec<(ItemId, assembly_project::ClipId)> = s
        .project
        .items
        .iter()
        .filter_map(|(id, it)| match &it.kind {
            assembly_project::ItemKind::Sequence(q) => Some((*id, q)),
            _ => None,
        })
        .flat_map(|(id, q)| q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.name == tile).map(move |c| (id, c.id)))
        .filter(|(seq, clip)| {
            let now = s
                .project
                .sequence(*seq)
                .and_then(|q| q.find_item(*clip))
                .and_then(|(_, c)| c.effects.iter().find(|e| e.effect == "opacity").map(|e| e.f64_at("opacity", c.source_in)));
            now != Some(opacity)
        })
        .collect();
    let count = graphics.len() + tiles.len();
    if count > 0 {
        let label = if on { format!("Light Square {n}") } else { format!("Dim Square {n}") };
        s.edit(&label, |project, _| {
            for (item, graphic) in graphics {
                project.podcast_graphics.insert(item, graphic);
            }
            for (seq, clip) in tiles {
                let Some((_, c)) = project.sequence_mut(seq).and_then(|q| q.find_item_mut(clip)) else { continue };
                let Some(e) = c.effects.iter_mut().find(|e| e.effect == "opacity") else { continue };
                let t = c.source_in;
                e.params
                    .entry("opacity".to_string())
                    .or_insert_with(|| assembly_project::Param::new(assembly_project::ParamValue::Float(100.0)))
                    .set_at(t, assembly_project::ParamValue::Float(opacity));
            }
            Ok(())
        })?;
    }
    let message = match (items.is_empty(), on) {
        (true, _) => "No finale to light yet.".to_string(),
        (false, true) => format!("Lit square {n} in the finale."),
        (false, false) => format!("Dimmed square {n} in the finale."),
    };
    Ok(json!({"lesson": n, "on": on, "clips": items.len(), "changed": count, "message": message}))
}

/// Lesson 10's hint clips (`Hint ...` in the open sequence) disabled when `on`, enabled when not.
fn light_finale_hints(s: &mut Session, on: bool) -> Result<Value> {
    let clips: Vec<assembly_project::ClipId> = s
        .active_sequence()
        .map(|q| q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.name.starts_with(HINT_PREFIX) && c.enabled == on).map(|c| c.id).collect())
        .unwrap_or_default();
    if !clips.is_empty() {
        s.edit_sequence(if on { "Hide Finale Hints" } else { "Show Finale Hints" }, |q, _, _| {
            for id in &clips {
                if let Some((_, c)) = q.find_item_mut(*id) {
                    c.enabled = !on;
                }
            }
            Ok(())
        })?;
    }
    let message = if on { "Finale hints off." } else { "Finale hints on." };
    Ok(json!({"lesson": 10, "on": on, "clips": 0, "changed": clips.len(), "message": message}))
}

/// Help > Check Lesson: `demo.check`, then (lessons 1-10) `demo.light` with on = solved (the only
/// undo step). Returns the verdict with `message` templated for the status line: "Solved. Square N
/// is lit in the finale." / "Not yet. <found>". `demo.check` alone stays a query.
pub fn check_and_light(s: &mut Session, p: Value) -> Result<Value> {
    let mut verdict = s.execute(CHECK, p)?;
    let Some(n) = verdict["lesson"].as_u64() else { return Ok(verdict) };
    let solved = verdict["solved"] == true;
    let lit = s.execute(LIGHT, json!({"lesson": n, "on": solved}))?["clips"].as_u64().unwrap_or(0) > 0;
    verdict["message"] = json!(match (solved, n <= 9, lit) {
        (true, true, true) => format!("Solved. Square {n} is lit in the finale."),
        (true, true, false) => format!("Solved. Square {n} will light in the finale."),
        (true, false, _) => "Solved.".to_string(),
        (false, ..) => format!("Not yet. {}", verdict["found"].as_str().unwrap_or_default()),
    });
    Ok(verdict)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: CHECK,
            label: "Check Lesson",
            menu: &["Help"],
            shortcut: None,
            params: r#"{"lesson":1-10|"all"? (default: the demo scene under the playhead)} is the demo lesson solved? Measures the scene; returns lesson, title, task, solved, found (what was measured), message. "all" returns lessons[] and solved (a count)"#,
            enabled: has_seq,
            run: check,
            journal: false,
        },
        CommandSpec {
            id: HINT,
            label: "Show Lesson Hint",
            menu: &["Help"],
            shortcut: None,
            params: r#"{"lesson":1-10? (default: the demo scene under the playhead)} the next authored hint for the demo lesson (1, 2, 3, then 3 again); returns lesson, hint, of, text, message"#,
            enabled: has_seq,
            run: hint,
            journal: false,
        },
        CommandSpec {
            id: LIGHT,
            label: "Light Lesson Square",
            menu: &[],
            shortcut: None,
            params: r#"{"lesson":1-10,"on":bool} lights (opacity 100) or dims (20) square N, the layer "Light N", in every finale shot (Assembled, Squeeze, End card) of the open sequence; also turns lesson N's "Hint ..." layers off (on) and tile N to opacity 100 (35). Lesson 10: turns its "Hint ..." clips (the gap hint) off (on). One undo step; returns clips (finale shots), changed, message"#,
            enabled: has_seq,
            run: light,
            journal: true,
        },
    ]
}

#[cfg(test)]
mod tests;
