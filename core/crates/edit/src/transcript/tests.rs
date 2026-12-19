//! Deterministic tests of the transcript → sequence mapping and the text-based edits, on the
//! hand-made interview transcript (`tests/fixtures/interview.transcript.json`, 10 s, two speakers,
//! a 2 s pause after "show.", fillers "Um," and "uh", phrase "you know.").

use super::*;
use assembly_project::{Label, MulticamSel, Project, SequenceSettings, TrackItem};
use assembly_time::FrameRate;

const R: FrameRate = FrameRate { num: 25, den: 1 };
const MEDIA: ItemId = ItemId(1);

fn s(x: f64) -> Tick {
    Tick((x * TICKS_PER_SECOND as f64).round() as i64)
}

fn fixture() -> Transcript {
    let mut t: Transcript = serde_json::from_str(include_str!("../../tests/fixtures/interview.transcript.json")).unwrap();
    t.normalize();
    t.check().unwrap();
    t
}

fn transcripts() -> Transcripts {
    let mut m = Transcripts::new();
    m.insert(MEDIA, Arc::new(fixture()));
    m
}

fn seq() -> Sequence {
    let mut p = Project::new("t");
    let id = p.new_sequence("s", SequenceSettings { frame_rate: R, ..Default::default() }, 1, 2, None);
    p.sequence(id).unwrap().clone()
}

fn clip(id: u64, start: f64, dur: f64, src_in: f64) -> TrackItem {
    TrackItem {
        id: ClipId(id),
        item: MEDIA,
        name: "interview".into(),
        label: Label::Iris,
        start: s(start),
        duration: s(dur),
        source_in: s(src_in),
        speed: 1.0,
        reverse: false,
        maintain_pitch: false,
        enabled: true,
        link: None,
        group: None,
        effects: vec![],
        markers: vec![],
        gain_db: 0.0,
        frame_hold: None,
        scale_to_frame: false,
        essential: None,
        multicam: None,
        time_interpolation: Default::default(),
        hold_filters: false,
        remap_carry: Tick::ZERO,
        field_options: None,
        source_channels: Vec::new(),
        graphic: None,
    }
}

fn texts(w: &[SeqWord]) -> Vec<&str> {
    w.iter().map(|w| w.text.as_str()).collect()
}

fn media_dur(_: ItemId) -> Option<Tick> {
    Some(s(10.0))
}

fn whole() -> Sequence {
    let mut q = seq();
    q.audio_tracks[0].items.push(clip(100, 0.0, 10.0, 0.0));
    q
}

#[test]
fn words_map_through_the_clip() {
    let mut q = seq();
    // media 3.5 s – 6.5 s at timeline 2 s
    q.audio_tracks[0].items.push(clip(100, 2.0, 3.0, 3.5));
    let w = sequence_words(&q, &transcripts());
    assert_eq!(texts(&w), ["Um,", "today", "we", "talk", "about", "rivers."]);
    assert_eq!(w[0].start, s(2.2));
    assert_eq!(w[0].end, s(2.5));
    assert_eq!(w[5].end, s(4.4));
    assert!(w.iter().all(|x| x.clip == ClipId(100) && x.item == MEDIA && x.track == 0));
    assert_eq!(w[0].index, 4);
    assert_eq!(w[0].speaker.as_deref(), Some("Speaker 1"));
}

#[test]
fn a_cut_word_is_kept_by_its_midpoint_and_clamped() {
    let mut q = seq();
    // cut inside "show." (1.20–1.70, midpoint 1.45): the clip starts at media 1.4
    q.audio_tracks[0].items.push(clip(100, 0.0, 1.0, 1.4));
    let w = sequence_words(&q, &transcripts());
    assert_eq!(texts(&w), ["show."]);
    assert_eq!(w[0].start, Tick::ZERO);
    assert_eq!(w[0].end, s(0.3));
}

