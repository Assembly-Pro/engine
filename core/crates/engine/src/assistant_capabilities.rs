//! Explicit native capability audit. Membership grants a route; prefixes never grant permission.
//! Project edits below touch Project/EditorState and run through the existing atomic history boundary.
//! File/libraries, jobs, live recording and specialized sidecars need their original native handlers.
//!
//! Audit families and native implementation owners:
//! - commands.rs / clip_ops / project_tools / project_panel: bins, labels, marks,
//!   project metadata/arrangements and selected clip edits use edit/edit_sequence.
//!   Project replacement, extraction, filesystem import/export and preference-backed view settings are excluded.
//! - graphics / graphic_templates: new layers, caption upgrade and font replacement
//!   are edits. Importing a file into a graphic is excluded.
//! - captions / transcript: existing text and timing edits are project data. Caption file
//!   IO, transcription, model download and special production sidecars are excluded.
//! - masks / color: mask geometry and project color settings are edits; tracking jobs,
//!   color sampling/LUT-file loading and thumbnails with optional file output are excluded.
//! - mixer / essential_sound / multicam: persistent strips, inserts, sends, explicit keys,
//!   camera edits and clip sound settings are edits. Live recording/touch/release and user
//!   preset persistence are excluded. Proposals reject any currently active recording pass.
//! - timeline / sequence_tools / keyboard / trim: ordinary selected-item/track changes and
//!   stored editor targeting/selection are isolated together; live playback and dynamic trim are excluded.
//! - Existing podcast.graphic wrapper audits and episode review/apply entries remain;
//!   other production endpoints retain their dedicated sidecar/file lifecycle.
//!
//! Read endpoints below were checked independently; native journal:false is not sufficient
//! (for example lut.export can still write files).
use crate::{Result, Session, commands::bad};
use serde_json::{Value, json};

