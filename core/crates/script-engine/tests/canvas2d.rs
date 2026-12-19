//! Canvas 2D (js/canvas2d.js + src/canvas2d.rs): the browser CanvasRenderingContext2D API that 2D
//! code layers draw with and 3D scripts use for extra canvases. Each test draws in `render` and
//! checks pixels of the output frame.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, Frame};

const W: u32 = 100;
const H: u32 = 100;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine(name: &str, body: &str, frames: u32) -> Result<(Engine, PathBuf), String> {
    let dir = std::env::temp_dir().join(format!("appa-c2d-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let script = dir.join("c2d.js");
    std::fs::write(&script, body).map_err(|e| e.to_string())?;
    let mut eng = Engine::new(EngineConfig {
        width: W,
        height: H,
        fps: 30,
        duration_frames: frames,
        seed: 1,
        assets_dir: crate_dir().join("tests/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(10),
        setup_limit: Duration::from_secs(30),
    })?;
    eng.load(&script, "{}")?;
    Ok((eng, dir))
}

/// Run `draw` (the body of `render(frame, api)`, with `ctx` = the output 2D context) and return frame 0.
fn draw(name: &str, draw: &str) -> Frame {
    draw_with(name, "", draw).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn draw_with(name: &str, setup: &str, draw: &str) -> Result<Frame, String> {
    let body = format!(
        "let ctx;\nexport async function setup(api) {{ ctx = api.canvas.getContext('2d'); {setup} }}\nexport function render(frame, api) {{ {draw} }}\n"
    );
    let (mut eng, dir) = engine(name, &body, 1000)?;
    let res = eng.render(0);
    let _ = std::fs::remove_dir_all(&dir);
    res
}

fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * f.width + x) * 4) as usize;
    [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
}

fn near(p: [u8; 4], want: [u8; 4], tol: u8) -> bool {
    p.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= tol)
}

#[track_caller]
fn assert_px(f: &Frame, x: u32, y: u32, want: [u8; 4], tol: u8) {
    let p = px(f, x, y);
    assert!(near(p, want, tol), "pixel ({x},{y}) = {p:?}, want {want:?} +-{tol}");
}

/// Columns that have any visible pixel, as (first, last).
fn ink_x(f: &Frame) -> Option<(u32, u32)> {
    let cols: Vec<u32> = (0..f.width).filter(|&x| (0..f.height).any(|y| px(f, x, y)[3] > 0)).collect();
    Some((*cols.first()?, *cols.last()?))
}

#[test]
fn shapes_paths_and_transforms() {
    let f = draw(
        "shapes",
        "ctx.fillStyle = 'red'; ctx.fillRect(0, 0, 10, 10);
         ctx.fillStyle = 'hsl(240, 100%, 50%)'; ctx.beginPath(); ctx.arc(50, 50, 10, 0, Math.PI * 2); ctx.fill();
         ctx.save(); ctx.translate(80, 80); ctx.scale(2, 2); ctx.fillStyle = '#00ff00'; ctx.fillRect(0, 0, 5, 5); ctx.restore();
         ctx.fillStyle = 'white'; ctx.beginPath(); ctx.roundRect(10, 70, 20, 20, 8); ctx.fill();
         ctx.beginPath(); ctx.ellipse(80, 20, 15, 5, 0, 0, Math.PI * 2); ctx.fill();",
    );
    assert_px(&f, 5, 5, [255, 0, 0, 255], 0);
    assert_px(&f, 50, 50, [0, 0, 255, 255], 0);
    assert_px(&f, 89, 89, [0, 255, 0, 255], 0);
    assert_px(&f, 91, 91, [0, 0, 0, 0], 0);
    assert_px(&f, 20, 80, [255, 255, 255, 255], 0);
    assert_eq!(px(&f, 10, 70)[3], 0, "rounded corner is cut");
    assert_eq!(px(&f, 80, 12)[3], 0, "ellipse is flat");
    assert_px(&f, 93, 20, [255, 255, 255, 255], 0);
}

#[test]
fn strokes_scale_with_the_transform_and_dash() {
    let f = draw(
        "strokes",
        "ctx.strokeStyle = 'white'; ctx.lineWidth = 2; ctx.scale(4, 1);
         ctx.beginPath(); ctx.moveTo(5, 10); ctx.lineTo(5, 90); ctx.stroke();
         ctx.setTransform(1, 0, 0, 1, 0, 0); ctx.setLineDash([10, 10]); ctx.lineCap = 'butt';
         ctx.beginPath(); ctx.moveTo(40, 50); ctx.lineTo(100, 50); ctx.stroke();",
    );
    // A 2px line scaled 4x horizontally is 8px wide: x 16..24.
    assert_px(&f, 17, 50, [255, 255, 255, 255], 0);
    assert_px(&f, 23, 50, [255, 255, 255, 255], 0);
    assert_eq!(px(&f, 26, 50)[3], 0);
    assert_eq!(f.rgba[((50 * W + 45) * 4 + 3) as usize], 255, "first dash");
    assert_eq!(f.rgba[((50 * W + 55) * 4 + 3) as usize], 0, "gap");
}

#[test]
fn gradients_and_patterns() {
    let f = draw(
        "gradients",
        "const g = ctx.createLinearGradient(0, 0, 100, 0); g.addColorStop(0, 'black'); g.addColorStop(1, 'white');
         ctx.fillStyle = g; ctx.fillRect(0, 0, 100, 20);
         const r = ctx.createRadialGradient(50, 50, 0, 50, 50, 20); r.addColorStop(0, 'red'); r.addColorStop(1, 'blue');
         ctx.fillStyle = r; ctx.fillRect(25, 25, 50, 50);
         const c = ctx.createConicGradient(0, 50, 90); c.addColorStop(0, 'red'); c.addColorStop(0.5, 'lime'); c.addColorStop(1, 'red');
         ctx.fillStyle = c; ctx.fillRect(30, 80, 40, 20);
         const tile = new OffscreenCanvas(2, 2); const t = tile.getContext('2d');
         t.fillStyle = 'yellow'; t.fillRect(0, 0, 1, 1); t.fillRect(1, 1, 1, 1);
         ctx.imageSmoothingEnabled = false; ctx.fillStyle = ctx.createPattern(tile, 'repeat'); ctx.fillRect(0, 30, 10, 10);",
    );
    assert!(px(&f, 5, 10)[0] < 20 && px(&f, 95, 10)[0] > 235, "linear: {:?} {:?}", px(&f, 5, 10), px(&f, 95, 10));
    assert!(px(&f, 50, 50)[0] > 240, "radial center is red: {:?}", px(&f, 50, 50));
    assert!(px(&f, 50, 72)[2] > 240, "radial edge is blue: {:?}", px(&f, 50, 72));
    // Conic: angle 0 points right (red), angle 180 (left) is lime.
    assert!(px(&f, 32, 91)[1] > 200 && px(&f, 32, 91)[0] < 60, "conic left is lime: {:?}", px(&f, 32, 91));
    assert_px(&f, 0, 30, [255, 255, 0, 255], 0);
    assert_px(&f, 1, 30, [0, 0, 0, 0], 0);
    assert_px(&f, 3, 31, [255, 255, 0, 255], 0);
    let bad = draw_with("bad-stop", "", "ctx.createLinearGradient(0, 0, 1, 1).addColorStop(0, 'nope');").expect_err("bad color stop");
    assert!(bad.contains("SyntaxError") || bad.contains("not a valid color"), "{bad}");
}

#[test]
fn clip_alpha_composite_shadow_filter() {
    let f = draw(
        "compose",
        "ctx.save(); ctx.beginPath(); ctx.rect(0, 0, 50, 50); ctx.clip(); ctx.fillStyle = 'red'; ctx.fillRect(0, 0, 100, 100); ctx.restore();
         ctx.fillStyle = 'blue'; ctx.globalAlpha = 0.5; ctx.fillRect(60, 0, 10, 10); ctx.globalAlpha = 1;
         ctx.globalCompositeOperation = 'destination-out'; ctx.fillRect(10, 10, 10, 10);
         ctx.globalCompositeOperation = 'source-over';
         ctx.shadowColor = 'black'; ctx.shadowOffsetX = 10; ctx.shadowOffsetY = 10; ctx.fillStyle = 'white'; ctx.fillRect(60, 60, 10, 10);
         ctx.shadowColor = 'transparent'; ctx.filter = 'blur(3px)'; ctx.fillRect(20, 70, 10, 10);",
    );
    assert_px(&f, 30, 30, [255, 0, 0, 255], 0);
    assert_px(&f, 55, 30, [0, 0, 0, 0], 0);
    assert_px(&f, 65, 5, [0, 0, 255, 128], 1);
    assert_px(&f, 15, 15, [0, 0, 0, 0], 0);
    assert_px(&f, 65, 65, [255, 255, 255, 255], 0);
    assert_px(&f, 75, 75, [0, 0, 0, 255], 0);
    let edge = px(&f, 18, 75);
    assert!(edge[3] > 0 && edge[3] < 255, "blur spreads past the rect edge: {edge:?}");

    // source-in also clears what is outside the new shape.
    let f = draw(
        "source-in",
        "ctx.fillStyle = 'red'; ctx.fillRect(0, 0, 100, 100); ctx.globalCompositeOperation = 'source-in'; ctx.fillStyle = 'lime'; ctx.fillRect(0, 0, 50, 100);",
    );
    assert_px(&f, 25, 50, [0, 255, 0, 255], 0);
    assert_px(&f, 75, 50, [0, 0, 0, 0], 0);
}

#[test]
fn images_pixels_and_path2d() {
    let f = draw(
        "images",
        "const c = document.createElement('canvas'); c.width = 4; c.height = 4; const x = c.getContext('2d');
         x.fillStyle = 'red'; x.fillRect(0, 0, 2, 4); x.fillStyle = 'blue'; x.fillRect(2, 0, 2, 4);
         ctx.imageSmoothingEnabled = false; ctx.drawImage(c, 0, 0, 40, 40);
         ctx.drawImage(c, 2, 0, 2, 4, 50, 0, 10, 10);
         const id = ctx.getImageData(0, 0, 2, 1);
         const out = ctx.createImageData(1, 1); out.data.set([id.data[0], 255, 0, 255]); ctx.putImageData(out, 99, 99);
         ctx.fillStyle = 'white'; ctx.fill(new Path2D('M60 60 h 20 v 20 h -20 Z'));
         const p = new Path2D(); p.rect(0, 0, 5, 5); ctx.fillStyle = 'lime'; ctx.translate(90, 0); ctx.fill(p);",
    );
    assert_px(&f, 10, 20, [255, 0, 0, 255], 0);
    assert_px(&f, 30, 20, [0, 0, 255, 255], 0);
    assert_px(&f, 55, 5, [0, 0, 255, 255], 0);
    assert_px(&f, 99, 99, [255, 255, 0, 255], 0);
    assert_px(&f, 70, 70, [255, 255, 255, 255], 0);
    assert_px(&f, 92, 2, [0, 255, 0, 255], 0);
}

#[test]
fn decoded_images_bitmaps_and_offscreen() {
    let f = draw_with(
        "bitmaps",
        "const img = new Image(); img.src = 'textures/checker.png'; await img.decode().catch(() => new Promise((r) => (img.onload = r)));
         globalThis.img = img;
         const off = new OffscreenCanvas(10, 10); const o = off.getContext('2d'); o.fillStyle = 'lime'; o.fillRect(0, 0, 10, 10);
         globalThis.bmp = await createImageBitmap(off);",
        "ctx.drawImage(img, 0, 0, 100, 100); ctx.drawImage(bmp, 45, 45);",
    )
    .expect("bitmaps render");
    // checker.png: red / green / blue / white quadrants.
    assert!(near(px(&f, 20, 20), [255, 0, 0, 255], 30), "{:?}", px(&f, 20, 20));
    assert!(near(px(&f, 80, 80), [255, 255, 255, 255], 30), "{:?}", px(&f, 80, 80));
    assert_px(&f, 50, 50, [0, 255, 0, 255], 0);
}

#[test]
fn text_draws_measures_and_aligns() {
    let f = draw(
        "text",
        "ctx.fillStyle = 'white'; ctx.font = 'bold 30px sans-serif'; ctx.textBaseline = 'middle'; ctx.textAlign = 'center'; ctx.fillText('Hi', 50, 50);",
    );
    let (x0, x1) = ink_x(&f).expect("text has ink");
    assert!((50i32 - (x0 as i32 + x1 as i32) / 2).abs() <= 3, "centered: {x0}..{x1}");
    assert!(x1 - x0 > 15, "30px 'Hi' is wider than 15px: {x0}..{x1}");
    let rows: Vec<u32> = (0..H).filter(|&y| (0..W).any(|x| px(&f, x, y)[3] > 0)).collect();
    let mid = (rows[0] + rows[rows.len() - 1]) / 2;
    assert!(mid.abs_diff(50) <= 4, "middle baseline: rows {:?}..{:?}", rows.first(), rows.last());

    // measureText: width grows with the text, maxWidth squeezes, letterSpacing widens.
    let f = draw(
        "measure",
        "ctx.font = '20px sans-serif';
         const a = ctx.measureText('a').width, b = ctx.measureText('aaaa').width;
         const m = ctx.measureText('Hello');
         ctx.letterSpacing = '5px'; const s = ctx.measureText('aaaa').width; ctx.letterSpacing = '0px';
         const ok = a > 5 && Math.abs(b - 4 * a) < 1 && m.actualBoundingBoxAscent > 10 && m.fontBoundingBoxAscent >= m.actualBoundingBoxAscent && s >= b + 15;
         if (!ok) throw new Error(JSON.stringify({ a, b, s, asc: m.actualBoundingBoxAscent, fasc: m.fontBoundingBoxAscent }));
         ctx.fillStyle = 'white'; ctx.fillText('Hello world', 0, 50, 30);",
    );
    let (_, x1) = ink_x(&f).expect("squeezed text has ink");
    assert!(x1 <= 31, "maxWidth 30 squeezes the text: ends at {x1}");
}

#[test]
fn project_and_fontface_fonts() {
    // KenPixel lives in the assets folder (fonts/kenpixel.ttf): found by family name, and by FontFace.
    let f = draw_with(
        "fonts",
        "const ff = new FontFace('Pixel', 'url(fonts/kenpixel.ttf)'); document.fonts.add(ff); await document.fonts.ready;
         if (ff.status !== 'loaded') throw new Error('FontFace did not load');",
        "ctx.font = '20px sans-serif'; const inter = ctx.measureText('Wii').width;
         ctx.font = '20px KenPixel, sans-serif'; const ken = ctx.measureText('Wii').width;
         ctx.font = '20px Pixel'; const alias = ctx.measureText('Wii').width;
         if (!(Math.abs(ken - inter) > 1 && Math.abs(alias - ken) < 0.01)) throw new Error(JSON.stringify({ inter, ken, alias }));
         ctx.fillStyle = 'white'; ctx.fillText('Wii', 10, 50);",
    )
    .expect("fonts resolve");
    assert!(ink_x(&f).is_some());
    let bad = draw_with("bad-font", "new FontFace('X', new Uint8Array([1, 2, 3]));", "").expect_err("not a font");
    assert!(bad.contains("not a TrueType/OpenType font"), "{bad}");
}

#[test]
fn output_canvas_is_fresh_every_frame_and_deterministic() {
    let body = "export function render(frame, api) { const ctx = api.canvas.getContext('2d');
        if (frame === 0) { ctx.fillStyle = 'red'; ctx.globalAlpha = 0.5; ctx.translate(50, 0); }
        ctx.fillRect(0, 0, 10, 10); }";
    let (mut eng, dir) = engine("fresh", body, 10).expect("loads");
    let f0 = eng.render(0).expect("frame 0");
    let f1 = eng.render(1).expect("frame 1");
    let f0b = eng.render(0).expect("frame 0 again");
    let _ = std::fs::remove_dir_all(&dir);
    assert_px(&f0, 55, 5, [255, 0, 0, 128], 1);
    // Frame 1 does not inherit frame 0's pixels, fill color, alpha or transform.
    assert_px(&f1, 5, 5, [0, 0, 0, 255], 0);
    assert_px(&f1, 55, 5, [0, 0, 0, 0], 0);
    assert_eq!(f0.rgba, f0b.rgba);
}

