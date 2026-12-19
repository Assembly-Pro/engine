//! OBJ materials (`.mtl`) through `scene3d.import` (`clips/model.js`): each case is a small OBJ + MTL
//! (+ tiny PNG textures) written here, rendered as a still, and compared with the same model written
//! as glTF through the glTF path. Equivalent materials must look the same (pixel stats). Ignored by
//! default: needs the `appa-scene-helper` binary and a GPU (`docs/scene3d.md`).
//!
//! `real_world_obj_models_import_with_materials` also renders CC0 OBJ models kept outside git
//! (`$APPA_OBJ_MODELS`, a folder of `<name>/<model>.obj`); it skips when that is not set.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_engine::Session;
use assembly_project::{Project, SequenceSettings};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};

const SIDE: u32 = 96;

fn dir(name: &str) -> PathBuf {
    let d = assembly_testkit::workspace_root().join("target/export-tests").join(format!("scene3d-obj-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// One primitive: an OBJ `usemtl` group / a glTF primitive. UVs in OBJ convention (v up).
struct Prim {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    /// sRGB vertex colours, as written in the OBJ (`v x y z r g b`); empty = none
    col: Vec<[f32; 3]>,
    tris: Vec<[u16; 3]>,
    mat: &'static str,
}

/// A 2x2 quad facing +z, `x0..x0 + w` wide.
fn quad(x0: f32, w: f32, mat: &'static str) -> Prim {
    let (x1, y0, y1) = (x0 + w, -1.0, 1.0);
    Prim {
        pos: vec![[x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 0.0], [x0, y1, 0.0]],
        nrm: vec![[0.0, 0.0, 1.0]; 4],
        uv: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        col: vec![],
        tris: vec![[0, 1, 2], [0, 2, 3]],
        mat,
    }
}

fn obj_text(prims: &[Prim], mtllib: Option<&str>) -> String {
    let mut s = mtllib.map(|m| format!("mtllib {m}\n")).unwrap_or_default();
    let mut base = 1;
    for p in prims {
        for (i, v) in p.pos.iter().enumerate() {
            match p.col.get(i) {
                Some(c) => s += &format!("v {} {} {} {} {} {}\n", v[0], v[1], v[2], c[0], c[1], c[2]),
                None => s += &format!("v {} {} {}\n", v[0], v[1], v[2]),
            }
        }
        for t in &p.uv {
            s += &format!("vt {} {}\n", t[0], t[1]);
        }
        for n in &p.nrm {
            s += &format!("vn {} {} {}\n", n[0], n[1], n[2]);
        }
        s += &format!("usemtl {}\n", p.mat);
        for t in &p.tris {
            let k = |i: u16| base + i as usize;
            s += &format!("f {0}/{0}/{0} {1}/{1}/{1} {2}/{2}/{2}\n", k(t[0]), k(t[1]), k(t[2]));
        }
        base += p.pos.len();
    }
    s
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// The same prims as glTF (one mesh, a primitive each, `materials` in `names` order) with one `.bin`.
fn write_gltf(path: &Path, prims: &[Prim], names: &[&str], materials: Vec<Value>, images: &[&str]) {
    let (mut bin, mut views, mut accessors, mut primitives) = (Vec::<u8>::new(), vec![], vec![], vec![]);
    let mut push = |bytes: Vec<u8>, count: usize, ty: &str, comp: u32, extra: Value| -> usize {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len()}));
        bin.extend(bytes);
        let mut a = json!({"bufferView": views.len() - 1, "componentType": comp, "count": count, "type": ty});
        if let (Value::Object(a), Value::Object(e)) = (&mut a, extra) {
            a.extend(e);
        }
        accessors.push(a);
        accessors.len() - 1
    };
    let f32s = |v: &mut dyn Iterator<Item = f32>| v.flat_map(f32::to_le_bytes).collect::<Vec<u8>>();
    for p in prims {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in &p.pos {
            for i in 0..3 {
                lo[i] = lo[i].min(v[i]);
                hi[i] = hi[i].max(v[i]);
            }
        }
        let n = p.pos.len();
        let pos = push(f32s(&mut p.pos.iter().flatten().copied()), n, "VEC3", 5126, json!({"min": lo, "max": hi}));
        let nrm = push(f32s(&mut p.nrm.iter().flatten().copied()), n, "VEC3", 5126, json!({}));
        // glTF v runs down
        let uv = push(f32s(&mut p.uv.iter().flat_map(|t| [t[0], 1.0 - t[1]])), n, "VEC2", 5126, json!({}));
        let mut attrs = json!({"POSITION": pos, "NORMAL": nrm, "TEXCOORD_0": uv});
        if !p.col.is_empty() {
            attrs["COLOR_0"] = json!(push(f32s(&mut p.col.iter().flatten().map(|c| srgb_to_linear(*c))), n, "VEC3", 5126, json!({})));
        }
        let idx: Vec<u8> = p.tris.iter().flatten().flat_map(|i| i.to_le_bytes()).collect();
        let indices = push(idx, p.tris.len() * 3, "SCALAR", 5123, json!({}));
        let material = names.iter().position(|m| *m == p.mat).unwrap();
        primitives.push(json!({"attributes": attrs, "indices": indices, "material": material}));
    }
    let bin_name = format!("{}.bin", path.file_stem().unwrap().to_string_lossy());
    std::fs::write(path.with_file_name(&bin_name), &bin).unwrap();
    let mut gltf = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": primitives}], "materials": materials,
        "buffers": [{"uri": bin_name.replace(' ', "%20"), "byteLength": bin.len()}], "bufferViews": views, "accessors": accessors,
    });
    if !images.is_empty() {
        gltf["images"] = json!(images.iter().map(|u| json!({"uri": u})).collect::<Vec<_>>());
        gltf["textures"] = json!((0..images.len()).map(|i| json!({"source": i, "sampler": 0})).collect::<Vec<_>>());
        gltf["samplers"] = json!([{}]);
    }
    std::fs::write(path, gltf.to_string()).unwrap();
}

