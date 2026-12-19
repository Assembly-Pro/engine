use assembly_engine::workflow::{
    graph_definition::{self, Graph},
    node_registry::{self, Availability, NodeType},
};
use serde_json::{Value, json};

fn graph() -> Value {
    json!({"format":"appa.workflow","version":1,"id":"gain-pass","name":"Gain review","nodes":[
        {"id":"project","type":"project.context","type_version":"1","settings":{},"skills":[]},
        {"id":"tracks","type":"project.tracks","type_version":"1","settings":{},"skills":[]},
        {"id":"gain","type":"audio.gain.plan","type_version":"1","settings":{"target_track":7,"volume_db":-6},"skills":[]},
        {"id":"review","type":"review.native","type_version":"1","settings":{},"skills":[]},
        {"id":"apply","type":"native.apply","type_version":"1","settings":{},"skills":[]}
    ],"edges":[
        {"from":{"node":"project","port":"project"},"to":{"node":"tracks","port":"project"}},
        {"from":{"node":"tracks","port":"tracks"},"to":{"node":"gain","port":"tracks"}},
        {"from":{"node":"gain","port":"proposal"},"to":{"node":"review","port":"proposal"}},
        {"from":{"node":"review","port":"reviewed"},"to":{"node":"apply","port":"reviewed"}}
    ],"outputs":[{"name":"result","node":"apply","port":"result"}],"layout":{"positions":{"gain":{"x":20,"y":40}}}})
}
fn installed() -> Vec<NodeType> {
    let mut registry = node_registry::catalog();
    for node in &mut registry {
        node.availability = Availability::Available;
        node.availability_reason = None;
        node.adapter = node_registry::adapter_id(&node.id).map(str::to_owned);
    }
    registry
}
fn compile(v: &Value) -> graph_definition::Result<assembly_engine::workflow::execution::Plan> {
    graph_definition::parse(v)?.compile("synthetic-project", &installed())
}
fn rejects(v: &Value, code: &str) {
    assert_eq!(compile(v).unwrap_err().code, code);
}
#[test]
fn generic_graph_preserves_typed_target_ports_and_settings() {
    let plan = compile(&graph()).unwrap();
    assert_eq!(plan.steps.len(), 5);
    assert_eq!(plan.steps[2].dependencies, vec!["tracks"]);
    assert_eq!(plan.steps[2].inputs[0].kind, "track-list");
    assert_eq!(plan.steps[2].instructions["input_ports"]["tracks"]["step"], "tracks");
    assert_eq!(plan.steps[2].instructions["settings"]["volume_db"], -6);
    assert!(plan.steps[3].native_apply);
    assert!(plan.steps[4].native_apply);
}
#[test]
fn empty_graph_is_a_saveable_draft_and_not_executable() {
    let mut v = graph();
    v["nodes"] = json!([]);
    v["edges"] = json!([]);
    v["outputs"] = json!([]);
    v["layout"]["positions"] = json!({});
    v["skills"] = json!({});
    let draft = graph_definition::parse(&v).unwrap();
    assert_eq!(serde_json::to_value(&draft).unwrap(), v);
    assert_eq!(draft.compile("project", &installed()).unwrap_err().code, "empty_graph");
}
#[test]
fn independent_branches_multiple_exports_and_non_native_plans_are_valid() {
    let mut v = graph();
    v["nodes"] = json!([
        {"id":"a","type":"project.context","type_version":"1","settings":{},"skills":[]},
        {"id":"b","type":"episode.context","type_version":"1","settings":{},"skills":[]}
    ]);
    v["edges"] = json!([]);
    v["outputs"] = json!([{"name":"first","node":"a","port":"project"},{"name":"second","node":"b","port":"context"}]);
    v["layout"]["positions"] = json!({});
    assert_eq!(compile(&v).unwrap().steps.len(), 2);
}
#[test]
fn catalog_adapters_are_explicit_and_missing_adapter_never_executes() {
    let g = graph_definition::parse(&graph()).unwrap();
    let mut registry = node_registry::catalog();
    assert!(registry.iter().filter(|t| t.availability == Availability::Available).all(|t| t.executable()));
    assert!(registry.iter().filter(|t| t.availability == Availability::Unavailable).all(|t| !t.executable()));
    for ty in &registry {
        assert_eq!(ty.adapter.as_deref(), Some(format!("appa.native.{}/1", ty.id).as_str()));
    }
    let project = registry.iter_mut().find(|t| t.id == "project.context").unwrap();
    project.adapter = None;
    assert!(!project.executable());
    assert_eq!(g.compile("project", &registry).unwrap_err().code, "adapter_unavailable");
}

