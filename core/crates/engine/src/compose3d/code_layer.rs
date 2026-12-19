//! Code layers in motion graphics (lane: code-layer-2d, `docs/compose-3d.md`): a comp-sized layer
//! whose pixels a script draws every frame (a Canvas-2D or Three.js clip script,
//! `CLIP-CONTRACT.md`). The motion engine keeps the script, its reported controls and the user's values
//! (`LayerSource::Code`); here the layer runs as an embedded the editing engine [`Scene3d`] the size of
//! the comp, through the same helper, cache, breaker and failure card as 3D Scene layers
//! (`assembly_render::scene3d`). Preview and export are the same call.
//!
//! Commands: `compose3d.addCodeLayer` (one new layer), `code.setCode`, `code.setControl`,
//! `code.keyframe` (`item` = the graphic + `layer` (+ `compPath`); also code 3D Scene layers).

use std::sync::Arc;

use assembly_motion_engine as ec;
use assembly_project::{Scene3d, SceneControl, SceneSource};
use assembly_render::scene3d;
use assembly_time::{FrameRate, Tick};
use ec::project::code::CodeLayer;
use ec::render::code::CodeRequest;
use serde_json::{Value, json};

use super::layer::SceneRef;
use crate::commands::{CommandSpec, bad, has_seq, str_p};
use crate::{Result, Session};

pub(crate) const ADD: &str = "compose3d.addCodeLayer";

/// The scene a code layer runs as: its script embedded, `size` (fitted into the helper's limit),
/// the comp's `rate`, `duration` (layer time) long, reading files only from the layer's `assets`
/// folder (none when it has no folder).
pub(crate) fn scene_of(code: &CodeLayer, size: (u32, u32), rate: ec::time::FrameRate, duration: ec::time::Tick) -> std::result::Result<Scene3d, String> {
    let rate = FrameRate::new(rate.num, rate.den);
    let frames = u32::try_from(rate.sane().frame_at(Tick(duration.0)).max(1)).unwrap_or(1).min(assembly_project::SCENE3D_MAX_FRAMES);
    let (w, h) = scene3d::fit_size(size);
    let mut sc = Scene3d::new(SceneSource::Embedded { code: code.code.clone() }, code.assets.clone(), w, h, rate, frames);
    sc.controls_schema = code.controls_schema.clone();
    for (name, v) in &code.controls {
        let c: SceneControl = serde::Deserialize::deserialize(v).map_err(|e| format!("code layer control {name:?}: {e}"))?;
        sc.controls.insert(name.clone(), c);
    }
    fill_schema(&mut sc);
    sc.check()?;
    Ok(sc)
}

/// The scene of code layer `l` in comp `c`.
pub(crate) fn scene_of_layer(code: &CodeLayer, c: &ec::project::Comp, l: &ec::project::Layer) -> std::result::Result<Scene3d, String> {
    scene_of(code, (c.width, c.height), c.frame_rate, l.out_point - l.start_time)
}

/// Store an edited scene back into the code layer (script, schema, values).
pub(crate) fn write(code: &mut CodeLayer, sc: &Scene3d) -> std::result::Result<(), String> {
    let SceneSource::Embedded { code: text } = &sc.source else { return Err("a code layer holds a script".into()) };
    code.code.clone_from(text);
    code.controls_schema = sc.controls_schema.clone();
    code.controls =
        sc.controls.iter().map(|(k, c)| Ok((k.clone(), serde_json::to_value(c).map_err(|e| e.to_string())?))).collect::<std::result::Result<_, String>>()?;
    Ok(())
}

/// A script scene whose controls are still unknown takes the schema the helper reported for it
/// (after a frame or the background load), so Properties and the control commands work.
pub(crate) fn fill_schema(sc: &mut Scene3d) {
    if sc.controls_schema.is_null()
        && !matches!(sc.source, SceneSource::Structured(_))
        && let Some(v) = assembly_scene::status::schema(sc.schema_key()).and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(Value::is_object)
    {
        sc.controls_schema = v;
        sc.prune_controls();
    }
}

