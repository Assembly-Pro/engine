//! In-process the motion engine layer commands share the podcast's save and undo snapshots.
use crate::commands::{CommandSpec, always, bad, has_seq};
use crate::{Result, Session};
use assembly_media::{FrameRequest, Generator, MediaSource, SharedSource};
use assembly_motion_engine as ec;
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, PodcastGraphic};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc};
const CMD: &str = "podcast.graphic.command";
#[path = "podcast_comp_spec.rs"]
pub(crate) mod comp_spec;
#[path = "podcast_layer_clipboard.rs"]
mod layer_clipboard;
#[path = "podcast_motion_reach.rs"]
mod motion_reach;
#[path = "podcast_motion_tools.rs"]
mod motion_tools;
// Project operations only, without file writes, scripts, network, or detached undo.
const ALLOWED: &[&str] = &[
    "layer.newText",
    "layer.newSolid",
    "layer.newShape",
    "layer.newNull",
    "layer.newAdjustment",
    "layer.addItem",
    "layer.select",
    "layer.rename",
    "layer.setText",
    "layer.style.dropShadow",
    "layer.style.toggle",
    "layer.setSwitch",
    "layer.setParent",
    "layer.setBlendMode",
    "layer.setTrackMatte",
    "layer.setLabel",
    "layer.quality",
    "layer.sampling",
    "layer.frameBlending",
    "comp.setSwitch",
    "comp.settings",
    "comp.workArea",
    "layer.transform",
    "layer.centerAnchor",
    "layer.newCamera",
    "layer.cameraSettings",
    "layer.newLight",
    "layer.lightSettings",
    // Depth of field focus and the light rig (camera tools of a 2.5D piece; the changed layer must be named).
    "camera.setFocusToLayer",
    "camera.linkFocusToLayer",
    "camera.linkFocusToPoi",
    "light.controlWithCamera",
    "motion.reparent",
    "motion.commonPivot",
    "motion.fitMatte",
    "motion.trim",
    "motion.alignGlyphs",
    "layer.arrange",
    "layer.timing",
    "layer.slip",
    "layer.timeStretch",
    "layer.timeReverse",
    "layer.enableTimeRemap",
    "layer.freezeFrame",
    "layer.freezeOnLastFrame",
    "markers.set",
    "markers.delete",
    "layer.precompose",
    "layer.replaceSource",
    "layer.settings",
    "layer.sequence",
    "edit.liftWorkArea",
    "edit.extractWorkArea",
    "comp.trimToWorkArea",
    "comp.cropToLayerBounds",
    // Only as a nested composition layer (`asLayer` is forced): new compositions stay inside the graphic.
    "comp.new",
    "layer.newGrid",
    "layer.addMask",
    "layer.setMask",
    "layer.addShapeItem",
    "layer.addTextAnimator",
    "layer.addTextAnimatorProperty",
    "layer.addTextSelector",
    "layer.enablePerChar3D",
    "mask.new",
    "shape.newPath",
    "layer.pasteSvg",
    // Only Create Shapes / Masks from Text (the vector and PSD conversions read files).
    "layer.create",
    "prop.set",
    "prop.addKey",
    "prop.animate",
    "prop.toggleAnimation",
    "prop.toggleKey",
    "prop.reset",
    "prop.setExpression",
    "prop.pickWhip",
    "layer.expressions",
    "prop.select",
    "keys.select",
    "keys.selectEqual",
    "keys.selectPrevious",
    "keys.selectFollowing",
    "keys.copy",
    "keys.paste",
    // The reference motion graphics app Keyframe Data text (tracking data from the reference motion graphics app, Mocha and other trackers).
    "keys.pasteData",
    "keys.copyData",
    "keys.set",
    "keys.setEase",
    "keys.transform",
    "keys.timeReverse",
    "keys.exponentialScale",
    "keys.nudge",
    "prop.separateDimensions",
    "keys.delete",
    "keys.move",
    "keys.interpolation",
    "keys.velocity",
    "keys.toggleHold",
    "keys.easyEase",
    "effect.apply",
    "effect.remove",
    "effect.removeAll",
    "effect.toggle",
    "effect.reorder",
    "effect.duplicate",
    "effect.reset",
    "edit.copy",
    "edit.paste",
    "edit.duplicate",
    "edit.splitLayer",
    "edit.clear",
    "layer.align",
    "layer.distribute",
    "anim.savePreset",
    "anim.applyPreset",
    // Point tracking (Track Motion / Stabilize Motion) on layers inside the graphic; analysis
    // must block (`wait: true`) because the embedded session ends with the command.
    "track.new",
    "track.setPoint",
    "track.options",
    "track.setType",
    "track.setTarget",
    "track.analyze",
    "track.apply",
    "track.reset",
    "track.delete",
    // 3D Scene layers (docs/compose-3d.md). `layer.newScene3d` is not here: its raw scene
    // document goes through `compose3d.addSceneLayer`, which builds and validates it.
    "layer.scene3d.useCompCamera",
    // Finish (lane finishing): grade + bloom + grain adjustment layer over every layer.
    "layer.newFinish",
    // Code layers (lane code-layer-2d): the script is text; `decode` checks it like a scene.
    "layer.newCode",
];
/// Longest blocking track analysis accepted, in composition frames.
const TRACK_FRAME_LIMIT: f64 = 1800.0;

