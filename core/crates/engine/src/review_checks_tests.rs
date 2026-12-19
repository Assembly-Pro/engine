use super::*;
use assembly_project::transcript::Transcript;

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":3,"audio":1})).unwrap();
    s
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("assembly-checks-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn seq(s: &Session) -> ItemId {
    s.state.active_sequence.unwrap()
}

/// A transcript (on a new media item) whose speakers are known names, plus lower-case vocabulary.
fn speakers(s: &mut Session, names: &[&str], words: &str) {
    let words: Vec<Value> = words.split_whitespace().enumerate().map(|(i, w)| json!({"text":w,"start":i,"end":i + 1})).collect();
    let speakers: Vec<Value> = names.iter().map(|n| json!({"name":n})).collect();
    let tr: Transcript = serde_json::from_value(json!({"language":"en","source":"manual","speakers":speakers,"words":words})).unwrap();
    s.edit("t", |p, _| {
        let id = ItemId(p.alloc_id());
        p.transcripts.insert(id, std::sync::Arc::new(tr));
        Ok(())
    })
    .unwrap();
}

fn caption(s: &mut Session, secs: f64, text: &str) -> u64 {
    s.execute("captions.add", json!({"seconds":secs,"text":text,"durationSeconds":2})).unwrap()["caption"].as_u64().unwrap()
}

fn graphic(s: &mut Session, secs: f64, text: &str) -> u64 {
    let t = (secs * TICKS_PER_SECOND as f64) as i64;
    let r = s.execute("graphics.newText", json!({"text":text,"time":t,"newClip":true,"seconds":4})).unwrap();
    r["item"].as_u64().unwrap()
}

/// A still clip at `secs` showing `path`: a new graphic clip whose source item becomes the picture file.
fn still(s: &mut Session, secs: f64, path: &Path) -> u64 {
    let item = graphic(s, secs, "placeholder");
    let path = path.to_string_lossy().into_owned();
    let seq = seq(s);
    s.edit("still", |p, _| {
        p.podcast_graphics.remove(&ItemId(item));
        let it = p.items.get_mut(&ItemId(item)).unwrap();
        let ItemKind::Media(m) = &mut it.kind else { panic!("graphic source is not media") };
        m.media = MediaRef::File { path };
        m.info.kind = MediaKind::Still;
        let q = p.sequence_mut(seq).unwrap();
        for t in &mut q.video_tracks {
            for i in t.items.iter_mut().filter(|i| i.item == ItemId(item)) {
                i.name = "photo.jpg".into();
            }
        }
        Ok(())
    })
    .unwrap();
    item
}

fn flags(s: &Session) -> Vec<ReviewFlag> {
    s.active_sequence().unwrap().flags.clone()
}

#[test]
fn near_misses_and_sounds() {
    assert!(near_miss("Nortwind", "Northwind"), "sounds like the start of the show name");
    assert!(near_miss("Riviera", "Rivera"));
    assert!(near_miss("Harlowe", "Harlow"));
    assert!(!near_miss("Robert", "Rivera"));
    assert!(!near_miss("Houston", "Northwind"));
    assert!(!near_miss("Rivera", "Rivera"), "the same name is not a miss");
    assert!(!near_miss("Bobs", "Bob"), "known names under 4 letters are not matched");
    assert_eq!(distance("abcd", "abdc"), 1);
}

#[test]
fn quantities_skip_years_and_small_numbers() {
    assert_eq!(quantities("2,000,000+ barrels a day"), vec!["2,000,000+"]);
    assert_eq!(quantities("about $40 a barrel"), vec!["$40"]);
    assert_eq!(quantities("up 23% since"), vec!["23%"]);
    assert_eq!(quantities("3 million homes"), vec!["3"]);
    assert!(quantities("WTI minus Brent, 1987-2025").is_empty());
    assert!(quantities("Top 5 refineries").is_empty());
    assert!(quantities("Ep12 v2").is_empty());
    assert_eq!(quantities("4,000"), vec!["4,000"]);
}