#[test]
fn speed_scales_word_times() {
    let mut q = seq();
    let mut c = clip(100, 0.0, 5.0, 0.0);
    c.speed = 2.0;
    q.audio_tracks[0].items.push(c);
    let w = sequence_words(&q, &transcripts());
    assert_eq!(w.len(), 20);
    assert_eq!((w[3].start, w[3].end), (s(0.6), s(0.85)));
}

#[test]
fn duplicate_tracks_read_once_and_disabled_or_reversed_clips_are_silent() {
    let mut q = whole();
    q.audio_tracks[1].items.push(clip(101, 0.0, 10.0, 0.0));
    let w = sequence_words(&q, &transcripts());
    assert_eq!(w.len(), 20);
    assert!(w.iter().all(|x| x.track == 0));
    q.audio_tracks[0].items[0].enabled = false;
    let w = sequence_words(&q, &transcripts());
    assert_eq!(w.len(), 20);
    assert!(w.iter().all(|x| x.track == 1));
    q.audio_tracks[1].items[0].reverse = true;
    assert!(sequence_words(&q, &transcripts()).is_empty());
}

#[test]
fn two_clips_of_the_same_media_repeat_words_in_edit_order() {
    let mut q = seq();
    // "rivers." twice: media 5.3–5.9 at 0 s and again at 1 s
    q.audio_tracks[0].items.push(clip(100, 0.0, 1.0, 5.2));
    q.audio_tracks[0].items.push(clip(101, 1.0, 1.0, 5.2));
    let w = sequence_words(&q, &transcripts());
    assert_eq!(texts(&w), ["rivers.", "rivers."]);
    assert_eq!(w[1].start, s(1.1));
    assert_eq!(w[1].clip, ClipId(101));
}

#[test]
fn search_word_at_and_paragraphs() {
    let w = sequence_words(&whole(), &transcripts());
    assert_eq!(search(&w, "rivers"), vec![9..10, 17..18]);
    assert_eq!(search(&w, "YOU kn"), vec![18..20]);
    assert_eq!(search(&w, "talk about"), vec![7..9]);
    assert!(search(&w, "  ").is_empty());
    assert_eq!(word_at(&w, s(4.2)), Some(5));
    assert_eq!(word_at(&w, s(2.5)), None); // in the pause
    assert_eq!(word_at(&w, s(0.1)), None);
    // pause ≥ 1.5 s after "show.", speaker change before "Thanks"
    assert_eq!(paragraphs(&w, s(1.5)), vec![0..4, 4..10, 10..20]);
}

#[test]
fn word_ranges_snap_outward() {
    let w = sequence_words(&whole(), &transcripts());
    // "Welcome to the show." 0.50–1.70 → frames 12..43 (0.48–1.72)
    let r = word_range(&w, 3, 0, R).unwrap();
    assert_eq!((r.start, r.end()), (s(0.48), s(1.72)));
    let m = media_word_range(&fixture(), 4, 9, R).unwrap();
    assert_eq!((m.start, m.end()), (s(3.68), s(5.92)));
    assert!(word_range(&w, 0, 99, R).is_none());
}

#[test]
fn extract_text_closes_the_gap() {
    let mut q = whole();
    let w = sequence_words(&q, &transcripts());
    let r = word_range(&w, 0, 3, R).unwrap();
    let mut next = 1000;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    let tracks: Vec<TrackId> = q.all_tracks().map(|t| t.id).collect();
    crate::extract(&mut q, &tracks, r, &mut ctx);
    q.check().unwrap();
    let w2 = sequence_words(&q, &transcripts());
    assert_eq!(w2.len(), 16);
    assert_eq!(w2[0].text, "Um,");
    assert_eq!(w2[0].start, s(3.70) - r.duration);
}

