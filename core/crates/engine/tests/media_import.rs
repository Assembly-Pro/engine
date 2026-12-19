//! Safe file import: `media.importApproved` takes single media files from approved folders only, starts no
//! ingest or transcription, previews without touching the project and applies as one Undo; the `media.import`
//! step plans from paths or a manifest, applies through review.native -> native.apply, and is rerun-safe.
use assembly_engine::{
    Session, podcast_assistant,
    workflow::{graph_media, graph_runtime},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
/// A temp folder with `approved/` (logo.png, music.wav, notes.srt, sub/) and `outside/` (secret.png).
fn fixture(tag: &str) -> Dir {
    let root = std::env::temp_dir().join(format!("appa-media-import-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    for d in ["approved/sub", "outside"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let png = |p: PathBuf| image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 120, 255, 255])).save(p).unwrap();
    png(root.join("approved/logo.png"));
    png(root.join("approved/sub/broll.png"));
    png(root.join("outside/secret.png"));
    std::fs::write(root.join("approved/music.wav"), assembly_media::wav::write_wav16(&vec![0.1; 48_000], 1, 48_000)).unwrap();
    std::fs::write(root.join("approved/notes.srt"), "1\n00:00:00,000 --> 00:00:01,000\nHi\n").unwrap();
    std::fs::write(root.join("approved/readme.txt"), "notes").unwrap(); // SVG is a still now (compat stills)
    Dir(root)
}
fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
/// A saved project in `outside/` (so only the listed folder is approved) with `approved/` on the list.
fn session(d: &Dir) -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Episode","width":64,"height":36,"fps":30,"video":2,"audio":2})).unwrap();
    std::fs::create_dir_all(d.0.join("outside/project")).unwrap();
    s.execute("file.saveAs", json!({"path":d.0.join("outside/project/episode.assembly")})).unwrap();
    s.execute("media.approvedFolders.add", json!({"path":d.0.join("approved")})).unwrap();
    s
}
fn import(s: &mut Session, paths: Value) -> Result<Value, String> {
    s.execute("media.importApproved", json!({ "paths": paths })).map_err(|e| e.to_string())
}

#[test]
fn only_single_media_files_inside_approved_folders_are_imported() {
    let d = fixture("rules");
    let mut s = session(&d);
    let a = d.0.join("approved");
    let before = s.project.clone();
    for (path, why) in [
        (p(&d.0.join("outside/secret.png")), "outside the approved"),
        (format!("{}/../outside/secret.png", p(&a)), "`..`"),
        (format!("{}/sub/../logo.png", p(&a)), "`..`"),
        (p(&a.join("sub")), "not folders"),
        (p(&a), "not folders"),
        (p(&a.join("notes.srt")), "not a video, audio or still"),
        (p(&a.join("readme.txt")), "not a video, audio or still"),
        (p(&a.join("missing.png")), "missing.png"),
        ("logo.png".into(), "absolute"),
        (String::new(), "absolute"),
    ] {
        let e = import(&mut s, json!([path])).unwrap_err();
        assert!(e.contains(why), "{path}: {e}");
    }
    // Links are followed: one pointing out of the approved folder is refused, one staying inside is fine.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(d.0.join("outside/secret.png"), a.join("escape.png")).unwrap();
        std::os::unix::fs::symlink(d.0.join("outside"), a.join("linked")).unwrap();
        std::os::unix::fs::symlink(a.join("logo.png"), a.join("alias.png")).unwrap();
        for path in [a.join("escape.png"), a.join("linked/secret.png")] {
            assert!(import(&mut s, json!([p(&path)])).unwrap_err().contains("outside the approved"), "{}", path.display());
        }
    }
    // All or nothing: one bad path refuses the whole call.
    assert!(import(&mut s, json!([p(&a.join("logo.png")), p(&d.0.join("outside/secret.png"))])).is_err());
    assert_eq!(s.project, before, "refused calls change nothing");
    for bad in [
        json!({}),
        json!({"paths":[]}),
        json!({"paths":"x"}),
        json!({"paths":[1]}),
        json!({"paths":[p(&a.join("logo.png"))],"recursive":true}),
        json!({"paths":[p(&a.join("logo.png"))],"bin":999_999}),
    ] {
        assert!(s.execute("media.importApproved", bad.clone()).is_err(), "{bad}");
    }

    let undo = s.history.undo.len();
    let r = import(&mut s, json!([p(&a.join("logo.png")), p(&a.join("music.wav")), p(&a.join("sub/broll.png"))])).unwrap();
    assert_eq!(r["items"].as_array().unwrap().len(), 3, "{r}");
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo for the whole call");
    // The same file again (directly or through a link inside the folder) is reused, not duplicated.
    let items = s.project.items.len();
    #[cfg(unix)]
    {
        let again = import(&mut s, json!([p(&a.join("logo.png")), p(&a.join("alias.png"))])).unwrap();
        assert_eq!(again["items"], json!([r["items"][0], r["items"][0]]), "{again}");
        assert_eq!(again["files"][0]["reused"], true);
    }
    assert_eq!(s.project.items.len(), items);
    assert!(s.source(assembly_project::ItemId(r["items"][1].as_u64().unwrap())).is_some(), "the wav opens");

    // The project's own folder is approved without being listed; removing a folder revokes it.
    let local = d.0.join("outside/project/local.png");
    std::fs::copy(d.0.join("outside/secret.png"), &local).unwrap();
    assert!(import(&mut s, json!([p(&local)])).is_ok());
    let left = s.execute("media.approvedFolders.remove", json!({"path":a})).unwrap();
    assert_eq!(left["folders"], json!([]));
    assert!(import(&mut s, json!([p(&a.join("sub/broll.png"))])).unwrap_err().contains("outside the approved"));
    assert!(s.execute("media.approvedFolders.add", json!({"path":a.join("logo.png")})).is_err(), "only folders are approved");
}

#[test]
fn no_ingest_or_transcription_runs() {
    let d = fixture("ingest");
    let mut s = session(&d);
    s.edit("Ingest on", |p, _| {
        p.settings.ingest.enabled = true;
        p.settings.ingest.action = assembly_project::IngestAction::Copy;
        Ok(())
    })
    .unwrap();
    let a = d.0.join("approved");
    let r = import(&mut s, json!([p(&a.join("music.wav"))])).unwrap();
    assert!(r.get("ingest").is_none() && r.get("errors").is_none(), "{r}");
    assert!(!a.join("Ingested Media").exists(), "nothing copied");
    let item = s.project.item(assembly_project::ItemId(r["items"][0].as_u64().unwrap())).unwrap();
    let real = std::fs::canonicalize(a.join("music.wav")).unwrap();
    assert!(matches!(&item.as_media().unwrap().media, assembly_project::MediaRef::File { path } if Path::new(path) == real));
    assert!(s.project.transcripts.is_empty(), "no transcript");
    // The same settings make the full File > Import copy the file, so the check above has teeth.
    s.execute("file.import", json!({"paths":[p(&a.join("logo.png"))]})).unwrap();
    assert!(a.join("Ingested Media").exists());
}

fn plan(s: &mut Session, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":commands})
}
fn state(s: &Session) -> Value {
    json!({"project":s.project,"editor":s.state,"revision":s.revision,"undo":s.history.undo.len(),"redo":s.history.redo.len()})
}

#[test]
fn assistant_preview_isolates_apply_is_one_undo_and_the_contract_is_strict() {
    let d = fixture("assistant");
    let mut s = session(&d);
    let a = d.0.join("approved");
    let ok = json!([{"id":"media.importApproved","params":{"paths":[p(&a.join("logo.png")), p(&a.join("music.wav"))]}}]);
    let request = plan(&mut s, ok);
    let before = state(&s);
    let project = s.project.clone();
    let preview = podcast_assistant::preview_batch(&mut s, &request).unwrap();
    assert_eq!(preview["results"][0]["items"].as_array().unwrap().len(), 2, "{preview}");
    assert_eq!(state(&s), before, "preview leaves the project, view and history alone");
    let undo = s.history.undo.len();
    podcast_assistant::apply_batch(&mut s, &request).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo");
    assert_eq!(s.project.items.len(), project.items.len() + 2);
    let wav = s.project.items.values().find(|i| i.name == "music.wav").unwrap().id;
    assert!(s.source(wav).is_some(), "the live media cache opens the file lazily");
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, project);
    s.redo().unwrap();
    assert_eq!(s.project, after);

    // Strict contract: unknown keys, wrong types and outside paths are refused before anything runs.
    for params in [
        json!({"paths":[p(&a.join("logo.png"))],"recursive":true}),
        json!({"paths":[p(&a.join("logo.png"))],"bin":"Footage"}),
        json!({"paths":p(&a.join("logo.png"))}),
        json!({}),
        json!({"paths":[p(&d.0.join("outside/secret.png"))]}),
    ] {
        let request = plan(&mut s, json!([{"id":"media.importApproved","params":params}]));
        let before = state(&s);
        assert!(podcast_assistant::preview_batch(&mut s, &request).is_err(), "{params}");
        assert!(podcast_assistant::apply_batch(&mut s, &request).is_err(), "{params}");
        assert_eq!(state(&s), before);
    }
    let row = s.execute("podcast.assistant.catalog", json!({"query":"media.importApproved"})).unwrap()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "media.importApproved")
        .cloned()
        .unwrap();
    assert_eq!(row["proposalAllowed"], true);
    assert_eq!(row["parameterSchema"]["additionalProperties"], false);
    assert_eq!(row["parameterSchema"]["required"], json!(["paths"]));
    // Not a tiny action: the guarded raw path refuses it; the folder list is never proposable.
    let request = plan(&mut s, json!([{"id":"media.importApproved","params":{"paths":[p(&a.join("logo.png"))]}}]));
    assert!(s.execute("podcast.assistant.apply", request).unwrap_err().to_string().contains("not a tiny action"));
    assert!(!assembly_engine::assistant_guard::TINY_ACTIONS.contains(&"media.importApproved"));
    for id in ["media.approvedFolders.add", "media.approvedFolders.remove", "file.import"] {
        let row = s.execute("podcast.assistant.catalog", json!({"query":id})).unwrap()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap();
        assert_eq!(row["proposalAllowed"], false, "{id}");
    }
}

fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = request(s, json!({"op":"inspect"}));
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn settle(s: &mut Session) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let r = action(s, "poll", json!({}));
        assert_eq!(r["ok"], true, "{r}");
        if r["snapshot"]["status"] != "preparing" && r["snapshot"]["status"] != "applying" {
            return r["snapshot"].clone();
        }
        assert!(std::time::Instant::now() < until, "preparation timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}

#[test]
fn import_step_runs_reviewed_from_paths_and_manifest_and_is_rerun_safe() {
    let d = fixture("step");
    let mut s = session(&d);
    let a = d.0.join("approved");
    std::fs::write(a.join("assets.json"), json!({"assets":[{"name":"Show logo","path":"logo.png"},{"path":"sub/broll.png"}]}).to_string()).unwrap();

    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":"assets","name":"Assets","nodes":[
        node("project","project.context",json!({})),
        node("import","media.import",json!({"paths":[p(&a.join("music.wav"))],"manifest":p(&a.join("assets.json")),"bin":"Supplied"})),
        node("review","review.native",json!({})),
        node("apply","native.apply",json!({})),
        node("next","native.result_context",json!({})),
    ],"edges":[edge("project","project","import","project"),edge("import","proposal","review","proposal"),edge("review","reviewed","apply","reviewed"),
        edge("apply","result","next","result")],
    "outputs":[{"name":"imported","node":"apply","port":"result"},{"name":"next","node":"next","port":"project"}]});
    let bound = request(&mut s, json!({"op":"inspect"}));
    let before = s.project.clone();
    let started =
        request(&mut s, json!({"op":"start","run_id":"assets","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}));
    assert_eq!(started["ok"], true, "{started}");
    let waiting = settle(&mut s);
    assert_eq!(waiting["status"], "awaiting_review", "{waiting}");
    let proposal = &waiting["waiting"][0]["preview"]["proposal"];
    assert_eq!(proposal["kind"], "media_import");
    let names: Vec<_> = proposal["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["music", "Show logo", "broll"]);
    assert_eq!(s.project, before, "planning and review change nothing");

    let undo = s.history.undo.len();
    assert_eq!(action(&mut s, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let i = request(&mut s, json!({"op":"inspect"}));
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply").unwrap()["review_token"].clone();
    let applied = action(&mut s, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["ok"], true, "{applied}");
    let done = settle(&mut s);
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(s.history.undo.len(), undo + 1, "bin and items in one Undo");
    let result = &done["outputs"]["imported"]["payload"];
    // The import names the bound sequence, so later steps can follow it (native.result_context).
    assert_eq!(result["sequence"], bound["binding"]["sequence"], "{done}");
    assert_eq!(done["outputs"]["next"]["payload"]["sequence"], bound["binding"]["sequence"], "{done}");
    let items = result["items"].as_object().unwrap_or_else(|| panic!("{done}"));
    assert_eq!(items.keys().map(String::as_str).collect::<Vec<_>>(), ["Show logo", "broll", "music"]);
    let logo = assembly_project::ItemId(items["Show logo"].as_u64().unwrap());
    assert_eq!(s.project.item(logo).unwrap().name, "logo.png");
    let bins = |s: &Session| s.project.root.children.iter().filter(|e| matches!(e, assembly_project::BinEntry::Bin(b) if b.name == "Supplied")).count();
    assert_eq!(bins(&s), 1);

    // Rerun (same proposal applied again): the same items and bin, nothing duplicated.
    let count = s.project.items.len();
    let again = graph_media::plan(&s, &binding(&s), &json!({"paths":[p(&a.join("music.wav"))],"manifest":p(&a.join("assets.json")),"bin":"Supplied"})).unwrap();
    let rerun = graph_media::apply(&mut s, &again).unwrap();
    assert_eq!(rerun["items"], result["items"]);
    assert_eq!((rerun["imported"].as_u64(), rerun["reused"].as_u64()), (Some(0), Some(3)));
    assert_eq!(s.project.items.len(), count);
    assert_eq!(bins(&s), 1);

    // Plan errors are clear and stop before anything runs.
    for (settings, why) in [
        (json!({}), "Add files"),
        (json!({"paths":[p(&d.0.join("outside/secret.png"))]}), "outside the approved"),
        (json!({"paths":[p(&a.join("logo.png")), p(&a.join("sub/../logo.png"))]}), "`..`"),
        (json!({"paths":[p(&a.join("logo.png")), p(&a.join("logo.png"))]}), "Two files are named"),
        (json!({"manifest":p(&d.0.join("outside/secret.png"))}), "Manifest"),
        (json!({"manifest":p(&a.join("notes.srt"))}), "not valid JSON"),
    ] {
        let e = graph_media::plan(&s, &binding(&s), &settings).unwrap_err();
        assert!(e.contains(why), "{settings}: {e}");
    }
}

#[test]
fn find_lists_the_users_own_media_in_approved_folders_by_name() {
    let d = fixture("find");
    let mut s = session(&d);
    std::fs::write(d.0.join("approved/sub/Whoosh_Fast-01.wav"), assembly_media::wav::write_wav16(&vec![0.1; 4_800], 1, 48_000)).unwrap();
    std::fs::create_dir_all(d.0.join("approved/.cache")).unwrap();
    std::fs::write(d.0.join("approved/.cache/whoosh.wav"), b"hidden").unwrap();
    let names = |v: &Value| v["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // Every media file, in folders below too; captions, text and hidden files are not media.
    let all = s.execute("media.approvedFolders.find", json!({})).unwrap();
    let mut listed = names(&all);
    listed.sort();
    assert!(listed.contains(&"Whoosh_Fast-01.wav".to_string()) && listed.contains(&"logo.png".to_string()) && listed.contains(&"broll.png".to_string()));
    assert!(!listed.iter().any(|n| n.ends_with(".srt") || n.ends_with(".txt") || n == "secret.png" || n == "whoosh.wav"), "{listed:?}");
    // Words in the name, case and _/- ignored; a kind narrows it.
    let hit = s.execute("media.approvedFolders.find", json!({"query":"fast whoosh"})).unwrap();
    assert_eq!(names(&hit), ["Whoosh_Fast-01.wav"]);
    assert_eq!(hit["files"][0]["kind"], "audio");
    assert_eq!(names(&s.execute("media.approvedFolders.find", json!({"kind":"audio"})).unwrap()).len(), 2, "music.wav and the whoosh");
    assert_eq!(s.execute("media.approvedFolders.find", json!({"query":"whoosh","kind":"still"})).unwrap()["count"], 0);
    // The limit caps the list and says there is more.
    let one = s.execute("media.approvedFolders.find", json!({"limit":1})).unwrap();
    assert_eq!((one["files"].as_array().unwrap().len(), one["more"].as_bool()), (1, Some(true)));
    // The found path imports as is.
    let path = hit["files"][0]["path"].as_str().unwrap().to_string();
    assert!(import(&mut s, json!([path])).is_ok());
    assert!(s.execute("media.approvedFolders.find", json!({"kind":"sound"})).is_err());
    assert!(s.execute("media.approvedFolders.find", json!({"folder":"/"})).is_err(), "no way to read outside the approved folders");
}