/// [`ec::render::FootageSource::code_frame`] for motion graphics: the script's frame at layer time
/// `req.time`, drawn at `req.width` x `req.height`; a failed frame is the "Code layer failed at
/// 0:12" card with the script's error.
pub(crate) fn code_frame(req: &CodeRequest) -> Option<Arc<ec::raster::Image>> {
    let sc = match scene_of(req.code, req.comp_size, req.rate, req.duration) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("code layer {}: {e}", req.layer.0);
            return None;
        }
    };
    let key = scene3d::layer_key(req.comp.0, req.layer.0);
    let f = scene3d::code_layer_frame(key, &sc, Tick(req.time.0), (req.width, req.height));
    Some(Arc::new(ec::raster::Image::from_rgba8(f.width, f.height, &f.to_rgba8())))
}

/// `compose3d.addCodeLayer`: The motion engine `layer.newCode` in the graphic's (nested) comp, one Undo.
fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let code = crate::scene3d_chat::code_p(p, ADD)?.ok_or_else(|| bad(ADD, "`code` must be the script (an ES module with render(frame, ctx))"))?;
    let item = crate::podcast_graphics::target(s, p)?;
    let mut graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad(ADD, "missing graphic"))?;
    let mut work = crate::podcast_graphics::load(&graphic)?;
    let path: Vec<u64> = match p.get("compPath") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| bad(ADD, "compPath must contain nested layer ids"))?,
    };
    let (comp, _) = crate::podcast_composition::resolve_path(&work.project, graphic.comp, &path, assembly_time::Tick::ZERO)?;
    // `why` (engine-first rule) is checked and stored by the motion engine's `layer.newCode`.
    let mut params = json!({"code": code, "why": p.get("why")});
    if let Some(n) = str_p(p, "name") {
        params["name"] = json!(n);
    }
    work.open_comp(ec::project::ItemId(comp));
    let r = work.execute_checked("layer.newCode", params).map_err(|e| bad(ADD, e.to_string()))?;
    crate::podcast_graphics::save(&mut graphic, &work)?;
    s.edit("New Code Layer", |project, _| {
        project.podcast_graphics.insert(item, graphic);
        Ok(())
    })?;
    let layer = r["layer"].as_u64().unwrap_or_default();
    // Learn the script's controls without waiting for a frame (Properties shows them).
    if let Ok(sc) =
        SceneRef::from_params(&json!({"item": item.0, "layer": layer, "compPath": path}), ADD).and_then(|r| r.scene(&s.project, ADD).map(|c| c.into_owned()))
    {
        crate::scene3d::load_schema_in_background(sc);
    }
    Ok(json!({"item": item.0, "layer": layer, "compPath": path}))
}

/// `code.setCode {item, layer, compPath?, code, why}`: replace the script (controls it no longer names
/// are dropped; the rest keep their values). A code layer's `why` is required again (the engine-first
/// rule of `layer.newCode`): a rewrite may be a different effect. One Undo.
fn set_code(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "code.setCode";
    let r = layer_ref(p, CMD)?;
    let SceneRef::Layer(l) = &r else { return Err(bad(CMD, "need `layer`")) }; // layer_ref made sure
    let code = crate::scene3d_chat::code_p(p, CMD)?.ok_or_else(|| bad(CMD, "need `code` (the whole script)"))?.to_string();
    let why = str_p(p, "why").map(str::trim).filter(|w| w.chars().count() >= ec::project::code::MIN_WHY_CHARS);
    let sc = s.edit("Edit Code Layer Script", |pr, _| {
        let sc = r.edit(pr, CMD, |sc| {
            sc.controls = crate::scene3d_chat::kept_controls(&sc.controls, &code);
            sc.controls_schema = Value::Null;
            sc.source = SceneSource::Embedded { code };
            fill_schema(sc);
            Ok(sc.clone())
        })?;
        // A code 3D Scene layer has no `why`.
        super::layer::update(pr, l, CMD, |source| match source {
            ec::project::LayerSource::Code(c) => {
                c.why = why
                    .ok_or_else(|| {
                        bad(CMD, "`why` must say what the layers, text/shape animators and effects can't do here (code layers are for what they can't express)")
                    })?
                    .to_string();
                Ok(())
            }
            _ => Ok(()),
        })?;
        Ok(sc)
    })?;
    crate::scene3d::load_schema_in_background(sc);
    Ok(json!({"item": r.item().0}))
}

