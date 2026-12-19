//! Look lane tests (spec 097 items 4, 5, 14).

use assembly_project::{Caption, CaptionStyle, CaptionWordStyle, ClipId, merge_look};
use assembly_time::Tick;
use serde_json::json;

use crate::burn::{Overlay, render_caption_at};
use crate::presets;

pub(crate) fn cap(text: &str) -> Caption {
    let mut c = Caption {
        id: ClipId(1),
        start: Tick(0),
        duration: Tick(254_016_000_000 * 3),
        text: text.into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    };
    c.ensure_words();
    c
}

fn hash(o: &Option<Overlay>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(o) = o {
        (o.x, o.y, o.w, o.h).hash(&mut h);
        o.px.iter().for_each(|v| v.to_bits().hash(&mut h));
    }
    h.finish()
}

/// The three looks `transcript.createCaptions` had before the look format (subtitle, karaoke, social).
pub(crate) fn legacy_styles() -> [(&'static str, CaptionStyle); 3] {
    let d = CaptionStyle::default();
    [
        ("subtitle", d.clone()),
        ("karaoke", CaptionStyle { background: false, outline: 3.0, size: 60.0, highlight: Some([255, 212, 0, 255]), ..d.clone() }),
        ("social", CaptionStyle { background: false, outline: 6.0, size: 84.0, uppercase: true, margin: 0.2, highlight: Some([60, 255, 110, 255]), ..d }),
    ]
}

/// Hashes of renders of the legacy looks, from before the look lane changed the renderer.
pub(crate) fn legacy_hashes(styles: &[(&str, CaptionStyle)]) -> Vec<u64> {
    let texts = ["It costs $5,000. so good \u{1F525}\nsecond line <i>here</i>", "Hello world", "one two three four five six seven"];
    let mut out = Vec::new();
    for (_, st) in styles {
        for t in texts {
            let c = cap(t);
            for (w, h) in [(1920usize, 1080usize), (1080, 1920)] {
                out.push(hash(&render_caption_at(&c, st, None, w, h)));
                for k in [0usize, 2, 4] {
                    if let Some(word) = c.words.get(k) {
                        out.push(hash(&render_caption_at(&c, st, Some(word.start), w, h)));
                    }
                }
            }
        }
    }
    out
}

/// Renders of the three older looks hashed on the base branch before the look renderer replaced the
/// old one (`captions/base-20261120` @ 2943c330): they must stay pixel-identical.
const LEGACY: [u64; 60] = [
    18335480761767546492,
    18335480761767546492,
    18335480761767546492,
    18335480761767546492,
    9393611275329241788,
    9393611275329241788,
    9393611275329241788,
    9393611275329241788,
    7502056547494267022,
    7502056547494267022,
    1615347555980341830,
    1615347555980341830,
    6406147677719239656,
    6406147677719239656,
    6406147677719239656,
    6406147677719239656,
    7564861521663138925,
    7564861521663138925,
    7564861521663138925,
    7564861521663138925,
    3909498053545633629,
    2323572204030475681,
    17695141375736101496,
    4781711962026683718,
    2058726439449926781,
    13206976881224483869,
    2616470962245905105,
    3299560183169888518,
    16405364475703418813,
    16334064988222762979,
    306863072484014994,
    4940372015001993289,
    1181125293401249930,
    12009826315805843205,
    17311283814472476745,
    6892170826618523693,
    3494630989792741300,
    2268080832121324389,
    8010743218684794653,
    9293595152789892202,
    15243932461952703513,
    12003493080007713864,
    3269357645503211333,
    4506751586529725851,
    7954833224316723310,
    1427313072182702379,
    13362386671761084309,
    8558809479416866111,
    12851998169930278803,
    13690525286614697690,
    13505402224195783961,
    2647262472892207776,
    3617899507829866170,
    5410441544823645472,
    17451978815681104693,
    15561515287491430235,
    16957078967726967864,
    7316464244770107292,
    4119607512092872575,
    16835742975912967994,
];

#[test]
fn older_looks_draw_pixel_identical() {
    let h = legacy_hashes(&legacy_styles());
    let diff: Vec<usize> = (0..LEGACY.len()).filter(|&i| h.get(i) != LEGACY.get(i)).collect();
    assert!(diff.is_empty(), "renders that changed: {diff:?}");
}

#[test]
fn bundled_older_presets_draw_like_before() {
    for (i, id) in ["subtitle", "karaoke", "social"].iter().enumerate() {
        let st = presets::look(id, None).unwrap();
        assert_eq!(legacy_hashes(&[(id, st)]), LEGACY[i * 20..i * 20 + 20].to_vec(), "{id}");
    }
}

fn ink(o: &Overlay) -> f32 {
    o.px.chunks(4).map(|p| p[3]).sum()
}

fn count(o: &Overlay, f: impl Fn(&[f32]) -> bool) -> usize {
    o.px.chunks(4).filter(|p| p[3] > 0.5 && f(p)).count()
}

/// Every bundled preset and colourway draws, wide and tall, with and without time.
#[test]
fn every_preset_renders() {
    let mut c = cap("So here's the thing nobody tells you about editing \u{1F525}");
    if let Some(w) = c.words.get_mut(4) {
        w.key = true;
    }
    for p in presets::presets() {
        for v in std::iter::once(None).chain(p.variants.iter().map(|(n, _)| Some(n.as_str()))) {
            let st = p.style(v).unwrap();
            for (w, h) in [(1920, 1080), (1080, 1920), (640, 360)] {
                // times when the page is on screen whatever its animation: entrances hide words until they
                // start (a page entering at 0 is invisible at exactly 0), exits end at the caption end
                let sec = Tick(254_016_000_000);
                let mid = Tick(c.duration.0 / 2);
                let late = Tick(c.duration.0 - sec.0 * 35 / 100);
                for t in [None, Some(mid), c.words.get(4).map(|w| Tick(w.start.0 + sec.0 * 4 / 10)), Some(late)] {
                    let o = render_caption_at(&c, &st, t, w, h).unwrap_or_else(|| panic!("{} {v:?} {w}x{h}", p.id));
                    assert!(ink(&o) > 100.0, "{} {v:?} draws something", p.id);
                    assert_eq!(Some(&o), render_caption_at(&c, &st, t, w, h).as_ref(), "pure function of (caption, look, t)");
                }
            }
        }
    }
}

/// Frame-space box `[x0, y0, x1, y1]` of the pixels that show (alpha > 1 %).
fn shown(o: &Overlay) -> [i32; 4] {
    let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for (j, p) in o.px.chunks(4).enumerate() {
        if p[3] > 0.01 {
            let (x, y) = (o.x + (j % o.w) as i32, o.y + (j / o.w) as i32);
            b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)];
        }
    }
    b
}

