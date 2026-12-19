use super::*;
use assembly_project::{Label, Project, SequenceSettings, TrackKind};
use assembly_time::FrameRate;
use proptest::prelude::*;

const R: FrameRate = FrameRate::FPS_24;

fn f(n: i64) -> Tick {
    R.tick_of(n)
}

struct Fx {
    seq: Sequence,
    next: u64,
}

fn media(_: ItemId) -> Option<Tick> {
    Some(f(1000))
}

impl Fx {
    fn new() -> Self {
        let mut p = Project::new("t");
        let s = p.new_sequence("s", SequenceSettings { frame_rate: R, ..Default::default() }, 3, 2, None);
        let seq = p.sequence(s).unwrap().clone();
        Self { seq, next: 10_000 }
    }
    fn ctx<'a>(next: &'a mut u64) -> EditCtx<'a> {
        EditCtx { next_id: next, media_duration: &media, media_start: &|_| Tick::ZERO, min_duration: f(1) }
    }
    fn v(&self, i: usize) -> TrackId {
        self.seq.video_tracks[i].id
    }
    fn a(&self, i: usize) -> TrackId {
        self.seq.audio_tracks[i].id
    }
    fn item(&mut self, start: i64, dur: i64, src_in: i64) -> TrackItem {
        self.next += 1;
        TrackItem {
            id: ClipId(self.next),
            item: ItemId(1),
            name: format!("c{}", self.next),
            label: Label::Iris,
            start: f(start),
            duration: f(dur),
            source_in: f(src_in),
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
    fn put(&mut self, track: TrackId, start: i64, dur: i64, src_in: i64) -> ClipId {
        let it = self.item(start, dur, src_in);
        let id = it.id;
        let mut n = self.next;
        overwrite(&mut self.seq, vec![(track, it)], &mut Self::ctx(&mut n)).unwrap();
        self.next = n;
        id
    }
    fn spans(&self, track: TrackId) -> Vec<(i64, i64)> {
        self.seq.track(track).unwrap().items.iter().map(|i| (R.frame_at(i.start), R.frame_at(i.duration))).collect()
    }
}

#[test]
fn overwrite_splits_underlying() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    fx.put(v1, 0, 100, 0);
    fx.put(v1, 40, 20, 500);
    assert_eq!(fx.spans(v1), vec![(0, 40), (40, 20), (60, 40)]);
    let right = &fx.seq.track(v1).unwrap().items[2];
    assert_eq!(right.source_in, f(60), "right remainder keeps media continuity");
    fx.seq.check().unwrap();
}

#[test]
fn insert_ripples_sync_locked_tracks() {
    let mut fx = Fx::new();
    let (v1, v2, a1) = (fx.v(0), fx.v(1), fx.a(0));
    fx.put(v1, 0, 50, 0);
    fx.put(v2, 60, 10, 0);
    fx.put(a1, 0, 100, 0);
    fx.seq.track_mut(v2).unwrap().sync_lock = false;
    let it = fx.item(20, 10, 0);
    let mut n = fx.next;
    insert(&mut fx.seq, vec![(v1, it)], &mut Fx::ctx(&mut n)).unwrap();
    fx.next = n;
    assert_eq!(fx.spans(v1), vec![(0, 20), (20, 10), (30, 30)]);
    assert_eq!(fx.spans(a1), vec![(0, 20), (30, 80)], "sync-locked audio split and shifted");
    assert_eq!(fx.spans(v2), vec![(60, 10)], "not sync-locked: untouched");
}

#[test]
fn razor_keeps_content_continuous() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    let c = fx.put(v1, 10, 100, 200);
    let before = fx.seq.find_item(c).unwrap().1.source_time_at(f(70));
    let mut n = fx.next;
    let new = razor(&mut fx.seq, &[], f(50), &mut Fx::ctx(&mut n));
    assert_eq!(new.len(), 1);
    let right = fx.seq.find_item(new[0]).unwrap().1;
    assert_eq!(right.source_time_at(f(70)), before);
    assert_eq!(fx.spans(v1), vec![(10, 40), (50, 60)]);
}

#[test]
fn razor_keeps_time_remapped_frames() {
    use assembly_project::{Keyframe, ParamValue, find_effect};
    for (reverse, speed) in [(false, 1.0), (false, 1.5), (true, 1.0)] {
        let mut fx = Fx::new();
        let v1 = fx.v(0);
        let mut it = fx.item(10, 100, 200);
        it.reverse = reverse;
        it.speed = speed;
        let mut tr = find_effect("time_remap").unwrap().instance();
        // ramp keyed at linear media time: 100 % at the clip start -> 300 % 40 frames in, then a hold-ish 50 %
        let at = |fr: i64| it.moving_source_time_at(f(10 + fr));
        tr.params.get_mut("speed").unwrap().keyframes = vec![
            Keyframe::new(at(0), ParamValue::Float(100.0)),
            Keyframe::new(at(40), ParamValue::Float(300.0)),
            Keyframe::new(at(70), ParamValue::Float(50.0)),
        ];
        it.effects.push(tr);
        let c = it.id;
        let mut n = fx.next;
        overwrite(&mut fx.seq, vec![(v1, it)], &mut Fx::ctx(&mut n)).unwrap();
        let uncut = fx.seq.find_item(c).unwrap().1.clone();
        // two cuts: the second piece is cut again, so the carry chains
        razor(&mut fx.seq, &[], f(30), &mut Fx::ctx(&mut n));
        razor(&mut fx.seq, &[], f(75), &mut Fx::ctx(&mut n));
        assert_eq!(fx.spans(v1), vec![(10, 20), (30, 45), (75, 35)]);
        for fr in 10..110 {
            let t = f(fr);
            let piece = fx.seq.track(v1).unwrap().items.iter().find(|i| i.start <= t && t < i.end()).unwrap();
            let (want, got) = (uncut.frame_time_at(t), piece.frame_time_at(t));
            assert!((want.0 - got.0).abs() < 100, "reverse {reverse} speed {speed} frame {fr}: {want:?} vs {got:?}");
            assert_eq!(R.frame_at(want), R.frame_at(got), "frame index at {fr}");
        }
    }
}