/// `item` (the graphic) + `layer` are both required for the `code.*` commands.
fn layer_ref(p: &Value, cmd: &str) -> Result<SceneRef> {
    match SceneRef::from_params(p, cmd)? {
        r @ SceneRef::Layer(_) => Ok(r),
        SceneRef::Item(_) => Err(bad(cmd, "need `layer` (a code layer or code 3D Scene layer of the graphic `item`)")),
    }
}

fn set_control(s: &mut Session, p: &Value) -> Result<Value> {
    layer_ref(p, "code.setControl")?;
    crate::scene3d_controls::set_control_as(s, p, "code.setControl")
}

fn keyframe(s: &mut Session, p: &Value) -> Result<Value> {
    layer_ref(p, "code.keyframe")?;
    crate::scene3d_controls::keyframe_as(s, p, "code.keyframe")
}

pub(super) fn commands() -> Vec<CommandSpec> {
    let spec = |id, label, params, run| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal: true };
    vec![
        spec(
            ADD,
            "Add Code Layer",
            "{item? motion graphic (default selected), compPath? root-to-child layer ids, code: ES module script (CLIP-CONTRACT.md: render(frame, ctx) draws ctx.canvas with getContext('2d') or Three.js; export const controls for keyframeable controls; start from code.guide), why: what the layers, animators and effects can't do here (required), name?} adds a comp-sized, transparent code layer on top of the composition; returns item, layer, compPath",
            add,
        ),
        spec(
            "code.setCode",
            "Set Code Layer Script",
            "{item: motion graphic, layer: code layer (or code 3D Scene layer), compPath?, code: the whole script, why: what the layers, animators and effects can't do here (required for a code layer)} replaces the script; controls it no longer names are dropped",
            set_code,
        ),
        spec(
            "code.setControl",
            "Set Code Layer Control",
            r##"{item: motion graphic, layer, compPath?, name, value: json (number | "#rrggbb" | [x,y(,z)] | bool | str; null = script default)} sets a constant (drops the control's keyframes)"##,
            set_control,
        ),
        spec(
            "code.keyframe",
            "Set Code Layer Keyframe",
            r#"{item: motion graphic, layer, compPath?, control, frame: layer frame at the comp's rate, value?, remove?, ease?: "linear"|"ease_in_out"} adds/replaces or removes a control keyframe"#,
            keyframe,
        ),
    ]
}