#[test]
fn name_check_flags_a_near_miss_of_a_speaker_and_the_show() {
    let mut s = session();
    speakers(&mut s, &["Bob Hale", "Robert Rivera"], "welcome to the show we talk about refineries");
    let dir = tmp("show");
    let proj = dir.join("Ep.assembly");
    s.path = Some(proj.to_string_lossy().into_owned());
    std::fs::write(format!("{}{}", proj.to_string_lossy(), crate::workflow::show_library::SIDECAR), r#"{"show":"northwind"}"#).unwrap();
    let c = caption(&mut s, 1.0, "Robert, welcome to Nortwind Podcast.");
    caption(&mut s, 4.0, "I'm Robert Rivera and these are Refineries.");
    graphic(&mut s, 6.0, "Robert Riviera");
    let id = seq(&s);
    run_with(&mut s, id, None).unwrap();
    let f = flags(&s);
    let names: Vec<_> = f.iter().filter(|f| f.kind == "Name").collect();
    assert_eq!(names.len(), 2, "{names:#?}");
    let inphi = names.iter().find(|f| f.facts["found"] == "Nortwind").unwrap();
    assert_eq!((inphi.facts["expected"].as_str(), inphi.on.as_ref().map(target_key)), ("Northwind", Some(format!("caption:{c}"))));
    assert_eq!(
        inphi.reason,
        "\u{201c}Nortwind\u{201d} is close to \u{201c}Northwind\u{201d}, the show name in the project\u{2019}s show setting. Check the spelling."
    );
    let rap = names.iter().find(|f| f.facts["found"] == "Riviera").unwrap();
    assert_eq!(rap.facts["source"], "speaker name in the transcript");
    assert!(rap.check.contains("Robert Riviera"));
    let _ = std::fs::remove_dir_all(dir);
}

fn wikimedia(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir.join("images")).unwrap();
    std::fs::write(
        dir.join("sources.json"),
        json!({"assets":[
            {"path":"images/refinery.jpg","provider":"Wikimedia Commons (API search)","title":"File:Valero Refinery.jpg",
             "source_page":"https://commons.wikimedia.org/wiki/File:Valero_Refinery.jpg","usage":""},
            {"path":"images/credited.jpg","provider":"Wikimedia Commons (API search)","source_page":"https://commons.wikimedia.org/x"},
            {"path":"images/cc0.jpg","provider":"Poly Haven","license":"CC0 1.0","source_page":"https://polyhaven.com/a/x"},
            {"path":"maps/gulf.jpg","provider":"Esri World Imagery","attribution":"Source: Esri, Maxar","usage":"internal test only"}
        ]})
        .to_string(),
    )
    .unwrap();
    dir.join("images")
}