/// Trimming the head of a time-remapped clip (regular / ripple trim, the right side of a roll,
/// the clip after a slide) keeps every remaining frame on the media it showed: the speed integral
/// carries over instead of restarting at the new head.
#[test]
fn head_trims_keep_time_remapped_frames() {
    use assembly_project::{Keyframe, ParamValue, find_effect};
    for (reverse, speed) in [(false, 1.0), (false, 1.5), (true, 1.0)] {
        for (case, d) in [("trim", 12), ("ripple", 12), ("ripple", -6), ("roll", 9), ("roll", -5), ("slide", 7)] {
            let mut fx = Fx::new();
            let v1 = fx.v(0);
            let left = fx.put(v1, 0, 10, 0);
            let mut it = fx.item(10, 100, 400);
            it.reverse = reverse;
            it.speed = speed;
            let mut tr = find_effect("time_remap").unwrap().instance();
            let at = |fr: i64| it.moving_source_time_at(f(10 + fr));
            tr.params.get_mut("speed").unwrap().keyframes = vec![
                Keyframe::new(at(0), ParamValue::Float(100.0)),
                Keyframe::new(at(40), ParamValue::Float(300.0)),
                Keyframe::new(at(70), ParamValue::Float(50.0)),
            ];
            it.effects.push(tr);
            let c = it.id;
            let mut n = fx.next;
            overwrite(&mut fx.seq, vec![(v1, it)], &mut Fx::ctx(&mut n)).unwrap();
            let uncut = fx.seq.find_item(c).unwrap().1.clone();
            let mut ctx = Fx::ctx(&mut n);
            let got_d = match case {
                "trim" => trim(&mut fx.seq, c, Edge::In, TrimMode::Regular, f(d), &mut ctx),
                "ripple" => trim(&mut fx.seq, c, Edge::In, TrimMode::Ripple, f(d), &mut ctx),
                "roll" => roll(&mut fx.seq, left, c, f(d), &mut ctx),
                // slide the left clip: the remapped clip's head follows
                _ => slide(&mut fx.seq, left, f(d), &mut ctx),
            }
            .unwrap();
            assert_eq!(got_d, f(d), "{case} {d}");
            let now = fx.seq.find_item(c).unwrap().1.clone();
            // ripple keeps the start: the content after the new head shifted left by d
            let shift = if case == "ripple" { f(d) } else { Tick::ZERO };
            for t in (now.start.0..now.end().0).step_by(f(1).0 as usize) {
                let t = Tick(t);
                if t + shift < uncut.start || t + shift >= uncut.end() {
                    continue;
                }
                let (want, got) = (uncut.frame_time_at(t + shift), now.frame_time_at(t));
                assert_eq!(R.frame_at(want), R.frame_at(got), "reverse {reverse} speed {speed} {case} {d} at {t:?}: {want:?} vs {got:?}");
            }
        }
    }
}

#[test]
fn extract_and_lift() {
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    fx.put(v1, 0, 100, 0);
    fx.put(a1, 0, 100, 0);
    let mut n = fx.next;
    lift(&mut fx.seq, &[v1], TimeRange::new(f(10), f(10)), &mut Fx::ctx(&mut n));
    assert_eq!(fx.spans(v1), vec![(0, 10), (20, 80)]);
    extract(&mut fx.seq, &[v1], TimeRange::new(f(30), f(10)), &mut Fx::ctx(&mut n));
    assert_eq!(fx.spans(v1), vec![(0, 10), (20, 10), (30, 60)]);
    assert_eq!(fx.spans(a1), vec![(0, 30), (30, 60)]);
}

#[test]
fn ripple_delete_and_conflict() {
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    let a = fx.put(v1, 0, 10, 0);
    fx.put(v1, 10, 10, 0);
    ripple_delete_items(&mut fx.seq, &[a]).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 10)]);
    // audio under the gap blocks the ripple
    let b = fx.put(v1, 20, 10, 0);
    fx.put(a1, 22, 3, 0);
    assert_eq!(ripple_delete_items(&mut fx.seq, &[b]), Err(EditError::SyncLockConflict));
    assert_eq!(fx.spans(v1), vec![(0, 10), (20, 10)], "unchanged on failure");
}

fn ripple_caption(fx: &mut Fx, id: u64, start: i64, duration: i64, locked: bool, sync_lock: bool) {
    let mut track = assembly_project::CaptionTrack::new(TrackId(id), "Native captions".into(), assembly_project::CaptionFormat::Subtitle);
    track.locked = locked;
    track.sync_lock = sync_lock;
    track.captions.push(assembly_project::Caption {
        id: ClipId(id + 1),
        start: f(start),
        duration: f(duration),
        text: "Later spoken words".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    });
    fx.seq.caption_tracks.push(track);
}

#[test]
fn ripple_delete_moves_synced_native_captions_with_linked_av() {
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    let video = fx.put(v1, 24, 48, 24);
    let audio = fx.put(a1, 24, 48, 24);
    let link = 9000;
    fx.seq.track_mut(v1).unwrap().items[0].link = Some(link);
    fx.seq.track_mut(a1).unwrap().items[0].link = Some(link);
    fx.put(v1, 120, 24, 120);
    fx.put(a1, 120, 24, 120);
    ripple_caption(&mut fx, 20000, 120, 24, false, true);
    ripple_caption(&mut fx, 20010, 120, 24, true, true);
    ripple_caption(&mut fx, 20020, 120, 24, false, false);
    ripple_caption(&mut fx, 20030, 12, 84, false, true);
    ripple_delete_items(&mut fx.seq, &[video, audio]).unwrap();
    assert_eq!(fx.spans(v1), vec![(72, 24)]);
    assert_eq!(fx.spans(a1), vec![(72, 24)], "linked A/V closes one shared gap");
    assert_eq!(fx.seq.caption_tracks[0].captions[0].start, f(72), "a native caption at five seconds must move to three seconds");
    assert_eq!(fx.seq.caption_tracks[1].captions[0].start, f(120), "locked captions stay put");
    assert_eq!(fx.seq.caption_tracks[2].captions[0].start, f(120), "captions with sync disabled stay put");
    assert_eq!(fx.seq.caption_tracks[3].captions[0].duration, f(36), "caption crossing deleted time keeps only its surviving duration");
    fx.seq.check().unwrap();
}

#[test]
fn ripple_delete_merges_overlapping_selected_spans() {
    let mut fx = Fx::new();
    let (v1, v2, a1, a2) = (fx.v(0), fx.v(1), fx.a(0), fx.a(1));
    let first = fx.put(v1, 24, 48, 24);
    let overlapping = fx.put(v2, 48, 48, 48);
    fx.put(v1, 144, 24, 144);
    fx.put(v2, 144, 24, 144);
    fx.put(a1, 144, 24, 144);
    fx.put(a2, 144, 24, 144);
    fx.seq.track_mut(a1).unwrap().locked = true;
    fx.seq.track_mut(a2).unwrap().sync_lock = false;
    ripple_caption(&mut fx, 20000, 144, 24, false, true);
    ripple_delete_items(&mut fx.seq, &[first, overlapping, first]).unwrap();
    assert_eq!(fx.spans(v1), vec![(72, 24)], "[1,3] and [2,4] remove their three-second union once");
    assert_eq!(fx.spans(v2), vec![(72, 24)]);
    assert_eq!(fx.spans(a1), vec![(144, 24)], "locked media is preserved");
    assert_eq!(fx.spans(a2), vec![(144, 24)], "unaffected media with sync disabled is preserved");
    assert_eq!(fx.seq.caption_tracks[0].captions[0].start, f(72));
    fx.seq.check().unwrap();
}

