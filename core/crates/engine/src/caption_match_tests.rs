//! `captions.suggest` (caption_match.rs): the picture analysis, shots, faces and frame window, the scoring and
//! shortlist, then the command end to end on a still file and on a sequence clip.

use serde_json::{Value, json};

use super::*;
use crate::Session;

/// A `w`x`h` RGBA picture: `f(x, y)` per pixel (normalized coordinates).
fn picture(w: usize, h: usize, f: impl Fn(f64, f64) -> [u8; 3]) -> Vec<u8> {
    let mut v = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let c = f((x as f64 + 0.5) / w as f64, (y as f64 + 0.5) / h as f64);
            v.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    v
}

/// Busy black-and-white stripes in the top half, a calm grey bottom half.
fn busy_top(x: f64, y: f64) -> [u8; 3] {
    if y < 0.5 { if ((x * 160.0) as i32 + (y * 90.0) as i32) % 2 == 0 { [255, 255, 255] } else { [0, 0, 0] } } else { [70, 70, 70] }
}

fn analysis(w: u32, h: u32, frames: &[Vec<u8>]) -> FileAnalysis {
    let samples = frames.iter().enumerate().map(|(i, px)| sample_frame(px, w as usize, h as usize, i as f64 + 0.5)).collect();
    FileAnalysis { version: VERSION, key: "k".into(), w, h, samples }
}

#[test]
fn a_frame_becomes_a_grid_of_light_detail_and_colour() {
    let px = picture(320, 180, busy_top);
    let s = sample_frame(&px, 320, 180, 1.0);
    assert_eq!((s.l.len(), s.e.len(), s.c.len()), (GRID * GRID, GRID * GRID, GRID * GRID * 3));
    let (top, bottom) = (GRID * 2 + 3, GRID * (GRID - 2) + 3);
    assert!(s.e[top] > 40 && s.e[bottom] < 3, "busy top, calm bottom: {} {}", s.e[top], s.e[bottom]);
    // the calm grey: sRGB 70 back as luminance (sRGB-encoded) and colour
    assert!((i32::from(s.l[bottom]) - 70).abs() <= 2 && (i32::from(s.c[bottom * 3]) - 70).abs() <= 1, "{} {}", s.l[bottom], s.c[bottom * 3]);
    // big frames are reduced the same way
    let big = sample_frame(&picture(1920, 1080, busy_top), 1920, 1080, 1.0);
    assert!((i32::from(big.l[bottom]) - 70).abs() <= 2);
}

#[test]
fn shots_split_where_the_picture_changes() {
    let a = picture(160, 90, |_, _| [30, 30, 30]);
    let b = picture(160, 90, |_, _| [220, 220, 220]);
    let an = analysis(160, 90, &[a.clone(), a, b.clone(), b]);
    let sh = shots(&an.samples, 0.0, 4.0);
    assert_eq!(sh.len(), 2);
    assert_eq!((sh[0].a, sh[0].b, sh[1].a, sh[1].b), (0.0, 2.0, 2.0, 4.0));
    assert_eq!(shots(&an.samples[..2], 0.0, 2.0).len(), 1);
}

#[test]
fn sample_times_sit_on_a_shared_grid() {
    assert_eq!(sample_times(0.0, 3.0), vec![0.5, 1.5, 2.5]);
    assert_eq!(sample_times(10.0, 10.4), vec![10.25]);
    let long = sample_times(0.0, 3600.0);
    assert_eq!(long.len(), 40);
    assert!(long.iter().all(|t| (t * 4.0).fract() == 0.0));
}