use crate::assistant_capabilities_edit as edit;
pub(super) const PROJECT_EDITS: &[&str] = &edit::join::<{ NATIVE_EDITS.len() + edit::EDITS.len() }>(NATIVE_EDITS, edit::EDITS);
const NATIVE_EDITS: &[&str] = &[
    // Scene alternatives (scene_alternatives.rs): options A/B/… for one stretch of the open timeline; one Undo each.
    "alternatives.create",
    "alternatives.pick",
    "alternatives.play",
    "alternatives.switch",
    // Versions of an edit (edit_versions.rs): rename, hide/show, duplicate, add an option, make one the main
    // branch, a set of options from one version. Each one Undo; the action tree marks them big, so they ask.
    "editVersion.addOption",
    "editVersion.duplicate",
    "editVersion.hide",
    "editVersion.makeMain",
    "editVersion.options",
    "editVersion.rename",
    "editVersion.setTier",
    "editVersion.show",
    // 3D scene clips (scene3d.rs, scene3d_chat.rs): one scene, one control or the script, one Undo.
    // scene3d.import stays out: it reads an arbitrary path (like file.import).
    "scene3d.add",
    "scene3d.keyframe",
    "scene3d.reload",
    "scene3d.setCode",
    "scene3d.setControl",
    // 3D Scene layers in compositions (compose3d/): one new layer or converted clip, one Undo.
    "compose3d.addSceneLayer",
    "compose3d.convertClip",
    // Code layers in compositions (compose3d/code_layer.rs): one new layer, script or control, one Undo.
    "compose3d.addCodeLayer",
    "code.audioToControl",
    "code.keyframe",
    "code.setCode",
    "code.setControl",
    // Make actions (assistant_make.rs): one new graphic, photo or caption track, one Undo step.
    "captions.make",
    "graphics.make.endCard",
    "graphics.make.lowerThird",
    "graphics.make.photo",
    "graphics.make.title",
    // Code-first graphics (graphic_code.rs): placing a captured graphic, or swapping one into the graphic Chat made.
    "podcast.graphic.replay",
    "captions.add",
    "captions.delete",
    "captions.deleteTrack",
    "captions.goTo",
    "captions.hideAll",
    "captions.merge",
    "captions.move",
    "captions.newTrack",
    "captions.next",
    "captions.previous",
    "captions.select",
    "captions.setStyle",
    "captions.replace",
    "captions.setCaptionStyle",
    "captions.insert",
    "captions.setText",
    "captions.setWord",
    "captions.setKeyWords",
    "captions.setLook",
    "captions.applyPreset",
    "captions.emphasize",
    "captions.position",
    "captions.colorSpeakers",
    "captions.censor",
    "captions.setTimes",
    "captions.setTrack",
    "captions.showActiveOnly",
    "captions.showAll",
    "captions.split",
    "captions.trim",
    "clip.audioChannels",
    "clip.audioGain",
    "clip.automateToSequence",
    "clip.breakoutToMono",
    "clip.clearPosterFrame",
    "clip.editOffline",
    "clip.enable",
    "clip.fieldOptions",
    "clip.fillFrame",
    "clip.fitToFrame",
    "clip.frameHold",
    "clip.frameHoldOptions",
    "clip.group",
    "clip.insertFrameHoldSegment",
    "clip.interpretFootage",
    "clip.link",
    "clip.makeSubclip",
    "clip.modifyTimecode",
    "clip.moveIntoSync",
    "clip.multicamEnable",
    "clip.multicamFlatten",
    "clip.nest",
    "clip.nudgeVolumeDown1",
    "clip.nudgeVolumeDown3",
    "clip.nudgeVolumeUp1",
    "clip.nudgeVolumeUp3",
    "clip.remix.revert",
    "clip.rename",
    "clip.replaceFromBin",
    "clip.replaceFromSource",
    "clip.replaceFromSourceMatchFrame",
    "clip.scaleToFrameSize",
    "clip.setPosterFrame",
    "clip.setTimeInterpolation",
    "clip.slipIntoSync",
    "clip.speedDuration",
    "clip.timeInterpolation.frameBlending",
    "clip.timeInterpolation.frameSampling",
    "clip.timeInterpolation.opticalFlow",
    "clip.ungroup",
    "clip.volumeDown",
    "clip.volumeDownMany",
    "clip.volumeUp",
    "clip.volumeUpMany",
    "clipMixer.set",
    "clipMixer.setMode",
    "edit.clear",
    "edit.deselectAll",
    "edit.duplicate",
    "edit.label",
    "edit.label.blue",
    "edit.label.brown",
    "edit.label.caribbean",
    "edit.label.cerulean",
    "edit.label.forest",
    "edit.label.green",
    "edit.label.iris",
    "edit.label.lavender",
    "edit.label.magenta",
    "edit.label.mango",
    "edit.label.purple",
    "edit.label.rose",
    "edit.label.tan",
    "edit.label.teal",
    "edit.label.violet",
    "edit.label.yellow",
    "edit.removeAttributes",
    "edit.rippleDelete",
    "edit.selectAll",
    "edit.selectAllMatching",
    "edit.selectLabelGroup",
    "effects.addKeyframe",
    "effects.apply",
    "effects.deleteKeyframe",
    "effects.deleteKeyframes",
    "effects.moveKeyframes",
    "effects.move",
    "effects.moveKeyframe",
    "effects.remove",
    "effects.reset",
    "effects.setDefaultTransition",
    "effects.setInterpolation",
    "effects.setKeyframe",
    "effects.setParam",
    "effects.shiftKeyframes",
    "effects.speedKeyframe",
    "effects.toggleAnimation",
    "effects.toggleEnabled",
    "soundCleanup.applyPreset",
    "soundCleanup.clearType",
    "soundCleanup.set",
    "soundCleanup.setType",
    "file.newAdjustmentLayer",
    "file.newBarsAndTone",
    "file.newBin",
    "file.newBinFromSelection",
    "file.newBlackVideo",
    "file.newColorMatte",
    "file.newCountingLeader",
    "file.newOfflineFile",
    "file.newSearchBin",
    "file.newSequence",
    "file.newSequenceFromClip",
    "file.newTransparentVideo",
    "file.replaceFonts",
    "graphics.newEllipse",
    "graphics.newPolygon",
    "graphics.newRectangle",
    "graphics.newShape",
    "graphics.newText",
    "graphics.newVerticalText",
    "graphics.nudgeDown",
    "graphics.nudgeDown5",
    "graphics.nudgeLeft",
    "graphics.nudgeLeft5",
    "graphics.nudgeRight",
    "graphics.nudgeRight5",
    "graphics.nudgeUp",
    "graphics.nudgeUp5",
    "graphics.upgradeCaption",
    "lut.remove",
    "color.hslPreset",
    "color.resetSection",
    "color.setSection",
    "markers.add",
    "markers.addChapter",
    "markers.addFlashCue",
    "markers.addRange",
    "markers.addRangeInOut",
    "markers.clearAll",
    "markers.clearCurrent",
    "markers.clearIn",
    "markers.clearInOut",
    "markers.clearOut",
    "markers.copyPasteIncludesSequenceMarkers",
    "markers.edit",
    "markers.markClip",
    "markers.markIn",
    "markers.markOut",
    "markers.markSelection",
    "markers.markSplitAudioIn",
    "markers.markSplitAudioOut",
    "markers.markSplitVideoIn",
    "markers.markSplitVideoOut",
    "markers.rippleSequenceMarkers",
    "markers.setInOut",
    "masks.add",
    "masks.addVertex",
    "masks.moveVertex",
    "masks.remove",
    "masks.removeVertex",
    "masks.select",
    "masks.set",
    "masks.toggleVertexSmooth",
    "masks.translate",
    "metadata.set",
    "mixer.addInsert",
    "mixer.addSend",
    "mixer.addSubmix",
    "mixer.clearLane",
    "mixer.deleteKeyframe",
    "mixer.deleteSubmix",
    "mixer.moveKeyframe",
    "mixer.pasteKeyframes",
    "mixer.removeInsert",
    "mixer.removeSend",
    "mixer.setInsert",
    "mixer.setInterpolation",
    "mixer.setKeyframe",
    "mixer.setSend",
    "mixer.setStrip",
    "mixer.shiftKeyframes",
    "mixer.writeAutomation",
    "multicam.audioFollowsVideo",
    "multicam.editCameras",
    "multicam.switchAngle",
    "podcast.episode.applyCuts",
    "podcast.episode.applyEdits",
    "podcast.episode.reviewCut",
    "podcast.graphic.add",
    "podcast.graphic.command",
    "podcast.graphic.fromSpec",
    "podcast.graphic.importScene",
    "podcast.graphic.new",
    "podcast.graphic.update",
    "project.audioGain",
    "project.deleteSearchBin",
    "project.editSearchBin",
    "project.freeform.alignToGrid",
    "project.freeform.deleteArrangement",
    "project.freeform.move",
    "project.freeform.reset",
    "project.freeform.resize",
    "project.freeform.restoreArrangement",
    "project.freeform.saveArrangement",
    "project.freeform.stack",
    "project.freeform.unstack",
    "project.moveToBin",
    "project.pasteItems",
    "project.renameBin",
    "project.moveBin",
    "project.select",
    "project.setMarks",
    "sequence.addEdit",
    "sequence.addEditAllTracks",
    "sequence.addTracks",
    "sequence.applyAudioTransition",
    "sequence.applyVideoTransition",
    "sequence.close",
    "sequence.closeGap",
    "sequence.colorSettings",
    "sequence.deleteTrack",
    "sequence.deleteTracks",
    "sequence.extract",
    "sequence.insertSequencesAsNests",
    "sequence.joinThroughEdits",
    "sequence.lift",
    "sequence.linkedSelection",
    "sequence.makeSubsequence",
    "sequence.matchFrame",
    "sequence.open",
    "sequence.revealNested",
    "sequence.reverseMatchFrame",
    "sequence.reframe",
    "sequence.selectionFollowsPlayhead",
    "sequence.setWorkAreaIn",
    "sequence.setWorkAreaOut",
    "sequence.duplicateTransition",
    "sequence.setTransition",
    "sequence.setTransitionDuration",
    "sequence.settings",
    "sequence.showThroughEdits",
    "sequence.simplify",
    "sequence.snap",
    "source.close",
    "source.closeAll",
    "source.insert",
    "source.open",
    "source.openClip",
    "source.overwrite",
    "source.setPlayhead",
    "stack.create",
    "stack.label",
    "stack.move",
    "stack.rename",
    "stack.unstack",
    "timeline.move",
    "timeline.nudge",
    "timeline.nudgeDown",
    "timeline.nudgeLeft",
    "timeline.nudgeLeft5",
    "timeline.nudgeRight",
    "timeline.nudgeRight5",
    "timeline.nudgeUp",
    "timeline.place",
    "timeline.placeMany",
    "timeline.rateStretch",
    "timeline.razor",
    "timeline.roll",
    "timeline.select",
    "timeline.selectTransition",
    "timeline.selectClipAtPlayhead",
    "timeline.selectNextClip",
    "timeline.selectPrevClip",
    "timeline.setTargeting",
    "timeline.setTrack",
    "timeline.slide",
    "timeline.slideLeft",
    "timeline.slideLeft5",
    "timeline.slideRight",
    "timeline.slideRight5",
    "timeline.slip",
    "timeline.slipLeft",
    "timeline.slipLeft5",
    "timeline.slipRight",
    "timeline.slipRight5",
    "timeline.toggleMuteTargetedAudio",
    "timeline.toggleOutputTargetedVideo",
    "timeline.toggleSoloTargetedAudio",
    "timeline.trim",
    "sequence.applyEditList",
    "sequence.cutList",
    "sequence.fromTranscript",
    "sequence.makeShort",
    // Review big change (review_bigchange.rs): the rough cut's one reorder, a big change that asks first.
    "sequence.reorderRanges",
    "shorts.make",
    "episode.make",
    "social.finish",
    "transcript.createCaptions",
    "transcript.delete",
    "transcript.editWord",
    "transcript.extract",
    "transcript.lift",
    "transcript.removeFillers",
    "transcript.removePauses",
    "transcript.renameSpeaker",
    "transcript.select",
    "transcript.import",
    "trim.applyDefaultTransition",
    "trim.backward",
    "trim.backwardMany",
    "trim.clear",
    "trim.extendNextEdit",
    "trim.extendPreviousEdit",
    "trim.extendToPlayhead",
    "trim.forward",
    "trim.forwardMany",
    "trim.next",
    "trim.nudge",
    "trim.previous",
    "trim.rippleNext",
    "trim.ripplePrevious",
    "trim.selectEditPoint",
    "trim.selectNearest",
    "trim.toggleType",
];

