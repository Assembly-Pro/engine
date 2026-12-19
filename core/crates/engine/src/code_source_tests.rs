use super::*;
use serde_json::json;

fn file(name: &str, text: &str) -> SourceFile {
    SourceFile { name: name.into(), text: text.into() }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("code-source-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("dir");
    d
}

const PAGE: &str = r#"<!doctype html>
<canvas id="cv"></canvas><canvas id="fx"></canvas><canvas id="fg"></canvas>
<script src="v8.js"></script>
<script>
const g = $('fx').getContext('2d');
function paintDots(f) {
  for (let i = 0; i < 100; i++) {
    g.fillRect(i * 9, 5, 4, 4);   // a dot on the grid
  }
  g.globalAlpha = 1;
}
function render(t) {
  $('fg').getContext('2d').clearRect(0, 0, 10, 10);
  drawWave(t);
}
</script>"#;

const LIB: &str = r#"var cv, ctx;
function setup() { cv = document.getElementById('cv'); ctx = cv.getContext('2d'); }
function helper(x) { return x * 2; }
// the audio wave, left to right
function drawWave(t) {
  ctx.clearRect(0, 0, W, H);
  ctx.beginPath();
  for (var x = 0; x < W; x++) {
    var y = H / 2 + Math.sin(x * .02 + t) * bass(t) * 200;   // the waveform
    if (x === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
  }
  ctx.stroke();
}
"#;

#[test]
fn canvas_ids_map_to_the_function_that_paints_them() {
    let files = [file("index.html", PAGE), file("v8.js", LIB)];
    let (e, kind) = excerpt_for_canvas("cv", &files).expect("cv");
    assert_eq!((e.file.as_str(), e.func.as_str(), e.first_line), ("v8.js", "drawWave", 5));
    assert_eq!(e.lines.first().map(String::as_str), Some("function drawWave(t) {"));
    assert_eq!(e.lines.last().map(String::as_str), Some("}"));
    assert_eq!(kind, RevealKind::Wave);
    assert_eq!(e.label(), "v8.js \u{b7} drawWave");
    let (e, kind) = excerpt_for_canvas("fx", &files).expect("fx");
    assert_eq!((e.file.as_str(), e.func.as_str(), e.first_line), ("index.html", "paintDots", 6));
    assert_eq!(kind, RevealKind::Dots);
    // a context only ever used inline: the function around it
    let (e, _) = excerpt_for_canvas("fg", &files).expect("fg");
    assert_eq!(e.func, "render");
    // querySelector('#id') counts too; an unknown canvas has no code
    let q = [file("a.js", "const c = document.querySelector('#bc').getContext('2d');\nfunction draw() {\n  c.strokeRect(1, 1, 2, 2);\n  c.lineTo(3, 4);\n}\n")];
    assert_eq!(excerpt_for_canvas("bc", &q).map(|e| (e.0.func, e.1)), Some(("draw".to_string(), RevealKind::Lines)));
    assert!(excerpt_for_canvas("nope", &files).is_none());
    assert!(excerpt_for_canvas("cv", &[]).is_none());
}

#[test]
fn excerpts_are_capped_and_tidied() {
    let body: String = (0..80).map(|i| format!("\tctx.fillRect({i}, 0, 1, 1); {}\n", "x".repeat(300))).collect();
    let text = format!("var ctx = $('cv').getContext('2d');\nfunction big() {{\n{body}}}\n");
    let (e, _) = excerpt_for_canvas("cv", &[file("big.js", &text)]).expect("big");
    assert_eq!(e.lines.len(), MAX_EXCERPT_LINES);
    assert!(e.lines.iter().all(|l| l.chars().count() <= MAX_LINE_CHARS + 1 && !l.contains('\t')));
    assert_eq!(e.text(2).lines().count(), 2);
}

#[test]
fn kinds_come_from_the_code_and_the_file_name() {
    assert_eq!(detect_kind("analyser.getByteFrequencyData(buf); drawWaveform()", "x.js"), RevealKind::Wave);
    assert_eq!(detect_kind("for (y of grid) put(dither(v))", "x.js"), RevealKind::Dots);
    assert_eq!(detect_kind("ctx.moveTo(0,0); ctx.lineTo(1,1); ctx.stroke()", "x.js"), RevealKind::Lines);
    assert_eq!(detect_kind("return 1", "x.js"), RevealKind::Dissolve);
    assert_eq!(detect_kind("return 1", "dotfield.py"), RevealKind::Dots);
    assert_eq!(RevealKind::Wave.what(), "audio waves");
}

#[test]
fn image_sequences_match_the_script_that_writes_them() {
    let d = tmp("seq");
    std::fs::create_dir_all(d.join("frames")).expect("frames");
    std::fs::create_dir_all(d.join("src")).expect("src");
    let frame = d.join("frames").join("dot_0000.png");
    std::fs::write(&frame, b"png").expect("png");
    // a placement script naming the first frame is not the generator
    std::fs::write(d.join("src").join("a_place.py"), "path = os.path.join(BG, 'frames', 'dot_0000.png')\n").expect("w");
    std::fs::write(
        d.join("src").join("dotfield.py"),
        "import os\n\ndef frame(fi):\n    img = grid(fi)\n    dots = img > .5\n    return img\n\ndef end_frame(fi):\n    return frame(0)\n\nif __name__ == '__main__':\n    for fi in range(10):\n        Image.fromarray(frame(fi)).save(os.path.join(OUT, 'dot_%04d.png' % fi))\n",
    )
    .expect("w");
    let code = sequence_code(&frame).expect("found");
    let e = code.excerpt.as_ref().expect("excerpt");
    assert_eq!((e.file.as_str(), e.func.as_str(), e.first_line), ("dotfield.py", "frame", 3));
    assert_eq!(e.lines.len(), 4);
    assert_eq!(code.kind, RevealKind::Dots);
    // a sequence nothing writes: no code (nothing invented)
    let tex = d.join("frames").join("tex_0000.png");
    std::fs::write(&tex, b"png").expect("png");
    assert!(sequence_code(&tex).is_none());
    assert_eq!(frame_prefix("dot_0000.png"), Some("dot"));
    assert_eq!(frame_prefix("clip.mov"), None);
    assert_eq!(frame_prefix("a1.png"), None);
    let _ = std::fs::remove_dir_all(d);
}

/// A capture folder like the launch video's: a raster canvas, source.json → the page, loaded.json → its scripts.
fn capture(d: &Path, source: Value, loaded: Value) {
    let item = json!({"k": "raster", "key": "#cv|canvas", "tag": "canvas", "w": 1920, "h": 1080, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": 1});
    let text = json!({"k": "text", "key": "#t", "text": "hi", "x": 1, "y": 1});
    let cap = json!({"format": "appa-capture-1", "fps": 30, "frames": [{"items": [item, text]}]});
    std::fs::write(d.join("capture.json"), serde_json::to_vec(&cap).expect("j")).expect("w");
    std::fs::write(d.join("source.json"), serde_json::to_vec(&source).expect("j")).expect("w");
    std::fs::write(d.join("loaded.json"), serde_json::to_vec(&loaded).expect("j")).expect("w");
}

#[test]
fn captures_find_their_canvases_code() {
    let d = tmp("cap");
    let src = d.join("src");
    std::fs::create_dir_all(&src).expect("src");
    std::fs::write(src.join("index.html"), PAGE).expect("w");
    std::fs::write(src.join("v8.js"), LIB).expect("w");
    capture(&d, json!({"path": src.join("index.html")}), json!([src.join("v8.js")]));
    let m = capture_code(&d, None);
    assert_eq!(m.len(), 1, "only the raster canvas");
    let cv = m.get("cv").expect("cv");
    assert_eq!(cv.kind, RevealKind::Wave);
    assert_eq!(cv.excerpt.as_ref().map(|e| e.func.as_str()), Some("drawWave"));
    assert!(cached_entries() >= 1);
    assert_eq!(canvas_id("#cv|canvas"), Some("cv"));
    assert_eq!(canvas_id("#a b|canvas"), None);
    assert_eq!(canvas_id("cv"), None);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn hostile_or_missing_sources_give_no_code_and_never_panic() {
    let d = tmp("hostile");
    // no capture at all
    assert!(capture_code(&d.join("missing"), None).is_empty());
    // garbage capture
    std::fs::write(d.join("capture.json"), b"\xff\xfe{not json").expect("w");
    assert!(capture_code(&d, None).is_empty());
    // a canvas whose page is missing, a directory, too big, binary or unbalanced
    let big = d.join("big.js");
    std::fs::write(&big, vec![b'x'; (MAX_SOURCE_BYTES + 1) as usize]).expect("w");
    let bin = d.join("bin.js");
    std::fs::write(&bin, [0u8, 159, 146, 150, 255, 0, 39, 99, 118, 39, 41, 123, 123, 123]).expect("w");
    let open = d.join("open.js");
    std::fs::write(&open, "var ctx = $('cv').getContext('2d');\nfunction f() { ctx.fillRect(1,1,1,1); \"unterminated { {\n").expect("w");
    for (source, loaded) in [
        (json!({"path": "/definitely/not/here.html"}), json!(["/nope.js"])),
        (json!({"path": d.to_string_lossy()}), json!("not a list")),
        (json!(42), json!([big.to_string_lossy(), bin.to_string_lossy(), 7, null])),
        (json!({"path": open.to_string_lossy()}), json!([open.to_string_lossy(), d.join("../../etc").to_string_lossy()])),
    ] {
        capture(&d, source, loaded);
        let m = capture_code(&d, Some("/also/missing.html"));
        assert!(m.get("cv").is_some(), "the canvas is still code-drawn");
    }
    // the unbalanced one still finds its function (the block never closes: the header line)
    let m = capture_code(&d, None);
    assert_eq!(m.get("cv").and_then(|c| c.excerpt.as_ref()).map(|e| e.func.as_str()), Some("f"));
    // hostile text straight into the matcher
    for text in
        ["", "(((((", "function", "function (", "x = function", "const = () => {", "'cv')", "('cv')", "\u{1F600}('cv').getContext", "def (", "def f(:\n"]
    {
        let _ = excerpt_for_canvas("cv", &[file("h.js", text), file("h.py", text)]);
        let _ = excerpt_for_frames("dot", &[file("h.py", text)]);
        let _ = detect_kind(text, text);
        let _ = frame_prefix(text);
    }
    let deep = "{".repeat(100_000);
    let _ = excerpt_for_canvas("cv", &[file("deep.js", &format!("var ctx = $('cv').getContext('2d');\nfunction f() {deep}\n"))]);
    assert!(sequence_code(Path::new("/no/such/dir/dot_0000.png")).is_none());
    assert!(sequence_code(Path::new("")).is_none());
    release_caches();
    let _ = std::fs::remove_dir_all(d);
}