#[test]
fn pauses_are_found_and_removed_in_one_pass() {
    let mut q = whole();
    let w = sequence_words(&q, &transcripts());
    // only the 2 s pause after "show." is ≥ 1 s; 0.1 s is kept on each side
    let p = find_pauses(&w, s(1.0), s(0.1), R);
    assert_eq!(p.len(), 1);
    assert_eq!((p[0].start, p[0].end()), (s(1.80), s(3.60)));
    // 0.4 s threshold also finds 5.90→6.40 and 7.60→8.00
    let p2 = find_pauses(&w, s(0.4), s(0.1), R);
    assert_eq!(p2.len(), 3);
    let mut next = 1000;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    let removed = ripple_delete_ranges(&mut q, p2.clone(), &mut ctx);
    q.check().unwrap();
    assert_eq!(removed, p2.iter().map(|r| r.duration).fold(Tick::ZERO, |a, b| a + b));
    let w2 = sequence_words(&q, &transcripts());
    assert_eq!(texts(&w2), texts(&w));
    // the long pause is now 0.2 s
    assert_eq!(w2[4].start - w2[3].end, s(0.2));
    assert_eq!(w2.last().unwrap().end, s(10.0) - removed);
    assert!(find_pauses(&w2, s(0.4), s(0.1), R).is_empty());
}

#[test]
fn fillers_are_found_with_phrases_and_removed() {
    let mut q = whole();
    let w = sequence_words(&q, &transcripts());
    let defaults: Vec<String> = DEFAULT_FILLERS.iter().map(|x| x.to_string()).collect();
    let hits = find_fillers(&w, &defaults);
    assert_eq!(hits, vec![4..5, 15..16]);
    let mut more = defaults.clone();
    more.push("You know".into());
    more.push("you".into());
    assert_eq!(find_fillers(&w, &more), vec![4..5, 15..16, 18..20]);
    let ranges = filler_ranges(&w, &hits, R);
    // "Um," 3.70–4.00 → nearest frames 3.68–4.00; "uh" 8.20–8.50 → 8.20–8.48
    assert_eq!(ranges.iter().map(|r| (r.start, r.end())).collect::<Vec<_>>(), vec![(s(3.68), s(4.00)), (s(8.20), s(8.48))]);
    let mut next = 1000;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    ripple_delete_ranges(&mut q, ranges, &mut ctx);
    q.check().unwrap();
    let w2 = sequence_words(&q, &transcripts());
    assert_eq!(w2.len(), 18);
    assert!(find_fillers(&w2, &defaults).is_empty());
    assert_eq!(q.audio_tracks[0].items.len(), 3);
}

#[test]
fn merge_ranges_joins_overlaps() {
    let r = |a: f64, b: f64| TimeRange::from_bounds(s(a), s(b));
    let m = merge_ranges(vec![r(5.0, 6.0), r(1.0, 2.0), r(1.5, 3.0), r(3.0, 4.0)]);
    assert_eq!(m, vec![r(1.0, 4.0), r(5.0, 6.0)]);
}

fn check_blocks(b: &[CaptionBlock], rules: &CaptionRules) {
    for (i, x) in b.iter().enumerate() {
        assert!(x.end > x.start, "{x:?}");
        assert_eq!(R.snap(x.start), x.start);
        assert_eq!(R.snap(x.end), x.end);
        let lines: Vec<&str> = x.text.lines().collect();
        assert!(lines.len() <= rules.lines, "{x:?}");
        assert!(lines.iter().all(|l| l.chars().count() <= rules.max_chars), "{x:?}");
        if i > 0 {
            assert!(x.start >= b[i - 1].end + Tick(R.frame_duration().0 * rules.gap_frames), "{:?} overlaps {:?}", b[i - 1], x);
        }
    }
}

