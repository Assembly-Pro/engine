//! End-to-end tests of the CLI binary (headless backend).

use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_assembly")).args(args).output().expect("spawn assembly")
}

fn json_out(o: &Output) -> Value {
    assert!(o.status.success(), "failed: {}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).expect("JSON on stdout")
}

#[test]
fn help_and_usage_errors() {
    let h = cli(&["help"]);
    assert!(h.status.success());
    assert!(String::from_utf8_lossy(&h.stdout).contains("exec <id>"));
    for flag in ["--help", "-h"] {
        let h = cli(&[flag]);
        assert!(h.status.success(), "{flag}: {}", String::from_utf8_lossy(&h.stderr));
        assert!(String::from_utf8_lossy(&h.stdout).contains("exec <id>"), "{flag}");
    }
    // --version names the commit it was built from (build.rs), not a hand-set label.
    let v = cli(&["--version"]);
    assert!(v.status.success());
    if let Some(build) = option_env!("ASSEMBLY_BUILD") {
        assert_eq!(String::from_utf8_lossy(&v.stdout).trim(), format!("assembly {} ({build}) Assembly Pro Engine", env!("CARGO_PKG_VERSION")));
    }
    assert_eq!(cli(&[]).status.code(), Some(2));
    assert_eq!(cli(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(cli(&["exec", "file.newBin", "notkv"]).status.code(), Some(2));
    // a trailing --data-dir without its folder is an error, not the default data folder
    assert_eq!(cli(&["commands", "--data-dir"]).status.code(), Some(2));
}

#[test]
fn probe_reports_mpeg_transport_and_program_streams() {
    let Some(ffmpeg) = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].into_iter().find(|p| std::path::Path::new(p).exists()) else {
        eprintln!("SKIPPED (probe_reports_mpeg_transport_and_program_streams): ffmpeg not found");
        return;
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/cli-tests").join(format!("mpeg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, fmt, extra) in [("a.ts", "mpegts", &["-mpegts_m2ts_mode", "0"][..]), ("b.vob", "vob", &[][..])] {
        let out = dir.join(name);
        let st = Command::new(ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=25", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"])
            .args(["-t", "0.5", "-c:v", "mpeg2video", "-c:a", "mp2", "-ac", "2", "-f", fmt])
            .args(extra)
            .arg(&out)
            .status()
            .unwrap();
        assert!(st.success());
        let v = json_out(&cli(&["probe", out.to_str().unwrap()]));
        assert!(v["video"]["codec"].as_str().unwrap().starts_with("MPEG-2 Video"), "{v}");
        assert_eq!(v["audio"]["codec"], "MPEG Audio");
        let streams = v["mpeg"]["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 2, "{v}");
        assert_eq!(streams[0]["codec"], "MPEG-2 Video");
        assert!(streams[0]["pictures"]["I"].as_u64().unwrap() >= 1);
        assert_eq!(v["mpeg"]["format"], if fmt == "mpegts" { "MPEG-2 TS" } else { "MPEG-2 PS" });
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exec_inspect_and_describe() {
    let seq = json_out(&cli(&["--demo", "inspect", "sequence", "--compact"]));
    assert!(seq["tracks"].is_array() || seq.is_object(), "{seq}");
    let d = json_out(&cli(&["describe", "timeline.razor"]));
    assert_eq!(d["id"], "timeline.razor");
    assert!(d["params"].is_string());
    let list = json_out(&cli(&["commands", "razor", "--json"]));
    assert!(list.as_array().unwrap().iter().any(|c| c["id"] == "timeline.razor"));
    // An unknown command fails with exit status 1.
    let bad = cli(&["--demo", "exec", "no.such.command"]);
    assert_eq!(bad.status.code(), Some(1));
    // Wrong params: the error carries the command's params (no `describe` round trip).
    let bad = cli(&["--demo", "exec", "sequence.applyEditList"]);
    assert_eq!(bad.status.code(), Some(1));
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("invalid parameters") && err.contains("params: {"), "{err}");
}

/// The verbs: `commands` lists them, `describe` gives params + an example, a wrong key answers with the corrected
/// call, the editor's own interface is never listed, and a verb runs straight from the shell or in a script.
#[test]
fn verbs_are_listed_described_and_teach_once() {
    let menu = cli(&["commands"]);
    let text = String::from_utf8_lossy(&menu.stdout);
    for v in ["add", "find", "cut", "why", "page", "captions", "sound", "cutout", "look", "check", "version", "export", "notes"] {
        assert!(text.contains(&format!("- {v}: ")), "{v} in `commands`:\n{text}");
    }
    let d = json_out(&cli(&["describe", "cut"]));
    assert!(d["example"].as_str().unwrap().starts_with("cut ") && d["params"].is_string(), "{d}");
    let all = json_out(&cli(&["commands", "--json"]));
    let ids: Vec<&str> = all.as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    assert!(ids.contains(&"timeline.trim") && ids.contains(&"cut"), "--json keeps every agent command");
    assert!(!ids.iter().any(|id| id.starts_with("playhead.") || id.starts_with("shortcuts.") || id.starts_with("mediaBrowser.")), "editor-only listed");
    let music = String::from_utf8_lossy(&cli(&["commands", "music"]).stdout).to_string();
    assert!(music.starts_with("sound ") && music.contains("--all"), "{music}");
    // a wrong key: a read-only verb runs the corrected call; a change verb answers with it (nothing runs)
    assert_eq!(cli(&["--demo", "find", "quote=hello", "--pretty"]).status.code(), Some(0));
    let bad = cli(&["--demo", "sound", "dialoge=A1"]);
    assert_eq!(bad.status.code(), Some(1));
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("the call: sound dialogue=A1") && !err.contains("params: {"), "{err}");
    // bare words go to the main param; old ids run unchanged beside verbs in one script
    let (code, lines) = run_script(&["--demo", "run", "-"], "find who\nexec.nothing.here x=1\n");
    assert_eq!(code, Some(2), "{lines:?}");
    let (code, lines) = run_script(&["--demo", "run", "-"], "look storyboard frames=false\ntimeline.razor seconds=1\n");
    assert_eq!(code, Some(0), "{lines:?}");
    assert!(lines[0]["result"].to_string().contains("shots"), "{lines:?}");
}

/// Everyday words find the footage measures (lane measure-20261202), though neither id nor label has them.
#[test]
fn commands_by_everyday_word_find_the_footage_measures() {
    for (word, id) in [
        ("beat", "media.beats"),
        ("tempo", "media.beats"),
        ("rhythm", "media.beats"),
        ("motion", "media.motion"),
        ("action", "media.motion"),
        ("activity", "media.motion"),
        ("blur", "media.quality"),
        ("focus", "media.quality"),
        ("shake", "media.quality"),
        ("shaky", "media.quality"),
        ("exposure", "media.quality"),
        ("dark", "media.quality"),
    ] {
        let list = json_out(&cli(&["commands", word, "--json"]));
        assert_eq!(list[0]["id"], id, "`commands {word}`: {list}");
    }
    // "noise" / "hum" mean voice cleanup first (enhance.smoothVoice); the measure is in the best 3 shown with params
    for word in ["noise", "hum"] {
        let list = json_out(&cli(&["commands", word, "--json"]));
        assert!(list.as_array().unwrap().iter().take(3).any(|c| c["id"] == "media.quality"), "`commands {word}`: {list}");
    }
}

#[test]
fn exec_save_as_then_reopen() {
    let dir = std::env::temp_dir().join(format!("fc-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    json_out(&cli(&["--demo", "exec", "file.newBin", "name=CLI Selects", "--save-as", p]));
    let tree = json_out(&cli(&["--project", p, "inspect", "project"]));
    assert!(tree.to_string().contains("CLI Selects"), "{tree}");
    // `run` from stdin, editing and saving back in place.
    let mut child =
        Command::new(env!("CARGO_BIN_EXE_assembly")).args(["--project", p, "--save", "run", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"# comment\n{\"id\":\"file.newBin\",\"params\":{\"name\":\"Second\"}}\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let line: Value = serde_json::from_slice(out.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(line["ok"], true);
    assert!(json_out(&cli(&["--project", p, "inspect", "project"])).to_string().contains("Second"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `run` with `script` on stdin: exit code and the JSON lines it printed.
fn run_script(args: &[&str], script: &str) -> (Option<i32>, Vec<Value>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_assembly")).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let lines = String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect();
    (out.status.code(), lines)
}

#[test]
fn run_keep_going_reports_failures() {
    let (code, lines) = run_script(
        &["--demo", "--keep-going", "run", "-"],
        "{\"id\":\"timeline.place\",\"params\":{\"item\":999999}}\n{\"id\":\"file.newBin\",\"params\":{\"name\":\"x\"}}\n",
    );
    assert_eq!(code, Some(1));
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0]["ok"], false);
    assert!(lines[0]["expected"].is_string(), "a failure shows the params the command takes: {}", lines[0]);
    assert_eq!(lines[1]["ok"], true);
    assert_eq!(lines[2]["failed"], serde_json::json!([1]));
}

#[test]
fn run_references_and_continue() {
    let script = [
        r#"{"id":"file.newBin","params":{"name":"Parent"},"as":"p"}"#,
        r#"{"id":"file.newBin","params":{"name":"Child","parent":"$p.bin"},"as":"c"}"#,
        r#"{"id":"timeline.place","params":{"item":999999},"as":"bad"}"#,
        r#"{"id":"timeline.razor","params":{"clip":"$bad.clips[0]","seconds":1}}"#,
        r#"{"id":"file.newBin","params":{"name":"$$literal"}}"#,
        r#"{"id":"project.inspect"}"#,
    ]
    .join("\n");
    let (code, lines) = run_script(&["--demo", "--continue", "run", "-"], &script);
    assert_eq!(code, Some(1));
    assert_eq!(lines.len(), 7, "{lines:?}");
    assert_eq!((lines[0]["ok"].clone(), lines[0]["as"].clone()), (Value::Bool(true), Value::from("p")));
    assert!(lines[0]["result"]["bin"].is_u64(), "an edit prints its ids: {}", lines[0]);
    assert_eq!(lines[2]["ok"], false);
    assert!(lines[3]["error"].as_str().unwrap().contains("line 3, which failed"), "{}", lines[3]);
    // a query prints its whole result: the child bin sits inside the parent; `$$` is a literal `$`
    let tree = lines[5]["result"].to_string();
    assert!(tree.contains("\"name\":\"$literal\""), "{tree}");
    let parent = &lines[5]["result"]["root"]["children"].as_array().unwrap().iter().find(|c| c["name"] == "Parent").unwrap().clone();
    assert!(parent["children"].to_string().contains("Child"), "{parent}");
    assert_eq!(lines[6]["failed"], serde_json::json!([3, 4]));
}

#[test]
fn run_checks_every_line_before_running() {
    let dir = std::env::temp_dir().join(format!("fc-cli-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    json_out(&cli(&["--demo", "exec", "file.newBin", "name=Start", "--save-as", p]));
    let before = std::fs::read(&proj).unwrap();
    let script = [
        r#"{"id":"file.newBin","params":{"name":"ShouldNotExist"},"as":"b"}"#,
        "not json",
        r#"{"id":"timeline.razr","params":{"seconds":1}}"#,
        r#"{"id":"file.newBin","name":"Flat"}"#,
        r#"{"id":"file.newBin","params":{"name":"x","parent":"$bb.bin"}}"#,
        r#"{"id":"file.newBin","params":{"nmae":"typo"}}"#,
    ]
    .join("\n");
    for check in [true, false] {
        let mut args = vec!["--project", p, "--save", "run", "-"];
        if check {
            args.push("--check");
        }
        let (code, lines) = run_script(&args, &script);
        assert_eq!(code, Some(2), "{lines:?}");
        let errors: Vec<&Value> = lines.iter().filter(|l| l["ok"] == false).collect();
        assert_eq!(errors.iter().map(|l| l["line"].as_u64().unwrap()).collect::<Vec<_>>(), [2, 3, 4, 5], "{lines:?}");
        assert!(errors[1]["problem"].as_str().unwrap().contains("did you mean `timeline.razor`"), "{}", errors[1]);
        assert_eq!(errors[2]["fix"], r#"{"id":"file.newBin","params":{"name":"Flat"}}"#);
        assert!(errors[3]["problem"].as_str().unwrap().contains("did you mean `$b`"), "{}", errors[3]);
        if check {
            // warnings come with --check: the typo'd key, with the corrected line
            let w = lines.iter().find(|l| l["line"] == 6).unwrap();
            assert!(w["fix"].as_str().unwrap().contains(r#""name":"typo""#), "{w}");
            assert_eq!(lines.last().unwrap()["check"], "failed");
        }
    }
    assert_eq!(std::fs::read(&proj).unwrap(), before, "nothing ran, nothing was saved");
    // a clean script checks ok
    let (code, lines) = run_script(&["--project", p, "run", "--check", "-"], r#"{"id":"file.newBin","params":{"name":"Fine"}}"#);
    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(lines.last().unwrap()["check"], "ok");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_failure_does_not_save_half_a_job() {
    let dir = std::env::temp_dir().join(format!("fc-cli-atomic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    json_out(&cli(&["--demo", "exec", "file.newBin", "name=Start", "--save-as", p]));
    let script = "{\"id\":\"file.newBin\",\"params\":{\"name\":\"HalfDone\"}}\n{\"id\":\"timeline.place\",\"params\":{\"item\":999999}}\n{\"id\":\"file.newBin\",\"params\":{\"name\":\"Never\"}}\n";
    let (code, lines) = run_script(&["--project", p, "--save", "run", "-"], script);
    assert_eq!(code, Some(1));
    assert_eq!(lines.len(), 3, "stops at the failure: {lines:?}");
    assert_eq!(lines[2]["saved"], false);
    assert!(!json_out(&cli(&["--project", p, "inspect", "project"])).to_string().contains("HalfDone"));
    // --continue saves what succeeded
    let (code, lines) = run_script(&["--project", p, "--save", "--continue", "run", "-"], script);
    assert_eq!(code, Some(1));
    assert_eq!(lines.last().unwrap()["saved"], true);
    let tree = json_out(&cli(&["--project", p, "inspect", "project"])).to_string();
    assert!(tree.contains("HalfDone") && tree.contains("Never"), "{tree}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_wav_waits_for_job() {
    let dir = std::env::temp_dir().join(format!("fc-cli-x-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("still.wav");
    let o = cli(&["--demo", "export", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(std::fs::metadata(&out).map(|m| m.len() > 44).unwrap_or(false));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `export --preset`: a built-in preset by name (dash or en dash), a custom range, a user preset
/// from `--data-dir`, `--list-presets`, `--queue`, and a clean failure for an unknown preset.
#[test]
fn export_with_presets() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/export-tests").join(format!("cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("data");
    let data_s = data.to_str().unwrap();
    let out = dir.join("proxy.mov");
    let o = cli(&["--demo", "--data-dir", data_s, "export", out.to_str().unwrap(), "--preset", "Apple ProRes 422 Proxy", "--start", "0", "--end", "0.25"]);
    let v = json_out(&o);
    assert_eq!(v["preset"], "Apple ProRes 422 Proxy");
    assert!(std::fs::metadata(&out).map(|m| m.len() > 1000).unwrap_or(false));
    if let Some(ffprobe) = ["/opt/homebrew/bin/ffprobe", "/usr/local/bin/ffprobe", "/usr/bin/ffprobe"].into_iter().find(|p| std::path::Path::new(p).exists()) {
        let p = Command::new(ffprobe)
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name,profile,width", "-of", "csv=p=0", out.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&p.stdout).trim(), "prores,Proxy,1920");
    }
    // the extension comes from the preset; a hyphen finds the en-dash name
    let base = dir.join("adaptive");
    json_out(&cli(&[
        "--demo",
        "--data-dir",
        data_s,
        "export",
        base.to_str().unwrap(),
        "--preset",
        "Match Source - Adaptive Low Bitrate",
        "--start",
        "0",
        "--end",
        "0.2",
    ]));
    assert!(dir.join("adaptive.mp4").exists());
    // a user preset saved into the data directory is found by later runs
    json_out(&cli(&[
        "--data-dir",
        data_s,
        "exec",
        "export.presets.save",
        "name=Tiny WAV",
        "from=Waveform Audio 48 kHz 16-bit",
        "settings={\"audio\":{\"channels\":1}}",
    ]));
    let list = json_out(&cli(&["--data-dir", data_s, "export", "--list-presets", "tiny"]));
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let wav = dir.join("tiny.wav");
    json_out(&cli(&["--demo", "--data-dir", data_s, "export", wav.to_str().unwrap(), "--preset", "Tiny WAV", "--start", "0", "--end", "0.5"]));
    let b = std::fs::read(&wav).unwrap();
    assert_eq!(u16::from_le_bytes([b[22], b[23]]), 1, "mono from the user preset");
    // through the queue
    let q = dir.join("queued.wav");
    let v = json_out(&cli(&["--demo", "--data-dir", data_s, "export", q.to_str().unwrap(), "--preset", "Tiny WAV", "--queue", "--range", "entire"]));
    assert_eq!(v["items"][0]["status"], "done", "{v}");
    assert!(q.exists());
    // unknown preset: exit status 1 and a message naming it
    let bad = cli(&["--demo", "--data-dir", data_s, "export", dir.join("x.mp4").to_str().unwrap(), "--preset", "No Such Preset"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("No Such Preset"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Headless with no system fonts (`ASSEMBLY_NO_SYSTEM_FONTS=1`): the bundled library is still
/// listed, every family marked bundled and nothing read from the system.
#[test]
fn fonts_without_system_fonts() {
    let run = |args: &[&str]| json_out(&Command::new(env!("CARGO_BIN_EXE_assembly")).env("ASSEMBLY_NO_SYSTEM_FONTS", "1").args(args).output().unwrap());
    let list = run(&["exec", "fonts.list"]);
    let fams = list.as_array().unwrap();
    assert!(fams.iter().all(|f| f["bundled"] == true), "{list}");
    for f in ["Inter", "Montserrat", "Anton", "Bebas Neue", "Noto Sans Arabic"] {
        assert!(fams.iter().any(|e| e["family"] == f), "{f} in {list}");
    }
    assert!(!fams.iter().any(|e| e["family"] == "Helvetica"), "{list}");
}

/// Brief agent mode (the default): one-line JSON, compact reads, short `run` lines; `--full` restores.
#[test]
fn brief_output_by_default_full_on_request() {
    let brief = cli(&["--demo", "exec", "sequence.inspect"]);
    let text = String::from_utf8_lossy(&brief.stdout).to_string();
    assert_eq!(text.trim().lines().count(), 1, "one line");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["tracks"][0]["track"].is_string(), "the compact read: {text}");
    let full = cli(&["--demo", "--full", "--pretty", "exec", "sequence.inspect"]);
    assert!(full.stdout.len() > 3 * brief.stdout.len(), "full is the big read");
    assert!(String::from_utf8_lossy(&full.stdout).lines().count() > 10, "pretty");
    // The caller's own `compact` wins.
    let own = json_out(&cli(&["--demo", "exec", "sequence.inspect", "compact=false"]));
    assert!(own.to_string().len() > 3 * brief.stdout.len(), "full shape when asked");
    // run: OK lines carry no null result; a failing line repeats its params.
    let mut child =
        Command::new(env!("CARGO_BIN_EXE_assembly")).args(["--demo", "--keep-going", "run", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"{\"id\":\"sequence.inspect\"}\n{\"id\":\"playhead.set\",\"params\":{\"seconds\":1}}\n{\"id\":\"timeline.trim\",\"params\":{\"clip\":999999}}\n",
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    // `run` keeps its own line format (one line per command + a closing `done` line); a query prints whole, in its
    // compact form, and edits print short.
    assert_eq!(lines.len(), 4);
    assert!(lines[0]["result"]["tracks"][0]["track"].is_string(), "compact read inside run: {}", lines[0]);
    assert!(lines[1..].iter().all(|l| l.to_string().len() < 1300), "{lines:?}");
    assert_eq!(lines[3]["failed"], serde_json::json!([3]));
    assert_eq!(lines[1]["ok"], true);
    assert_eq!(lines[2]["ok"], false);
    assert!(lines[2].get("params").is_none(), "brief: the failed line's params are not echoed: {}", lines[2]);
}

/// The project note: every save rewrites `<p>.assembly.md` with one working example per command used and the
/// run scripts; a later read-only call writes nothing (no --save); `--help` in the folder points
/// a returning agent at the note (skip help/commands); `exec transcript.search "few words"` takes bare phrases.
#[test]
fn project_note_remembers_working_calls_and_help_points_to_it() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/cli-tests").join(format!("note-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    let script = dir.join("build.txt");
    std::fs::write(&script, "timeline.razor seconds=1\nproject.notes.set text=\"razor at 1 s is the hook\"\n").unwrap();
    let o = cli(&["--demo", "--save-as", p, "run", script.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let md = std::fs::read_to_string(format!("{p}.md")).unwrap();
    for want in ["Read only this note", r#"["timeline.razor",{"seconds":1}]"#, "razor at 1 s is the hook", "run ", "build.txt", "## Now"] {
        assert!(md.contains(want), "missing {want:?}:\n{md}");
    }
    assert!(!md.contains("project.notes.set\","), "notes are not an example:\n{md}");
    // a read that changes nothing, with a command not used before: nothing is written without --save
    let (bytes, md_before) = (std::fs::read(&proj).unwrap(), std::fs::read(format!("{p}.md")).unwrap());
    let o = cli(&["--project", p, "exec", "transcript.search", "few words"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read(&proj).unwrap(), bytes, "a look-only call leaves the project as it was");
    assert_eq!(std::fs::read(format!("{p}.md")).unwrap(), md_before, "and its note");
    let two = json_out(&cli(&["--project", p, "exec", "transcript.search", "few words", "other words"]));
    assert!(two["total"].is_u64(), "{two}");
    // --help in the project folder: the note first, skip help and commands
    let h = Command::new(env!("CARGO_BIN_EXE_assembly")).arg("--help").current_dir(&dir).output().unwrap();
    let h = String::from_utf8_lossy(&h.stdout);
    assert!(h.contains("Read `p.assembly.md` first") && h.contains("skip them") && h.contains("search once"), "{h}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn apply_saves_only_a_whole_change_then_reports_it() {
    let dir = std::env::temp_dir().join(format!("fc-cli-apply-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    let out = dir.join("out");
    json_out(&cli(&["--demo", "exec", "file.newBin", "name=Start", "--save-as", p]));
    let apply = |script: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_assembly"))
            .args(["--project", p, "apply", "-", "--out", out.to_str().unwrap()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        let o = child.wait_with_output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let before = std::fs::read(&proj).unwrap();
    let (code, text) = apply("file.newBin name=HalfDone\ntimeline.place item=999999\n");
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("line 2 `timeline.place` failed") && text.contains("params it takes") && text.contains("nothing was saved"), "{text}");
    assert_eq!(std::fs::read(&proj).unwrap(), before, "a failed line saves nothing");
    let (code, text) = apply("file.newBin name=Fine\n");
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("applied 1 line(s), saved"), "{text}");
    assert!(json_out(&cli(&["--project", p, "inspect", "project"])).to_string().contains("Fine"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_apply_note_moves_captions_with_the_cut() {
    let dir = std::env::temp_dir().join(format!("fc-cli-apply-captions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    json_out(&cli(&["--demo", "exec", "captions.newTrack", "name=Words", "--save-as", p]));
    json_out(&cli(&["--project", p, "--save", "exec", "captions.add", "text=later words", "seconds=6", "durationSeconds=1"]));
    let start = |p: &str| json_out(&cli(&["--project", p, "exec", "captions.list"])).to_string();
    let before = start(p);
    let mut child = Command::new(env!("CARGO_BIN_EXE_assembly"))
        .args(["--project", p, "apply", "-", "--out", dir.join("out").to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"sequence.rippleDelete from=1 to=3\n").unwrap();
    let o = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(o.status.code(), Some(0), "{text}");
    let after = start(p);
    // the caption 6-7 s sits 2 s earlier after the 2 s cut before it
    // captions.list rows: [id, start s, end s, text]
    let at = |s: &str| -> f64 {
        let v: Value = serde_json::from_str(s).unwrap();
        v["tracks"][0]["captions"]
            .as_array()
            .and_then(|a| a.iter().find(|r| r[3] == "later words"))
            .and_then(|r| r[1].as_f64())
            .unwrap_or_else(|| panic!("no caption in {s}"))
    };
    assert!((at(&before) - 6.0).abs() < 0.05, "{before}");
    assert!((at(&after) - 4.0).abs() < 0.1, "{before}\n{after}\n{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `probe` opens every still format import takes (fixtures written here): SVG, PDF / AI / EPS, PSD,
/// OpenEXR, TGA and (with ffmpeg) AVIF.
#[test]
fn probe_reports_still_formats() {
    let dir = std::env::temp_dir().join(format!("assembly-stills-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut files: Vec<(&str, Vec<u8>, (u64, u64), &str)> = vec![];
    files.push((
        "logo.svg",
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="20" height="20" fill="red"/></svg>"#.to_vec(),
        (40, 20),
        "SVG",
    ));
    // one 200x100 pt page, cross-reference offsets computed
    let objs = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>"];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offs = vec![];
    for (i, o) in objs.iter().enumerate() {
        offs.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for o in offs {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    files.push(("poster.pdf", pdf.clone(), (200, 100), "PDF"));
    files.push(("mark.ai", pdf, (200, 100), "AI"));
    // 3x2 RGB PSD: header, empty colour mode / resources / layers, raw planar merged image
    let mut psd = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x02\0\0\0\x03\0\x08\0\x03".to_vec();
    psd.extend_from_slice(&[0; 12]);
    psd.extend_from_slice(&[0, 0]);
    psd.extend_from_slice(&[200; 18]);
    files.push(("design.psd", psd, (3, 2), "PSD"));
    // 2x2 uncompressed true-colour TGA (BGRA, bottom-up)
    let mut tga = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2, 0, 32, 8];
    tga.extend_from_slice(&[0, 0, 255, 255].repeat(4));
    files.push(("render.tga", tga, (2, 2), "TGA"));
    let mut exr = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba32F(image::Rgba32FImage::from_pixel(4, 2, image::Rgba([2.0, 0.5, 0.25, 1.0])))
        .write_to(&mut exr, image::ImageFormat::OpenExr)
        .unwrap();
    files.push(("beauty.exr", exr.into_inner(), (4, 2), "EXR"));
    let ff = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].into_iter().find(|p| std::path::Path::new(p).exists());
    let avif = dir.join("photo.avif");
    let made = ff.is_some_and(|ff| {
        Command::new(ff)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=1", "-frames:v", "1", "-c:v", "libsvtav1", "-pix_fmt", "yuv420p"])
            .arg(&avif)
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    if made {
        files.push(("photo.avif", std::fs::read(&avif).unwrap(), (64, 48), "AVIF"));
    } else {
        eprintln!("SKIPPED (AVIF part): ffmpeg with libsvtav1 not found");
    }
    for (name, bytes, (w, h), codec) in files {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        let v = json_out(&cli(&["probe", p.to_str().unwrap()]));
        assert_eq!(v["kind"], "Still", "{name}: {v}");
        assert_eq!((v["video"]["width"].as_u64(), v["video"]["height"].as_u64()), (Some(w), Some(h)), "{name}");
        assert_eq!(v["video"]["codec"], codec, "{name}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `--project` given as a relative path (from the shell's folder): `file.exportStills` writes its
/// stills into `<project folder>/Stills` by default, and into a relative `dir` from the shell's folder.
#[test]
fn export_stills_with_a_relative_project_path() {
    let dir = std::env::temp_dir().join(format!("fc-cli-rel-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("show")).unwrap();
    let in_dir = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_assembly")).args(args).current_dir(&dir).output().unwrap();
    json_out(&in_dir(&["--demo", "exec", "file.newBin", "name=Start", "--save-as", "show/p.assembly"]));
    let v = json_out(&in_dir(&["--project", "show/p.assembly", "exec", "file.exportStills", "times=[0.5]"]));
    assert!(dir.join("show/Stills").read_dir().unwrap().any(|f| f.unwrap().path().extension().is_some_and(|e| e == "png")), "{v}");
    let v = json_out(&in_dir(&["--project", "./show/p.assembly", "exec", "file.exportStills", "times=[0.5]", "dir=out"]));
    assert!(dir.join("out").read_dir().unwrap().any(|f| f.unwrap().path().extension().is_some_and(|e| e == "png")), "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A HEIC photo (made by the system's encoder, `sips`) imported, placed and rendered as a still,
/// through ImageIO (the macOS path) and through the pure-Rust reader other systems use
/// (`ASSEMBLY_PURE_RUST_PHOTOS=1`): same size, same picture.
#[cfg(target_os = "macos")]
#[test]
fn heic_photo_imports_and_renders_on_both_paths() {
    let Some(ffmpeg) = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].into_iter().find(|p| std::path::Path::new(p).exists()) else {
        eprintln!("SKIPPED: ffmpeg not found");
        return;
    };
    let dir = std::env::temp_dir().join(format!("assembly-heic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (png, heic) = (dir.join("card.png"), dir.join("card.heic"));
    let made = Command::new(ffmpeg)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:d=1", "-frames:v", "1"])
        .arg(&png)
        .status()
        .is_ok_and(|s| s.success())
        && Command::new("sips").args(["-s", "format", "heic"]).arg(&png).arg("--out").arg(&heic).stdout(Stdio::null()).status().is_ok_and(|s| s.success());
    if !made {
        eprintln!("SKIPPED: cannot make a HEIC fixture");
        return;
    }
    let script = dir.join("photo.txt");
    let import = serde_json::json!({"id": "file.import", "params": {"paths": [heic.to_str().unwrap()]}, "as": "photo"});
    let place = r#"{"id":"timeline.place","params":{"item":"$photo.items[0]","seconds":0,"durationSeconds":2,"fit":"none"}}"#;
    std::fs::write(&script, format!("file.newSequence name=P width=640 height=360 fps=30\n{import}\n{place}\n")).unwrap();
    let mut stills = Vec::new();
    for switch in ["0", "1"] {
        let run = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_assembly"))
                .args(args)
                .env("ASSEMBLY_PURE_RUST_PHOTOS", switch)
                .env("ASSEMBLY_DATA_DIR", dir.join("data"))
                .output()
                .unwrap()
        };
        let p = dir.join(format!("p{switch}.assembly"));
        let o = run(&["--save-as", p.to_str().unwrap(), "run", script.to_str().unwrap()]);
        assert!(o.status.success(), "switch {switch}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let still = dir.join(format!("s{switch}.png"));
        let o = run(&["--project", p.to_str().unwrap(), "render", "--seconds", "1", "--out", still.to_str().unwrap()]);
        assert!(o.status.success(), "switch {switch}: {}", String::from_utf8_lossy(&o.stderr));
        let st = assembly_media::still::StillSource::decode("s.png", &std::fs::read(&still).unwrap()).unwrap();
        let f = assembly_media::MediaSource::video_frame(&st, assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap();
        stills.push((f.width, f.height, f.to_rgba8()));
    }
    let ((w0, h0, a), (w1, h1, b)) = (&stills[0], &stills[1]);
    assert_eq!((w0, h0), (w1, h1));
    let mse = a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2)).sum::<f64>() / a.len() as f64;
    let db = 10.0 * (65025.0 / mse.max(1e-9)).log10();
    assert!(db > 25.0, "ImageIO vs pure-Rust render: {db:.1} dB");
    // not a black frame or an offline slate: the card's colour bars
    assert!(b.chunks_exact(4).filter(|p| p[0] > 200 && p[1] < 60 && p[2] < 60).count() > 1000, "red bar visible");
    std::fs::remove_dir_all(&dir).ok();
}

/// `probe` reads HEIC and JPEG XL photos as import does (through the platform's photo readers),
/// on the macOS path (ImageIO) and the pure-Rust path other systems use; 16-bit PNGs probe as
/// 16-bit; an AVIF with transparency (system encoder) probes with alpha and renders like the
/// system decoder's picture of it, over black. HEIC / AVIF fixtures need `sips` (macOS).
#[test]
fn probe_photos_and_deep_or_transparent_stills() {
    use zune_core::bit_depth::BitDepth;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::EncoderOptions;
    let dir = std::env::temp_dir().join(format!("assembly-photos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ff = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].into_iter().find(|p| std::path::Path::new(p).exists());
    let ffmpeg = |filter: &str, extra: &[&str], out: &std::path::Path| {
        ff.is_some_and(|ff| {
            Command::new(ff).args(["-y", "-v", "error", "-f", "lavfi", "-i", filter, "-frames:v", "1"]).args(extra).arg(out).status().is_ok_and(|s| s.success())
        })
    };
    let sips = |fmt: &str, src: &std::path::Path, out: &std::path::Path| {
        Command::new("sips").args(["-s", "format", fmt]).arg(src).arg("--out").arg(out).stdout(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    // (file, width, height, pixel format, has alpha)
    let mut files: Vec<(std::path::PathBuf, u64, u64, &str, bool)> = vec![];
    let (w, h) = (96usize, 64usize);
    let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 90, (i % w * 255 / w) as u8]).collect();
    let mut jxl = Vec::new();
    zune_jpegxl::JxlSimpleEncoder::new(&rgba, EncoderOptions::new(w, h, ColorSpace::RGBA, BitDepth::Eight)).encode(&mut jxl).unwrap();
    std::fs::write(dir.join("pic.jxl"), jxl).unwrap();
    files.push((dir.join("pic.jxl"), 96, 64, "RGBA 8-bit", true));
    let (card, card16, alpha_png) = (dir.join("card.png"), dir.join("card16.png"), dir.join("alpha.png"));
    if ffmpeg("testsrc2=s=320x180:d=1", &["-pix_fmt", "rgb48be"], &card16) {
        files.push((card16, 320, 180, "RGB 16-bit", false));
    } else {
        eprintln!("SKIPPED (16-bit PNG part): no ffmpeg");
    }
    let alpha_filter = "testsrc2=s=320x180:d=1,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='X*255/(W-1)'";
    let mut avif = None;
    if ffmpeg("testsrc2=s=320x180:d=1", &[], &card)
        && ffmpeg(alpha_filter, &[], &alpha_png)
        && sips("heic", &card, &dir.join("card.heic"))
        && sips("avif", &alpha_png, &dir.join("alpha.avif"))
    {
        files.push((dir.join("card.heic"), 320, 180, "RGB 8-bit", false));
        files.push((dir.join("alpha.avif"), 320, 180, "RGBA 8-bit", true));
        avif = Some(dir.join("alpha.avif"));
    } else {
        eprintln!("SKIPPED (HEIC / AVIF part): needs ffmpeg and sips (macOS)");
    }
    for switch in ["0", "1"] {
        for (p, w, h, fmt, alpha) in &files {
            let o =
                Command::new(env!("CARGO_BIN_EXE_assembly")).args(["probe", p.to_str().unwrap()]).env("ASSEMBLY_PURE_RUST_PHOTOS", switch).output().unwrap();
            let v = json_out(&o);
            let name = p.file_name().unwrap().to_string_lossy();
            assert_eq!(v["kind"], "Still", "{name} (switch {switch}): {v}");
            assert_eq!((v["video"]["width"].as_u64(), v["video"]["height"].as_u64()), (Some(*w), Some(*h)), "{name}");
            // (the pure-Rust HEIC reader has no alpha; this card has none)
            assert_eq!((v["video"]["pixel_format"].as_str(), v["video"]["has_alpha"].as_bool()), (Some(*fmt), Some(*alpha)), "{name} (switch {switch}): {v}");
        }
    }
    // the transparent AVIF rendered over black against the system decoder's picture of it
    if let Some(avif) = avif {
        let back = dir.join("alpha.back.png");
        assert!(sips("png", &avif, &back));
        let script = dir.join("avif.txt");
        let import = serde_json::json!({"id": "file.import", "params": {"paths": [avif.to_str().unwrap()]}, "as": "pic"});
        let place = r#"{"id":"timeline.place","params":{"item":"$pic.items[0]","seconds":0,"durationSeconds":2,"fit":"none"}}"#;
        std::fs::write(&script, format!("file.newSequence name=P width=320 height=180 fps=30\n{import}\n{place}\n")).unwrap();
        let p = dir.join("a.assembly");
        let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_assembly")).args(args).env("ASSEMBLY_DATA_DIR", dir.join("data")).output().unwrap();
        let o = run(&["--save-as", p.to_str().unwrap(), "run", script.to_str().unwrap()]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let still = dir.join("a.png");
        let o = run(&["--project", p.to_str().unwrap(), "render", "--seconds", "1", "--out", still.to_str().unwrap()]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let rgba = |p: &std::path::Path| {
            let s = assembly_media::still::StillSource::decode("x.png", &std::fs::read(p).unwrap()).unwrap();
            assembly_media::MediaSource::video_frame(&s, assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap().to_rgba8()
        };
        let (got, want) = (rgba(&still), rgba(&back));
        // the reference over black, in linear light as the renderer blends
        let lin = |v: u8| assembly_color::srgb_to_linear(f32::from(v) / 255.0);
        let over_black: Vec<u8> = want
            .chunks_exact(4)
            .flat_map(|p| [0, 1, 2].map(|k| assembly_color::linear_to_srgb_u8(lin(p[k]) * f32::from(p[3]) / 255.0)).into_iter().chain([255]))
            .collect();
        let mse = got.iter().zip(&over_black).enumerate().filter(|(i, _)| i % 4 != 3).map(|(_, (a, b))| (f64::from(*a) - f64::from(*b)).powi(2)).sum::<f64>()
            / (got.len() * 3 / 4) as f64;
        let db = 10.0 * (65025.0 / mse.max(1e-9)).log10();
        eprintln!("transparent AVIF render vs system decoder over black: {db:.1} dB");
        assert!(db > 28.0, "{db:.1} dB");
        // the left edge is transparent (black), the right edge opaque
        assert!(got.chunks_exact(4).step_by(320).all(|p| p[..3] == [0, 0, 0]), "left edge transparent");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Decision #7: ids renamed before launch still run and describe from the command line (old names come from the
/// alias table, never written here).
#[test]
fn renamed_command_ids_run_and_describe_by_their_old_id() {
    for (old, new) in assembly_project::renamed::COMMANDS.iter().filter(|(o, _)| !o.starts_with("window.")) {
        let d = json_out(&cli(&["describe", old]));
        assert_eq!(d["id"], *new, "describe {old}");
    }
    let (old, new) = assembly_project::renamed::COMMANDS.iter().find(|(_, n)| *n == "color.presets").unwrap();
    assert_eq!(json_out(&cli(&["--demo", "exec", old])), json_out(&cli(&["--demo", "exec", new])), "exec {old}");
    let list = json_out(&cli(&["commands", "--json"]));
    assert!(list.as_array().unwrap().iter().all(|c| c["id"] != *old), "{old} is not listed");
}

/// `probe` of a folder or several files: one short line per media file (size, kind, codec), files that are
/// not media counted, no JSON; one file stays JSON and gains `seconds`.
#[test]
fn probe_a_folder_prints_one_line_per_file() {
    let dir = std::env::temp_dir().join(format!("fc-cli-probe-lines-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 2x2 uncompressed true-colour TGA (BGRA, bottom-up)
    let mut tga = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2, 0, 32, 8];
    tga.extend_from_slice(&[0, 0, 255, 255].repeat(4));
    std::fs::write(dir.join("a.tga"), &tga).unwrap();
    std::fs::write(dir.join("b.tga"), &tga).unwrap();
    std::fs::write(dir.join("notes.txt"), b"not media").unwrap();
    let o = cli(&["probe", dir.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[0].starts_with("a.tga  2x2  still  TGA"), "{text}");
    assert!(lines[2].contains("1 other file(s) are not media"), "{text}");
    let two = cli(&["probe", dir.join("a.tga").to_str().unwrap(), dir.join("b.tga").to_str().unwrap()]);
    assert_eq!(String::from_utf8_lossy(&two.stdout).lines().count(), 2);
    let v = json_out(&cli(&["probe", dir.join("a.tga").to_str().unwrap()]));
    assert_eq!(v["kind"], "Still", "one file stays JSON: {v}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `probe` read the whole file into memory first: a FIFO waited forever, a multi-GB file took its size in RAM.
#[cfg(unix)]
#[test]
fn probe_refuses_a_fifo_and_never_reads_a_big_file_whole() {
    let dir = std::env::temp_dir().join(format!("fc-cli-probe-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("pipe.mp4");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    // sparse: 3 GB on paper, nothing on disk
    let big = dir.join("big.bin");
    std::fs::File::create(&big).unwrap().set_len(3 << 30).unwrap();
    for p in [&fifo, &big] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_assembly")).arg("probe").arg(p).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
        let t0 = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if t0.elapsed().as_secs() > 10 {
                child.kill().unwrap();
                panic!("probe {} still running after 10 s", p.display());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!child.wait().unwrap().success());
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `commands <word>` finds commands by everyday words (it used to match ids and labels only, so "silence"
/// found nothing): best match first, at most 10 rows, and the guide page for the job.
#[test]
fn commands_finds_everyday_words() {
    // the verb first (`cut` takes pauses out); the editor actions behind it with --all
    let o = cli(&["commands", "silence"]);
    assert!(o.status.success());
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(text.starts_with("cut ") && text.contains("commands silence --all"), "{text}");
    let text = String::from_utf8_lossy(&cli(&["commands", "silence", "--all"]).stdout).to_string();
    assert!(text.starts_with("transcript.removePauses "), "{text}");
    assert!(text.contains("exec guide cut"), "{text}");
    let o = cli(&["commands", "caption", "--all"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(text.lines().filter(|l| l.starts_with(|c: char| c.is_ascii_lowercase()) && l.contains('.')).count() <= 10, "{text}");
    assert!(text.contains("more: `commands caption --full`"), "{text}");
}

/// Saves that really save (revision lanes 12-10; v2 12-11: not versions): a note on `--project` without `--save` is kept; any
/// other change without `--save` says in one line that it was not; `commands` reads every word and names the
/// non-ripple delete.
#[test]
fn notes_and_versions_keep_and_other_unsaved_changes_say_so() {
    let dir = std::env::temp_dir().join(format!("fc-cli-keep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.assembly");
    let p = proj.to_str().unwrap();
    json_out(&cli(&["--demo", "exec", "file.newBin", "name=Start", "--save-as", p]));
    let o = cli(&["--project", p, "notes", "lane seven was here"]);
    assert!(o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("not saved"), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(std::fs::read_to_string(&proj).unwrap().contains("lane seven was here"), "the note was kept");
    // a version save without --save is not kept (saving opens the copy; an unasked save would switch the working
    // sequence) and says so; with --save it is kept
    let o = cli(&["--project", p, "version", "save", "name=First"]);
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("not saved: add --save"), "{}", String::from_utf8_lossy(&o.stdout));
    let o = cli(&["--project", p, "--save", "version", "save", "name=Kept"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = cli(&["--project", p, "version"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(out.contains("Kept") && !out.contains("First"), "only the saved version was kept: {out}");
    let o = cli(&["--project", p, "exec", "file.newBin", "name=Dropped"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("not saved: add --save"), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(!json_out(&cli(&["--project", p, "inspect", "project"])).to_string().contains("Dropped"));
    // a read says nothing about saving
    let o = cli(&["--project", p, "exec", "project.inspect"]);
    assert!(!String::from_utf8_lossy(&o.stdout).contains("not saved"));
    let text = String::from_utf8_lossy(&cli(&["commands", "remove", "clip"]).stdout).to_string();
    assert!(text.contains("edit.clear"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