/// A glTF material with the values the .mtl means (colours given in sRGB, as in the .mtl).
fn pbr(kd: [f32; 3], alpha: f32, rough: f32) -> Value {
    let lin = kd.map(srgb_to_linear);
    let mut m = json!({"pbrMetallicRoughness": {"baseColorFactor": [lin[0], lin[1], lin[2], alpha], "metallicFactor": 0.0, "roughnessFactor": rough}});
    if alpha < 1.0 {
        m["alphaMode"] = json!("BLEND");
    }
    m
}

fn png(path: &Path, w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 3]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::RgbImage::from_fn(w, h, |x, y| image::Rgb(px(x, y))).save(path).unwrap();
}

/// Four coloured quadrants (orientation shows): rows run top-down in the image.
fn quadrants(path: &Path) {
    png(path, 8, 8, |x, y| match (x < 4, y < 4) {
        (true, true) => [230, 40, 40],
        (false, true) => [40, 200, 60],
        (true, false) => [40, 70, 230],
        (false, false) => [240, 240, 240],
    });
}

/// A wavy surface as a tangent-space normal map (tilts in x, changing every 4 px).
fn bumpy_normals(path: &Path) {
    png(path, 16, 16, |x, _| if (x / 4) % 2 == 0 { [218, 128, 218] } else { [38, 128, 218] });
}

