//! Builds the hands-on motion tutorial project (apps/editor/docs/motion-parity/TUTORIAL.md)
//! headless, from the same commands the app runs. One sequence per lesson: a finished
//! "Reference - ..." graphic on V2 at 0-5 s, the starting material on V1 from 6 s, and sequence
//! markers with short instructions (their names show when hovering a marker).
//!
//! The test always builds both the lesson project and a "completed" copy (every lesson done
//! with engine commands) and checks every command succeeds and every reference renders. With
//! `TUTORIAL_OUT=<dir>` it also writes `motion-tutorial.assembly`,
//! `motion-tutorial-completed.assembly` and `motion-tutorial-contact-sheet.png` there, which
//! `apps/editor/scripts/check-tutorial.mjs` grades.
use assembly_engine::Session;
use assembly_time::Tick;
use serde_json::{Value, json};

const SEC: f64 = 254_016_000_000.0;
/// Your-turn material starts here on V1 (the reference plays 0-5 s on V2).
const START: f64 = 6.0;

fn ticks(t: f64) -> i64 {
    (t * SEC).round() as i64
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, p.clone()).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// One embedded composition command at comp time `t`.
fn g(s: &mut Session, item: u64, t: f64, commands: Value) -> Value {
    run(s, "podcast.graphic.command", json!({"item":item,"timeTicks":ticks(t),"commands":commands}))
}

fn op(id: &str, params: Value) -> Value {
    json!({"id":id,"params":params})
}

/// New native graphic at sequence time `at`, renamed `name`; returns its item id.
fn graphic(s: &mut Session, name: &str, at: f64, seconds: f64, first: Value) -> u64 {
    let r = run(s, "podcast.graphic.new", json!({"time":ticks(at),"duration":seconds,"commands":[first]}));
    run(s, "clip.rename", json!({"clip":r["clip"],"name":name}));
    r["item"].as_u64().unwrap()
}

/// The reference copy goes to V2 at 0 s.
fn reference(s: &mut Session, name: &str, seconds: f64, first: Value) -> u64 {
    let item = graphic(s, &format!("Reference - {name}"), 0.0, seconds, first);
    let clip = clip_of(s, item);
    run(s, "timeline.move", json!({"moves":[{"clip":clip,"track":"V2","time":0}]}));
    item
}

fn clip_of(s: &Session, item: u64) -> u64 {
    let q = s.active_sequence().unwrap();
    q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.item.0 == item).unwrap().id.0
}

/// Keys on one property: (comp seconds, value).
fn keys(s: &mut Session, item: u64, layer: &str, path: &str, ks: &[(f64, Value)]) {
    let path = prop(s, item, layer, path)["path"].as_str().unwrap().to_owned();
    for (t, v) in ks {
        g(s, item, *t, json!([op("prop.addKey", json!({"layer":layer,"path":path,"value":v}))]));
    }
}

/// Easy Ease (F9) on every key of a property.
fn ease(s: &mut Session, item: u64, layer: &str, path: &str) {
    g(s, item, 0.0, json!([op("prop.select", json!({"layer":layer,"path":path,"selectKeys":true})), op("keys.easyEase", json!({}))]));
}

fn markers(s: &mut Session, list: &[(f64, &str)]) {
    for (t, name) in list {
        run(s, "markers.add", json!({"seconds":t,"name":name}));
    }
}

fn ellipse(name: &str, size: f64, fill: &str, at: [f64; 2]) -> Value {
    op("layer.newShape", json!({"kind":"ellipse","name":name,"size":[size,size],"fill":fill,"position":at}))
}

// ---------------------------------------------------------------- lessons
// Each lesson: `start` builds the starting graphic(s) (returns the item the user works in, if
// any), `finish` does the lesson on an item (used for the reference and the completed copy).

fn ball_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    graphic(s, name, at, seconds, ellipse("Ball", 120.0, "#ff5a36", [300.0, 250.0]))
}
fn ball_finish(s: &mut Session, item: u64) {
    let pts = [(0.0, [300.0, 250.0]), (0.5, [600.0, 900.0]), (1.0, [900.0, 450.0]), (1.5, [1200.0, 900.0]), (2.0, [1500.0, 650.0]), (2.5, [1700.0, 900.0])];
    keys(s, item, "Ball", "transform/position", &pts.map(|(t, p)| (t, json!(p))));
    ease(s, item, "Ball", "transform/position");
}

