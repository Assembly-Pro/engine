use super::*;

// These read the checkout's helpers/router (found next to the footage-log helper) and never write: the user's
// defaults and own models are only written by the router's own tests, in a temporary folder.

#[test]
fn catalog_lists_the_four_sections_with_options_for_this_machine() {
    if crate::analysis_view::router_script().is_none() {
        eprintln!("SKIP: no helpers/router in this checkout");
        return;
    }
    let c = catalog(10.0, false, None).expect("catalog");
    let labels: Vec<&str> = c["sections"].as_array().into_iter().flatten().filter_map(|s| s["label"].as_str()).collect();
    assert_eq!(labels, ["Analysis", "Enhance", "Rendering", "Other heavy jobs"]);
    let job =
        |id: &str| c["sections"].as_array().into_iter().flatten().flat_map(|s| s["jobs"].as_array().into_iter().flatten()).find(|j| j["id"] == id).cloned();
    let export = job("final-export").expect("final export");
    let opts = export["options"].as_array().cloned().unwrap_or_default();
    assert!(opts.iter().any(|o| o["demo"] == true && o["runs"] == "our-cloud"), "{export}");
    for o in &opts {
        for k in ["runs", "size", "time", "price", "systems", "license", "works_here"] {
            assert!(o.get(k).is_some(), "{k} missing in {o}");
        }
    }
}

#[test]
fn install_refuses_options_without_a_model_and_unknown_ones() {
    if crate::analysis_view::router_script().is_none() {
        return;
    }
    assert_eq!(model_of("local.silero-vad").ok().as_deref(), Some("silero-vad"));
    let e = model_of("cloud.appa-render").err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("nothing to download"), "{e}");
    let e = model_of("local.rmbg-2").err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("license"), "{e}");
    assert!(model_of("local.no-such-thing").is_err());
}

#[test]
fn set_default_refuses_an_option_the_job_does_not_have() {
    if crate::analysis_view::router_script().is_none() {
        return;
    }
    // refused before anything is written
    let e = set_default("shot-cuts", Some("byo.audd")).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("not an option"), "{e}");
}

#[test]
fn commands_are_registered_and_need_their_params() {
    let mut s = crate::Session::default();
    assert!(s.execute("tools.setDefault", json!({})).is_err());
    assert!(s.execute("tools.install", json!({})).is_err());
    assert!(s.execute("tools.removeOwn", json!({})).is_err());
}

#[test]
fn one_job_and_the_cloud_render_estimate() {
    if crate::analysis_view::router_script().is_none() {
        return;
    }
    let c = catalog(10.0, false, Some("transcribe")).expect("catalog");
    let jobs: Vec<&Value> = c["sections"].as_array().into_iter().flatten().flat_map(|s| s["jobs"].as_array().into_iter().flatten()).collect();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["id"], "transcribe");
    // no third-party API is sold as Assembly Pro cloud
    for o in jobs[0]["options"].as_array().into_iter().flatten() {
        if o["runs"] == "our-cloud" {
            assert!(o["id"].as_str().unwrap_or("").starts_with("cloud.appa-") || o["id"].as_str().unwrap_or("").starts_with("cloud.our-"), "{o}");
        }
    }
    let mut s = crate::Session::default();
    assert!(s.execute("tools.cloudRender", json!({})).is_err(), "no sequence open");
}
