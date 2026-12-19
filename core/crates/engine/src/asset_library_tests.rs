//! Asset library tests: offline, against a small fixture catalog served by a fake network.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;

/// A filesystem host whose network is a table of URL prefixes (first match wins) and which
/// records every request.
struct FakeNet {
    lib: PathBuf,
    routes: Mutex<Vec<(String, Vec<u8>)>>,
    calls: Mutex<Vec<String>>,
}

impl FakeNet {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn offline(&self) {
        self.routes.lock().unwrap().clear();
    }
    fn route(&self, prefix: &str, body: Vec<u8>) {
        self.routes.lock().unwrap().insert(0, (prefix.to_string(), body));
    }
}

impl Services for FakeNet {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(path)
    }
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        std::fs::write(path, data)
    }
    fn http_get(&self, url: &str, _max: u64) -> Option<std::result::Result<Vec<u8>, String>> {
        self.calls.lock().unwrap().push(url.to_string());
        let routes = self.routes.lock().unwrap();
        Some(routes.iter().find(|(p, _)| url.starts_with(p.as_str())).map(|(_, b)| b.clone()).ok_or_else(|| format!("offline: {url}")))
    }
    fn asset_library_dir(&self) -> Option<PathBuf> {
        Some(self.lib.clone())
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fc-assets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(d).unwrap()
}