fn look(v: serde_json::Value) -> CaptionStyle {
    merge_look(&CaptionStyle { background: false, ..Default::default() }, &v).unwrap()
}

#[test]
fn upcoming_words_dim_and_spoken_words_change() {
    let c = cap("one two three four");
    let st = look(json!({"upcoming": {"opacity": 0.3}, "spoken": {"color": "#ff0000"}}));
    let first = render_caption_at(&c, &st, Some(c.words[0].start), 1920, 1080).unwrap();
    let last = render_caption_at(&c, &st, Some(c.words[3].start), 1920, 1080).unwrap();
    let none = render_caption_at(&c, &st, None, 1920, 1080).unwrap();
    assert!(ink(&first) < ink(&none) * 0.6, "three dim words: {} vs {}", ink(&first), ink(&none));
    let red = |o: &Overlay| count(o, |p| p[0] > 0.5 && p[1] < 0.1);
    assert_eq!(red(&first), 0);
    assert!(red(&last) > 500, "spoken words in red");
    assert_eq!(red(&none), 0, "no time, no states");
}

/// Integration (captions build): a speaker colour (the caption's own `style.color`, set by
/// `captions.colorSpeakers`) is the text colour of every word; word states and key words that set a
/// colour draw over it. Precedence: word's own > key > state (active/upcoming/spoken) > caption
/// (speaker) > track look.
#[test]
fn speaker_colour_shows_under_word_states() {
    let mut c = cap("one two three four");
    c.style.color = Some([0, 255, 0, 255]);
    c.words[3].key = true;
    let st = look(json!({"active": {"color": "#0000ff"}, "key": {"color": "#ff0000"}, "animation": {"in": {"kind": "pop-in"}}}));
    let green = |o: &Overlay| count(o, |p| p[1] > 0.5 && p[0] < 0.1 && p[2] < 0.1);
    let blue = |o: &Overlay| count(o, |p| p[2] > 0.5 && p[0] < 0.1 && p[1] < 0.1);
    let red = |o: &Overlay| count(o, |p| p[0] > 0.5 && p[1] < 0.1 && p[2] < 0.1);
    let o = render_caption_at(&c, &st, Some(c.words[3].start + Tick::from_seconds_f64(0.4)), 1920, 1080).unwrap();
    assert!(green(&o) > 500, "speaker colour on the other words: {}", green(&o));
    assert!(red(&o) > 100, "the key colour wins on the key word: {}", red(&o));
    let o = render_caption_at(&c, &st, Some(c.words[1].start + Tick::from_seconds_f64(0.4)), 1920, 1080).unwrap();
    assert!(blue(&o) > 100 && green(&o) > 100, "the active colour wins on the spoken word only");
    // no speaker colour: nothing green
    c.style.color = None;
    assert_eq!(green(&render_caption_at(&c, &st, None, 1920, 1080).unwrap()), 0);
}