fn squash_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    graphic(s, name, at, seconds, ellipse("Ball", 200.0, "#3fa7ff", [960.0, 760.0]))
}
fn squash_finish(s: &mut Session, item: u64) {
    // Pan Behind: anchor to the bottom of the ball, picture stays put.
    g(
        s,
        item,
        0.0,
        json!([
            op("prop.set", json!({"layer":"Ball","path":"transform/anchor","value":[0.0,100.0]})),
            op("prop.set", json!({"layer":"Ball","path":"transform/position","value":[960.0,860.0]}))
        ]),
    );
    let sc = [(0.0, [100.0, 100.0]), (0.3, [130.0, 70.0]), (0.6, [85.0, 120.0]), (0.9, [100.0, 100.0])];
    keys(s, item, "Ball", "transform/scale", &sc.map(|(t, v)| (t, json!(v))));
    ease(s, item, "Ball", "transform/scale");
}

fn title_finish(s: &mut Session, item: u64) {
    g(
        s,
        item,
        0.0,
        json!([
            op("layer.setText", json!({"layer":"MY TITLE","size":160,"fill":[1.0,0.82,0.2],"stroke":[0.1,0.1,0.1],"applyStroke":true,"strokeWidth":6})),
            op("layer.style.dropShadow", json!({"layers":["MY TITLE"]}))
        ]),
    );
}

fn animator_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    graphic(s, name, at, seconds, op("layer.newText", json!({"text":"REVEAL ME","name":"REVEAL ME","position":[960.0,560.0],"size":140})))
}
fn animator_finish(s: &mut Session, item: u64) {
    g(s, item, 0.0, json!([op("layer.addTextAnimator", json!({"layer":"REVEAL ME","properties":["position","opacity"]}))]));
    g(
        s,
        item,
        0.0,
        json!([
            op("prop.set", json!({"layer":"REVEAL ME","path":"text/animators/animator/properties/opacity","value":0.0})),
            op("prop.set", json!({"layer":"REVEAL ME","path":"text/animators/animator/properties/position","value":[0.0,80.0]})),
        ]),
    );
    // The range selector's Start sweeps across: characters it has passed are back to normal.
    keys(s, item, "REVEAL ME", "text/animators/animator/selectors/rangeSelector/start", &[(0.0, json!(0.0)), (2.0, json!(100.0))]);
}

fn expr_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    let item =
        graphic(s, name, at, seconds, op("layer.newShape", json!({"kind":"rect","name":"Leader","size":[160,160],"fill":"#ffb000","position":[700.0,400.0]})));
    g(s, item, 0.0, json!([ellipse("Follower", 100.0, "#00c2a8", [700.0, 700.0])]));
    g(s, item, 0.0, json!([op("layer.newShape", json!({"kind":"star","name":"Spinner","size":[220,220],"fill":"#e94fff","position":[1350.0,540.0]}))]));
    item
}
fn expr_finish(s: &mut Session, item: u64) {
    g(
        s,
        item,
        0.0,
        json!([
            op("prop.setExpression", json!({"layer":"Leader","path":"transform/position","expression":"wiggle(2, 60)"})),
            op("prop.setExpression", json!({"layer":"Spinner","path":"transform/rotation","expression":"time * 90"})),
            op("prop.pickWhip", json!({"layer":"Follower","path":"transform/position","target":{"layer":"Leader","path":"transform/position"}})),
        ]),
    );
    // After the pick whip, offset the follower below the leader.
    g(
        s,
        item,
        0.0,
        json!([op(
            "prop.setExpression",
            json!({"layer":"Follower","path":"transform/position","expression":"thisComp.layer(\"Leader\").transform.position + [0, 250]"})
        )]),
    );
}

fn shapes_finish(s: &mut Session, item: u64) {
    g(
        s,
        item,
        0.0,
        json!([op(
            "shape.newPath",
            json!({"name":"Line","vertices":[[300.0,800.0],[800.0,500.0],[1300.0,800.0],[1700.0,400.0]],"closed":false,"fill":false,"stroke":[1.0,1.0,1.0],"strokeWidth":12})
        )]),
    );
    let trim = g(s, item, 0.0, json!([op("layer.addShapeItem", json!({"layer":"Line","kind":"trim"}))]));
    let path = format!("{}/end", trim["results"][0]["path"].as_str().unwrap());
    keys(s, item, "Line", &path, &[(0.0, json!(0.0)), (2.0, json!(100.0))]);
    g(s, item, 0.0, json!([op("layer.newShape", json!({"kind":"star","name":"Stars","size":[90,90],"fill":"#ffd23f","position":[500.0,250.0]}))]));
    g(s, item, 0.0, json!([op("layer.addShapeItem", json!({"layer":"Stars","kind":"repeater"}))]));
    g(
        s,
        item,
        0.0,
        json!([
            op("prop.set", json!({"layer":"Stars","path":"contents/repeater/copies","value":6.0})),
            op("prop.set", json!({"layer":"Stars","path":"contents/repeater/transform/position","value":[160.0,0.0]}))
        ]),
    );
}

