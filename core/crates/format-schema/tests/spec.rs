//! The published format spec (`docs/format/`) cannot drift from the code:
//! - the committed schema and field reference must equal what the Rust types generate;
//! - every `.assembly` fixture in the repo, upgraded to the current schema, validates;
//! - a freshly saved project (editing data plus a motion graphic with every layer kind) validates,
//!   including the embedded motion graphics document.
//!
//! `UPDATE_FORMAT_SPEC=1 cargo test -p assembly-format-schema` rewrites the committed files.

use std::path::{Path, PathBuf};

use assembly_format::{MIGRATIONS, SCHEMA_VERSION, decode, detect_version, encode, migrate_with};
use assembly_format_schema::{MOTION_FILE_DEF, reference_markdown, schema};
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::keyframe::{ShapePath, TextDoc, Value as EcValue};
use assembly_motion_project::{Comp, Expression, GroupKind, ItemKind as EcItemKind, LayerSource, LightKind, MaskMode, Solid};
use assembly_project::{ItemId, ItemKind, Label, PodcastGraphic, Project, Scene3d, SceneSource, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn docs() -> PathBuf {
    repo().join("docs/format")
}

/// Validation errors of `doc` against `schema` (empty = valid).
fn errors(schema: &Value, doc: &Value) -> Vec<String> {
    let v = jsonschema::draft202012::new(schema).unwrap();
    v.iter_errors(doc).take(20).map(|e| format!("{} at {}", e, e.instance_path())).collect()
}

/// The schema of the embedded motion graphics document alone (same `$defs`).
fn motion_schema(full: &Value) -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$ref": format!("#/$defs/{MOTION_FILE_DEF}"),
        "$defs": full["$defs"].clone()
    })
}

/// Validate a whole file, including every embedded motion graphics document.
fn check(full: &Value, doc: &Value, what: &str) {
    let e = errors(full, doc);
    assert!(e.is_empty(), "{what} does not match the schema:\n{}", e.join("\n"));
    let motion = motion_schema(full);
    for (id, g) in doc["project"]["podcast_graphics"].as_object().into_iter().flatten() {
        let text = g["project"].as_str().unwrap_or_else(|| panic!("{what}: graphic {id} has no project text"));
        let inner: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{what}: graphic {id} is not JSON: {e}"));
        let e = errors(&motion, &inner);
        assert!(e.is_empty(), "{what}: motion graphic {id} does not match the schema:\n{}", e.join("\n"));
    }
}

fn update_or_compare(path: &Path, generated: &str) {
    if std::env::var_os("UPDATE_FORMAT_SPEC").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, generated).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        committed == generated,
        "{} is out of date with the Rust types. Run `UPDATE_FORMAT_SPEC=1 cargo test -p assembly-format-schema`, review the diff, \
         and bump the schema version (crates/format) if the change is not backward compatible.",
        path.display()
    );
}

#[test]
fn committed_schema_and_reference_are_current() {
    let s = schema();
    update_or_compare(&docs().join("assembly.schema.json"), &(serde_json::to_string_pretty(&s).unwrap() + "\n"));
    update_or_compare(&docs().join("reference.md"), &reference_markdown(&s));
}

#[test]
fn schema_is_valid_and_describes_this_version() {
    let s = schema();
    jsonschema::meta::validate(&s).unwrap();
    assert_eq!(s["properties"]["schema_version"]["const"], SCHEMA_VERSION);
    let gp = &s["$defs"]["PodcastGraphic"]["properties"]["project"];
    assert_eq!(gp["contentSchema"]["$ref"], format!("#/$defs/{MOTION_FILE_DEF}"));
}

fn fixtures() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in ["crates/format/tests/fixtures", "crates/engine/tests/fixtures"] {
        for e in std::fs::read_dir(repo().join(dir)).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "assembly") {
                out.push(p);
            }
        }
    }
    out.sort();
    assert!(out.len() >= 8, "fixtures moved? found {out:?}");
    out
}

/// Every fixture, upgraded by the migration chain to the current schema, matches the schema, and
/// so does the file the current build writes after opening it.
#[test]
fn every_fixture_validates_after_upgrade_and_resave() {
    let s = schema();
    for path in fixtures() {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(&path).unwrap();
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        let found = detect_version(&doc).unwrap();
        let upgraded = migrate_with(MIGRATIONS, doc, found).unwrap();
        check(&s, &upgraded, &format!("{name} (schema v{found}, upgraded)"));
        let resaved: Value = serde_json::from_slice(&encode(&decode(&bytes).unwrap().project, false).unwrap()).unwrap();
        check(&s, &resaved, &format!("{name} (resaved)"));
    }
}

