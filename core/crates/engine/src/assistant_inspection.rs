//! Bounded discovery and stable-ID reads; these never change editor selection.
use crate::{Result, Session, commands::bad};
use assembly_project::ItemId;
use serde_json::{Value, json};
const CMD: &str = "podcast.assistant.inspect";
#[path = "assistant_media_inspection.rs"]
mod media;

fn fields(p: &Value, allowed: &[&str]) -> Result<()> {
    let object = p.as_object().ok_or_else(|| bad(CMD, "parameters must be an object"))?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(bad(CMD, format!("unknown parameter: {key}")));
    }
    Ok(())
}

fn optional_id(p: &Value, key: &str) -> Result<Option<u64>> {
    p.get(key).map(|v| v.as_u64().ok_or_else(|| bad(CMD, format!("{key} must be a stable unsigned id")))).transpose()
}
fn paging(p: &Value) -> Result<(usize, usize)> {
    let offset = optional_id(p, "offset")?.unwrap_or(0);
    let limit = optional_id(p, "limit")?.unwrap_or(50);
    if offset > u32::MAX as u64 || !(1..=100).contains(&limit) {
        return Err(bad(CMD, "offset must fit u32 and limit must be 1..100"));
    }
    Ok((offset as usize, limit as usize))
}
// A single project value must not defeat paging (large text, paths or recipes).
fn bounded(value: Value, depth: usize, budget: &mut usize, truncated: &mut bool) -> Value {
    if depth > 16 || *budget == 0 {
        *truncated = true;
        return Value::Null;
    }
    *budget = budget.saturating_sub(32);
    match value {
        Value::String(s) => {
            if s.len() > 4096 || s.len() > *budget {
                *truncated = true;
                return json!({"unavailable":"text exceeds inspection value budget","bytes":s.len()});
            }
            *budget = budget.saturating_sub(s.len());
            Value::String(s)
        }
        Value::Array(a) => {
            if a.len() > 128 {
                *truncated = true;
            }
            Value::Array(a.into_iter().take(128).map(|v| bounded(v, depth + 1, budget, truncated)).collect())
        }
        Value::Object(o) => {
            if o.len() > 128 {
                *truncated = true;
            }
            Value::Object(
                o.into_iter()
                    .take(128)
                    .map(|(k, v)| {
                        (
                            if k.len() > 4096 {
                                *truncated = true;
                                k.chars().take(256).collect()
                            } else {
                                *budget = budget.saturating_sub(k.len());
                                k
                            },
                            bounded(v, depth + 1, budget, truncated),
                        )
                    })
                    .collect(),
            )
        }
        v => v,
    }
}
fn page(rows: Vec<Value>, total: usize, offset: usize, s: &Session) -> Value {
    let mut truncated = false;
    let mut budget = 128 * 1024;
    let mut entries = Vec::new();
    for row in rows {
        if budget == 0 {
            break;
        }
        let mut row_budget = 128 * 1024;
        let mut row_truncated = false;
        let value = bounded(row, 0, &mut row_budget, &mut row_truncated);
        let used = (128usize * 1024).saturating_sub(row_budget);
        // Keep each bounded row intact: a page boundary must not erase fields
        // that would be available when the row starts the next page.
        if used > budget && !entries.is_empty() {
            break;
        }
        entries.push(value);
        budget = budget.saturating_sub(used);
        truncated |= row_truncated;
    }
    let count = entries.len();
    json!({"revision":s.revision,"entries":entries,"total":total,"offset":offset,
        "nextOffset":if offset.saturating_add(count)<total {Some(offset.saturating_add(count))} else {None},
        "valuesTruncated":truncated,"limits":{"entries":100,"valueDepth":16,"arrayValues":128,"stringBytes":4096},
        "note":if truncated {"Values were bounded. Focus on a property/path and page keyframes or recipe children."}else{""}})
}