/// Match the motion engine's accepted layer references so names and 1-based indices
/// receive the same lock and capability checks as native ids.
fn layer_ref(comp: &ec::project::Comp, value: &Value) -> Option<ec::project::LayerId> {
    match value {
        Value::Number(n) => {
            let id = n.as_u64()?;
            comp.layer(ec::project::LayerId(id))
                .map(|l| l.id)
                .or_else(|| usize::try_from(id).ok().and_then(|i| i.checked_sub(1)).and_then(|i| comp.layers.get(i)).map(|l| l.id))
        }
        Value::String(name) => {
            if let Some(i) = name.strip_prefix('#').and_then(|s| s.parse::<usize>().ok()) {
                return i.checked_sub(1).and_then(|i| comp.layers.get(i)).map(|l| l.id);
            }
            comp.layers.iter().find(|l| &l.name == name).map(|l| l.id)
        }
        _ => None,
    }
}
/// The layers one `layers` entry names: a reference, or as the motion engine's `layers` also takes, a `Name*`
/// prefix pattern (every match, when no layer has that exact name) or a nested array of those.
fn layer_refs(comp: &ec::project::Comp, value: &Value) -> Option<Vec<ec::project::LayerId>> {
    let one = |v: &Value| match (layer_ref(comp, v), v.as_str().and_then(|n| n.strip_suffix('*'))) {
        (Some(id), _) => Some(vec![id]),
        (None, Some(pre)) => Some(comp.layers.iter().filter(|l| l.name.starts_with(pre)).map(|l| l.id).collect::<Vec<_>>()).filter(|v| !v.is_empty()),
        _ => None,
    };
    match value {
        Value::Array(a) => a.iter().map(one).collect::<Option<Vec<_>>>().map(|v| v.concat()),
        v => one(v),
    }
}
/// Longest expression text accepted (bytes).
pub(crate) const EXPRESSION_LIMIT: usize = 64 * 1024;
/// Size caps for one graphic: its composition document, items and layers per composition.
pub(crate) const MAX_COMPOSITION_BYTES: u64 = 64_000_000;
pub(crate) const MAX_ITEMS: usize = 1024;
pub(crate) const MAX_LAYERS: usize = 1024;
pub(crate) fn decode(raw: &str, root: u64) -> Result<ec::project::Project> {
    if raw.len() as u64 > MAX_COMPOSITION_BYTES {
        return Err(bad(CMD, "composition exceeds 64 MB"));
    }
    let mut p: ec::project::Project = serde_json::from_str(raw).map_err(|e| bad(CMD, e.to_string()))?;
    if p.schema > ec::project::SCHEMA_VERSION {
        return Err(bad(CMD, "composition schema is newer than this editor"));
    }
    let limit = u64::MAX - 1_000_000;
    if p.next_id > limit
        || p.items.iter().any(|(id, item)| id.0 > limit || item.id != *id)
        || p.comps().any(|(_, c)| c.layers.iter().any(|l| l.id.0 > limit || l.props.max_uid() > limit))
    {
        return Err(bad(CMD, "invalid or exhausted composition identifiers"));
    }
    p.fix_next_id();
    if p.items.len() > MAX_ITEMS || p.comp(ec::project::ItemId(root)).is_none() {
        return Err(bad(CMD, "missing root composition or too many items (1024 at most)"));
    }
    for (_, c) in p.comps() {
        if c.width == 0
            || c.height == 0
            || c.width > 3840
            || c.height > 3840
            || c.width as u64 * c.height as u64 > 8_294_400
            || c.duration.0 <= 0
            || c.duration.seconds() > 43200.0
            || c.layers.len() > MAX_LAYERS
            || c.frame_rate.num <= 0
            || c.frame_rate.den <= 0
            || c.motion_blur_samples > 64
            || c.motion_blur_adaptive_limit > 128
        {
            return Err(bad(CMD, "composition exceeds the supported 4K, 12-hour, 1024-layer limits"));
        }
        for l in &c.layers {
            let mut long_expression = false;
            let mut keys = 0usize;
            l.props.walk("", &mut |_, p| {
                // Syntax errors are kept and shown on the property; only size is capped here.
                long_expression |= p.expr.as_ref().is_some_and(|e| e.text.len() > EXPRESSION_LIMIT);
                keys = keys.saturating_add(p.keys.len());
            });
            if keys > 20000 {
                return Err(bad(CMD, "Layer exceeds 20,000 keyframes"));
            }
            if long_expression {
                return Err(bad(CMD, "Expressions are limited to 64 KB each"));
            }
            if l.source.item().is_some_and(|i| p.item(i).is_none()) {
                return Err(bad(CMD, "layer source is missing"));
            }
            if l.track_matte.as_ref().is_some_and(|matte| c.layer(matte.layer).is_none()) {
                return Err(bad(CMD, "missing track matte layer"));
            }
            let mut parent = l.parent;
            let mut seen = vec![l.id];
            while let Some(id) = parent {
                if seen.contains(&id) {
                    return Err(bad(CMD, "cyclic layer parenting"));
                }
                seen.push(id);
                parent = c.layer(id).ok_or_else(|| bad(CMD, "missing layer parent"))?.parent;
            }
        }
    }
    // 3D Scene layers hold valid the editing engine scenes (docs/compose-3d.md, layer-model).
    crate::compose3d::layer::check_layers(&p)?;
    fn visit(
        p: &ec::project::Project,
        id: ec::project::ItemId,
        path: &mut Vec<ec::project::ItemId>,
        memo: &mut BTreeMap<ec::project::ItemId, (usize, usize)>,
    ) -> Result<(usize, usize)> {
        if path.len() >= 16 || path.contains(&id) {
            return Err(bad(CMD, "cyclic or excessively nested precomposition"));
        }
        if let Some(result) = memo.get(&id) {
            return Ok(*result);
        }
        path.push(id);
        let c = p.comp(id).ok_or_else(|| bad(CMD, "missing precomposition"))?;
        let mut depth = 1;
        let mut cost = c.layers.len();
        for l in &c.layers {
            if let ec::project::LayerSource::Comp { item } = l.source {
                let (nested, nodes) = visit(p, item, path, memo)?;
                depth = depth.max(nested + 1);
                cost = cost.saturating_add(nodes);
                if depth > 16 || cost > 4096 {
                    return Err(bad(CMD, "expanded composition exceeds rendering limits"));
                }
            }
        }
        path.pop();
        memo.insert(id, (depth, cost));
        Ok((depth, cost))
    }
    let mut memo = BTreeMap::new();
    for (id, _) in p.comps() {
        visit(&p, *id, &mut vec![], &mut memo)?;
    }
    Ok(p)
}
/// The pictures a native graphic's footage layers show. A file that can't be opened (moved,
/// deleted, unreadable) is offline: its layer draws nothing and the rest of the graphic still
/// draws and edits, as in the reference motion graphics app. Malformed footage entries are still refused.
pub(crate) struct Footage(BTreeMap<ec::project::ItemId, SharedSource>);
impl Footage {
    pub(crate) fn new(p: &ec::project::Project, pool: &crate::media_pool::MediaPool, services: &dyn crate::Services) -> Result<Self> {
        let mut sources = BTreeMap::new();
        for (id, item) in &p.items {
            if let ec::project::ItemKind::Footage(f) = &item.kind {
                if f.kind == ec::project::FootageKind::Data {
                    continue;
                }
                if f.layer.is_some() || f.page != 0 {
                    return Err(bad(CMD, "document sublayers need conversion before import"));
                }
                let opened = if f.kind == ec::project::FootageKind::Sequence {
                    if f.sequence.is_empty() || f.sequence.len() > 108_000 || f.frame_rate.num <= 0 || f.frame_rate.den <= 0 {
                        return Err(bad(CMD, "Invalid composition image sequence"));
                    }
                    let actual = crate::media_pool::image_sequence_frames(&f.path, services).map_err(|e| bad(CMD, e.to_string()));
                    actual.and_then(|actual| {
                        if actual.iter().any(Option::is_none) || actual.into_iter().flatten().collect::<Vec<_>>() != f.sequence {
                            return Err(bad(CMD, "Composition image sequence changed or is incomplete"));
                        }
                        crate::media_pool::open_image_sequence(&f.path, services, assembly_time::FrameRate::new(f.frame_rate.num, f.frame_rate.den), &f.path)
                            .map_err(|e| bad(CMD, e.to_string()))
                    })
                } else if !f.sequence.is_empty() {
                    return Err(bad(CMD, "Sequence frames require sequence footage"));
                } else {
                    pool.open_file(&f.path, services).map_err(|e| bad(CMD, e.to_string()))
                };
                let source = match opened {
                    Ok(source) => source,
                    Err(e) => {
                        log::warn!("graphic footage offline: {}: {e}", f.path);
                        continue;
                    }
                };
                if !source.info().has_video() {
                    return Err(bad(CMD, "composition footage must have pictures; import podcast audio on the timeline"));
                }
                sources.insert(*id, source);
            }
        }
        Ok(Self(sources))
    }
}
/// Converted pictures of still footage, shared by every graphic of the process: a still shows the same picture at
/// every time, so it is converted to the motion engine's float image once, not on every frame of every layer that
/// shows it. Measured on a 110-layer page replay (89 raster layers, 2026-12-18): the per-frame conversion was ~30-60 %
/// of a graphic frame's CPU time and the bulk of an export's transient memory. Pictures are keyed by their pixels, so
/// the same raster in many graphics (page replays save each page's images again: 1257 stills, 334 different, in the
/// crab bench) is one picture. LRU within [`STILL_BUDGET`] bytes.
struct StillCache {
    /// source address -> (the source, to tell a reused address apart; its pixels' key)
    sources: std::collections::HashMap<usize, (std::sync::Weak<dyn MediaSource>, u64)>,
    /// pixels' key -> (picture, last use)
    images: std::collections::HashMap<u64, (Arc<ec::raster::Image>, u64)>,
    bytes: usize,
    clock: u64,
}

impl StillCache {
    fn new() -> Self {
        Self { sources: std::collections::HashMap::new(), images: std::collections::HashMap::new(), bytes: 0, clock: 0 }
    }
}

/// ponytail: fixed 1 GiB (one scene of the crab bench, three pages, is 93 different stills, 0.8 GB as float; the
/// whole film 2.2 GB), next to the 512 MB layer cache; make it part of the memory preference if it is ever a complaint.
/// On machines with less memory, an eighth of the engine's budget (`assembly_media::memory`).
const STILL_BUDGET: usize = 1 << 30;

fn still_budget() -> usize {
    static B: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *B.get_or_init(|| assembly_media::memory::cache_bytes(STILL_BUDGET, 0.125))
}

static STILLS: std::sync::LazyLock<std::sync::Mutex<StillCache>> = std::sync::LazyLock::new(|| std::sync::Mutex::new(StillCache::new()));

fn image_bytes(img: &ec::raster::Image) -> usize {
    img.data.len().saturating_mul(std::mem::size_of::<ec::raster::Px>())
}

fn pixels_key(w: u32, h: u32, rgba: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (w, h, rgba).hash(&mut hasher);
    hasher.finish()
}

/// The float picture of `source` (a still), converted once while it stays in the cache.
fn still_image(source: &SharedSource) -> Option<Arc<ec::raster::Image>> {
    let at = Arc::as_ptr(source).cast::<()>() as usize;
    let lock = || STILLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let known = {
        let mut c = lock();
        c.clock += 1;
        let now = c.clock;
        let key = c.sources.get(&at).filter(|(w, _)| w.upgrade().is_some_and(|s| Arc::ptr_eq(&s, source))).map(|(_, k)| *k);
        match key.and_then(|k| c.images.get_mut(&k)) {
            Some(e) => {
                e.1 = now;
                return Some(e.0.clone());
            }
            None => key,
        }
    };
    // hashed and converted outside the lock (two threads may convert the same still once each; the pixels are the same)
    let frame = source.video_frame(FrameRequest::full(Tick::ZERO)).ok()?;
    let rgba = frame.to_rgba8();
    let key = known.unwrap_or_else(|| pixels_key(frame.width, frame.height, &rgba));
    {
        let mut c = lock();
        if c.sources.len() > 4096 {
            c.sources.retain(|_, (w, _)| w.strong_count() > 0);
        }
        c.sources.insert(at, (Arc::downgrade(source), key));
        let now = c.clock;
        if let Some(e) = c.images.get_mut(&key) {
            e.1 = now;
            return Some(e.0.clone());
        }
    }
    let img = Arc::new(ec::raster::Image::from_rgba8(frame.width, frame.height, &rgba));
    let bytes = image_bytes(&img);
    if bytes > still_budget() / 4 {
        return Some(img);
    }
    let mut c = lock();
    let now = c.clock;
    if let Some(old) = c.images.insert(key, (img.clone(), now)) {
        c.bytes = c.bytes.saturating_sub(image_bytes(&old.0));
    }
    c.bytes = c.bytes.saturating_add(bytes);
    while c.bytes > still_budget() {
        let Some(k) = c.images.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| *k) else { break };
        if let Some(e) = c.images.remove(&k) {
            c.bytes = c.bytes.saturating_sub(image_bytes(&e.0));
        }
    }
    Some(img)
}

