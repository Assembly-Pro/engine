use super::*;

/// Words of `text` from `at` seconds, 0.3 s each, 0.45 s after a sentence.
fn say(text: &str, at: f64) -> Vec<W> {
    let mut t = at;
    let mut out = Vec::new();
    for w in text.split_whitespace() {
        out.push(W { text: w.into(), s: t, e: t + 0.25, sp: None });
        t += if w.ends_with(['.', '?', '!']) { 0.45 } else { 0.3 };
    }
    out
}

fn kept_text(pl: &Plan, ls: &[Vec<Line>]) -> Vec<String> {
    pl.keep.iter().map(|&(c, i)| ls[c][i].text.clone()).collect()
}

#[test]
fn lead_ins_join_their_line_and_fragments_fall_away() {
    let mut w = say("Alright. So today we are building a small shelf.", 0.0);
    w.extend(say("Hi.", 10.0));
    let (l, frags) = lines(&w);
    assert_eq!(l.len(), 1, "{l:?}");
    assert!(l[0].text.starts_with("Alright. So today"), "{}", l[0].text);
    assert!(l[0].complete);
    assert_eq!(frags.len(), 1, "a lone 'Hi.' after a pause is a fragment: {frags:?}");
}

#[test]
fn best_take_of_each_passage_in_story_order_ending_on_the_closing() {
    let clips = vec![
        say("Today we are building a small shelf from one board of", 0.0), // cut off
        say("Today we are building a small shelf from one board of pine wood.", 0.0),
        say("That wraps up the shelf build, let me know what you think.", 0.0), // the closing, said early
        say("First we measure the board twice and mark the cut lines.", 0.0),
        say("Then we sand every edge until it feels smooth to the touch.", 0.0),
    ];
    let (pl, ls) = plan(&clips, true, true, None);
    let k = kept_text(&pl, &ls);
    assert_eq!(k.len(), 4, "{k:?}");
    assert!(k[0].starts_with("Today") && k[0].ends_with("pine wood."), "the complete take opens: {k:?}");
    assert!(k[1].starts_with("First") && k[2].starts_with("Then"), "{k:?}");
    assert!(k[3].starts_with("That wraps up"), "the closing ends the cut: {k:?}");
    assert_eq!(pl.takes.get(&1), Some(&(2, 2)));
    assert!(pl.dropped.iter().any(|d| d.0 == 0 && matches!(d.2, Why::Retake { of: 1, cut_off: true, .. })), "{:?}", pl.dropped);
    // source order keeps the clips where they were shot
    let (pl, ls) = plan(&clips, true, false, None);
    assert!(kept_text(&pl, &ls)[1].starts_with("That wraps up"));
}

#[test]
fn a_restart_inside_one_clip_keeps_the_later_whole_line() {
    let clips = vec![say("So the first thing we check is the glue. So the first thing we check is the glue on every joint.", 0.0)];
    let (pl, ls) = plan(&clips, true, true, None);
    let k = kept_text(&pl, &ls);
    assert_eq!(k, ["So the first thing we check is the glue on every joint."], "{:?}", pl.dropped);
    // keep: all leaves both takes in
    let (pl, ls) = plan(&clips, false, true, None);
    assert_eq!(kept_text(&pl, &ls).len(), 2);
}

#[test]
fn different_steps_of_a_process_are_not_retakes() {
    let clips = vec![
        say("First we rinse the beans in cold water until it runs clear.", 0.0),
        say("Now we rinse the pot and set it on the stove over high heat.", 0.0),
        say("Next we add the onion and the garlic to the hot oil in the pot.", 0.0),
    ];
    let (pl, _) = plan(&clips, true, true, None);
    assert_eq!(pl.keep.len(), 3, "{:?}", pl.dropped);
}