#[test]
fn dropped_canvases_are_freed() {
    // 400 frames x a fresh 1920x1080 canvas = 3.3 GB if nothing were freed (the cap is 2 GB).
    let body = "export function render(frame, api) {
        const c = new OffscreenCanvas(1920, 1080); const x = c.getContext('2d'); x.fillRect(0, 0, 4, 4);
        api.canvas.getContext('2d').drawImage(c, 0, 0); }";
    let (mut eng, dir) = engine("gc", body, 1000).expect("loads");
    for n in 0..400 {
        eng.render(n).unwrap_or_else(|e| panic!("frame {n}: {e}"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hostile_sizes_fail_clearly() {
    let e = draw_with("huge", "", "new OffscreenCanvas(100000, 10).getContext('2d');").expect_err("too large");
    assert!(e.contains("too large"), "{e}");
    let e = draw_with("resize", "", "api.canvas.width = 50;").expect_err("output size is the clip's");
    assert!(e.contains("leave canvas.width/height alone"), "{e}");
}

#[test]
fn a_failed_frame_leaves_nothing_behind() {
    // Frame 1 throws mid-draw with stale pixels, alpha, transform, clip and save stack.
    let body = "export function render(frame, api) { const c = api.canvas.getContext('2d');
        if (frame === 1) { c.fillStyle = 'red'; c.fillRect(0, 0, 100, 100); c.globalAlpha = 0.3; c.save(); c.translate(20, 20);
          c.beginPath(); c.rect(50, 50, 5, 5); c.clip(); throw new Error('boom'); }
        c.fillStyle = 'white'; c.fillRect(0, 0, 10, 10); }";
    let (mut eng, dir) = engine("failed", body, 10).expect("loads");
    let f0 = eng.render(0).expect("frame 0");
    let e = eng.render(1).expect_err("frame 1 throws");
    let f2 = eng.render(2).expect("frame 2");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(e.contains("boom"), "{e}");
    assert_eq!(f0.rgba, f2.rgba);
}

#[test]
fn huge_coordinates_draw_like_a_browser() {
    // tiny-skia aborted the helper past ~1e10 px and drew nothing past ~1e9.
    let f = draw("huge-rect", "ctx.fillStyle = 'white'; ctx.fillRect(-1e10, -1e10, 2e10, 2e10);");
    assert_px(&f, 0, 0, [255, 255, 255, 255], 0);
    assert_px(&f, 99, 99, [255, 255, 255, 255], 0);
    let f = draw("huge-rect-9", "ctx.fillStyle = 'white'; ctx.fillRect(-1e9, -1e9, 2e9, 2e9);");
    assert_px(&f, 50, 50, [255, 255, 255, 255], 0);
    let f = draw("huge-scale", "ctx.fillStyle = 'white'; ctx.scale(1e12, 1e12); ctx.fillRect(0, 0, 1, 1);");
    assert_px(&f, 50, 50, [255, 255, 255, 255], 0);
    // A triangle with two far corners: its corner at (10, 10) is here, everything below-right is inside.
    let f = draw("huge-tri", "ctx.fillStyle = 'white'; ctx.beginPath(); ctx.moveTo(10, 10); ctx.lineTo(1e10, 10); ctx.lineTo(10, 1e10); ctx.fill();");
    assert_px(&f, 50, 50, [255, 255, 255, 255], 0);
    assert_px(&f, 5, 5, [0, 0, 0, 0], 0);
    // A circle of radius 1e7 centred far below: its top edge is a horizontal line at y=50.
    let f = draw("huge-arc", "ctx.fillStyle = 'white'; ctx.beginPath(); ctx.arc(50, 50 + 1e7, 1e7, 0, 2 * Math.PI); ctx.fill();");
    assert_px(&f, 50, 80, [255, 255, 255, 255], 0);
    assert_px(&f, 50, 20, [0, 0, 0, 0], 0);
    let f = draw("huge-arc-15", "ctx.fillStyle = 'white'; ctx.beginPath(); ctx.arc(100, 100, 1e15, 0, 2 * Math.PI); ctx.fill();");
    assert_px(&f, 50, 50, [255, 255, 255, 255], 0);
    let f = draw("huge-line", "ctx.strokeStyle = 'white'; ctx.lineWidth = 4; ctx.moveTo(-1e10, 50); ctx.lineTo(1e10, 50); ctx.stroke();");
    assert_px(&f, 50, 50, [255, 255, 255, 255], 0);
    assert_px(&f, 50, 40, [0, 0, 0, 0], 0);
    let f = draw(
        "huge-clip",
        "ctx.beginPath(); ctx.arc(50, 50, 1e9, 0, 2 * Math.PI); ctx.clip(); ctx.fillStyle = 'white'; ctx.fillRect(0, 0, 10, 10); ctx.clearRect(-1e10, -1e10, 1e10 + 5, 2e10);",
    );
    assert_px(&f, 2, 2, [0, 0, 0, 0], 0);
    assert_px(&f, 8, 8, [255, 255, 255, 255], 0);
}

#[test]
fn bad_arguments_fail_like_a_browser() {
    let e = draw_with("neg-arc", "", "ctx.beginPath(); ctx.arc(10, 10, -5, 0, 7);").expect_err("negative radius");
    assert!(e.contains("IndexSizeError") && e.contains("negative"), "{e}");
    let e = draw_with("image-data", "", "ctx.createImageData(100000, 100000);").expect_err("too large");
    assert!(e.contains("too large"), "{e}");
    let e = draw_with("image-data-20k", "", "ctx.createImageData(20000, 20000);").expect_err("too large");
    assert!(e.contains("too large"), "{e}");
    let e = draw_with("blocked-image", "const i = new Image(); i.src = '../../../../etc/hosts'; await i.decode();", "").expect_err("blocked");
    assert!(e.contains("denied"), "{e}");
    let e = draw_with("empty-canvas", "", "ctx.drawImage(new OffscreenCanvas(0, 0), 0, 0);").expect_err("0x0 source");
    assert!(e.contains("InvalidStateError"), "{e}");
    let f = draw(
        "neg-width",
        "const c = document.createElement('canvas'); c.width = -5; if (c.width !== 300) throw new Error('width ' + c.width);
         c.getContext('2d').fillRect(0, 0, 1, 1); ctx.fillStyle = 'white'; ctx.fillRect(0, 0, 1, 1);",
    );
    assert_px(&f, 0, 0, [255, 255, 255, 255], 0);
}

#[test]
fn one_call_stays_inside_the_time_limit() {
    // The time limit only stops a script between calls, so single calls are bounded.
    let t = std::time::Instant::now();
    let e = draw_with("long-path", "", "ctx.beginPath(); for (let i = 0; i < 3e5; i++) ctx.lineTo(Math.sin(i) * 100, i % 100); ctx.stroke();")
        .expect_err("too many points");
    assert!(e.contains("too long to draw in one call"), "{e}");
    let e = draw_with("long-text", "", "ctx.fillText('lorem ipsum '.repeat(200000), 0, 50);").expect_err("too many chars");
    assert!(e.contains("too long to draw in one call"), "{e}");
    // Text cost is linear (caret stops were quadratic in the line length: ~4 s for this).
    let f = draw(
        "long-measure",
        "if (!(ctx.measureText('lorem ipsum '.repeat(8000)).width > 1e5)) throw new Error('width'); ctx.fillStyle = 'white'; ctx.fillRect(0, 0, 1, 1);",
    );
    assert_px(&f, 0, 0, [255, 255, 255, 255], 0);
    assert!(t.elapsed() < Duration::from_secs(3), "took {:?}", t.elapsed());
}
