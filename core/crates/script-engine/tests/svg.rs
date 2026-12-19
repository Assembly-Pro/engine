//! SVG lane: SVG markup as a code layer's output, animated SVG files frame by frame (the corpus:
//! line-draw logo, bar chart grow, icon morph), SVG images, and three's SVGLoader.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, Frame};

const W: u32 = 200;
const H: u32 = 100;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine(w: u32, h: u32) -> Engine {
    let cfg = EngineConfig {
        width: w,
        height: h,
        fps: 10,
        duration_frames: 100,
        seed: 1,
        assets_dir: crate_dir().join("tests/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(10),
        setup_limit: Duration::from_secs(60),
    };
    Engine::new(cfg).expect("engine starts")
}

fn load(w: u32, h: u32, path: &str, controls: &str) -> Engine {
    let mut e = engine(w, h);
    e.load(&crate_dir().join(path), controls).expect("setup succeeds");
    e
}

fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * f.width + x) * 4) as usize;
    [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
}

fn near(p: [u8; 4], want: [u8; 4]) -> bool {
    p.iter().zip(want).all(|(c, w)| c.abs_diff(w) < 24)
}

#[test]
fn render_returning_svg_or_setting_ctx_svg_is_the_frame() {
    for mode in ["return", "ctx"] {
        // 400x100 clip, 200x100 viewBox: fitted (x2 would overflow) and centered at x 100..300.
        let mut e = load(400, 100, "tests/scripts/svg-output.js", &format!(r#"{{"mode":"{mode}"}}"#));
        let f = e.render(5).expect("frame 5");
        assert_eq!((f.width, f.height), (400, 100));
        assert!(near(px(&f, 150, 50), [255, 0, 0, 255]), "{mode}: bar half grown {:?}", px(&f, 150, 50));
        assert_eq!(px(&f, 250, 50)[3], 0, "{mode}: right of the bar is transparent");
        assert_eq!(px(&f, 50, 50)[3], 0, "{mode}: letterbox is transparent");
        let full = e.render(10).expect("frame 10");
        assert!(near(px(&full, 250, 50), [255, 0, 0, 255]), "{mode}: bar fully grown");
        assert_eq!(e.render(5).expect("again").rgba, f.rgba, "{mode}: frame 5 re-renders identically");
    }
}

#[test]
fn bad_svg_output_is_a_frame_error_and_the_clip_keeps_working() {
    let dir = std::env::temp_dir().join(format!("appa-svg-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let script = dir.join("bad.js");
    std::fs::write(&script, "export function render(f) { return f === 1 ? '<svg' : '<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>'; }")
        .expect("write");
    let mut e = engine(W, H);
    e.load(&script, "{}").expect("load");
    let err = e.render(1).expect_err("frame 1 fails");
    assert!(err.starts_with("failed at frame 1: TypeError: svg output: invalid SVG"), "{err}");
    assert!(e.render(2).is_ok());
}

/// Render the corpus file at `t` seconds through clips/svg-animation.js (fps 10).
fn corpus(file: &str) -> Engine {
    load(W, W, "clips/svg-animation.js", &format!(r#"{{"file":"svg/{file}"}}"#))
}

#[test]
fn corpus_line_draw_logo_stroke_dashoffset() {
    let mut e = corpus("logo-draw.svg");
    // The ring starts at the right (3 o'clock) and draws clockwise; the play mark fades in after 1 s.
    let ring = |f: &Frame, x, y| px(f, x, y)[3] > 200;
    let f0 = e.render(0).expect("frame 0");
    assert!(!ring(&f0, 100, 180) && !ring(&f0, 20, 100), "nothing drawn at 0");
    let f5 = e.render(5).expect("frame 5");
    assert!(ring(&f5, 100, 180), "bottom drawn by half time");
    assert!(!ring(&f5, 100, 20), "top not yet drawn");
    assert_eq!(px(&f5, 100, 100)[3], 0, "mark hidden before 1 s");
    let f13 = e.render(13).expect("frame 13");
    assert!(ring(&f13, 100, 20) && ring(&f13, 20, 100), "ring complete");
    assert!(near(px(&f13, 100, 100), [255, 255, 255, 255]), "mark faded in {:?}", px(&f13, 100, 100));
}

#[test]
fn corpus_bar_chart_grows_from_the_baseline_with_stagger() {
    let mut e = corpus("bar-chart.svg");
    let bar = |f: &Frame, x, y| px(f, x, y)[3] > 200;
    let f0 = e.render(0).expect("frame 0");
    assert!(!bar(&f0, 40, 150) && bar(&f0, 40, 195), "only the baseline at 0");
    let f3 = e.render(3).expect("frame 3");
    assert!(bar(&f3, 40, 180) && !bar(&f3, 160, 100), "first bar growing, third not started");
    let f10 = e.render(10).expect("frame 10");
    assert!(bar(&f10, 40, 95) && bar(&f10, 100, 45) && bar(&f10, 160, 15), "all bars at full height");
    assert!(near(px(&f10, 160, 100), [255, 170, 51, 255]), "nth-child(3) colour {:?}", px(&f10, 160, 100));
}

#[test]
fn corpus_icon_morph_square_to_diamond_with_colour() {
    let mut e = corpus("icon-morph.svg");
    let f0 = e.render(0).expect("frame 0");
    assert!(near(px(&f0, 45, 45), [34, 204, 136, 255]), "square corner {:?}", px(&f0, 45, 45));
    assert_eq!(px(&f0, 100, 15)[3], 0, "no diamond tip yet");
    let f10 = e.render(10).expect("frame 10");
    assert_eq!(px(&f10, 45, 45)[3], 0, "square corner gone");
    assert!(near(px(&f10, 100, 175), [136, 68, 255, 255]), "diamond tip, purple {:?}", px(&f10, 100, 175));
    let f5 = e.render(5).expect("frame 5");
    assert_ne!(f5.rgba, f0.rgba);
    assert_ne!(f5.rgba, f10.rgba);
    assert_eq!(e.render(5).expect("again").rgba, f5.rgba, "deterministic");
}

#[test]
fn unsupported_animation_names_the_problem() {
    let dir = std::env::temp_dir().join(format!("appa-svg-anim-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let script = dir.join("click.js");
    std::fs::write(
        &script,
        r#"export function render(f, ctx) { return ctx.svgAt('<svg xmlns="http://www.w3.org/2000/svg"><rect><animate attributeName="x" begin="click" dur="1s" to="5"/></rect></svg>'); }"#,
    )
    .expect("write");
    let mut e = engine(W, H);
    e.load(&script, "{}").expect("load");
    let err = e.render(0).expect_err("unsupported");
    assert!(err.contains("svg animation: <animate begin=\"click\">: only time offsets and syncbases"), "{err}");
}

#[test]
fn svg_bytes_decode_as_images() {
    let mut e = load(W, H, "tests/scripts/svg-image.js", "{}");
    let f = e.render(0).expect("frame 0");
    assert!(near(px(&f, 100, 50), [0, 255, 0, 255]), "decoded centre {:?}", px(&f, 100, 50));
}

#[test]
fn svg_data_url_texture_in_three() {
    let quad = "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='32' height='32' fill='red'/><rect x='32' width='32' height='32' fill='lime'/><rect y='32' width='32' height='32' fill='blue'/><rect x='32' y='32' width='32' height='32' fill='white'/></svg>";
    let url = format!("data:image/svg+xml,{}", quad.replace('#', "%23"));
    let controls = serde_json::json!({ "url": url, "loader": "texture" }).to_string();
    let mut e = load(128, 128, "tests/scripts/texture.js", &controls);
    let f = e.render(0).expect("frame 0");
    for (x, y, want) in [(32, 32, [255, 0, 0, 255]), (96, 32, [0, 255, 0, 255]), (32, 96, [0, 0, 255, 255]), (96, 96, [255, 255, 255, 255])] {
        assert!(near(px(&f, x, y), want), "({x},{y}) {:?}", px(&f, x, y));
    }
}

#[test]
fn three_svgloader_on_the_xml_domparser() {
    let mut e = load(W, H, "tests/scripts/svgloader.js", "{}");
    let f = e.render(0).expect("frame 0");
    assert!(near(px(&f, 50, 50), [255, 0, 0, 255]), "used rect {:?}", px(&f, 50, 50));
    assert!(near(px(&f, 150, 50), [0, 255, 0, 255]), "css circle {:?}", px(&f, 150, 50));
    assert_eq!(px(&f, 5, 5)[3], 0, "outside the shapes");
}

#[test]
fn code_drawn_svg_chart_example() {
    let mut e = load(320, 180, "clips/svg-chart.js", "{}");
    engine(320, 180).check(&crate_dir().join("clips/svg-chart.js")).expect("passes clip-check");
    let f0 = e.render(0).expect("frame 0");
    let f20 = e.render(20).expect("frame 20");
    let drawn = |f: &Frame| f.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
    assert!(drawn(&f20) > drawn(&f0) * 5, "bars grew: {} -> {}", drawn(&f0), drawn(&f20));
}

/// An inline script as a loaded clip.
fn inline(name: &str, src: &str) -> Engine {
    let dir = std::env::temp_dir().join(format!("appa-svg-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let script = dir.join(format!("{name}.js"));
    std::fs::write(&script, src).expect("write");
    let mut e = engine(W, W);
    e.load(&script, "{}").expect("load");
    e
}

#[test]
fn use_fan_out_bomb_fails_fast_instead_of_hanging() {
    // 8 levels x 10 uses (1e8 rects) ran for minutes inside the op, past every time limit.
    let mut e = inline(
        "bomb",
        r##"export function render() { let s = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><defs><rect id="a0" width="1" height="1"/>';
        for (let i = 1; i < 9; i++) { s += `<g id="a${i}">`; for (let j = 0; j < 10; j++) s += `<use href="#a${i - 1}"/>`; s += '</g>'; }
        return s + '</defs><use href="#a8"/></svg>'; }"##,
    );
    let t = std::time::Instant::now();
    let err = e.render(0).expect_err("too large");
    assert!(err.contains("more than 200000 elements"), "{err}");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[test]
fn svg_image_decode_caps_each_side() {
    // A 0.0001 x 1e11 document passed the old area cap and allocated a 1 x 4294967295 pixmap.
    let mut e = inline(
        "tall",
        r#"export function render(f, ctx) { const i = ctx.decodeImage(new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" width="0.0001" height="100000000000"><rect width="1" height="1"/></svg>'));
        const j = ctx.decodeImage(new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" width="1" height="16000000"/>'));
        if (i.width > 4096 || i.height > 4096 || j.height !== 4096) throw new Error(`${i.width}x${i.height} ${j.width}x${j.height}`);
        return '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>'; }"#,
    );
    let t = std::time::Instant::now();
    e.render(0).expect("decodes within the cap");
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
}

#[test]
fn animated_svg_text_is_drawn() {
    let mut e = inline(
        "text",
        r#"export function render(f, ctx) { return ctx.svgAt(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200"><style>.t{font:bold 40px sans-serif;fill:#fff;animation:fade 1s forwards}@keyframes fade{from{opacity:0}}</style><text x="20" y="100" class="t">Hello</text></svg>`, ctx.time); }"#,
    );
    let opaque = |f: &Frame| f.rgba.chunks_exact(4).filter(|p| p[3] > 200).count();
    assert_eq!(opaque(&e.render(0).expect("frame 0")), 0, "faded out at 0");
    assert!(opaque(&e.render(15).expect("frame 15")) > 500, "text drawn once faded in");
}

/// Security review: the frame size every rasterizer draws at is the host's; a script writing
/// ctx.width/height (or calling the host global itself) cannot change it.
#[test]
fn scripts_cannot_choose_the_frame_size() {
    let mut e = inline(
        "size",
        r#"export function render(f, ctx) { try { ctx.width = 400; ctx.height = 300; } catch {}
        return '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>'; }"#,
    );
    let f = e.render(0).expect("frame");
    assert_eq!((f.width, f.height), (W, W));
    let mut e = inline("host", "export function render(n) { return globalThis.__appaHost.frame(n, true, 'null', 400, 400); }");
    let err = e.render(0).expect_err("the host is not the script's");
    assert!(err.contains("not the script's") || err.contains("is not a function"), "{err}");
    let mut e = inline("host2", "export function render(n) { return globalThis.__appaHost.as('0000000000000000').frame(n, true, 'null', 400, 400); }");
    let err = e.render(0).expect_err("a guessed key");
    assert!(err.contains("not the script's"), "{err}");
}

/// Security review: hostile XML fails with a script error instead of overflowing the helper's
/// stack or running past every time limit inside one op.
#[test]
fn deep_xml_and_syncbase_fan_out_fail_fast() {
    let mut e = inline("deep", "export function render() { new DOMParser().parseFromString('<a>'.repeat(200000) + '</a>'.repeat(200000), 'image/svg+xml'); }");
    let err = e.render(0).expect_err("too deep");
    assert!(err.contains("nested more than"), "{err}");
    let mut e = inline(
        "deep-anim",
        "export function render(f, ctx) { return ctx.svgAt('<svg xmlns=\"http://www.w3.org/2000/svg\">' + '<g>'.repeat(200000) + '</g>'.repeat(200000) + '</svg>', 0); }",
    );
    let err = e.render(0).expect_err("too deep");
    assert!(err.contains("nested more than"), "{err}");
    let mut e = inline(
        "fan",
        r#"export function render(f, ctx) { let s = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"><animate id="a0" attributeName="x" from="0" to="1" begin="0s" dur="1s"/>';
        for (let k = 1; k <= 40; k++) s += `<animate id="a${k}" attributeName="y" from="0" to="1" begin="a${k - 1}.begin;a${k - 1}.end" dur="1s"/>`;
        return ctx.svgAt(s + '</rect></svg>', 1); }"#,
    );
    let t = std::time::Instant::now();
    let err = e.render(0).expect_err("fan-out");
    assert!(err.contains("syncbase references loop"), "{err}");
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
}

/// Security review: nested offscreen groups multiply the memory one SVG draw needs; past the
/// budget the draw is refused before anything is allocated.
#[test]
fn nested_offscreen_groups_past_the_memory_budget_are_refused() {
    let mut e = inline(
        "groups",
        r#"export function render(f, ctx) { ctx.decodeImage(new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" width="4096" height="4096">' + '<g opacity=".5"><rect width="9" height="9"/><rect width="5" height="5"/>'.repeat(64) + '</g>'.repeat(64) + '</svg>'));
        return '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>'; }"#,
    );
    let err = e.render(0).expect_err("over budget");
    assert!(err.contains("the limit is"), "{err}");
}