#[test]
fn ripple_delete_conflict_keeps_native_captions_and_media_unchanged() {
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    let first = fx.put(v1, 0, 24, 0);
    let second = fx.put(v1, 48, 24, 48);
    fx.put(a1, 12, 6, 12);
    ripple_caption(&mut fx, 20000, 96, 24, false, true);
    let before = fx.seq.clone();
    assert_eq!(ripple_delete_items(&mut fx.seq, &[first, second]), Err(EditError::SyncLockConflict));
    assert_eq!(fx.seq, before, "a late conflict rolls back prior gap closure, including native captions");
}

#[test]
fn close_gap_works() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    fx.put(v1, 0, 10, 0);
    fx.put(v1, 25, 10, 0);
    close_gap(&mut fx.seq, v1, f(15)).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 10), (10, 10)]);
}

#[test]
fn regular_trim_respects_neighbours_and_handles() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    let a = fx.put(v1, 0, 10, 5);
    fx.put(v1, 12, 10, 0);
    let mut n = fx.next;
    // out: only 2 frames of space before the neighbour
    let d = trim(&mut fx.seq, a, Edge::Out, TrimMode::Regular, f(5), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, f(2));
    // in: 5 frames of head handle, but item starts at 0 so no space to the left
    let d = trim(&mut fx.seq, a, Edge::In, TrimMode::Regular, -f(3), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, Tick::ZERO);
    let d = trim(&mut fx.seq, a, Edge::In, TrimMode::Regular, f(3), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, f(3));
    assert_eq!(fx.seq.find_item(a).unwrap().1.source_in, f(8));
    fx.seq.check().unwrap();
}

#[test]
fn ripple_trim_shifts_following() {
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    let a = fx.put(v1, 0, 10, 0);
    fx.put(v1, 10, 10, 0);
    fx.put(a1, 30, 5, 0);
    let mut n = fx.next;
    trim(&mut fx.seq, a, Edge::Out, TrimMode::Ripple, f(4), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 14), (14, 10)]);
    assert_eq!(fx.spans(a1), vec![(34, 5)]);
    trim(&mut fx.seq, a, Edge::In, TrimMode::Ripple, f(2), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 12), (12, 10)]);
}

#[test]
fn roll_slip_slide() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    let a = fx.put(v1, 0, 10, 10);
    let b = fx.put(v1, 10, 10, 10);
    let c = fx.put(v1, 20, 10, 10);
    let mut n = fx.next;
    roll(&mut fx.seq, a, b, f(3), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 13), (13, 7), (20, 10)]);
    assert_eq!(fx.seq.find_item(b).unwrap().1.source_in, f(13));
    let d = slip(&mut fx.seq, c, -f(50), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, -f(10), "slip clamps at media start");
    slide(&mut fx.seq, b, f(2), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 15), (15, 7), (22, 8)]);
    fx.seq.check().unwrap();
}

#[test]
fn transitions_stay_on_their_cuts() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    let a = fx.put(v1, 0, 10, 10);
    let b = fx.put(v1, 10, 10, 10);
    let c = fx.put(v1, 20, 10, 10);
    let cross = |id, start, from, to| Transition {
        id: TransitionId(id),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: f(start),
        duration: f(4),
        from,
        to,
        align: Default::default(),
        reverse: false,
    };
    let t = fx.seq.track_mut(v1).unwrap();
    t.transitions = vec![cross(1, 8, Some(a), Some(b)), cross(2, 18, Some(b), Some(c)), cross(3, 26, Some(c), None)];
    // every transition is centred on its cut (or ends with the clip it fades out)
    let check = |fx: &Fx, what: &str| {
        let t = fx.seq.track(v1).unwrap();
        for tr in &t.transitions {
            let cut = match tr.to {
                Some(to) => t.item(to).unwrap().start,
                None => t.item(tr.from.unwrap()).unwrap().end() - f(2),
            };
            assert_eq!(tr.start + f(2), cut, "{what}: transition {:?} left its cut", tr.id);
        }
        assert_eq!(t.transitions.len(), 3, "{what}");
    };
    let mut n = fx.next;
    trim(&mut fx.seq, a, Edge::Out, TrimMode::Ripple, f(4), &mut Fx::ctx(&mut n)).unwrap();
    check(&fx, "ripple trim out");
    trim(&mut fx.seq, b, Edge::In, TrimMode::Ripple, f(3), &mut Fx::ctx(&mut n)).unwrap();
    check(&fx, "ripple trim in");
    ripple_trim_group(&mut fx.seq, &[b], Edge::Out, -f(2), &mut Fx::ctx(&mut n)).unwrap();
    check(&fx, "ripple trim group");
    roll(&mut fx.seq, b, c, f(2), &mut Fx::ctx(&mut n)).unwrap();
    check(&fx, "roll");
    slide(&mut fx.seq, b, -f(3), &mut Fx::ctx(&mut n)).unwrap();
    check(&fx, "slide");
    set_speed(&mut fx.seq, b, 0.5, false, true, &mut Fx::ctx(&mut n)).unwrap();
    check(&fx, "ripple speed change");
    fx.seq.check().unwrap();
}