#[test]
fn pill_behind_the_active_word_only() {
    let c = cap("one two three");
    let st = look(json!({"active": {"bg": {"color": "#0000ff", "radius": 0.5}}}));
    let blue = |o: &Overlay| count(o, |p| p[2] > 0.5 && p[0] < 0.1 && p[1] < 0.1);
    let lit = render_caption_at(&c, &st, Some(c.words[1].start), 1920, 1080).unwrap();
    assert!(blue(&lit) > 1500, "{}", blue(&lit));
    assert_eq!(blue(&render_caption_at(&c, &st, None, 1920, 1080).unwrap()), 0);
    // rounded: the pill's corner pixels are clear
    let st_sq = look(json!({"active": {"bg": {"color": "#0000ff"}}}));
    let sq = render_caption_at(&c, &st_sq, Some(c.words[1].start), 1920, 1080).unwrap();
    assert!(blue(&sq) > blue(&lit), "a square box covers its corners");
}

#[test]
fn key_words_get_their_look_and_own_overrides_win() {
    let mut c = cap("buy low sell high");
    c.words[1].key = true;
    let st = look(json!({"key": {"gradient": {"from": "#ffff00", "to": "#ff0000"}, "scale": 1.3}}));
    let warm = |o: &Overlay| count(o, |p| p[0] > 0.5 && p[2] < 0.05);
    let o = render_caption_at(&c, &st, None, 1920, 1080).unwrap();
    assert!(warm(&o) > 300, "gradient key word: {}", warm(&o));
    let plain = render_caption_at(&cap("buy low sell high"), &st, None, 1920, 1080).unwrap();
    assert_eq!(warm(&plain), 0);
    assert!(o.h > plain.h, "the bigger key word grows the overlay");
    // one word's own colour beats the key look
    c.words[1].style = CaptionWordStyle { color: Some([0, 255, 0, 255]), gradient: None, ..Default::default() };
    let st2 = look(json!({"key": {"color": "#ff0000"}}));
    let o = render_caption_at(&c, &st2, None, 1920, 1080).unwrap();
    assert!(count(&o, |p| p[1] > 0.5 && p[0] < 0.1) > 300 && warm(&o) == 0);
}