/// What Properties and `podcast.graphic.inspect` show for a code layer or a code 3D Scene layer
/// (`code` on each layer row; null for other layers): the script's controls at comp time `at`
/// (`frame` = the layer frame there) with their keyframe frames, and the last failure.
pub(crate) fn snapshot(c: &ec::project::Comp, l: &ec::project::Layer, comp: ec::project::ItemId, at: ec::time::Tick) -> Value {
    let sc = match &l.source {
        ec::project::LayerSource::Code(code) => scene_of_layer(code, c, l).ok(),
        ec::project::LayerSource::Scene3d(sl) => super::layer::scene_of_layer(sl, "podcast.graphic").ok(),
        _ => return Value::Null,
    };
    let Some(sc) = sc else { return Value::Null };
    let rate = sc.rate.sane();
    let frame = rate.frame_at(Tick(l.layer_time(at).0)).clamp(0, i64::from(sc.duration_frames.saturating_sub(1))) as u32;
    let controls: serde_json::Map<String, Value> = sc
        .controls_schema
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, spec)| {
            let c = sc.controls.get(name);
            let value = sc.control_at(name, frame).or_else(|| spec.get("default").cloned()).unwrap_or(Value::Null);
            (name.clone(), json!({"spec": spec, "value": value, "keys": c.map(|c| c.keys.iter().map(|k| k.0).collect::<Vec<_>>()).unwrap_or_default(), "animatable": sc.control_animatable(name), "ease": c.map(|c| c.ease)}))
        })
        .collect();
    let key = scene3d::layer_key(comp.0, l.id.0);
    json!({
        "kind": if matches!(l.source, ec::project::LayerSource::Code(_)) { "code" } else { "scene3d" },
        "loaded": !sc.controls_schema.is_null(),
        "controls": controls,
        "frame": frame,
        "frames": sc.duration_frames,
        "fps": rate.as_f64(),
        "failure": assembly_scene::status::failure(key.0),
        "codeBytes": match &sc.source { SceneSource::Embedded { code } => code.len(), _ => 0 },
        "why": match &l.source { ec::project::LayerSource::Code(code) => code.why.as_str(), _ => "" },
    })
}

#[cfg(all(test, unix))]
mod tests {
    use assembly_render::scene3d::{layer_key, stop_all};
    use assembly_scene::HelperConfig;
    use ec::project::{Comp, ItemId, ItemKind, LayerSource, Project, Solid, build};
    use ec::render::{FootageSource, RenderOpts, Renderer};
    use ec::time::{FrameRate as EcRate, Tick as EcTick};

    use super::*;

    /// A 2D canvas script: a red box `x` (control, 0..1) of the width across, top half, half as
    /// wide as the canvas; throws from frame 45 on when `fail` is in the code.
    fn script(fail: bool) -> String {
        format!(
            "export const controls = {{ x: {{ type: 'number', default: 0, min: 0, max: 1 }} }};\n\
             let g;\nexport function setup(ctx) {{ g = ctx.canvas.getContext('2d'); }}\n\
             export function render(frame, ctx) {{\n  {}\n  g.fillStyle = '#ff0000';\n  g.fillRect(ctx.controls.x * ctx.width, 0, ctx.width / 2, ctx.height / 2);\n}}\n",
            if fail { "if (frame >= 45) throw new Error('boom');" } else { "" }
        )
    }

    struct Host;
    impl FootageSource for Host {
        fn frame(&self, _: ItemId, _: &ec::project::Footage, _: EcTick) -> Option<Arc<ec::raster::Image>> {
            None
        }
        fn code_frame(&self, req: &CodeRequest) -> Option<Arc<ec::raster::Image>> {
            code_frame(req)
        }
    }

    /// A 64x32, 2 s comp: the code layer over a blue solid.
    fn comp(code: CodeLayer) -> (Project, ItemId) {
        let mut p = Project::default();
        let c = Comp::new(64, 32, EcRate::FPS_30, EcTick::from_seconds_f64(2.0));
        let cid = p.add_item("Comp", ec::color::Label::Sandstone, None, ItemKind::Comp(c.clone().into()));
        let l = build::layer(&mut p, &c, "Code", LayerSource::Code(Box::new(code)), (64, 32), None);
        let sid = p.add_item("Blue", ec::color::Label::Blue, None, ItemKind::Solid(Solid { color: [0.0, 0.0, 1.0], width: 64, height: 32, pixel_aspect: 1.0 }));
        let solid = build::layer(&mut p, &c, "Blue", LayerSource::Solid { item: sid }, (64, 32), None);
        p.comp_mut(cid).unwrap().layers.extend([l, solid]);
        (p, cid)
    }

    fn render(p: &Project, cid: ItemId, t: f64, scale: f64) -> ec::raster::Image {
        Renderer::new(p, &Host, RenderOpts { scale, ..Default::default() }).comp_frame(cid, EcTick::from_seconds_f64(t))
    }