#[test]
fn rate_stretch_and_speed() {
    let mut fx = Fx::new();
    let v1 = fx.v(0);
    let a = fx.put(v1, 0, 10, 0);
    let mut n = fx.next;
    let s = rate_stretch(&mut fx.seq, a, Edge::Out, f(10), &mut Fx::ctx(&mut n)).unwrap();
    assert!((s - 0.5).abs() < 1e-9);
    set_speed(&mut fx.seq, a, 2.0, false, true, &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(fx.spans(v1), vec![(0, 5)]);
}

#[test]
fn move_with_insert_and_overwrite() {
    let mut fx = Fx::new();
    let (v1, v2) = (fx.v(0), fx.v(1));
    let a = fx.put(v1, 0, 10, 0);
    fx.put(v2, 0, 30, 0);
    let mut n = fx.next;
    move_items(&mut fx.seq, &[(a, v2, f(5))], false, &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(fx.spans(v1), vec![]);
    assert_eq!(fx.spans(v2), vec![(0, 5), (5, 10), (15, 15)]);
}

/// TL-061: Cmd+Option drag rearranges: the clip leaves no gap and the clips at the drop point
/// make room; other tracks (even sync-locked ones) stay put.
#[test]
fn rearrange_extracts_then_inserts_on_the_clip_tracks_only() {
    let mut fx = Fx::new();
    let (v1, a2) = (fx.v(0), fx.a(1));
    let a = fx.put(v1, 0, 10, 0);
    let b = fx.put(v1, 10, 10, 100);
    let c = fx.put(v1, 20, 10, 200);
    fx.put(a2, 0, 40, 0);
    assert!(fx.seq.track(a2).unwrap().sync_lock);
    let mut n = fx.next;
    // drop a after c (at 30, as the timeline looked before the drag)
    rearrange_items_with_lineage(&mut fx.seq, &[(a, v1, f(30))], &mut Fx::ctx(&mut n)).unwrap();
    let order = |fx: &Fx| fx.seq.track(v1).unwrap().items.iter().map(|i| (i.id, R.frame_at(i.start))).collect::<Vec<_>>();
    assert_eq!(order(&fx), vec![(b, 0), (c, 10), (a, 20)]);
    assert_eq!(fx.spans(a2), vec![(0, 40)], "the music bed is not cut or shifted");
    // drop c at the start: everything before its old place moves right
    rearrange_items_with_lineage(&mut fx.seq, &[(c, v1, f(0))], &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(order(&fx), vec![(c, 0), (b, 10), (a, 20)]);
    assert!(fx.seq.track(a2).unwrap().sync_lock, "sync lock is restored");
}

#[derive(Debug, Clone)]
enum Op {
    Over(usize, i64, i64),
    Ins(usize, i64, i64),
    Razor(i64),
    Extract(i64, i64),
    TrimOut(usize, i64),
    Ripple(usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0usize..3, 0i64..200, 1i64..50).prop_map(|(t, s, d)| Op::Over(t, s, d)),
        (0usize..3, 0i64..200, 1i64..50).prop_map(|(t, s, d)| Op::Ins(t, s, d)),
        (0i64..250).prop_map(Op::Razor),
        (0i64..200, 1i64..30).prop_map(|(s, d)| Op::Extract(s, d)),
        (0usize..20, -20i64..20).prop_map(|(i, d)| Op::TrimOut(i, d)),
        (0usize..20).prop_map(Op::Ripple),
    ]
}

proptest! {
    #[test]
    fn never_overlaps(ops in proptest::collection::vec(op(), 1..40)) {
        let mut fx = Fx::new();
        let tracks = [fx.v(0), fx.v(1), fx.a(0)];
        for o in ops {
            let mut n = fx.next;
            match o {
                Op::Over(t, s, d) => { let it = fx.item(s, d, 0); n = fx.next; let _ = overwrite(&mut fx.seq, vec![(tracks[t], it)], &mut Fx::ctx(&mut n)); }
                Op::Ins(t, s, d) => { let it = fx.item(s, d, 0); n = fx.next; let _ = insert(&mut fx.seq, vec![(tracks[t], it)], &mut Fx::ctx(&mut n)); }
                Op::Razor(t) => { razor(&mut fx.seq, &[], f(t), &mut Fx::ctx(&mut n)); }
                Op::Extract(s, d) => { extract(&mut fx.seq, &[tracks[0]], TimeRange::new(f(s), f(d)), &mut Fx::ctx(&mut n)); }
                Op::TrimOut(i, d) => {
                    let ids: Vec<ClipId> = fx.seq.all_tracks().flat_map(|t| t.items.iter().map(|x| x.id)).collect();
                    if let Some(c) = ids.get(i) { let _ = trim(&mut fx.seq, *c, Edge::Out, TrimMode::Regular, f(d), &mut Fx::ctx(&mut n)); }
                }
                Op::Ripple(i) => {
                    let ids: Vec<ClipId> = fx.seq.all_tracks().flat_map(|t| t.items.iter().map(|x| x.id)).collect();
                    if let Some(c) = ids.get(i) { let _ = ripple_delete_items(&mut fx.seq, &[*c]); }
                }
            }
            fx.next = fx.next.max(n);
            prop_assert!(fx.seq.check().is_ok(), "{:?}", fx.seq.check());
            for t in fx.seq.all_tracks() { for i in &t.items { prop_assert!(i.start >= Tick::ZERO); } }
        }
    }

    #[test]
    fn insert_then_extract_is_identity(s in 0i64..100, d in 1i64..40) {
        let mut fx = Fx::new();
        let (v1, a1) = (fx.v(0), fx.a(0));
        fx.put(v1, 0, 60, 0);
        fx.put(v1, 70, 30, 100);
        fx.put(a1, 10, 80, 0);
        let before: Vec<Vec<(i64, i64)>> = [v1, a1].iter().map(|t| fx.spans(*t)).collect();
        let it = fx.item(s, d, 0);
        let mut n = fx.next;
        insert(&mut fx.seq, vec![(v1, it)], &mut Fx::ctx(&mut n)).unwrap();
        extract(&mut fx.seq, &[v1], TimeRange::new(f(s), f(d)), &mut Fx::ctx(&mut n));
        // content ranges are identical after merging split pieces
        for (k, t) in [v1, a1].iter().enumerate() {
            let merged = merge(fx.spans(*t));
            prop_assert_eq!(merged, merge(before[k].clone()));
        }
    }
}

fn merge(v: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (s, d) in v {
        if let Some(last) = out.last_mut()
            && last.0 + last.1 == s
        {
            last.1 += d;
            continue;
        }
        out.push((s, d));
    }
    out
}

#[test]
fn unused_kind_import() {
    let _ = TrackKind::Video;
}

#[test]
fn overwrite_lineage_follows_surviving_fragment_across_multiple_placements() {
    let mut fx = Fx::new();
    let track = fx.v(0);
    let parent = fx.put(track, 0, 100, 0);
    let a = fx.item(20, 10, 0);
    let b = fx.item(30, 20, 0);
    let mut next = fx.next + 1;
    let (_, lineage) = overwrite_with_lineage(&mut fx.seq, vec![(track, a), (track, b)], &mut Fx::ctx(&mut next)).unwrap();
    assert_eq!(lineage.len(), 1);
    for (root, child) in lineage {
        assert_eq!(root, parent);
        assert!(fx.seq.find_item(child).is_some());
    }
}

#[test]
fn insert_lineage_respects_targets_sync_lock_and_locked_tracks() {
    for (targeted, sync_lock, locked) in [(true, false, false), (false, true, false), (false, false, false), (false, true, true)] {
        let mut fx = Fx::new();
        let panel = fx.v(1);
        let target = if targeted { panel } else { fx.v(0) };
        let parent = fx.put(panel, 0, 100, 0);
        let track = fx.seq.track_mut(panel).unwrap();
        track.sync_lock = sync_lock;
        track.locked = locked;
        let placement = fx.item(20, 10, 0);
        let mut next = fx.next + 1;
        let (_, lineage) = insert_with_lineage(&mut fx.seq, vec![(target, placement)], &mut Fx::ctx(&mut next)).unwrap();
        assert_eq!(lineage.len(), usize::from(!locked && (targeted || sync_lock)));
        for (root, child) in lineage {
            assert_eq!(root, parent);
            assert_eq!(fx.seq.find_item(child).unwrap().1.start, f(30));
        }
    }
}

#[test]
fn ripple_trim_keeps_caption_tracks_in_sync_for_both_edges_and_directions() {
    for grouped in [false, true] {
        for edge in [Edge::In, Edge::Out] {
            for extends in [false, true] {
                let mut fx = Fx::new();
                let track = fx.v(0);
                let clip = fx.put(track, 24, 48, 24);
                fx.put(track, 120, 24, 120);
                let anchor = if edge == Edge::In { 24 } else { 72 };
                ripple_caption(&mut fx, 20000, 120, 24, false, true);
                ripple_caption(&mut fx, 20010, 120, 24, true, true);
                ripple_caption(&mut fx, 20020, 120, 24, false, false);
                ripple_caption(&mut fx, 20030, anchor - 6, 16, false, true);
                let delta = f(if (edge == Edge::Out) == extends { 4 } else { -4 });
                let mut next = fx.next;
                let applied = if grouped {
                    ripple_trim_group(&mut fx.seq, &[clip], edge, delta, &mut Fx::ctx(&mut next)).unwrap()
                } else {
                    trim(&mut fx.seq, clip, edge, TrimMode::Ripple, delta, &mut Fx::ctx(&mut next)).unwrap()
                };
                assert_eq!(applied, delta, "fixture must apply the full requested trim");
                let shift = if extends { 4 } else { -4 };
                assert_eq!(fx.seq.caption_tracks[0].captions[0].start, f(120 + shift), "synced caption follows the downstream clip");
                assert_eq!(fx.seq.caption_tracks[1].captions[0].start, f(120), "locked caption stays put");
                assert_eq!(fx.seq.caption_tracks[2].captions[0].start, f(120), "unsynced caption stays put");
                let crossing: Vec<_> =
                    fx.seq.caption_tracks[3].captions.iter().map(|caption| (R.frame_at(caption.start), R.frame_at(caption.duration))).collect();
                let expected = if extends { vec![(anchor - 6, 6), (anchor + 4, 10)] } else { vec![(anchor - 6, 12)] };
                assert_eq!(
                    crossing, expected,
                    "crossing captions split on insertion and retain only surviving time on removal: {edge:?}, extends={extends}, grouped={grouped}"
                );
                fx.seq.check().unwrap();
            }
        }
    }
}

#[test]
fn slip_respects_track_lock_and_extreme_requested_offsets() {
    let mut fx = Fx::new();
    let track = fx.v(0);
    let clip = fx.put(track, 0, 24, 24);
    let mut next = fx.next;
    fx.seq.track_mut(track).unwrap().locked = true;
    let before = serde_json::to_value(&fx.seq).unwrap();
    assert_eq!(slip(&mut fx.seq, clip, f(4), &mut Fx::ctx(&mut next)), Err(EditError::Locked));
    assert_eq!(serde_json::to_value(&fx.seq).unwrap(), before);
    fx.seq.track_mut(track).unwrap().locked = false;
    slip(&mut fx.seq, clip, Tick::MAX, &mut Fx::ctx(&mut next)).unwrap();
    assert_eq!(fx.seq.find_item(clip).unwrap().1.source_in, f(976));
    slip(&mut fx.seq, clip, Tick(i64::MIN), &mut Fx::ctx(&mut next)).unwrap();
    assert_eq!(fx.seq.find_item(clip).unwrap().1.source_in, Tick::ZERO);
    fx.seq.check().unwrap();
}

#[test]
fn locked_tracks_reject_trim_roll_slide_stretch_and_speed_without_mutation() {
    for operation in ["trim", "ripple", "group", "roll", "slide", "stretch", "speed"] {
        let mut fx = Fx::new();
        let track = fx.v(0);
        let left = fx.put(track, 0, 24, 24);
        let middle = fx.put(track, 24, 24, 48);
        let right = fx.put(track, 48, 24, 72);
        fx.seq.track_mut(track).unwrap().locked = true;
        let before = serde_json::to_value(&fx.seq).unwrap();
        let mut next = fx.next;
        let result = match operation {
            "trim" => trim(&mut fx.seq, middle, Edge::Out, TrimMode::Regular, -f(4), &mut Fx::ctx(&mut next)).map(|_| ()),
            "ripple" => trim(&mut fx.seq, middle, Edge::Out, TrimMode::Ripple, -f(4), &mut Fx::ctx(&mut next)).map(|_| ()),
            "group" => ripple_trim_group(&mut fx.seq, &[middle], Edge::Out, -f(4), &mut Fx::ctx(&mut next)).map(|_| ()),
            "roll" => roll(&mut fx.seq, middle, right, -f(4), &mut Fx::ctx(&mut next)).map(|_| ()),
            "slide" => slide(&mut fx.seq, middle, -f(4), &mut Fx::ctx(&mut next)).map(|_| ()),
            "stretch" => rate_stretch(&mut fx.seq, middle, Edge::Out, -f(4), &mut Fx::ctx(&mut next)).map(|_| ()),
            "speed" => set_speed(&mut fx.seq, middle, 2.0, false, false, &mut Fx::ctx(&mut next)),
            _ => unreachable!(),
        };
        assert_eq!(result, Err(EditError::Locked), "{operation} must reject the locked owning track");
        assert_eq!(serde_json::to_value(&fx.seq).unwrap(), before, "{operation} must not change clips or neighbors");
        assert!(fx.seq.find_item(left).is_some());
    }
}

#[test]
fn roll_rejects_a_locked_second_owner_without_mutating_the_first() {
    let mut fx = Fx::new();
    let left_track = fx.v(0);
    let right_track = fx.v(1);
    let left = fx.put(left_track, 0, 24, 24);
    let right = fx.put(right_track, 24, 24, 48);
    fx.seq.track_mut(right_track).unwrap().locked = true;
    let before = serde_json::to_value(&fx.seq).unwrap();
    let mut next = fx.next;
    assert_eq!(roll(&mut fx.seq, left, right, -f(4), &mut Fx::ctx(&mut next)), Err(EditError::Locked));
    assert_eq!(serde_json::to_value(&fx.seq).unwrap(), before);
}

#[test]
fn direct_rate_stretch_keeps_finite_source_windows_when_clamped_at_neighbors() {
    for edge in [Edge::In, Edge::Out] {
        for speed in [1.0, 2.0] {
            let mut fx = Fx::new();
            let track = fx.v(0);
            fx.put(track, 0, 44, 0);
            let clip = fx.put(track, 48, 48, 24);
            fx.put(track, 100, 12, 0);
            fx.seq.find_item_mut(clip).unwrap().1.speed = speed;
            let original = fx.seq.find_item(clip).unwrap().1.clone();
            let mut next = fx.next;
            let delta = f(if edge == Edge::In { -8 } else { 8 });
            rate_stretch(&mut fx.seq, clip, edge, delta, &mut Fx::ctx(&mut next)).unwrap();
            let edited = fx.seq.find_item(clip).unwrap().1;
            assert_eq!(edited.duration, f(52));
            assert_eq!(edited.source_in, original.source_in);
            assert_eq!(edited.source_out(), original.source_out());
            fx.seq.check().unwrap();
        }
    }
}

#[test]
fn reverse_trim_uses_the_correct_finite_source_handle_with_nonzero_source_start() {
    for operation in ["regular", "ripple", "group"] {
        for edge in [Edge::In, Edge::Out] {
            for speed in [1, 2] {
                let mut fx = Fx::new();
                let track = fx.v(0);
                let source = if edge == Edge::In { 1000 - 26 * speed } else { 20 + 3 * speed };
                let id = fx.put(track, 48, 24, source);
                let clip = fx.seq.find_item_mut(id).unwrap().1;
                clip.speed = speed as f64;
                clip.reverse = true;
                let before = clip.clone();
                let mut next = fx.next;
                let mut ctx = EditCtx { next_id: &mut next, media_duration: &media, media_start: &|_| f(20), min_duration: f(1) };
                let requested = f(if edge == Edge::In { -8 } else { 8 });
                let applied = if operation == "group" {
                    ripple_trim_group(&mut fx.seq, &[id], edge, requested, &mut ctx).unwrap()
                } else {
                    trim(&mut fx.seq, id, edge, if operation == "ripple" { TrimMode::Ripple } else { TrimMode::Regular }, requested, &mut ctx).unwrap()
                };
                assert_eq!(applied, f(if edge == Edge::In { -2 } else { 3 }), "{operation} {edge:?} must stop at the reverse edge's available handle");
                let edited = fx.seq.find_item(id).unwrap().1;
                assert!(edited.source_in >= f(20));
                assert!(edited.source_out() <= f(1000));
                if edge == Edge::In {
                    assert_eq!(edited.source_in, before.source_in);
                    assert_eq!(edited.moving_source_time_at(edited.start), before.moving_source_time_at(before.start + applied));
                } else {
                    assert_eq!(edited.source_out(), before.source_out());
                    assert_eq!(edited.moving_source_time_at(edited.start), before.moving_source_time_at(before.start));
                }
                fx.seq.check().unwrap();
            }
        }
    }
}

#[test]
fn reverse_roll_and_slide_preserve_neighbor_samples_and_finite_handles() {
    for operation in ["roll", "slide"] {
        for direction in [-1, 1] {
            for speed in [1, 2] {
                let mut fx = Fx::new();
                let track = fx.v(0);
                let left = fx.put(track, 0, 24, 20 + 3 * speed);
                let middle = if operation == "slide" { Some(fx.put(track, 24, 24, 100)) } else { None };
                let right = fx.put(track, if middle.is_some() { 48 } else { 24 }, 24, 1000 - 26 * speed);
                for id in [left, right] {
                    let clip = fx.seq.find_item_mut(id).unwrap().1;
                    clip.speed = speed as f64;
                    clip.reverse = true;
                }
                let before_left = fx.seq.find_item(left).unwrap().1.clone();
                let before_right = fx.seq.find_item(right).unwrap().1.clone();
                let mut next = fx.next;
                let mut ctx = EditCtx { next_id: &mut next, media_duration: &media, media_start: &|_| f(20), min_duration: f(1) };
                let applied = if let Some(middle) = middle {
                    slide(&mut fx.seq, middle, f(direction * 8), &mut ctx).unwrap()
                } else {
                    roll(&mut fx.seq, left, right, f(direction * 8), &mut ctx).unwrap()
                };
                assert_eq!(applied, f(if direction < 0 { -2 } else { 3 }), "{operation} must clamp against the correct reversed neighbor handle");
                let edited_left = fx.seq.find_item(left).unwrap().1;
                let edited_right = fx.seq.find_item(right).unwrap().1;
                assert_eq!(edited_left.source_out(), before_left.source_out());
                assert_eq!(edited_right.source_in, before_right.source_in);
                assert_eq!(edited_left.moving_source_time_at(edited_left.start), before_left.moving_source_time_at(before_left.start));
                assert_eq!(edited_right.moving_source_time_at(edited_right.end() - Tick(1)), before_right.moving_source_time_at(before_right.end() - Tick(1)));
                for clip in [edited_left, edited_right] {
                    assert!(clip.source_in >= f(20) && clip.source_out() <= f(1000));
                }
                fx.seq.check().unwrap();
            }
        }
    }
}

#[test]
fn reverse_frame_hold_edges_keep_the_existing_repeated_frame_behavior() {
    let mut fx = Fx::new();
    let track = fx.v(0);
    let left = fx.put(track, 0, 24, 24);
    let right = fx.put(track, 24, 24, 48);
    for id in [left, right] {
        let clip = fx.seq.find_item_mut(id).unwrap().1;
        clip.reverse = true;
        clip.frame_hold = Some(f(30));
    }
    let mut next = fx.next;
    roll(&mut fx.seq, left, right, f(4), &mut Fx::ctx(&mut next)).unwrap();
    assert_eq!(fx.seq.find_item(left).unwrap().1.source_in, f(24));
    assert_eq!(fx.seq.find_item(right).unwrap().1.source_in, f(52));
    assert_eq!(clamp_trim(&fx.seq, left, Edge::Out, TrimMode::Ripple, f(100), &Fx::ctx(&mut next)).unwrap(), f(100));
}

#[test]
fn close_gap_extracts_synced_captions_regardless_of_visibility() {
    let mut fx = Fx::new();
    let video = fx.v(0);
    let audio = fx.a(0);
    fx.put(video, 0, 24, 0);
    fx.put(video, 48, 24, 48);
    fx.put(audio, 72, 24, 72);
    fx.seq.track_mut(video).unwrap().sync_lock = false;
    ripple_caption(&mut fx, 20000, 72, 24, false, true);
    ripple_caption(&mut fx, 20010, 12, 48, false, true);
    ripple_caption(&mut fx, 20020, 30, 12, false, true);
    ripple_caption(&mut fx, 20030, 72, 24, true, true);
    ripple_caption(&mut fx, 20040, 72, 24, false, false);
    ripple_caption(&mut fx, 20050, 72, 24, false, true);
    fx.seq.caption_tracks[5].enabled = false;
    close_gap(&mut fx.seq, video, f(36)).unwrap();
    assert_eq!(fx.spans(video), vec![(0, 24), (24, 24)], "the directly edited track closes even when its Sync Lock is off");
    assert_eq!(fx.spans(audio), vec![(48, 24)]);
    let captions = &fx.seq.caption_tracks;
    assert_eq!(captions[0].captions[0].start, f(48));
    assert_eq!((captions[1].captions[0].start, captions[1].captions[0].duration), (f(12), f(24)));
    assert!(captions[2].captions.is_empty(), "caption contained by the gap is removed");
    assert_eq!(captions[3].captions[0].start, f(72), "locked captions stay put");
    assert_eq!(captions[4].captions[0].start, f(72), "unsynced captions stay put");
    assert_eq!(captions[5].captions[0].start, f(48), "hidden synced captions still follow the edit");
    fx.seq.check().unwrap();
}

#[test]
fn close_gap_rejects_locked_targets_and_preserves_captions_on_sync_conflicts() {
    for locked in [false, true] {
        let mut fx = Fx::new();
        let video = fx.v(0);
        let audio = fx.a(0);
        fx.put(video, 0, 24, 0);
        fx.put(video, 48, 24, 48);
        fx.put(audio, if locked { 72 } else { 30 }, 12, 30);
        fx.seq.track_mut(video).unwrap().locked = locked;
        ripple_caption(&mut fx, 20000, 12, 48, false, true);
        ripple_caption(&mut fx, 20010, 72, 24, false, true);
        let before = serde_json::to_value(&fx.seq).unwrap();
        assert_eq!(close_gap(&mut fx.seq, video, f(36)), Err(if locked { EditError::Locked } else { EditError::SyncLockConflict }));
        assert_eq!(serde_json::to_value(&fx.seq).unwrap(), before, "rejected gap edits preserve every media item and caption");
    }
}

#[test]
fn direct_ripple_speed_updates_synced_captions_once() {
    for speed in [0.5, 2.0] {
        let mut fx = Fx::new();
        let track = fx.v(0);
        let clip = fx.put(track, 0, 24, 24);
        fx.put(track, 48, 24, 48);
        fx.seq.track_mut(track).unwrap().sync_lock = false;
        ripple_caption(&mut fx, 20000, 96, 12, false, true);
        ripple_caption(&mut fx, 20010, 96, 12, true, true);
        ripple_caption(&mut fx, 20020, 96, 12, false, false);
        let mut next = fx.next;
        set_speed(&mut fx.seq, clip, speed, false, true, &mut Fx::ctx(&mut next)).unwrap();
        let delta = if speed < 1.0 { 24 } else { -12 };
        assert_eq!(fx.spans(track), vec![(0, 24 + delta), (48 + delta, 24)]);
        assert_eq!(fx.seq.caption_tracks[0].captions[0].start, f(96 + delta));
        assert_eq!(fx.seq.caption_tracks[1].captions[0].start, f(96));
        assert_eq!(fx.seq.caption_tracks[2].captions[0].start, f(96));
        fx.seq.check().unwrap();
    }
}

#[test]
fn ripple_speed_rejects_timeline_overflow_without_panicking_or_mutating() {
    let mut fx = Fx::new();
    let track = fx.v(0);
    let clip = fx.put(track, 48, 24, 24);
    fx.put(track, 96, 24, 96);
    let before = serde_json::to_value(&fx.seq).unwrap();
    let mut next = fx.next;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| set_speed(&mut fx.seq, clip, 1e-300, false, true, &mut Fx::ctx(&mut next))));
    assert!(result.is_ok(), "extreme speed must return an actionable error rather than overflow");
    assert!(result.unwrap().is_err());
    assert_eq!(serde_json::to_value(&fx.seq).unwrap(), before);
}

