use super::{discovery::*, execution::*, skills::*};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn bundled_guidance_matches_both_supported_input_paths_and_respects_missing_native_tools() {
    let package = composition_guidance().unwrap();
    let native = RuntimeCapability {
        id: "podcast.graphic.importScene".into(),
        version: "fixture-native-v1".into(),
        kind: CapabilityKind::Native,
        availability: Availability::Available,
        reason: None,
        proposal_allowed: true,
        output_kinds: vec!["editable_composition".into()],
    };
    for kinds in [vec!["text", "image"], vec!["video", "transcript"]] {
        let request = DiscoveryRequest {
            objective: "Create an explanatory title composition".into(),
            content_kinds: kinds.into_iter().map(str::to_owned).collect(),
            required_output_kinds: vec!["editable_composition".into()],
            ..Default::default()
        };
        let result = discover(std::slice::from_ref(&package.metadata), std::slice::from_ref(&native), &request);
        assert_eq!(result.selected.as_deref(), Some(package.metadata.id.as_str()));
        assert_eq!(result.shortlist[0].capability_versions[&native.id], "fixture-native-v1");
        let blocked = discover(std::slice::from_ref(&package.metadata), &[], &request);
        assert!(blocked.selected.is_none());
        assert!(blocked.shortlist[0].blockers.iter().any(|reason| reason.contains("missing")));
    }
}

#[test]
fn arbitrary_capability_graph_retains_unaffected_results_and_validates_saved_outputs() {
    let node = |id: &str, capability: &str, dependencies: Vec<String>, inputs: Vec<InputRef>, kind: &str| Step {
        id: id.into(),
        capability: capability.into(),
        capability_version: "fixture-1".into(),
        dependencies,
        inputs,
        outputs: BTreeMap::from([("output".into(), kind.into())]),
        instructions: json!({}),
        native_apply: false,
    };
    let source = node("inventory", "content.inspect", vec![], vec![], "content_inventory");
    let input = InputRef { step: "inventory".into(), output: "output".into(), kind: "content_inventory".into() };
    let outline = node("outline", "text.outline", vec!["inventory".into()], vec![input.clone()], "outline");
    let frames = node("frames", "media.frames", vec!["inventory".into()], vec![input], "frame_inventory");
    let mut run = Run::new("varied-content-run".into(), Plan { project_id: "fixture".into(), steps: vec![frames, outline, source] }).unwrap();
    for (id, kind) in [("inventory", "content_inventory"), ("frames", "frame_inventory"), ("outline", "outline")] {
        let token = run.start(id).unwrap();
        run.complete(&token, BTreeMap::from([("output".into(), Artifact::new(kind.into(), json!({"id":id})).unwrap())])).unwrap();
    }
    let retained = run.states["frames"].clone();
    assert_eq!(run.rerun("outline").unwrap(), vec!["outline"]);
    assert_eq!(run.states["frames"], retained);
    let json = serde_json::to_vec(&run).unwrap();
    let restored: Run = serde_json::from_slice(&json).unwrap();
    restored.validate("fixture").unwrap();
    assert_eq!(restored.ready().iter().map(|step| step.capability.as_str()).collect::<Vec<_>>(), vec!["text.outline"]);
}

#[test]
fn catalog_descriptions_are_one_plain_sentence() {
    let catalog = super::node_registry::catalog();
    assert_eq!(catalog.len(), 52);
    for ty in catalog {
        let d = ty.description.to_lowercase();
        assert!(d.ends_with('.') && d.matches(". ").count() == 0 && !d.contains(';'), "{}: {d}", ty.id);
        for word in ["native", "bind", "adapter", "artifact", "fingerprint", "typed", "explicit", "treatment"] {
            assert!(!d.contains(word), "{}: {d}", ty.id);
        }
    }
}