fn mask_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    graphic(s, name, at, seconds, op("layer.newSolid", json!({"name":"Photo","color":"#ff8a00"})))
}
fn mask_finish(s: &mut Session, item: u64) {
    g(s, item, 0.0, json!([op("layer.addMask", json!({"layer":"Photo","shape":"ellipse","rect":[810.0,390.0,300.0,300.0]}))]));
    g(s, item, 0.0, json!([op("prop.set", json!({"layer":"Photo","path":"masks/mask/feather","value":[80.0,80.0]}))]));
    // Program has no vertex editing for layer masks yet, so the lesson animates Mask Expansion.
    keys(s, item, "Photo", "masks/mask/expansion", &[(0.0, json!(-100.0)), (2.0, json!(400.0))]);
}
/// A property of a layer by its match path (effect parameters are addressed by their `path`).
fn prop(s: &Session, item: u64, layer: &str, match_path: &str) -> Value {
    let m = assembly_engine::podcast_graphics::motion_properties(s, assembly_project::ItemId(item), Tick::ZERO).unwrap();
    let l = m["layers"].as_array().unwrap().iter().find(|l| l["name"] == layer).unwrap().clone();
    l["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == match_path).unwrap_or_else(|| panic!("{layer} {match_path}")).clone()
}

fn fx_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    // A light background so the drop shadow shows.
    let item = graphic(s, name, at, seconds, op("layer.newSolid", json!({"name":"Background","color":"#e8e4da"})));
    g(s, item, 0.0, json!([op("layer.newText", json!({"text":"BLUR IN","name":"BLUR IN","position":[960.0,560.0],"size":180,"fill":[0.85,0.2,0.3]}))]));
    item
}
fn fx_finish(s: &mut Session, item: u64) {
    g(
        s,
        item,
        0.0,
        json!([
            op("effect.apply", json!({"effect":"Gaussian Blur","layers":["BLUR IN"]})),
            op("effect.apply", json!({"effect":"Drop Shadow","layers":["BLUR IN"]}))
        ]),
    );
    keys(s, item, "BLUR IN", "effects/ec.blur.gaussian/blurriness", &[(0.0, json!(60.0)), (1.5, json!(0.0))]);
}

fn parent_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    let item = graphic(s, name, at, seconds, ellipse("Planet", 260.0, "#2fbf71", [960.0, 540.0]));
    g(s, item, 0.0, json!([ellipse("Moon", 80.0, "#d9d9d9", [1300.0, 540.0])]));
    item
}
fn parent_finish(s: &mut Session, item: u64) {
    g(s, item, 0.0, json!([op("layer.setParent", json!({"layers":["Moon"],"parent":"Planet"}))]));
    keys(s, item, "Planet", "transform/rotation", &[(0.0, json!(0.0)), (4.0, json!(360.0))]);
    g(s, item, 0.0, json!([op("layer.precompose", json!({"layers":["Planet","Moon"],"name":"Orbit"}))]));
}

fn mix_start(s: &mut Session, at: f64, seconds: f64, name: &str) -> u64 {
    let item =
        graphic(s, name, at, seconds, op("layer.newShape", json!({"kind":"rect","name":"Bar","size":[700,120],"fill":"#1f4fd8","position":[520.0,880.0]})));
    g(s, item, 0.0, json!([op("layer.newText", json!({"text":"Jane Doe","name":"Name","position":[300.0,905.0],"size":72}))]));
    item
}

// ---------------------------------------------------------------- project

struct Lesson {
    seq: &'static str,
    /// Reference time shown on the contact sheet.
    at: f64,
    marks: &'static [(f64, &'static str)],
}