#[test]
fn captions_follow_line_length_speaker_and_pause_rules() {
    let w = sequence_words(&whole(), &transcripts());
    let rules = CaptionRules::default();
    let b = caption_blocks(&w, &rules, R);
    check_blocks(&b, &rules);
    assert_eq!(
        b.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(),
        ["Welcome to the show.", "Um, today we talk about rivers.", "Thanks for having me. I uh love rivers,\nyou know."]
    );
    assert_eq!((b[0].start, b[0].end), (s(0.48), s(1.72)));
    assert_eq!(b[2].speaker.as_deref(), Some("Speaker 2"));
    assert_eq!(b[2].words, 10..20);

    // single 20-character lines, two-frame gaps, 3 s minimum
    let tight = CaptionRules { max_chars: 20, lines: 1, gap_frames: 2, min_duration: s(3.0), ..Default::default() };
    let b = caption_blocks(&w, &tight, R);
    check_blocks(&b, &tight);
    assert!(b.len() >= 5);
    // the first block is extended to 3 s (room before "Um,")
    assert_eq!(b[0].end - b[0].start, s(3.0));
    // every word is shown exactly once, in order
    let all: Vec<usize> = b.iter().flat_map(|x| x.words.clone()).collect();
    assert_eq!(all, (0..20).collect::<Vec<_>>());
}

#[test]
fn captions_never_overlap_with_dense_words() {
    // 30 one-frame words back to back
    let words: Vec<SeqWord> = (0..30)
        .map(|i| SeqWord {
            text: format!("w{i}."),
            start: R.tick_of(i),
            end: R.tick_of(i + 1),
            clip: ClipId(1),
            item: MEDIA,
            index: i as usize,
            track: 0,
            speaker: if i % 3 == 0 { Some("A".into()) } else { Some("B".into()) },
            confidence: 1.0,
        })
        .collect();
    let rules = CaptionRules { gap_frames: 1, ..Default::default() };
    let b = caption_blocks(&words, &rules, R);
    check_blocks(&b, &rules);
}

#[test]
fn separate_audible_microphones_keep_both_transcripts_while_muted_guides_stay_silent() {
    let mut q = whole();
    let mut guest = clip(101, 0.0, 10.0, 0.0);
    guest.item = ItemId(2);
    q.audio_tracks[1].items.push(guest);
    let mut transcripts = transcripts();
    transcripts.insert(ItemId(2), Arc::new(fixture()));
    let mut guide = q.audio_tracks[0].clone();
    guide.id = TrackId(300);
    guide.muted = true;
    guide.items[0].item = ItemId(3);
    guide.items[0].id = ClipId(301);
    transcripts.insert(ItemId(3), Arc::new(fixture()));
    q.audio_tracks.push(guide);
    let words = sequence_words(&q, &transcripts);
    assert_eq!(words.len(), 40, "distinct audible microphones each contribute their words");
    assert!(words.iter().all(|w| w.item != ItemId(3)), "a muted guide cannot claim transcript coverage");
    q.audio_tracks[0].muted = true;
    assert_eq!(sequence_words(&q, &transcripts).len(), 20);
    q.audio_tracks[0].muted = false;
    q.audio_tracks[1].enabled = false;
    assert_eq!(sequence_words(&q, &transcripts).len(), 20);
    q.audio_tracks[1].enabled = true;
    q.audio_tracks[1].items[0].item = MEDIA;
    assert_eq!(sequence_words(&q, &transcripts).len(), 20, "linked copies of one recording remain deduplicated");
}

#[test]
fn blocks_become_one_caption_each_with_word_timing() {
    let w = sequence_words(&whole(), &transcripts());
    let b = caption_blocks(&w, &CaptionRules::default(), R);
    let mut next = 1;
    let mut ctx = EditCtx { next_id: &mut next, media_duration: &media_dur, media_start: &|_| Tick::ZERO, min_duration: R.frame_duration() };
    let caps = blocks_to_captions(&b, &w, false, &mut ctx);
    assert_eq!(caps.len(), b.len(), "one caption per block, no per-word cues");
    let c = &caps[0];
    assert_eq!(c.text, "Welcome to the show.");
    assert!(!c.untimed);
    assert_eq!(c.words.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["Welcome", "to", "the", "show."]);
    // word times are the transcript's, relative to the caption and inside it
    for (k, cw) in c.words.iter().enumerate() {
        let sw = &w[b[0].words.start + k];
        assert_eq!(cw.start, (sw.start - c.start).clamp(Tick::ZERO, c.duration));
        assert!(cw.start <= cw.end && cw.end <= c.duration);
    }
    // a two-line block: the second line's first word starts a line
    let last = caps.last().unwrap();
    assert_eq!(last.text, "Thanks for having me. I uh love rivers,\nyou know.");
    assert!(last.words.iter().filter(|x| x.br).map(|x| x.text.as_str()).eq(["you"]));
    // a block whose text does not split into its words gets evenly spread words
    let mut odd = b[0].clone();
    odd.text = "edited".into();
    let caps = blocks_to_captions(&[odd], &w, false, &mut ctx);
    assert!(caps[0].untimed && caps[0].words.len() == 1);
}

