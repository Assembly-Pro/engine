use assembly_engine::workflow::{
    authored_definition::parse,
    skills::{LicenseStatus, SkillLicense, SkillMetadata, SkillPackage, SkillSource},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn definition() -> Value {
    json!({"version":1,"id":"northwind.cuts","name":"Northwind cuts","input":"episode","skills":{},"steps":[
        {"id":"source","capability":"episode.context","capability_version":"1","dependencies":[],"inputs":[],"outputs":{"context":"transcript-analysis"},"settings":{},"skills":[],"review":null},
        {"id":"suggest","capability":"cuts.suggest","capability_version":"1","dependencies":["source"],"inputs":[{"step":"source","output":"context","kind":"transcript-analysis"}],"outputs":{"suggestions":"cut-suggestions"},"settings":{"include_pacing":false,"max_duration_seconds":120},"skills":[],"review":null},
        {"id":"apply","capability":"cuts.apply","capability_version":"1","dependencies":["suggest"],"inputs":[{"step":"suggest","output":"suggestions","kind":"cut-suggestions"}],"outputs":{"result":"native-cut-result"},"settings":{},"skills":[],"review":"required"}],
        "outputs":{"edited_episode":{"step":"apply","output":"result","kind":"native-cut-result"}}})
}
fn with_skill() -> Value {
    let package = SkillPackage::from_text(
        SkillMetadata {
            id: "review-guidance".into(),
            name: "Review guidance".into(),
            description: "Read around each cut".into(),
            source: SkillSource::Local { path: "fixture".into() },
            input_tags: vec!["transcript".into()],
            goal_tags: vec![],
            required_capabilities: vec!["cuts.suggest".into()],
            optional_capabilities: vec!["external.audio".into()],
            output_kinds: vec![],
            license: SkillLicense { status: LicenseStatus::Declared, identifier: Some("MIT".into()), evidence: vec![] },
            references: vec![],
        },
        BTreeMap::from([("SKILL.md".into(), "Review the argument before approving a cut. No executable instructions.".into())]),
    )
    .unwrap();
    let mut d = definition();
    d["skills"]["review-guidance"] = json!(package);
    d["steps"][1]["skills"] = json!(["review-guidance"]);
    d
}
fn reject(d: &Value, code: &str, field: &str) {
    let error = parse(d).expect_err("invalid authoring must be rejected");
    assert_eq!(error.code, code, "{}", error.message);
    assert_eq!(error.field, field, "{}", error.message);
}
#[test]
fn valid_definition_compiles_with_author_chosen_ids_and_optional_omissions() {
    let mut d = with_skill();
    d["steps"][0]["id"] = json!("episode-input");
    d["steps"][1]["dependencies"] = json!(["episode-input"]);
    d["steps"][1]["inputs"][0]["step"] = json!("episode-input");
    let definition = parse(&d).unwrap();
    let plan = definition.compile("another-project").unwrap();
    assert_eq!(plan.project_id, "another-project");
    assert_eq!(plan.steps[0].id, "episode-input");
    assert!(!plan.steps[1].native_apply);
    assert!(plan.steps[2].native_apply);
    assert_eq!(definition.skills["review-guidance"].files["SKILL.md"], d["skills"]["review-guidance"]["files"]["SKILL.md"]);
}
#[test]
fn unsupported_and_missing_versions_fail_closed() {
    for version in [json!(0), json!(2), json!(4294967295u32)] {
        let mut d = definition();
        d["version"] = version;
        reject(&d, "unsupported_version", "version");
    }
    for version in [Value::Null, json!("1"), json!(-1), json!(1.5)] {
        let mut d = definition();
        d["version"] = version;
        reject(&d, "invalid_definition", "definition");
    }
    let mut d = definition();
    d.as_object_mut().unwrap().remove("version");
    reject(&d, "invalid_definition", "definition");
    let mut d = definition();
    d["steps"][1]["capability_version"] = json!("2");
    reject(&d, "unsupported_version", "steps.suggest.capability_version");
    d["steps"][1].as_object_mut().unwrap().remove("capability_version");
    reject(&d, "invalid_definition", "steps.suggest");
}
#[test]
fn capability_and_skill_requirements_are_enforced() {
    let mut d = definition();
    d["steps"][1]["capability"] = json!("shell.exec");
    reject(&d, "missing_capability", "steps.suggest.capability");
    let mut d = definition();
    d["steps"][1]["skills"] = json!(["absent"]);
    reject(&d, "missing_skill", "steps.suggest.skills");
    let mut d = with_skill();
    d["steps"][1]["skills"] = json!(["review-guidance", "review-guidance"]);
    reject(&d, "missing_skill", "steps.suggest.skills");
    let mut d = with_skill();
    d["skills"]["review-guidance"]["files"]["SKILL.md"] = json!("tampered");
    reject(&d, "invalid_skill", "skills.review-guidance");
    let mut d = with_skill();
    let mut package: SkillPackage = serde_json::from_value(d["skills"]["review-guidance"].clone()).unwrap();
    package.metadata.required_capabilities.push("external.audio".into());
    let package = SkillPackage::from_text(package.metadata, package.files).unwrap();
    d["skills"]["review-guidance"] = json!(package);
    reject(&d, "missing_capability", "skills.review-guidance.required_capabilities");
    let mut d = with_skill();
    let package = d["skills"].as_object_mut().unwrap().remove("review-guidance").unwrap();
    d["skills"]["other-id"] = package;
    d["steps"][1]["skills"] = json!(["other-id"]);
    reject(&d, "invalid_skill", "skills.other-id");
}
#[test]
fn graph_types_references_cycles_and_review_are_checked() {
    for (pointer, value, code, field) in [
        ("/steps/1/inputs/0/kind", json!("image"), "type_mismatch", "steps.suggest.inputs.0"),
        ("/steps/1/inputs/0/output", json!("absent"), "type_mismatch", "steps.suggest.inputs.0"),
        ("/steps/1/inputs/0/step", json!("apply"), "type_mismatch", "steps.suggest.inputs.0"),
        ("/steps/1/dependencies", json!(["absent"]), "invalid_reference", "steps.suggest.dependencies"),
        ("/steps/1/dependencies", json!(["source", "source"]), "invalid_reference", "steps.suggest.dependencies"),
        ("/steps/1/dependencies", json!(["suggest"]), "invalid_reference", "steps.suggest.dependencies"),
        ("/steps/0/dependencies", json!(["apply"]), "invalid_graph", "steps"),
        ("/steps/1/dependencies", json!([]), "type_mismatch", "steps.suggest.inputs.0"),
        ("/steps/1/inputs", json!([]), "unsupported_graph", "steps.suggest.inputs"),
        ("/steps/2/outputs", json!({"result":"image"}), "type_mismatch", "steps.apply.outputs"),
        ("/outputs/edited_episode/step", json!("suggest"), "invalid_reference", "outputs.edited_episode"),
        ("/steps/2/review", json!("optional"), "review_required", "steps.apply.review"),
        ("/steps/0/review", json!("required"), "unsupported_field", "steps.source.review"),
    ] {
        let mut d = definition();
        *d.pointer_mut(pointer).unwrap() = value;
        reject(&d, code, field);
    }
}
#[test]
fn unsupported_fields_are_rejected_including_skill_snapshot_metadata() {
    for (pointer, field) in [
        ("", "definition.shell"),
        ("/steps/1", "steps.suggest.shell"),
        ("/steps/1/inputs/0", "steps.suggest.inputs.0.shell"),
        ("/outputs/edited_episode", "outputs.edited_episode.shell"),
        ("/skills/review-guidance", "skills.review-guidance.shell"),
        ("/skills/review-guidance/metadata", "skills.review-guidance.metadata.shell"),
        ("/skills/review-guidance/metadata/source", "skills.review-guidance.metadata.source.shell"),
        ("/skills/review-guidance/metadata/license", "skills.review-guidance.metadata.license.shell"),
    ] {
        let mut d = with_skill();
        d.pointer_mut(pointer).unwrap().as_object_mut().unwrap().insert("shell".into(), json!("do not execute"));
        reject(&d, "unsupported_field", field);
    }
    let mut d = definition();
    d["steps"][1]["settings"]["shell"] = json!("do not execute");
    reject(&d, "invalid_settings", "steps.suggest.settings");
}