/// Import `model`, load its controls, export frame 0. Returns (RGBA pixels, import answer).
fn still(model: &Path) -> (Vec<u8>, Value) {
    let out = model.with_extension("").with_file_name(format!("out-{}", model.file_name().unwrap().to_string_lossy()));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let mut p = Project::new("obj materials");
    let seq = p.new_sequence("s", SequenceSettings { width: SIDE, height: SIDE, frame_rate: FrameRate::FPS_30, ..Default::default() }, 1, 0, None);
    let mut s = Session::default();
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    let r = s.execute("scene3d.import", json!({"path": model.to_string_lossy(), "frames": 1, "place": true})).unwrap();
    s.execute("scene3d.reload", json!({"item": r["item"]})).unwrap();
    let path = out.join("Still").to_string_lossy().to_string();
    s.execute("file.exportMedia", json!({"preset": "PNG Sequence", "sequence": seq.0, "path": path, "wait": true})).unwrap();
    let events = format!("{:?}", s.drain_events());
    assert!(!events.contains("Export warning"), "{}: {events}", model.display());
    let f = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|x| x == "png")).expect("a frame");
    let src = assembly_media::open_bytes("f.png", std::fs::read(f).unwrap().into(), &[]).unwrap();
    (src.video_frame(assembly_media::FrameRequest { time: Tick::ZERO, scale: 1.0 }).unwrap().to_rgba8(), r)
}

/// Mean absolute difference per colour channel (0-255) and per-channel means of `a` and `b`.
fn diff(a: &[u8], b: &[u8]) -> (f64, [f64; 3], [f64; 3]) {
    assert_eq!(a.len(), b.len());
    let n = (a.len() / 4) as f64;
    let (mut d, mut ma, mut mb) = (0.0, [0.0; 3], [0.0; 3]);
    for (pa, pb) in a.chunks(4).zip(b.chunks(4)) {
        for c in 0..3 {
            d += (pa[c] as f64 - pb[c] as f64).abs();
            ma[c] += pa[c] as f64 / n;
            mb[c] += pb[c] as f64 / n;
        }
    }
    (d / (n * 3.0), ma, mb)
}