pub(super) const GRAPH_READ_OPS: &[&str] = &["catalog", "list", "load", "validate"];

pub(super) const QUERIES: &[&str] = &edit::join::<{ NATIVE_QUERIES.len() + edit::READS.len() }>(NATIVE_QUERIES, edit::READS);
const NATIVE_QUERIES: &[&str] = &[
    // Scene alternatives on the open sequence (scene_alternatives.rs).
    "alternatives.list",
    // The "start here" guides (guides.rs): read first, before the long catalogs.
    "guide.editing",
    "guide.motion",
    // 2D code effects (compose3d/code_effects.rs): the engine-first rule and tested examples.
    "code.guide",
    // 3D scene clips: the writing guide and templates, a test run of a script.
    "scene3d.check",
    "scene3d.guide",
    // Code-first graphics (graphic_code.rs): the project style, a graphic's own code, and a capture of new code (writes
    // only under the project folder; nothing in the project changes).
    "graphics.style",
    "graphics.code.read",
    "graphics.code.capture",
    // Asset library (asset_library.rs): no project change. Search only reads; import downloads CC0 files next to the
    // project, so its action kind is outward (always asks; RULES.outward in generate-action-tree.mjs).
    "assets.search",
    "assets.import",
    // The assistant's lookups (assistant_lookup.rs): bounded reads of the active sequence and one rendered frame.
    "assistant.captionFonts",
    "assistant.captionStyle",
    "assistant.frameGrab",
    "assistant.inspectGraphic",
    "assistant.timelineOutline",
    "assistant.transcript",
    // The look gallery (look_gallery.rs): stills of the frame with looks tried on a copy; looks.text is one Undo.
    "assistant.lookGallery",
    "looks.text",
    // One clip's facts (effect_lookup.rs, read-only): Chat's Make Short reads a clip's media item and in/start through it
    // to turn "this clip" + timeline seconds into the item + source seconds makeShort takes (assistant-harness.js
    // shortParams; G, 11-28: without it the read was refused and the clip id went through as the item).
    "clip.inspect",
    // The bobblehead skill: the head size now (read-only; the Chat head size card reads it).
    "bobblehead.inspect",
    // Enhance (enhance.rs): the tool menu the Chat Enhance sheet reads; nothing changes.
    "enhance.tools",
    // The Analysis panel (analysis_view.rs): results by type, find footage by describing it, the Run badges; read-only.
    "analysis.list",
    "analysis.find",
    "analysis.tools",
    "workflow.graph",
    "captions.list",
    "captions.presets",
    "captions.suggest",
    "clip.audioPeak",
    "clip.loudness",
    "clip.sourceSettings",
    "color.spaces",
    "effects.list",
    "soundCleanup.inspect",
    // Export settings reads (Chat C5): what an export would use, before the user confirms the export itself.
    "export.formats",
    "export.presets.get",
    "export.presets.list",
    "export.queue.list",
    "export.resolve",
    // Show library read and fonts in use (graphics lane): the AI reads.
    "graphics.fonts.used",
    "graphics.showLibrary",
    "history.list",
    "lut.list",
    "masks.list",
    // Footage measures from plain math (measure.rs): music beats, motion spans, source quality; reads only.
    "media.beats",
    "media.colorInfo",
    "media.motion",
    "media.quality",
    // The user's own media in the approved import folders, by file name (media_import.rs find): listings only.
    "media.approvedFolders.find",
    "media.status",
    "metadata.get",
    "mixer.inspect",
    "moment.resolve",
    "multicam.inspect",
    "podcast.episode.inspect",
    "podcast.episode.panelInspect",
    "podcast.episode.previewCuts",
    "podcast.graphic.commands",
    "podcast.graphic.inspect",
    "podcast.graphic.motionProperties",
    "podcast.graphic.toSpec",
    "project.columns.list",
    "project.freeform.arrangements",
    "project.freeform.layout",
    "project.inspect",
    "project.items",
    "project.searchBinItems",
    // The project in one small read, with the notes kept for this project (Chat's "what do you know about it").
    "project.summary",
    "project.view.get",
    "project.viewPreset.list",
    // Cheap looking (qc.rs): stills + contact sheet (inline, or into the project's own Stills folder), and text findings.
    "file.exportStills",
    "qc.captions",
    "qc.motion",
    "qc.review",
    "qc.sequence",
    "sequence.editList",
    "sequence.inspect",
    "sequence.renderBar",
    "sequence.throughEdits",
    "source.inspect",
    "state.inspect",
    "transcript.inspect",
    "transcript.outline",
    "transcript.pauses",
    "transcript.read",
    "transcript.search",
    "transcript.speakers",
];