const LESSONS: [Lesson; 10] = [
    Lesson {
        seq: "01 Bouncing ball",
        at: 1.2,
        marks: &[
            (0.0, "Reference: play 0-5 s"),
            (START, "Your turn: click Ball, P, key Position (Opt+Shift+P) 5 times"),
            (START + 2.5, "Select all keys, F9 Easy Ease, Shift+F3 Graph Editor"),
        ],
    },
    Lesson {
        seq: "02 Squash and stretch",
        at: 0.3,
        marks: &[
            (0.0, "Reference: play 0-5 s"),
            (START, "Your turn: Y, drag anchor to the bottom of the ball"),
            (START + 1.0, "S, key Scale: 100 / 130x70 / 85x120 / 100"),
        ],
    },
    Lesson {
        seq: "03 Title card",
        at: 1.0,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: Type tool, click, type MY TITLE; Window > Properties")],
    },
    Lesson {
        seq: "04 Text animator",
        at: 1.2,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: Text > Animate > Opacity, Opacity 0, key Range Start 0 -> 100")],
    },
    Lesson {
        seq: "05 Expressions",
        at: 1.2,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: Opt-click stopwatches: wiggle, time * 90, pick whip")],
    },
    Lesson {
        seq: "06 Shapes and pen",
        at: 1.2,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: Pen a line, Add > Trim Paths, key End; Star + Repeater")],
    },
    Lesson {
        seq: "07 Masks",
        at: 1.0,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: select Photo, Ellipse tool drag = mask; F feather; key Mask Expansion")],
    },
    Lesson {
        seq: "08 Effects",
        at: 0.6,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: Cmd+5 Effects & Presets: Gaussian Blur, key Blurriness; Drop Shadow")],
    },
    Lesson {
        seq: "09 Parenting and precomp",
        at: 1.2,
        marks: &[(0.0, "Reference: play 0-5 s"), (START, "Your turn: parent Moon to Planet, key Planet Rotation, Cmd+Shift+C, step in")],
    },
    Lesson {
        seq: "10 Editor mixing",
        at: 1.0,
        marks: &[
            (0.0, "Reference: play 0-5 s"),
            (START, "Your turn: C razor at 9 s, edit right half; Option-drag a copy"),
            (21.0, "Esc steps out; Cmd+K = Add Edit; right-click > Composition Settings; M"),
        ],
    },
];

/// Builds every lesson; `complete` also does each lesson on the starting material.
fn build(complete: bool) -> (Session, Vec<(u64, Vec<u8>, Vec<u8>)>) {
    let mut s = Session::default();
    let mut shots = vec![];
    for (i, lesson) in LESSONS.iter().enumerate() {
        let seq =
            run(&mut s, "file.newSequence", json!({"name":lesson.seq,"width":1920,"height":1080,"fps":30,"video":3,"audio":1}))["sequence"].as_u64().unwrap();
        s.set_playhead(Tick::ZERO);
        let n = i + 1;
        let title = &lesson.seq[3..];
        match n {
            1 => {
                let r = ball_start(&mut s, 0.0, 5.0, "x");
                ball_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = ball_start(&mut s, START, 10.0, "Ball");
                if complete {
                    ball_finish(&mut s, w);
                }
            }
            2 => {
                let r = squash_start(&mut s, 0.0, 5.0, "x");
                squash_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = squash_start(&mut s, START, 10.0, "Squash ball");
                if complete {
                    squash_finish(&mut s, w);
                }
            }
            3 => {
                let text = op("layer.newText", json!({"text":"MY TITLE","name":"MY TITLE","position":[960.0,580.0],"size":100}));
                let r = reference(&mut s, title, 5.0, text.clone());
                title_finish(&mut s, r);
                if complete {
                    // Type tool click on the empty picture at 6 s (Program creates the same).
                    let w = graphic(&mut s, "MY TITLE", START, 10.0, text);
                    title_finish(&mut s, w);
                }
            }
            4 => {
                let r = animator_start(&mut s, 0.0, 5.0, "x");
                animator_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = animator_start(&mut s, START, 10.0, "Reveal me");
                if complete {
                    animator_finish(&mut s, w);
                }
            }
            5 => {
                let r = expr_start(&mut s, 0.0, 5.0, "x");
                expr_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = expr_start(&mut s, START, 10.0, "Expressions");
                if complete {
                    expr_finish(&mut s, w);
                }
            }
            6 => {
                let bg = op("layer.newSolid", json!({"name":"Background","color":"#1a1a2e"}));
                let r = reference(&mut s, title, 5.0, bg);
                shapes_finish(&mut s, r);
                if complete {
                    let w = graphic(
                        &mut s,
                        "Shapes",
                        START,
                        10.0,
                        op("layer.newShape", json!({"kind":"rect","name":"Box","size":[200,200],"fill":"#ff4d6d","position":[1500.0,800.0]})),
                    );
                    shapes_finish(&mut s, w);
                }
            }
            7 => {
                let r = mask_start(&mut s, 0.0, 5.0, "x");
                mask_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = mask_start(&mut s, START, 10.0, "Photo");
                if complete {
                    mask_finish(&mut s, w);
                }
            }
            8 => {
                let r = fx_start(&mut s, 0.0, 5.0, "x");
                fx_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = fx_start(&mut s, START, 10.0, "Blur in");
                if complete {
                    fx_finish(&mut s, w);
                }
            }
            9 => {
                let r = parent_start(&mut s, 0.0, 5.0, "x");
                parent_finish(&mut s, r);
                to_reference(&mut s, r, title);
                let w = parent_start(&mut s, START, 10.0, "Planet and moon");
                if complete {
                    parent_finish(&mut s, w);
                }
            }
            _ => {
                let r = mix_start(&mut s, 0.0, 5.0, "x");
                to_reference(&mut s, r, title);
                mix_start(&mut s, START, 8.0, "Lower third");
                if complete {
                    mix_finish(&mut s);
                }
            }
        }
        markers(&mut s, lesson.marks);
        s.set_playhead(Tick::from_seconds_f64(lesson.at));
        let a = s.render_program(1.0 / 6.0).unwrap().to_rgba8();
        s.set_playhead(Tick::from_seconds_f64(START + 1.2));
        let b = s.render_program(1.0 / 6.0).unwrap().to_rgba8();
        shots.push((seq, a, b));
    }
    run(&mut s, "sequence.open", json!({"item":shots[0].0}));
    s.set_playhead(Tick::ZERO);
    (s, shots)
}

