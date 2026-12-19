//! Motion commands opened to Assistant proposals (podcast_motion_reach.rs): each area runs in the
//! isolated preview session, lands as one Undo, and keeps its native parameter contract.
use assembly_engine::{Session, podcast_assistant};
use serde_json::{Value, json};

fn setup() -> (Session, u64, u64, u64) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    let scene = json!({"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{"prompt":"lower third"},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[380,96],"position":[320,270],"fill":[0.1,0.2,0.4,1]},
        {"key":"speaker","name":"Speaker","kind":"text","text":"Maya Chen","font":"Inter","size":34,"position":[160,270],"fill":[1,1,1,1]}]});
    let item = s.execute("podcast.graphic.importScene", json!({"scene":scene,"time":0})).unwrap()["item"].as_u64().unwrap();
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    let layers = &c["graphic"]["generation"]["layers"];
    (s, item, layers["plate"].as_u64().unwrap(), layers["speaker"].as_u64().unwrap())
}

fn plan(s: &mut Session, item: u64, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],
        "commands":[{"id":"podcast.graphic.command","params":if commands.is_array() {json!({"item":item,"commands":commands})} else {commands}}]})
}

/// Preview leaves the project alone; apply is one Undo; undo restores the project.
fn propose(s: &mut Session, item: u64, commands: Value) -> Value {
    let request = plan(s, item, commands);
    let (before, undo) = (s.project.clone(), s.history.undo.len());
    let preview = podcast_assistant::preview_batch(s, &request).unwrap();
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), undo);
    let applied = podcast_assistant::apply_batch(s, &request).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    assert_eq!(preview["results"], applied["results"]);
    applied["results"][0]["results"].clone()
}

fn rejected(s: &mut Session, item: u64, commands: Value) -> String {
    let request = plan(s, item, commands);
    let before = s.project.clone();
    let error = podcast_assistant::preview_batch(s, &request).unwrap_err().to_string();
    assert!(podcast_assistant::apply_batch(s, &request).is_err());
    assert_eq!(s.project, before);
    error
}

fn inspect(s: &mut Session, p: Value) -> Vec<Value> {
    s.execute("podcast.assistant.inspect", p).unwrap()["entries"].as_array().unwrap().clone()
}

#[test]
fn keyframes_easing_and_expressions_with_validation() {
    let (mut s, item, plate, _) = setup();
    propose(
        &mut s,
        item,
        json!([
            {"id":"prop.addKey","params":{"layer":plate,"path":"transform/position","time":0,"value":[100,270,0]}},
            {"id":"prop.addKey","params":{"layer":plate,"path":"transform/position","time":1,"value":[320,270,0]}},
            {"id":"keys.setSpatialTangents","params":{"layer":plate,"path":"transform/position","time":1,"in":[-40,0]}},
            {"id":"keys.selectAll","params":{"layers":[plate]}},
            {"id":"keys.easyEaseIn","params":{}},
            {"id":"keys.easyEaseOut","params":{}},
            {"id":"layer.setTransform","params":{"layers":[plate],"prop":"rotation","value":15}},
            {"id":"prop.setExpression","params":{"layer":plate,"path":"transform/opacity","expression":"50 + 10"}},
            {"id":"prop.convertExpressionToKeyframes","params":{"layer":plate,"path":"transform/opacity"}}
        ]),
    );
    let keys = inspect(&mut s, json!({"scope":"keyframes","item":item,"layer":plate,"path":"transform/position"}));
    assert_eq!(keys.len(), 2);
    assert!(keys.iter().all(|k| k["nativeKey"].is_object()), "keyframes expose native easing");
    let opacity = inspect(&mut s, json!({"scope":"properties","item":item,"layer":plate,"path":"transform/opacity"}));
    assert!(opacity[0]["keyframes"].as_u64().unwrap() > 0, "{opacity:?}");
    propose(
        &mut s,
        item,
        json!([{"id":"keys.selectAll","params":{"layers":[plate]}},{"id":"keys.smooth","params":{}},{"id":"keys.wiggle","params":{"magnitude":5,"seed":1}}]),
    );
    // Validation: a syntax error is refused for the Assistant, an empty expression clears.
    assert!(
        rejected(&mut s, item, json!([{"id":"prop.setExpression","params":{"layer":plate,"path":"transform/rotation","expression":"((("}}]))
            .contains("expression error")
    );
    propose(&mut s, item, json!([{"id":"prop.setExpression","params":{"layer":plate,"path":"transform/rotation","expression":"time * 10"}}]));
    propose(&mut s, item, json!([{"id":"prop.setExpression","params":{"layer":plate,"path":"transform/rotation","expression":""}}]));
    let rotation = inspect(&mut s, json!({"scope":"properties","item":item,"layer":plate,"path":"transform/rotation"}));
    assert!(rotation[0]["expression"].is_null());
}

