// Version two extends declarations, retaining version one's generated baseline merge.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Transform {
    position: Option<[f64;3]>,
    anchor: Option<[f64;3]>,
    scale: Option<[f64;3]>,
    orientation: Option<[f64;3]>,
    rotation: Option<f64>,
    #[serde(rename="rotationX")]
    rotation_x: Option<f64>,
    #[serde(rename="rotationY")]
    rotation_y: Option<f64>,
    opacity: Option<f64>,
}
impl Transform {
    fn values(&self) -> Vec<(&'static str,Value)> {
        let mut values = Vec::new();
        for (path,value) in [("position",self.position),("anchor",self.anchor),("scale",self.scale),("orientation",self.orientation)] {
            if let Some(value) = value { values.push((path,json!(value))); }
        }
        for (path,value) in [("rotation",self.rotation),("rotationX",self.rotation_x),("rotationY",self.rotation_y),("opacity",self.opacity)] {
            if let Some(value) = value { values.push((path,json!(value))); }
        }
        values
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Matte { layer:String, kind:String }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Easing { r#in:Option<SceneEase>, out:Option<SceneEase> }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneEase { speed:f64, influence:f64 }
fn key_path(path:&str,version:u32)->bool {
    matches!(path,"transform/position"|"transform/scale"|"transform/rotation"|"transform/opacity"|"paint/fillColor"|"paint/fillOpacity") ||
        version == 2 && matches!(path,"transform/anchor"|"transform/orientation"|"transform/rotationX"|"transform/rotationY"|"paint/trimEnd")
}
impl Key {
    fn seconds(&self,fps:f64,duration:f64,version:u32)->Result<f64> {
        let time = match (self.time,self.frame) {
            (Some(time),None)=>time,
            (None,Some(frame)) if version == 2 && frame <= 5_184_000 => frame as f64 / fps,
            _=>return Err(bad(CMD,"Keyframe needs exactly one time or version 2 frame index")),
        };
        if !time.is_finite() || !(0.0..=duration).contains(&time) { return Err(bad(CMD,"Invalid scene keyframe time")); }
        Ok(time)
    }
}
fn validate_v2(scene:&Scene)->Result<()> {
    let by_key:BTreeMap<&str,&Layer> = scene.layers.iter().map(|l|(l.key.as_str(),l)).collect();
    if by_key.len() != scene.layers.len() { return Err(bad(CMD,"Repeated semantic layer key")); }
    for layer in &scene.layers {
        if scene.version == 1 && (layer.three_d.is_some() || layer.transform.is_some() || layer.matte.is_some() || layer.tracking.is_some() || layer.kerning.is_some() || layer.keys.iter().any(|k| k.frame.is_some() || k.easing.is_some())) {
            return Err(bad(CMD,"Extended motion fields require scene version 2"));
        }
        if let Some(transform) = &layer.transform {
            for (_,value) in transform.values() {
                let valid = match value {
                    Value::Array(values)=>values.iter().all(|v|v.as_f64().is_some_and(|x|finite([x],100_000.0))),
                    value=>value.as_f64().is_some_and(|x|finite([x],100_000.0)),
                };
                if !valid { return Err(bad(CMD,"Invalid bounded transform")); }
            }
        }
        if layer.tracking.is_some_and(|x|layer.kind != "text" || !finite([x],10_000.0)) || layer.kerning.as_ref().is_some_and(|k| layer.kind != "text" || !(k.as_str().is_some_and(|s|matches!(s,"metrics"|"optical")) || k.as_f64().is_some_and(|v|finite([v],10_000.0)))) {
            return Err(bad(CMD,"Tracking and kerning require valid text values"));
        }
        if let Some(matte)=&layer.matte
            && (!by_key.contains_key(matte.layer.as_str()) || matte.layer == layer.key || !matches!(matte.kind.as_str(),"alpha"|"alphaInverted"|"luma"|"lumaInverted")) { return Err(bad(CMD,"Invalid matte reference or kind")); }
        if let Some(parent)=&layer.parent
            && by_key.get(parent.as_str()).is_none_or(|p|p.kind != "group") { return Err(bad(CMD,"Missing parent group")); }
        // Reject cycles before invoking native commands, including matte cycles.
        for matte in [false,true] {
            let mut seen = BTreeSet::new();
            let mut current = Some(layer);
            while let Some(next)=current {
                if !seen.insert(next.key.as_str()) { return Err(bad(CMD,"Cyclic scene parent or matte reference")); }
                let key = if matte { next.matte.as_ref().map(|m|m.layer.as_str()) } else { next.parent.as_deref() };
                current = key.and_then(|key|by_key.get(key).copied());
            }
        }
        let mut keyed = BTreeSet::new();
        for key in &layer.keys {
            let seconds = key.seconds(scene.fps,scene.duration,scene.version)?;
            if !key_path(&key.path,scene.version) || scene.version == 2 && !keyed.insert((key.path.as_str(),(seconds*scene.fps).round() as u64)) { return Err(bad(CMD,"Unsupported or repeated keyframe on the same native frame")); }
            let vector = matches!(key.path.as_str(),"transform/position"|"transform/scale"|"transform/anchor"|"transform/orientation");
            let color = key.path == "paint/fillColor";
            if vector && key.value.as_array().is_none_or(|v|v.len()!=3) || color && key.value.as_array().is_none_or(|v|v.len()!=4) || !vector && !color && !key.value.is_number() { return Err(bad(CMD,"Wrong native keyframe dimension")); }
            if let Some(easing)=&key.easing {
                if key.hold || easing.r#in.is_none() && easing.out.is_none() { return Err(bad(CMD,"Easing cannot be empty or combined with Hold")); }
                for ease in [&easing.r#in,&easing.out].into_iter().flatten() {
                    if !finite([ease.speed],100_000.0) || !ease.influence.is_finite() || !(0.1..=100.0).contains(&ease.influence) { return Err(bad(CMD,"Invalid ease speed or influence percent")); }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod scene_v2_tests {
    use super::*;
    fn scene()->Value { json!({"version":2,"width":640,"height":360,"fps":60,"duration":2,"source":{},"layers":[
        {"key":"card","name":"Card pivot","kind":"group","three_d":true,"transform":{"anchor":[50,50,0],"scale":[80,120,100],"rotationY":30}},
        {"key":"year","name":"Year","kind":"text","text":"2026","font":"Poppins","style":"Bold","size":100,"parent":"card","tracking":20,"kerning":"metrics","matte":{"layer":"wipe","kind":"alpha"},"keys":[{"path":"transform/position","frame":22,"value":[10,20,0],"easing":{"out":{"speed":0,"influence":50}}},{"path":"transform/position","frame":65,"value":[30,20,0],"easing":{"in":{"speed":0,"influence":50}}}]},
        {"key":"wipe","name":"Reveal","kind":"rect","rect":[400,120],"fill":[1,1,1,1]}
    ]}) }
    #[test]
    fn extended_scene_uses_native_properties_and_semantic_links() {
        let s=crate::Session::default();
        let g=convert(&s,&scene(),"Test").unwrap();
        let loaded=crate::podcast_graphics::load(&g).unwrap();
        let comp=loaded.project.comp(ec::project::ItemId(g.comp)).unwrap();
        let meta=metadata(&g);
        let year=comp.layer(ec::project::LayerId(meta["layers"]["year"].as_u64().unwrap())).unwrap();
        let card=comp.layer(ec::project::LayerId(meta["layers"]["card"].as_u64().unwrap())).unwrap();
        let wipe=comp.layer(ec::project::LayerId(meta["layers"]["wipe"].as_u64().unwrap())).unwrap();
        assert!(card.is_3d());
        assert_eq!(year.parent,Some(card.id));
        assert_eq!(year.track_matte.unwrap().layer,wipe.id);
        assert!(!wipe.switches.video);
        let p=year.props.prop("transform/position").unwrap();
        assert_eq!(p.keys.len(),2);
        assert_eq!(p.keys[0].out_interp,ec::keyframe::Interp::Bezier);
        assert_eq!(p.keys[0].out_ease[0].influence,0.5);
        assert_eq!(p.keys[0].time,ec::time::Tick::from_seconds_f64(22.0/60.0));
        assert_eq!(text_metrics(year.props.prop("text/sourceText").unwrap().value.as_text().unwrap())["tracking"],20.0);
    }
    #[test]
    fn trim_end_keys_draw_a_path_on() {
        let s=crate::Session::default();
        let path=json!({"vertices":[[0,0],[300,0]],"in_tangents":[[0,0],[0,0]],"out_tangents":[[0,0],[0,0]],"closed":false});
        let mut v=json!({"version":2,"width":640,"height":360,"fps":30,"duration":3,"source":{},"layers":[
            {"key":"line","name":"Line","kind":"path","path":path,"stroke":[1,1,1,1],"stroke_width":4,
             "keys":[{"path":"paint/trimEnd","time":0.5,"value":0},{"path":"paint/trimEnd","time":2,"value":100}]}]});
        let g=convert(&s,&v,"Test").unwrap();
        let loaded=crate::podcast_graphics::load(&g).unwrap();
        let comp=loaded.project.comp(ec::project::ItemId(g.comp)).unwrap();
        let line=comp.layer(ec::project::LayerId(metadata(&g)["layers"]["line"].as_u64().unwrap())).unwrap();
        let end=line.props.prop("contents/#1/contents/trim/end").unwrap();
        assert_eq!(end.keys.len(),2);
        assert_eq!(end.keys[0].time,ec::time::Tick::from_seconds_f64(0.5));
        assert_eq!(end.keys[1].value,ec::keyframe::Value::Scalar(100.0));
        v["layers"][0]["keys"][1]["value"]=json!(140);
        assert!(convert(&s,&v,"Test").is_err(),"trim end is a percent");
        v["layers"][0]["keys"][1]["value"]=json!(100);
        v["version"]=json!(1);
        assert!(convert(&s,&v,"Test").is_err(),"trim keys need scene version 2");
    }
    /// Renders a beat-keyed map frame by frame; `APPA_BEATS_STILLS=<dir>` also saves the frames as PNGs for a look.
    #[test]
    fn a_beat_frame_shows_the_pipeline_partly_drawn() {
        use crate::workflow::graphic_helpers as h;
        let (bottom,top,_)=h::tests::beats_map([480.0,270.0]);
        let mut layers:Vec<Value>=bottom.into_iter().chain(top).collect();
        let beats=[(0.0,json!({"do":"zoom","to":["A","B"]})),(2.0,json!({"do":"area","name":"Basin"})),(3.0,json!({"do":"line","name":"Pipe"})),
            (5.0,json!({"do":"move","icon":"tanker","along":"Pipe","seconds":2})),(6.0,json!({"do":"stat","text":"2 million a day","near":"B"}))];
        h::beat_keys(&mut layers,&beats,8.0,&json!({"canvas":[480,270],"fps":30})).unwrap();
        let s=crate::Session::default();
        let g=convert(&s,&json!({"version":2,"width":480,"height":270,"fps":30,"duration":8,"source":{},"layers":layers}),"Beats").unwrap();
        let ec=crate::podcast_graphics::load(&g).unwrap();
        let footage=crate::podcast_composition::Footage::new(&ec.project,&s.media,s.services.as_ref()).unwrap();
        let mut r=ec::render::Renderer::new(&ec.project,&footage,ec::render::RenderOpts::default());
        let pipe:Vec<[f64;2]>=serde_json::from_value(layers.iter().find(|l|l["key"]=="map-line/Pipe").unwrap()["path"]["vertices"].clone()).unwrap();
        let frame=|r:&mut ec::render::Renderer,t:f64|{ let i=r.comp_frame(ec::project::ItemId(g.comp),ec::time::Tick::from_seconds_f64(t)); (i.width,i.height,i.to_rgba8()) };
        // The route color #4FD1C5: green and blue well above red.
        let teal=|f:&(u32,u32,Vec<u8>),p:[f64;2]|{ let o=((p[1].round() as usize)*f.0 as usize+p[0].round() as usize)*4; let c=&f.2[o..o+3]; c[1]>150 && c[2]>150 && c[0]<140 };
        let mid=|a:[f64;2],b:[f64;2],u:f64|[a[0]+(b[0]-a[0])*u,a[1]+(b[1]-a[1])*u];
        let (start,end)=(mid(pipe[0],pipe[1],0.3),mid(pipe[1],pipe[2],0.8));
        let drawing=frame(&mut r,3.75);
        assert!(teal(&drawing,start),"the start of the pipeline is drawn mid-beat");
        assert!(!teal(&drawing,end),"its end is not drawn yet");
        let done=frame(&mut r,4.6);
        assert!(teal(&done,end),"fully drawn after the beat");
        if let Ok(dir)=std::env::var("APPA_BEATS_STILLS") {
            std::fs::create_dir_all(&dir).unwrap();
            for t in [0.0,1.6,2.4,3.75,5.0,6.0,7.5] {
                let (w,h,px)=frame(&mut r,t);
                image::RgbaImage::from_raw(w,h,px).unwrap().save(format!("{dir}/beat-{t:04.2}s.png")).unwrap();
            }
        }
    }
    #[test]
    fn hostile_extended_fields_and_references_fail_cleanly() {
        let s=crate::Session::default();
        for change in [0,1,2,3,4,5] {
            let mut v=scene();
            match change {
                0=>v["layers"][0]["transform"]["typo"]=json!(1),
                1=>v["layers"][1]["matte"]["layer"]=json!("missing"),
                2=>v["layers"][0]["parent"]=json!("card"),
                3=>v["layers"][1]["keys"][0]["easing"]["out"]["influence"]=json!(101),
                4=>v["version"]=json!(1),
                _=>v["layers"][1]["keys"][0]["time"]=json!(1),
            }
            assert!(convert(&s,&v,"Test").is_err(),"accepted hostile case {change}");
        }
    }
}
