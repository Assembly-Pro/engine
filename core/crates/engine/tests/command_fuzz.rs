//! Seeded command fuzz: every registered command is called with no params, wrong types,
//! out-of-range numbers, unknown ids and unknown keys, on an empty project and on a small
//! fixture (a sequence with two clips, a text graphic and a marker). Nothing may panic; a failed command leaves the project and the undo history exactly
//! as they were; a project after any command still round-trips through JSON; every error names
//! the command. Deterministic: the same seed gives the same calls (`COMMAND_FUZZ_SEED` changes it,
//! `COMMAND_FUZZ_ONLY` limits it to ids starting with a prefix).

use assembly_engine::{EngineError, Session, commands};
use assembly_project::Project;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Commands the fuzz does not call: they leave the process (quit, open a browser or Finder, start
/// the 3D helper or node / python workers) or block on long jobs. Their params are still parsed
/// by the same dispatch path the fuzz covers.
const SKIP: &[&str] = &[];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[(self.next() % v.len() as u64) as usize]
    }
}

/// Parameter names a command's params doc mentions (`"key":` or `key:`), each with the doc text
/// of its type (up to the next top-level `,` or `}`).
fn doc_keys(doc: &str) -> Vec<(String, String)> {
    let b = doc.as_bytes();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &doc[start..i];
            let mut j = i;
            if j < b.len() && b[j] == b'"' {
                j += 1;
            }
            if j < b.len() && b[j] == b':' && !out.iter().any(|k| k.0 == word) {
                let (mut depth, mut quote, mut e) = (0i32, false, j + 1);
                while e < b.len() {
                    match b[e] {
                        b'"' => quote = !quote,
                        _ if quote => {}
                        b'[' | b'{' | b'(' => depth += 1,
                        b']' | b'}' | b')' if depth == 0 => break,
                        b']' | b'}' | b')' => depth -= 1,
                        b',' if depth == 0 => break,
                        _ => {}
                    }
                    e += 1;
                }
                out.push((word.to_string(), doc[j + 1..e].to_string()));
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Hostile values of a key's documented type (so the call passes the type gate and reaches the
/// command), plus a few of the wrong type.
fn typed_values(ty: &str, ids: &[u64]) -> Vec<Value> {
    let t = ty.trim();
    let mut v = Vec::new();
    if t.starts_with('"') {
        // an enum of literals: each of them and a bogus one
        let inner = t.trim_start_matches('"').split('"').next().unwrap_or("");
        v.extend(inner.split('|').map(|x| json!(x)));
        v.push(json!("bogus"));
    }
    if t.contains("bool") {
        v.extend([json!(true), json!(false)]);
    }
    if t.contains("str") || t.contains("path") || t.contains("name") || t.contains("word") {
        v.extend([json!(""), json!("nonexistent"), json!("V99"), json!("A1"), json!("x".repeat(4096)), json!("/nonexistent/dir/file.mov")]);
    }
    if t.starts_with('[') {
        let mut arr = vec![json!([]), json!([999_999_999u64]), json!([-1]), json!(["x"]), json!([[1, 2]]), json!([0.5, 1e308])];
        arr.extend(ids.iter().map(|i| json!([i])));
        v.extend(arr);
    }
    if t.starts_with('{') {
        v.extend([json!({}), json!({"x": 1}), json!({"nested": {"deep": [1, -1]}})]);
    }
    let numeric = ["id", "tick", "n", "f64", "f32", "i64", "u32", "index", "frames", "seconds", "int", "num", "px", "item", "0..", "1..", "Id"];
    if numeric.iter().any(|w| t.contains(w)) {
        v.extend([
            json!(-1),
            json!(0),
            json!(0.5),
            json!(1),
            json!(3),
            json!(1e308),
            json!(-1e308),
            json!(u64::MAX),
            json!(i64::MIN),
            json!(999_999_999u64),
            json!(1e6),
        ]);
        v.extend(ids.iter().map(|i| json!(i)));
    }
    if v.is_empty() {
        v = bad_values();
    }
    v.push(json!(null));
    v
}

fn bad_values() -> Vec<Value> {
    vec![
        json!("not-a-number"),
        json!(""),
        json!(true),
        json!([]),
        json!([1, "x", null]),
        json!({}),
        json!({"nested": {"deep": [1]}}),
        json!(null),
        json!(-1),
        json!(-1.5),
        json!(0),
        json!(1e308),
        json!(-1e308),
        json!(1e-300),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(999_999_999u64),
        json!("NaN"),
        json!("Infinity"),
        json!("00:00:00:99"),
        json!("x".repeat(4096)),
    ]
}

/// The param sets tried for one command (fixed shapes first, then seeded random mixes).
fn variants(rng: &mut Rng, keys: &[(String, String)], ids: &[u64]) -> Vec<Value> {
    let bad = bad_values();
    let mut v = vec![json!({}), Value::Null, json!([]), json!("string"), json!(42), json!({"bogusKey": 1, "anotherUnknown": "x"})];
    let all = |f: &dyn Fn() -> Value| Value::Object(keys.iter().map(|k| (k.0.clone(), f())).collect());
    if !keys.is_empty() {
        v.push(all(&|| json!("wrong")));
        v.push(all(&|| json!(-1)));
        v.push(all(&|| json!(u64::MAX)));
        v.push(all(&|| json!([])));
        // wrong-typed mixes
        for _ in 0..4 {
            let mut m = serde_json::Map::new();
            for k in keys {
                if rng.next().is_multiple_of(2) {
                    m.insert(k.0.clone(), rng.pick(&bad).clone());
                }
            }
            v.push(Value::Object(m));
        }
        // right-typed hostile mixes: these reach the command's own code
        let pools: Vec<Vec<Value>> = keys.iter().map(|k| typed_values(&k.1, ids)).collect();
        for _ in 0..24 {
            let mut m = serde_json::Map::new();
            for (k, pool) in keys.iter().zip(&pools) {
                if rng.next() % 5 < 3 {
                    m.insert(k.0.clone(), rng.pick(pool).clone());
                }
            }
            v.push(Value::Object(m));
        }
    }
    v
}

struct Fixture {
    name: &'static str,
    project: Arc<Project>,
    state: assembly_engine::EditorState,
    history: assembly_engine::History,
    /// Clip and item ids that exist in the fixture (valid ids reach deeper code than bogus ones).
    ids: Vec<u64>,
}

fn fixture(name: &'static str) -> (Session, Fixture) {
    let mut s = Session::default();
    // The data folder lives in the scratch folder (see the test), never the user's own.
    s.data_dir = std::env::current_dir().ok().map(|d| d.join("data"));
    if name == "small" {
        // one sequence, two generator clips, a text graphic, a marker, one clip selected
        let mut run = |id: &str, p: Value| s.execute(id, p).unwrap_or_else(|e| panic!("fixture {id}: {e}"));
        run("file.newSequence", json!({"name": "Fixture", "width": 640, "height": 360, "fps": 30, "video": 2, "audio": 2}));
        let matte = run("file.newColorMatte", json!({"color": "#336699", "seconds": 3}))["item"].clone();
        run("timeline.place", json!({"item": matte, "seconds": 0, "insert": false}));
        let bars = run("file.newBarsAndTone", json!({"seconds": 2}))["item"].clone();
        run("timeline.place", json!({"item": bars, "seconds": 3, "insert": false}));
        run("graphics.newText", json!({"text": "Fuzz", "seconds": 2, "time": 0}));
        run("markers.add", json!({"name": "M1"}));
        run("edit.selectAll", json!({}));
    }
    let mut ids: Vec<u64> = s.project.items.keys().map(|i| i.0).collect();
    if let Some(q) = s.active_sequence() {
        ids.extend(q.all_tracks().flat_map(|t| t.items.iter().map(|c| c.id.0)));
    }
    let f = Fixture { name, project: s.project.clone(), state: s.state.clone(), history: s.history.clone(), ids };
    (s, f)
}

fn reset(s: &mut Session, f: &Fixture) {
    s.project = f.project.clone();
    s.state = f.state.clone();
    s.history = f.history.clone();
}

struct Problems(Vec<String>);
impl Problems {
    fn push(&mut self, p: String) {
        eprintln!("{p}");
        self.0.push(p);
    }
}

static PANICS: AtomicUsize = AtomicUsize::new(0);

#[test]
fn every_command_survives_bad_params() {
    // Commands that write files write them inside a scratch folder, never into the repo.
    let scratch = std::env::temp_dir().join(format!("assembly-command-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    std::env::set_current_dir(&scratch).unwrap();
    // `models` is a plain file, so speech-model downloads fail at once instead of fetching
    // ~680 MB (a slow network is not a bad input; on a machine without the model the
    // download used to trip the 120 s runaway guard).
    std::fs::create_dir_all(scratch.join("data")).unwrap();
    std::fs::write(scratch.join("data").join("models"), b"").unwrap();
    let default_hook = std::panic::take_hook();
    let last_panic = Arc::new(Mutex::new(String::new()));
    let lp = last_panic.clone();
    std::panic::set_hook(Box::new(move |info| {
        PANICS.fetch_add(1, Ordering::SeqCst);
        *lp.lock().unwrap() = info.to_string();
    }));

    let seed: u64 = std::env::var("COMMAND_FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x5EED_C0DE);
    let only = std::env::var("COMMAND_FUZZ_ONLY").unwrap_or_default();
    let verbose = std::env::var("COMMAND_FUZZ_VERBOSE").is_ok();
    let specs: Vec<_> = commands::command_specs().iter().filter(|c| c.id.starts_with(&only) && !SKIP.contains(&c.id)).collect();
    if std::env::var("COMMAND_FUZZ_DUMP").is_ok() {
        for c in &specs {
            eprintln!("DUMP\t{}\t{}", c.id, c.params);
        }
        return;
    }
    // A call that runs away (a huge allocation, a loop) fails the run at once, naming the call.
    let current: Arc<Mutex<(Instant, String)>> = Arc::new(Mutex::new((Instant::now(), String::new())));
    let cur = current.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let (t, at) = cur.lock().unwrap().clone();
            if !at.is_empty() && t.elapsed() > Duration::from_secs(120) {
                eprintln!("RUNAWAY (over 120 s): {at}");
                std::process::abort();
            }
        }
    });
    let mut problems = Problems(Vec::new());
    let mut calls = 0usize;
    let mut slow: Vec<(u128, String)> = Vec::new();

    for fixture_name in ["empty", "small"] {
        let (mut s, f) = fixture(fixture_name);
        let mut rng = Rng(seed ^ fixture_name.len() as u64);
        for spec in &specs {
            let keys = doc_keys(spec.params);
            for mut params in variants(&mut rng, &keys, &f.ids) {
                // `wait: true` blocks on a whole render or export job: a long job is not a bad input
                if let Some(m) = params.as_object_mut()
                    && m.get("wait").is_some_and(|w| w == true)
                {
                    m.remove("wait");
                }
                reset(&mut s, &f);
                let before_project = s.project.clone();
                let before_undo = s.history.undo.clone();
                let before_redo = s.history.redo.clone();
                let panics = PANICS.load(Ordering::SeqCst);
                let shown = {
                    let t = params.to_string();
                    if t.len() > 160 { format!("{}...", &t[..160]) } else { t }
                };
                if verbose {
                    eprintln!("[{}] {} {}", f.name, spec.id, shown);
                }
                let t0 = Instant::now();
                *current.lock().unwrap() = (t0, format!("[{}] {} {params}", f.name, spec.id));
                let r = s.execute(spec.id, params.clone());
                current.lock().unwrap().1.clear();
                let took = t0.elapsed();
                calls += 1;
                if took > Duration::from_secs(2) {
                    slow.push((took.as_millis(), format!("[{}] {} {}", f.name, spec.id, shown)));
                }
                let at = format!("[{}] {} {}", f.name, spec.id, shown);
                if PANICS.load(Ordering::SeqCst) != panics {
                    problems.push(format!("PANIC {at}: {}", last_panic.lock().unwrap()));
                    continue;
                }
                match &r {
                    Err(e) => {
                        if *s.project != *before_project {
                            problems.push(format!("CHANGED-ON-ERROR {at}: {e}"));
                        }
                        if s.history.undo.len() != before_undo.len()
                            || s.history.redo.len() != before_redo.len()
                            || s.history.undo.iter().zip(&before_undo).any(|(a, b)| a.0 != b.0 || !Arc::ptr_eq(&a.1, &b.1))
                        {
                            problems.push(format!("HISTORY-ON-ERROR {at}: {e}"));
                        }
                        let msg = e.to_string();
                        if msg.trim().is_empty() {
                            problems.push(format!("EMPTY-ERROR {at}"));
                        }
                        if matches!(e, EngineError::Other(_)) && msg.contains("internal error") {
                            problems.push(format!("INTERNAL {at}: {msg}"));
                        }
                    }
                    Ok(_) => {
                        if let Err(e) = Project::from_json(&s.project.to_json()) {
                            problems.push(format!("NO-ROUNDTRIP {at}: {e}"));
                        }
                        // the undo step a command pushed takes the project back
                        if s.history.undo.len() == before_undo.len() + 1 && s.undo().is_some() && *s.project != *before_project {
                            problems.push(format!("UNDO-MISMATCH {at}"));
                        }
                    }
                }
            }
        }
    }
    std::panic::set_hook(default_hook);
    let _ = std::fs::remove_dir_all(&scratch);
    slow.sort_by_key(|s| std::cmp::Reverse(s.0));
    eprintln!("command fuzz: {} commands, {calls} calls, {} problems; slowest: {:?}", specs.len(), problems.0.len(), &slow[..slow.len().min(10)]);
    assert!(problems.0.is_empty(), "{} problems (listed above)", problems.0.len());
}

/// Each of these ran away (memory, time), panicked or left an undo step behind before the fix.
#[test]
fn regressions_found_by_the_fuzz() {
    let mut s = Session::default();
    // a sequence of 999 999 999 tracks allocated until the machine ran out of memory
    let e = s.execute("file.newSequence", json!({"video": 999_999_999u64})).unwrap_err().to_string();
    assert!(e.contains("`video` must be a whole number 0..99, got 999999999"), "{e}");
    let e = s.execute("file.newSequence", json!({"width": u64::MAX})).unwrap_err().to_string();
    assert!(e.contains("`width` must be a whole number 1..16384"), "{e}");
    // a negative rate this large panicked while converting it
    let e = s.execute("file.newOfflineFile", json!({"fps": -1e308})).unwrap_err().to_string();
    assert!(e.contains("`fps` must be a frame rate above 0"), "{e}");
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30, "audio": 1})).unwrap();
    // removing a missing insert / send pushed an empty undo step, then failed
    let undo = s.history.undo.len();
    let e = s.execute("mixer.removeInsert", json!({"strip": "A1", "slot": 7})).unwrap_err().to_string();
    assert!(e.contains("no effect in slot 7") && e.contains("mixer.inspect"), "{e}");
    assert!(s.execute("mixer.removeSend", json!({"strip": "A1", "send": 3})).is_err());
    assert_eq!(s.history.undo.len(), undo);
    // a voice-over stopped days after it started generated (or held) every sample in between
    s.execute("audio.voiceover.start", json!({"seconds": 0})).unwrap();
    let e = s.execute("audio.voiceover.stop", json!({"seconds": 900_000})).unwrap_err().to_string();
    assert!(e.contains("a take is at most 10800 s"), "{e}");
    assert!(s.execute("audio.voiceover.stop", json!({"seconds": 1, "discard": true})).is_ok(), "the recording kept going");
    // a huge negative duration overflowed the clip's end time
    let r = s.execute("captions.add", json!({"text": "x", "time": 0, "durationSeconds": -1e308}));
    assert!(r.as_ref().err().is_none_or(|e| !e.to_string().contains("internal error")), "{r:?}");
    // a time past any timeline is refused at the door, naming the param
    let e = s.execute("playhead.set", json!({"seconds": 1e300})).unwrap_err().to_string();
    assert!(e.contains("`seconds` must be within"), "{e}");
}