    fn red(px: [f32; 4]) -> bool {
        px[0] > 0.9 && px[2] < 0.1 && px[3] > 0.99
    }
    fn blue(px: [f32; 4]) -> bool {
        px[2] > 0.9 && px[0] < 0.1
    }

    #[test]
    fn a_code_layer_round_trips_through_its_scene() {
        let mut code = CodeLayer::new("export function render() {}");
        code.controls_schema = json!({"x": {"type": "number", "default": 0, "min": 0, "max": 1, "animatable": true}});
        code.controls.insert("x".into(), json!({"value": 0.5, "keys": [[0, 0], [30, 1]]}));
        let sc = scene_of(&code, (640, 360), EcRate::FPS_30, EcTick::from_seconds_f64(2.0)).unwrap();
        assert_eq!((sc.width, sc.height, sc.duration_frames), (640, 360, 60));
        assert_eq!(sc.control_at("x", 15), Some(json!(0.5)));
        let mut back = CodeLayer::new("");
        write(&mut back, &sc).unwrap();
        assert_eq!(back, code);
        // Hostile values: a control that is not a control is refused, not dropped silently.
        code.controls.insert("y".into(), json!("nope"));
        assert!(scene_of(&code, (64, 64), EcRate::FPS_30, EcTick(1)).is_err());
    }