/// Forget the converted stills (with [`crate::media_pool::MediaPool::clear`]).
pub(crate) fn clear_still_images() {
    *STILLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = StillCache::new();
}

impl ec::render::FootageSource for Footage {
    fn frame(&self, item: ec::project::ItemId, _: &ec::project::Footage, t: ec::time::Tick) -> Option<Arc<ec::raster::Image>> {
        let source = self.0.get(&item)?;
        if source.info().kind == assembly_media::MediaKind::Still {
            return still_image(source);
        }
        let frame = source.video_frame(FrameRequest::full(Tick(t.0))).ok()?;
        Some(Arc::new(ec::raster::Image::from_rgba8(frame.width, frame.height, &frame.to_rgba8())))
    }
    fn scene3d_frame(&self, req: &ec::render::scene3d::SceneRequest) -> Option<Arc<ec::raster::Image>> {
        crate::compose3d::render_bridge::scene_frame(req)
    }
    fn scene3d_depth(&self, req: &ec::render::scene3d::SceneRequest) -> Option<Arc<Vec<f32>>> {
        crate::compose3d::render_bridge::scene_depth(req)
    }
    fn code_frame(&self, req: &ec::render::code::CodeRequest) -> Option<Arc<ec::raster::Image>> {
        crate::compose3d::code_layer::code_frame(req)
    }
}
/// Whether `id` may run inside an embedded graphic (`podcast.graphic.command`). `graphic.create` recipes use only these.
pub(crate) fn is_motion_command(id: &str) -> bool {
    ALLOWED.contains(&id) || motion_reach::MOTION_REACH.contains(&id)
}
/// The embedded motion commands with their native parameter descriptions (for the AI's recipe prompt).
pub(crate) fn motion_command_specs() -> Vec<Value> {
    ec::command_specs().iter().filter(|c| is_motion_command(c.id)).map(|c| json!({"id":c.id,"params":c.params})).collect()
}
pub(crate) fn place(s: &mut Session, graphic: PodcastGraphic, name: &str, time: Tick) -> Result<Value> {
    place_on(s, graphic, name, time, None)
}
/// `place` on video track index `track` (0 = V1); `None` takes the track the stacking order gives a step's graphic
/// (or the first free track above content).
pub(crate) fn place_on(s: &mut Session, graphic: PodcastGraphic, name: &str, time: Tick, track: Option<u64>) -> Result<Value> {
    let ec = crate::podcast_graphics::load(&graphic)?;
    Footage::new(&ec.project, &s.media, s.services.as_ref())?;
    let c = ec.project.comp(ec::project::ItemId(graphic.comp)).ok_or_else(|| bad(CMD, "missing composition"))?;
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let duration = q.settings.frame_rate.snap_nearest(Tick(c.duration.0));
    if duration <= Tick::ZERO || time < Tick::ZERO || time.0.checked_add(duration.0).is_none() {
        return Err(bad(CMD, "invalid graphic range"));
    }
    let rate = assembly_time::FrameRate::new(c.frame_rate.num, c.frame_rate.den);
    let info = assembly_media::generators::GeneratorSource::new(Generator::TransparentVideo, c.width, c.height, rate, Tick(c.duration.0)).info().clone();
    // Protected regions at the comp's start / end become the clip's protected intro / outro, so trimming or
    // extending the clip only stretches the hold.
    let region = |at_start: bool| {
        c.markers
            .iter()
            .filter(|m| m.protected && m.duration.0 > 0 && if at_start { m.time.0 <= 0 } else { (m.time + m.duration).0 >= c.duration.0 })
            .map(|m| Tick(m.duration.0))
            .max()
            .unwrap_or(Tick::ZERO)
    };
    let timing = assembly_project::graphic_design::GraphicMeta { intro: region(true), outro: region(false), design_duration: duration, ..Default::default() };
    let timing = timing.has_responsive_time().then_some(timing);
    let title = name.to_string();
    // Without a track, a graphic a step placed (its scene `source` names a role or a layout) takes the track the
    // screen-layout stacking order gives its role (spec section 2); one made by hand, the first free one above content.
    let source = &crate::podcast_scene::metadata(&graphic)["source"];
    let stepped = source["role"].is_string() || source["layout"].is_string();
    let at = match track {
        Some(track) => json!({"time":time.0,"track":track}),
        None if !stepped => json!({"time":time.0,"track":null}),
        None => {
            let (role, over) = crate::workflow::screen_layout::graphic_role(&graphic, duration, q.duration());
            let range = assembly_time::TimeRange::new(q.settings.frame_rate.snap(time), duration.max(q.settings.frame_rate.frame_duration()));
            let name = crate::workflow::screen_layout::graphic_track_name(role);
            let (t, insert) = crate::workflow::screen_layout::Stack::of(s, q).place(role, over, range, name);
            json!({"time":time.0,"track":t,"insertTrack":insert,"trackName":name})
        }
    };
    let clip = crate::graphics::place_video_clip_timed(s, name, &at, "Import motion composition", vec![], timing, move |p, _| {
        let item = p.add_item(
            &title,
            Label::Rose,
            ItemKind::Media(MediaClip {
                media: MediaRef::Generator(Generator::TransparentVideo),
                info,
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
        p.podcast_graphics.insert(item, graphic);
        (item, duration)
    })?;
    let item = crate::podcast_graphics::selected(s).ok_or_else(|| bad(CMD, "new graphic not selected"))?;
    Ok(json!({"item":item.0,"clip":clip.0}))
}
/// Resolve a root-to-child layer path without replacing the graphic's root identity.
pub fn resolve_path(project: &ec::project::Project, root: u64, path: &[u64], time: Tick) -> Result<(u64, Tick)> {
    if path.len() > 16 {
        return Err(bad(CMD, "Nested composition path exceeds 16 levels"));
    }
    let mut comp = ec::project::ItemId(root);
    let mut at = ec::time::Tick(time.0);
    let mut seen = std::collections::HashSet::new();
    seen.insert(root);
    for id in path {
        let parent = project.comp(comp).ok_or_else(|| bad(CMD, "Missing nested composition"))?;
        let l = parent.layer(ec::project::LayerId(*id)).ok_or_else(|| bad(CMD, "Missing nested composition layer"))?;
        let ec::project::LayerSource::Comp { item } = l.source else {
            return Err(bad(CMD, "Path must follow composition layers"));
        };
        if !seen.insert(item.0) || !l.stretch.is_finite() || l.stretch == 0.0 {
            return Err(bad(CMD, "Cyclic or invalid nested composition mapping"));
        }
        // Time-remapped children need the renderer's source mapping and are rejected here.
        if l.props.get("timeRemap").is_some() {
            return Err(bad(CMD, "Time-remapped nested editing is unsupported"));
        }
        let child = project.comp(item).ok_or_else(|| bad(CMD, "Missing child composition"))?;
        if child.preserve_frame_rate || ((l.stretch - 100.0).abs() > 1e-9 && child.markers.iter().any(|m| m.protected && m.duration.0 > 0)) {
            return Err(bad(CMD, "Nested editing requires a unique linear time mapping; preserved frame rate and stretched protected regions are unsupported"));
        }
        let scaled = (at.0 as f64 - l.start_time.0 as f64) * 100.0 / l.stretch;
        if !scaled.is_finite() || scaled.abs() > ec::time::Tick::MAX.0 as f64 {
            return Err(bad(CMD, "Nested composition time overflow"));
        }
        at = l.layer_time(at);
        comp = item;
    }
    project.comp(comp).ok_or_else(|| bad(CMD, "Missing nested composition"))?;
    Ok((comp.0, Tick(at.0)))
}
/// Projection diagnostics use the renderer's active camera and evaluated layer transforms.
pub fn projection(session: &ec::Session, comp: u64, time: Tick) -> Value {
    let id = ec::project::ItemId(comp);
    let Some(comp) = session.project.comp(id) else { return Value::Null };
    let ctx = ec::render::EvalCtx {
        project: &session.project,
        comp_id: id,
        comp,
        time: ec::time::Tick(time.0),
        expr: Some(crate::podcast_graphics::EXPR),
        footage: None,
    };
    let (camera, eye, zoom) = ctx.camera();
    let mut layers = serde_json::Map::new();
    for layer in &comp.layers {
        let (matrix, depth) = ctx.layer_to_comp(layer);
        let (w, h) = ec::render::source_size(&session.project, layer);
        let b = ec::render::content_bounds(&ctx, layer).map(|b| json!(b)).unwrap_or(json!([0, 0, w, h]));
        let corners = [
            [b[0].as_f64().unwrap_or(0.0), b[1].as_f64().unwrap_or(0.0)],
            [b[2].as_f64().unwrap_or(w as f64), b[1].as_f64().unwrap_or(0.0)],
            [b[2].as_f64().unwrap_or(w as f64), b[3].as_f64().unwrap_or(h as f64)],
            [b[0].as_f64().unwrap_or(0.0), b[3].as_f64().unwrap_or(h as f64)],
        ]
        .map(|p| {
            let q = matrix.apply(ec::geom::vec2(p[0], p[1]));
            [q.x, q.y]
        });
        layers.insert(layer.id.0.to_string(),json!({"matrix":matrix.0,"worldMatrix":ctx.world_matrix(layer).0,"corners":corners,"depth":depth,"coordinateSpace":"composition pixels","boundsKind":"native painted content bounds before layer effects"}));
    }
    json!({"camera":{"eye":[eye.x,eye.y,eye.z],"zoom":zoom,"matrix":camera.0,"coordinateSpace":"composition"},"layers":layers})
}
/// a motion engine composition (`{path? project file | project? object, comp: root id, name?, time? ticks}`)
/// placed as a motion graphic at the playhead. Not a command (no caller but tests and fixtures).
pub fn import_composition(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("path").is_some() == p.get("project").is_some() {
        return Err(bad(CMD, "provide either path or project"));
    }
    let (raw, base) = if let Some(path) = p.get("path") {
        let path = path.as_str().ok_or_else(|| bad(CMD, "path must be text"))?;
        if s.services.file_size(path).map_err(|e| bad(CMD, e.to_string()))? > MAX_COMPOSITION_BYTES {
            return Err(bad(CMD, "composition exceeds 64 MB"));
        }
        let bytes = s.services.read_range(path, 0, MAX_COMPOSITION_BYTES as usize + 1).map_err(|e| bad(CMD, e.to_string()))?;
        (String::from_utf8(bytes).map_err(|e| bad(CMD, e.to_string()))?, Some(Path::new(path).parent().unwrap_or(Path::new(".")).to_path_buf()))
    } else {
        (serde_json::to_string(&p["project"]).map_err(|e| bad(CMD, e.to_string()))?, None)
    };
    let comp = p["comp"].as_u64().ok_or_else(|| bad(CMD, "comp must be the root composition id"))?;
    let mut project = decode(&raw, comp)?;
    for item in project.items.values_mut() {
        if let ec::project::ItemKind::Footage(f) = &mut item.kind
            && f.kind != ec::project::FootageKind::Data
            && !Path::new(&f.path).is_absolute()
        {
            let base = base.as_ref().ok_or_else(|| bad(CMD, "inline compositions need absolute footage paths"))?;
            f.path = base.join(&f.path).to_string_lossy().into_owned();
        }
    }
    let graphic = PodcastGraphic { project: project.to_file_json().map_err(|e| bad(CMD, e.to_string()))?.into(), comp, title: 0, subtitle: 0 };
    let name = p.get("name").and_then(Value::as_str).unwrap_or("Motion composition");
    if name.len() > 240 {
        return Err(bad(CMD, "name is too long"));
    }
    let time = match p.get("time") {
        None => s.playhead(),
        Some(v) => Tick(v.as_i64().ok_or_else(|| bad(CMD, "time must be ticks"))?),
    };
    place(s, graphic, name, time)
}
/// "Send to Assembly Pro": an motion graphics composition dump (`assembly-ae-dump-v1`, written by
/// apps/editor/scripts/ae-export/send-to-assembly.jsx) is rebuilt as editable native layers in a
/// scratch the motion engine session (the motion engine's the reference motion graphics app object model, no file or network access), then
/// placed like any imported motion composition. The response carries the import report: what
/// was rebuilt and everything that was not (`aeImport.skipped`), never dropped silently.
fn import_ae(s: &mut Session, p: &Value) -> Result<Value> {
    const AE: &str = "podcast.graphic.importAE";
    if p.get("path").is_some() == p.get("dump").is_some() {
        return Err(bad(AE, "provide either path or dump"));
    }
    let raw = if let Some(path) = p.get("path") {
        let path = path.as_str().ok_or_else(|| bad(AE, "path must be text"))?;
        if s.services.file_size(path).map_err(|e| bad(AE, e.to_string()))? > assembly_motion_script::AE_DUMP_LIMIT as u64 {
            return Err(bad(AE, "composition dump exceeds 16 MB"));
        }
        let bytes = s.services.read_range(path, 0, assembly_motion_script::AE_DUMP_LIMIT + 1).map_err(|e| bad(AE, e.to_string()))?;
        String::from_utf8(bytes).map_err(|e| bad(AE, e.to_string()))?
    } else if let Some(text) = p["dump"].as_str() {
        text.to_string()
    } else {
        serde_json::to_string(&p["dump"]).map_err(|e| bad(AE, e.to_string()))?
    };
    crate::podcast_scene::register_fonts();
    let mut work = ec::Session::new();
    work.expr = Some(Arc::new(assembly_motion_expr::Expressions));
    work.expr_check = Some(assembly_motion_expr::check_syntax);
    let report = assembly_motion_script::import_ae_dump(&mut work, &raw).map_err(|e| bad(AE, e))?;
    let comp = report["comp"].as_u64().ok_or_else(|| bad(AE, "the dump produced no composition"))?;
    let name = work.project.item(ec::project::ItemId(comp)).map(|i| i.name.clone()).unwrap_or_else(|| "Imported composition".into());
    let project = serde_json::from_str::<Value>(&work.project.to_file_json().map_err(|e| bad(AE, e.to_string()))?).map_err(|e| bad(AE, e.to_string()))?;
    let mut params = json!({"project": project, "comp": comp, "name": p.get("name").and_then(Value::as_str).unwrap_or(&name)});
    if let Some(t) = p.get("time") {
        params["time"] = t.clone();
    }
    let mut out = import_composition(s, &params)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("aeImport".into(), report);
    } else {
        out = json!({"result": out, "aeImport": report});
    }
    Ok(out)
}
/// A Lottie document (`.json` or `.lottie`) becomes an editable native motion composition
/// through the motion engine's Lottie importer (public Lottie format). Read from `path`, its embedded
/// images are saved in `<name> assets/` next to it (an inline document keeps none); anything the
/// importer cannot map is returned in `lottieWarnings`.
fn import_lottie(s: &mut Session, p: &Value) -> Result<Value> {
    const LOT: &str = "podcast.graphic.importLottie";
    if p.get("path").is_some() == p.get("lottie").is_some() {
        return Err(bad(LOT, "provide either path or lottie"));
    }
    let bytes = if let Some(path) = p.get("path") {
        let path = path.as_str().ok_or_else(|| bad(LOT, "path must be text"))?;
        if s.services.file_size(path).map_err(|e| bad(LOT, e.to_string()))? > 16_000_000 {
            return Err(bad(LOT, "Lottie document exceeds 16 MB"));
        }
        s.services.read_range(path, 0, 16_000_001).map_err(|e| bad(LOT, e.to_string()))?
    } else if let Some(text) = p["lottie"].as_str() {
        text.as_bytes().to_vec()
    } else {
        serde_json::to_vec(&p["lottie"]).map_err(|e| bad(LOT, e.to_string()))?
    };
    if bytes.len() > 16_000_000 {
        return Err(bad(LOT, "Lottie document exceeds 16 MB"));
    }
    let (project, comp, warnings) = crate::graphic_import::lottie(s, &bytes, p.get("path").and_then(Value::as_str)).map_err(|e| bad(LOT, e))?;
    let name = project.item(comp).map(|i| i.name.clone()).unwrap_or_else(|| "Lottie animation".into());
    let project = serde_json::from_str::<Value>(&project.to_file_json().map_err(|e| bad(LOT, e.to_string()))?).map_err(|e| bad(LOT, e.to_string()))?;
    let mut params = json!({"project": project, "comp": comp.0, "name": p.get("name").and_then(Value::as_str).unwrap_or(&name)});
    if let Some(t) = p.get("time") {
        params["time"] = t.clone();
    }
    let mut out = import_composition(s, &params)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("lottieWarnings".into(), json!(warnings));
    }
    Ok(out)
}
// Clipboard payloads are transient native keys, never a second saved animation model.
const KEY_CLIPBOARD_LIMIT: usize = 4 * 1024 * 1024;
struct ClipboardSize(usize);
impl std::io::Write for ClipboardSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .filter(|size| *size <= KEY_CLIPBOARD_LIMIT)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "key clipboard exceeds 4 MiB"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn key_clipboard(value: &Value) -> Result<Vec<ec::KeyClip>> {
    let groups = value.as_array().filter(|g| !g.is_empty() && g.len() <= 128).ok_or_else(|| bad(CMD, "Key clipboard requires 1–128 property groups"))?;
    let count = groups
        .iter()
        .try_fold(0usize, |total, g| g["keys"].as_array().filter(|k| !k.is_empty()).and_then(|k| total.checked_add(k.len())))
        .filter(|count| *count <= 4096)
        .ok_or_else(|| bad(CMD, "Key clipboard requires 1–4096 keys"))?;
    let _ = count;
    serde_json::to_writer(ClipboardSize(0), value).map_err(|error| bad(CMD, error.to_string()))?;
    let clipboard: Vec<ec::KeyClip> = serde_json::from_value(value.clone()).map_err(|error| bad(CMD, error.to_string()))?;
    let mut identities = std::collections::HashSet::new();
    let mut earliest = None;
    for group in &clipboard {
        let sample = group.keys.first().ok_or_else(|| bad(CMD, "Empty clipboard group"))?;
        let kind = sample.value.kind_name();
        let dims = sample.value.components().len();
        // Mask / shape paths travel too (pasted as paths, masks or motion paths): bounded and finite.
        let bad_path = |v: &ec::keyframe::Value| match v {
            ec::keyframe::Value::Path(p) => {
                p.vertices.len() > 4096
                    || p.in_tangents.len() != p.vertices.len()
                    || p.out_tangents.len() != p.vertices.len()
                    || p.vertices.iter().chain(&p.in_tangents).chain(&p.out_tangents).flatten().any(|c| !c.is_finite())
            }
            _ => false,
        };
        let is_path = matches!(sample.value, ec::keyframe::Value::Path(_));
        let mut key_times = std::collections::HashSet::new();
        if group.path.is_empty()
            || group.path.len() > 4096
            || (dims == 0 && !is_path)
            || dims > 4
            || !identities.insert((group.layer, group.path.clone()))
            || group.keys.iter().any(|key| {
                !key_times.insert(key.time.0)
                    || key.time.0 < 0
                    || key.time.0 > ec::time::Tick::MAX.0
                    || key.value.kind_name() != kind
                    || key.value.components().len() != dims
                    || key.value.components().iter().any(|v| !v.is_finite())
                    || bad_path(&key.value)
                    || key.in_ease.len() > 4
                    || key.out_ease.len() > 4
                    || key.in_ease.iter().chain(&key.out_ease).any(|e| !e.speed.is_finite() || !e.influence.is_finite() || !(0.0..=1.0).contains(&e.influence))
                    || key.spatial_in.iter().chain(&key.spatial_out).any(|v| !v.is_finite())
            })
        {
            return Err(bad(CMD, "Invalid or incompatible native key clipboard"));
        }
        for key in &group.keys {
            earliest = Some(earliest.map_or(key.time.0, |t: i64| t.min(key.time.0)));
        }
    }
    if earliest != Some(0) {
        return Err(bad(CMD, "Key clipboard must start at relative zero"));
    }
    Ok(clipboard)
}
/// Every group maps explicitly: a single target layer uses the copied semantic paths;
/// several source layers require an explicit per-source mapping, never best-effort skips.
fn validate_paste(work: &ec::Session, params: &Value) -> Result<()> {
    let comp = work.active_comp().ok_or_else(|| bad(CMD, "Missing composition"))?;
    let layers = params["layers"]
        .as_array()
        .filter(|v| v.len() == 1)
        .ok_or_else(|| bad(CMD, "Paste requires one explicit target layer; multi-layer bundles need per-source mapping"))?;
    let layer = layers.first().and_then(|v| layer_ref(comp, v)).and_then(|id| comp.layer(id)).ok_or_else(|| bad(CMD, "Missing paste layer"))?;
    let time = params["timeTicks"]
        .as_i64()
        .filter(|t| (0..=ec::time::Tick::MAX.0).contains(t))
        .ok_or_else(|| bad(CMD, "Paste requires valid integer source timeTicks"))?;
    if layer.switches.locked || !layer.stretch.is_finite() || layer.stretch == 0.0 {
        return Err(bad(CMD, "Unlock paste layer and use valid stretch"));
    }
    let sources: std::collections::HashSet<_> = work.state.key_clipboard.iter().map(|g| g.layer).collect();
    if sources.len() != 1 {
        return Err(bad(CMD, "Multi-layer key bundles require explicit compatible source-layer mapping; copy one layer's properties"));
    }
    for group in &work.state.key_clipboard {
        let path = if work.state.key_clipboard.len() == 1 { params["path"].as_str().unwrap_or(&group.path) } else { &group.path };
        let property = layer
            .props
            .resolve_prop(path)
            .ok()
            .filter(|p| !p.static_only)
            .ok_or_else(|| bad(CMD, format!("Missing compatible target property {path}; nothing pasted")))?;
        // A copied path pasted into Position (or another spatial property) becomes its motion path.
        let motion = work.state.key_clipboard.len() == 1
            && property.spatial
            && matches!(property.value, ec::keyframe::Value::Vec2(_) | ec::keyframe::Value::Vec3(_))
            && group.keys.first().is_some_and(|k| matches!(k.value, ec::keyframe::Value::Path(_)));
        if motion {
            let dur = params.get("duration").map_or(Some(2.0), Value::as_f64).filter(|d| d.is_finite() && *d > 0.0 && *d <= 3600.0);
            let end = dur.and_then(|d| time.checked_add(ec::time::Tick::from_seconds_f64(d).0)).filter(|t| *t <= ec::time::Tick::MAX.0);
            end.ok_or_else(|| bad(CMD, "Motion path duration must be 0-3600 seconds"))?;
            continue;
        }
        for key in &group.keys {
            if key.value.kind_name() != property.value.kind_name() || key.value.components().len() != property.value.components().len() {
                return Err(bad(CMD, format!("Incompatible target property {path}; nothing pasted")));
            }
            let at = time.checked_add(key.time.0).filter(|t| *t <= ec::time::Tick::MAX.0).ok_or_else(|| bad(CMD, "Paste time overflow"))?;
            let local = at.checked_sub(layer.start_time.0).ok_or_else(|| bad(CMD, "Paste layer time overflow"))?;
            let scaled = local as f64 * 100.0 / layer.stretch;
            if !scaled.is_finite() || scaled.abs() >= ec::time::Tick::MAX.0 as f64 {
                return Err(bad(CMD, "Paste layer time out of range"));
            }
        }
    }
    Ok(())
}
/// Tracker commands name their tracked layer explicitly (so the lock check below covers it),
/// analyse synchronously over a bounded span and never write into a locked target layer.
fn validate_track(work: &ec::Session, id: &str, params: &Value) -> Result<()> {
    let comp = work.active_comp().ok_or_else(|| bad(CMD, "Missing active composition"))?;
    let layer = params
        .get("layer")
        .and_then(|v| layer_ref(comp, v))
        .and_then(|l| comp.layer(l))
        .ok_or_else(|| bad(CMD, format!("{id} needs an explicit tracked layer")))?;
    let unlocked = |target: ec::project::LayerId| comp.layer(target).is_some_and(|l| !l.switches.locked);
    if let Some(target) = params.get("target").filter(|v| !v.is_null())
        && !layer_ref(comp, target).is_some_and(unlocked)
    {
        return Err(bad(CMD, "Track target must be an unlocked layer of this composition"));
    }
    if id == "track.apply" && layer.trackers().any(|(_, st)| st.target.is_some_and(|t| !unlocked(t))) {
        return Err(bad(CMD, "Unlock the track target layer before applying"));
    }
    if id == "track.analyze" {
        if params["wait"] != true {
            return Err(bad(CMD, "Embedded track analysis must block: pass wait: true"));
        }
        let fps = comp.frame_rate.num as f64 / comp.frame_rate.den as f64;
        let start = params["start"].as_f64().unwrap_or(layer.in_point.seconds().max(0.0));
        let end = params["end"].as_f64().unwrap_or(layer.out_point.seconds().min(comp.duration.seconds()));
        if (end - start) * fps > TRACK_FRAME_LIMIT {
            return Err(bad(CMD, "Embedded track analysis is limited to 1,800 frames; pass start and end"));
        }
    }
    Ok(())
}
pub(crate) fn command(s: &mut Session, p: &Value) -> Result<Value> {
    let item = crate::podcast_graphics::target(s, p)?;
    let mut graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad(CMD, "missing graphic"))?;
    crate::podcast_scene::check_revision(&graphic, p)?;
    let mut work = crate::podcast_graphics::load(&graphic)?;
    let root = ec::project::ItemId(graphic.comp);
    let original = work.project.comp(root).ok_or_else(|| bad(CMD, "missing root"))?.clone();
    if let Some(path) = p.get("compPath") {
        let path: Vec<u64> = serde_json::from_value(path.clone()).map_err(|_| bad(CMD, "compPath must contain nested layer ids"))?;
        let (id, _) = resolve_path(&work.project, graphic.comp, &path, Tick::ZERO)?;
        let mut ancestor = ec::project::ItemId(graphic.comp);
        for layer_id in &path {
            let l = work.project.comp(ancestor).and_then(|c| c.layer(ec::project::LayerId(*layer_id))).ok_or_else(|| bad(CMD, "Missing nested ancestor"))?;
            if l.switches.locked {
                return Err(bad(CMD, "Unlock the parent composition layer before editing its children"));
            }
            if let ec::project::LayerSource::Comp { item } = l.source {
                ancestor = item;
            }
        }
        if p.get("comp").is_some_and(|v| v.as_u64() != Some(id)) {
            return Err(bad(CMD, "Composition does not match its nested path"));
        }
        work.open_comp(ec::project::ItemId(id));
    } else if let Some(id) = p.get("comp") {
        let id = id.as_u64().ok_or_else(|| bad(CMD, "comp must be an id"))?;
        if id != graphic.comp {
            return Err(bad(CMD, "Nested editing requires an explicit root-to-child compPath"));
        }
        work.open_comp(ec::project::ItemId(id));
    }
    if let Some(value) = p.get("timeTicks") {
        let duration = work.active_comp().ok_or_else(|| bad(CMD, "Missing active composition"))?.duration.0;
        let time = value.as_i64().filter(|t| *t >= 0 && *t <= duration).ok_or_else(|| bad(CMD, "timeTicks must be inside the active composition"))?;
        work.set_time(ec::time::Tick(time));
    }
    let ops = p["commands"].as_array().filter(|v| !v.is_empty() && v.len() <= 128).ok_or_else(|| bad(CMD, "commands must contain 1–128 operations"))?;
    if let Some(value) = p.get("keyClipboard") {
        if ops.len() != 1 || ops.first().is_none_or(|operation| operation["id"] != "keys.paste") {
            return Err(bad(CMD, "keyClipboard is accepted only for a single native paste"));
        }
        work.state.key_clipboard = key_clipboard(value)?;
    }
    if let Some(value) = p.get("layerClipboard") {
        if p.get("keyClipboard").is_some() || ops.len() != 1 || ops.first().is_none_or(|operation| operation["id"] != "edit.paste") {
            return Err(bad(CMD, "layerClipboard is accepted only for a single native layer paste"));
        }
        layer_clipboard::prepare(&mut work, value)?;
    }
    let mut copied_layers = None;
    let mut copied = false;
    let mut results = vec![];
    for op in ops {
        let id = op["id"].as_str().ok_or_else(|| bad(CMD, "operation needs an id"))?;
        if !ALLOWED.contains(&id) && !motion_reach::MOTION_REACH.contains(&id) {
            return Err(bad(CMD, format!("{id} is not an embedded composition command")));
        }
        // Program pen and shape tools send drawn paths; cap their size like any hostile input.
        if op["params"]["vertices"].as_array().is_some_and(|v| v.len() > 4096) {
            return Err(bad(CMD, "paths are limited to 4096 vertices"));
        }
        for key in ["size", "position", "box", "fill", "stroke"] {
            if op["params"].get(key).and_then(Value::as_array).is_some_and(|a| a.is_empty()) {
                return Err(bad(CMD, format!("{key} cannot be an empty array")));
            }
        }
        let mut params = op.get("params").cloned().unwrap_or(json!({}));
        if id == "comp.new" {
            if params.get("asLayer").is_some_and(|v| v != &json!(true)) || params.get("open").is_some() {
                return Err(bad(CMD, "comp.new inside a graphic always nests the composition as a layer (asLayer); open is not accepted"));
            }
            params["asLayer"] = json!(true);
        }
        if params.get("layers").is_some_and(|value| !value.is_array()) {
            return Err(bad(CMD, "layers must be an array of composition layer references"));
        }
        // The reference motion graphics app's Align panel: locked layers stay where they are (the rest of the selection moves).
        if matches!(id, "layer.align" | "layer.distribute") {
            let comp = work.project.comp(work.state.active_comp.unwrap_or(root)).ok_or_else(|| bad(CMD, "missing composition"))?;
            let named = |v: &Value| layer_refs(comp, v).ok_or_else(|| bad(CMD, format!("Unknown composition layer {v}")));
            let refs: Vec<ec::project::LayerId> = match (params.get("layers"), params.get("layer")) {
                (Some(list), _) => list.as_array().into_iter().flatten().map(named).collect::<Result<Vec<_>>>()?.concat(),
                (None, Some(one)) => named(one)?,
                (None, None) => work.state.selected_layers.to_vec(),
            };
            let free: Vec<u64> = refs.into_iter().filter(|id| comp.layer(*id).is_some_and(|l| !l.switches.locked)).map(|id| id.0).collect();
            if let Some(o) = params.as_object_mut() {
                o.remove("layer");
            }
            params["layers"] = json!(free);
        }
        if id == "keys.paste" {
            validate_paste(&work, &params)?;
        }
        copied |= id == "keys.copy";
        if id == "edit.copy" {
            copied_layers = Some(layer_clipboard::copy(&work, &params)?);
        }
        if id == "edit.paste" && p.get("layerClipboard").is_none() {
            return Err(bad(CMD, "Layer paste requires an explicit layerClipboard bundle"));
        }
        let active = work.state.active_comp.unwrap_or(root);
        if let Some(target_comp) = params.get("comp") {
            let same = target_comp.as_u64() == Some(active.0)
                || target_comp.as_str().is_some_and(|name| work.project.item(active).is_some_and(|item| item.name == name));
            if !same {
                return Err(bad(CMD, "Pass the composition on the outer graphic command"));
            }
        }
        // Embedded graphics never touch files: presets travel inline (`preset` in, `preset` out).
        if id.starts_with("anim.") && params.get("path").is_some() {
            return Err(bad(CMD, "Animation presets are passed inline; the app reads and writes preset files"));
        }
        if id == "layer.create" && !matches!(params["op"].as_str(), Some("shapesFromText" | "masksFromText")) {
            return Err(bad(CMD, "layer.create in a graphic takes op shapesFromText or masksFromText"));
        }
        if id == "layer.setSwitch" && params["switch"] == "audio" {
            return Err(bad(CMD, "Embedded graphics have no audio stream"));
        }
        if id.starts_with("track.") {
            validate_track(&work, id, &params)?;
        }
        // Camera tools move the active camera when no `layer` is named; name it so the lock check below covers it.
        if matches!(id, "camera.orbit" | "camera.pan" | "camera.dolly") && params.get("layer").is_none() {
            let comp = work.project.comp(active).ok_or_else(|| bad(CMD, "missing composition"))?;
            let at = work.state.times.get(&active).copied().unwrap_or(ec::time::Tick::ZERO);
            let camera =
                comp.active_camera(at).ok_or_else(|| bad(CMD, format!("{id}: this graphic has no camera at this time (add one with layer.newCamera)")))?;
            params["layer"] = json!(camera.id.0);
        }
        let selects_only = matches!(id, "layer.select" | "prop.select" | "keys.select" | "keys.selectEqual" | "keys.selectPrevious" | "keys.selectFollowing");
        let creates_layer = id.starts_with("layer.new") || matches!(id, "layer.addItem" | "edit.paste" | "comp.new" | "layer.pasteSvg");
        if !matches!(id, "comp.setSwitch" | "comp.settings" | "comp.workArea" | "edit.copy") && !selects_only && !creates_layer {
            let comp = work.project.comp(active).ok_or_else(|| bad(CMD, "missing composition"))?;
            // The focus commands change only the `camera` (the focus `layer` is read); light.controlWithCamera changes
            // only the lights (the `camera` is read). Lock-check the changed side, and make it named so the engine
            // never falls back to a selected (possibly locked) layer.
            let focus = matches!(id, "camera.setFocusToLayer" | "camera.linkFocusToLayer" | "camera.linkFocusToPoi");
            let (one, many) = if focus { ("camera", "") } else { ("layer", "layers") };
            let explicit = params.get(one).is_some() || params.get(many).is_some();
            if (focus || id == "light.controlWithCamera") && !explicit {
                return Err(bad(CMD, format!("{id} in a graphic needs the {} it changes named", if focus { "`camera`" } else { "lights (`layers`)" })));
            }
            let refs = params.get(one).into_iter().chain(params[many].as_array().into_iter().flatten());
            let mut targets = refs
                .map(|value| layer_refs(comp, value).ok_or_else(|| bad(CMD, format!("Unknown composition layer {value}"))))
                .collect::<Result<Vec<_>>>()?
                .concat();
            if !explicit {
                targets.extend(work.state.selected_layers.iter().copied());
                targets.extend(work.state.selected_props.iter().map(|(layer, _)| *layer));
                targets.extend(work.state.selected_keys.iter().map(|key| key.layer));
            }
            if id == "layer.setTrackMatte" && !params["matte"].is_null() {
                let matte = layer_ref(comp, &params["matte"]).ok_or_else(|| bad(CMD, "Unknown track matte layer"))?;
                if comp.layer(matte).is_some_and(|layer| layer.switches.locked) {
                    return Err(bad(CMD, "Unlock the matte layer before assigning it"));
                }
            }
            for target in targets {
                if let Some(layer) = comp.layer(target) {
                    let unlock = id == "layer.setSwitch" && matches!(params["switch"].as_str(), Some("lock" | "locked"));
                    if layer.switches.locked && !unlock {
                        return Err(bad(CMD, "Unlock the composition layer before editing it"));
                    }
                    let visual = layer.source.is_av();
                    let sampled = matches!(layer.source, ec::project::LayerSource::Footage { .. } | ec::project::LayerSource::Comp { .. });
                    let supported = match id {
                        "layer.setSwitch" => match params["switch"].as_str() {
                            Some("collapse") => matches!(layer.source, ec::project::LayerSource::Comp { .. }),
                            Some("frameBlend") => sampled && comp.enable_frame_blending,
                            Some("motionBlur") => visual && comp.enable_motion_blur,
                            Some("threeD" | "3d" | "3D") => visual || matches!(layer.source, ec::project::LayerSource::Null),
                            Some("video" | "eye" | "solo" | "quality" | "fx" | "effects" | "adjustment" | "preserveTransparency") => visual,
                            _ => true,
                        },
                        "layer.frameBlending" => sampled && comp.enable_frame_blending,
                        "layer.quality" | "layer.sampling" | "layer.setBlendMode" | "layer.setTrackMatte" => visual,
                        "layer.addTextAnimator" | "layer.addTextAnimatorProperty" | "layer.addTextSelector" | "layer.enablePerChar3D" | "layer.create" => {
                            matches!(layer.source, ec::project::LayerSource::Text)
                        }
                        "layer.addShapeItem" => matches!(layer.source, ec::project::LayerSource::Shape),
                        _ => true,
                    };
                    if !supported {
                        return Err(bad(CMD, format!("{id} has no effect on this composition layer or its composition master switch is off")));
                    }
                }
            }
        }
        if id == "comp.workArea" {
            let comp = work.active_comp().ok_or_else(|| bad(CMD, "Missing active composition"))?;
            if params.as_object().is_none_or(|o| o.keys().any(|k| !["set", "start", "end", "comp"].contains(&k.as_str()))) {
                return Err(bad(CMD, "Invalid composition work area parameters"));
            }
            if let Some(set) = params.get("set")
                && !matches!(set.as_str(), Some("begin" | "end"))
            {
                return Err(bad(CMD, "Work area set must be begin or end"));
            }
            for key in ["start", "end"] {
                if let Some(v) = params.get(key) {
                    v.as_f64()
                        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= comp.duration.seconds())
                        .ok_or_else(|| bad(CMD, "Work area bounds must be inside the composition"))?;
                }
            }
            if comp.duration < comp.frame_duration() {
                return Err(bad(CMD, "Work area requires at least one composition frame"));
            }
            if params.get("set").is_some() && p.get("timeTicks").is_none() {
                return Err(bad(CMD, "Work area at playhead requires explicit timeTicks"));
            }
        }
        if matches!(id, "layer.addTextAnimator" | "layer.addTextAnimatorProperty") {
            let kinds = match params.get("properties").or(params.get("property")) {
                Some(Value::Array(list)) => list.iter().map(Value::as_str).collect::<Option<Vec<_>>>(),
                Some(Value::String(kind)) => Some(vec![kind.as_str()]),
                _ => None,
            }
            .filter(|kinds| (1..=32).contains(&kinds.len()))
            .ok_or_else(|| bad(CMD, "Text animators need 1–32 property names"))?;
            let known = |k: &str| k != "-" && ec::project::build::TEXT_ANIMATOR_KINDS.iter().any(|(kind, _)| *kind == k);
            if kinds.iter().any(|k| !(known(k) || (id == "layer.addTextAnimator" && *k == "perChar3d"))) {
                return Err(bad(CMD, "Unknown text animator property"));
            }
            if params.get("name").is_some_and(|n| n.as_str().is_none_or(|n| n.is_empty() || n.len() > 240)) {
                return Err(bad(CMD, "Text animator name must be 1–240 bytes"));
            }
        }
        if id == "layer.addTextSelector" && !matches!(params["kind"].as_str(), Some("range" | "wiggly" | "expression")) {
            return Err(bad(CMD, "Text selector kind must be range, wiggly or expression"));
        }
        if id == "layer.transform" && !matches!(params["op"].as_str(), Some("reset" | "center" | "fit" | "fitWidth" | "fitHeight" | "flipH" | "flipV")) {
            return Err(bad(CMD, "Unsupported layer transform operation"));
        }
        if id == "comp.settings" {
            let allowed = ["shutterAngle", "shutterPhase", "motionBlurSamples", "adaptiveSampleLimit"];
            if params.as_object().is_none_or(|o| o.keys().any(|k| !allowed.contains(&k.as_str()))) {
                return Err(bad(CMD, "Embedded settings expose shutter and sampling only"));
            }
            for (key, lo, hi) in
                [("shutterAngle", 0.0, 720.0), ("shutterPhase", -360.0, 360.0), ("motionBlurSamples", 2.0, 64.0), ("adaptiveSampleLimit", 16.0, 128.0)]
            {
                if let Some(v) = params.get(key) {
                    let n = v.as_f64().filter(|n| n.is_finite() && *n >= lo && *n <= hi).ok_or_else(|| bad(CMD, format!("Invalid {key}")))?;
                    if (key.contains("Samples") || key == "adaptiveSampleLimit") && n.fract() != 0.0 {
                        return Err(bad(CMD, "Sample counts must be integers"));
                    }
                }
            }
        }
        let result = match id {
            "motion.reparent" | "motion.commonPivot" | "motion.fitMatte" | "motion.trim" | "motion.alignGlyphs" => {
                motion_tools::execute(&mut work, id, &params)?
            }
            "layer.setLabel" => {
                let layer = work
                    .project
                    .comp(active)
                    .and_then(|comp| layer_ref(comp, &params["layer"]))
                    .ok_or_else(|| bad(CMD, "layer.setLabel needs a valid layer reference"))?;
                let label = match params.get("label") {
                    Some(Value::String(name)) => ec::color::Label::from_name(name),
                    Some(Value::Number(n)) => n.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| ec::color::Label::ALL.get(i).copied()),
                    _ => None,
                }
                .ok_or_else(|| bad(CMD, "layer.setLabel needs a valid native label name or index 0–16"))?;
                Arc::make_mut(&mut work.project).comp_mut(active).and_then(|c| c.layer_mut(layer)).ok_or_else(|| bad(CMD, "missing label target"))?.label =
                    label;
                json!({"layer":layer.0,"label":label.name()})
            }
            _ => work.execute_checked(id, params).map_err(|e| bad(CMD, e.to_string()))?,
        };
        if id == "comp.workArea" {
            let comp = work.active_comp().ok_or_else(|| bad(CMD, "Missing active composition"))?;
            if comp.work_area.0 < ec::time::Tick::ZERO
                || comp.work_area.1 > comp.duration
                || comp.work_area.1.0.checked_sub(comp.work_area.0.0).is_none_or(|span| span < comp.frame_duration().0)
            {
                return Err(bad(CMD, "Work area must retain at least one composition frame"));
            }
        }
        results.push(result);
    }
    let c = work.project.comp(root).ok_or_else(|| bad(CMD, "cannot delete root composition"))?;
    if (c.width, c.height, c.duration, c.frame_rate) != (original.width, original.height, original.duration, original.frame_rate) {
        return Err(bad(
            CMD,
            format!(
                "keep the root canvas and duration fixed while editing timeline graphics: this graphic is {}x{}, {} s (its length follows the timeline clip: change it with timeline.trim)",
                original.width,
                original.height,
                original.duration.0 as f64 / ec::time::TICKS_PER_SECOND as f64
            ),
        ));
    }
    let copied_clipboard = if copied {
        let value = serde_json::to_value(&work.state.key_clipboard).map_err(|error| bad(CMD, error.to_string()))?;
        let _ = key_clipboard(&value)?;
        Some(value)
    } else {
        None
    };
    if ops.iter().any(|op| op["id"] != "edit.copy") {
        crate::podcast_graphics::save(&mut graphic, &work)?;
        Footage::new(&work.project, &s.media, s.services.as_ref())?;
        if s.project.podcast_graphics.get(&item) != Some(&graphic) {
            let store = |project: &mut assembly_project::Project, _: &mut crate::EditorState| {
                project.podcast_graphics.insert(item, graphic);
                Ok(())
            };
            // `mergeKey`: consecutive edits with the same key are one Undo (a typing session).
            match p.get("mergeKey").and_then(Value::as_str) {
                Some(key) => s.edit_merged("Edit motion composition", key, store)?,
                None => s.edit("Edit motion composition", store)?,
            }
        }
    }
    let selected_keys = work
        .state
        .selected_keys
        .iter()
        .filter_map(|key| {
            let layer = work.active_comp()?.layer(key.layer)?;
            let path = layer.props.path_of(key.prop)?;
            Some(json!({"layer":key.layer.0,"path":path,"timeTicks":key.time.0}))
        })
        .collect::<Vec<_>>();
    // `compact`: what the operations returned, without the selection echo the panels read.
    let compact = crate::commands::compact_p(CMD, p)?;
    let mut response = if compact { json!({"item":item.0,"results":results}) } else { json!({"item":item.0,"results":results,"selectedKeys":selected_keys}) };
    if let Some(value) = copied_clipboard {
        response["keyClipboard"] = value;
    }
    if let Some(value) = copied_layers {
        response["layerClipboard"] = value;
    }
    if !compact {
        response["selectedLayers"] = json!(work.state.selected_layers.iter().map(|id| id.0).collect::<Vec<_>>());
    }
    Ok(response)
}
/// The reference motion graphics app: footage dragged from the Project panel into a composition becomes a footage layer at the
/// top of it (composition start, the reference motion graphics app's default). Picture and video files only; their sound stays on
/// the sequence. `compPath` targets a stepped-into precomp. One Undo.
// ponytail: no lock check on the precomp ancestors (the drop only targets the open level).
fn add_footage(s: &mut Session, p: &Value) -> Result<Value> {
    const ADD: &str = "podcast.graphic.addFootage";
    let media = p["media"].as_u64().map(assembly_project::ItemId).ok_or_else(|| bad(ADD, "media must be a Project item id"))?;
    let (name, path) = match s.project.item(media).map(|i| (&i.name, &i.kind)) {
        Some((name, ItemKind::Media(MediaClip { media: MediaRef::File { path }, .. }))) => (name.clone(), path.clone()),
        _ => return Err(bad(ADD, "Only picture and video files can go inside a graphic")),
    };
    let info = s.media.open_file(&path, s.services.as_ref()).map_err(|e| bad(ADD, format!("{path}: {e}")))?.info().clone();
    let video = info.video.as_ref().filter(|v| v.width > 0 && v.height > 0).ok_or_else(|| bad(ADD, "The file has no pictures; put sound on the sequence"))?;
    let footage = ec::project::Footage {
        path,
        kind: if info.kind == assembly_media::MediaKind::Still { ec::project::FootageKind::Still } else { ec::project::FootageKind::Video },
        width: video.width,
        height: video.height,
        has_video: true,
        frame_rate: ec::time::FrameRate::new(video.frame_rate.num, video.frame_rate.den),
        duration: ec::time::Tick(info.duration.0),
        ..Default::default()
    };
    let item = crate::podcast_graphics::target(s, p)?;
    let mut graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad(ADD, "missing graphic"))?;
    let mut work = crate::podcast_graphics::load(&graphic)?;
    let path: Vec<u64> = match p.get("compPath") {
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| bad(ADD, "compPath must contain nested layer ids"))?,
        None => Vec::new(),
    };
    let (comp, _) = resolve_path(&work.project, graphic.comp, &path, Tick::ZERO)?;
    let footage_item = Arc::make_mut(&mut work.project).add_item(&name, ec::color::Label::None, None, ec::project::ItemKind::Footage(footage));
    work.open_comp(ec::project::ItemId(comp));
    let result = work.execute_checked("layer.addItem", json!({"item":footage_item.0,"time":0})).map_err(|e| bad(ADD, e.to_string()))?;
    crate::podcast_graphics::save(&mut graphic, &work)?;
    Footage::new(&work.project, &s.media, s.services.as_ref())?;
    s.edit("Add footage to graphic", |project, _| {
        project.podcast_graphics.insert(item, graphic);
        Ok(())
    })?;
    Ok(json!({"item":item.0,"layer":result["layer"]}))
}
pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "podcast.graphic.addFootage",
            label: "Add Footage to Graphic",
            menu: &[],
            shortcut: None,
            params: "{item? selected graphic, media: Project item id (picture or video file), compPath? root-to-child layer ids} new footage layer at the top of the composition",
            enabled: has_seq,
            run: add_footage,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.importLottie",
            label: "Import Lottie Animation…",
            menu: &["File"],
            shortcut: None,
            params: "{path? .json/.lottie file | lottie? document object or text, name?, time? ticks} editable native layers; returns lottieWarnings",
            enabled: has_seq,
            run: import_lottie,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.importAE",
            label: "Import Motion Graphics Composition…",
            menu: &["File"],
            shortcut: None,
            params: "{path? Send to Assembly Pro dump (.json) | dump? object or text, name?, time? ticks} rebuilds a composition exported from a motion graphics app as editable native layers; returns aeImport report",
            enabled: has_seq,
            run: import_ae,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.toSpec",
            label: "Read Graphic as Spec",
            menu: &[],
            shortcut: None,
            params: "{item? selected graphic, compPath? root-to-child layer ids} the whole composition (and its nested ones) as one compact comp spec (docs/comp-spec.md); returns item, revision, spec",
            enabled: always,
            run: comp_spec::to_spec,
            journal: false,
        },
        CommandSpec {
            id: "podcast.graphic.fromSpec",
            label: "Build Graphic from Spec",
            menu: &[],
            shortcut: None,
            params: "{spec (docs/comp-spec.md), item? graphic to change (else a new one at the playhead), compPath? same as toSpec when writing back a nested comp's spec, mode?: replace (default: the graphic becomes the spec) | merge (comps and layers by name; delete: true removes a layer), expectedRevision?, name?, time? ticks | at? seconds or \"marker:<ref>\" (+ offset? s), until? seconds or \"marker:<ref>\" (sets the root composition duration)} one undo step; layers that keep their names keep their ids; returns item (+ clip for a new graphic), changed",
            enabled: has_seq,
            run: comp_spec::from_spec,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.replay", // = podcast_replay::CMD (a literal, so the editor's catalog generator sees it)
            label: "Replay Captured Graphic",
            menu: &[],
            shortcut: None,
            params: "{capture: folder tools/capture wrote (spec.json + source.json), name?, time? ticks | start? seconds (else the playhead), windows? time windows to cut it into (else the fewest that fit), new? true = add as another clip, item? a captured graphic to swap this capture into in place (same clip, time and length; one piece only), editable? the converted spec graphics.code.capture returned (places editable layers, marked converted), not_editable? why it could not be converted (places the replay labelled \"Not editable yet\")} places an agent's captured graphic as native graphic clips (back-to-back windows when it is too big for one), each item marked with its capture folder and source (path + sha256); a replay of the same graphic (same source code) replaces the earlier one in place (its track and start, its clip edits kept; kept disabled when its layers were edited by hand); one undo step; returns items, clips, windows, source, replaced? {clips, kept, note} (with item: replaced true), editable? / not_editable? (docs/replay.md)",
            enabled: has_seq,
            run: crate::podcast_replay::replay,
            journal: true,
        },
        CommandSpec {
            id: CMD,
            label: "Edit Motion Layers",
            menu: &[],
            shortcut: None,
            params: "{item? selected graphic, expectedRevision?: inspected graphic revision, timeTicks?: integer ticks inside active composition, comp? active composition id, compPath? root-to-child layer ids, commands:[{id,params}], keyClipboard? validated native property bundle for paste, layerClipboard? portable native layers for single edit.paste, compact? true = return only item and results (no selectedKeys/selectedLayers)} (one undo step)",
            enabled: always,
            run: command,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.commands",
            label: "Motion Editing Commands",
            menu: &[],
            shortcut: None,
            params: crate::commands::CATALOG_FILTER,
            enabled: always,
            run: |_, p| {
                let mut specs = ec::command_specs()
                    .iter()
                    .filter(|c| ALLOWED.contains(&c.id) || motion_reach::MOTION_REACH.contains(&c.id))
                    .map(|c| {
                        let params = match c.id {
                            "comp.settings" => "{shutterAngle?:0..720,shutterPhase?:-360..360,motionBlurSamples?:integer 2..64,adaptiveSampleLimit?:integer 16..128} embedded graphics expose only shutter and sampling; resizing/fps/duration changes are unsupported",
                            "layer.transform" => "{op:reset|center|fit|fitWidth|fitHeight|flipH|flipV,layer?:id,layers?:[id]} embedded transform operations only; resolve explicit targets",
                            _ => c.params,
                        };
                        let restriction = match c.id {
                            "layer.setSwitch" => " Embedded graphics have no audio stream: audio switch is unsupported. Visual/source switches require compatible layer kinds and enabled composition master switches.",
                            "edit.paste" => " Requires explicit outer layerClipboard; only one edit.paste operation in the wrapper batch.",
                            "keys.paste" => " Explicit outer keyClipboard is supported only for one keys.paste operation; targets and compatible properties are validated.",
                            "anim.savePreset" | "anim.applyPreset" => " No path: savePreset returns `preset`; applyPreset takes `preset`.",
                            "track.analyze" => " Requires layer and wait: true; at most 1,800 frames per call (use start/end). Analyzes from the outer timeTicks.",
                            "track.new" | "track.setPoint" | "track.options" | "track.setType" | "track.setTarget" | "track.apply" | "track.reset" | "track.delete" => {
                                " Requires an explicit tracked layer; targets must be unlocked layers of this composition. Select the layer first (layer.select) to create a tracker."
                            }
                            "comp.workArea" => " Bounds are composition seconds; set:begin|end requires explicit outer timeTicks. Target composition belongs on the outer wrapper.",
                            "comp.trimToWorkArea" | "comp.cropToLayerBounds" => " Nested compositions only (compPath): the root keeps its canvas and duration.",
                            "comp.new" => " Always a nested composition added as a layer of the active one (asLayer forced, open not accepted); edit its contents with compPath [..., layer].",
                            _ => "",
                        };
                        json!({"id":c.id,"params":format!("{params}{restriction}"),"label":c.label})
                    })
                    .collect::<Vec<_>>();
                specs.extend(motion_tools::command_specs());
                specs.push(json!({"id":"layer.setLabel","params":"{layer:id,label: native name|0–16}","label":"Layer Label"}));
                Ok(json!(crate::commands::filter_catalog("podcast.graphic.commands", specs, p)?))
            },
            journal: false,
        },
    ]
}
#[cfg(test)]
#[path = "ae_gaps_tests.rs"]
mod ae_gaps_tests;
#[cfg(test)]
mod still_image_tests {
    use super::*;