pub(super) fn catalog(s: &mut Session, p: &Value) -> Result<Value> {
    fields(p, &["query", "offset", "limit"])?;
    let (offset, limit) = paging(p)?;
    let query = match p.get("query") {
        None => "",
        Some(v) => v.as_str().filter(|q| q.len() <= 256).ok_or_else(|| bad(CMD, "query must be text up to 256 bytes"))?,
    }
    .to_lowercase();
    let mut rows: Vec<_> = crate::command_specs().iter().map(|c| {
        let allowed = super::ALLOWED.contains(&c.id);
        let schema = crate::assistant_parameters::schema(c.id);
        let disabled = (c.enabled)(s).err();
        let route = super::capabilities::route(c.id);
        let mut row = json!({"id":c.id,"label":c.label,"params":c.params,"kind":"nativeCommand","enabledNow":disabled.is_none(),"disabledReason":disabled,"availability":"Native enabled predicate; target and parameters validated at execution/preview","proposalAllowed":allowed,"assistantRoute":route,"queryAllowed":super::capabilities::QUERIES.contains(&c.id),
            "reason":if allowed {"Audited native project edit; executes through atomic assistant preview/apply."} else {route["reason"].as_str().unwrap_or("Use the original native handler; discovery does not grant permission.")},
            "parameterSchema":schema,"parameterSchemaNote":if schema.is_some() {"Typed parameter shape and native units; scope/target existence and enabled state are checked by native execution. Schema availability does not grant proposal permission."}else{"Registry provides descriptive params, not a typed JSON Schema."}});
        if c.id == "workflow.graph" {
            row["assistantProposalVariant"] = crate::assistant_graph::catalog_variant();
            row["queryPermission"] = json!("operation-subset");
            row["queryOperations"] = json!(super::capabilities::GRAPH_READ_OPS);
            row["queryParameterSchema"] = json!({"oneOf":[
                {"type":"object","additionalProperties":false,"required":["op"],"properties":{"op":{"enum":["catalog","list"]}}},
                {"type":"object","additionalProperties":false,"required":["op","graph_id"],"properties":{"op":{"const":"load"},"graph_id":{"type":"string","minLength":1,"maxLength":128,"x-maxUtf8Bytes":128}}},
                {"type":"object","additionalProperties":false,"required":["op","graph"],"properties":{"op":{"const":"validate"},"graph":{"type":"object"}}}],
                "description":"Read-only Assistant subset of workflow.graph. Request is bounded to 64 KiB; full graph/node semantics come from the native host."});
        }
        if c.id == "workflow.authored" {
            row["assistantProposalVariant"] = json!({"op":"configure","proposalAllowed":true,"exclusive":true,
                "restriction":"existing cuts.suggest settings only; preserve graph/name/skills/review",
                "paramsSchema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,
                    "required":["op","definition","run_id","expected_run_revision","expected_project_revision","binding"],
                    "properties":{"op":{"const":"configure"},"definition":{"type":"object"},"run_id":{"type":"string"},
                        "expected_run_revision":{"type":"integer","minimum":0},"expected_project_revision":{"type":"integer","minimum":0},"binding":{"type":"object"}}},
                "schemaNote":"Envelope only; definition, binding, supported setting types/ranges and preview availability are validated by the authoritative workflow host."});
        }
        row
    }).collect();
    let motion = s.execute("podcast.graphic.commands", json!({}))?;
    for c in assembly_motion_engine::command_specs() {
        let wrapped = motion.as_array().into_iter().flatten().find(|wrapped| wrapped["id"] == c.id);
        let allowed = wrapped.is_some();
        rows.push(json!({"id":c.id,"label":c.label,"params":wrapped.map(|row| row["params"].clone()).unwrap_or_else(|| json!(c.params)),"kind":"motionCommand","availability":"requires graphic target; validated by preview","via":"podcast.graphic.command",
            "proposalAllowed":allowed,"reason":if allowed {"Audited by the native graphic wrapper; pass this id inside its commands array with stable item/comp targets."}else{"Not exposed by the native graphic wrapper; unavailable to assistant proposals."},"parameterSchema":Value::Null}));
    }
    for c in motion.as_array().into_iter().flatten().filter(|c| !assembly_motion_engine::command_specs().iter().any(|spec| c["id"] == spec.id)) {
        rows.push(json!({"id":c["id"],"label":c["label"],"params":c["params"],"kind":"motionCommand","via":"podcast.graphic.command","proposalAllowed":true,"reason":"Native wrapper-specific project operation.","availability":"requires graphic target; validated by preview","parameterSchema":Value::Null}));
    }
    for e in assembly_motion_engine::effects::all() {
        rows.push(json!({"id":e.id,"label":e.name,"kind":"motionEffectDefinition","category":e.category,
            "params":e.params.iter().map(|p|json!({"id":p.id,"name":p.name,"default":p.default.to_json(),"ui":p.ui})).collect::<Vec<_>>(),
            "proposalAllowed":true,"reason":"Effect definition, not a command. Use effect.apply inside podcast.graphic.command; native UI metadata describes actual parameter types and ranges."}));
    }
    let definitions = s.execute("effects.list", json!({"detail":true}))?;
    for d in definitions.as_array().into_iter().flatten() {
        rows.push(json!({"id":d["id"],"label":d["name"],"kind":"effectDefinition","definition":d,
            "proposalAllowed":true,"reason":"Effect definition, not a command. Apply through effects.apply and effects.setParam using its native typed parameter metadata."}));
    }
    rows.retain(|v| query.is_empty() || v.to_string().to_lowercase().contains(&query));
    rows.sort_by(|a, b| (a["kind"].as_str(), a["id"].as_str()).cmp(&(b["kind"].as_str(), b["id"].as_str())));
    let total = rows.len();
    let mut result = page(rows.into_iter().skip(offset).take(limit).collect(), total, offset, s);
    result["proposalAllowedMotionCommands"] =
        json!(motion.as_array().map_or(0, |v| v.iter().filter_map(|c| c["id"].as_str()).collect::<std::collections::BTreeSet<_>>().len()));
    result["registeredMotionCommands"] = json!(assembly_motion_engine::command_specs().len());
    result["registeredNativeCommands"] = json!(crate::command_specs().len());
    result["proposalAllowedNativeCommands"] = json!(crate::command_specs().iter().filter(|c| super::ALLOWED.contains(&c.id)).count());
    Ok(result)
}