/// `whole()` plus the interview's picture on V1, cut at `cut` seconds to another camera's file
/// (other media: a real shot change).
fn cut_at(cut: f64) -> Sequence {
    let mut q = whole();
    q.video_tracks[0].items.push(clip(200, 0.0, cut, 0.0));
    q.video_tracks[0].items.push(TrackItem { item: ItemId(2), ..clip(201, cut, 10.0 - cut, cut) });
    q
}

/// `whole()` plus the interview's picture on V1, with a jump cut at `cut` seconds: the right piece
/// is the same media, skipping ahead 0.5 s in the source (what filler/pause removal leaves).
fn jump_cut_at(cut: f64) -> Sequence {
    let mut q = whole();
    q.video_tracks[0].items.push(clip(200, 0.0, cut, 0.0));
    q.video_tracks[0].items.push(clip(201, cut, 10.0 - cut, cut - 0.5 + 1.0));
    q
}

fn texts_of(b: &[CaptionBlock]) -> Vec<&str> {
    b.iter().map(|x| x.text.as_str()).collect()
}

#[test]
fn speaker_cuts_skip_through_edits_and_b_roll_tracks() {
    let w = sequence_words(&whole(), &transcripts());
    let q = cut_at(4.72);
    assert_eq!(speaker_cuts(&q, &w), [s(0.0), s(4.72), s(10.0)]);
    // a through edit (the same shot continuing) is not a cut
    let mut through = whole();
    through.video_tracks[0].items.push(clip(200, 0.0, 4.72, 0.0));
    through.video_tracks[0].items.push(clip(201, 4.72, 5.28, 4.72));
    assert_eq!(speaker_cuts(&through, &w), [s(0.0), s(10.0)]);
    // B-roll of other media on V2 does not break the speaker's captions
    let mut broll = cut_at(4.72);
    let mut v2 = broll.video_tracks[0].clone();
    v2.items = vec![TrackItem { item: ItemId(9), ..clip(300, 1.0, 1.0, 0.0) }];
    broll.video_tracks.push(v2);
    assert_eq!(speaker_cuts(&broll, &w), [s(0.0), s(4.72), s(10.0)]);
    // no picture of the speaker: every enabled video track counts
    broll.video_tracks[0].items.clear();
    assert_eq!(speaker_cuts(&broll, &w), [s(1.0), s(2.0)]);
}

#[test]
fn a_jump_cut_in_one_shot_does_not_break_pages() {
    let w = sequence_words(&whole(), &transcripts());
    let q = jump_cut_at(4.72);
    assert_eq!(speaker_cuts(&q, &w), [s(0.0), s(10.0)], "same media, source skips ahead: one shot");
    let rules = CaptionRules { cuts: speaker_cuts(&q, &w), ..Default::default() };
    let b = caption_blocks(&w, &rules, R);
    assert_eq!(texts_of(&b), ["Welcome to the show.", "Um, today we talk about rivers.", "Thanks for having me. I uh love rivers,\nyou know."]);
    // a jump back in the source (a retake of the same shot) is still the same shot
    let mut back = whole();
    back.video_tracks[0].items.push(clip(200, 0.0, 4.72, 3.0));
    back.video_tracks[0].items.push(clip(201, 4.72, 5.28, 0.0));
    assert_eq!(speaker_cuts(&back, &w), [s(0.0), s(10.0)]);
    // a gap between the pieces (black) is a picture change
    let mut gap = jump_cut_at(4.72);
    gap.video_tracks[0].items[1].start = s(5.0);
    gap.video_tracks[0].items[1].duration = s(5.0);
    assert_eq!(speaker_cuts(&gap, &w), [s(0.0), s(4.72), s(5.0), s(10.0)]);
}

