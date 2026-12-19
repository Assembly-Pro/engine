//! Motion lane tests (spec 097 items 6, 7, 8).

use assembly_project::{Caption, CaptionMotionKind as K, CaptionStyle, WordState, merge_look};
use assembly_time::Tick;
use serde_json::json;

use crate::burn::{Overlay, render_caption_at};
use crate::look_tests::cap;
use crate::motion::{PoseOrigin, WordPose, emphasis_pose, enter_pose, exit_pose, letter_level, letter_pose, word_pose};

const SEC: i64 = 254_016_000_000;

fn at(s: f64) -> Option<Tick> {
    Some(Tick((s * SEC as f64) as i64))
}

fn look(v: serde_json::Value) -> CaptionStyle {
    merge_look(&CaptionStyle::default(), &v).unwrap()
}

fn anim(slot: &str, m: serde_json::Value) -> CaptionStyle {
    look(json!({"background": false, "outline": 4, "animation": {slot: m}}))
}

/// A 3 s caption whose words start at 0, 0.5, 1.0, ... s and last 0.4 s.
fn timed(text: &str) -> Caption {
    let mut c = cap(text);
    for (k, w) in c.words.iter_mut().enumerate() {
        w.start = Tick(SEC * k as i64 / 2);
        w.end = Tick(SEC * k as i64 / 2 + SEC * 2 / 5);
    }
    c
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

const IN: [&str; 13] = [
    "fade-in",
    "pop-in",
    "bounce-in",
    "scale-in",
    "drop-in",
    "slide-up",
    "slide-down",
    "slide-left",
    "slide-right",
    "blur-in",
    "type-on",
    "wipe-in",
    "glitch-in",
];
const OUT: [&str; 6] = ["fade-out", "pop-out", "scale-out", "slide-down-out", "slide-up-out", "blur-out"];
const ACTIVE: [&str; 6] = ["pop", "bounce", "lift", "wiggle", "shake", "pulse"];
const KEY: [&str; 5] = ["pop", "slam", "shake", "pulse", "wiggle"];

fn kind(name: &str) -> K {
    serde_json::from_value(json!(name)).unwrap()
}

#[test]
fn every_contract_kind_parses_into_its_slot() {
    for (slot, names) in [("in", &IN[..]), ("out", &OUT[..]), ("active", &ACTIVE[..]), ("key", &KEY[..])] {
        for n in names {
            let st = anim(slot, json!({"kind": n}));
            assert!(!st.animation.is_none(), "{slot} {n}");
        }
    }
}

#[test]
fn entrances_start_hidden_or_moved_and_end_at_rest() {
    for n in IN.iter().filter(|n| **n != "type-on") {
        let k = kind(n);
        let p0 = enter_pose(k, 0.0, 1.0, 3);
        assert!(!p0.is_identity(), "{n} at its start");
        assert!(p0.opacity < 1.0 || p0.reveal < 1.0, "{n} starts faded or wiped: {p0:?}");
        assert_eq!(enter_pose(k, 1.0, 1.0, 3), WordPose::IDENTITY, "{n} at its end");
        let mid = enter_pose(k, 0.5, 1.0, 3);
        assert!(mid.opacity > 0.2, "{n} mid-way is visible: {mid:?}");
        // deterministic
        assert_eq!(mid, enter_pose(k, 0.5, 1.0, 3));
    }
    // exact values
    assert!(close(enter_pose(K::FadeIn, 0.5, 1.0, 0).opacity, 0.5));
    let p = enter_pose(K::PopIn, 0.0, 1.0, 0);
    assert!(close(p.scale, 0.4) && close(p.opacity, 0.0));
    // pop-in overshoots a little; bounce-in more, then settles
    let peak = |k: K| (0..100).map(|i| enter_pose(k, i as f32 / 100.0, 1.0, 0).scale).fold(0.0f32, f32::max);
    assert!((1.03..1.12).contains(&peak(K::PopIn)), "{}", peak(K::PopIn));
    assert!((1.12..1.3).contains(&peak(K::BounceIn)), "{}", peak(K::BounceIn));
    assert!((enter_pose(K::BounceIn, 0.9, 1.0, 0).scale - 1.0).abs() < 0.02);
    // scale-in never overshoots
    assert!(peak(K::ScaleIn) <= 1.0);
    assert!(close(enter_pose(K::SlideUp, 0.0, 1.0, 0).dy, 45.0));
    assert!(close(enter_pose(K::SlideDown, 0.0, 2.0, 0).dy, -90.0), "amount doubles the distance");
    assert!(close(enter_pose(K::SlideLeft, 0.0, 1.0, 0).dx, 70.0));
    assert!(close(enter_pose(K::SlideRight, 0.0, 1.0, 0).dx, -70.0));
    assert!(close(enter_pose(K::DropIn, 0.0, 1.0, 0).dy, -70.0));
    assert!(close(enter_pose(K::BlurIn, 0.0, 1.0, 0).blur, 14.0));
    assert!(close(enter_pose(K::WipeIn, 0.5, 1.0, 0).reveal, 0.5));
    let g = enter_pose(K::GlitchIn, 0.0, 1.0, 5);
    assert!(close(g.split, 8.0) && g.dx.abs() <= 14.0);
    assert_ne!(enter_pose(K::GlitchIn, 0.2, 1.0, 5).dx, enter_pose(K::GlitchIn, 0.2, 1.0, 6).dx, "seeded by the word");
    // amount 0 = no motion, still fades
    let z = enter_pose(K::PopIn, 0.0, 0.0, 0);
    assert!(close(z.scale, 1.0) && close(z.opacity, 0.0));
}

#[test]
fn exits_start_at_rest_and_end_gone() {
    for n in OUT {
        let k = kind(n);
        assert_eq!(exit_pose(k, 0.0, 1.0), WordPose::IDENTITY, "{n}");
        assert!(close(exit_pose(k, 1.0, 1.0).opacity, 0.0), "{n} gone at the end");
        assert!(exit_pose(k, 0.5, 1.0).opacity > 0.0, "{n} mid-way");
    }
    assert!(close(exit_pose(K::FadeOut, 0.5, 1.0).opacity, 0.5));
    assert!(close(exit_pose(K::SlideDownOut, 1.0, 1.0).dy, 45.0));
    assert!(close(exit_pose(K::SlideUpOut, 1.0, 1.0).dy, -45.0));
    assert!(close(exit_pose(K::BlurOut, 1.0, 1.0).blur, 14.0));
    assert!(close(exit_pose(K::ScaleOut, 1.0, 1.0).scale, 0.7));
    // pop-out swells before it shrinks
    assert!(exit_pose(K::PopOut, 0.2, 1.0).scale > 1.0 && exit_pose(K::PopOut, 0.95, 1.0).scale < 0.6);
}

#[test]
fn emphasis_shapes() {
    for n in ["pop", "bounce", "lift", "wiggle", "shake", "pulse", "slam"] {
        let k = kind(n);
        assert_eq!(emphasis_pose(k, 0.1, 0.2, 1.0, 0.0, 1), WordPose::IDENTITY, "{n}: no envelope, no motion");
        assert_eq!(emphasis_pose(k, 0.13, 0.2, 1.0, 1.0, 1), emphasis_pose(k, 0.13, 0.2, 1.0, 1.0, 1), "{n} deterministic");
    }
    // pop holds about 18 % bigger
    assert!(close(emphasis_pose(K::Pop, 1.0, 0.15, 1.0, 1.0, 0).scale, 1.18));
    // slam: big to normal, quick
    let s0 = emphasis_pose(K::Slam, 0.0, 0.22, 1.0, 1.0, 0);
    assert!(close(s0.scale, 2.2) && close(s0.opacity, 0.0));
    assert!(close(emphasis_pose(K::Slam, 0.22, 0.22, 1.0, 1.0, 0).scale, 1.0));
    assert!(emphasis_pose(K::Slam, 0.18, 0.22, 1.0, 1.0, 0).scale < 1.0, "a small dip as it lands");
    // bounce hops up and comes back down
    assert!(emphasis_pose(K::Bounce, 0.1, 0.35, 1.0, 1.0, 0).dy < -5.0);
    assert!(emphasis_pose(K::Bounce, 0.35, 0.35, 1.0, 1.0, 0).dy.abs() < 1e-3);
    assert!(close(emphasis_pose(K::Lift, 1.0, 0.12, 1.0, 1.0, 0).dy, -10.0));
    // pulse breathes over its period
    assert!(close(emphasis_pose(K::Pulse, 0.3, 0.6, 1.0, 1.0, 0).scale, 1.1));
    assert!(close(emphasis_pose(K::Pulse, 0.6, 0.6, 1.0, 1.0, 0).scale, 1.0));
    // wiggle and shake stay within their amplitude, scaled by amount
    for i in 0..50 {
        let u = i as f32 * 0.037;
        assert!(emphasis_pose(K::Wiggle, u, 0.3, 2.0, 1.0, 4).rotate.abs() <= 14.0 + 1e-3);
        let s = emphasis_pose(K::Shake, u, 0.08, 1.0, 1.0, 4);
        assert!(s.dx.abs() <= 4.0 + 1e-3 && s.dy.abs() <= 3.0 + 1e-3);
    }
}

#[test]
fn words_enter_when_spoken() {
    let c = timed("one two three four");
    let st = anim("in", json!({"kind": "pop-in"}));
    let pose = |k: usize, t: f64| word_pose(&st, &c, k, 0, None, at(t));
    // before word 2 is spoken it is hidden; it pops in from 1.0 s and is at rest by 1.3 s
    assert!(close(pose(2, 0.99).opacity, 0.0));
    assert!(pose(2, 1.1).opacity > 0.5 && pose(2, 1.1).scale != 1.0);
    assert_eq!(pose(2, 1.31), WordPose::IDENTITY);
    assert_eq!(pose(0, 1.0), WordPose::IDENTITY);
    // without time (thumbnails, layout checks) every word is at rest
    assert_eq!(word_pose(&st, &c, 3, 0, None, None), WordPose::IDENTITY);
    // unit caption: every word together, around the caption centre
    let st = anim("in", json!({"kind": "pop-in", "unit": "caption"}));
    let a = word_pose(&st, &c, 0, 0, None, at(0.1));
    assert_eq!(a, word_pose(&st, &c, 3, 0, None, at(0.1)));
    assert_eq!(a.origin, PoseOrigin::Caption);
    // unit line: the second line starts later (stagger 0.4 x 0.3 s)
    let st = anim("in", json!({"kind": "slide-up", "unit": "line"}));
    assert_eq!(word_pose(&st, &c, 1, 0, None, at(0.0)).origin, PoseOrigin::Line);
    assert!(word_pose(&st, &c, 0, 0, None, at(0.1)).opacity > word_pose(&st, &c, 0, 1, None, at(0.1)).opacity);
    assert!(close(word_pose(&st, &c, 0, 1, None, at(0.11)).opacity, 0.0));
    // duration 0 = the kind's default; a set duration wins
    let st = anim("in", json!({"kind": "fade-in", "duration": 1.0}));
    assert!(close(word_pose(&st, &c, 0, 0, None, at(0.5)).opacity, 0.5));
}

#[test]
fn words_leave_at_the_caption_end() {
    let c = timed("one two three four");
    let st = anim("out", json!({"kind": "fade-out"}));
    let pose = |k: usize, t: f64| word_pose(&st, &c, k, 0, None, at(t));
    assert_eq!(pose(0, 2.5), WordPose::IDENTITY);
    // word by word, 0.04 s apart, the last ending exactly at the end
    assert!(pose(0, 2.85).opacity < pose(3, 2.85).opacity);
    assert!(pose(3, 2.9999).opacity < 0.01);
    // unit caption: all together
    let st = anim("out", json!({"kind": "slide-down-out", "unit": "caption"}));
    assert_eq!(word_pose(&st, &c, 0, 0, None, at(2.85)), word_pose(&st, &c, 3, 0, None, at(2.85)));
}

#[test]
fn active_word_eases_in_and_out() {
    let c = timed("one two three four");
    let st = anim("active", json!({"kind": "lift"}));
    let lit = |k: usize, t: f64| word_pose(&st, &c, k, 0, Some(WordState::of(k, c.active_word(at(t).unwrap()).unwrap())), at(t));
    // word 1 is spoken 0.5..1.0 s: lifted in the middle, eased at both ends (no snap)
    assert!(close(lit(1, 0.75).dy, -10.0));
    assert!(lit(1, 0.51).dy > -3.0, "eases in: {:?}", lit(1, 0.51));
    assert!(lit(1, 0.995).dy > -3.0, "eases out: {:?}", lit(1, 0.995));
    // other words do not move
    assert_eq!(lit(0, 0.75), WordPose::IDENTITY);
    assert_eq!(lit(2, 0.75), WordPose::IDENTITY);
    // amount scales it
    let st2 = anim("active", json!({"kind": "lift", "amount": 2}));
    assert!(close(word_pose(&st2, &c, 1, 0, Some(WordState::Active), at(0.75)).dy, -20.0));
}

#[test]
fn key_words_move_while_on_screen() {
    let mut c = timed("one two three four");
    c.words[2].key = true;
    let st = look(json!({"animation": {"in": {"kind": "fade-in"}, "key": {"kind": "slam"}}}));
    // the key word slams when it appears (spoken at 1.0 s), the others never do
    let p = |k: usize, t: f64| word_pose(&st, &c, k, 0, None, at(t));
    assert!(p(2, 1.02).scale > 1.5);
    assert!(close(p(2, 1.5).scale, 1.0));
    assert!(close(p(1, 0.52).scale, 1.0));
    let st = anim("key", json!({"kind": "pulse"}));
    let scales: Vec<f32> = (0..10).map(|i| word_pose(&st, &c, 2, 0, None, at(0.1 + i as f64 * 0.27)).scale).collect();
    assert!(scales.iter().any(|s| *s > 1.05), "pulses all through the caption: {scales:?}");
}

#[test]
fn type_on_reveals_letters() {
    let c = timed("hello world");
    let st = anim("in", json!({"kind": "type-on", "unit": "letter"}));
    assert!(letter_level(&st));
    let shown = |t: f64| (0..2).map(|k| (0..5).filter(|&i| letter_pose(&st, &c, k, i, at(t)).is_none()).count()).sum::<usize>();
    // 0.045 s per letter across the caption
    assert_eq!(shown(0.0), 1);
    assert_eq!(shown(0.1), 3);
    assert_eq!(shown(0.2), 5);
    assert_eq!(shown(0.44), 10);
    assert!((0..20).all(|i| shown(i as f64 * 0.025) <= shown(i as f64 * 0.025 + 0.025)), "never un-types");
    // unit word: each word types when it is spoken
    let st = anim("in", json!({"kind": "type-on"}));
    assert!(letter_pose(&st, &c, 1, 0, at(0.49)).is_some());
    assert!(letter_pose(&st, &c, 1, 0, at(0.5)).is_none());
    assert!(letter_pose(&st, &c, 1, 4, at(0.6)).is_some());
    assert!(letter_pose(&st, &c, 1, 4, at(0.69)).is_none());
    // other entrances with unit letter: letters one after another
    let st = anim("in", json!({"kind": "pop-in", "unit": "letter"}));
    let a = letter_pose(&st, &c, 0, 0, at(0.1)).map_or(1.0, |p| p.opacity);
    let b = letter_pose(&st, &c, 0, 4, at(0.1)).map_or(1.0, |p| p.opacity);
    assert!(a > b, "{a} {b}");
    // no letter poses for word-level entrances
    assert!(letter_pose(&anim("in", json!({"kind": "pop-in"})), &c, 0, 0, at(0.0)).is_none());
}

fn render(c: &Caption, st: &CaptionStyle, t: f64, w: usize, h: usize) -> Option<Overlay> {
    render_caption_at(c, st, at(t), w, h)
}

fn ink(o: &Option<Overlay>) -> f32 {
    o.as_ref().map_or(0.0, |o| o.px.chunks(4).map(|p| p[3]).sum())
}

#[test]
fn rendering_is_a_pure_function_of_time() {
    let mut c = timed("Nobody tells you this \u{1F525} part");
    c.words[2].key = true;
    let looks = [
        json!({"in": {"kind": "pop-in"}, "active": {"kind": "shake"}, "key": {"kind": "slam"}, "out": {"kind": "blur-out"}}),
        json!({"in": {"kind": "type-on", "unit": "letter"}, "active": {"kind": "wiggle"}}),
        json!({"in": {"kind": "glitch-in"}, "key": {"kind": "pulse"}}),
        json!({"in": {"kind": "wipe-in", "unit": "line"}, "out": {"kind": "pop-out"}}),
        json!({"in": {"kind": "blur-in", "unit": "caption"}, "active": {"kind": "bounce"}}),
        json!({"in": {"kind": "slide-up", "unit": "letter"}, "active": {"kind": "pop"}}),
    ];
    for a in looks {
        let st = look(json!({"outline": 4, "animation": a, "active": {"color": "#ffd400"}}));
        for t in [0.0, 0.07, 0.6, 1.11, 2.0, 2.93] {
            let first = render(&c, &st, t, 1080, 1920);
            // render other times in between: nothing carries over
            let _ = render(&c, &st, 2.5 - t, 1080, 1920);
            let again = render(&c, &st, t, 1080, 1920);
            assert!(first.as_ref().map(|o| (o.x, o.y, o.w, o.h, &o.px)) == again.as_ref().map(|o| (o.x, o.y, o.w, o.h, &o.px)), "{a} at {t}");
        }
    }
}

#[test]
fn entrances_change_what_is_drawn() {
    let c = timed("one two three four");
    let still = ink(&render(&c, &CaptionStyle::default(), 0.1, 1920, 1080));
    for n in IN {
        let st = look(json!({"animation": {"in": {"kind": n}}}));
        // at 0.1 s only the first word is (partly) in
        let early = ink(&render(&c, &st, 0.1, 1920, 1080));
        let late = ink(&render(&c, &st, 2.5, 1920, 1080));
        assert!(early < late, "{n}: {early} vs {late}");
        assert!(late > still * 0.5, "{n} ends fully drawn");
    }
}

#[test]
fn pop_and_slam_never_leave_the_frame() {
    // a long word nearly as wide as the frame, slammed and popped at the strongest amount
    let mut c = timed("Unbelievably extraordinary");
    c.words[0].key = true;
    c.words[1].key = true;
    for a in [
        json!({"in": {"kind": "pop-in", "amount": 3}, "key": {"kind": "slam", "amount": 3}}),
        json!({"in": {"kind": "bounce-in", "amount": 3, "unit": "caption"}, "active": {"kind": "pop", "amount": 3}}),
        json!({"in": {"kind": "slide-left", "amount": 3}, "key": {"kind": "shake", "amount": 3}}),
    ] {
        for (w, h, platform) in [(1080usize, 1920usize, Some("tiktok")), (1080, 1920, None), (1920, 1080, None)] {
            let mut v = json!({"size": 120, "outline": 6, "animation": a});
            if let Some(p) = platform {
                v["platform"] = json!(p);
            }
            let st = look(v);
            for t in [0.0, 0.02, 0.05, 0.1, 0.2, 0.5, 0.52, 0.55, 0.6, 1.0, 2.0] {
                let Some(o) = render(&c, &st, t, w, h) else { continue };
                for (j, p) in o.px.chunks(4).enumerate() {
                    if p[3] > 0.05 {
                        let (x, y) = (o.x + (j % o.w) as i32, o.y + (j / o.w) as i32);
                        assert!(x >= 0 && y >= 0 && x < w as i32 && y < h as i32, "{a} {w}x{h} at {t}: ink at {x},{y}");
                    }
                }
            }
        }
    }
}

#[test]
fn moving_emoji_keep_their_colour() {
    if assembly_text::fonts::emoji_face().is_none() {
        return;
    }
    let c = timed("so good \u{1F525}");
    let count = |o: &Overlay, f: &dyn Fn(&[f32]) -> bool| o.px.chunks(4).filter(|p| p[3] > 0.5 && f(&[p[0] / p[3], p[1] / p[3], p[2] / p[3]])).count();
    for a in [
        json!({"in": {"kind": "glitch-in"}}),
        json!({"in": {"kind": "pop-in"}}),
        json!({"active": {"kind": "shake", "amount": 2}}),
        json!({"in": {"kind": "wipe-in"}}),
    ] {
        let st = look(json!({"background": false, "color": "#00ff00", "animation": a}));
        // the fire is word 2, spoken at 1.0 s: mid-entrance and at rest
        for t in [1.25, 1.6] {
            let o = render(&c, &st, t, 1920, 1080).unwrap();
            let orange = count(&o, &|p| p[0] > 0.5 && p[1] < 0.5 && p[2] < 0.2);
            assert!(orange > 100, "{a} at {t}: the fire is drawn in colour ({orange})");
        }
    }
}

#[test]
fn twelve_animated_words_render_fast_enough() {
    let mut c = cap("one two three four five six\nseven eight nine ten eleven twelve");
    c.duration = Tick(SEC * 3);
    for (k, w) in c.words.iter_mut().enumerate() {
        w.start = Tick(SEC * k as i64 / 5);
        w.end = Tick(SEC * k as i64 / 5 + SEC / 6);
        w.key = k % 4 == 1;
    }
    let base = look(json!({"outline": 4, "background": false}));
    let animated =
        look(json!({"outline": 4, "background": false, "animation": {"in": {"kind": "pop-in"}, "active": {"kind": "bounce"}, "key": {"kind": "pulse"}}}));
    let time = |st: &CaptionStyle, t: f64| {
        let n = 8;
        let s = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(render(&c, st, t, 1920, 1080));
        }
        s.elapsed().as_secs_f64() / n as f64
    };
    // at 1.3 s: half the words are popping/bouncing/pulsing, the rest are hidden (entering later)
    let (a, b) = (time(&base, 1.3), time(&animated, 1.3));
    // after all have entered: every word moved (pulse on keys, bounce on the spoken one)
    let (c2, d2) = (time(&base, 2.5), time(&animated, 2.5));
    eprintln!(
        "12-word caption render: static {:.2} ms, animated {:.2} ms at 1.3 s; static {:.2} ms, animated {:.2} ms at 2.5 s",
        a * 1e3,
        b * 1e3,
        c2 * 1e3,
        d2 * 1e3
    );
    let letters = look(json!({"outline": 4, "background": false, "animation": {"in": {"kind": "pop-in", "unit": "letter"}}}));
    eprintln!("letter-by-letter pop-in at 0.5 s: {:.2} ms", time(&letters, 0.5) * 1e3);
    // generous bound for noisy CI machines; the measured ratio is in the lane doc
    assert!(b < a * 3.0 + 0.002 && d2 < c2 * 3.0 + 0.002);
}

