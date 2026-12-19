//! `graphics.import` on generated Lottie, SVG, PDF, EPS and Photoshop files (no third-party
//! samples). `APPA_IMPORT_SAMPLES=<dir>` also imports every design file under that folder and
//! prints what came in (with `APPA_IMPORT_DUMP=<dir>`, a frame of each as PNG).
use crate::Session;
use assembly_media::FrameRequest;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};
use std::path::PathBuf;

fn dir(case: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("appa-graphic-import-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    s
}

fn import(s: &mut Session, path: &std::path::Path) -> Value {
    s.execute("graphics.import", json!({"path": path.to_string_lossy(), "time": 0})).unwrap()
}

/// The graphic's straight RGBA at `(x, y)` of its composition, at `t` seconds.
fn pixel(s: &Session, r: &Value, t: f64, x: u32, y: u32) -> [u8; 4] {
    let f = s.source(ItemId(r["item"].as_u64().unwrap())).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap();
    let rgba = f.to_rgba8();
    let i = ((y * f.width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let mut out = std::io::Cursor::new(vec![]);
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn b64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            s.push(if k <= c.len() { A[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

#[test]
fn the_import_command_is_on_the_agent_path() {
    let mut s = Session::default();
    let listed = s.execute("command.list", json!({"compact": true})).unwrap();
    assert!(listed.as_array().unwrap().iter().any(|c| c["id"] == "graphics.import"));
    assert!(crate::deprecated::instead("graphics.import").is_none());
}

#[test]
fn lottie_keeps_its_animation_and_embedded_images() {
    let d = dir("lottie");
    let doc = json!({"v":"5.7.0","fr":30,"ip":0,"op":30,"w":200,"h":100,"nm":"Logo",
    "assets":[{"id":"img_0","w":40,"h":40,"e":1,"u":"","p":format!("data:image/png;base64,{}", b64(&png(40, 40, [0, 0, 255])))}],
    "layers":[
        {"ty":4,"nm":"Box","ind":1,"ip":0,"op":30,"st":0,"ks":{"o":{"a":0,"k":100},"r":{"a":0,"k":0},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},
            "p":{"a":1,"k":[{"t":0,"s":[50,50],"i":{"x":[1],"y":[1]},"o":{"x":[0],"y":[0]}},{"t":30,"s":[150,50]}]}},
         "shapes":[{"ty":"rc","nm":"R","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]},"r":{"a":0,"k":0}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}}]},
        {"ty":2,"nm":"Picture","refId":"img_0","ind":2,"ip":0,"op":30,"st":0,"ks":{"o":{"a":0,"k":100},"r":{"a":0,"k":0},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"p":{"a":0,"k":[150,50]}}}
    ]});
    let path = d.join("logo.json");
    std::fs::write(&path, doc.to_string()).unwrap();
    let mut s = session();
    let r = import(&mut s, &path);
    assert_eq!(r["format"], "lottie");
    assert_eq!((r["layers"]["shape"].as_u64(), r["layers"]["picture"].as_u64()), (Some(1), Some(1)), "{r}");
    assert!(r["warnings"].as_array().unwrap().is_empty(), "{r}");
    assert!(d.join("logo assets/img_0.png").is_file(), "the embedded image is saved next to the file");
    // The box moves (keyframes kept) and the image draws.
    assert!(pixel(&s, &r, 0.0, 50, 50)[0] > 200);
    assert!(pixel(&s, &r, 0.0, 150, 50)[2] > 200, "embedded picture");
    assert!(pixel(&s, &r, 0.0, 50, 50) != pixel(&s, &r, 0.9, 50, 50));
}

#[test]
fn svg_comes_in_as_shape_layers_with_its_pictures() {
    let d = dir("svg");
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="200" height="100">
<rect x="0" y="0" width="100" height="100" fill="#ff0000"/>
<image x="120" y="20" width="40" height="40" xlink:href="data:image/png;base64,{}"/>
<circle cx="180" cy="80" r="10" fill="#00ff00"/></svg>"##,
        b64(&png(40, 40, [0, 0, 255]))
    );
    let path = d.join("badge.svg");
    std::fs::write(&path, svg).unwrap();
    let mut s = session();
    let r = import(&mut s, &path);
    assert_eq!(r["format"], "svg");
    assert_eq!((r["layers"]["shape"].as_u64(), r["layers"]["picture"].as_u64()), (Some(2), Some(1)), "{r}");
    assert!(pixel(&s, &r, 0.0, 50, 50)[0] > 200, "red rect");
    assert!(pixel(&s, &r, 0.0, 140, 40)[2] > 200, "picture");
    assert!(pixel(&s, &r, 0.0, 180, 80)[1] > 200, "green circle above the picture");
    // Native layers: renaming one is a motion command (and one undo step).
    let item = r["item"].as_u64().unwrap();
    s.execute("podcast.graphic.command", json!({"item":item,"commands":[{"id":"layer.rename","params":{"layer":"#1","name":"Logo"}}]})).unwrap();
}

/// SVG `<text>`: editable text layers (content, font, size, fill, anchor, position, tspan runs) that draw like the
/// SVG itself; a missing font falls back to the bundled one with a note; text on a path or letter-spaced text is
/// reported (kept as shapes / not imported). The text edits by command and re-renders.
#[test]
fn svg_text_comes_in_as_editable_text_layers() {
    let d = dir("svgtext");
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180">
<rect width="320" height="180" fill="#101418"/>
<text x="160" y="80" font-family="Inter" font-size="40" fill="#ff0000" text-anchor="middle">Hello<tspan fill="#00ff00" font-weight="bold">World</tspan></text>
<text x="10" y="160" font-family="No Such Font, Nope" font-size="20" fill="#ffffff">Small print</text>
<text x="310" y="40" font-size="16" fill="#ffffff" text-anchor="end" transform="rotate(5 310 40)">Tilted</text>
<text x="20" y="120" font-size="16" letter-spacing="4" fill="#ffffff">Spaced</text>
<defs><path id="arc" d="M10 170 Q160 100 310 170"/></defs>
<text font-size="12" fill="#ffffff"><textPath href="#arc">On a path</textPath></text>
</svg>"##;
    let path = d.join("card.svg");
    std::fs::write(&path, svg).unwrap();
    let mut s = session();
    let r = import(&mut s, &path);
    assert_eq!(r["layers"]["text"].as_u64(), Some(3), "{r}");
    let warnings: String = r["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
    assert!(warnings.contains("font \"No Such Font\" is not installed") && warnings.contains("Inter"), "{warnings}");
    assert!(warnings.contains("text on a path"), "{warnings}");
    assert!(warnings.contains("kept as shapes") && warnings.contains("letter spacing"), "{warnings}");
    // the layers hold the text and its look
    let item = r["item"].as_u64().unwrap();
    let spec = s.execute("podcast.graphic.toSpec", json!({"item": item})).unwrap()["spec"].clone();
    let text = spec.to_string();
    assert!(text.contains("HelloWorld") && text.contains("Small print") && text.contains("Tilted"), "{text}");
    // it draws like the SVG drawn as outlines (same fonts, same place), within anti-aliasing (no space between runs
    // here: the outlines drop a run's trailing space, the text layer keeps it)
    let doc = assembly_motion_svg::parse(svg.as_bytes()).unwrap();
    let reference = assembly_motion_svg::rasterize(&doc, 320, 180, 1.0);
    let f = s.source(ItemId(item)).unwrap().video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
    let diff = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| f64::from(x.abs_diff(*y))).sum::<f64>() / a.len() as f64;
    let ref_rgba: Vec<u8> = reference.to_rgba8();
    if let Ok(dump) = std::env::var("APPA_IMPORT_DUMP") {
        image::RgbaImage::from_raw(320, 180, f.clone()).unwrap().save(format!("{dump}/svgtext-import.png")).unwrap();
        image::RgbaImage::from_raw(320, 180, ref_rgba.clone()).unwrap().save(format!("{dump}/svgtext-outlines.png")).unwrap();
    }
    assert!(diff(&f, &ref_rgba) < 1.5, "mean difference {}", diff(&f, &ref_rgba));
    // red "Hello" left of the middle, green bold "World" right of it, on the baseline at y 80
    let px = |x: usize, y: usize| &f[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
    let row: Vec<usize> = (0..320).filter(|x| px(*x, 70)[0] > 200 && px(*x, 70)[1] < 80).collect();
    assert!(!row.is_empty() && *row.last().unwrap() < 160, "{row:?}");
    assert!((160..320).any(|x| px(x, 70)[1] > 200 && px(x, 70)[0] < 80));
    // edit the words through a command: the graphic re-renders with the new text
    s.execute("text.replace", json!({"find": "print", "with": "type", "in": "graphics"})).unwrap();
    let spec = s.execute("podcast.graphic.toSpec", json!({"item": item})).unwrap()["spec"].to_string();
    assert!(spec.contains(r#""text":"Small type""#) && !spec.contains(r#""text":"Small print""#), "{spec}");
    let g = s.source(ItemId(item)).unwrap().video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
    assert!(diff(&f, &g) > 0.05, "the frame changed");
}

#[test]
fn pdf_and_eps_layers_become_shape_layers() {
    let d = dir("pdf");
    let content = "/OC /MC0 BDC\n0 1 0 rg 0 0 200 100 re f\nEMC\n/OC /MC1 BDC\n1 0 0 rg 0 0 50 100 re f\nEMC\n";
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Properties << /MC0 5 0 R /MC1 6 0 R >> >> /Contents 4 0 R >>";
    let pdf = assembly_motion_pdf::write::pdf(
        &[
            (1, "<< /Type /Catalog /Pages 2 0 R >>".into(), None),
            (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(), None),
            (3, page.into(), None),
            (4, "<< >>".into(), Some(content.as_bytes().to_vec())),
            (5, "<< /Type /OCG /Name (Background) >>".into(), None),
            (6, "<< /Type /OCG /Name (Art) >>".into(), None),
        ],
        1,
    );
    let mut s = session();
    for name in ["art.pdf", "art.ai"] {
        let path = d.join(name);
        std::fs::write(&path, &pdf).unwrap();
        let r = import(&mut s, &path);
        assert_eq!(r["layers"]["shape"].as_u64(), Some(2), "{name}: {r}");
        assert_eq!(r["layers"]["picture"].as_u64(), Some(0));
        assert!(pixel(&s, &r, 0.0, 20, 50)[0] > 200 && pixel(&s, &r, 0.0, 150, 50)[1] > 200, "{name}: Art over Background");
    }
    assert_eq!(import(&mut s, &d.join("art.ai"))["format"], "ai");
    let eps = d.join("dot.eps");
    std::fs::write(&eps, "%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 200 100\n0 0 1 setrgbcolor 0 0 100 100 rectfill\n").unwrap();
    let r = import(&mut s, &eps);
    assert_eq!(r["layers"]["shape"].as_u64(), Some(1), "{r}");
    assert!(pixel(&s, &r, 0.0, 50, 50)[2] > 200);
}

#[test]
fn photoshop_text_stays_text_and_pixel_layers_become_pictures() {
    use assembly_motion_psd::Rect;
    use assembly_motion_psd::write::*;
    let d = dir("psd");
    let mut doc = WDoc::new(120, 80);
    doc.layers = vec![
        WLayer::solid("Back", Rect::new(0, 0, 120, 80), [0.0, 0.0, 1.0, 1.0]),
        WLayer::group_end(),
        WLayer::solid("Square", Rect::new(10, 10, 30, 30), [1.0, 0.0, 0.0, 1.0]),
        WLayer::group("Group", true, *b"norm"),
        WLayer::empty("Title", vec![text_block("Hello", [8.0, 70.0], "Inter-Bold", 14.0, [1.0, 1.0, 1.0], 0)]),
    ];
    let path = d.join("poster.psd");
    std::fs::write(&path, assembly_motion_psd::write::write(&doc)).unwrap();
    let mut s = session();
    let r = import(&mut s, &path);
    assert_eq!(r["format"], "psd");
    let l = &r["layers"];
    assert_eq!((l["text"].as_u64(), l["picture"].as_u64(), l["group"].as_u64()), (Some(1), Some(2), Some(1)), "{r}");
    assert!(d.join("poster assets/Square.png").is_file(), "{r}");
    assert!(pixel(&s, &r, 0.0, 20, 20)[0] > 200, "square inside the group");
    assert!(pixel(&s, &r, 0.0, 100, 20)[2] > 200, "background");
}

#[test]
fn other_files_are_refused_with_the_way_in() {
    let d = dir("other");
    let path = d.join("notes.txt");
    std::fs::write(&path, "hello").unwrap();
    let mut s = session();
    let e = s.execute("graphics.import", json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("graphics.newFromFile"), "{e}");
    assert!(s.execute("graphics.import", json!({})).is_err());
}

#[test]
fn designs_over_the_size_limits_say_so_plainly() {
    let d = dir("big");
    let path = d.join("poster.svg");
    std::fs::write(&path, r#"<svg xmlns="http://www.w3.org/2000/svg" width="6000" height="4000"><rect width="10" height="10"/></svg>"#).unwrap();
    let mut s = session();
    let e = s.execute("graphics.import", json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("graphics.import") && !e.contains("podcast.graphic.command"), "{e}");
    assert!(e.contains("6000×4000") && e.contains("4K") && e.contains("Scale it down"), "{e}");
}

/// Real files, when given: `APPA_IMPORT_SAMPLES=<folder>` (searched recursively).
#[test]
fn sample_files() {
    let Some(root) = std::env::var_os("APPA_IMPORT_SAMPLES") else { return };
    let mut files = vec![];
    let mut todo = vec![PathBuf::from(root)];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            let name = p.to_string_lossy().to_string();
            if p.is_dir() && !name.ends_with(" assets") && !name.ends_with("/images") {
                todo.push(p);
            } else if ["json", "lottie", "svg", "pdf", "ai", "eps", "psd"].iter().any(|x| name.to_ascii_lowercase().ends_with(&format!(".{x}"))) {
                files.push(p);
            }
        }
    }
    files.sort();
    let dump = std::env::var_os("APPA_IMPORT_DUMP").map(PathBuf::from);
    for f in files {
        let mut s = session();
        let r = s.execute("graphics.import", json!({"path": f.to_string_lossy(), "time": 0}));
        let line = match &r {
            Ok(r) => {
                if let Some(d) = &dump {
                    let fr = s.source(ItemId(r["item"].as_u64().unwrap())).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(0.5))).unwrap();
                    let name = f.file_name().unwrap().to_string_lossy().to_string();
                    let _ = image::RgbaImage::from_raw(fr.width, fr.height, fr.to_rgba8()).unwrap().save(d.join(format!("{name}.png")));
                }
                let w = r["warnings"].as_array().map(|w| w.len()).unwrap_or(0);
                let first: Vec<String> = r["warnings"].as_array().into_iter().flatten().take(3).map(|w| w.as_str().unwrap_or("").to_string()).collect();
                format!(
                    "OK {} layers {} warnings {w} {first:?}",
                    r["format"],
                    json!({"shape":r["layers"]["shape"],"text":r["layers"]["text"],"picture":r["layers"]["picture"],"group":r["layers"]["group"],"other":r["layers"]["other"]})
                )
            }
            Err(e) => format!("FAIL {e}"),
        };
        eprintln!("SAMPLE {}: {line}", f.display());
    }
}

/// A still design lasts 5 s by default; `seconds` makes it as long as the edit needs (no black after 5 s).
#[test]
fn a_still_design_takes_its_length_from_seconds() {
    let d = dir("seconds");
    let path = d.join("card.svg");
    std::fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="#2050ff"/></svg>"##)
        .unwrap();
    let mut s = session();
    let len = |s: &Session, r: &Value| s.project.item(ItemId(r["item"].as_u64().unwrap())).unwrap().duration().seconds();
    let r = import(&mut s, &path);
    assert!((len(&s, &r) - 5.0).abs() < 0.05, "{}", len(&s, &r));
    let r = s.execute("graphics.import", json!({"path": path.to_string_lossy(), "time": 0, "seconds": 12})).unwrap();
    assert!((len(&s, &r) - 12.0).abs() < 0.05, "{}", len(&s, &r));
    assert_eq!(pixel(&s, &r, 10.0, 160, 90), [32, 80, 255, 255], "still drawn at 10 s");
    let e = s.execute("graphics.import", json!({"path": path.to_string_lossy(), "seconds": 0})).unwrap_err().to_string();
    assert!(e.contains("seconds"), "{e}");
    let _ = std::fs::remove_dir_all(d);
}