#[test]
fn malformed_versions_settings_and_skills_fail_closed() {
    for (pointer, value, code) in [
        ("/version", json!(2), "unsupported_version"),
        ("/format", json!("arbitrary"), "unsupported_format"),
        ("/nodes/0/type", json!("shell.exec"), "unknown_node_type"),
        ("/nodes/0/type_version", json!("2"), "unsupported_version"),
        ("/nodes/2/settings/volume_db", json!(15.1), "invalid_settings"),
        ("/nodes/2/settings/volume_db", json!(-96.1), "invalid_settings"),
        ("/nodes/2/settings/target_track", json!(-1), "invalid_settings"),
        ("/nodes/2/settings/target_track", json!(1.5), "invalid_settings"),
        ("/nodes/2/settings", json!({"target_track":7}), "invalid_settings"),
        ("/nodes/0/settings", json!({"shell":"no"}), "invalid_settings"),
        ("/nodes/0/skills", json!(["missing"]), "missing_skill"),
    ] {
        let mut v = graph();
        *v.pointer_mut(pointer).unwrap() = value;
        rejects(&v, code);
    }
    for db in [-96.0, 15.0] {
        let mut v = graph();
        v["nodes"][2]["settings"]["volume_db"] = json!(db);
        compile(&v).unwrap();
    }
    let mut v = graph();
    v["nodes"][2]["settings"]["target_track"] = json!(u64::MAX);
    compile(&v).unwrap();
}
#[test]
fn references_ports_duplicate_inputs_types_and_cycles_fail_with_paths() {
    for (pointer, value, code) in [
        ("/nodes/1/id", json!("project"), "invalid_id"),
        ("/edges/0/from/node", json!("absent"), "invalid_reference"),
        ("/edges/0/from/port", json!("absent"), "invalid_port"),
        ("/edges/0/to/port", json!("absent"), "invalid_port"),
        ("/edges/1/from", json!({"node":"project","port":"project"}), "type_mismatch"),
        ("/edges/1/to", json!({"node":"tracks","port":"project"}), "duplicate_input"),
        ("/outputs/0/port", json!("absent"), "invalid_port"),
        ("/layout/positions", json!({"absent":{"x":0,"y":0}}), "invalid_layout"),
    ] {
        let mut v = graph();
        *v.pointer_mut(pointer).unwrap() = value;
        let err = compile(&v).unwrap_err();
        assert_eq!(err.code, code);
        assert!(!err.field.is_empty());
    }
    let mut v = graph();
    v["edges"].as_array_mut().unwrap().remove(0);
    rejects(&v, "missing_input");
    let mut v = graph();
    v["edges"][0]["from"]["node"] = json!("apply");
    rejects(&v, "cycle");
}
#[test]
fn unknown_fields_and_resource_limits_are_rejected() {
    for pointer in ["", "/nodes/0", "/edges/0", "/edges/0/from", "/outputs/0", "/layout", "/layout/positions/gain"] {
        let mut v = graph();
        v.pointer_mut(pointer).unwrap().as_object_mut().unwrap().insert("unsupported".into(), json!(true));
        rejects(&v, "invalid_definition");
    }
    let mut v = graph();
    v.as_object_mut().unwrap().remove("version");
    rejects(&v, "invalid_definition");
    let mut v = graph();
    let node = v["nodes"][0].clone();
    v["nodes"] = json!(vec![node; 65]);
    rejects(&v, "limit");
    let mut v = graph();
    let edge = v["edges"][0].clone();
    v["edges"] = json!(vec![edge; 257]);
    rejects(&v, "limit");
    let mut g: Graph = serde_json::from_value(graph()).unwrap();
    g.layout.positions.get_mut("gain").unwrap().x = f64::NAN;
    assert_eq!(g.validate_structure().unwrap_err().code, "invalid_layout");
}