#[test]
fn word_boxes_leave_gaps_between_words() {
    let c = cap("one two three");
    let line = look(json!({"background": true}));
    let word = look(json!({"background": true, "background_mode": "word", "background_radius": 0.3}));
    let gaps = |o: &Overlay| {
        let y = o.h / 2;
        let row: Vec<f32> = (0..o.w).map(|x| o.px[(y * o.w + x) * 4 + 3]).collect();
        row.windows(2).filter(|p| p[0] > 0.3 && p[1] < 0.05).count()
    };
    let (l, w) = (render_caption_at(&c, &line, None, 1920, 1080).unwrap(), render_caption_at(&c, &word, None, 1920, 1080).unwrap());
    assert!(gaps(&w) >= 3, "{}", gaps(&w));
    assert!(gaps(&l) <= 1);
    let block = look(json!({"background": true, "background_mode": "block"}));
    assert!(render_caption_at(&cap("one\ntwo three four"), &block, None, 1920, 1080).is_some());
}

#[test]
fn glow_shadow_spacing_and_case() {
    let c = cap("Glow");
    let plain = render_caption_at(&c, &look(json!({})), None, 1920, 1080).unwrap();
    let glow = render_caption_at(&c, &look(json!({"glow": {"radius": 12, "color": "#00ffff"}})), None, 1920, 1080).unwrap();
    assert!(glow.w > plain.w + 20 && count(&glow, |p| p[0] < 0.2 && p[2] > 0.3) > 200);
    let soft = render_caption_at(&c, &look(json!({"shadow_offset": [0, 6], "shadow_blur": 8, "shadow_color": "#000000"})), None, 1920, 1080).unwrap();
    assert!(soft.px.chunks(4).any(|p| p[3] > 0.05 && p[3] < 0.5 && p[0] < 0.01), "soft shadow edge");
    let wide = render_caption_at(&c, &look(json!({"letter_spacing": 0.2})), None, 1920, 1080).unwrap();
    assert!(wide.w > plain.w + 30);
    let titled = render_caption_at(&cap("hello wörld"), &look(json!({"case": "title"})), None, 1920, 1080);
    assert_eq!(titled, render_caption_at(&cap("Hello Wörld"), &look(json!({})), None, 1920, 1080));
    let lower = render_caption_at(&cap("HELLO ÉTÉ"), &look(json!({"case": "lower"})), None, 1920, 1080);
    assert_eq!(lower, render_caption_at(&cap("hello été"), &look(json!({})), None, 1920, 1080));
}

/// Spec 097 item 14: a long word shrinks to fit the frame (and the platform safe zone).
#[test]
fn long_words_shrink_to_fit() {
    let word = "Donaudampfschifffahrtsgesellschaftskapit\u{e4}n"; // 41 characters
    let c = cap(word);
    let st = presets::look("social", None).unwrap();
    for (w, h) in [(1080usize, 1920usize), (1920, 1080), (720, 1280)] {
        let b = shown(&render_caption_at(&c, &st, None, w, h).unwrap());
        assert!(b[0] >= 0 && b[2] <= w as i32, "{w}x{h}: {b:?}");
    }
    let tiktok = merge_look(&st, &json!({"platform": "tiktok"})).unwrap();
    let b = shown(&render_caption_at(&c, &tiktok, None, 1080, 1920).unwrap());
    let safe = assembly_project::safe_zone::SafePlatform::TikTok.insets(1080, 1920).rect(1080.0, 1920.0);
    assert!(b[0] as f32 >= safe[0] && b[2] as f32 <= safe[2] && b[1] as f32 >= safe[1] && b[3] as f32 <= safe[3], "{b:?} {safe:?}");
    // short text keeps its size
    let a = render_caption_at(&cap("Hi"), &st, None, 1080, 1920).unwrap();
    let b = render_caption_at(&cap("Hi"), &CaptionStyle { size: st.size, ..st.clone() }, None, 1080, 1920).unwrap();
    assert_eq!(a, b);
    // a whole paragraph in a huge size fits the frame height too
    let big = CaptionStyle { size: 300.0, ..st };
    let b = shown(&render_caption_at(&cap(&"many words here ".repeat(12)), &big, None, 1920, 1080).unwrap());
    assert!(b[0] >= 0 && b[1] >= 0 && b[2] <= 1920 && b[3] <= 1080, "{b:?}");
}