pub(super) fn route(id: &str) -> Value {
    if PROJECT_EDITS.contains(&id) {
        return json!({"route":"proposal","handler":"podcast.assistant.preview/apply","reason":"Reviewed project/editor-state operation; preview runs in an isolated native session and Apply publishes one native Undo item."});
    }
    if crate::workflow::footage_offer::ACTIONS.contains(&id) {
        return json!({"route":"offer","handler":"session command","reason":"Runs only when the user accepts an assistant offer that names it; starts a local footage analysis and changes no project data."});
    }
    if id == "workflow.graph" {
        return json!({"route":"query","handler":"podcast.assistant.query","allowedOps":GRAPH_READ_OPS,
            "reason":"Read-only graph catalog/list/load/validate only. Definition saving requires the exclusive user-confirmed save proposal variant; graph execution, review and publication remain forbidden."});
    }
    if id == "workflow.stages" {
        return json!({"route":"run_command","handler":"workflow.stages","allowedOps":["find","status","set","reset"],
            "reason":"Stage workflows: find and status are reads; set and reset change one rule (reversible with reset). Running, exporting, importing and stills stay with the Workflows tab."});
    }
    if QUERIES.contains(&id) {
        return json!({"route":"query","handler":"podcast.assistant.query","reason":"Vetted native read; does not authorize an edit or arbitrary command execution."});
    }
    let (category, reason) = if matches!(
        id,
        "project.delete" | "project.deleteWithOptions" | "project.deleteBin" | "edit.removeUnused" | "edit.consolidateDuplicates" | "clip.editSubclip"
    ) {
        (
            "media-cache-lifecycle",
            "Use the original native handler; this edit invalidates media caches and needs an explicit successful-publication cache policy before Assistant execution.",
        )
    } else if id == "workflow.authored" {
        ("workflow", "Use workflow inspection and the dedicated settings-only proposal variant; workflow journals do not participate in native Undo.")
    } else if id.starts_with("podcast.assistant.") {
        ("assistant", "Use this dedicated Assistant endpoint directly; recursive proposals/queries are forbidden.")
    } else if matches!(
        id,
        "edit.cut"
            | "edit.copy"
            | "edit.paste"
            | "edit.pasteInsert"
            | "edit.pasteAttributes"
            | "effects.copy"
            | "effects.paste"
            | "effects.copyKeyframes"
            | "effects.pasteKeyframes"
    ) {
        ("clipboard", "Use the native clipboard handler; Assistant batches do not promise clipboard or cross-application history semantics.")
    } else if matches!(id, "edit.undo" | "edit.redo" | "history.delete" | "history.clear") || id.starts_with("version.") {
        ("history", "Use native history/version handlers; replacing history or persistent checkpoints is outside an atomic proposed edit.")
    } else if id.starts_with("prefs.")
        || id.starts_with("shortcuts.")
        || id.starts_with("project.view")
        || id.starts_with("project.columns")
        || id == "project.sort"
        || id == "project.freeform.options"
        || id.starts_with("presets.")
        || id.starts_with("lut.")
        || id.contains("Preset")
        || id.contains("presets")
    {
        ("settings-library", "Use the original settings/library handler; preferences, installed libraries and saved presets are not native project history.")
    } else if id.starts_with("podcast.") {
        (
            "production-sidecar",
            "Use the dedicated production handler; package/media reads, sidecar publication and preparation require their endpoint-specific lifecycle.",
        )
    } else if id.starts_with("export.")
        || id.starts_with("jobs.")
        || id.starts_with("audio.voiceover.")
        || id.starts_with("media.")
        || id.starts_with("mediaBrowser.")
        || id.starts_with("mediaCache.")
        || id.contains("render")
        || id.contains("Render")
        || id.contains("generate")
        || id.contains("download")
        || id.contains("track")
        || id.contains("remix")
    {
        ("files-jobs", "Use the original native file/job handler; caches, media preparation and background work cannot run in a read-only preview.")
    } else if id.starts_with("file.")
        || matches!(id, "graphics.newFromFile" | "captions.import" | "captions.export" | "clip.extractAudio" | "clip.updateMetadata")
    {
        (
            "files-project-lifecycle",
            "Use the original native file/project handler; file writes/imports and replacing the project require a separate explicit lifecycle.",
        )
    } else {
        (
            "native-interaction",
            "Use the endpoint's original native handler; live transport/recording, UI state or an unreviewed execution contract is outside atomic Assistant proposals.",
        )
    };
    json!({"route":"native-handler","handler":id,"category":category,"reason":reason})
}