fn to_reference(s: &mut Session, item: u64, title: &str) {
    let clip = clip_of(s, item);
    run(s, "clip.rename", json!({"clip":clip,"name":format!("Reference - {title}")}));
    run(s, "timeline.move", json!({"moves":[{"clip":clip,"track":"V2","time":0}]}));
}

/// Lesson 10 done the way an editor would: razor, Option-drag copy, marker.
fn mix_finish(s: &mut Session) {
    let v1 = |s: &Session| s.active_sequence().unwrap().video_tracks[0].items.iter().map(|c| (c.id.0, c.item.0, c.start)).collect::<Vec<_>>();
    let lower = v1(s)[0].0;
    run(s, "timeline.razor", json!({"time":ticks(9.0),"clip":lower}));
    let right = v1(s).iter().find(|c| c.2 == Tick(ticks(9.0))).unwrap().1;
    g(s, right, 0.0, json!([op("layer.setText", json!({"layer":"Name","text":"John Roe"}))]));
    run(s, "timeline.move", json!({"moves":[{"clip":lower,"track":"V1","time":ticks(22.0)}],"copy":true}));
    run(s, "markers.add", json!({"seconds":12.0,"name":"My marker"}));
}

fn contact_sheet(shots: &[(u64, Vec<u8>, Vec<u8>)], w: u32, h: u32) -> image::RgbaImage {
    let mut sheet = image::RgbaImage::from_pixel(w * 2 + 6, (h + 4) * shots.len() as u32, image::Rgba([40, 40, 40, 255]));
    for (row, (_, a, b)) in shots.iter().enumerate() {
        for (col, px) in [a, b].into_iter().enumerate() {
            let tile = image::RgbaImage::from_raw(w, h, px.clone()).unwrap();
            image::imageops::overlay(&mut sheet, &tile, (col as u32 * (w + 6)) as i64, (row as u32 * (h + 4)) as i64);
        }
    }
    sheet
}

/// Fraction of pixels that are not near-black (something rendered).
fn lit(px: &[u8]) -> f64 {
    px.chunks(4).filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 60).count() as f64 / (px.len() / 4) as f64
}

#[test]
fn tutorial_project_builds_renders_and_round_trips() {
    let (mut s, shots) = build(false);
    for (i, (_, reference, _)) in shots.iter().enumerate() {
        assert!(lit(reference) > 0.002, "lesson {} reference renders something", i + 1);
    }
    let (mut done, _) = build(true);
    let out = std::env::var_os("TUTORIAL_OUT").map(std::path::PathBuf::from);
    let dir = out.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("motion-tutorial-{}", std::process::id())));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("motion-tutorial.assembly");
    run(&mut s, "file.saveAs", json!({"path":path}));
    run(&mut done, "file.saveAs", json!({"path":dir.join("motion-tutorial-completed.assembly")}));
    // It opens again: every sequence and every graphic comes back.
    let mut back = Session::default();
    run(&mut back, "file.open", json!({"path":path}));
    assert_eq!(back.project.podcast_graphics.len(), s.project.podcast_graphics.len());
    let sequences = back.project.items.values().filter(|i| matches!(i.kind, assembly_project::ItemKind::Sequence(_))).count();
    assert_eq!(sequences, LESSONS.len());
    if out.is_some() {
        let (w, h) = (320, 180);
        assert_eq!(shots[0].1.len(), (w * h * 4) as usize, "1/6 scale of 1920x1080");
        contact_sheet(&shots, w, h).save(dir.join("motion-tutorial-contact-sheet.png")).unwrap();
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
}