/// Accents and punctuation draw in every preset font (no missing-glyph boxes): the font, or the
/// per-character fallback, has every character.
#[test]
fn accents_and_punctuation_never_draw_boxes() {
    let texts = [
        "\u{bf}D\u{f3}nde est\u{e1} el ni\u{f1}o? \u{a1}Qu\u{e9} a\u{f1}o tan pingüino!",
        "Gr\u{f6}\u{df}e \u{dc}berma\u{df} Stra\u{df}e \u{201e}Zitat\u{201c} \u{2018}curly\u{2019} \u{201c}quotes\u{201d} \u{2014} \u{2013} \u{2026}",
        "Fran\u{e7}ais \u{e0} c\u{f4}t\u{e9} \u{153}uvre na\u{ef}ve \u{c5}ngstr\u{f6}m \u{a3}5 \u{20ac}10",
    ];
    for p in presets::presets() {
        let st = p.style(None).unwrap();
        let face = assembly_text::TextStyle { family: st.font.clone(), style: crate::draw::weight_name(st.weight).into(), size: 60.0, ..Default::default() };
        for t in texts {
            for case in [assembly_project::CaptionCase::None, assembly_project::CaptionCase::Upper] {
                let t = crate::draw::apply_case(t, case);
                let l = assembly_text::layout(&t, &face, &Default::default());
                assert!(l.glyphs.iter().all(|g| g.id != 0), "{}: missing glyph in {t:?}", p.id);
            }
            let b = shown(&render_caption_at(&cap(t), &st, None, 1080, 1920).unwrap());
            assert!(b[0] >= 0 && b[2] <= 1080, "{} {t:?}: {b:?}", p.id);
        }
    }
}

#[test]
fn moved_words_keep_emoji_colour_and_stay_untinted() {
    if assembly_text::fonts::emoji_face().is_none() {
        return;
    }
    let c = cap("so good \u{1F525}");
    let st = look(json!({"active": {"scale": 1.4, "color": "#00ff00"}}));
    let o = render_caption_at(&c, &st, Some(c.words[2].start), 1920, 1080).unwrap();
    let green = count(&o, |p| p[1] > 0.5 && p[0] < 0.1 && p[2] < 0.1);
    let orange = count(&o, |p| p[0] > 0.5 && p[1] < 0.5 && p[2] < 0.2);
    assert_eq!(green, 0, "the lit emoji is not tinted");
    assert!(orange > 300, "the fire is drawn in colour, bigger: {orange}");
}

