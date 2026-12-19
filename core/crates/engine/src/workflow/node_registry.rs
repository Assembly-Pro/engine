//! Typed node catalog. A declaration is not an installed executable adapter.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Prepare,
    Review,
    Native,
    Export,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unavailable,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub name: String,
    pub kind: String,
    pub required: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeType {
    pub id: String,
    pub version: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
    pub settings_schema: Value,
    pub effect: Effect,
    pub availability: Availability,
    pub availability_reason: Option<String>,
    pub adapter: Option<String>,
}
impl NodeType {
    pub fn executable(&self) -> bool {
        self.availability == Availability::Available && self.version == "1" && self.adapter.as_deref().is_some_and(|id| Some(id) == adapter_id(&self.id))
    }
    /// Registry-owned validation, deliberately limited to the implemented schemas.
    pub fn validate_settings(&self, settings: &Value) -> Result<(), String> {
        let object = settings.as_object().ok_or("Settings must be an object")?;
        let properties = self.settings_schema["properties"].as_object().ok_or("Invalid registry settings schema")?;
        if object.keys().any(|key| !properties.contains_key(key)) {
            return Err("Unsupported settings field".into());
        }
        for required in self.settings_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !object.contains_key(required) {
                return Err(format!("Missing setting: {required}"));
            }
        }
        for (name, value) in object {
            check_setting(name, properties.get(name).ok_or("Unsupported settings field")?, value)?;
        }
        Ok(())
    }
}
/// One setting value against its schema. Scalars as before; `array` (bounded by `maxItems`, typed by `items`) and
/// closed `object` (no unknown keys) recurse, so exceptions and moment references validate like any setting.
fn check_setting(name: &str, schema: &Value, value: &Value) -> Result<(), String> {
    // `anyOf`: the value fits one of the alternatives (e.g. captions `avoid`: a list, or "auto").
    if let Some(alternatives) = schema["anyOf"].as_array() {
        return alternatives.iter().find_map(|a| check_setting(name, a, value).ok()).ok_or(format!("Invalid type for setting: {name}"));
    }
    let valid = match schema["type"].as_str() {
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.as_u64().is_some(),
        Some("number") => value.as_f64().is_some_and(|n| n.is_finite()),
        Some("string") => value.as_str().is_some(),
        Some("array") => value.is_array() && schema["maxItems"].is_u64() && schema["items"].is_object(),
        Some("object") => value.is_object() && schema["properties"].is_object(),
        _ => false,
    };
    if !valid {
        return Err(format!("Invalid type for setting: {name}"));
    }
    if let Some(text) = value.as_str()
        && (schema["minLength"].as_u64().is_some_and(|min| text.chars().count() < min as usize)
            || schema["maxLength"].as_u64().is_some_and(|max| text.chars().count() > max as usize)
            || schema["enum"].as_array().is_some_and(|values| !values.contains(value))
            || (schema["format"] == "color" && !is_color(text)))
    {
        return Err(format!("Setting outside supported values: {name}"));
    }
    if let Some(n) = value.as_f64()
        && (schema["minimum"].as_f64().is_some_and(|min| n < min) || schema["maximum"].as_f64().is_some_and(|max| n > max))
    {
        return Err(format!("Setting outside supported bounds: {name}"));
    }
    if let Some(items) = value.as_array() {
        if schema["maxItems"].as_u64().is_some_and(|max| items.len() as u64 > max) || schema["minItems"].as_u64().is_some_and(|min| (items.len() as u64) < min)
        {
            return Err(format!("Setting outside supported bounds: {name}"));
        }
        for (i, item) in items.iter().enumerate() {
            check_setting(&format!("{name}.{i}"), &schema["items"], item)?;
        }
    }
    if let Some(fields) = value.as_object() {
        let properties = schema["properties"].as_object().ok_or("Invalid registry settings schema")?;
        if let Some(key) = fields.keys().find(|key| !properties.contains_key(*key)) {
            return Err(format!("Unsupported settings field: {name}.{key}"));
        }
        for required in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !fields.contains_key(required) {
                return Err(format!("Missing setting: {name}.{required}"));
            }
        }
        for (key, field) in fields {
            check_setting(&format!("{name}.{key}"), properties.get(key).ok_or("Unsupported settings field")?, field)?;
        }
    }
    Ok(())
}
/// Fixed handler identities. Imported graph data cannot add commands or adapters.
pub fn adapter_id(node_type: &str) -> Option<&'static str> {
    match node_type {
        "lecture.selections" => Some("appa.native.lecture.selections/1"),
        "lecture.selections.file" => Some("appa.native.lecture.selections.file/1"),
        "lecture.clips.prepare" => Some("appa.native.lecture.clips.prepare/1"),
        "lecture.thumbnails.prepare" => Some("appa.native.lecture.thumbnails.prepare/1"),
        "review.derivatives" => Some("appa.native.review.derivatives/1"),
        "lecture.band.plan" => Some("appa.native.lecture.band.plan/1"),
        "lecture.chapters.plan" => Some("appa.native.lecture.chapters.plan/1"),
        "lecture.scenes.plan" => Some("appa.native.lecture.scenes.plan/1"),
        "assemble.sequence" => Some("appa.native.assemble.sequence/1"),
        "still.save" => Some("appa.native.still.save/1"),
        "map.prepare" => Some("appa.native.map.prepare/1"),
        "export.plan" => Some("appa.native.export.plan/1"),
        "export.apply" => Some("appa.native.export.apply/1"),
        "artifact.supplied" => Some("appa.native.artifact.supplied/1"),
        "review.artifact" => Some("appa.native.review.artifact/1"),
        "scene.plan" => Some("appa.native.scene.plan/1"),
        "media.file" => Some("appa.native.media.file/1"),
        "footage.log" => Some("appa.native.footage.log/1"),
        "moments.pick" => Some("appa.native.moments.pick/1"),
        "project.context" => Some("appa.native.project.context/1"),
        "episode.context" => Some("appa.native.episode.context/1"),
        "cuts.version" => Some("appa.native.cuts.version/1"),
        "review.cuts" => Some("appa.native.review.cuts/1"),
        "cuts.apply" => Some("appa.native.cuts.apply/1"),
        "project.tracks" => Some("appa.native.project.tracks/1"),
        "audio.gain.plan" => Some("appa.native.audio.gain.plan/1"),
        // Block 3 sound pass step.
        "sound.level.plan" => Some("appa.native.sound.level.plan/1"),
        // Interview camera steps (step-library inventory, camera setup).
        "multicam.build" => Some("appa.native.multicam.build/1"),
        "multicam.switch" => Some("appa.native.multicam.switch/1"),
        "review.native" => Some("appa.native.review.native/1"),
        "native.apply" => Some("appa.native.native.apply/1"),
        "native.result_context" => Some("appa.native.native.result_context/1"),
        "cuts.result_context" => Some("appa.native.cuts.result_context/1"),
        "cleanup.suggest" => Some("appa.native.cleanup.suggest/1"),
        "judgment.edit" => Some("appa.native.judgment.edit/1"),
        "media.import" => Some("appa.native.media.import/1"),
        "footage.analyze" => Some("appa.native.footage.analyze/1"),
        "edit.check" => Some("appa.native.edit.check/1"),
        "layout.review" => Some("appa.native.layout.review/1"),
        "media.place" => Some("appa.native.media.place/1"),
        "audio.place" => Some("appa.native.audio.place/1"),
        "captions.add" => Some("appa.native.captions.add/1"),
        "chapters.find" => Some("appa.native.chapters.find/1"),
        "text.write" => Some("appa.native.text.write/1"),
        "edit.plan" => Some("appa.native.edit.plan/1"),
        // Picture steps (graph_picture).
        "shot.frame" => Some("appa.native.shot.frame/1"),
        "color.apply" => Some("appa.native.color.apply/1"),
        "clip.stabilize" => Some("appa.native.clip.stabilize/1"),
        "subject.cutout" => Some("appa.native.subject.cutout/1"),
        "clip.key" => Some("appa.native.clip.key/1"),
        "graphic.place" => Some("appa.native.graphic.place/1"),
        "graphic.create" => Some("appa.native.graphic.create/1"),
        _ => None,
    }
}
/// Sequence pixels covered by persistent show graphics (shot.frame frames in the rest); same shape as the style kit's
/// `reserve`.
fn reserve_schema() -> Value {
    let px = || json!({"type":"number","minimum":0.0,"maximum":8192.0});
    json!({"type":"object","title":"Keep faces clear of (pixels covered by show graphics; empty = the show style kit's)","additionalProperties":false,
        "properties":{"left_px":px(),"right_px":px(),"top_px":px(),"bottom_px":px()}})
}
/// `#RRGGBB`, the only colour form workflow settings accept.
pub fn is_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text.bytes().skip(1).all(|b| b.is_ascii_hexdigit())
}
/// Thumbnail look settings: (setting, worker input key, default). Defaults are the original
/// thumbnail treatment; a value equal to its default is never sent, so old graphs render unchanged.
pub const THUMBNAIL_LOOK: [(&str, &str, &str); 4] = [
    ("background_color", "backgroundColor", "#F4F4F4"),
    ("accent_color", "accentColor", "#E8424F"),
    ("text_color", "textColor", "#333336"),
    ("font", "font", "Poppins"),
];
/// Bundled scene fonts that have both the Medium and SemiBold cuts the thumbnail uses.
pub const THUMBNAIL_FONTS: [&str; 3] = ["Poppins", "DM Sans", "Spectral"];
fn thumbnail_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["camera_item","brand_name"],"properties":{
        "camera_item":{"type":"integer","minimum":0,"x-options-source":"camera-items"},
        "brand_name":{"type":"string","title":"Series name (Organization / Series)","minLength":1,"maxLength":240,"default":"SHOW NAME / SERIES"},
        "background_color":{"type":"string","format":"color","title":"Background color","default":THUMBNAIL_LOOK[0].2},
        "accent_color":{"type":"string","format":"color","title":"Accent color","default":THUMBNAIL_LOOK[1].2},
        "text_color":{"type":"string","format":"color","title":"Text color","default":THUMBNAIL_LOOK[2].2},
        "font":{"type":"string","title":"Font","enum":THUMBNAIL_FONTS,"default":THUMBNAIL_LOOK[3].2}}})
}
fn port(name: &str, kind: &str) -> Port {
    Port { name: name.into(), kind: kind.into(), required: true }
}
pub fn catalog() -> Vec<NodeType> {
    let empty = json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
    let mut types: Vec<NodeType> = [
        ("media.file", "Media file", "Input", "Picks a video or audio file from your computer to use in this workflow.", None, ("media", "media-file"), Effect::Read),
        ("project.context", "Project context", "Project", "Starts from the project you have open right now.", None, ("project", "project-ref"), Effect::Read),
        ("episode.context", "Episode context", "Episode", "Loads the episode's saved transcript and analysis.", None, ("context", "transcript-analysis"), Effect::Read),
        ("review.cuts", "Review cuts", "Review", "Lets you approve or skip each suggested cut before anything changes.", Some(("suggestions", "cut-suggestions")), ("reviewed", "reviewed-cuts"), Effect::Review),
        ("cuts.apply", "Apply cuts", "Cuts", "Applies the cuts you approved as a new version of the episode timeline.", Some(("reviewed", "reviewed-cuts")), ("result", "native-cut-result"), Effect::Native),
        ("project.tracks", "Project tracks", "Project", "Lists the audio and video tracks in the current sequence.", Some(("project", "project-ref")), ("tracks", "track-list"), Effect::Read),
        ("audio.gain.plan", "Plan track gain", "Audio", "Proposes a volume change for one audio track.", Some(("tracks", "track-list")), ("proposal", "native-edit-proposal"), Effect::Prepare),
        ("sound.level.plan", "Plan sound levels", "Audio", "Measures each audio track and proposes levels so they all sound equally loud.", Some(("tracks", "track-list")), ("proposal", "native-edit-proposal"), Effect::Prepare),
        ("review.native", "Review native edit", "Review", "Lets you check a proposed edit and approve it before it is applied.", Some(("proposal", "native-edit-proposal")), ("reviewed", "reviewed-native-edit"), Effect::Review),
        ("native.apply", "Apply native edit", "Native", "Applies an edit you approved to the project.", Some(("reviewed", "reviewed-native-edit")), ("result", "native-edit-result"), Effect::Native),
        ("native.result_context", "Native result context", "Native", "Continues from the sequence the previous edit created.", Some(("result", "native-edit-result")), ("project", "project-ref"), Effect::Read),
        ("cuts.result_context", "Cut result context", "Cuts", "Continues from the sequence the applied cuts created.", Some(("result", "native-cut-result")), ("project", "project-ref"), Effect::Read),
    ].into_iter().map(|(id,name,category,description,input,output,effect)| {
        let settings_schema = match id {
            "media.file" => json!({"type":"object","additionalProperties":false,"required":["path"],"properties":{"path":{"type":"string","minLength":1,"maxLength":4096,"format":"local-file"}}}),
            // Match the actual native track fader bounds.
            "audio.gain.plan" => json!({"type":"object","additionalProperties":false,"required":["target_track","volume_db"],"properties":{"target_track":{"type":"integer","minimum":0,"x-options-source":"tracks"},"volume_db":{"type":"number","minimum":-96.0,"maximum":15.0}}}),
            // target_lufs defaults to prefs.audio.loudness_target at plan time when omitted.
            "sound.level.plan" => json!({"type":"object","additionalProperties":false,"required":[],"properties":{"target_lufs":{"type":"number","minimum":-30.0,"maximum":-8.0},"denoise":{"type":"boolean","default":false}}}),
            _ => empty.clone(),
        };
        NodeType { id:id.into(),version:"1".into(),name:name.into(),category:category.into(),description:description.into(),inputs:input.map(|(n,k)|vec![port(n,k)]).unwrap_or_default(),outputs:vec![port(output.0,output.1)],settings_schema,effect,availability:Availability::Available,availability_reason:None,adapter:adapter_id(id).map(str::to_owned) }
    }).collect();
    types.push(NodeType { id:"cuts.version".into(),version:"1".into(),name:"Previous cut version".into(),category:"Cuts".into(),description:"Checks an earlier cut version against the original recording so past cuts carry over correctly.".into(),inputs:vec![port("project","project-ref")],outputs:vec![port("history","cut-history")],settings_schema:json!({"type":"object","additionalProperties":false,"required":["sequence"],"properties":{"sequence":{"type":"integer","minimum":0,"x-options-source":"cut-versions"}}}),effect:Effect::Read,availability:Availability::Available,availability_reason:None,adapter:adapter_id("cuts.version").map(str::to_owned) });
    for (id, name, description, inputs, output, effect, schema) in [
        (
            "artifact.supplied",
            "Supplied content",
            "Loads and checks a prepared file for this workflow, such as a scene list.",
            vec![],
            port("artifact", "supplied-artifact"),
            Effect::Prepare,
            json!({"type":"object","additionalProperties":false,"required":["path","contract"],"properties":{"path":{"type":"string","minLength":1,"maxLength":4096,"format":"local-file"},"contract":{"type":"string","enum":["scene-bundle"]}}}),
        ),
        (
            "review.artifact",
            "Review supplied content",
            "Lets you read the supplied file and approve it before it is used.",
            vec![port("artifact", "supplied-artifact")],
            port("approved", "reviewed-artifact"),
            Effect::Review,
            empty.clone(),
        ),
        (
            "scene.plan",
            "Plan native scenes",
            "Checks supplied timeline scenes against the open project and prepares them for review.",
            vec![port("project", "project-ref"), port("authored", "reviewed-artifact")],
            port("proposal", "native-edit-proposal"),
            Effect::Prepare,
            empty.clone(),
        ),
    ] {
        types.push(NodeType {
            id: id.into(),
            version: "1".into(),
            name: name.into(),
            category: "Content".into(),
            description: description.into(),
            inputs,
            outputs: vec![output],
            settings_schema: schema,
            effect,
            availability: Availability::Available,
            availability_reason: None,
            adapter: adapter_id(id).map(str::to_owned),
        });
    }
    for (id, name, inputs, output, effect, schema) in [
        (
            "lecture.selections",
            "Choose lecture excerpts",
            vec![port("project", "project-ref")],
            port("selections", "lecture-selections"),
            Effect::Review,
            empty.clone(),
        ),
        (
            "lecture.selections.file",
            "Load saved excerpt selections",
            vec![],
            port("selections", "lecture-selections"),
            Effect::Prepare,
            json!({"type":"object","additionalProperties":false,"required":["path","transcript_path"],"properties":{"path":{"type":"string","minLength":1,"maxLength":4096},"transcript_path":{"type":"string","minLength":1,"maxLength":4096}}}),
        ),
        (
            "lecture.clips.prepare",
            "Prepare editable clips",
            vec![port("project", "project-ref"), port("selections", "lecture-selections")],
            port("collection", "lecture-derivatives"),
            Effect::Prepare,
            json!({"type":"object","additionalProperties":false,"required":["camera_item","brand_name"],"properties":{"camera_item":{"type":"integer","minimum":0,"x-options-source":"camera-items"},"brand_name":{"type":"string","minLength":1,"maxLength":240}}}),
        ),
        (
            "lecture.thumbnails.prepare",
            "Prepare editable thumbnails",
            vec![port("project", "project-ref"), port("selections", "lecture-selections")],
            port("collection", "lecture-derivatives"),
            Effect::Prepare,
            thumbnail_schema(),
        ),
        (
            "review.derivatives",
            "Review prepared clips or thumbnails",
            vec![port("collection", "lecture-derivatives")],
            port("approved", "reviewed-derivatives"),
            Effect::Review,
            empty.clone(),
        ),
        (
            "map.prepare",
            "Prepare map scene",
            vec![port("project", "project-ref")],
            port("proposal", "native-edit-proposal"),
            Effect::Prepare,
            json!({"type":"object","additionalProperties":false,"required":["mode","objective","label","fps"],"properties":{"mode":{"type":"string","enum":["sample","live"]},"objective":{"type":"string","minLength":1,"maxLength":4000},"label":{"type":"string","minLength":1,"maxLength":240},"fps":{"type":"number","minimum":1,"maximum":120},"plan_path":{"type":"string","minLength":1,"maxLength":4096}}}),
        ),
        (
            "lecture.band.plan",
            "Map lecture band with chapters",
            vec![port("project", "project-ref"), port("authored", "reviewed-artifact")],
            port("proposal", "native-edit-proposal"),
            Effect::Prepare,
            empty.clone(),
        ),
        (
            "lecture.chapters.plan",
            "Map full-screen chapter cards",
            vec![port("project", "project-ref"), port("authored", "reviewed-artifact")],
            port("proposal", "native-edit-proposal"),
            Effect::Prepare,
            empty.clone(),
        ),
        (
            "lecture.scenes.plan",
            "Map lecture scenes",
            vec![port("project", "project-ref"), port("authored", "reviewed-artifact")],
            port("proposal", "native-edit-proposal"),
            Effect::Prepare,
            json!({"type":"object","additionalProperties":false,"properties":{"text_size_scale":{"type":"number","title":"Text size multiplier","minimum":0.5,"maximum":2.0,"default":1.0}}}),
        ),
        (
            "export.plan",
            "Plan media export",
            vec![port("project", "project-ref")],
            port("proposal", "native-edit-proposal"),
            Effect::Prepare,
            super::graph_export::settings_schema(),
        ),
        (
            "export.apply",
            "Export reviewed media",
            vec![port("reviewed", "reviewed-native-edit")],
            port("artifact", "export-artifact"),
            Effect::Export,
            empty.clone(),
        ),
    ] {
        types.push(NodeType {
            id: id.into(),
            version: "1".into(),
            name: name.into(),
            category: if effect == Effect::Review {
                "Human"
            } else if id.starts_with("lecture.") {
                "Lecture"
            } else if id == "map.prepare" {
                "Maps"
            } else {
                "Export"
            }
            .into(),
            description: match id {
                "lecture.selections" => "Lets you choose the lecture excerpts for clips and the frames for thumbnails.",
                "lecture.selections.file" => "Loads excerpt choices you saved earlier, along with the transcript they came from.",
                "lecture.clips.prepare" => "Makes one editable vertical clip with captions per chosen excerpt, with a preview.",
                "lecture.thumbnails.prepare" => "Makes one editable thumbnail per chosen excerpt, with a PNG preview.",
                "review.derivatives" => "Shows each prepared clip or thumbnail so you can keep, revise or reject it.",
                "lecture.band.plan" => "Places approved lower-band graphics with chapter titles on the edited lecture, keeping the graphics already there.",
                "lecture.chapters.plan" => "Places approved full-screen chapter cards on the edited lecture, keeping the graphics already there.",
                "lecture.scenes.plan" => "Places approved scenes on the edited lecture at the right moments, even after cuts.",
                "map.prepare" => "Makes an editable animated map from a plan, or from clearly labelled sample data.",
                "export.plan" => "Previews the export settings, the range to export and the output size.",
                "export.apply" => "Exports the approved edit to a new video file.",
                _ => "Lets you make the decision for this step.",
            }
            .into(),
            inputs,
            outputs: vec![output],
            settings_schema: schema,
            effect,
            availability: Availability::Available,
            availability_reason: None,
            adapter: adapter_id(id).map(str::to_owned),
        });
    }
    // Assemble sequence (toolkit 2026-11-04, graph_assemble): picked moments -> a new editable sequence, reviewed then
    // applied as one undo. Replaces roughcut.plan, assembly.plan and montage.plan. Moments come from a connected paper
    // edit or the `moments` setting; speed and freeze are per-moment exceptions.
    let moment = |extra: Value| -> Value {
        let mut props = json!({"moment":{"type":"integer","title":"Moment number","minimum":1,"maximum":64},
            "note":{"type":"string","title":"Note","maxLength":500},"added_by":{"type":"string","title":"Added by","enum":["assistant","user"]}});
        if let (Some(p), Value::Object(e)) = (props.as_object_mut(), extra) {
            p.extend(e);
        }
        props
    };
    let optional = |name: &str, kind: &str| Port { name: name.into(), kind: kind.into(), required: false };
    types.push(NodeType {
        id: "assemble.sequence".into(),
        version: "1".into(),
        name: "Assemble sequence".into(),
        category: "Editing".into(),
        description: "Builds a new editable sequence from the picked moments, with the layout, speed, freeze frames, transitions and music you set.".into(),
        inputs: vec![port("project", "project-ref"), optional("paper_edit", "paper-edit"), optional("sync_map", "sync-map"), optional("media", "native-edit-result")],
        outputs: vec![port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "name":{"type":"string","title":"Sequence name (empty = the paper edit title)","maxLength":240},
            "orientation":{"type":"string","title":"Orientation","enum":["horizontal","vertical","square"],"default":"horizontal"},
            "layout":{"type":"string","title":"Layout","enum":["single","stacked","side_by_side","reaction_pip","duet"],"default":"single"},
            "second_source":{"type":"string","title":"Second picture for the layout (camera or imported item)","maxLength":240},
            "target_seconds":{"type":"number","title":"Target length (seconds)","minimum":1.0,"maximum":43200.0},
            "transitions":{"type":"string","title":"Transitions","enum":super::graph_assemble::TRANSITIONS,"default":"cut"},
            "cut_on_beats":{"type":"boolean","title":"Cut on the music's beats","default":false},
            "music":{"type":"string","title":"Music (imported item name)","maxLength":240},
            "music_gain_db":{"type":"number","title":"Music level (dB)","minimum":-96.0,"maximum":15.0,"default":-18.0},
            "moments":{"type":"array","title":"Moments (when no paper edit is connected)","maxItems":64,"items":{"type":"object","required":["source"],"properties":{
                "source":{"type":"string","title":"Source (camera or imported item)","minLength":1,"maxLength":240},
                "in":{"type":"number","title":"In (seconds; a sequence without In and Out plays whole)","minimum":0.0,"maximum":86400.0},
                "out":{"type":"number","title":"Out (seconds)","minimum":0.0,"maximum":86400.0},
                "from":moment_ref_schema(),"to":moment_ref_schema(),
                "with":{"type":"string","title":"Second picture","maxLength":240},
                "note":{"type":"string","title":"Note","maxLength":500}}}},
            "speed":{"type":"array","title":"Speed changes","maxItems":64,"items":{"type":"object","required":["moment","rate"],
                "properties":moment(json!({"rate":{"type":"number","title":"Speed (1 = normal)","minimum":0.1,"maximum":10.0}}))}},
            "freeze":{"type":"array","title":"Freeze frames","maxItems":64,"items":{"type":"object","required":["moment","edge","seconds"],
                "properties":moment(json!({"edge":{"type":"string","title":"Hold the","enum":["start","end"]},
                    "seconds":{"type":"number","title":"Hold for (seconds)","minimum":0.04,"maximum":10.0}}))}},
            "transition_into":{"type":"array","title":"Transition into a moment","maxItems":64,"items":{"type":"object","required":["moment","transition"],
                "properties":moment(json!({"transition":{"type":"string","title":"Transition","enum":super::graph_assemble::TRANSITIONS}}))}}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("assemble.sequence").map(str::to_owned),
    });
    // Save still (graph_still): one PNG frame of the bound sequence, e.g. a thumbnail. Pass step, reviewed then applied.
    types.push(NodeType {
        id: "still.save".into(),
        version: "1".into(),
        name: "Save still".into(),
        category: "Export".into(),
        description: "Saves one frame of the sequence, at a time or at spoken words, as a PNG image in the project folder or an approved folder.".into(),
        inputs: vec![port("project", "project-ref")],
        outputs: vec![port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":["path"],"properties":{
            "path":{"type":"string","title":"Save as (PNG file in the project folder or an approved folder)","minLength":1,"maxLength":4096},
            "at_seconds":{"type":"number","title":"At (seconds into the sequence)","minimum":0.0,"maximum":86400.0},
            "at":moment_ref_schema(),
            "overwrite":{"type":"boolean","title":"Replace an existing file","default":false}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("still.save").map(str::to_owned),
    });
    // Drop-folder analysis outputs (new-workflow-start spec, path 3). Reads; never reruns analysis.
    types.push(NodeType {
        id: "footage.log".into(),
        version: "1".into(),
        name: "Footage log".into(),
        category: "Input".into(),
        description: "Reads the footage log and lav sync map that folder analysis wrote, without running the analysis again.".into(),
        inputs: vec![],
        outputs: vec![port("footage_log", "footage-log"), port("sync_map", "sync-map")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":["folder","analysis_dir"],"properties":{"folder":{"type":"string","minLength":1,"maxLength":4096},"analysis_dir":{"type":"string","minLength":1,"maxLength":4096}}}),
        effect: Effect::Read,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("footage.log").map(str::to_owned),
    });
    // Analysis on demand (framework-and-design-space "Analysis on demand"). The direct-run planner inserts it before a
    // step whose `needs` are missing (graph_direct::insert_analysis); a workflow may also place it by hand.
    types.push(NodeType {
        id: "footage.analyze".into(),
        version: "1".into(),
        name: "Analyze footage".into(),
        category: "Input".into(),
        description: "Runs the chosen analysis on the chosen files or time ranges, reuses results already made, and adds them to the footage log.".into(),
        inputs: vec![port("footage_log", "footage-log")],
        outputs: vec![port("footage_log", "footage-log")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":["plugins"],"properties":{
            "plugins":{"type":"array","title":"Analysis","minItems":1,"maxItems":super::footage_analyze::PLUGINS.len(),
                "items":{"type":"string","enum":super::footage_analyze::PLUGINS}},
            "clips":{"type":"array","title":"Files","maxItems":512,"items":{"type":"string","minLength":1,"maxLength":1024}},
            "ranges":{"type":"array","title":"Time ranges","maxItems":512,"items":{"type":"object","required":["clip","start","end"],"properties":{
                "clip":{"type":"string","title":"File","minLength":1,"maxLength":1024},
                "start":{"type":"number","title":"Start (seconds)","minimum":0.0,"maximum":86400.0},
                "end":{"type":"number","title":"End (seconds)","minimum":0.0,"maximum":86400.0}}}},
            "force":{"type":"boolean","title":"Redo finished analysis","default":false}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("footage.analyze").map(str::to_owned),
    });
    // Director step (footage-to-rough-cut spec, step 1). The AI writes the paper edit only when Pick moments is pressed
    // in the step's panel; the runtime checks the saved file and never calls AI.
    types.push(NodeType {
        id: "moments.pick".into(),
        version: "1".into(),
        name: "Pick moments".into(),
        category: "Editing".into(),
        description: "Checks the AI-picked moments against the footage log, and the AI only runs when you press Pick moments.".into(),
        inputs: vec![port("footage_log", "footage-log")],
        outputs: vec![port("paper_edit", "paper-edit")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":["format","target_seconds"],"properties":{
            "format":{"type":"string","enum":["hype","montage","interview","clips","teaser","short"]},
            "brief":{"type":"string","maxLength":4000},
            "target_seconds":{"type":"number","minimum":1.0,"maximum":43200.0},
            "path":{"type":"string","maxLength":4096,"format":"local-file"}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("moments.pick").map(str::to_owned),
    });
    // Interview camera steps (graph_multicam): build the synced multi-camera clip from the sync map, then cut it to
    // whoever is talking. List settings are comma-separated text until the workflow format has array settings.
    for (id, name, description, inputs, schema) in [
        (
            "multicam.build",
            "Build multi-camera clip",
            "Syncs the cameras and mics from the footage log into one multi-camera clip and opens a sequence to cut it in.",
            vec![port("project", "project-ref"), port("sync_map", "sync-map")],
            json!({"type":"object","additionalProperties":false,"required":["cameras"],"properties":{
                "cameras":{"type":"string","title":"Cameras (file names, comma separated; the first sets the clock)","minLength":1,"maxLength":4000},
                "mics":{"type":"string","title":"Mics (file names, comma separated; empty = every mic synced to these cameras)","maxLength":4000},
                "angle_names":{"type":"string","title":"Angle names (cameras then mics, comma separated)","maxLength":4000},
                "name":{"type":"string","title":"Name","maxLength":240,"default":"Interview cameras"},
                "audio":{"type":"string","title":"Sound (mics = one dialogue track per person mic, in the cut)","enum":["mics","camera1","all","switch"],"default":"mics"}}}),
        ),
        (
            "multicam.switch",
            "Switch cameras",
            "Cuts to whoever is talking from each person's mic (two-up by default, a single camera when one person holds the floor), with two people stacked on four camera tracks that each shot turns on or off.",
            vec![port("project", "project-ref")],
            json!({"type":"object","additionalProperties":false,"required":[],"properties":{
                "style":{"type":"string","title":"Pace","enum":["locked","calm","conversational","dynamic"],"default":"conversational"},
                "solo_after_s":{"type":"number","title":"Single camera after one person talks for (s)","minimum":1.0,"maximum":600.0},
                "backchannel_max_s":{"type":"number","title":"Ignore interjections shorter than (s)","minimum":0.0,"maximum":30.0},
                "min_shot_s":{"type":"number","title":"Shortest shot (s)","minimum":0.0,"maximum":60.0},
                "two_up_angle":{"type":"string","title":"Two-up camera (angle name; empty = the first camera)","maxLength":240},
                "open_on":{"type":"string","title":"Open on (speaker = whoever talks first, two_up, or a camera angle name)","maxLength":240,"default":"speaker"},
                "speakers":{"type":"string","title":"Speakers (mic angle = camera angle, comma separated; empty = in order)","maxLength":4000},
                "gate_db":{"type":"number","title":"Talking above (dB)","minimum":-90.0,"maximum":0.0,"default":-45.0},
                "crosstalk_db":{"type":"number","title":"Both talking when within (dB)","minimum":0.0,"maximum":40.0,"default":6.0},
                "exceptions":{"type":"string","title":"Exceptions (JSON list of {start, end, angle})","maxLength":20000}}}),
        ),
    ] {
        types.push(NodeType {
            id: id.into(),
            version: "1".into(),
            name: name.into(),
            category: "Cameras".into(),
            description: description.into(),
            inputs,
            outputs: vec![port("proposal", "native-edit-proposal")],
            settings_schema: schema,
            effect: Effect::Prepare,
            availability: Availability::Available,
            availability_reason: None,
            adapter: adapter_id(id).map(str::to_owned),
        });
    }
    // Cleanup from footage analysis (inventory gap 4) and, with saved_cuts, the saved analysis cuts (the retired
    // cuts.suggest folded in on 2026-11-04). Deterministic; output feeds review.cuts and cuts.apply.
    // ponytail: keep_ranges is JSON text until array settings exist in the registry validator.
    types.push(NodeType {
        id: "cleanup.suggest".into(),
        version: "1".into(),
        name: "Suggest cleanup cuts".into(),
        category: "Cuts".into(),
        description: "Turns the pauses, filler words, repeats and restarts the footage analysis found, and the saved analysis cuts if you choose, into cuts you review, cut on word edges.".into(),
        inputs: vec![
            port("context", "transcript-analysis"),
            Port { name: "footage_log".into(), kind: "footage-log".into(), required: false },
            Port { name: "history".into(), kind: "cut-history".into(), required: false },
        ],
        outputs: vec![port("suggestions", "cut-suggestions")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "cut_pauses":{"type":"boolean","title":"Cut long pauses","default":true},
            "cut_fillers":{"type":"boolean","title":"Cut filler words","default":true},
            "cut_repeats":{"type":"boolean","title":"Cut repeated words","default":true},
            "cut_restarts":{"type":"boolean","title":"Cut restarts","default":true},
            "min_pause_seconds":{"type":"number","title":"Pauses longer than (seconds)","minimum":0.1,"maximum":60.0,"default":1.5},
            "keep_pause_seconds":{"type":"number","title":"Tighten pauses to (seconds)","minimum":0.0,"maximum":10.0,"default":0.5},
            "keep_laughter":{"type":"boolean","title":"Never cut laughter","default":true},
            "keep_energy_pauses":{"type":"boolean","title":"Keep pauses next to high energy","default":true},
            "min_confidence":{"type":"number","title":"Minimum confidence","minimum":0.0,"maximum":1.0,"default":0.5},
            "keep_ranges":{"type":"string","title":"Never cut these ranges (JSON seconds, e.g. [[12.5, 20]])","maxLength":20000,"default":"[]"},
            "saved_cuts":{"type":"boolean","title":"Include cuts from the saved analysis","default":false},
            "include_pacing":{"type":"boolean","title":"Include saved pacing cuts","default":false},
            "max_duration_seconds":{"type":"number","title":"Longest saved cut to suggest (seconds)","minimum":0.001,"maximum":43200.0}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("cleanup.suggest").map(str::to_owned),
    });
    // Judgment step (middle-layer spec, section 4). The AI writes the plan only when Decide is pressed; the runtime
    // replays the saved plan, re-resolving its quotes, and never calls AI. Output flows review.native -> native.apply.
    types.push(NodeType {
        id: "judgment.edit".into(),
        version: "1".into(),
        name: "Edit with judgment".into(),
        category: "Editing".into(),
        description:
            "Makes the edits the AI decided for one part of the timeline, found by their words, for your review, and the AI only runs when you press Decide."
                .into(),
        inputs: vec![port("project", "project-ref")],
        outputs: vec![port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":["instruction"],"properties":{
            "instruction":{"type":"string","title":"Instruction","minLength":1,"maxLength":4000},
            "scope":{"type":"string","title":"Range","enum":["whole","first_seconds","last_seconds","between"],"default":"whole"},
            "scope_seconds":{"type":"number","title":"Range length (seconds)","minimum":1.0,"maximum":43200.0},
            "scope_from":{"type":"string","title":"Range starts at the words","maxLength":1000},
            "scope_to":{"type":"string","title":"Range ends after the words","maxLength":1000},
            "target_seconds":{"type":"number","title":"Target length (seconds)","minimum":1.0,"maximum":43200.0},
            "path":{"type":"string","title":"Saved decision","maxLength":4096,"format":"local-file"},
            "decided_for":{"type":"string","title":"Decided for transcript","maxLength":128}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("judgment.edit").map(str::to_owned),
    });
    // Safe import (graph_media): supplied files from approved folders become project items for later steps.
    types.push(NodeType {
        id: "media.import".into(),
        version: "1".into(),
        name: "Import media".into(),
        category: "Input".into(),
        description: "Brings supplied files like B-roll, music and logos from your approved import folders into the project for your review.".into(),
        inputs: vec![port("project", "project-ref")],
        outputs: vec![port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "paths":{"type":"array","title":"Files","maxItems":64,"items":{"type":"string","minLength":1,"maxLength":4096,"format":"local-file"}},
            "manifest":{"type":"string","title":"Asset list (JSON file)","maxLength":4096,"format":"local-file"},
            "bin":{"type":"string","title":"Bin (empty = project root)","maxLength":240}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("media.import").map(str::to_owned),
    });
    // Check edit (graph_check): a mechanical quality pass; only fixes with one right answer reach review -> apply.
    types.push(NodeType {
        id: "edit.check".into(),
        version: "1".into(),
        name: "Check edit".into(),
        category: "Quality".into(),
        description: "Checks the timeline for mechanical problems (cuts inside words, loudness, black or frozen picture, offline media, captions and graphics outside the safe area, gaps, flash frames, clipped audio) and fixes the ones with one right answer after your review.".into(),
        inputs: vec![port("project", "project-ref")],
        outputs: vec![port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "check_word_cuts":{"type":"boolean","title":"Cuts inside words","default":true},
            "snap_frames":{"type":"number","title":"Move a cut to a word gap up to (frames)","minimum":1.0,"maximum":120.0,"default":12.0},
            "check_loudness":{"type":"boolean","title":"Loudness jumps and target","default":true},
            "target_lufs":{"type":"number","title":"Loudness target (LUFS)","minimum":-30.0,"maximum":-8.0},
            "loudness_tolerance_lu":{"type":"number","title":"Loudness tolerance (LU)","minimum":0.1,"maximum":20.0,"default":2.0},
            "jump_lu":{"type":"number","title":"Loudness jump across a cut (LU)","minimum":1.0,"maximum":40.0,"default":6.0},
            "max_true_peak_dbtp":{"type":"number","title":"True peak limit (dBTP)","minimum":-20.0,"maximum":0.0,"default":-1.0},
            "check_clipping":{"type":"boolean","title":"Clipped audio","default":true},
            "check_picture":{"type":"boolean","title":"Black or frozen picture","default":true},
            "black_frozen_frames":{"type":"number","title":"Black or frozen for (frames)","minimum":2.0,"maximum":600.0,"default":12.0},
            "sample_seconds":{"type":"number","title":"Look at the picture every (seconds)","minimum":0.5,"maximum":600.0,"default":5.0},
            "check_offline":{"type":"boolean","title":"Offline media","default":true},
            "check_captions":{"type":"boolean","title":"Captions outside the safe area or over graphics","default":true},
            "check_graphics":{"type":"boolean","title":"Graphics outside the safe area or overlapping","default":true},
            "check_stacking":{"type":"boolean","title":"Elements stacked in the wrong order (pictures under the sidebar)","default":true},
            "check_gaps":{"type":"boolean","title":"Gaps on the main video track","default":true},
            "check_short_shots":{"type":"boolean","title":"Very short shots and flash frames","default":true},
            "short_shot_frames":{"type":"number","title":"Very short shot under (frames)","minimum":2.0,"maximum":240.0,"default":12.0},
            "flash_frames":{"type":"number","title":"Flash frame up to (frames)","minimum":1.0,"maximum":10.0,"default":2.0},
            "apply_fixes":{"type":"boolean","title":"Offer automatic fixes","default":true}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("edit.check").map(str::to_owned),
    });
    // Review layout (graph_layout_review): flags what covers what at every picture change, with stills; never edits.
    types.push(NodeType {
        id: "layout.review".into(),
        version: "1".into(),
        name: "Review layout".into(),
        category: "Quality".into(),
        description: "Finds every moment the picture changes and flags captions, popups, faces and show graphics that cover each other, with a still of each moment, without changing anything.".into(),
        inputs: vec![port("project", "project-ref"), Port { name: "footage_log".into(), kind: "footage-log".into(), required: false }],
        outputs: vec![port("report", "layout-review")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "max_moments":{"type":"integer","title":"Look at up to (moments)","minimum":1,"maximum":200,"default":200},
            "caption_changes":{"type":"boolean","title":"Also look at every caption change","default":false},
            "stills":{"type":"boolean","title":"Save a still of each flagged moment","default":true}}}),
        effect: Effect::Read,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("layout.review").map(str::to_owned),
    });
    // Place media / Place audio (graph_place): imported items over and under the edit, at words or seconds.
    let when = || json!({"when":moment_ref_schema(),"when_seconds":{"type":"number","title":"Starts at (seconds)","minimum":0.0,"maximum":86400.0}});
    let mut media_item = json!({"type":"object","additionalProperties":false,"required":[],"properties":{
        "name":{"type":"string","title":"Imported name","maxLength":240},
        "item":{"type":"integer","title":"Project item","minimum":0},
        "duration":{"type":"number","title":"Length (seconds)","minimum":0.04,"maximum":86400.0},
        "track":{"type":"string","title":"Track (e.g. V2; empty = first free)","maxLength":3},
        "fit":{"type":"string","title":"Fit (framed: whole image, rounded corners, on the show's dark backdrop)","enum":["fill","fit","framed"],"default":"fill"},
        "motion":{"type":"string","title":"Motion (portrait: a person's picture, framed, slow push toward the face)","enum":["none","slow_zoom_in","slow_zoom_out","pan_left","pan_right","portrait"],"default":"none"},
        "face":{"type":"array","title":"Face box in the picture (portrait; x, y, w, h as 0..1; empty = centre, upper part)","minItems":4,"maxItems":4,"items":{"type":"number","minimum":0.0,"maximum":1.0}},
        "label":{"type":"string","title":"Name label (portrait; empty = none)","maxLength":80},
        "opacity":{"type":"number","title":"Opacity (%)","minimum":0.0,"maximum":100.0,"default":100.0},
        "position":{"type":"string","title":"Position (logos)","enum":["center","top_left","top_right","bottom_left","bottom_right"],"default":"center"},
        "size":{"type":"number","title":"Logo size (% of frame width)","minimum":1.0,"maximum":100.0,"default":15.0},
        "stays_over_visuals":{"type":"boolean","title":"Stays over full-screen pictures (a logo that must always show)","default":false}}});
    let mut audio_item = json!({"type":"object","additionalProperties":false,"required":[],"properties":{
        "name":{"type":"string","title":"Imported name","maxLength":240},
        "item":{"type":"integer","title":"Project item","minimum":0},
        "until":moment_ref_schema(),
        "until_seconds":{"type":"number","title":"Ends at (seconds)","minimum":0.0,"maximum":86400.0},
        "duration":{"type":"number","title":"Length (seconds)","minimum":0.04,"maximum":86400.0},
        "track":{"type":"string","title":"Track (e.g. A3; empty = first empty track)","maxLength":3},
        "volume_db":{"type":"number","title":"Volume (dB)","minimum":-96.0,"maximum":15.0,"default":0.0},
        "fade_in":{"type":"number","title":"Fade in (seconds)","minimum":0.0,"maximum":30.0,"default":0.0},
        "fade_out":{"type":"number","title":"Fade out (seconds)","minimum":0.0,"maximum":30.0,"default":0.0},
        "role":{"type":"string","title":"Role","enum":["music","sfx"],"default":"music"}}});
    for item in [&mut media_item, &mut audio_item] {
        if let (Some(props), Value::Object(extra)) = (item["properties"].as_object_mut(), when()) {
            props.extend(extra);
        }
    }
    let max = super::graph_place::MAX_ITEMS;
    for (id, name, description, schema) in [
        (
            "media.place",
            "Place media",
            "Puts B-roll, photos, logos or video inserts over the edit at the words or times you choose, with fit, slow zoom or pan, and opacity, for your review.",
            json!({"type":"object","additionalProperties":false,"required":[],"properties":{
                "items":{"type":"array","title":"Items","minItems":1,"maxItems":max,"items":media_item},
                "from_plan":{"type":"boolean","title":"Place the image and portrait rows of the connected edit plan (instead of Items)","default":false}}}),
        ),
        (
            "audio.place",
            "Place audio",
            "Lays music beds, intro and outro music and sound effects under the edit at the words or times you choose, with volume and fades, and can lower music under speech, for your review.",
            json!({"type":"object","additionalProperties":false,"required":["items"],"properties":{
                "items":{"type":"array","title":"Items","minItems":1,"maxItems":max,"items":audio_item},
                "duck_under_speech":{"type":"boolean","title":"Lower music under speech","default":false},
                "duck_amount_db":{"type":"number","title":"Lower by (dB)","minimum":1.0,"maximum":40.0,"default":15.0}}}),
        ),
    ] {
        types.push(NodeType {
            id: id.into(),
            version: "1".into(),
            name: name.into(),
            category: if id == "audio.place" { "Audio" } else { "Graphics" }.into(),
            description: description.into(),
            inputs: if id == "media.place" {
                vec![
                    port("project", "project-ref"),
                    Port { name: "media".into(), kind: "native-edit-result".into(), required: false },
                    Port { name: "plan".into(), kind: "edit-plan".into(), required: false },
                ]
            } else {
                vec![port("project", "project-ref"), Port { name: "media".into(), kind: "native-edit-result".into(), required: false }]
            },
            outputs: vec![port("proposal", "native-edit-proposal")],
            settings_schema: schema,
            effect: Effect::Prepare,
            availability: Availability::Available,
            availability_reason: None,
            adapter: adapter_id(id).map(str::to_owned),
        });
    }
    // Words tools (workflow::words). Captions are the speaker's words; chapters and texts are AI artifacts the AI
    // writes only when Decide is pressed; the runtime checks the saved file and never calls AI.
    types.push(NodeType {
        id: "captions.add".into(),
        version: "1".into(),
        name: "Captions".into(),
        category: "Text".into(),
        description: "Adds captions of what is said, from the sequence transcript, as a styled caption track for your review.".into(),
        inputs: vec![port("project", "project-ref"), Port { name: "footage_log".into(), kind: "footage-log".into(), required: false }],
        outputs: vec![port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "font":{"type":"string","title":"Font (empty = the show's style)","maxLength":120},
            "size":{"type":"number","title":"Size (px at 1080 lines)","minimum":8.0,"maximum":200.0},
            "color":{"type":"string","format":"color","title":"Text color"},
            "background":{"type":"boolean","title":"Background box"},
            "background_color":{"type":"string","format":"color","title":"Background color"},
            "position":{"type":"string","title":"Position","enum":["bottom","middle","top"]},
            "y":{"type":"number","title":"Height in the frame (0.67 = two-thirds down; replaces Position; empty on a vertical frame = below the faces)","minimum":0.05,"maximum":0.95},
            "outline":{"type":"number","title":"Outline (px at 1080 lines)","minimum":0.0,"maximum":20.0},
            "shadow":{"type":"number","title":"Shadow (px at 1080 lines)","minimum":0.0,"maximum":40.0},
            "reserve":{"type":"object","title":"Keep clear of the frame edges (px at 1080 lines; empty = the show's)","additionalProperties":false,"required":[],"properties":{
                "left_px":{"type":"number","minimum":0.0,"maximum":1920.0},"right_px":{"type":"number","minimum":0.0,"maximum":1920.0},
                "top_px":{"type":"number","minimum":0.0,"maximum":1080.0},"bottom_px":{"type":"number","minimum":0.0,"maximum":1080.0}}},
            "speaker_colors":{"type":"array","title":"Color per speaker (others keep the text color)","maxItems":16,"items":{"type":"object","additionalProperties":false,"required":["speaker","color"],"properties":{
                "speaker":{"type":"string","title":"Speaker (name, or transcript speaker number)","minLength":1,"maxLength":120},
                "color":{"type":"string","format":"color","title":"Color"}}}},
            "avoid":{"title":"Not used any more (captions stay in their box, on top of graphics); kept so older workflows open","anyOf":[
                {"type":"string","enum":["auto"]},
                {"type":"array","maxItems":512,"items":{"type":"object","additionalProperties":false,"required":["start","end","region"],"properties":{
                "start":{"type":"number","title":"From (seconds)","minimum":0.0},"end":{"type":"number","title":"To (seconds)","minimum":0.0},
                "region":{"type":"string","title":"Layout","enum":["full_screen","corner_card","center_modal"]}}}}]},
            "max_chars":{"type":"integer","title":"Characters per line","minimum":10,"maximum":80,"default":42},
            "lines":{"type":"integer","title":"Lines","minimum":1,"maximum":3,"default":2},
            "highlight_words":{"type":"boolean","title":"Highlight each word as it is spoken","default":false},
            "uppercase":{"type":"boolean","title":"All capitals","default":false},
            "style":{"type":"string","title":"Style (dramatic: big phrases in the middle, for an intro or teaser)","enum":["standard","dramatic"],"default":"standard"},
            "section":{"type":"object","title":"Only this part of the sequence (seconds; empty = all of it)","additionalProperties":false,"required":[],"properties":{
                "start":{"type":"number","title":"From (seconds)","minimum":0.0},"end":{"type":"number","title":"To (seconds)","minimum":0.0}}},
            "language":{"type":"string","title":"Language (ISO code)","maxLength":16,"default":"en"},
            "track":{"type":"string","title":"Caption track name","minLength":1,"maxLength":120,"default":"Captions"}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("captions.add").map(str::to_owned),
    });
    types.push(NodeType {
        id: "chapters.find".into(),
        version: "1".into(),
        name: "Find chapters".into(),
        category: "Text".into(),
        description: "Checks the AI-found chapters against the transcript and proposes chapter markers, and the AI only runs when you press Decide.".into(),
        inputs: vec![port("project", "project-ref")],
        outputs: vec![port("chapters", "chapter-list"), port("proposal", "native-edit-proposal")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "min_chapters":{"type":"integer","title":"Fewest chapters","minimum":1,"maximum":50,"default":3},
            "max_chapters":{"type":"integer","title":"Most chapters","minimum":1,"maximum":50,"default":12},
            "min_minutes":{"type":"number","title":"Shortest chapter (minutes)","minimum":0.0,"maximum":120.0,"default":2.0},
            "brief":{"type":"string","title":"Brief","maxLength":4000},
            "path":{"type":"string","title":"Saved decision","maxLength":4096,"format":"local-file"},
            "decided_for":{"type":"string","title":"Decided for transcript","maxLength":128}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("chapters.find").map(str::to_owned),
    });
    types.push(NodeType {
        id: "text.write".into(),
        version: "1".into(),
        name: "Write text".into(),
        category: "Text".into(),
        description: "Checks AI-written titles, description or show notes against the chapters and names and saves them next to the project, and the chapter list needs no AI."
            .into(),
        inputs: vec![port("project", "project-ref"), port("chapters", "chapter-list")],
        outputs: vec![port("text", "text-deliverable")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":["kind"],"properties":{
            "kind":{"type":"string","title":"Text","enum":["titles","description","show_notes","chapter_list"]},
            "count":{"type":"integer","title":"How many","minimum":1,"maximum":10},
            "max_chars":{"type":"integer","title":"Longest (characters)","minimum":1,"maximum":10000},
            "brief":{"type":"string","title":"Brief","maxLength":4000},
            "names":{"type":"string","title":"People's names (comma separated)","maxLength":1000},
            "path":{"type":"string","title":"Saved decision","maxLength":4096,"format":"local-file"},
            "decided_for":{"type":"string","title":"Decided for transcript","maxLength":128}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("text.write").map(str::to_owned),
    });
    // Plan the edit (edit_plan): the AI's timecoded plan for a short, checked against its words; feeds Place media.
    types.push(NodeType {
        id: "edit.plan".into(),
        version: "1".into(),
        name: "Plan the edit".into(),
        category: "Editing".into(),
        description: "Checks the AI's timecoded edit plan (what shows during each phrase: the speaker, an image, a portrait, a figure or a cutout, with motion, caption and transition) against the words, lists the pictures still to find, and the AI only runs when you press Decide.".into(),
        inputs: vec![port("project", "project-ref")],
        outputs: vec![port("plan", "edit-plan")],
        settings_schema: json!({"type":"object","additionalProperties":false,"required":[],"properties":{
            "assets":{"type":"string","title":"Assets already found (JSON list of name, description)","maxLength":4096,"format":"local-file"},
            "images_per_minute":{"type":"number","title":"Pictures per minute at least","minimum":0.0,"maximum":60.0,"default":super::edit_plan::IMAGES_PER_MINUTE},
            "max_figures":{"type":"integer","title":"Figures at most","minimum":0,"maximum":10,"default":1},
            "brief":{"type":"string","title":"Brief","maxLength":4000},
            "path":{"type":"string","title":"Saved decision","maxLength":4096,"format":"local-file"},
            "decided_for":{"type":"string","title":"Decided for transcript","maxLength":128}}}),
        effect: Effect::Prepare,
        availability: Availability::Available,
        availability_reason: None,
        adapter: adapter_id("edit.plan").map(str::to_owned),
    });
    // Picture steps (graph_picture): plain tools, each reviewed and applied as one Undo.
    let clips = || json!({"type":"array","title":"Clips (empty = see description)","maxItems":256,"items":{"type":"integer","minimum":0}});
    for (id, name, description, inputs, schema) in [
        (
            "shot.frame",
            "Frame shots",
            "Frames each shot on the face with headroom for the sequence's shape, clear of the show's graphics, with optional punch-in zooms and two-up shots composed from both people's own cameras.",
            vec![port("project", "project-ref"), port("footage_log", "footage-log")],
            json!({"type":"object","additionalProperties":false,"required":[],"properties":{
                "headroom":{"type":"number","title":"Space above the head (share of frame height)","minimum":0.0,"maximum":0.5,"default":0.08},
                "reserve":reserve_schema(),
                "framing":{"type":"string","title":"Framing (empty = the show's, else medium: head and shoulders)","enum":["wide","medium","tight"]},
                "two_up":{"type":"object","title":"Two-up shots","additionalProperties":false,"properties":{
                    "mode":{"type":"string","title":"Two-up","enum":["angle","composed"],"default":"angle"},
                    "angle":{"type":"string","title":"Side-by-side angle to replace (empty = the first camera)","maxLength":240},
                    "left":{"type":"string","title":"Left half: host camera angle","maxLength":240},
                    "right":{"type":"string","title":"Right half: guest camera angle","maxLength":240},
                    "match_face_size":{"type":"boolean","title":"Faces the same size as the solo shots","default":true}}},
                "reframe_on_move":{"type":"boolean","title":"Reframe a shot when the person clearly moves (off = one framing per camera)","default":false},
                "keyed_cameras":{"type":"array","title":"Keyed cameras (angle or file names; framed freely over their background)","maxItems":16,"items":{"type":"string","minLength":1,"maxLength":240}},
                "zoom":{"type":"number","title":"Zoom (1 = just fill the frame)","minimum":1.0,"maximum":4.0,"default":1.0},
                "smooth":{"type":"number","title":"Follow the face, averaged over (s; 0 = hold one framing per shot)","minimum":0.0,"maximum":30.0,"default":0.0},
                "min_hold":{"type":"number","title":"Hold a framing at least (s)","minimum":0.0,"maximum":60.0,"default":2.0},
                "punch_ins":{"type":"string","title":"Punch-ins","enum":["off","on"],"default":"off"},
                "punch_in_scale":{"type":"number","title":"Punch-in zoom","minimum":1.0,"maximum":2.0,"default":1.15},
                "punch_in_max_per_minute":{"type":"integer","title":"Most punch-ins per minute","minimum":0,"maximum":20,"default":2},
                "clips":{"type":"array","title":"Only these camera files (empty = every shot)","maxItems":256,"items":{"type":"string","minLength":1,"maxLength":1024}},
                "ranges":{"type":"array","title":"Only these stretches of camera files (seconds into the file)","maxItems":256,"items":{"type":"object","required":["clip","start","end"],"properties":{
                    "clip":{"type":"string","minLength":1,"maxLength":1024},"start":{"type":"number","minimum":0.0,"maximum":86400.0},"end":{"type":"number","minimum":0.0,"maximum":86400.0}}}},
                "exceptions":exceptions_schema(&["skip", "no_punch_in"]),
                "half_right_moves":{"type":"object","title":"Move to the left half while a half-right graphic is up (lecture boards)","additionalProperties":false,"properties":{
                    "shift_px":{"type":"number","title":"Move left by (px; empty = a quarter of the frame width)","minimum":0.0,"maximum":4096.0},
                    "seconds":{"type":"number","title":"Move duration (s)","minimum":0.1,"maximum":3.0,"default":0.6},
                    "hold_gap":{"type":"number","title":"Stay left between graphics closer than (s)","minimum":0.0,"maximum":60.0,"default":10.0}}}}}),
        ),
        (
            "color.apply",
            "Color",
            "Auto-corrects each camera, matches the cameras to one reference camera and applies the show's look.",
            vec![port("project", "project-ref")],
            json!({"type":"object","additionalProperties":false,"required":[],"properties":{
                "auto_correct":{"type":"boolean","title":"Auto-correct each camera","default":true},
                "match_to":{"type":"string","title":"Match cameras to (camera name; empty = no match)","maxLength":240},
                "look":{"type":"string","title":"Look (builtin:<id> or lib:<id>; empty = the style kit's look)","maxLength":256},
                "style_kit":{"type":"string","title":"Show style kit (JSON file with a look)","maxLength":4096,"format":"local-file"},
                "strength":{"type":"number","title":"Look strength","minimum":0.0,"maximum":2.0,"default":1.0},
                "auto_strength":{"type":"number","title":"Auto-correct strength (share of the full correction)","minimum":0.0,"maximum":1.0,"default":super::graph_picture::AUTO_STRENGTH},
                "auto_max_exposure":{"type":"number","title":"Auto-correct changes exposure at most (stops)","minimum":0.0,"maximum":2.0,"default":super::graph_picture::AUTO_MAX_EV}}}),
        ),
        (
            "clip.stabilize",
            "Stabilize",
            "Smooths camera shake on the clips you choose, or on every clip the footage analysis marked handheld.",
            vec![port("project", "project-ref"), Port { name: "footage_log".into(), kind: "footage-log".into(), required: false }],
            json!({"type":"object","additionalProperties":false,"required":[],"properties":{
                "clips":clips(),
                "smoothness":{"type":"number","title":"Smoothness (%)","minimum":0.0,"maximum":1000.0,"default":50.0},
                "method":{"type":"string","title":"Method","enum":super::graph_picture::STABILIZE_METHODS,"default":"position_scale_rotation"},
                "crop_less":{"type":"number","title":"Crop less or smooth more (%)","minimum":0.0,"maximum":100.0,"default":50.0}}}),
        ),
        (
            "subject.cutout",
            "Cut out subject",
            "Cuts the person out of the clips you choose, or of the shots playing while the words you choose are said, on this computer, and places the cutout above the shot, keeping, removing or replacing the background.",
            vec![port("project", "project-ref")],
            json!({"type":"object","additionalProperties":false,"required":[],"properties":{
                "clips":clips(),
                "when":moment_ref_schema(),
                "until":moment_ref_schema(),
                "start_seconds":{"type":"number","title":"From (s on the timeline)","minimum":0.0,"maximum":86400.0},
                "end_seconds":{"type":"number","title":"To (s on the timeline)","minimum":0.0,"maximum":86400.0},
                "background":{"type":"string","title":"Background","enum":["keep","remove","replace"],"default":"keep"},
                "background_item":{"type":"integer","title":"Replacement background (project item)","minimum":0},
                "edge_softness":{"type":"number","title":"Edge softness (px)","minimum":0.0,"maximum":20.0,"default":2.0}}}),
        ),
        (
            "clip.key",
            "Key out screen",
            "Keys the green or blue screen out of one camera's shots (in a multi-camera edit, only that camera's angle) and puts a color, gradient or media background behind them, by default the show style kit's, and crops the side and top edges the screen does not reach, never into the person.",
            vec![port("project", "project-ref"), Port { name: "footage_log".into(), kind: "footage-log".into(), required: false }],
            json!({"type":"object","additionalProperties":false,"required":["camera"],"properties":{
                "camera":{"type":"string","title":"Camera to key (angle name or camera file name)","minLength":1,"maxLength":1024},
                "key_color":{"type":"string","title":"Screen color (#RRGGBB)","pattern":"^#[0-9A-Fa-f]{6}$","default":"#00B140"},
                "tolerance":{"type":"number","title":"Tolerance","minimum":0.0,"maximum":100.0,"default":50.0},
                "choke":{"type":"number","title":"Choke (shrink the edge)","minimum":0.0,"maximum":100.0,"default":25.0},
                "edge_softness":{"type":"number","title":"Edge softness","minimum":0.0,"maximum":100.0,"default":12.5},
                "spill":{"type":"number","title":"Spill suppression","minimum":0.0,"maximum":100.0,"default":75.0},
                "edge_crop_max":{"type":"number","title":"Crop edges the screen does not reach, at most (% per edge; 0 = off)","minimum":0.0,"maximum":25.0,"default":super::graph_picture::EDGE_CROP_MAX},
                "background":{"type":"object","title":"Background (empty = the show style kit's)","additionalProperties":false,"required":["type"],"properties":{
                    "type":{"type":"string","enum":["none","color","gradient","media"]},
                    "color":{"type":"string","pattern":"^#[0-9A-Fa-f]{6}$"},
                    "colors":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"string","pattern":"^#[0-9A-Fa-f]{6}$"}},
                    "angle":{"type":"number","title":"Angle (degrees; 0 = first color on the left, 90 = on top)","minimum":-360.0,"maximum":360.0},
                    "item":{"type":"integer","minimum":0}}}}}),
        ),
    ] {
        types.push(NodeType {
            id: id.into(),
            version: "1".into(),
            name: name.into(),
            category: "Picture".into(),
            description: description.into(),
            inputs,
            outputs: vec![port("proposal", "native-edit-proposal")],
            settings_schema: schema,
            effect: Effect::Prepare,
            availability: Availability::Available,
            availability_reason: None,
            adapter: adapter_id(id).map(str::to_owned),
        });
    }
    // Graphics (decided 2026-11-04): designs live in the show library (`show_library`); Place graphic puts an approved
    // design on the timeline, Create graphic replays an AI-written scene recipe. Both flow review.native -> native.apply.
    for (id, name, description, schema) in [
        (
            "graphic.place",
            "Place graphic",
            "Places an approved design from this show's library, like a lower third, at the moments you set, with its text and colors filled in, for your review.",
            super::graphic_steps::place_schema(),
        ),
        (
            "graphic.create",
            "Create graphic",
            "Builds a graphic, chart or map from your brief in the show's style, either once or as a new design for the library, and the AI only runs when you press Decide.",
            super::graphic_steps::create_schema(),
        ),
    ] {
        types.push(NodeType {
            id: id.into(),
            version: "1".into(),
            name: name.into(),
            category: "Graphics".into(),
            description: description.into(),
            // Place graphic may fill a list + index design from a chapter list (the topic sidebar).
            // Both may read face boxes from a footage log so popups keep clear of faces.
            inputs: if id == "graphic.place" {
                vec![
                    port("project", "project-ref"),
                    Port { name: "chapters".into(), kind: "chapter-list".into(), required: false },
                    Port { name: "footage_log".into(), kind: "footage-log".into(), required: false },
                ]
            } else {
                vec![port("project", "project-ref"), Port { name: "footage_log".into(), kind: "footage-log".into(), required: false }]
            },
            outputs: vec![port("proposal", "native-edit-proposal")],
            settings_schema: schema,
            effect: Effect::Prepare,
            availability: Availability::Available,
            availability_reason: None,
            adapter: adapter_id(id).map(str::to_owned),
        });
    }
    types
}
/// How a tool decides (framework middle-layer spec 2.1). Catalog-only: workflow files name just `type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Grammar {
    /// Works out exactly where from the analysis, the same way every time. No AI.
    Pass,
    /// Reads an AI-written file saved at an explicit authoring point (`ai_point`).
    Director,
    /// Edit with judgment: replays the AI's saved edits for a marked range.
    Judgment,
    /// Supplies material or a person's choice to later steps.
    Input,
    /// Framework review/apply/context wiring shared by every tool.
    Plumbing,
}
/// Contract fields every step type declares beside its `NodeType` (spec 2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Contract {
    pub grammar: Grammar,
    /// The setting holding the AI-written saved file, if the tool has an authoring point.
    pub ai_point: Option<&'static str>,
    /// Audited editor actions (`assistant_capabilities::PROJECT_EDITS`) its apply may run. Empty when the apply builds
    /// native content directly (imported sequences, scenes, exports) rather than through editor actions.
    pub emits: &'static [&'static str],
    /// Analysis kinds (footage-log plug-in names) the tool reads through its `footage_log` input; see `needs`.
    pub needs: &'static [&'static str],
}
/// Analysis a tool needs (analysis on demand). When the footage behind a step's `footage_log` input lacks one of
/// these for the step's scope, the direct-run planner inserts a scoped `footage.analyze` before it
/// (`graph_direct::insert_analysis`). Kinds are the footage-log plug-in names (`footage_analyze::PLUGINS`). A step
/// scopes the analysis with its own `clips` / `ranges` settings (same shape as `footage.analyze`'s), else all footage.
pub fn needs(node_type: &str) -> &'static [&'static str] {
    match node_type {
        "cleanup.suggest" => &["pauses", "fillers"],
        "shot.frame" => &["faces"],
        _ => &[],
    }
}
/// Every catalog type has a contract (asserted by test): new step types add an arm here.
pub fn contract(node_type: &str) -> Option<Contract> {
    use Grammar::*;
    let (grammar, ai_point, emits): (Grammar, Option<&'static str>, &'static [&'static str]) = match node_type {
        "media.file"
        | "project.context"
        | "episode.context"
        | "project.tracks"
        | "cuts.version"
        | "footage.log"
        | "artifact.supplied"
        | "lecture.selections"
        | "lecture.selections.file" => (Input, None, &[]),
        "review.cuts"
        | "cuts.apply"
        | "review.native"
        | "native.apply"
        | "native.result_context"
        | "cuts.result_context"
        | "review.artifact"
        | "review.derivatives"
        | "export.apply" => (Plumbing, None, &[]),
        "moments.pick" => (Director, Some("path"), &[]),
        "audio.gain.plan" => (Pass, None, &["timeline.setTrack"]),
        // cleanup.suggest cuts join the cut sheet that cuts.apply applies.
        "cleanup.suggest" => (Pass, None, &["podcast.episode.reviewCut", "podcast.episode.applyCuts"]),
        // Camera/mic files not yet in the project come in through the safe import (media.importApproved).
        "multicam.build" => {
            (Pass, None, &["media.importApproved", "project.select", "clip.createMulticam", "multicam.editCameras", "file.newSequenceFromClip"])
        }
        "media.import" => (Pass, None, &["file.newBin", "media.importApproved"]),
        "footage.analyze" => (Pass, None, &[]),
        "media.place" => (Pass, None, super::graph_place::MEDIA_EMITS),
        "audio.place" => (Pass, None, super::graph_place::AUDIO_EMITS),
        "multicam.switch" => (Pass, None, &["multicam.cutToCamera"]),
        "judgment.edit" => (Judgment, Some("path"), super::judgment::EMITS),
        // captions.add builds its caption track directly in the candidate session (no editor actions).
        "captions.add" => (Pass, None, &[]),
        "chapters.find" => (Director, Some("path"), super::words::CHAPTER_EMITS),
        "text.write" => (Director, Some("path"), &[]),
        "edit.plan" => (Director, Some("path"), &[]),
        "graphic.place" => (Pass, None, super::graphic_steps::EMITS),
        "graphic.create" => (Director, Some("path"), super::graphic_steps::EMITS),
        "sound.level.plan" => (Pass, None, &["timeline.setTrack", "soundCleanup.set"]),
        "edit.check" => (Pass, None, super::graph_check::EMITS),
        "layout.review" => (Pass, None, &[]),
        "shot.frame" => (
            Pass,
            None,
            &[
                "effects.toggleAnimation",
                "effects.setParam",
                "effects.addKeyframe",
                "effects.setKeyframe",
                "effects.apply",
                "timeline.place",
                "multicam.switchAngle",
                "sequence.addTracks",
            ],
        ),
        "color.apply" => (
            Pass,
            None,
            &[
                "color.auto",
                "effects.apply",
                "effects.setParam",
                "color.applyMatch",
                "color.setLook",
                "sequence.addTracks",
                "timeline.setTrack",
                "timeline.select",
                "edit.clear",
                "file.newAdjustmentLayer",
                "clip.rename",
                "timeline.place",
            ],
        ),
        "clip.stabilize" => (Pass, None, &["effects.apply", "effects.setParam"]),
        "subject.cutout" => (
            Pass,
            None,
            &["media.importApproved", "project.select", "clip.interpretFootage", "timeline.select", "timeline.razor", "clip.enable", "timeline.place"],
        ),
        "clip.key" => (Pass, None, &["effects.apply", "effects.setParam", "sequence.addTracks", "file.newColorMatte", "timeline.place"]),
        // Sources not yet in the project come in through a streamed import inside the apply.
        "assemble.sequence" => (
            Pass,
            None,
            &[
                "timeline.place",
                "clip.speedDuration",
                "clip.frameHoldOptions",
                "effects.apply",
                "effects.setParam",
                "timeline.setTrack",
                "sequence.applyVideoTransition",
                "sequence.applyAudioTransition",
                "timeline.select",
                "clip.enable",
            ],
        ),
        // Writes its PNG through file.exportFrame after its own path check. Filesystem export stays off the audited
        // editor actions (assistant_capabilities), so nothing is listed here.
        "still.save" => (Pass, None, &[]),
        "scene.plan"
        | "lecture.band.plan"
        | "lecture.chapters.plan"
        | "lecture.scenes.plan"
        | "lecture.clips.prepare"
        | "lecture.thumbnails.prepare"
        | "map.prepare"
        | "export.plan" => (Pass, None, &[]),
        _ => return None,
    };
    Some(Contract { grammar, ai_point, emits, needs: needs(node_type) })
}
/// The catalog as the `catalog` op shows it: each `NodeType` plus its contract fields (`grammar`, `ai_point`, `emits`).
pub fn catalog_view() -> Vec<Value> {
    catalog()
        .into_iter()
        .map(|node| {
            let fields = contract(&node.id).map(|c| json!({"grammar":c.grammar,"ai_point":c.ai_point,"emits":c.emits,"needs":c.needs}));
            let mut value = json!(node);
            if let (Some(object), Some(Value::Object(fields))) = (value.as_object_mut(), fields) {
                object.extend(fields);
            }
            value
        })
        .collect()
}
/// A word or moment in the episode (spec 5.1). ponytail: placeholder shape until the judgment lane's precision tool
/// lands; swap it here and every exception/range setting follows. `format: moment-ref` marks it as episode-specific.
/// Mirrors `moment_ref::MomentRef` (serde `deny_unknown_fields`); `near_seconds` is a sequence time, matched within
/// `moment_ref::Tolerances::near_seconds` (3 s), so it has no default here.
pub fn moment_ref_schema() -> Value {
    json!({"type":"object","format":"moment-ref","additionalProperties":false,"required":["quote"],"properties":{
        "quote":{"type":"string","title":"Words","minLength":1,"maxLength":500},
        "occurrence":{"type":"integer","title":"Occurrence","minimum":1,"maximum":10000},
        "near_seconds":{"type":"number","title":"Near (seconds)","minimum":0.0,"maximum":86400.0},
        "edge":{"type":"string","title":"Edge","enum":["start","end","before","after"]}}})
}
/// Per-moment overrides (spec 2.1): `{action, at, note?, added_by?}`. `action` is the tool's own small enum.
pub fn exceptions_schema(actions: &[&str]) -> Value {
    json!({"type":"array","title":"Exceptions","maxItems":64,"items":{"type":"object","required":["action","at"],"properties":{
        "action":{"type":"string","title":"Action","enum":actions},
        "at":moment_ref_schema(),
        "note":{"type":"string","title":"Note","maxLength":500},
        "added_by":{"type":"string","title":"Added by","enum":["assistant","user"]}}}})
}
/// True when `value` holds a moment reference under `schema`, i.e. names this episode's words.
pub fn mentions_moment(schema: &Value, value: &Value) -> bool {
    if schema["format"] == "moment-ref" && value.is_object() {
        return true;
    }
    match value {
        Value::Array(items) => items.iter().any(|item| mentions_moment(&schema["items"], item)),
        Value::Object(fields) => fields.iter().any(|(key, field)| mentions_moment(&schema["properties"][key], field)),
        _ => false,
    }
}