#[test]
fn target_drops_middle_lines_and_keeps_the_ends() {
    let clips = vec![
        say("Today we are building a small shelf from pine. We start with the board. It is a nice board. We measure it twice and mark it.", 0.0),
        say("Then we sand every edge smooth. Sanding takes a while. That wraps up the shelf, thanks for watching.", 0.0),
    ];
    let (all, ls) = plan(&clips, true, true, None);
    let (pl, _) = plan(&clips, true, true, Some(8.0));
    assert!(pl.keep.len() < all.keep.len(), "{:?}", pl.keep);
    assert_eq!(pl.keep.first(), all.keep.first());
    assert_eq!(pl.keep.last(), all.keep.last());
    assert!(pl.keep.iter().any(|k| k.0 == 0) && pl.keep.iter().any(|k| k.0 == 1), "each clip keeps a line");
    let est_total: f64 = pl.keep.iter().map(|&(c, i)| est(&ls[c][i], &clips[c])).sum();
    assert!(est_total <= 8.0 || pl.keep.len() == 3, "{est_total}");
    assert!(pl.dropped.iter().any(|d| d.2 == Why::Target));
}

#[test]
fn command_builds_a_filled_vertical_cut_and_lists_broll() {
    let dir = crate::media_test_util::tmp_dir("rough-cut");
    let tdir = dir.join("transcripts");
    std::fs::create_dir_all(&tdir).unwrap();
    let mut paths = Vec::new();
    for (name, text) in [("take1", "We open at nine every day of"), ("take2", "We open at nine every day of the week."), ("shelf", "")] {
        let movie = dir.join(format!("{name}.mov"));
        crate::media_test_util::make_movie(&movie, assembly_media::DemoScene::OceanSunset, 64, 36, 72);
        paths.push(movie.to_string_lossy().into_owned());
        let w: Vec<Value> = say(text, 0.1).iter().map(|w| json!({"word": w.text, "start": w.s, "end": w.e})).collect();
        if !w.is_empty() {
            std::fs::write(tdir.join(format!("{name}.json")), json!({"words": w}).to_string()).unwrap();
        }
    }
    let mut s = Session::default();
    let r = s.execute("footage.roughCut", json!({"paths": paths, "transcripts": tdir.to_string_lossy(), "aspect": "9:16"})).unwrap();
    let segs = r["segments"].as_array().unwrap();
    assert_eq!(segs.len(), 1, "{r}");
    let seg = segs[0].as_str().unwrap();
    assert!(seg.contains("take2.mov") && seg.contains("take 2/2") && seg.contains("\"We open at nine"), "{seg}");
    assert!(r["dropped"][0].as_str().unwrap().contains("take 1/2 of #1, cut off"), "{r}");
    assert_eq!(r["broll"][0]["hint"], "no speech", "{r}");
    let q = s.active_sequence().unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1080, 1920));
    let c = &q.video_tracks[0].items[0];
    assert!(format!("{:?}", c.effects).contains("5333.3"), "filled 9:16 from 64x36 = 5333%");
    assert!(r["next"].as_str().unwrap().contains("applyEditList"), "{r}");
    // the cut round-trips through the edit list
    let list = s.execute("sequence.editList", json!({})).unwrap();
    let back = s.execute("sequence.applyEditList", json!({"list": list})).unwrap();
    assert_eq!(back["added"], 0, "{back}");
    // swap the take: the same row with the other item keeps the clip and takes the item's name
    let take1 = s.project.items.values().find(|i| i.name == "take1.mov").map(|i| i.id.0).unwrap();
    let mut list = list;
    list["tracks"]["V1"][0][2] = json!(take1);
    s.execute("sequence.applyEditList", json!({"list": list})).unwrap();
    let c = &s.active_sequence().unwrap().video_tracks[0].items[0];
    assert_eq!((c.item.0, c.name.as_str()), (take1, "take1.mov"));
}

#[test]
fn command_needs_input() {
    let mut s = Session::default();
    assert!(s.execute("footage.roughCut", json!({})).is_err());
    assert!(s.execute("footage.roughCut", json!({"items": [1], "keep": "some"})).is_err());
    assert!(s.execute("footage.roughCut", json!({"items": [1], "bogus": 1})).is_err());
}