#[test]
fn pinned_skills_are_exact_snapshots_and_required_capabilities_are_checked() {
    use assembly_engine::workflow::skills::{LicenseStatus, SkillLicense, SkillMetadata, SkillPackage, SkillSource};
    use std::collections::BTreeMap;
    let package = SkillPackage::from_text(
        SkillMetadata {
            id: "review-guidance".into(),
            name: "Review guidance".into(),
            description: "Read around each cut".into(),
            source: SkillSource::Local { path: "fixture".into() },
            input_tags: vec!["transcript".into()],
            goal_tags: vec![],
            required_capabilities: vec!["cleanup.suggest".into()],
            optional_capabilities: vec!["external.audio".into()],
            output_kinds: vec![],
            license: SkillLicense { status: LicenseStatus::Declared, identifier: Some("MIT".into()), evidence: vec![] },
            references: vec![],
        },
        BTreeMap::from([("SKILL.md".into(), "Review the argument before approving a cut. No executable instructions.".into())]),
    )
    .unwrap();

    let mut v = graph();
    v["skills"] = json!({"review-guidance":package});
    v["nodes"][2]["skills"] = json!(["review-guidance"]);
    let parsed = graph_definition::parse(&v).unwrap();
    let roundtrip = serde_json::to_value(&parsed).unwrap();
    assert_eq!(roundtrip["skills"], v["skills"]);
    compile(&v).unwrap();
    v["skills"]["review-guidance"]["files"]["SKILL.md"] = json!("tampered bytes");
    rejects(&v, "invalid_skill");
    v["skills"]["review-guidance"] = json!(package);
    v["skills"]["review-guidance"]["metadata"]["source"]["shell"] = json!(true);
    assert_eq!(graph_definition::parse(&v).unwrap_err().code, "unsupported_field");
    let mut metadata = package.metadata.clone();
    metadata.required_capabilities.push("unknown.provider".into());
    let package = SkillPackage::from_text(metadata, package.files.clone()).unwrap();
    v["skills"]["review-guidance"] = json!(package);
    rejects(&v, "missing_capability");
}

#[test]
fn native_and_canvas_share_canonical_json_fixtures() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/workflow-fixtures");
    // The fixtures live in the outer Assembly Pro repo; a standalone engine checkout skips this check.
    if !base.join("modular-valid.json").is_file() {
        eprintln!("SKIP canonical workflow fixtures: {} not found (outer-repo fixtures)", base.display());
        return;
    }
    let valid: Value = serde_json::from_slice(&std::fs::read(base.join("modular-valid.json")).unwrap()).unwrap();
    let graph = graph_definition::parse(&valid).unwrap();
    assert_eq!(graph.name.len(), 256);
    assert_eq!(graph_definition::parse(&serde_json::to_value(&graph).unwrap()).unwrap(), graph);
    graph.compile("synthetic-fixture", &node_registry::catalog()).unwrap();
    let invalid: Value = serde_json::from_slice(&std::fs::read(base.join("modular-invalid.json")).unwrap()).unwrap();
    assert_eq!(graph_definition::parse(&invalid).unwrap_err().code, "invalid_id");
}

#[test]
fn old_files_without_groups_load_and_reserialize_without_the_field() {
    let parsed = graph_definition::parse(&graph()).unwrap();
    assert!(parsed.groups.is_empty());
    assert!(serde_json::to_value(&parsed).unwrap().get("groups").is_none());
}