/// The OBJ still matches the glTF still (mean difference under `tol` levels of 255) and differs from
/// the plain grey OBJ (the materials did something).
fn same(case: &str, obj: &Path, gltf: &Path, grey: &[u8], tol: f64) -> Value {
    let (a, r) = still(obj);
    let (b, _) = still(gltf);
    let (d, ma, mb) = diff(&a, &b);
    let (g, ..) = diff(&a, grey);
    eprintln!("{case}: obj vs gltf mean |diff| {d:.2} (obj rgb {ma:.1?}, gltf rgb {mb:.1?}); vs grey {g:.1}");
    assert!(d < tol, "{case}: OBJ and glTF stills differ by {d:.2} (obj {ma:.1?}, gltf {mb:.1?})");
    assert!(g > 4.0, "{case}: the OBJ still looks like the grey model ({g:.2})");
    r
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn obj_materials_render_like_the_same_gltf() {
    let d = dir("cases");
    let rough = (2.0f32 / 52.0).sqrt(); // Ns 50
    // the grey reference: no mtllib at all (behaves exactly as before this change)
    let grey_obj = d.join("grey/grey.obj");
    std::fs::create_dir_all(grey_obj.parent().unwrap()).unwrap();
    std::fs::write(&grey_obj, obj_text(&[quad(-1.0, 2.0, "m")], None)).unwrap();
    let (grey, r) = still(&grey_obj);
    assert!(r.get("warnings").is_none(), "{r}");

    // A material file that is missing: the import says so and the model renders exactly as with no mtllib.
    let c = d.join("nomtl");
    std::fs::create_dir_all(&c).unwrap();
    std::fs::write(c.join("m.obj"), obj_text(&[quad(-1.0, 2.0, "m")], Some("gone.mtl"))).unwrap();
    let (px, r) = still(&c.join("m.obj"));
    assert!(r["warnings"].to_string().contains("gone.mtl"), "{r}");
    assert_eq!(diff(&px, &grey).0, 0.0, "a missing .mtl renders like no .mtl");

    let case = |name: &str| {
        let c = d.join(name);
        std::fs::create_dir_all(&c).unwrap();
        c
    };

    // Kd + Ks/Ns (-> roughness) + per-face groups: two materials on one object.
    let c = case("kd groups");
    std::fs::write(c.join("m.mtl"), "newmtl red\nKd 0.8 0.2 0.1\nKs 0.5 0.5 0.5\nNs 50\nnewmtl blue\nKd 0.1 0.3 0.9\nKs 0 0 0\n").unwrap();
    let prims = [quad(-1.0, 1.0, "red"), quad(0.0, 1.0, "blue")];
    std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
    write_gltf(&c.join("m.gltf"), &prims, &["red", "blue"], vec![pbr([0.8, 0.2, 0.1], 1.0, rough), pbr([0.1, 0.3, 0.9], 1.0, 1.0)], &[]);
    same("Kd + Ns + two groups", &c.join("m.obj"), &c.join("m.gltf"), &grey, 1.5);

    // map_Kd relative to the .mtl (which sits in a subfolder), with a space and a backslash in the path.
    let c = case("map kd");
    std::fs::create_dir_all(c.join("mats")).unwrap();
    quadrants(&c.join("mats/tex dir/checker one.png"));
    std::fs::write(c.join("mats/m.mtl"), "newmtl t\nKd 1 1 1\nmap_Kd -bm 1 tex dir\\checker one.png\n").unwrap();
    let prims = [quad(-1.0, 2.0, "t")];
    std::fs::write(c.join("m.obj"), obj_text(&prims, Some("mats/m.mtl"))).unwrap();
    let mut m = pbr([1.0, 1.0, 1.0], 1.0, 1.0);
    m["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index": 0});
    write_gltf(&c.join("m.gltf"), &prims, &["t"], vec![m], &["mats/tex%20dir/checker%20one.png"]);
    let r = same("map_Kd (subfolder, space, backslash)", &c.join("m.obj"), &c.join("m.gltf"), &grey, 1.5);
    assert!(r.get("warnings").is_none(), "{r}");

    // A missing texture: the import says so, the model keeps the flat Kd colour.
    let c = case("missing tex");
    std::fs::write(c.join("m.mtl"), "newmtl t\nKd 0.2 0.7 0.3\nmap_Kd nowhere.png\n").unwrap();
    std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
    write_gltf(&c.join("m.gltf"), &prims, &["t"], vec![pbr([0.2, 0.7, 0.3], 1.0, 1.0)], &[]);
    let r = same("missing map_Kd -> flat colour", &c.join("m.obj"), &c.join("m.gltf"), &grey, 1.5);
    assert!(r["warnings"].to_string().contains("nowhere.png"), "{r}");

    // Opacity: `d 0.5` and `Tr 0.5` (Tr = 1 - d) both match a BLEND glTF at alpha 0.5.
    for (name, line) in [("d", "d 0.5"), ("tr", "Tr 0.5")] {
        let c = case(&format!("opacity {name}"));
        std::fs::write(c.join("m.mtl"), format!("newmtl t\nKd 0.9 0.9 0.2\n{line}\n")).unwrap();
        std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
        write_gltf(&c.join("m.gltf"), &prims, &["t"], vec![pbr([0.9, 0.9, 0.2], 0.5, 1.0)], &[]);
        same(&format!("opacity {line}"), &c.join("m.obj"), &c.join("m.gltf"), &grey, 1.5);
    }

    // Emissive (Ke, sRGB) on a dark base.
    let c = case("emissive");
    std::fs::write(c.join("m.mtl"), "newmtl t\nKd 0.05 0.05 0.05\nKe 0.2 0.8 0.3\n").unwrap();
    std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
    let mut m = pbr([0.05, 0.05, 0.05], 1.0, 1.0);
    m["emissiveFactor"] = json!([0.2, 0.8, 0.3].map(srgb_to_linear));
    write_gltf(&c.join("m.gltf"), &prims, &["t"], vec![m], &[]);
    same("Ke", &c.join("m.obj"), &c.join("m.gltf"), &grey, 1.5);

    // Normal maps: `norm`, and `map_Bump` naming a normal map (what many exporters write), both like
    // a glTF normalTexture; a height map in `map_Bump` loads as a bump map (it changes the shading).
    for (name, line) in [("norm", "norm bumpy_normal.png"), ("map_bump", "map_Bump -bm 1.0 bumpy_normal.png")] {
        let c = case(name);
        bumpy_normals(&c.join("bumpy_normal.png"));
        std::fs::write(c.join("m.mtl"), format!("newmtl t\nKd 0.7 0.7 0.7\nKs 0.5 0.5 0.5\nNs 50\n{line}\n")).unwrap();
        std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
        let mut m = pbr([0.7, 0.7, 0.7], 1.0, rough);
        m["normalTexture"] = json!({"index": 0});
        write_gltf(&c.join("m.gltf"), &prims, &["t"], vec![m], &["bumpy_normal.png"]);
        same(&format!("normal map via {name}"), &c.join("m.obj"), &c.join("m.gltf"), &grey, 2.0);
    }
    let c = case("height");
    png(&c.join("height.png"), 16, 16, |x, _| [((x % 4) * 80) as u8; 3]);
    std::fs::write(c.join("m.mtl"), "newmtl t\nKd 0.7 0.7 0.7\nmap_Bump height.png\n").unwrap();
    std::fs::write(c.join("flat.mtl"), "newmtl t\nKd 0.7 0.7 0.7\n").unwrap();
    std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
    std::fs::write(c.join("flat.obj"), obj_text(&prims, Some("flat.mtl"))).unwrap();
    let (bumped, r) = still(&c.join("m.obj"));
    assert!(r.get("warnings").is_none(), "{r}");
    let (flat, _) = still(&c.join("flat.obj"));
    let (bd, ..) = diff(&bumped, &flat);
    eprintln!("height map in map_Bump: vs no bump mean |diff| {bd:.2}");
    assert!(bd > 0.5, "a height map changes the shading ({bd:.2})");

    // Vertex colours (`v x y z r g b`) times a white Kd, like glTF COLOR_0.
    let c = case("vertex colours");
    std::fs::write(c.join("m.mtl"), "newmtl t\nKd 1 1 1\n").unwrap();
    let mut p = quad(-1.0, 2.0, "t");
    p.col = vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 0.0]];
    let prims = [p];
    std::fs::write(c.join("m.obj"), obj_text(&prims, Some("m.mtl"))).unwrap();
    write_gltf(&c.join("m.gltf"), &prims, &["t"], vec![pbr([1.0, 1.0, 1.0], 1.0, 1.0)], &[]);
    same("vertex colours", &c.join("m.obj"), &c.join("m.gltf"), &grey, 1.5);

    let _ = std::fs::remove_dir_all(&d);
}