fn png(rgb: [u8; 3]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(4, 4, image::Rgba([rgb[0], rgb[1], rgb[2], 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

const HDR: &[u8] = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n\x80\x80\x80\x80\x80\x80\x80\x80";

fn ph_file(url: &str, bytes: &[u8]) -> Value {
    json!({"url": url, "size": bytes.len(), "md5": "unused"})
}

/// The fixture: Poly Haven with two HDRIs, one texture and one model; ambientCG with one texture.
fn fixture(tag: &str) -> (Session, Arc<FakeNet>, PathBuf) {
    let root = temp_dir(tag);
    let net = Arc::new(FakeNet { lib: root.join("library"), routes: Mutex::new(Vec::new()), calls: Mutex::new(Vec::new()) });
    let r = |p: &str, v: Value| net.route(p, serde_json::to_vec(&v).unwrap());
    let dl = "https://dl.polyhaven.org/file/ph-assets";
    r(
        "https://api.polyhaven.com/assets?type=hdris",
        json!({
            "studio_small_09": {"name": "Studio Small 09", "type": 0, "tags": ["softbox", "studio"], "categories": ["indoor", "studio"],
                "authors": {"Sergej Majboroda": "All"}, "download_count": 700000, "max_resolution": [16384, 8192],
                "thumbnail_url": "https://cdn.polyhaven.com/asset_img/thumbs/studio_small_09.png?width=256&height=256"},
            "kloppenheim_06": {"name": "Kloppenheim 06", "type": 0, "tags": ["field", "sunset"], "categories": ["outdoor", "skies"],
                "authors": {"Greg Zaal": "All"}, "download_count": 900000, "max_resolution": [8192, 4096]},
            "bad/slug": {"name": "Bad", "type": 0, "tags": ["studio"]},
        }),
    );
    r(
        "https://api.polyhaven.com/assets?type=textures",
        json!({"brown_planks_03": {"name": "Brown Planks 03", "type": 1, "tags": ["planks", "wood"], "categories": ["wood"], "authors": {"Rob Tuytel": "All"}, "max_resolution": [8192, 8192]}}),
    );
    r(
        "https://api.polyhaven.com/assets?type=models",
        json!({
            "WoodenChair_01": {"name": "Wooden Chair 01", "type": 2, "tags": ["wood"], "categories": ["furniture"], "authors": {"Kirill Sannikov": "All"}, "download_count": 10},
            "sofa_02": {"name": "Sofa 02", "type": 2, "tags": ["chair", "couch"], "categories": ["furniture"], "authors": {"Kirill Sannikov": "All"}, "download_count": 99},
        }),
    );
    r("https://api.polyhaven.com/info/studio_small_09", json!({"name": "Studio Small 09", "type": 0, "authors": {"Sergej Majboroda": "All"}}));
    let hdr_url = format!("{dl}/HDRIs/hdr/1k/studio_small_09_1k.hdr");
    r("https://api.polyhaven.com/files/studio_small_09", json!({"hdri": {"1k": {"hdr": ph_file(&hdr_url, HDR)}}, "tonemapped": {}}));
    net.route(&hdr_url, HDR.to_vec());
    r("https://api.polyhaven.com/info/brown_planks_03", json!({"name": "Brown Planks 03", "type": 1, "authors": {"Rob Tuytel": "All"}}));
    let (diff, nor) = (png([120, 80, 40]), png([128, 128, 255]));
    let diff_url = format!("{dl}/Textures/png/1k/brown_planks_03/brown_planks_03_diff_1k.png");
    let nor_url = format!("{dl}/Textures/jpg/1k/brown_planks_03/brown_planks_03_nor_gl_1k.jpg");
    r(
        "https://api.polyhaven.com/files/brown_planks_03",
        json!({"Diffuse": {"1k": {"png": ph_file(&diff_url, &diff)}}, "nor_gl": {"1k": {"jpg": ph_file(&nor_url, &nor)}}, "blend": {}}),
    );
    net.route(&diff_url, diff);
    net.route(&nor_url, nor);
    r("https://api.polyhaven.com/info/WoodenChair_01", json!({"name": "Wooden Chair 01", "type": 2, "authors": {"Kirill Sannikov": "All"}}));
    let (gltf, bin, tex) = (b"{\"asset\":{\"version\":\"2.0\"}}".to_vec(), vec![1u8; 32], png([10, 10, 10]));
    let gltf_url = format!("{dl}/Models/gltf/1k/WoodenChair_01/WoodenChair_01_1k.gltf");
    let bin_url = format!("{dl}/Models/gltf/4k/WoodenChair_01/WoodenChair_01.bin");
    let tex_url = format!("{dl}/Models/jpg/1k/WoodenChair_01/WoodenChair_01_diff_1k.jpg");
    let mut g = ph_file(&gltf_url, &gltf);
    g["include"] = json!({"WoodenChair_01.bin": ph_file(&bin_url, &bin), "textures/WoodenChair_01_diff_1k.jpg": ph_file(&tex_url, &tex)});
    r("https://api.polyhaven.com/files/WoodenChair_01", json!({"gltf": {"1k": {"gltf": g}}}));
    net.route(&gltf_url, gltf);
    net.route(&bin_url, bin);
    net.route(&tex_url, tex);
    // ambientCG: the search, the asset lookup and its 1K zip (maps + files an import drops).
    let acg = json!({"assets": [{"id": "Wood096", "title": "Wood 096", "tags": ["wood"],
        "downloads": [{"attributes": "1K-JPG", "extension": "zip", "url": "https://ambientcg.com/get?file=Wood096_1K-JPG.zip", "size": 1234}],
        "thumbnails": {"256-PNG": "https://acg-media.struffelproductions.com/file/ambientCG-Web/media/thumbnail/256-PNG/Wood096.png"}}]});
    r("https://ambientcg.com/api/v3/assets?type=material", acg.clone());
    r("https://ambientcg.com/api/v3/assets?id=Wood096", acg);
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in [
        ("Wood096_1K-JPG_Color.jpg", png([200, 150, 90])),
        ("Wood096_1K-JPG_NormalGL.jpg", png([128, 128, 255])),
        ("Wood096_1K-JPG_NormalDX.jpg", png([128, 128, 255])),
        ("Wood096_1K-JPG_Roughness.jpg", png([90, 90, 90])),
        ("Wood096.png", png([1, 2, 3])),
        ("Wood096_1K-JPG.usdc", b"usd".to_vec()),
        ("../../escape_Color.jpg", png([9, 9, 9])),
    ] {
        zip.start_file(name, opts).unwrap();
        std::io::Write::write_all(&mut zip, &data).unwrap();
    }
    net.route("https://ambientcg.com/get?file=Wood096_1K-JPG.zip", zip.finish().unwrap().into_inner());
    let mut s = Session::new(net.clone());
    let project = root.join("Project");
    std::fs::create_dir_all(&project).unwrap();
    s.path = Some(project.join("Spot.assembly").to_string_lossy().into_owned());
    (s, net, root)
}

#[test]
fn search_finds_hdris_by_words_and_keeps_the_catalog() {
    let (mut s, net, root) = fixture("search");
    let r = s.execute("assets.search", json!({"kind": "hdri", "query": "studio"})).unwrap();
    let rows = r["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{r}");
    let hit = &rows[0];
    assert_eq!(hit["id"], "polyhaven:studio_small_09");
    assert_eq!(hit["license"], "CC0-1.0");
    assert_eq!(hit["author"], "Sergej Majboroda");
    assert_eq!(hit["resolution"], "16384x8192");
    assert_eq!(hit["imported"], false);
    assert!(hit["preview"].as_str().unwrap().starts_with("https://cdn.polyhaven.com/"));
    assert!(r["credit"].as_str().unwrap().contains("Powered by Poly Haven"), "{r}");
    // An empty query lists the most downloaded first; the catalog is fetched once a week, not per search.
    let all = s.execute("assets.search", json!({"kind": "lighting"})).unwrap();
    let ids: Vec<&str> = all["results"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["polyhaven:kloppenheim_06", "polyhaven:studio_small_09"], "the unsafe slug is dropped");
    assert_eq!(net.calls().iter().filter(|c| c.contains("assets?type=hdris")).count(), 1);
    // Offline, the cached catalog still answers.
    net.offline();
    assert_eq!(s.execute("assets.search", json!({"kind": "hdri", "query": "sunset"})).unwrap()["results"][0]["id"], "polyhaven:kloppenheim_06");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn texture_search_mixes_both_sources_and_survives_one_failing() {
    let (mut s, net, root) = fixture("mix");
    let r = s.execute("assets.search", json!({"kind": "texture", "query": "wood"})).unwrap();
    let ids: Vec<&str> = r["results"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["polyhaven:brown_planks_03", "ambientcg:Wood096"]);
    assert_eq!(r["results"][1]["bytes"], 1234);
    assert!(r["credit"].as_str().unwrap().contains("ambientCG"));
    assert!(net.calls().iter().any(|c| c == "https://ambientcg.com/api/v3/assets?type=material&q=wood&limit=8&include=title,tags,downloads,thumbnails"));
    // ambientCG down: Poly Haven still answers, with a warning.
    net.routes.lock().unwrap().retain(|(p, _)| !p.starts_with("https://ambientcg.com"));
    let r = s.execute("assets.search", json!({"kind": "texture", "query": "planks"})).unwrap();
    assert_eq!(r["results"].as_array().unwrap().len(), 1);
    assert!(r["warnings"][0].as_str().unwrap().starts_with("ambientCG:"), "{r}");
    // A word in the name outranks the same word in the tags, whatever the download counts.
    let m = s.execute("assets.search", json!({"kind": "model", "query": "chair"})).unwrap();
    let ids: Vec<&str> = m["results"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["polyhaven:WoodenChair_01", "polyhaven:sofa_02"]);
    // Both down and nothing cached: an error, not an empty list.
    net.offline();
    let e = s.execute("assets.search", json!({"kind": "hdri", "query": "studio"})).unwrap_err().to_string();
    assert!(e.contains("could not be searched"), "{e}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn import_copies_next_to_the_project_with_licence_and_works_offline_again() {
    let (mut s, net, root) = fixture("import");
    assert_eq!(s.execute("assets.search", json!({"kind": "hdri", "query": "studio"})).unwrap()["results"][0]["imported"], false);
    let r = s.execute("assets.import", json!({"id": "polyhaven:studio_small_09"})).unwrap();
    let folder = root.join("Project/Assets");
    assert_eq!(r["folder"], folder.to_string_lossy().as_ref());
    let a = &r["assets"][0];
    assert_eq!(a["license"], "CC0-1.0");
    assert_eq!(a["cached"], false);
    let main = folder.join("studio_small_09_1k.hdr");
    assert_eq!(a["main"], main.to_string_lossy().as_ref());
    assert_eq!(std::fs::read(&main).unwrap(), HDR);
    // The manifest and the attribution sidecar sit next to the file.
    let m: Value = serde_json::from_slice(&std::fs::read(folder.join("studio_small_09.asset.json")).unwrap()).unwrap();
    assert_eq!(m["sourceUrl"], "https://polyhaven.com/a/studio_small_09");
    assert_eq!(m["author"], "Sergej Majboroda");
    assert_eq!(m["files"][0]["sha256"].as_str().unwrap().len(), 64);
    let side = std::fs::read_to_string(folder.join("studio_small_09.attribution")).unwrap();
    assert!(side.contains("license:      CC0-1.0") && side.contains("author:       Sergej Majboroda"), "{side}");
    // The cache is content-addressed and the import is remembered; again needs no network.
    assert!(root.join("library/blobs").join(m["files"][0]["sha256"].as_str().unwrap()).is_file());
    net.offline();
    std::fs::remove_file(&main).unwrap();
    let again = s.execute("assets.import", json!({"id": "polyhaven:studio_small_09"})).unwrap();
    assert_eq!(again["assets"][0]["cached"], true);
    assert_eq!(std::fs::read(&main).unwrap(), HDR);
    assert_eq!(s.execute("assets.search", json!({"kind": "hdri", "query": "studio"})).unwrap()["results"][0]["imported"], true);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn model_and_ambientcg_imports_keep_only_safe_usable_files() {
    let (mut s, _net, root) = fixture("files");
    let folder = root.join("Project/Assets");
    let r = s.execute("assets.import", json!({"ids": ["polyhaven:WoodenChair_01", "ambientcg:Wood096"]})).unwrap();
    let chair = &r["assets"][0];
    assert_eq!(chair["kind"], "model");
    assert_eq!(chair["main"], folder.join("WoodenChair_01_1k.gltf").to_string_lossy().as_ref());
    assert!(folder.join("textures/WoodenChair_01_diff_1k.jpg").is_file(), "the model's relative texture folder is kept");
    assert!(folder.join("WoodenChair_01.bin").is_file());
    let wood = &r["assets"][1];
    let roles: Vec<&String> = wood["files"].as_object().unwrap().keys().collect();
    assert_eq!(roles, ["color", "normal", "roughness"], "{wood}");
    assert!(folder.join("Wood096_1K-JPG_Color.jpg").is_file());
    for gone in ["Wood096_1K-JPG_NormalDX.jpg", "Wood096.png", "Wood096_1K-JPG.usdc"] {
        assert!(!folder.join(gone).exists(), "{gone} is not a texture map the library keeps");
    }
    // A `..` zip entry lands flat inside the folder, never outside it.
    assert!(!root.join("escape_Color.jpg").exists() && !root.join("Project/escape_Color.jpg").exists());
    assert_eq!(wood["license"], "CC0-1.0");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn hostile_or_wrong_requests_are_refused() {
    let (mut s, net, root) = fixture("refuse");
    let err = |s: &mut Session, cmd: &str, p: Value| s.execute(cmd, p).unwrap_err().to_string();
    assert!(err(&mut s, "assets.search", json!({"kind": "font"})).contains("need `kind`"));
    assert!(err(&mut s, "assets.search", json!({"kind": "hdri", "source": "ambientcg"})).contains("textures only"));
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:../../etc"})).contains("not an asset id"));
    assert!(err(&mut s, "assets.import", json!({"id": "somewhere:x"})).contains("unknown source"));
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:studio_small_09", "resolution": "8k"})).contains("1k, 2k, 4k"));
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:studio_small_09", "resolution": "2k"})).contains("has no 2k files (has: 1k)"));
    // `into` must be inside the approved import folders.
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:studio_small_09", "into": "/tmp"})).contains("approved import folders"));
    // A catalog entry pointing at another host, or a file that is not the size the catalog says.
    net.route(
        "https://api.polyhaven.com/files/studio_small_09",
        serde_json::to_vec(&json!({"hdri": {"1k": {"hdr": ph_file("https://evil.example/x.hdr", HDR)}}})).unwrap(),
    );
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:studio_small_09"})).contains("not a download host"));
    let url = "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/1k/studio_small_09_1k.hdr";
    net.route("https://api.polyhaven.com/files/studio_small_09", serde_json::to_vec(&json!({"hdri": {"1k": {"hdr": {"url": url, "size": 5}}}})).unwrap());
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:studio_small_09"})).contains("the catalog says 5"));
    // An unsaved project has nowhere to put files.
    s.path = None;
    assert!(err(&mut s, "assets.import", json!({"id": "polyhaven:studio_small_09"})).contains("save the project first"));
    let _ = std::fs::remove_dir_all(root);
}

/// The way Chat uses the library: find a studio HDRI and a wood texture, import both, light a 3D
/// scene with the HDRI and the texture (its assets folder is the import folder), and put the
/// texture on the timeline as a still.
#[test]
fn chat_finds_and_places_an_hdri_and_a_texture() {
    let (mut s, _net, root) = fixture("chat");
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30, "video": 2, "audio": 1})).unwrap();
    let hdri = s.execute("assets.search", json!({"kind": "hdri", "query": "studio softbox"})).unwrap()["results"][0]["id"].clone();
    let wood = s.execute("assets.search", json!({"kind": "texture", "query": "planks"})).unwrap()["results"][0]["id"].clone();
    let r = s.execute("assets.import", json!({"ids": [hdri, wood]})).unwrap();
    let folder = r["folder"].as_str().unwrap().to_string();
    let env = PathBuf::from(r["assets"][0]["main"].as_str().unwrap());
    let color = r["assets"][1]["main"].as_str().unwrap().to_string();
    let code = format!(
        "import * as THREE from 'three';\nimport {{ HDRLoader }} from 'three/addons/loaders/HDRLoader.js';\n\
         let r, scene, cam;\nexport async function setup(ctx) {{\n  r = new THREE.WebGPURenderer({{ canvas: ctx.canvas }});\n  scene = new THREE.Scene();\n\
         const sky = await new HDRLoader().loadAsync('{}');\n  sky.mapping = THREE.EquirectangularReflectionMapping;\n  scene.environment = sky;\n\
         const wood = await new THREE.TextureLoader().loadAsync('{}');\n  scene.add(new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshStandardMaterial({{ map: wood }})));\n\
         cam = new THREE.PerspectiveCamera(40, ctx.aspect, 0.1, 50);\n  cam.position.z = 4;\n}}\nexport function render() {{ r.render(scene, cam); }}\n",
        env.file_name().unwrap().to_string_lossy(),
        PathBuf::from(&color).file_name().unwrap().to_string_lossy(),
    );
    let scene = s.execute("scene3d.add", json!({"code": code, "name": "Studio box", "assets": folder})).unwrap();
    let item = scene["item"].as_u64().unwrap();
    match s.project.item(assembly_project::ItemId(item)).map(|i| &i.kind) {
        Some(assembly_project::ItemKind::Scene3d(sc)) => assert_eq!(sc.assets_dir, folder),
        other => panic!("not a 3D scene: {other:?}"),
    }
    let still = s.execute("file.import", json!({"paths": [color]})).unwrap()["items"][0].as_u64().unwrap();
    let placed = s.execute("timeline.place", json!({"item": still})).unwrap();
    assert_eq!(placed["clips"].as_array().map(Vec::len), Some(1), "{placed}");
    let _ = std::fs::remove_dir_all(root);
}

/// Live check against the real catalogs (network; run by hand with `--ignored`). Downloads one 1k
/// HDRI and one 1k ambientCG texture into a temp folder and deletes them.
#[test]
#[ignore]
fn live_catalogs_answer_and_import() {
    let root = temp_dir("live");
    struct Live(PathBuf);
    impl Services for Live {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            std::fs::read(path)
        }
        fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
            std::fs::write(path, data)
        }
        fn http_get(&self, url: &str, max: u64) -> Option<std::result::Result<Vec<u8>, String>> {
            Some(http_get(url, max))
        }
        fn asset_library_dir(&self) -> Option<PathBuf> {
            Some(self.0.clone())
        }
    }
    let mut s = Session::new(Arc::new(Live(root.join("library"))));
    std::fs::create_dir_all(root.join("Project")).unwrap();
    s.path = Some(root.join("Project/Live.assembly").to_string_lossy().into_owned());
    let h = s.execute("assets.search", json!({"kind": "hdri", "query": "studio", "limit": 3})).unwrap();
    eprintln!("{h:#}");
    let t = s.execute("assets.search", json!({"kind": "texture", "query": "wood planks", "limit": 4})).unwrap();
    eprintln!("{t:#}");
    let m = s.execute("assets.search", json!({"kind": "model", "query": "chair", "limit": 2})).unwrap();
    eprintln!("{m:#}");
    let acg = t["results"].as_array().unwrap().iter().find(|r| r["source"] == "ambientCG").unwrap()["id"].clone();
    let r = s.execute("assets.import", json!({"ids": [h["results"][0]["id"], acg]})).unwrap();
    eprintln!("{r:#}");
    for a in r["assets"].as_array().unwrap() {
        assert!(std::path::Path::new(a["main"].as_str().unwrap()).is_file(), "{a}");
    }
    let _ = std::fs::remove_dir_all(root);
}

/// Importing again over a file the user edited in the Assets folder moves the edited copy to the
/// Trash first; an identical file is left alone. Runs itself again with HOME set to a temp folder,
/// so the real Trash is never touched; where there is no Trash nothing is replaced.
#[test]
fn import_over_an_edited_file_moves_the_old_one_to_the_trash() {
    let marker = "fc-assets-trash-home";
    let home = std::env::var("HOME").unwrap_or_default();
    if !home.contains(marker) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let fake = temp_dir(marker);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "asset_library::tests::import_over_an_edited_file_moves_the_old_one_to_the_trash", "--nocapture", "--test-threads=1"])
            .env("HOME", &fake)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stdout);
        let _ = std::fs::remove_dir_all(&fake);
        assert!(out.status.success() && log.contains("1 passed"), "{log}{}", String::from_utf8_lossy(&out.stderr));
        return;
    }
    let (mut s, _net, root) = fixture("trash");
    let main = root.join("Project/Assets/studio_small_09_1k.hdr");
    s.execute("assets.import", json!({"id": "polyhaven:studio_small_09"})).unwrap();
    // The same content again: nothing to do.
    let r = s.execute("assets.import", json!({"id": "polyhaven:studio_small_09"})).unwrap();
    assert_eq!(r["trashed"], json!([]), "{r}");
    // An edited copy with no Trash folder: refused, the edit kept.
    std::fs::write(&main, b"my edit").unwrap();
    let e = s.execute("assets.import", json!({"id": "polyhaven:studio_small_09"})).unwrap_err().to_string();
    assert!(e.contains("nothing was replaced"), "{e}");
    assert_eq!(std::fs::read(&main).unwrap(), b"my edit");
    // With a Trash: the edit goes there, the library file takes its place.
    let trash = std::path::PathBuf::from(home).join(".Trash");
    std::fs::create_dir_all(&trash).unwrap();
    let r = s.execute("assets.import", json!({"id": "polyhaven:studio_small_09"})).unwrap();
    let to = trash.join("studio_small_09_1k.hdr");
    assert_eq!(r["trashed"], json!([{"path": main.to_string_lossy(), "to": to.to_string_lossy()}]), "{r}");
    assert_eq!(std::fs::read(&to).unwrap(), b"my edit");
    assert_eq!(std::fs::read(&main).unwrap(), HDR);
    let _ = std::fs::remove_dir_all(root);
}