/// A jump to another moment of the same file breaks pages (bench 12-14 n3: "our hearts. humans are just" showed the
/// end of one answer and the start of the next in one caption): a skip right after a sentence end, or a long skip.
#[test]
fn a_jump_to_another_moment_of_one_file_breaks_pages() {
    let w = sequence_words(&whole(), &transcripts());
    // after "rivers." (ends 5.9 s), the source skips 0.5 s: a new moment
    let q = jump_cut_at(6.1);
    assert_eq!(speaker_cuts(&q, &w), [s(0.0), s(6.1), s(10.0)]);
    // mid-sentence ("we" before 4.72 s), a long skip: a new moment too
    let mut far = jump_cut_at(4.72);
    far.video_tracks[0].items[1].source_in = s(4.72 + 12.0);
    assert_eq!(speaker_cuts(&far, &w), [s(0.0), s(4.72), s(10.0)]);
}

#[test]
fn a_cut_to_another_camera_angle_breaks_pages() {
    let w = sequence_words(&whole(), &transcripts());
    // multicam: both pieces are the same multi-camera source, angle 0 then angle 1
    let mut q = jump_cut_at(4.72);
    for (k, it) in q.video_tracks[0].items.iter_mut().enumerate() {
        it.multicam = Some(MulticamSel { enabled: true, angle: k as u32 });
    }
    assert_eq!(speaker_cuts(&q, &w), [s(0.0), s(4.72), s(10.0)]);
    let rules = CaptionRules { cuts: speaker_cuts(&q, &w), ..Default::default() };
    assert_eq!(texts_of(&caption_blocks(&w, &rules, R))[1..3], ["Um, today we", "talk about rivers."]);
    // the same angle on both sides is one shot
    q.video_tracks[0].items[1].multicam = Some(MulticamSel { enabled: true, angle: 0 });
    assert_eq!(speaker_cuts(&q, &w), [s(0.0), s(10.0)]);
}

#[test]
fn a_page_never_crosses_a_cut() {
    let w = sequence_words(&whole(), &transcripts());
    let rules = CaptionRules { cuts: speaker_cuts(&cut_at(4.72), &w), ..Default::default() };
    let b = caption_blocks(&w, &rules, R);
    check_blocks(&b, &rules);
    // "talk" (4.65-4.95 s) is mostly after the cut: the page splits there
    assert_eq!(texts_of(&b), ["Welcome to the show.", "Um, today we", "talk about rivers.", "Thanks for having me. I uh love rivers,\nyou know."]);
    assert!(b[1].end <= s(4.72), "{:?}", b[1]);
    assert_eq!(b[2].start, s(4.72), "the page after the cut starts exactly at it, not at the word's earlier start");
    assert_eq!((b[1].words.clone(), b[2].words.clone()), (4..7, 7..10));
    // off: the old layout
    let off = caption_blocks(&w, &CaptionRules::default(), R);
    assert_eq!(texts_of(&off), ["Welcome to the show.", "Um, today we talk about rivers.", "Thanks for having me. I uh love rivers,\nyou know."]);
}