pub(super) fn query(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "podcast.assistant.query";
    let object = p.as_object().ok_or_else(|| bad(CMD, "expected {id,params}"))?;
    if object.keys().any(|k| !matches!(k.as_str(), "id" | "params")) {
        return Err(bad(CMD, "only id and params are accepted"));
    }
    let id = p["id"]
        .as_str()
        .filter(|id| id.len() <= 128 && QUERIES.contains(id))
        .ok_or_else(|| bad(CMD, "endpoint is not a vetted native read; inspect its catalog route"))?;
    let params = p.get("params").cloned().ok_or_else(|| bad(CMD, "params object is required"))?;
    if !params.is_object() || params.to_string().len() > 64 * 1024 {
        return Err(bad(CMD, "params must be an object up to 64 KiB"));
    }
    if id == "workflow.graph" {
        let operation = params["op"]
            .as_str()
            .filter(|op| GRAPH_READ_OPS.contains(op))
            .ok_or_else(|| bad(CMD, "graph queries permit only catalog, list, load or validate; saving and execution require separate authority"))?;
        let allowed: &[&str] = match operation {
            "load" => &["op", "graph_id"],
            "validate" => &["op", "graph"],
            _ => &["op"],
        };
        let object = params.as_object().ok_or_else(|| bad(CMD, "graph query params must be an object"))?;
        if object.len() != allowed.len() || object.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err(bad(CMD, format!("graph {operation} accepts exactly {}", allowed.join(", "))));
        }
        if operation == "load" && params["graph_id"].as_str().is_none_or(|id| id.is_empty() || id.len() > 128) {
            return Err(bad(CMD, "graph_id must be nonempty text up to 128 UTF-8 bytes"));
        }
        if operation == "validate" && !params["graph"].is_object() {
            return Err(bad(CMD, "graph validation requires a graph object"));
        }
    }
    let result = s.execute(id, params)?;
    if id == "workflow.graph" && result["ok"] != true {
        return Err(bad(CMD, format!("graph {} at {}: {}", result["error"]["code"], result["error"]["field"], result["error"]["message"])));
    }
    if result.to_string().len() > 1024 * 1024 {
        return Err(bad(CMD, "read exceeds 1 MiB; use paged assistant inspection or a narrower native target"));
    }
    Ok(json!({"id":id,"result":result}))
}