#[test]
fn image_check_wants_a_credit_on_screen_and_reads_usage_limits() {
    let mut s = session();
    let dir = tmp("img");
    let images = wikimedia(&dir);
    still(&mut s, 1.0, &images.join("refinery.jpg"));
    still(&mut s, 10.0, &images.join("credited.jpg"));
    graphic(&mut s, 10.0, "Photo: Wikimedia Commons / J. Doe");
    still(&mut s, 20.0, &images.join("cc0.jpg"));
    still(&mut s, 30.0, &dir.join("maps/gulf.jpg"));
    graphic(&mut s, 30.0, "Source: Esri, Maxar");
    still(&mut s, 40.0, &dir.join("elsewhere/wikimedia-bridge.jpg"));
    let id = seq(&s);
    run_with(&mut s, id, None).unwrap();
    let imgs: Vec<ReviewFlag> = flags(&s).into_iter().filter(|f| f.kind == "Image").collect();
    let files: Vec<&str> = imgs.iter().map(|f| f.facts["file"].as_str()).collect();
    assert_eq!(files, vec!["refinery.jpg", "gulf.jpg", "wikimedia-bridge.jpg"], "credited and CC0 pictures pass");
    assert_eq!(imgs[0].reason, "Wikimedia Commons (API search) image with no credit on screen. No license is recorded for it, so it may need one.");
    assert_eq!(imgs[0].check, "photo.jpg: Valero Refinery.jpg");
    assert_eq!((imgs[1].facts["credit"].as_str(), imgs[1].reason.as_str()), ("shown", "Its source record says \u{201c}internal test only\u{201d}."));
    assert_eq!(imgs[2].facts["provider"], "Wikimedia Commons", "no record: the file name names the site");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn number_check_wants_a_source_that_is_not_just_the_picture_credit() {
    let mut s = session();
    let dir = tmp("num");
    wikimedia(&dir);
    graphic(&mut s, 1.0, "2,000,000+ barrels a day");
    graphic(&mut s, 10.0, "Prices up 23%");
    graphic(&mut s, 10.0, "Source: U.S. Energy Information Administration");
    graphic(&mut s, 20.0, "Founded 1987, 12 sites");
    // A map: its only "source" line credits the map picture, so the number is still unsourced.
    still(&mut s, 30.0, &dir.join("maps/gulf.jpg"));
    graphic(&mut s, 30.0, "Source: Esri, Maxar");
    graphic(&mut s, 30.0, "$40 a barrel");
    let id = seq(&s);
    run_with(&mut s, id, None).unwrap();
    let nums: Vec<ReviewFlag> = flags(&s).into_iter().filter(|f| f.kind == "Number").collect();
    let found: Vec<&str> = nums.iter().map(|f| f.facts["numbers"].as_str()).collect();
    assert_eq!(found, vec!["2,000,000+", "$40"]);
    assert_eq!(nums[0].reason, "No published source is attached to this number.");
    assert!(nums[0].check.ends_with("\u{201c}2,000,000+ barrels a day\u{201d}"), "{}", nums[0].check);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rerun_dedupes_keeps_user_marks_and_clears_fixed_findings() {
    let mut s = session();
    speakers(&mut s, &["Robert Rivera"], "hello there");
    caption(&mut s, 1.0, "Thanks, Riviera.");
    graphic(&mut s, 3.0, "2,000,000+ barrels");
    s.execute("review.flags.add", json!({"at":0.5,"kind":"Claim","check":"By hand"})).unwrap();
    let seq = seq(&s);
    let first = run_with(&mut s, seq, None).unwrap();
    assert_eq!((first["found"].as_u64(), first["deterministic"]["added"].as_u64()), (Some(2), Some(2)));
    assert_eq!(flags(&s).len(), 3);
    let again = run_with(&mut s, seq, None).unwrap();
    assert_eq!((again["deterministic"]["added"].as_u64(), again["deterministic"]["updated"].as_u64()), (Some(0), Some(0)), "no duplicates");
    assert_eq!(flags(&s).len(), 3);

    // The user marks the name flag "Fine as is"; it stays as they left it, even after the text changes.
    let name = flags(&s).into_iter().find(|f| f.kind == "Name").unwrap();
    s.execute("review.flags.set", json!({"id":name.id,"state":"ok"})).unwrap();
    s.edit("reword", |p, _| {
        let q = p.sequence_mut(seq).unwrap();
        q.caption_tracks[0].captions[0].text = "Thanks, Riviera!".into();
        Ok(())
    })
    .unwrap();
    let third = run_with(&mut s, seq, None).unwrap();
    assert_eq!(third["deterministic"]["keptUserMarked"].as_u64(), Some(1));
    let kept = flags(&s).into_iter().find(|f| f.id == name.id).unwrap();
    assert_eq!((kept.state, kept.check.as_str()), (FlagState::Ok, name.check.as_str()));

    // The number gets a source on screen: its open flag goes; the hand-added flag stays.
    graphic(&mut s, 3.0, "Source: EIA");
    let fourth = run_with(&mut s, seq, None).unwrap();
    assert_eq!(fourth["deterministic"]["removed"].as_u64(), Some(1));
    let left: Vec<String> = flags(&s).iter().map(|f| f.kind.clone()).collect();
    assert_eq!(left, vec!["Claim", "Name"]);
    // One undo step per run.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(flags(&s).len(), 3);
}

#[test]
fn review_start_runs_once_per_version_and_records_the_no_key_path() {
    let _turn = AI_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY-free: the key may be set in the environment of whoever runs the tests; this test only checks the
    // record when it is absent.
    if std::env::var("ANTHROPIC_API_KEY").is_ok_and(|k| !k.trim().is_empty()) {
        return;
    }
    let mut s = session();
    speakers(&mut s, &["Robert Rivera"], "hello there");
    caption(&mut s, 1.0, "Thanks, Riviera.");
    let seq = seq(&s);
    assert!(needs_run(&s, seq));
    let st = s.execute("review.start", json!({})).unwrap();
    assert_eq!(st["checks"]["ran"], true);
    assert_eq!(flags(&s).len(), 1);
    let rec = last_run(&s, seq).unwrap();
    assert_eq!((rec["ai"].as_str(), rec["aiNote"].as_str(), rec["version"].as_u64()), (Some("skipped"), Some("no AI key"), Some(1)));
    assert!(!needs_run(&s, seq));
    s.execute("review.cancel", json!({})).unwrap();
    assert_eq!(s.execute("review.start", json!({})).unwrap()["checks"]["ran"], false, "same version: not again");
    // A new version number: runs again.
    s.edit("v2", |p, _| {
        let it = p.items.get_mut(&seq).unwrap();
        it.metadata.insert("appa.edit".into(), "Ep".into());
        it.metadata.insert("appa.version".into(), "2".into());
        Ok(())
    })
    .unwrap();
    assert!(needs_run(&s, seq));
    let state = s.execute("review.checks.state", json!({})).unwrap();
    assert_eq!((state["needsRun"].as_bool(), state["aiPending"].as_bool()), (Some(true), Some(false)));
    let r = s.execute("review.checks.run", json!({})).unwrap();
    assert_eq!((r["ai"].as_str(), r["version"].as_u64()), (Some("skipped"), Some(2)));
    assert_eq!(s.execute("review.checks.poll", json!({})).unwrap()["applied"], json!([]));
}

struct Fake(std::result::Result<Value, String>, std::sync::Mutex<Vec<Value>>);
impl ReviewAi for Fake {
    fn ask(&self, request: &Value) -> std::result::Result<Value, String> {
        self.1.lock().unwrap().push(request.clone());
        self.0.clone()
    }
}

#[test]
fn ai_pass_keeps_only_verbatim_answers_and_renders_them_from_templates() {
    let mut s = session();
    let c = caption(&mut s, 1.0, "Valero owns the biggest refinery in Texas.");
    let seq = seq(&s);
    let answer = json!({"claims":[
        {"caption":c,"entity":"Valero","quote":"Valero owns the biggest refinery in Texas."},
        {"caption":c,"entity":"Exxon","quote":"Exxon owns it"},
        {"caption":999,"entity":"Valero","quote":"Valero"}
    ],"cuts":[{"cut":42}]});
    let fake = Fake(Ok(answer), Default::default());
    let r = run_with(&mut s, seq, Some(&fake)).unwrap();
    assert_eq!(r["ai"], "done");
    let sent = fake.1.lock().unwrap()[0].clone();
    assert!(sent["prompt"].as_str().unwrap().contains("biggest refinery"), "the captions go with the one request");
    let claims: Vec<ReviewFlag> = flags(&s).into_iter().filter(|f| f.kind == "Claim").collect();
    assert_eq!(claims.len(), 1, "made-up quotes, unknown captions and unknown cuts are dropped");
    assert_eq!(claims[0].reason, "This names Valero. Check the claim against a source: \u{201c}Valero owns the biggest refinery in Texas.\u{201d}");
    assert_eq!(last_run(&s, seq).unwrap()["aiFound"], 1);

    // A failed pass keeps the earlier AI flags and says it failed.
    let broken = Fake(Err("the AI answered 500".into()), Default::default());
    let r = run_with(&mut s, seq, Some(&broken)).unwrap();
    assert_eq!(r["ai"], "failed");
    assert_eq!(flags(&s).iter().filter(|f| f.kind == "Claim").count(), 1);
    assert_eq!(last_run(&s, seq).unwrap()["aiNote"], "the AI answered 500");
}

/// The AI pass's answers wait in one list for the whole process: the tests that start or poll it take turns.
static AI_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The app's connection (a signed-in Claude Code / Codex, not an API key): one request, through `ask`.
static ASKED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn connected_ask(_: &crate::autosave::Preferences, prompt: &str) -> std::result::Result<String, String> {
    ASKED.lock().unwrap().push(prompt.to_string());
    let id = prompt.split("\"id\":").nth(1).and_then(|t| t.split(',').next()).and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0);
    Ok(format!(
        "```json\n{{\"claims\":[{{\"caption\":{id},\"entity\":\"Valero\",\"quote\":\"Valero owns the biggest refinery in Texas.\"}}],\"cuts\":[]}}\n```"
    ))
}

#[test]
fn the_ai_pass_uses_the_apps_connection_without_an_api_key() {
    let _turn = AI_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if std::env::var("ANTHROPIC_API_KEY").is_ok_and(|k| !k.trim().is_empty()) {
        return;
    }
    let mut s = session();
    caption(&mut s, 1.0, "Valero owns the biggest refinery in Texas.");
    let seq = seq(&s);
    // Not set up: no request.
    s.checks_ai = Some(ChecksAi { ready: |_| Err("Settings > AI".into()), ask: connected_ask });
    assert_eq!(s.execute("review.checks.run", json!({})).unwrap()["ai"], "skipped");
    assert!(ASKED.lock().unwrap().is_empty());
    // Signed in: one request with the checks' prompt, and its flags land on poll.
    s.checks_ai = Some(ChecksAi { ready: |_| Ok(()), ask: connected_ask });
    assert_eq!(s.execute("review.checks.run", json!({})).unwrap()["ai"], "running");
    let mut applied = Value::Null;
    for _ in 0..200 {
        applied = s.execute("review.checks.poll", json!({})).unwrap();
        if !pending_for(seq) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(ASKED.lock().unwrap().len(), 1, "one request per run: {applied}");
    assert!(ASKED.lock().unwrap()[0].contains("biggest refinery"));
    assert_eq!(flags(&s).iter().filter(|f| f.kind == "Claim").count(), 1, "{applied}");
    assert_eq!(seq, s.state.active_sequence.unwrap());
}

#[test]
fn json_replies_in_fences_parse() {
    assert_eq!(parse_json_reply("```json\n{\"claims\":[]}\n```").unwrap(), json!({"claims":[]}));
    assert!(parse_json_reply("no").is_err());
}

/// Measurement on a real project: `REVIEW_CHECKS_PROJECT=<copy.assembly> REVIEW_CHECKS_SEQ=<id> cargo test -p
/// assembly-engine measure_on_a_project -- --ignored --nocapture`. Prints every finding and the cut candidates.
#[test]
#[ignore]
fn measure_on_a_project() {
    let Ok(path) = std::env::var("REVIEW_CHECKS_PROJECT") else { return };
    let mut s = Session::default();
    s.execute("file.open", json!({"path": path})).unwrap();
    if let Some(id) = std::env::var("REVIEW_CHECKS_SEQ").ok().and_then(|v| v.parse().ok()) {
        s.state.active_sequence = Some(ItemId(id));
    }
    let seq = seq(&s);
    let t0 = std::time::Instant::now();
    for f in deterministic(&s, seq) {
        println!("{} {:<6} {} | {}", clock(f.at), f.kind, f.check, reason(&f.facts));
    }
    println!("deterministic in {:?}", t0.elapsed());
    let q = s.project.sequence(seq).unwrap();
    for c in cut_candidates(&s, q) {
        println!("CUT {} {:?}", clock(c.at), c.removed);
    }
}

#[test]
fn quantities_survive_text_that_grows_when_lowercased() {
    // Turkish capital dotted I lowercases to two characters: this used to slice past the end and panic.
    assert_eq!(quantities("5% \u{130}\u{130}\u{130}"), vec!["5%"]);
    assert_eq!(quantities("\u{130}\u{130} 12,000 \u{130}\u{130}\u{130}\u{130}"), vec!["12,000"]);
    assert_eq!(quantities("40 PERCENT \u{130}"), vec!["40 PERCENT"]);
    assert_eq!(quantities("3 Million \u{130}\u{130}"), vec!["3"]);
    let mut s = session();
    graphic(&mut s, 1.0, "5% \u{130}\u{130}\u{130}");
    assert!(s.execute("review.checks.run", json!({"ai": false})).is_ok(), "the checks run on such a graphic");
}

#[test]
fn the_api_key_is_used_only_when_the_api_key_option_is_chosen() {
    let _turn = AI_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = session();
    caption(&mut s, 1.0, "Valero owns the biggest refinery in Texas.");
    s.prefs.ai.anthropic_api_key = "sk-test-not-used".into();
    for provider in ["claude", "codex"] {
        s.prefs.ai.provider = provider.into();
        assert!(api_key(&s).is_none(), "{provider}: the key is not spent");
        assert_eq!(s.execute("review.checks.run", json!({})).unwrap()["ai"], "skipped", "{provider}");
    }
    s.prefs.ai.provider = "api".into();
    assert!(api_key(&s).is_some());
}