/// `ASSEMBLY_LOOK_STILLS=<dir>` with `ASSEMBLY_LOOK_FRAME_TALL` / `_WIDE` (RGB PNG frames, 1080x1920
/// and 1920x1080) saves review stills of a few looks over the frames.
#[test]
fn review_stills() {
    let (Some(dir), Some(tall), Some(wide)) = (
        std::env::var_os("ASSEMBLY_LOOK_STILLS").or_else(|| std::env::var_os("FILMCRAFT_LOOK_STILLS")),
        std::env::var_os("ASSEMBLY_LOOK_FRAME_TALL").or_else(|| std::env::var_os("FILMCRAFT_LOOK_FRAME_TALL")),
        std::env::var_os("ASSEMBLY_LOOK_FRAME_WIDE").or_else(|| std::env::var_os("FILMCRAFT_LOOK_FRAME_WIDE")),
    ) else {
        return;
    };
    let load = |p: &std::ffi::OsStr| {
        let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(p).unwrap()));
        let mut r = dec.read_info().unwrap();
        let mut buf = vec![0u8; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut buf).unwrap();
        let ch = info.color_type.samples();
        let px: Vec<f32> = buf[..info.buffer_size()]
            .chunks(ch)
            .flat_map(|p| [0, 1, 2].map(|k| assembly_color::srgb_to_linear(p[k] as f32 / 255.0)).into_iter().chain([1.0]))
            .collect();
        (info.width as usize, info.height as usize, px)
    };
    let shots: [(&str, &str, bool, &str, usize, &[usize]); 6] = [
        ("pill-pop", "pill-pop", true, "Nobody tells you this", 1, &[]),
        ("gradient-key", "gradient-key", true, "You need better choices", 3, &[3]),
        ("neon-glow", "neon-glow", true, "more damn footage \u{1F3A5}", 1, &[]),
        ("dim-karaoke", "dim-karaoke", false, "So here's the thing nobody\ntells you about editing", 4, &[]),
        ("word-box", "word-box", false, "Precios en espa\u{f1}ol: \u{bf}cu\u{e1}nto cuesta?", 2, &[]),
        ("social-yellow", "social:yellow", true, "Gr\u{f6}\u{df}te Stra\u{df}e", 0, &[]),
    ];
    for (name, preset, is_tall, text, lit, keys) in shots {
        let (w, h, mut canvas) = load(if is_tall { &tall } else { &wide });
        let mut c = cap(text);
        for &k in keys {
            c.words[k].key = true;
        }
        let st = presets::look(preset, None).unwrap();
        render_caption_at(&c, &st, Some(c.words[lit].start), w, h).unwrap().composite_onto(&mut canvas, w, h);
        let bytes: Vec<u8> =
            canvas.chunks(4).flat_map(|p| p[..3].iter().map(|v| (assembly_color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8)).collect();
        let f = std::fs::File::create(std::path::Path::new(&dir).join(format!("look-{name}.png"))).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header().unwrap().write_image_data(&bytes).unwrap();
    }
}

#[test]
fn a_bigger_key_word_takes_its_room_in_the_line() {
    // the two widest runs of empty columns between inked ones (the word gaps), narrowest first
    let gaps = |o: &Overlay| {
        let empty: Vec<bool> = (0..o.w).map(|x| (0..o.h).all(|y| o.px[(y * o.w + x) * 4 + 3] < 0.05)).collect();
        let (mut runs, mut run, mut inked) = (Vec::new(), 0usize, false);
        for e in empty {
            if e {
                run += 1;
            } else {
                if inked {
                    runs.push(run);
                }
                (run, inked) = (0, true);
            }
        }
        runs.sort_unstable();
        runs.reverse();
        [runs.get(1).copied().unwrap_or(0), runs.first().copied().unwrap_or(0)]
    };
    let st = look(json!({"background": false, "outline": 0, "shadow": 0, "key": {"scale": 1.6}}));
    let plain = render_caption_at(&cap("mmm nnnn mmm"), &st, None, 1920, 1080).unwrap();
    let mut c = cap("mmm nnnn mmm");
    c.words[1].key = true;
    let o = render_caption_at(&c, &st, None, 1920, 1080).unwrap();
    let (g, word_gap) = (gaps(&o), gaps(&plain)[0]);
    assert!(word_gap > 5 && g[0] * 10 >= word_gap * 7, "both word gaps stay open around the scaled key word: {g:?} vs {word_gap}");
    assert!(o.w as f32 > plain.w as f32 * 1.15, "the line is wider: {} vs {}", o.w, plain.w);
    // the spoken word's state scale still draws over the layout (no reflow while words light up)
    let pop = look(json!({"background": false, "outline": 0, "shadow": 0, "active": {"scale": 1.3}}));
    let lit = render_caption_at(&plain_cap(), &pop, Some(plain_cap().words[1].start), 1920, 1080).unwrap();
    let rest = render_caption_at(&plain_cap(), &pop, None, 1920, 1080).unwrap();
    assert!((lit.w as i64 - rest.w as i64).abs() < (rest.w as i64) / 10, "{} vs {}", lit.w, rest.w);
}

fn plain_cap() -> Caption {
    cap("mmm nnnn mmm")
}