/// Initial graph summary is bounded; the host and dedicated reads supply full authoring metadata.
pub(super) fn graph_context(s: &mut Session) -> Value {
    let mut out = json!({"readOnlyOps":GRAPH_READ_OPS,"proposal":crate::assistant_graph::catalog_variant(),
        "note":"Graph authoring saves definitions only. Query workflow.graph for full catalog/load/validate. Native Undo does not restore the graph library; execution and review are not authorized."});
    out["catalog"] = match query(s, &json!({"id":"workflow.graph","params":{"op":"catalog"}})) {
        Ok(value) => {
            let catalog = &value["result"];
            out["contract_version"] = catalog["contract_version"].clone();
            json!({"available":true,"limits":catalog["limits"],"node_types_total":catalog["node_types"].as_array().map_or(0,Vec::len),"node_types_truncated":catalog["node_types"].as_array().is_some_and(|nodes|nodes.len()>64),"templates_total":catalog["templates"].as_array().map_or(0,Vec::len),"templates_truncated":catalog["templates"].as_array().is_some_and(|graphs|graphs.len()>32),
                "node_types":catalog["node_types"].as_array().into_iter().flatten().take(64).map(|node|json!({"id":node["id"],"version":node["version"],"name":node["name"],"availability":node["availability"],"availability_reason":node["availability_reason"],"effect":node["effect"]})).collect::<Vec<_>>(),
                "templates":catalog["templates"].as_array().into_iter().flatten().take(32).map(|graph|json!({"id":graph["id"],"name":graph["name"]})).collect::<Vec<_>>()})
        }
        Err(error) => json!({"available":false,"error":error.to_string()}),
    };
    out["library"] = match query(s, &json!({"id":"workflow.graph","params":{"op":"list"}})) {
        Ok(value) => {
            let library = &value["result"];
            json!({"available":true,"project_path":library["project_path"],"library_revision":library["library_revision"],"graphs_total":library["graphs"].as_array().map_or(0,Vec::len),"graphs_truncated":library["graphs"].as_array().is_some_and(|graphs|graphs.len()>64),
                "graphs":library["graphs"].as_array().into_iter().flatten().take(64).collect::<Vec<_>>()})
        }
        Err(error) => json!({"available":false,"error":error.to_string()}),
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unreviewed_endpoints_never_inherit_permission() {
        assert_eq!(route("timeline.futureOperation")["route"], "native-handler");
        assert_eq!(route("effects.futureOperation")["route"], "native-handler");
        assert_eq!(route("project.futureOperation")["route"], "native-handler");
        assert!(!QUERIES.contains(&"demo.light") && !PROJECT_EDITS.contains(&"demo.light"), "only the user's Check lights a square");
        let all = crate::command_specs();
        for id in PROJECT_EDITS.iter().chain(QUERIES) {
            assert!(all.iter().any(|spec| spec.id == *id), "Declared Assistant endpoint missing: {id}");
        }
        for id in PROJECT_EDITS {
            assert!(!QUERIES.contains(id), "Ambiguous Assistant route: {id}");
        }
    }

    /// Code-first graphics (graphic_code.rs): Chat reads the style and its own code and captures new code as reads,
    /// and places or swaps the capture as a change.
    #[test]
    fn code_graphics_are_reachable_from_chat() {
        for id in ["graphics.style", "graphics.code.read", "graphics.code.capture"] {
            assert_eq!(route(id)["route"], "query", "{id}");
        }
        assert_eq!(route("podcast.graphic.replay")["route"], "proposal");
    }

    /// Chat is the only way to change a 3D clip: every scene3d command is an Assistant edit or read,
    /// except File > Import (an arbitrary path) and the self-test.
    #[test]
    fn every_3d_clip_command_is_reachable_from_chat() {
        let kept_out = |id: &str| matches!(id, "scene3d.import" | "scene3d.selfTest");
        let ids: Vec<&str> = crate::command_specs().iter().map(|c| c.id).filter(|id| id.starts_with("scene3d.")).collect();
        assert_eq!(ids.len(), 9, "{ids:?}");
        for id in ids {
            assert!(super::super::kinds::kind(id).is_some(), "{id} needs an assistant_kinds row");
            assert!(kept_out(id) || PROJECT_EDITS.contains(&id) || QUERIES.contains(&id), "{id} is not reachable from Chat");
        }
        assert_eq!(route("scene3d.setCode")["route"], "proposal");
        assert_eq!(route("scene3d.check")["route"], "query");
    }

    /// Every 3D composition command (compose3d.*) has an action kind and a Chat route; the motion
    /// commands for 3D Scene layers run inside a graphic (`podcast.graphic.command`).
    #[test]
    fn every_compose3d_command_is_reachable_from_chat() {
        let ids: Vec<&str> = crate::command_specs().iter().map(|c| c.id).filter(|id| id.starts_with("compose3d.")).collect();
        assert_eq!(ids.len(), 3, "{ids:?}");
        for id in ids {
            assert!(super::super::kinds::kind(id).is_some(), "{id} needs an assistant_kinds row");
            assert!(PROJECT_EDITS.contains(&id) || QUERIES.contains(&id), "{id} is not reachable from Chat");
        }
        assert_eq!(route("compose3d.addSceneLayer")["route"], "proposal");
    }
}