#[test]
fn every_step_type_declares_a_contract() {
    use super::node_registry::{Grammar, catalog, catalog_view, contract};
    for ty in catalog() {
        let c = contract(&ty.id).unwrap_or_else(|| panic!("{} has no contract arm in node_registry::contract", ty.id));
        // Needs name analysis plug-ins Analyze footage can run, read through a footage_log input it is wired into.
        assert!(c.needs.iter().all(|k| super::footage_analyze::PLUGINS.contains(k)), "{}: unknown analysis kind", ty.id);
        assert!(c.needs.is_empty() || ty.inputs.iter().any(|p| p.name == "footage_log" && p.kind == "footage-log"), "{}", ty.id);
        if let Some(key) = c.ai_point {
            assert!(ty.settings_schema["properties"][key].is_object(), "{}: ai_point {key} is not a setting", ty.id);
            assert!(matches!(c.grammar, Grammar::Director | Grammar::Judgment), "{}", ty.id);
        }
    }
    let view = catalog_view();
    let pick = view.iter().find(|n| n["id"] == "moments.pick").unwrap();
    assert_eq!((pick["grammar"].as_str(), pick["ai_point"].as_str()), (Some("director"), Some("path")));
    let gain = view.iter().find(|n| n["id"] == "audio.gain.plan").unwrap();
    assert_eq!(gain["emits"], json!(["timeline.setTrack"]));
    assert_eq!(view.iter().find(|n| n["id"] == "review.native").unwrap()["grammar"], "plumbing");
}

#[test]
fn settings_validation_accepts_bounded_arrays_of_moment_exceptions() {
    use super::node_registry::{catalog, exceptions_schema};
    let mut ty = catalog().into_iter().find(|t| t.id == "cleanup.suggest").unwrap();
    ty.settings_schema["properties"]["exceptions"] = exceptions_schema(&["keep", "remove"]);
    let mut unbounded = ty.clone();
    unbounded.settings_schema["properties"]["exceptions"]["maxItems"] = serde_json::Value::Null;
    let base = json!({"include_pacing":true,"max_duration_seconds":30});
    let with = |exceptions: serde_json::Value| {
        let mut settings = base.clone();
        settings["exceptions"] = exceptions;
        ty.validate_settings(&settings)
    };
    assert_eq!(ty.validate_settings(&base), Ok(()), "absent exceptions keep old files valid");
    assert_eq!(with(json!([])), Ok(()));
    assert_eq!(
        with(
            json!([{"action":"keep","at":{"quote":"that is when it hit me","edge":"after","occurrence":1,"near_seconds":12.5},"added_by":"assistant","note":"beat"}])
        ),
        Ok(())
    );
    for (bad, message) in [
        (json!({"action":"keep"}), "Invalid type for setting: exceptions"),
        (json!([{"action":"skip","at":{"quote":"x"}}]), "Setting outside supported values: exceptions.0.action"),
        (json!([{"action":"keep"}]), "Missing setting: exceptions.0.at"),
        (json!([{"action":"keep","at":{"quote":""}}]), "Setting outside supported values: exceptions.0.at.quote"),
        (json!([{"action":"keep","at":{"quote":"x","edge":"middle"}}]), "Setting outside supported values: exceptions.0.at.edge"),
        (json!([{"action":"keep","at":{"quote":"x","frame":3}}]), "Unsupported settings field: exceptions.0.at.frame"),
        (json!([{"action":"keep","at":{"quote":"x","occurrence":0}}]), "Setting outside supported bounds: exceptions.0.at.occurrence"),
        (json!(vec![json!({"action":"keep","at":{"quote":"x"}}); 65]), "Setting outside supported bounds: exceptions"),
    ] {
        assert_eq!(with(bad), Err(message.to_owned()));
    }
    // An array schema without a bound is refused rather than accepted unbounded.
    assert_eq!(
        unbounded.validate_settings(&json!({"include_pacing":true,"max_duration_seconds":30,"exceptions":[]})),
        Err("Invalid type for setting: exceptions".to_owned())
    );
}