#[test]
fn close_words_and_min_duration_stop_at_the_cut() {
    let w = sequence_words(&whole(), &transcripts());
    // a cut at 1.0 s between "to" and "the", words back to back
    let rules = CaptionRules { cuts: vec![s(1.0)], ..Default::default() };
    let b = caption_blocks(&w, &rules, R);
    assert_eq!(texts_of(&b)[..2], ["Welcome to", "the show."]);
    assert_eq!(b[0].end, s(1.0), "the 1 s minimum would run past the cut; it stops there");
    assert_eq!(b[1].start, s(1.04));
    // a 3 s minimum after "show." stops at a cut in the silence
    let rules = CaptionRules { cuts: vec![s(2.0)], min_duration: s(3.0), ..Default::default() };
    let b = caption_blocks(&w, &rules, R);
    assert_eq!(b[0].text, "Welcome to the show.");
    assert_eq!(b[0].end, s(2.0));
    for x in &b {
        assert!(!(x.start < s(2.0) && x.end > s(2.0)), "{x:?} crosses the cut");
    }
}

#[test]
fn numbers_merge_into_one_token_and_keep_source_word_ranges() {
    let words: Vec<SeqWord> = "It costs five thousand dollars. Twenty five percent off."
        .split(' ')
        .enumerate()
        .map(|(i, t)| SeqWord {
            text: t.into(),
            start: s(i as f64 * 0.3),
            end: s(i as f64 * 0.3 + 0.25),
            clip: ClipId(1),
            item: MEDIA,
            index: i,
            track: 0,
            speaker: None,
            confidence: 1.0,
        })
        .collect();
    let on = CaptionRules { numbers: true, max_chars: 20, lines: 1, ..Default::default() };
    let b = caption_blocks(&words, &on, R);
    assert_eq!(texts_of(&b), ["It costs $5,000.", "25% off."]);
    assert_eq!((b[0].words.clone(), b[1].words.clone()), (0..5, 5..9), "source word ranges");
    let off = caption_blocks(&words, &CaptionRules { numbers: false, ..on }, R);
    assert_eq!(texts_of(&off)[0], "It costs five");
}

/// V5 defaults (2026-12-04): a page or line broken only for room ends at a phrase end, never on a word that leans on
/// the next one ("to the", "in", "a"); a sentence end, a speaker change or a pause still break where they are.
#[test]
fn room_breaks_land_on_phrase_ends_not_hanging_words() {
    let text = "We drove out to the lake in the morning, and then we set up a tent by the water before the rain";
    let words: Vec<SeqWord> = text
        .split(' ')
        .enumerate()
        .map(|(i, t)| SeqWord {
            text: t.into(),
            start: R.tick_of(i as i64 * 8),
            end: R.tick_of(i as i64 * 8 + 6),
            clip: ClipId(1),
            item: MEDIA,
            index: i,
            track: 0,
            speaker: None,
            confidence: 1.0,
        })
        .collect();
    let ends = |b: &[CaptionBlock]| -> Vec<String> {
        b.iter().flat_map(|x| x.text.lines().map(|l| l.rsplit(' ').next().unwrap_or("").to_string()).collect::<Vec<_>>()).collect()
    };
    for rules in [
        CaptionRules { max_chars: 20, lines: 1, ..Default::default() },
        CaptionRules { max_chars: 24, lines: 2, ..Default::default() },
        CaptionRules { max_words: 4, ..Default::default() },
    ] {
        let b = caption_blocks(&words, &rules, R);
        check_blocks(&b, &rules);
        let all: Vec<usize> = b.iter().flat_map(|x| x.words.clone()).collect();
        assert_eq!(all, (0..words.len()).collect::<Vec<_>>(), "every word once, in order");
        assert!(ends(&b).iter().all(|e| !hangs(e)), "{rules:?}: {:?}", texts_of(&b));
    }
    // single 20-character lines: the room break before "lake" goes back before "to the"
    let b = caption_blocks(&words, &CaptionRules { max_chars: 20, lines: 1, ..Default::default() }, R);
    assert_eq!(texts_of(&b)[0], "We drove out");
    assert!(texts_of(&b).contains(&"in the morning,"), "a comma in the last words is the break: {:?}", texts_of(&b));
}