/// Real CC0 OBJ models kept outside git: `$APPA_OBJ_MODELS/<name>/*.obj` (with their .mtl and
/// textures). Each imports without warnings and renders with colour (not the grey default).
#[test]
#[ignore = "needs the appa-scene-helper binary, a GPU and $APPA_OBJ_MODELS"]
fn real_world_obj_models_import_with_materials() {
    let Some(root) = std::env::var_os("APPA_OBJ_MODELS").map(PathBuf::from).filter(|p| p.is_dir()) else {
        eprintln!("skipped: set APPA_OBJ_MODELS to a folder of CC0 OBJ models");
        return;
    };
    let mut models: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter_map(|e| std::fs::read_dir(e.path()).ok())
        .flat_map(|rd| rd.flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("obj"))))
        .collect();
    models.sort();
    assert!(!models.is_empty(), "no models in {}", root.display());
    for m in models {
        let (px, r) = still(&m);
        assert!(r.get("warnings").is_none(), "{}: {r}", m.display());
        // colour: mean channel spread of lit pixels (grey has none)
        let lit: Vec<&[u8]> = px.chunks(4).filter(|p| p[..3].iter().map(|&c| c as u32).sum::<u32>() > 30).collect();
        let spread = lit.iter().map(|p| (*p[..3].iter().max().unwrap() - *p[..3].iter().min().unwrap()) as f64).sum::<f64>() / lit.len().max(1) as f64;
        eprintln!("{}: {} lit px, colour spread {spread:.1}", m.display(), lit.len());
        assert!(lit.len() > (SIDE * SIDE / 20) as usize, "{}: the model is in frame", m.display());
        assert!(spread > 8.0, "{}: renders in colour, not the grey default ({spread:.1})", m.display());
    }
}