    /// A still is converted once: every frame of every layer showing it gets the same picture (one allocation, and
    /// the same `Arc` the layer and GPU upload caches can recognise), with the per-frame conversion's pixels.
    #[test]
    fn a_still_converts_once_and_matches_the_per_frame_conversion() {
        let rgba = vec![255, 0, 0, 255, 0, 0, 255, 128];
        let source: SharedSource = Arc::new(assembly_media::still::StillSource::from_rgba("a.png", 2, 1, rgba.clone(), true, 8));
        let a = still_image(&source).unwrap();
        let b = still_image(&source).unwrap();
        assert!(Arc::ptr_eq(&a, &b), "the second frame reuses the converted still");
        assert_eq!(a.data, ec::raster::Image::from_rgba8(2, 1, &rgba).data);
        // another still with other pixels is its own picture; the same pixels in another file (another graphic's
        // copy of the raster) share one
        let other: SharedSource = Arc::new(assembly_media::still::StillSource::from_rgba("b.png", 2, 1, vec![0; 8], true, 8));
        assert!(!Arc::ptr_eq(&a, &still_image(&other).unwrap()));
        let copy: SharedSource = Arc::new(assembly_media::still::StillSource::from_rgba("c.png", 2, 1, rgba, true, 8));
        assert!(Arc::ptr_eq(&a, &still_image(&copy).unwrap()));
    }
}