#[test]
fn text_styles_and_strokes() {
    let (mut s, item, plate, speaker) = setup();
    propose(
        &mut s,
        item,
        json!([
            {"id":"layer.setText","params":{"layer":speaker,"text":"Maya Chen, host","box":[20,240,300,80],"justify":"center"}},
            {"id":"layer.applyTextPreset","params":{"layer":speaker,"preset":"fadeUpCharacters"}},
            {"id":"layer.style.add","params":{"layers":[speaker],"style":"outerGlow"}},
            {"id":"layer.style.stroke","params":{"layers":[plate]}},
            {"id":"layer.style.gradientOverlay","params":{"layers":[plate]}},
            {"id":"layer.style.innerShadow","params":{"layers":[plate]}},
            {"id":"layer.style.innerGlow","params":{"layers":[plate]}},
            {"id":"layer.style.bevelEmboss","params":{"layers":[plate]}},
            {"id":"layer.style.satin","params":{"layers":[plate]}},
            {"id":"layer.style.colorOverlay","params":{"layers":[plate]}},
            {"id":"layer.style.outerGlow","params":{"layers":[plate]}},
            {"id":"layer.style.globalLight","params":{"angle":45}}
        ]),
    );
    let groups = inspect(&mut s, json!({"scope":"groups","item":item,"layer":plate,"limit":100}));
    for style in ["outerGlow", "stroke", "gradientOverlay", "innerShadow", "innerGlow", "bevelEmboss", "satin", "colorOverlay"] {
        assert!(groups.iter().any(|g| g["match"] == style), "{style}");
    }
    propose(
        &mut s,
        item,
        json!([{"id":"layer.style.remove","params":{"layer":speaker,"style":"outerGlow"}},{"id":"text.removeAllAnimators","params":{"layers":[speaker]}}]),
    );
    propose(&mut s, item, json!([{"id":"layer.style.removeAll","params":{"layers":[plate]}}]));
    // Shape strokes: a stroke item, then dashes, taper and wave on it.
    propose(&mut s, item, json!([{"id":"layer.addShapeItem","params":{"layer":plate,"kind":"stroke"}}]));
    let stroke = inspect(&mut s, json!({"scope":"groups","item":item,"layer":plate,"limit":100}))
        .into_iter()
        .rev()
        .find(|g| g["match"].as_str().is_some_and(|m| m.to_lowercase().contains("stroke")))
        .unwrap()["uid"]
        .clone();
    propose(
        &mut s,
        item,
        json!([
            {"id":"shape.dashes.add","params":{"layer":plate,"prop":stroke}},
            {"id":"shape.stroke.taper","params":{"layer":plate,"prop":stroke,"startLength":10}},
            {"id":"shape.stroke.wave","params":{"layer":plate,"prop":stroke,"amount":20}},
            {"id":"shape.dashes.remove","params":{"layer":plate,"prop":stroke}}
        ]),
    );
}