/// A motion graphics project with every layer kind, effects, masks, keyframes and an expression.
fn motion_project() -> (assembly_motion_project::Project, u64) {
    let mut p = assembly_motion_project::Project::default();
    let comp = Comp::new(1920, 1080, assembly_motion_time::FrameRate::FPS_30, assembly_motion_time::Tick::from_seconds_f64(5.0));
    let cid = p.add_item("Lower Third", assembly_motion_color::Label::Sandstone, None, EcItemKind::Comp(comp.clone().into()));
    let pre = p.add_item("Precomp", assembly_motion_color::Label::Sandstone, None, EcItemKind::Comp(comp.clone().into()));
    let sid = p.add_item(
        "Backing",
        assembly_motion_color::Label::Red,
        None,
        EcItemKind::Solid(Solid { color: [0.1, 0.1, 0.1], width: 1920, height: 1080, pixel_aspect: 1.0 }),
    );
    let mut layers = Vec::new();

    let mut solid = build::layer(&mut p, &comp, "Backing", LayerSource::Solid { item: sid }, (1920, 1080), None);
    {
        let mut next = p.next_id;
        let mut ids = Ids(&mut next);
        let mut blur = ids.group("ec.blur.gaussian", "Gaussian Blur");
        blur.kind = GroupKind::Effect { effect: "ec.blur.gaussian".into() };
        let mut amount = ids.prop("blurriness", "Blurriness", EcValue::Scalar(0.0));
        amount.set_animated(true, assembly_motion_time::Tick::ZERO);
        amount.set_value_at(assembly_motion_time::Tick::from_seconds_f64(1.0), EcValue::Scalar(12.0));
        blur.children.push(amount.into());
        let mask = build::mask(&mut ids, "Mask 1", ShapePath::rect([960.0, 900.0], 1600.0, 200.0), MaskMode::Add, [255, 0, 0]);
        p.next_id = next;
        solid.props.sub_mut("effects").unwrap().children.push(blur.into());
        solid.props.sub_mut("masks").unwrap().children.push(mask.into());
    }
    let op = solid.props.prop_mut("transform/opacity").unwrap();
    op.set_animated(true, assembly_motion_time::Tick::ZERO);
    op.set_value_at(assembly_motion_time::Tick::from_seconds_f64(0.5), EcValue::Scalar(80.0));
    op.expr = Some(Expression { text: "value * 1".into(), enabled: true });
    layers.push(solid);

    let mut text = build::layer(&mut p, &comp, "Title", LayerSource::Text, (0, 0), None);
    if let Some(src) = text.props.prop_mut("text/sourceText") {
        src.value = EcValue::Text(Box::new(TextDoc { text: "Jane Doe".into(), ..TextDoc::default() }));
    }
    layers.push(text);

    let mut shape = build::layer(&mut p, &comp, "Bar", LayerSource::Shape, (0, 0), None);
    {
        let mut next = p.next_id;
        let mut ids = Ids(&mut next);
        let items = vec![
            build::shape_rect(&mut ids, [400.0, 20.0], [0.0, 0.0], 4.0),
            build::shape_ellipse(&mut ids, [40.0, 40.0], [220.0, 0.0]),
            build::shape_fill(&mut ids, [1.0, 0.8, 0.0, 1.0]),
            build::shape_stroke(&mut ids, [0.0, 0.0, 0.0, 1.0], 2.0),
            build::shape_trim(&mut ids, 0.0, 100.0, 0.0),
            build::shape_repeater(&mut ids, 3.0, [0.0, 30.0]),
        ];
        let g = build::shape_group(&mut ids, "Group 1", items);
        p.next_id = next;
        shape.props.sub_mut("contents").unwrap().children.push(g.into());
    }
    layers.push(shape);

    for (name, src) in [
        ("Precomp", LayerSource::Comp { item: pre }),
        ("Null 1", LayerSource::Null),
        ("Camera 1", LayerSource::Camera),
        ("Light 1", LayerSource::Light { kind: LightKind::Spot }),
        ("Cube", LayerSource::Primitive { kind: assembly_motion_project::PrimitiveKind::Cube }),
    ] {
        layers.push(build::layer(&mut p, &comp, name, src, (1920, 1080), None));
    }
    let mut code = assembly_motion_project::code::CodeLayer::new("export function render(f, ctx) {}");
    code.controls_schema = json!({"r": {"type": "number", "default": 1}});
    code.controls.insert("r".into(), json!({"value": 2, "keys": [[0, 1], [10, 3]]}));
    code.why = "particles that spell the logo".into();
    layers.push(build::layer(&mut p, &comp, "Code", LayerSource::Code(Box::new(code)), (1920, 1080), None));
    let scene = assembly_motion_project::scene3d::Scene3dLayer::new(json!({"version": 2, "source": {"embedded": {"code": "x"}}}));
    layers.push(build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(scene)), (1920, 1080), None));

    p.comp_mut(cid).unwrap().layers.extend(layers);
    (p, cid.0)
}