#[test]
fn move_rejects_locked_source_and_destination_before_any_mixed_placement() {
    for source_locked in [false, true] {
        for insert in [false, true] {
            let mut fx = Fx::new();
            let source = fx.v(0);
            let other_source = fx.v(1);
            let destination = fx.v(2);
            let first = fx.put(source, 0, 24, 24);
            let second = fx.put(other_source, 48, 24, 48);
            fx.seq.track_mut(if source_locked { source } else { destination }).unwrap().locked = true;
            let before = serde_json::to_value(&fx.seq).unwrap();
            let mut next = fx.next;
            let moves = [(second, destination, f(96)), (first, destination, f(24))];
            assert_eq!(
                move_items_with_lineage(&mut fx.seq, &moves, insert, &mut Fx::ctx(&mut next)),
                Err(EditError::Locked),
                "source and destination locks must reject the entire mixed move"
            );
            assert_eq!(serde_json::to_value(&fx.seq).unwrap(), before);
            assert_eq!(next, fx.next, "lock preflight must not allocate or split anything");
        }
    }
}

/// TRM-041: a ripple trim that would overwrite material on a sync-locked track (without the trimmed
/// clip) is limited to the empty room there instead of refused; no room at all still refuses.
#[test]
fn ripple_trim_is_limited_by_sync_locked_tracks() {
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    let a = fx.put(v1, 0, 100, 0);
    fx.put(v1, 100, 20, 0);
    fx.put(a1, 30, 30, 0);
    fx.put(a1, 100, 10, 0);
    let mut n = fx.next;
    let d = trim(&mut fx.seq, a, Edge::Out, TrimMode::Ripple, -f(50), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, -f(40), "A1's later clip can move back 40 frames before it meets the one that stays");
    assert_eq!(fx.spans(v1), vec![(0, 60), (60, 20)]);
    assert_eq!(fx.spans(a1), vec![(30, 30), (60, 10)]);
    // the group (linked) path limits the same way; now A1 has no room left
    assert_eq!(ripple_trim_group(&mut fx.seq, &[a], Edge::Out, -f(5), &mut Fx::ctx(&mut n)), Err(EditError::SyncLockConflict));
    // ripple In: the head moves later by at most the gap after the clip that stays on A1 (it spans the edit)
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    fx.put(v1, 0, 50, 0);
    let b = fx.put(v1, 50, 50, 0);
    fx.put(a1, 0, 55, 0);
    fx.put(a1, 60, 10, 0);
    let mut n = fx.next;
    let d = ripple_trim_group(&mut fx.seq, &[b], Edge::In, f(20), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, f(5));
    assert_eq!(fx.spans(v1), vec![(0, 50), (50, 45)]);
    assert_eq!(fx.spans(a1), vec![(0, 55), (55, 10)]);
    fx.seq.check().unwrap();
    // material ending right at the edit with a gap after it does not block (the gap closes)
    let mut fx = Fx::new();
    let (v1, a1) = (fx.v(0), fx.a(0));
    let a = fx.put(v1, 0, 100, 0);
    fx.put(v1, 100, 20, 0);
    fx.put(a1, 0, 100, 0);
    fx.put(a1, 150, 10, 0);
    let mut n = fx.next;
    for group in [false, true] {
        let mut seq = fx.seq.clone();
        let d = if group {
            ripple_trim_group(&mut seq, &[a], Edge::Out, -f(30), &mut Fx::ctx(&mut n))
        } else {
            trim(&mut seq, a, Edge::Out, TrimMode::Ripple, -f(30), &mut Fx::ctx(&mut n))
        };
        assert_eq!(d, Ok(-f(30)));
        assert_eq!(seq.track(a1).unwrap().items.iter().map(|i| R.frame_at(i.start)).collect::<Vec<_>>(), vec![0, 120]);
    }
}

