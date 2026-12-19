use serde_json::json;

use super::{note, remember_call, remember_run};
use crate::Session;
use assembly_time::Tick;

/// The test fixture with a transcript on the first A1 clip's media: 60 words (w0 .. w59; 25..=27 say
/// "the crimson foxes.").
fn session() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let a1 = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let at = |x: f64| (a1.source_in + Tick::from_seconds_f64(x)).0;
    let words: Vec<_> = (0..60)
        .map(|i| {
            let text = match i {
                25 => "the".to_string(),
                26 => "crimson".to_string(),
                27 => "foxes.".to_string(),
                _ => format!("w{i}"),
            };
            let t = i as f64 * 0.06;
            json!({"text": text, "start": at(t), "end": at(t + 0.04)})
        })
        .collect();
    s.execute("transcript.set", json!({"item": a1.item.0, "transcript": {"language": "en", "words": words}})).unwrap();
    s
}

#[test]
fn one_example_per_command_latest_wins_and_nothing_turns_dirty() {
    let mut s = session();
    let dirty = s.is_dirty();
    assert!(remember_call(&mut s, "timeline.razor", &json!({"seconds": 1.5})), "a new command");
    assert!(!remember_call(&mut s, "timeline.razor", &json!({"seconds": 2.5})), "a known command is not new");
    assert_eq!(s.project.agent_calls["timeline.razor"], r#"["timeline.razor",{"seconds":2.5}]"#);
    // reading aids are not examples; a long line is shortened
    for id in ["guide.editing", "command.list", "project.summary", "project.notes.set", "code.guide"] {
        assert!(!remember_call(&mut s, id, &json!({})), "{id}");
        assert!(!s.project.agent_calls.contains_key(id), "{id}");
    }
    remember_call(&mut s, "file.import", &json!({"paths": ["x".repeat(1000)]}));
    assert!(s.project.agent_calls["file.import"].chars().count() <= super::EXAMPLE_MAX);
    assert_eq!(s.is_dirty(), dirty, "remembering is not an edit");
    // run calls: newest last, a repeat moves to the end, at most RUNS_MAX
    assert!(remember_run(&mut s, "--save run /a/fix1.jsonl"));
    assert!(!remember_run(&mut s, "--save run /a/fix1.jsonl"));
    for i in 2..9 {
        remember_run(&mut s, &format!("--save run /a/fix{i}.jsonl"));
    }
    assert!(!remember_run(&mut s, "--save run /a/fix5.jsonl"), "already known");
    let runs = &s.project.agent_runs;
    assert_eq!(runs.len(), super::RUNS_MAX);
    assert_eq!(runs.last().map(String::as_str), Some("--save run /a/fix5.jsonl"), "{runs:?}");
}

#[test]
fn the_note_has_notes_examples_outputs_and_a_timeline_map_with_words() {
    let mut s = session();
    assert!(note(&s, "cli").is_none(), "never saved: no note");
    s.execute("project.notes.set", json!({"text": "Built by build.jsonl; the fox line is the hook."})).unwrap();
    remember_call(&mut s, "sequence.cutList", &json!({"remove": [{"start": 1.0, "end": 2.0}]}));
    remember_call(&mut s, "file.exportMedia", &json!({"path": "/abs/out/final.mp4", "format": "h264"}));
    remember_run(&mut s, "--project /abs/p.assembly --save run /abs/fix1.jsonl");
    let dir = std::env::temp_dir().join(format!("fc-note-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.assembly").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let md = note(&s, "assembly").unwrap();
    for want in [
        "Read only this note",
        "skip them",
        "Next day: search once",
        "transcript.search",
        "the fox line is the hook",
        r#"["sequence.cutList",{"remove":[{"end":2.0,"start":1.0}]}]"#,
        "`assembly --project /abs/p.assembly --save run /abs/fix1.jsonl`",
        "file.exportMedia",
        "## Now",
        "w0 w1 w2 w3 w4 w5 w6 w7 ... w54 w55 w56 w57 w58 w59",
    ] {
        assert!(md.contains(want), "missing {want:?} in\n{md}");
    }
    // a timeline row: timeline range | source (media item + file) range | pieces | words
    let row = md.lines().find(|l| l.contains("w59")).unwrap();
    let cols: Vec<&str> = row.split(" | ").collect();
    assert_eq!(cols.len(), 4, "{row}");
    assert!(cols[0].starts_with("0:") && cols[1].starts_with('m') && cols[1].ends_with('s'), "{row}");
    assert!(md.len() < 6000, "the note stays short: {} chars", md.len());
    // what is remembered survives save and reopen
    let mut r = Session::default();
    r.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(r.project.agent_calls, s.project.agent_calls);
    assert_eq!(r.project.agent_runs, s.project.agent_runs);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_note_shows_the_open_sequence_in_full_and_older_ones_in_one_line() {
    let mut s = session();
    let first = s.state.active_sequence.unwrap();
    let dir = std::env::temp_dir().join(format!("fc-note-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.assembly").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    s.execute("file.newSequence", json!({"name": "Recut", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    let md = note(&s, "assembly").unwrap();
    assert!(md.find("## Now").unwrap() < md.find("## Notes").unwrap(), "what is live comes first\n{md}");
    assert!(md.contains("\"Recut\" 1080x1920 0.00s, open"), "{md}");
    let others = md.lines().find(|l| l.starts_with("Other sequences")).unwrap_or_default();
    assert!(others.contains(&format!("{} \"", first.0)), "{md}");
    assert!(!md.contains("w0 w1 w2"), "an older sequence's rows are not repeated\n{md}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The next-day recipe survives: the delivered stills line is printed in full (never cut), and notes too long to show
/// keep the first note (how the work was set up) plus the newest end.
#[test]
fn the_note_keeps_the_stills_recipe_in_full_and_the_first_note() {
    let mut s = session();
    let dir = std::env::temp_dir().join(format!("fc-note-recipe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    s.prefs.media.approved_import_folders.push(dir.to_string_lossy().into_owned());
    let path = dir.join("p.assembly").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    // long enough that the stills line passes the example limit even written from the project's folder
    let out = dir.join("a-long-deliverables-folder-name-for-the-finished-pieces-of-this-episode-and-its-shorts").join("out").join("stills");
    let times: Vec<f64> = (1..=12).map(|i| f64::from(i) * 0.25).collect();
    s.execute(
        "file.exportStills",
        json!({"times": times, "dir": out.to_string_lossy(), "pattern": "t{s:05.1f}.png", "size": 320, "sheet": false, "pastEnd": "last"}),
    )
    .unwrap();
    s.execute("file.exportStills", json!({"times": [0.5], "sheet": false})).unwrap();
    s.execute("project.notes.set", json!({"text": "[auto] run build.txt: cut"})).unwrap();
    s.execute("project.notes.set", json!({"text": "Setup: cutlist by work/mkcutlist.py; stills by work/copystills.py.", "append": true})).unwrap();
    for i in 0..40 {
        s.execute("project.notes.set", json!({"text": format!("Revision {i}: moved the title card and re-timed the end card again."), "append": true}))
            .unwrap();
    }
    s.execute("file.save", json!({})).unwrap();
    let md = note(&s, "assembly").unwrap();
    let line = md.lines().find(|l| l.starts_with("- stills:")).unwrap();
    assert!(line.len() > super::EXAMPLE_MAX && !line.contains('…'), "{line}");
    // the deliverables folder is inside the project's folder: the note names it from there (`project_paths`)
    for want in [
        "\"./a-long-deliverables-folder-name-for-the-finished-pieces-of-this-episode-and-its-shorts/out/stills\"",
        "\"size\":320",
        "\"pattern\":\"t{s:05.1f}.png\"",
        "3.0]",
    ] {
        assert!(line.contains(want), "missing {want:?} in {line}");
    }
    assert!(!line.contains("sequences"), "this sequence's own id is not repeated: {line}");
    let notes = &md[md.find("## Notes").unwrap()..md.find("## Commands").unwrap()];
    assert!(notes.contains("Setup: cutlist by work/mkcutlist.py") && notes.contains("Revision 39:"), "{notes}");
    assert!(notes.chars().count() < 1700, "{} chars", notes.chars().count());
    let _ = std::fs::remove_dir_all(&dir);
}