    /// Real helper (2D canvas, no GPU needed): the layer composites over the 2D solid with alpha,
    /// a keyframed control moves the pixels, frames are deterministic across a helper restart and
    /// a draft render draws the smaller size; a script error is the "Code layer failed" card.
    #[test]
    fn real_helper_code_layer_renders_animates_and_fails_as_a_card() {
        if HelperConfig::locate().is_err() {
            eprintln!("scene helper not built; skipping");
            return;
        }
        stop_all();
        let mut code = CodeLayer::new(script(true));
        code.controls_schema = json!({"x": {"type": "number", "default": 0, "min": 0, "max": 1, "animatable": true}});
        code.controls.insert("x".into(), json!({"value": 0, "keys": [[0, 0], [30, 0.5]]}));
        let (p, cid) = comp(code);
        let key = layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0);
        let a = render(&p, cid, 0.0, 1.0);
        assert!(red(a.get(8, 4)), "{:?} {:?}", a.get(8, 4), assembly_scene::status::failure(key.0));
        assert!(blue(a.get(8, 28)) && blue(a.get(48, 4)), "transparent where the script draws nothing");
        // Keyframed control: at frame 30 the box starts half way across.
        let b = render(&p, cid, 1.0, 1.0);
        assert!(blue(b.get(8, 4)) && red(b.get(48, 4)), "{:?} {:?}", b.get(8, 4), b.get(48, 4));
        // Same frame, same pixels, from a fresh helper; draft size drawn by the helper.
        stop_all();
        assert_eq!(render(&p, cid, 1.0, 1.0).data, b.data);
        let d = render(&p, cid, 0.0, 0.5);
        assert_eq!((d.width, d.height), (32, 16));
        assert!(red(d.get(4, 2)));
        // Frame 45 throws: an opaque card over the comp, naming the script's error.
        let f = render(&p, cid, 1.5, 1.0);
        for (x, y) in [(1, 1), (32, 16), (62, 30)] {
            let px = f.get(x, y);
            assert!(px[3] > 0.99 && px[0] > px[2], "({x},{y}) {px:?}");
        }
        assert!(assembly_scene::status::failure(key.0).is_some_and(|m| m.contains("boom")));
        // The next frame works again.
        assert!(red(render(&p, cid, 0.0, 1.0).get(8, 4)));
        stop_all();
    }

    /// A code layer's `assets` folder is the script's: a `FontFace` url loads a font from it.
    #[test]
    fn real_helper_code_layer_loads_a_font_from_its_assets_folder() {
        if HelperConfig::locate().is_err() {
            eprintln!("scene helper not built; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("fc-code-assets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-engine/tests/assets/fonts/kenpixel.ttf"), dir.join("kenpixel.ttf"))
            .unwrap();
        let code = "let ok = false, err = '';\n\
            export async function setup(ctx) { const ff = new FontFace('Pix', 'url(kenpixel.ttf)'); document.fonts.add(ff); await document.fonts.ready; ok = ff.status === 'loaded'; }\n\
            export function render(frame, ctx) { const g = ctx.canvas.getContext('2d');\n\
              g.font = '20px sans-serif'; const a = g.measureText('Wii').width; g.font = '20px Pix'; const b = g.measureText('Wii').width;\n\
              if (!ok || Math.abs(a - b) < 1) throw new Error('font not loaded ' + a + ' ' + b);\n\
              g.fillStyle = '#ff0000'; g.fillRect(0, 0, 32, 16); }";
        let mut layer = CodeLayer::new(code);
        layer.assets = std::fs::canonicalize(&dir).unwrap().to_string_lossy().into_owned();
        let (p, cid) = comp(layer.clone());
        let key = layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0);
        let a = render(&p, cid, 0.0, 1.0);
        assert!(red(a.get(8, 4)), "{:?} {:?}", a.get(8, 4), assembly_scene::status::failure(key.0));
        // Without the folder the font file is not there: the script fails (its error card).
        layer.assets.clear();
        let (p, cid) = comp(layer);
        let key = layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0);
        let b = render(&p, cid, 0.0, 1.0);
        eprintln!("no assets folder: {:?}", assembly_scene::status::failure(key.0));
        // (the failure status itself can be cleared by another test's stop_all)
        assert!(!red(b.get(8, 4)), "{:?}", b.get(8, 4));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Commands end to end in a graphic on the timeline: add a 2D code layer, its controls load
    /// (Properties' `code` row), a keyframed control changes the Program picture, the exported
    /// frame is the Program frame, setCode / undo; and a code 3D Scene layer's controls work too.
    #[test]
    fn real_helper_code_layer_commands_preview_and_export() {
        if HelperConfig::locate().is_err() {
            eprintln!("scene helper not built; skipping");
            return;
        }
        stop_all();
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "S", "fps": 30.0, "width": 640, "height": 360})).unwrap();
        let item = s.execute("podcast.graphic.add", json!({"title": "T", "subtitle": "S", "duration": 4})).unwrap()["item"].as_u64().unwrap();
        // Engine-first: no reason, no code layer.
        let e = s.execute(ADD, json!({"item": item, "code": script(false), "name": "Box"})).unwrap_err().to_string();
        assert!(e.contains("why"), "{e}");
        let r = s.execute(ADD, json!({"item": item, "code": script(false), "name": "Box", "why": "a test box moved by a control"})).unwrap();
        let layer = r["layer"].as_u64().unwrap();
        let row = |s: &mut Session| -> Value {
            let v = s.execute("podcast.graphic.inspect", json!({"item": item})).unwrap();
            v["layers"].as_array().unwrap().iter().find(|l| l["id"] == layer).cloned().unwrap()
        };
        assert_eq!(row(&mut s)["kind"], "Code");
        assert_eq!(row(&mut s)["code"]["why"], "a test box moved by a control");
        // The background load reports the controls (Properties shows them without a frame).
        let mut loaded = false;
        for _ in 0..200 {
            if row(&mut s)["code"]["loaded"] == true {
                loaded = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(loaded, "{}", row(&mut s)["code"]);
        assert_eq!(row(&mut s)["code"]["controls"]["x"]["spec"]["max"], 1);
        let at = |s: &mut Session, f: i64| {
            s.set_playhead(assembly_time::FrameRate::FPS_30.tick_of(f));
            s.render_program(1.0).unwrap().over_black_rgba8()
        };
        let before = at(&mut s, 30);
        s.execute("code.keyframe", json!({"item": item, "layer": layer, "control": "x", "frame": 0, "value": 0})).unwrap();
        s.execute("code.keyframe", json!({"item": item, "layer": layer, "control": "x", "frame": 30, "value": 0.5})).unwrap();
        assert_eq!(row(&mut s)["code"]["controls"]["x"]["keys"], json!([0, 30]));
        let keyed = at(&mut s, 30);
        assert_ne!(before, keyed, "the keyframed control moves the box");
        assert_eq!(at(&mut s, 0), before, "frame 0 keeps x = 0");
        // Export frame == Program frame.
        let dir = std::env::temp_dir().join(format!("appa-code-layer-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        s.set_playhead(assembly_time::FrameRate::FPS_30.tick_of(30));
        s.execute("file.exportFrame", json!({"path": dir.join("f.png").to_string_lossy()})).unwrap();
        let png = assembly_testkit::golden::read_png(&dir.join("f.png")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // The still keeps the sequence's alpha; the Program view is over black.
        let over_black: Vec<u8> = png
            .px
            .chunks(4)
            .flat_map(|p| {
                let k = |c: u8| ((u16::from(c) * u16::from(p[3]) + 127) / 255) as u8;
                [k(p[0]), k(p[1]), k(p[2]), 255]
            })
            .collect();
        // Rows the code layer's box covers (the lower third's semi-transparent graphic pixels are
        // matted differently by the still writer; that predates code layers).
        let top = 640 * 180 * 4;
        let off = over_black[..top].iter().zip(&keyed[..top]).filter(|(a, b)| a.abs_diff(**b) > 1).count();
        assert_eq!((png.w, png.h, off), (640, 360, 0), "the exported frame is the Program frame");
        // Constant value, script replaced, undo.
        s.execute("code.setControl", json!({"item": item, "layer": layer, "name": "x", "value": 1})).unwrap();
        assert_eq!(row(&mut s)["code"]["controls"]["x"]["keys"], json!([]));
        assert!(s.execute("code.setControl", json!({"item": item, "layer": layer, "name": "x", "value": 7})).is_err(), "out of range");
        assert!(s.execute("code.setControl", json!({"item": item, "name": "x", "value": 1})).is_err(), "needs a layer");
        let blank = "export function render(f, ctx) { ctx.canvas.getContext('2d'); }";
        // A rewrite says why again (it may be a different effect); the reason shown is the new one.
        let e = s.execute("code.setCode", json!({"item": item, "layer": layer, "code": blank})).unwrap_err().to_string();
        assert!(e.contains("why"), "{e}");
        assert_eq!(row(&mut s)["code"]["why"], "a test box moved by a control", "nothing changed");
        s.execute("code.setCode", json!({"item": item, "layer": layer, "code": blank, "why": "a blank canvas for a test"})).unwrap();
        assert_eq!(row(&mut s)["code"]["why"], "a blank canvas for a test");
        assert_eq!(row(&mut s)["code"]["controls"], json!({}), "x is gone with the old script");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(row(&mut s)["code"]["controls"]["x"]["value"], 1);
        // A code 3D Scene layer: its controls are in the same row and keyframeable.
        let scene = s.execute(super::super::layer::ADD, json!({"item": item, "code": script(false)})).unwrap()["layer"].as_u64().unwrap();
        s.set_playhead(Tick::ZERO);
        s.render_program(1.0).unwrap(); // the frame reports the schema
        s.execute("code.keyframe", json!({"item": item, "layer": scene, "control": "x", "frame": 10, "value": 0.25})).unwrap();
        let v = s.execute("podcast.graphic.inspect", json!({"item": item})).unwrap();
        let srow = v["layers"].as_array().unwrap().iter().find(|l| l["id"] == scene).cloned().unwrap();
        assert_eq!((srow["code"]["kind"].clone(), srow["code"]["controls"]["x"]["keys"].clone()), (json!("scene3d"), json!([10])));
        stop_all();
    }
}