#[test]
fn declared_director_groups_validate_round_trip_and_stay_out_of_the_plan() {
    let mut v = graph();
    v["groups"] = json!([{"id":"gainpass","name":"Gain pass","kind":"director","nodes":["project","tracks","gain","review","apply"],"root":"project"}]);
    let parsed = graph_definition::parse(&v).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap()["groups"], v["groups"]);
    // Groups are presentation-only: the compiled plan is unchanged.
    assert_eq!(compile(&v).unwrap().steps.len(), 5);
}

#[test]
fn malformed_groups_fail_closed() {
    for (groups, code) in [
        (json!([{"id":"g","name":"G","kind":"director","nodes":["ghost"]}]), "invalid_reference"),
        (json!([{"id":"g","name":"G","kind":"director","nodes":["project","project"]}]), "duplicate_membership"),
        (
            json!([{"id":"a","name":"A","kind":"director","nodes":["project"]},{"id":"b","name":"B","kind":"director","nodes":["project"]}]),
            "duplicate_membership",
        ),
        (json!([{"id":"g","name":"G","kind":"director","nodes":["project"],"root":"tracks"}]), "invalid_reference"),
        (json!([{"id":"dup","name":"A","kind":"director","nodes":["project"]},{"id":"dup","name":"B","kind":"director","nodes":["tracks"]}]), "invalid_id"),
        (json!([{"id":"g","name":"G","kind":"director","nodes":[]}]), "invalid_group"),
    ] {
        let mut v = graph();
        v["groups"] = groups;
        rejects(&v, code);
    }
    let mut v = graph();
    v["groups"] = json!(vec![json!({"id":"g","name":"G","kind":"director","nodes":["project"]}); 17]);
    rejects(&v, "limit");
}

#[test]
fn stage_groups_overlap_directors_but_are_exclusive_per_kind() {
    let both = json!([
        {"id":"gainpass","name":"Gain pass","kind":"director","nodes":["project","tracks","gain"],"root":"project"},
        {"id":"setup","name":"Setup","kind":"stage","nodes":["project","tracks"]},
        {"id":"sound","name":"Sound","kind":"stage","nodes":["gain","review","apply"]}
    ]);
    let mut v = graph();
    v["groups"] = both.clone();
    let parsed = graph_definition::parse(&v).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap()["groups"], both);
    assert_eq!(compile(&v).unwrap().steps.len(), 5);
    for (groups, code) in [
        (json!([{"id":"a","name":"A","kind":"stage","nodes":["project"]},{"id":"b","name":"B","kind":"stage","nodes":["project"]}]), "duplicate_membership"),
        (json!([{"id":"same","name":"A","kind":"director","nodes":["project"]},{"id":"same","name":"B","kind":"stage","nodes":["project"]}]), "invalid_id"),
        (json!([{"id":"g","name":"G","kind":"stage","nodes":["project"],"root":"tracks"}]), "invalid_reference"),
        (json!([{"id":"g","name":"G","kind":"chapter","nodes":["project"]}]), "invalid_definition"),
    ] {
        let mut v = graph();
        v["groups"] = groups;
        rejects(&v, code);
    }
}

#[test]
fn migrated_templates_use_registered_ports_and_effects_after_required_inputs_are_chosen() {
    let templates = assembly_engine::workflow::graph_templates::catalog().unwrap();
    for mut template in templates {
        if template.id == "blank" {
            continue;
        }
        for node in &mut template.nodes {
            if node.node_type == "audio.gain.plan" {
                node.settings = json!({"target_track":1,"volume_db":-3});
            }
            for key in ["path", "transcript_path", "folder", "analysis_dir"] {
                if node.settings.get(key).and_then(Value::as_str) == Some("") {
                    node.settings[key] = json!("/explicit/user-selected-input.json");
                }
            }
        }
        template.compile("synthetic-project", &installed()).unwrap_or_else(|e| panic!("{}: {e:?}", template.id));
    }
}
