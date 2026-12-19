//! The bundled preset library (spec 097 items 10, 11; docs/captions-lanes/presets.md): every preset and
//! colourway draws its own text in its own fonts (bundled faces only, no fallback face, no synthetic
//! bold or slant), and an env-gated contact sheet renders every preset over a real frame for review.

use assembly_captions::burn::render_caption_at;
use assembly_captions::draw::weight_name;
use assembly_captions::presets;
use assembly_project::{Caption, CaptionCase, CaptionStyle, ClipId};
use assembly_text::{ParagraphStyle, TextStyle, fonts, layout::layout_uncached};
use assembly_time::Tick;

const SAMPLE: &str = "So here's the thing: nobody tells you about editing, $5,000!";

fn style_name(weight: u16, italic: bool) -> String {
    match (weight_name(weight), italic) {
        (n, false) => n.to_string(),
        ("Regular", true) => "Italic".into(),
        (n, true) => format!("{n} Italic"),
    }
}

/// Every (family, weight, italic) a look draws with: the base font, and each word state / key look.
fn faces(s: &CaptionStyle) -> Vec<(String, u16, bool)> {
    let base = (s.font.clone(), s.weight, s.italic);
    let mut out = vec![base.clone()];
    if s.highlight.is_some() && s.active.is_empty() {
        out.push((s.font.clone(), 700, s.italic)); // the older shorthand draws the spoken word bold
    }
    for w in [&s.upcoming, &s.active, &s.spoken, &s.key] {
        out.push((w.font.clone().unwrap_or(base.0.clone()), w.weight.unwrap_or(base.1), w.italic.unwrap_or(base.2)));
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn every_preset_draws_its_text_in_its_own_fonts() {
    fonts::disable_system_fonts(); // bundled faces only, as on any machine
    for p in presets::presets() {
        for v in std::iter::once(None).chain(p.variants.iter().map(|(n, _)| Some(n.as_str()))) {
            let s = p.style(v).unwrap();
            let text = match s.case {
                CaptionCase::Upper => SAMPLE.to_uppercase(),
                CaptionCase::Lower => SAMPLE.to_lowercase(),
                _ if s.uppercase => SAMPLE.to_uppercase(),
                _ => SAMPLE.to_string(),
            };
            for (family, weight, italic) in faces(&s) {
                let style = style_name(weight, italic);
                let r = assembly_text::resolve(&family, &style);
                let face = fonts::face(r.face);
                assert!(!r.missing && face.info.family == family, "{} {v:?}: {family} is bundled", p.id);
                assert!(!r.synth_bold && !r.synth_italic, "{} {v:?}: {family} {style} is a real face, not synthesised", p.id);
                let st = TextStyle { family: family.clone(), style: style.clone(), size: 64.0, ..Default::default() };
                let l = layout_uncached(&text, &st, &ParagraphStyle::default());
                assert!(!l.missing_font, "{} {v:?}: {family} {style}", p.id);
                let bad: String = text.chars().filter(|c| *c != ' ' && !face.has_char(*c)).collect();
                assert!(bad.is_empty(), "{} {v:?}: {family} {style} falls back for {bad:?}", p.id);
                assert!(l.glyphs.iter().all(|g| g.id != 0 && g.face == r.face), "{} {v:?}: {family} {style} draws every glyph itself", p.id);
            }
        }
    }
}

/// The library spans the vibes it is picked by: every tag is used, every preset fits a frame shape.
#[test]
fn tags_cover_the_vocabulary_and_platforms() {
    let all = presets::presets();
    assert!(all.len() >= 80, "{} presets", all.len());
    for t in presets::TAGS {
        assert!(all.iter().any(|p| p.tags.iter().any(|g| g == t)), "no preset is tagged {t}");
    }
    for p in all {
        assert!(p.tags.iter().any(|t| t == "vertical" || t == "landscape"), "{} names a frame shape", p.id);
        assert!(p.name.chars().next().is_some_and(|c| c.is_uppercase() || c.is_ascii_digit()), "{} has a display name", p.id);
    }
}

// ---------------------------------------------------------------- contact sheet (env-gated)

/// Sample page words; word 2 ("choice") is the key word.
const LINE: [&str; 8] = ["This", "one", "choice", "changes", "how", "you", "edit", "forever"];
const KEY: usize = 2;

/// The first page the preset's page rules would show around the key word, its line breaks, and
/// which word on it is being spoken.
fn page(s: &CaptionStyle) -> (String, usize, usize) {
    let max_words = s.group.max_words.map(|n| n as usize).unwrap_or(usize::MAX).max(1);
    let per_line = s.group.max_chars.unwrap_or(42) as usize;
    let lines = s.group.lines.unwrap_or(2).max(1) as usize;
    let start = if max_words >= 3 { 0 } else { KEY + 1 - max_words };
    let mut out: Vec<Vec<&str>> = vec![Vec::new()];
    for w in LINE[start..].iter().take(max_words) {
        let cur = out.last().map(|l| l.iter().map(|x| x.len() + 1).sum::<usize>()).unwrap_or(0);
        if cur > 0 && cur + w.len() > per_line {
            if out.len() == lines {
                break;
            }
            out.push(Vec::new());
        }
        if let Some(l) = out.last_mut() {
            l.push(w);
        }
    }
    let text = out.iter().map(|l| l.join(" ")).collect::<Vec<_>>().join("\n");
    let key = KEY - start;
    let active = if key > 0 { key - 1 } else { 0 };
    (text, key, active)
}

fn cap(text: &str) -> Caption {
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

fn load(p: &std::ffi::OsStr) -> (usize, usize, Vec<f32>) {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(p).unwrap()));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0u8; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    let ch = info.color_type.samples();
    let px = buf[..info.buffer_size()]
        .chunks(ch)
        .flat_map(|p| [0, 1, 2].map(|k| assembly_color::srgb_to_linear(p[k] as f32 / 255.0)).into_iter().chain([1.0]))
        .collect();
    (info.width as usize, info.height as usize, px)
}

/// `ASSEMBLY_PRESET_STILLS=<dir>` with `ASSEMBLY_PRESET_FRAME_TALL` / `_WIDE` (RGB PNG frames,
/// 1080x1920 and 1920x1080) writes `<dir>/<tall|wide>/<id>[~variant].png` (half size) of every preset
/// and colourway over the frames, mid-page with the key word showing. `gen/sheet.py` in the lane dir
/// tiles them into contact sheets.
#[test]
fn preset_stills() {
    let (Some(dir), Some(tall), Some(wide)) = (
        std::env::var_os("ASSEMBLY_PRESET_STILLS").or_else(|| std::env::var_os("FILMCRAFT_PRESET_STILLS")),
        std::env::var_os("ASSEMBLY_PRESET_FRAME_TALL").or_else(|| std::env::var_os("FILMCRAFT_PRESET_FRAME_TALL")),
        std::env::var_os("ASSEMBLY_PRESET_FRAME_WIDE").or_else(|| std::env::var_os("FILMCRAFT_PRESET_FRAME_WIDE")),
    ) else {
        return;
    };
    for (shape, frame) in [("tall", &tall), ("wide", &wide)] {
        let (w, h, base) = load(frame);
        let out = std::path::Path::new(&dir).join(shape);
        std::fs::create_dir_all(&out).unwrap();
        for p in presets::presets() {
            for v in std::iter::once(None).chain(p.variants.iter().map(|(n, _)| Some(n.as_str()))) {
                let s = p.style(v).unwrap();
                let (text, key, _) = page(&s);
                let mut c = cap(&text);
                if let Some(k) = c.words.get_mut(key) {
                    k.key = true;
                }
                // with motion a word enters when it is spoken: speak the page quickly (0.12 s a word) and take the
                // still 0.6 s after the last word starts, so every word is in, the key word shows and the last
                // word is the spoken one (exits start no earlier than 2.6 s)
                let step = Tick::from_seconds_f64(0.12).0;
                let n = c.words.len() as i64;
                for (k, wd) in c.words.iter_mut().enumerate() {
                    wd.start = Tick(k as i64 * step);
                    wd.end = Tick(if k as i64 + 1 == n { c.duration.0 } else { (k as i64 + 1) * step });
                }
                let t = Some(Tick((n - 1).max(0) * step + Tick::from_seconds_f64(0.6).0));
                let mut canvas = base.clone();
                if let Some(o) = render_caption_at(&c, &s, t, w, h) {
                    o.composite_onto(&mut canvas, w, h);
                }
                // half size (2x2 box filter), sRGB
                let (hw, hh) = (w / 2, h / 2);
                let mut bytes = Vec::with_capacity(hw * hh * 3);
                for y in 0..hh {
                    for x in 0..hw {
                        for k in 0..3 {
                            let at = |xx: usize, yy: usize| canvas[(yy * w + xx) * 4 + k];
                            let v = (at(2 * x, 2 * y) + at(2 * x + 1, 2 * y) + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1)) / 4.0;
                            bytes.push((assembly_color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8);
                        }
                    }
                }
                let name = match v {
                    Some(v) => format!("{}~{v}.png", p.id),
                    None => format!("{}.png", p.id),
                };
                let f = std::fs::File::create(out.join(name)).unwrap();
                let mut enc = png::Encoder::new(std::io::BufWriter::new(f), hw as u32, hh as u32);
                enc.set_color(png::ColorType::Rgb);
                enc.write_header().unwrap().write_image_data(&bytes).unwrap();
            }
        }
    }
}

/// `ASSEMBLY_PRESET_MOTION=<dir>` with `ASSEMBLY_PRESET_FRAME_TALL` (RGB PNG, 1080x1920) writes
/// `<dir>/motion-<preset>.png`: 4 moments (half size, left to right) of a real preset's own animation,
/// timed from the key word's start (or the page start for `type-on`), for review.
#[test]
fn preset_motion_strips() {
    let (Some(dir), Some(tall)) = (
        std::env::var_os("ASSEMBLY_PRESET_MOTION").or_else(|| std::env::var_os("FILMCRAFT_PRESET_MOTION")),
        std::env::var_os("ASSEMBLY_PRESET_FRAME_TALL").or_else(|| std::env::var_os("FILMCRAFT_PRESET_FRAME_TALL")),
    ) else {
        return;
    };
    let (w, h, base) = load(&tall);
    // (preset, from the key word's start?, seconds)
    let strips: [(&str, bool, [f64; 4]); 4] = [
        ("bold-business", true, [0.02, 0.1, 0.18, 0.4]),
        ("journal", false, [0.15, 0.4, 0.7, 1.4]),
        ("one-word-slam", true, [0.01, 0.05, 0.1, 0.35]),
        ("kids", true, [0.04, 0.14, 0.28, 0.6]),
    ];
    let (sw, sh) = (w / 2, h / 2);
    for (id, from_key, times) in strips {
        let s = presets::look(id, None).unwrap();
        let (text, key, _) = page(&s);
        let mut c = cap(&text);
        if let Some(k) = c.words.get_mut(key) {
            k.key = true;
        }
        let at = if from_key { c.words.get(key).map(|x| x.start).unwrap_or(Tick(0)) } else { Tick(0) };
        let mut strip = vec![0u8; sw * 4 * sh * 3];
        for (n, t) in times.iter().enumerate() {
            let mut canvas = base.clone();
            if let Some(o) = render_caption_at(&c, &s, Some(Tick(at.0 + Tick::from_seconds_f64(*t).0)), w, h) {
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
        std::fs::create_dir_all(&dir).unwrap();
        let f = std::fs::File::create(std::path::Path::new(&dir).join(format!("motion-{id}.png"))).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), (sw * 4) as u32, sh as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header().unwrap().write_image_data(&strip).unwrap();
    }
}