/// `ASSEMBLY_MOTION_STILLS=<dir>` with `ASSEMBLY_LOOK_FRAME_TALL` (an RGB PNG frame, 1080x1920)
/// saves contact strips (4 frames across an animation, side by side, half size) for review.
#[test]
fn motion_contact_strips() {
    let (Some(dir), Some(tall)) = (
        std::env::var_os("ASSEMBLY_MOTION_STILLS").or_else(|| std::env::var_os("FILMCRAFT_MOTION_STILLS")),
        std::env::var_os("ASSEMBLY_LOOK_FRAME_TALL").or_else(|| std::env::var_os("FILMCRAFT_LOOK_FRAME_TALL")),
    ) else {
        return;
    };
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&tall).unwrap()));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0u8; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    let ch = info.color_type.samples();
    let (w, h) = (info.width as usize, info.height as usize);
    let frame: Vec<f32> = buf[..info.buffer_size()]
        .chunks(ch)
        .flat_map(|p| [0, 1, 2].map(|k| assembly_color::srgb_to_linear(p[k] as f32 / 255.0)).into_iter().chain([1.0]))
        .collect();
    let mut c = timed("Nobody tells you this part");
    c.words[2].key = true;
    let base = crate::presets::look("pill-pop", None).unwrap();
    let strips: [(&str, serde_json::Value, [f64; 4]); 6] = [
        ("pop-in", json!({"in": {"kind": "pop-in"}}), [1.0, 1.06, 1.12, 1.3]),
        ("type-on", json!({"in": {"kind": "type-on", "unit": "letter"}}), [0.1, 0.3, 0.6, 1.2]),
        ("bounce-in-caption", json!({"in": {"kind": "bounce-in", "unit": "caption"}}), [0.04, 0.12, 0.25, 0.6]),
        ("slam-key", json!({"key": {"kind": "slam"}, "in": {"kind": "fade-in"}}), [1.0, 1.05, 1.12, 1.3]),
        ("glitch-in", json!({"in": {"kind": "glitch-in", "unit": "caption"}}), [0.03, 0.1, 0.2, 0.4]),
        ("wipe-blur-out", json!({"in": {"kind": "wipe-in", "unit": "line", "duration": 0.6}, "out": {"kind": "blur-out"}}), [0.15, 0.4, 2.8, 2.9]),
    ];
    let (sw, sh) = (w / 2, h / 2);
    for (name, a, times) in strips {
        let mut st = merge_look(&merge_look(&base, &json!({"animation": null})).unwrap(), &json!({"animation": a})).unwrap();
        st.preset.clear();
        let mut strip = vec![0u8; sw * 4 * sh * 3];
        for (n, t) in times.iter().enumerate() {
            let mut canvas = frame.clone();
            if let Some(o) = render(&c, &st, *t, w, h) {
                o.composite_onto(&mut canvas, w, h);
            }
            for y in 0..sh {
                for x in 0..sw {
                    let p = &canvas[((y * 2) * w + x * 2) * 4..][..4];
                    let d = (y * sw * 4 + n * sw + x) * 3;
                    for k in 0..3 {
                        strip[d + k] = (assembly_color::linear_to_srgb(p[k].clamp(0.0, 1.0)) * 255.0).round() as u8;
                    }
                }
            }
        }
        let f = std::fs::File::create(std::path::Path::new(&dir).join(format!("motion-{name}.png"))).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), (sw * 4) as u32, sh as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header().unwrap().write_image_data(&strip).unwrap();
    }
}