#[test]
fn masks_points_feather_and_modes() {
    let (mut s, item, plate, _) = setup();
    propose(&mut s, item, json!([{"id":"layer.addMask","params":{"layer":plate,"shape":"rect","rect":[0,0,200,60]}}]));
    let mask = inspect(&mut s, json!({"scope":"groups","item":item,"layer":plate,"limit":100}))
        .into_iter()
        .find(|g| g["kind"].get("Mask").is_some() || g["kind"].to_string().contains("mode"))
        .unwrap();
    let uid = mask["uid"].clone();
    propose(
        &mut s,
        item,
        json!([
            {"id":"mask.addVertex","params":{"layer":plate,"mask":uid,"point":[100,80]}},
            {"id":"mask.setVertex","params":{"layer":plate,"mask":uid,"index":0,"point":[5,5]}},
            {"id":"mask.insertVertex","params":{"layer":plate,"mask":uid,"segment":0,"t":0.5}},
            {"id":"mask.convertVertex","params":{"layer":plate,"mask":uid,"index":1,"smooth":true}},
            {"id":"mask.setClosed","params":{"layer":plate,"mask":uid,"closed":true}},
            {"id":"mask.featherPoint.add","params":{"layer":plate,"mask":uid,"segment":0,"t":0.5,"radius":8}},
            {"id":"mask.featherPoint.set","params":{"layer":plate,"mask":uid,"index":0,"radius":12}},
            {"id":"layer.mask.set","params":{"layer":plate,"mask":uid,"field":"feather","value":6}},
            {"id":"layer.mask.mode","params":{"layer":plate,"mask":uid,"mode":"Subtract"}},
            {"id":"layer.mask.invert","params":{"layer":plate,"mask":uid,"value":true}},
            {"id":"layer.mask.motionBlur","params":{"layer":plate,"mask":uid,"mode":"off"}},
            {"id":"layer.mask.featherFalloff","params":{"layer":plate,"mask":uid,"mode":"linear"}},
            {"id":"prop.renameGroup","params":{"layer":plate,"prop":uid,"name":"Cutout"}}
        ]),
    );
    let after = inspect(&mut s, json!({"scope":"groups","item":item,"layer":plate,"limit":100}));
    let row = after.iter().find(|g| g["uid"] == uid).unwrap();
    assert_eq!(row["name"], "Cutout");
    assert!(row["kind"].to_string().contains("Subtract"), "{row}");
    propose(
        &mut s,
        item,
        json!([
            {"id":"mask.featherPoint.remove","params":{"layer":plate,"mask":uid,"all":true}},
            {"id":"layer.mask.shape","params":{"layer":plate,"mask":uid,"rect":[10,10,50,50],"shape":"ellipse"}},
            {"id":"layer.mask.reset","params":{"layer":plate,"mask":uid}},
            {"id":"prop.duplicateGroup","params":{"layer":plate,"prop":uid}},
            {"id":"prop.moveGroup","params":{"layer":plate,"prop":uid,"index":2}},
            {"id":"prop.setGroupEnabled","params":{"layer":plate,"prop":uid,"value":false}}
        ]),
    );
    propose(&mut s, item, json!([{"id":"prop.removeGroup","params":{"layer":plate,"prop":uid}},{"id":"mask.remove","params":{"layer":plate,"mask":1}}]));
    propose(&mut s, item, json!([{"id":"layer.addMask","params":{"layer":plate}},{"id":"mask.removeAll","params":{"layer":plate}}]));
}

#[test]
fn template_controls_camera_and_markers() {
    let (mut s, item, plate, speaker) = setup();
    // A template is a precomposition; its instance layer in the root takes overrides.
    propose(&mut s, item, json!([{"id":"layer.precompose","params":{"layers":[plate,speaker],"name":"Template","mode":"move"}}]));
    let comps = inspect(&mut s, json!({"scope":"compositions","item":item}));
    let inner = comps.iter().find(|c| c["root"] == false).unwrap()["comp"].clone();
    let root = comps.iter().find(|c| c["root"] == true).unwrap()["comp"].clone();
    let instance = inspect(&mut s, json!({"scope":"layers","item":item,"comp":root}))[0]["layer"].clone();
    let layers = inspect(&mut s, json!({"scope":"layers","item":item,"comp":inner}));
    let named = |n: &str| layers.iter().find(|l| l["name"] == n).unwrap()["layer"].clone();
    let (plate, speaker) = (named("Plate"), named("Speaker"));
    let inside = |commands: Value| json!({"item":item,"compPath":[instance],"commands":commands});
    let added = propose(
        &mut s,
        item,
        inside(json!([
            {"id":"essential.setPrimary","params":{"comp":inner}},
            {"id":"essential.setName","params":{"name":"Lower third"}},
            {"id":"essential.addGroup","params":{"name":"Names"}},
            {"id":"essential.addProperty","params":{"layer":speaker,"path":"text/sourceText","name":"Name"}},
            {"id":"essential.addProperty","params":{"layer":plate,"path":"transform/opacity","name":"Plate"}},
            {"id":"essential.addComment","params":{"text":"Speaker name"}}
        ])),
    );
    assert_eq!(added.as_array().unwrap().len(), 6);
    let comps = inspect(&mut s, json!({"scope":"compositions","item":item,"comp":inner}));
    let controls = comps[0]["templateControls"]["controls"].as_array().unwrap().clone();
    assert_eq!(comps[0]["templateControls"]["name"], "Lower third");
    let id = |name: &str| controls.iter().find(|c| c["name"] == name).unwrap()["id"].clone();
    let (name, plate_control, group) = (id("Name"), id("Plate"), id("Names"));
    propose(
        &mut s,
        item,
        inside(json!([
            {"id":"essential.rename","params":{"control":name,"name":"Guest"}},
            {"id":"essential.move","params":{"control":name,"group":group}},
            {"id":"essential.addMirror","params":{"control":plate_control,"name":"Plate again"}},
            {"id":"essential.linkProperty","params":{"control":plate_control,"layer":speaker,"path":"transform/opacity"}},
            {"id":"essential.unlinkProperty","params":{"control":plate_control,"layer":speaker,"path":"transform/opacity"}},
            {"id":"essential.remove","params":{"control":plate_control}}
        ])),
    );
    propose(
        &mut s,
        item,
        json!([{"id":"essential.set","params":{"layer":instance,"control":"Guest","value":"Ana Ruiz"}},{"id":"essential.revert","params":{"layer":instance}}]),
    );
    propose(
        &mut s,
        item,
        json!([{"id":"essential.set","params":{"layer":instance,"control":"Guest","value":"Ana Ruiz"}},{"id":"essential.pushToComp","params":{"layer":instance}}]),
    );

    let (mut s, item, plate, speaker) = setup();
    let camera = propose(&mut s, item, json!([{"id":"layer.newCamera","params":{}}]))[0]["layer"].clone();
    propose(
        &mut s,
        item,
        json!([
            {"id":"layer.setSwitch","params":{"layer":speaker,"switch":"threeD","value":true}},
            {"id":"layer.autoOrient","params":{"layers":[speaker],"mode":"towardsCamera"}},
            {"id":"camera.orbit","params":{"layer":camera,"yaw":10,"pitch":5}},
            {"id":"camera.pan","params":{"layer":camera,"dx":20,"dy":0}},
            {"id":"camera.dolly","params":{"layer":camera,"amount":50}},
            {"id":"camera.orbitNull","params":{"layer":camera}},
            {"id":"comp.addMarker","params":{"time":1,"comment":"Name in"}},
            {"id":"layer.addMarker","params":{"layers":[plate],"time":0.5,"comment":"Plate"}}
        ]),
    );
    let comps = inspect(&mut s, json!({"scope":"compositions","item":item}));
    assert_eq!(comps[0]["markers"][0]["comment"], "Name in");
    let layers = inspect(&mut s, json!({"scope":"layers","item":item,"layer":plate}));
    assert_eq!(layers[0]["markers"][0]["comment"], "Plate");
    let speaker_row = inspect(&mut s, json!({"scope":"layers","item":item,"layer":speaker}));
    assert_ne!(speaker_row[0]["autoOrient"], json!("off"));
}