/// Chat's "let him finish the line" (product decision 2026-11-30): picture, sound and B-roll cut at the same frame without a
/// link grow together and everything after moves, with no gap; shortening the same cut extracts on every sync-locked
/// track, so a spacer or sound effect spanning the cut is shortened instead of refusing (it used to be
/// SyncLockConflict).
#[test]
fn ripple_trim_cut_moves_the_whole_cut_and_keeps_sync() {
    let build = || {
        let mut fx = Fx::new();
        let (v1, v2, v3, a1, a2) = (fx.v(0), fx.v(1), fx.v(2), fx.a(0), fx.a(1));
        let speaker = fx.put(v1, 0, 40, 100);
        fx.put(v1, 40, 60, 500);
        fx.put(v2, 0, 40, 0);
        fx.put(v2, 40, 60, 0);
        fx.put(a1, 0, 40, 100);
        fx.put(a1, 40, 60, 500);
        // a spacer spanning the cut, then a lower third; a sound effect over the cut
        fx.put(v3, 0, 50, 0);
        fx.put(v3, 50, 20, 0);
        fx.put(a2, 35, 10, 0);
        (fx, speaker, [v1, v2, v3, a1, a2])
    };
    let (mut fx, speaker, [v1, v2, v3, a1, a2]) = build();
    let mut n = fx.next;
    // a plain ripple trim of the speaker alone leaves its sound behind: the gap seen on A1
    let mut alone = fx.seq.clone();
    ripple_trim_group(&mut alone, &[speaker], Edge::Out, f(12), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(alone.track(a1).unwrap().items.iter().map(|i| R.frame_at(i.start)).collect::<Vec<_>>(), vec![0, 52], "A1 gap without the cut");
    let d = ripple_trim_cut(&mut fx.seq, speaker, Edge::Out, f(12), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, f(12));
    for t in [v1, v2, a1] {
        assert_eq!(fx.spans(t), vec![(0, 52), (52, 60)], "picture, sound and B-roll grow together, no gap");
    }
    assert_eq!(fx.spans(v3), vec![(0, 50), (62, 20)], "the lower third moves with the words after the cut");
    assert_eq!(fx.spans(a2), vec![(35, 10)], "material spanning the cut stays");
    fx.seq.check().unwrap();
    // shortening: the plain group trim is refused by the spacer spanning the cut; the whole cut extracts instead
    let (mut fx, speaker, [v1, v2, v3, a1, a2]) = build();
    let mut n = fx.next;
    let members = clips_at_cut(&fx.seq, speaker, Edge::Out).unwrap();
    assert_eq!(ripple_trim_group(&mut fx.seq.clone(), &members, Edge::Out, -f(10), &mut Fx::ctx(&mut n)), Err(EditError::SyncLockConflict));
    let d = ripple_trim_cut(&mut fx.seq, speaker, Edge::Out, -f(10), &mut Fx::ctx(&mut n)).unwrap();
    assert_eq!(d, -f(10));
    for t in [v1, v2, a1] {
        assert_eq!(fx.spans(t), vec![(0, 30), (30, 60)], "no gap after shortening");
    }
    assert_eq!(
        fx.spans(v3),
        vec![(0, 30), (30, 10), (40, 20)],
        "the spacer loses the cut span (two touching pieces) and the lower third moves back with the words"
    );
    assert_eq!(fx.spans(a2), vec![(30, 5)], "the sound effect over the cut loses the cut span");
    fx.seq.check().unwrap();
}

/// MC-013: Flatten moves the outer clip's effect keyframes onto the camera pieces so every timeline
/// time evaluates the same value (outer speed 200 %, forward and reversed; camera media offset).
#[test]
fn flatten_retimes_outer_effect_keyframes() {
    use assembly_project::{Keyframe, ParamKind, ParamValue, effect_defs};
    let def = effect_defs().iter().find(|d| !d.intrinsic && d.params.iter().any(|p| matches!(p.kind, ParamKind::Float { .. }))).unwrap();
    let pid = def.params.iter().find(|p| matches!(p.kind, ParamKind::Float { .. })).unwrap().id;
    for reverse in [false, true] {
        let mut fx = Fx::new();
        let mut cam = Track::new(TrackId(1), TrackKind::Video, "cam".into());
        cam.items.push(fx.item(0, 200, 300));
        let mut outer = fx.item(10, 40, 20);
        outer.speed = 2.0;
        outer.reverse = reverse;
        let mut e = def.instance();
        e.params.get_mut(pid).unwrap().keyframes = vec![Keyframe::new(f(30), ParamValue::Float(0.0)), Keyframe::new(f(90), ParamValue::Float(1.0))];
        outer.effects.push(e);
        let mut n = fx.next;
        let pieces = multicam::flatten_items(&outer, &cam, &mut Fx::ctx(&mut n), &mut std::collections::HashMap::new()).unwrap();
        assert_eq!(pieces.len(), 1);
        let p = &pieces[0];
        let val = |it: &TrackItem, t: Tick| it.effect(def.id).unwrap().f64_at(pid, it.effect_time_at(t));
        for k in 0..40 {
            let t = f(10 + k);
            assert!((val(&outer, t) - val(p, t)).abs() < 1e-3, "reverse {reverse} frame {k}: {} vs {}", val(&outer, t), val(p, t));
        }
    }
}