#[test]
fn a_tall_frame_from_wide_footage_follows_the_subject() {
    let w = window(16.0 / 9.0, 9.0 / 16.0, (0.7, 0.4));
    let width = 0.5625 * 0.5625;
    assert!((w[2] - w[0] - width).abs() < 1e-9 && ((w[0] + w[2]) / 2.0 - 0.7).abs() < 1e-9, "{w:?}");
    // never past the picture edge
    assert_eq!(window(16.0 / 9.0, 9.0 / 16.0, (0.99, 0.5))[2], 1.0);
    assert_eq!(window(1.0, 1.0, (0.2, 0.2)), [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn face_tags_give_each_shot_its_faces() {
    let text = [
        json!({"clip":"a","start":0.0,"end":2.0,"kind":"face","label":"t1","confidence":0.9,"box":[0.4,0.2,0.2,0.3]}),
        json!({"clip":"a","start":0.0,"end":2.0,"kind":"face","label":"t1","confidence":0.9,"box":[0.42,0.2,0.2,0.3]}),
        json!({"clip":"a","start":0.0,"end":2.0,"kind":"face","label":"low","confidence":0.2,"box":[0.1,0.1,0.1,0.1]}),
        json!({"clip":"a","start":0.0,"end":2.0,"kind":"person","box":[0.1,0.1,0.1,0.1]}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let tags = face_tags(&text);
    assert_eq!(tags.len(), 2, "low confidence and non-face tags are left out");
    let an = analysis(160, 90, &vec![picture(160, 90, |_, _| [50, 50, 50]); 3]);
    let mut sh = shots(&an.samples, 0.0, 3.0);
    attach_faces(&mut sh, &tags);
    assert_eq!(sh[0].faces, vec![[0.42, 0.2, 0.2, 0.3]]);
}

/// A talking head: a light face box in the upper half over a calm dark wall, busy detail in the top band.
fn talking_head() -> (FileAnalysis, Vec<(f64, f64, String, [f64; 4])>) {
    let face = [0.42, 0.12, 0.16, 0.3];
    let f = move |x: f64, y: f64| {
        if x > face[0] && x < face[0] + face[2] && y > face[1] && y < face[1] + face[3] {
            [210, 160, 140]
        } else if y < 0.2 {
            busy_top(x, y * 0.4)
        } else {
            [40, 45, 60]
        }
    };
    let an = analysis(320, 180, &[picture(320, 180, f), picture(320, 180, f)]);
    (an, vec![(0.0, 10.0, "t1".into(), face)])
}

#[test]
fn the_shortlist_keeps_clear_of_faces_and_inside_the_safe_zone() {
    let (an, tags) = talking_head();
    for (aspect, platform) in [(Some(9.0 / 16.0), SafePlatform::TikTok), (None, SafePlatform::All)] {
        let r = suggest_from(&an, 0.0, 2.0, Some(&tags), aspect, platform, None, 3);
        let list = r["suggestions"].as_array().unwrap();
        assert_eq!(list.len(), 3, "{r}");
        let ids: Vec<&str> = list.iter().map(|x| x["preset"].as_str().unwrap().split(':').next().unwrap()).collect();
        assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2], "distinct presets: {ids:?}");
        for x in list {
            let why = x["why"].as_str().unwrap();
            assert!(why.contains("clear of faces") && why.contains("inside"), "{x}");
            assert!(presets::look(x["preset"].as_str().unwrap(), None).is_ok(), "{x}");
            // below the face (which ends at 0.42 of the source height)
            assert!(x["y"].as_f64().unwrap() >= 0.5, "{x}");
        }
        assert_eq!(r["scene"]["faces"], "1 (upper, centre)", "{r}");
        assert!(r.to_string().len() < 1400, "short: {} chars {r}", r.to_string().len());
    }
    // without face tags the summary says so
    let r = suggest_from(&an, 0.0, 2.0, None, None, SafePlatform::All, None, 2);
    assert!(r["scene"]["faces"].as_str().unwrap().starts_with("not analysed"), "{r}");
    assert_eq!(r["suggestions"].as_array().unwrap().len(), 2);
    // a tag narrows the presets
    let r = suggest_from(&an, 0.0, 2.0, Some(&tags), None, SafePlatform::All, Some("podcast"), 3);
    for x in r["suggestions"].as_array().unwrap() {
        let id = x["preset"].as_str().unwrap().split(':').next().unwrap();
        assert!(presets::find(id, None).unwrap().0.tags.iter().any(|t| t == "podcast"), "{x}");
    }
}

#[test]
fn a_key_colour_that_blends_into_the_picture_is_swapped() {
    // a yellow picture: karaoke's yellow key word disappears into it
    let an = analysis(160, 90, &[picture(160, 90, |_, _| [250, 210, 10])]);
    let sh = {
        let mut s = shots(&an.samples, 0.0, 1.0);
        s[0].window = [0.0, 0.0, 1.0, 1.0];
        s
    };
    let colors = main_colors(&sh);
    let st = presets::look("karaoke", None).unwrap();
    let (patch, c, why) = palette_tweak(&st, &colors, 0.6).expect("a tweak");
    assert_ne!([c[0], c[1], c[2]], [255, 212, 0]);
    assert!(patch.get("highlight").or_else(|| patch["active"].get("color")).is_some(), "{patch}");
    assert!(why.contains("blends into"), "{why}");
    // on a dark blue picture the yellow already pops
    let an = analysis(160, 90, &[picture(160, 90, |_, _| [10, 20, 80])]);
    let mut s = shots(&an.samples, 0.0, 1.0);
    s[0].window = [0.0, 0.0, 1.0, 1.0];
    assert!(palette_tweak(&st, &main_colors(&s), 0.01).is_none());
}

#[test]
fn the_sample_page_follows_the_look_grouping() {
    assert_eq!(sample_page(&presets::look("vertical", None).unwrap()), "and that is\nwhy it", "5 words at most");
    assert_eq!(sample_page(&CaptionStyle::default()), SAMPLE_TEXT);
    let mut one = CaptionStyle::default();
    one.group.max_words = Some(1);
    assert_eq!(sample_page(&one), "and");
}

#[test]
fn colours_have_plain_names() {
    assert_eq!(color_name([0, 0, 0]), "black");
    assert_eq!(color_name([255, 255, 255]), "white");
    assert_eq!(color_name([250, 210, 10]), "yellow");
    assert_eq!(color_name([20, 60, 20]), "dark green");
    assert_eq!(color_name([255, 79, 163]), "pink");
}

#[test]
fn the_cache_reads_back_only_its_own_key() {
    let dir = std::env::temp_dir().join(format!("appa capmatch cache {}", std::process::id()));
    let an = analysis(160, 90, &[picture(160, 90, busy_top)]);
    let f = cache_file(&dir, "/x/clip.mov");
    assert!(f.file_name().unwrap().to_string_lossy().starts_with("clip.mov."));
    save(&f, &an);
    assert_eq!(load(&f, "k").unwrap().samples, an.samples);
    assert!(load(&f, "other").is_none());
    let _ = std::fs::remove_dir_all(dir);
}

fn png(name: &str, w: u32, h: u32, f: impl Fn(f64, f64) -> [u8; 3]) -> String {
    let dir = std::env::temp_dir().join(format!("appa capmatch {} {name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
    image::RgbaImage::from_raw(w, h, picture(w as usize, h as usize, f)).unwrap().save(&path).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn suggest_on_a_file_and_on_a_sequence_clip() {
    let path = png("wide", 320, 180, busy_top);
    let mut s = Session::default();
    let r = s.execute("captions.suggest", json!({"path": path, "aspect": "9:16", "platform": "tiktok"})).unwrap();
    assert_eq!((r["aspect"].as_str(), r["platform"].as_str()), (Some("9:16"), Some("tiktok")), "{r}");
    assert_eq!(r["suggestions"].as_array().unwrap().len(), 3, "{r}");
    assert!(r["analysed"]["frames"].as_u64().unwrap() >= 1, "{r}");
    // the calm half is where captions go
    assert_eq!(r["scene"]["calm"], "lower third", "{r}");
    for x in r["suggestions"].as_array().unwrap() {
        assert!(x["y"].as_f64().unwrap() >= 0.5, "{x}");
    }
    assert!(s.execute("captions.suggest", json!({"path": path, "aspect": "tall"})).is_err());
    assert!(s.execute("captions.suggest", json!({"path": path, "platform": "vine"})).is_err());
    assert!(s.execute("captions.suggest", json!({"path": path, "analysis": "/nowhere"})).unwrap_err().to_string().contains("no face tags"));
    assert!(s.execute("captions.suggest", json!({})).is_err(), "no path and no sequence");

    // a clip on a 9:16 short: the sequence's aspect, without naming the file
    s.execute("file.import", json!({"paths": [path]})).unwrap();
    let item = s.project.items.values().find(|i| matches!(i.kind, ItemKind::Media(_))).map(|i| i.id.0).unwrap();
    s.execute("sequence.makeShort", json!({"item": item, "start": 0, "end": 3, "captions": false})).unwrap();
    let r = s.execute("captions.suggest", json!({})).unwrap();
    assert_eq!(r["aspect"], "9:16", "{r}");
    assert_eq!(r["suggestions"].as_array().unwrap().len(), 3, "{r}");
    // the shortlist's pick applies with the existing commands
    let pick = &r["suggestions"][0];
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.applyPreset", json!({"preset": pick["preset"]})).unwrap();
    let mut look = pick.get("tweak").cloned().unwrap_or_else(|| json!({}));
    look["y"] = pick["y"].clone();
    s.execute("captions.setLook", look).unwrap();
    let st = &s.active_sequence().unwrap().caption_tracks[0].style;
    assert_eq!(st.y.map(f64::from).map(|y| (y * 100.0).round()), pick["y"].as_f64().map(|y| (y * 100.0).round()));
}

#[test]
fn suggest_is_a_read_for_the_assistant() {
    assert_eq!(
        (crate::podcast_assistant::risk::command_risk("captions.suggest"), crate::podcast_assistant::kinds::kind("captions.suggest")),
        ("read", Some("look"))
    );
}

/// Self-review stills on real footage (not run by default): `CAPMATCH_BENCH` = a JSON list of
/// `{path, start, end, aspect?, platform?, analysis?, out}`; writes `out` (a PNG of the three picks side by side on
/// the middle frame of the longest shot, safe zone in cyan, faces in magenta) and prints each call's answer.
#[test]
#[ignore]
fn bench_stills() {
    let Ok(list) = std::env::var("CAPMATCH_BENCH") else { return };
    let list: Vec<Value> = serde_json::from_str(&list).unwrap();
    for c in list {
        let mut s = Session::default();
        let mut p = c.clone();
        p.as_object_mut().unwrap().remove("out");
        let t0 = std::time::Instant::now();
        let r = s.execute("captions.suggest", p.clone()).unwrap();
        let first = t0.elapsed().as_secs_f64();
        let t1 = std::time::Instant::now();
        s.execute("captions.suggest", p).unwrap();
        println!("{}\n{r:#}\nfirst call {first:.1} s, again {:.2} s ({} chars)", c["path"], t1.elapsed().as_secs_f64(), r.to_string().len());
        // the frame the viewer sees, like suggest_from
        let path = c["path"].as_str().unwrap();
        let (a, b) = (c["start"].as_f64().unwrap(), c["end"].as_f64().unwrap());
        let (an, _) = analyse(&s, path, a, b).unwrap();
        let src_ar = f64::from(an.w) / f64::from(an.h);
        let ar = c["aspect"].as_str().map(|x| aspect_p(&json!({"aspect": x})).unwrap().unwrap()).unwrap_or(src_ar);
        let mut sh = shots(&an.samples, a, b);
        if let Some(dir) = c["analysis"].as_str() {
            let stem = Path::new(path).file_stem().unwrap().to_string_lossy().into_owned();
            attach_faces(&mut sh, &face_tags(&std::fs::read_to_string(Path::new(dir).join("tags/faces").join(format!("{stem}.jsonl"))).unwrap()));
        }
        for x in &mut sh {
            x.window = window(src_ar, ar, subject(x));
        }
        let shot = sh.iter().max_by(|x, y| (x.b - x.a).total_cmp(&(y.b - y.a))).unwrap();
        let src = s.media.open_file(path, &*s.services).unwrap();
        let f = src.video_frame(FrameRequest { time: Tick::from_seconds_f64((shot.a + shot.b) / 2.0), scale: 1.0 }).unwrap();
        let (fw, fh) = (f.width as usize, f.height as usize);
        let px = f.to_rgba8();
        let (tw, th) = if ar < 1.0 { (540usize, (540.0 / ar).round() as usize) } else { ((540.0 * ar).round() as usize, 540usize) };
        let platform = c["platform"].as_str().and_then(SafePlatform::from_id).unwrap_or(SafePlatform::All);
        let ins = platform.insets(tw as u32, th as u32);
        let mut strip = vec![0u8; tw * 3 * th * 4];
        for (k, pick) in r["suggestions"].as_array().unwrap().iter().enumerate() {
            let w = shot.window;
            let mut canvas = vec![0f32; tw * th * 4];
            for y in 0..th {
                for x in 0..tw {
                    let sx = ((w[0] + (x as f64 + 0.5) / tw as f64 * (w[2] - w[0])) * fw as f64) as usize;
                    let sy = ((w[1] + (y as f64 + 0.5) / th as f64 * (w[3] - w[1])) * fh as f64) as usize;
                    let i = (sy.min(fh - 1) * fw + sx.min(fw - 1)) * 4;
                    for ch in 0..3 {
                        canvas[(y * tw + x) * 4 + ch] = assembly_color::srgb_to_linear(f32::from(px[i + ch]) / 255.0);
                    }
                    canvas[(y * tw + x) * 4 + 3] = 1.0;
                }
            }
            let mut patch = pick.get("tweak").cloned().unwrap_or_else(|| json!({}));
            patch["y"] = pick["y"].clone();
            let st = assembly_project::merge_look(&presets::look(pick["preset"].as_str().unwrap(), None).unwrap(), &patch).unwrap();
            let cap: Caption =
                serde_json::from_value(json!({"id": 1, "start": 0, "duration": Tick::from_seconds_f64(2.0).0, "text": sample_page(&st)})).unwrap();
            if let Some(o) = assembly_captions::burn::render_caption(&cap, &st, tw, th) {
                o.composite_onto(&mut canvas, tw, th);
            }
            let mut mark = |b: [f64; 4], col: [u8; 3]| {
                let [x0, y0, x1, y1] = [b[0] * tw as f64, b[1] * th as f64, b[2] * tw as f64, b[3] * th as f64].map(|v| v.round() as i64);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        if (y == y0 || y == y1 || x == x0 || x == x1) && x >= 0 && y >= 0 && (x as usize) < tw && (y as usize) < th {
                            let i = (y as usize * tw + x as usize) * 4;
                            for ch in 0..3 {
                                canvas[i + ch] = assembly_color::srgb_to_linear(f32::from(col[ch]) / 255.0);
                            }
                        }
                    }
                }
            };
            mark([f64::from(ins.left), f64::from(ins.top), 1.0 - f64::from(ins.right), 1.0 - f64::from(ins.bottom)], [0, 220, 255]);
            for fb in &shot.faces {
                mark(to_target([fb[0], fb[1], fb[0] + fb[2], fb[1] + fb[3]], w), [255, 0, 255]);
            }
            for y in 0..th {
                for x in 0..tw {
                    let i = (y * tw + x) * 4;
                    let o = (y * tw * 3 + k * tw + x) * 4;
                    for ch in 0..3 {
                        strip[o + ch] = assembly_color::linear_to_srgb_u8(canvas[i + ch]);
                    }
                    strip[o + 3] = 255;
                }
            }
        }
        image::RgbaImage::from_raw((tw * 3) as u32, th as u32, strip).unwrap().save(c["out"].as_str().unwrap()).unwrap();
    }
}