/// Every wrapped native motion command keeps its contract: unknown keys are refused in preview
/// without touching the project; file/export/render commands stay outside the wrapper.
#[test]
fn opened_commands_keep_native_contracts_and_blocked_stays_blocked() {
    let (mut s, item, plate, _) = setup();
    let wrapped = s.execute("podcast.graphic.commands", json!({})).unwrap();
    let native: Vec<&str> = assembly_motion_engine::command_specs().iter().map(|c| c.id).collect();
    for row in wrapped.as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        if !native.contains(&id) {
            continue;
        }
        // Where the same call without the stray key is accepted, the stray key alone must refuse it.
        let clean = plan(&mut s, item, json!([{"id":id,"params":{"layer":plate}}]));
        let accepted = podcast_assistant::preview_batch(&mut s, &clean).is_ok();
        let error = rejected(&mut s, item, json!([{"id":id,"params":{"layer":plate,"notAParameter":1}}]));
        assert!(!accepted || error.contains("notAParameter"), "{id}: {error}");
    }
    for id in [
        "essential.exportTemplate",
        "essential.importTemplate",
        "comp.saveFrameAs",
        "file.save",
        "renderQueue.render",
        "camera.analyze",
        "text.insert",
        "mask.moveVertices",
        "paint.stroke",
        "layer.new3dPrimitive",
    ] {
        assert!(wrapped.as_array().unwrap().iter().all(|r| r["id"] != id), "{id} must stay blocked");
        assert!(rejected(&mut s, item, json!([{"id":id,"params":{}}])).contains("not an embedded composition command"));
    }
    let catalog = s.execute("podcast.assistant.catalog", json!({"query":"essential.set","limit":100})).unwrap();
    // + 1 3D Scene layer command (useCompCamera, docs/compose-3d.md; V1 removed attach/detach/attachOptions/setTexture)
    // + 1 layer.newFinish (lane finishing: grade + bloom + grain adjustment layer)
    // + 1 layer.newCode (ceiling code-layer-2d: 2D code layer)
    // + 2 motion helpers (comp.new nested, prop.animate)
    // + 4 2.5D camera rig commands (camera.setFocusToLayer / linkFocusToLayer / linkFocusToPoi, light.controlWithCamera)
    // + 1 layer.newGrid (grid / table / list in one command)
    // + 2 parity layers lane (layer.pasteSvg, layer.create limited to shapes / masks from text)
    // + 2 parity2 core lane (keys.pasteData, keys.copyData: The reference motion graphics app Keyframe Data text)
    assert_eq!(catalog["proposalAllowedMotionCommands"], 113 + 70 + 1 + 1 + 1 + 2 + 4 + 1 + 2 + 2, "113 before this lane");
    let row = catalog["entries"].as_array().unwrap().iter().find(|r| r["id"] == "essential.set").unwrap();
    assert_eq!(row["proposalAllowed"], true);
}