pub(super) fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("scope").and_then(Value::as_str) == Some("workflow") {
        fields(p, &["scope"])?;
        return super::workflow::inspect(s, p);
    }
    fields(p, &["scope", "sequence", "item", "comp", "layer", "path", "time", "offset", "limit"])?;
    let (offset, limit) = paging(p)?;
    let scope = p["scope"].as_str().ok_or_else(|| bad(CMD, "scope is required"))?;
    let time = p.get("time").map(|v| v.as_i64().filter(|t| *t >= 0).ok_or_else(|| bad(CMD, "time must be nonnegative native ticks"))).transpose()?;
    let item = optional_id(p, "item")?;
    let comp_id = optional_id(p, "comp")?;
    let layer_id = optional_id(p, "layer")?;
    let sequence = optional_id(p, "sequence")?.map(ItemId).or(s.state.active_sequence);
    let path = p.get("path").map(|v| v.as_str().filter(|s| s.len() <= 4096).ok_or_else(|| bad(CMD, "path must be text up to 4096 bytes"))).transpose()?;
    let mut rows = Vec::new();
    let mut total = 0usize;
    let mut push = |value: Value| {
        if total >= offset && rows.len() < limit {
            rows.push(value);
        }
        total = total.saturating_add(1);
    };
    match scope {
        "media" => {
            for row in media::rows(s, item)? {
                push(row);
            }
        }
        "project" => {
            for (id, it) in &s.project.items {
                if item.is_none_or(|v| v == id.0) {
                    push(
                        json!({"item":id.0,"name":it.name,"kind":it.type_label(),"duration":it.duration().0,"graphic":s.project.podcast_graphics.contains_key(id)}),
                    );
                }
            }
        }
        "graphics" => {
            for (id, g) in &s.project.podcast_graphics {
                if item.is_none_or(|v| v == id.0) {
                    push(json!({"item":id.0,"name":s.project.item(*id).map(|i|&i.name),"comp":g.comp}));
                }
            }
        }
        "effects" if item.is_none() => {
            let definitions = s.execute("effects.list", json!({"detail":true}))?;
            for d in definitions.as_array().into_iter().flatten() {
                push(d.clone());
            }
        }
        "timeline" | "tracks" | "clips" | "transitions" | "effects" => {
            let id = sequence.ok_or_else(|| bad(CMD, "sequence id required without an active sequence"))?;
            let q = s.project.sequence(id).ok_or_else(|| bad(CMD, "sequence not found"))?;
            if scope == "timeline" {
                push(
                    json!({"sequence":id.0,"settings":q.settings,"duration":q.duration().0,"videoTracks":q.video_tracks.len(),"audioTracks":q.audio_tracks.len(),"in":q.mark_in,"out":q.mark_out}),
                );
            }
            for (kind, tracks) in [("video", &q.video_tracks), ("audio", &q.audio_tracks)] {
                for t in tracks {
                    if scope == "tracks" {
                        push(
                            json!({"sequence":id.0,"track":t.id.0,"kind":kind,"name":t.name,"locked":t.locked,"enabled":t.enabled,"muted":t.muted,"solo":t.solo,"syncLock":t.sync_lock,"volumeDb":t.volume_db,"pan":t.pan,"units":{"volumeDb":"dB","pan":"native -100..100 (-100 left, 0 center, 100 right)"},"clips":t.items.len(),"transitions":t.transitions.len()}),
                        );
                    }
                    if scope == "clips" || scope == "effects" {
                        for c in &t.items {
                            if item.is_none_or(|i| i == c.id.0) {
                                if scope == "clips" {
                                    push(
                                        json!({"sequence":id.0,"track":t.id.0,"clip":c.id.0,"item":c.item.0,"name":c.name,"start":c.start.0,"duration":c.duration.0,"sourceIn":c.source_in.0,"speed":c.speed,"enabled":c.enabled,"link":c.link,"effects":c.effects.len(),"group":c.group,"reverse":c.reverse,"gainDb":c.gain_db,"frameHold":c.frame_hold,"timeInterpolation":c.time_interpolation,"scaleToFrame":c.scale_to_frame,"multicam":c.multicam}),
                                    );
                                } else {
                                    for (index, e) in c.effects.iter().enumerate() {
                                        push(json!({"clip":c.id.0,"index":index,"effect":e}));
                                    }
                                }
                            }
                        }
                    }
                    if scope == "transitions" {
                        for x in &t.transitions {
                            if item.is_none_or(|i| i == x.id.0) {
                                push(json!({"sequence":id.0,"track":t.id.0,"transition":x}));
                            }
                        }
                    }
                }
            }
        }
        "properties" | "keyframes" if item.is_some_and(|i| !s.project.podcast_graphics.contains_key(&ItemId(i))) => {
            let q = s.project.sequence(sequence.ok_or_else(|| bad(CMD, "sequence required"))?).ok_or_else(|| bad(CMD, "sequence not found"))?;
            let (_, clip) =
                q.find_item(assembly_project::ClipId(item.ok_or_else(|| bad(CMD, "clip id required"))?)).ok_or_else(|| bad(CMD, "clip not found"))?;
            if scope == "keyframes" && path.is_none() {
                return Err(bad(CMD, "keyframes needs path effectIndex/parameterId"));
            }
            if time.is_some_and(|t| t > q.duration().0) {
                return Err(bad(CMD, "time exceeds sequence duration"));
            }
            let mut found = path.is_none();
            for (index, e) in clip.effects.iter().enumerate() {
                for (name, param) in &e.params {
                    let parameter_path = format!("{index}/{name}");
                    if path.is_none_or(|p| p == parameter_path) {
                        found = true;
                        if scope == "properties" {
                            push(
                                json!({"clip":clip.id.0,"effect":e.effect,"index":index,"path":parameter_path,"param":name,"value":param.value,"baseValue":param.value,"valueAtTime":time.map(|t|param.value_at(clip.source_time_at(assembly_time::Tick(t)))),"evaluatedSequenceTimeTicks":time,"keyframes":param.keyframes.len()}),
                            );
                        } else {
                            for (key_index, key) in param.keyframes.iter().enumerate() {
                                push(
                                    json!({"clip":clip.id.0,"path":parameter_path,"index":key_index,"nativeKey":key,"timeUnits":"native effect parameter time ticks (mediaTime for key commands)"}),
                                );
                            }
                        }
                    }
                }
            }
            if !found {
                return Err(bad(CMD, "effect property path not found"));
            }
        }
        "compositions" | "layers" | "groups" | "properties" | "keyframes" | "recipe" => {
            let id = ItemId(item.ok_or_else(|| bad(CMD, "graphic item id is required"))?);
            let graphic = s.project.podcast_graphics.get(&id).ok_or_else(|| bad(CMD, "graphic item not found"))?;
            if scope == "recipe" {
                let mut metadata = crate::podcast_scene::metadata(graphic);
                if let Some(o) = metadata.as_object_mut() {
                    o.remove("baseline");
                }
                let value = match path {
                    None => &metadata,
                    Some(pointer) => metadata.pointer(pointer).ok_or_else(|| bad(CMD, "recipe JSON pointer not found"))?,
                };
                match value {
                    Value::Array(a) => {
                        for (index, v) in a.iter().enumerate() {
                            push(json!({"index":index,"value":v}));
                        }
                    }
                    Value::Object(o) => {
                        for (key, v) in o {
                            push(json!({"key":key,"value":v}));
                        }
                    }
                    v => push(json!({"path":path,"value":v})),
                }
            } else {
                let loaded = crate::podcast_graphics::load(graphic)?;
                if let Some(id) = comp_id
                    && loaded.project.comp(assembly_motion_engine::project::ItemId(id)).is_none()
                {
                    return Err(bad(CMD, "composition not found"));
                }
                let mut layer_found = layer_id.is_none();
                for (cid, c) in loaded.project.comps() {
                    if comp_id.is_none_or(|v| v == cid.0) {
                        if time.is_some_and(|t| t > c.duration.0) {
                            return Err(bad(CMD, "time exceeds composition duration"));
                        }
                        if scope == "compositions" {
                            push(
                                json!({"item":id.0,"comp":cid.0,"width":c.width,"height":c.height,"duration":c.duration.seconds(),"fps":c.frame_rate.as_f64(),"layers":c.layers.len(),"root":cid.0==graphic.comp,"workAreaTicks":[c.work_area.0.0,c.work_area.1.0],"markers":c.markers,"templateControls":c.essential}),
                            );
                        }
                        for l in &c.layers {
                            if layer_id.is_none_or(|v| v == l.id.0) {
                                layer_found = true;
                                if scope == "layers" {
                                    push(
                                        json!({"item":id.0,"comp":cid.0,"layer":l.id.0,"name":l.name,"kind":l.source.type_name(),"source":l.source,"parent":l.parent,"switches":l.switches,"startTicks":l.start_time.0,"stretch":l.stretch,"inTicks":l.in_point.0,"outTicks":l.out_point.0,"blendMode":l.blend_mode,"trackMatte":l.track_matte,"preserveTransparency":l.preserve_transparency,"markers":l.markers,"autoOrient":l.auto_orient,"comment":l.comment,"textMetrics":l.props.prop("text/sourceText").and_then(|p|p.value.as_text()).map(crate::podcast_scene::text_metrics)}),
                                    );
                                }
                                if scope == "groups" {
                                    // Masks, effects, layer styles, shape items and text animators: kind holds mask mode/effect id.
                                    fn groups(g: &assembly_motion_engine::project::PropGroup, prefix: &str, out: &mut Vec<(String, Value)>) {
                                        for node in &g.children {
                                            if let assembly_motion_engine::project::Node::Group(child) = node {
                                                let path = format!("{prefix}@{}", child.uid);
                                                out.push((
                                                    path.clone(),
                                                    json!({"uid":child.uid,"name":child.name,"match":child.match_id,"kind":child.kind,"enabled":child.enabled}),
                                                ));
                                                groups(child, &format!("{path}/"), out);
                                            }
                                        }
                                    }
                                    let mut found = vec![];
                                    groups(&l.props, "", &mut found);
                                    for (group_path, mut row) in found {
                                        if path.is_none_or(|v| v == group_path) {
                                            row["comp"] = json!(cid.0);
                                            row["layer"] = json!(l.id.0);
                                            row["path"] = json!(group_path);
                                            push(row);
                                        }
                                    }
                                }
                                if scope == "properties" || scope == "keyframes" {
                                    if scope == "keyframes" && (layer_id.is_none() || path.is_none()) {
                                        return Err(bad(CMD, "keyframes requires layer and path"));
                                    }
                                    let mut found = path.is_none();
                                    l.props.walk("", &mut |prop_path,prop| {if path.is_none_or(|v|v==prop_path || l.props.match_path_of(prop.uid).as_deref()==Some(v)) {
                                found=true;
                                if scope=="properties" {push(json!({"comp":cid.0,"layer":l.id.0,"path":prop_path,"name":prop.name,"match":prop.match_id,"value":prop.value.to_json(),"baseValue":prop.value.to_json(),"expression":prop.expr,"expressionAtTime":time.and_then(|t|prop.expr.as_ref().map(|_|crate::podcast_graphics::expression_at(&loaded.project,*cid,c,l,prop,t))),"evaluation":"valueAtTime is keyframe interpolation; expressionAtTime holds the post-expression value and error; render context (pixels) is not evaluated; use assistant.render for rendered evidence","valueAtTime":time.map(|t|prop.value_at(l.layer_time(assembly_motion_engine::time::Tick(t))).to_json()),"evaluatedCompositionTimeTicks":time,"evaluatedLayerTimeTicks":time.map(|t|l.layer_time(assembly_motion_engine::time::Tick(t)).0),"animatable":!prop.static_only,"keyframes":prop.keys.len(),"matchPath":l.props.match_path_of(prop.uid),"uid":prop.uid,"ui":prop.ui,"spatial":prop.spatial,"holdOnly":prop.hold_only}));}
                                else {for (index,k) in prop.keys.iter().enumerate() {push(json!({"comp":cid.0,"layer":l.id.0,"path":prop_path,"index":index,"timeTicks":k.time.0,"compositionTimeTicks":l.comp_time(k.time).0,"value":k.value.to_json(),"nativeKey":k}));}}
                            }});
                                    if !found && layer_id.is_some() {
                                        return Err(bad(CMD, "property path not found"));
                                    }
                                }
                            }
                        }
                    }
                }
                if !layer_found {
                    return Err(bad(CMD, "layer not found"));
                }
            }
        }
        _ => return Err(bad(CMD, "unknown inspection scope")),
    }
    let mut result = page(rows, total, offset, s);
    result["scope"] = json!(scope);
    result["timeUnits"] = json!({"timeline":"native ticks","keyframes":"layer-local native ticks; compositionTimeTicks is immediate containing composition, not root for nested comps","ticksPerSecond":assembly_time::TICKS_PER_SECOND,"easeInfluence":"native 0..1 fraction"});
    Ok(result)
}