/// A project as the current build saves it: the legacy edit fixture plus a motion graphic (on the
/// timeline) and a 3D scene clip.
fn fresh_project() -> Project {
    let fixture = repo().join("crates/format/tests/fixtures/v1-edit.assembly");
    let mut p = decode(&std::fs::read(fixture).unwrap()).unwrap().project;
    let rate = FrameRate::FPS_30;
    let gid = p.add_item("Lower Third", Label::Violet, ItemKind::Graphic { width: 1920, height: 1080, rate }, None);
    let (motion, comp) = motion_project();
    p.podcast_graphics.insert(gid, PodcastGraphic { project: motion.to_file_json().unwrap().into(), comp, title: 0, subtitle: 0 });
    let scene = Scene3d::new(SceneSource::File { path: "/p/scenes/hook.js".into() }, "/p/scenes".into(), 1080, 1920, rate, 90);
    p.add_item("Hook", Label::Violet, ItemKind::Scene3d(Box::new(scene)), None);
    let seq_id = ItemId(21);
    let seq_rate = p.sequence(seq_id).unwrap().settings.frame_rate;
    let clip = p.make_track_item(gid, TrackKind::Video, Tick::ZERO, TimeRange { start: Tick::ZERO, duration: Tick::from_seconds_f64(5.0) }, seq_rate).unwrap();
    p.sequence_mut(seq_id).unwrap().video_tracks[0].items.push(clip);
    p.last_active_sequence = Some(seq_id);
    p
}

#[test]
fn freshly_saved_project_validates() {
    let s = schema();
    let p = fresh_project();
    for pretty in [false, true] {
        let doc: Value = serde_json::from_slice(&encode(&p, pretty).unwrap()).unwrap();
        assert_eq!(doc["project"]["podcast_graphics"].as_object().map(|m| m.len()), Some(1));
        check(&s, &doc, "fresh project");
    }
    // The motion document as plain JSON (no `savedBy`), as some engine paths store it.
    let (motion, _) = motion_project();
    let plain: Value = serde_json::from_str(&motion.to_json()).unwrap();
    let e = errors(&motion_schema(&s), &plain);
    assert!(e.is_empty(), "{}", e.join("\n"));
}

/// The schema is not trivially permissive: broken documents are rejected.
#[test]
fn schema_rejects_broken_documents() {
    let s = schema();
    let good: Value = serde_json::from_slice(&encode(&fresh_project(), false).unwrap()).unwrap();
    let mut bad = Vec::new();
    let mut v = good.clone();
    v["schema_version"] = json!(SCHEMA_VERSION + 1);
    bad.push(("newer schema", v));
    let mut v = good.clone();
    v["format"] = json!("other");
    bad.push(("foreign format", v));
    let mut v = good.clone();
    v.as_object_mut().unwrap().remove("project");
    bad.push(("no project", v));
    let mut v = good.clone();
    v["project"]["next_id"] = json!("48");
    bad.push(("string id counter", v));
    let mut v = good.clone();
    v["project"]["items"]["5"]["label"] = json!("NotALabel");
    bad.push(("unknown label", v));
    let mut v = good.clone();
    v["project"]["items"]["21"]["kind"] = json!({"Sequence": {}});
    bad.push(("empty sequence", v));
    for (what, doc) in bad {
        assert!(!errors(&s, &doc).is_empty(), "the schema accepted a document with {what}");
    }
    let motion = motion_schema(&s);
    let (p, cid) = motion_project();
    let mut m: Value = serde_json::from_str(&p.to_file_json().unwrap()).unwrap();
    m["items"][cid.to_string()]["kind"]["layers"][0]["source"] = json!({"type": "Hologram"});
    assert!(!errors(&motion, &m).is_empty(), "the motion schema accepted an unknown layer source");
}
