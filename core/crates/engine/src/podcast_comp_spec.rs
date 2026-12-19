//! Comp specs (docs/comp-spec.md): a native graphic as one compact JSON document, read with
//! `podcast.graphic.toSpec` and written back with `podcast.graphic.fromSpec` (one undo step).
use std::sync::Arc;

use assembly_motion_engine as ec;
use assembly_project::PodcastGraphic;
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::bad;
use crate::{Result, Session};

const TO: &str = "podcast.graphic.toSpec";
const FROM: &str = "podcast.graphic.fromSpec";

/// A 3D Scene layer's scene document travels by reference: `{item, layer}` names the graphic
/// and the layer that hold it.
fn scene_doc(s: &Session, r: &Value) -> Option<Arc<Value>> {
    let g = s.project.podcast_graphics.get(&assembly_project::ItemId(r["item"].as_u64()?))?;
    let ec = crate::podcast_graphics::load(g).ok()?;
    let name = r["layer"].as_str()?;
    ec.project.comps().flat_map(|(_, c)| &c.layers).find_map(|l| match &l.source {
        ec::project::LayerSource::Scene3d(sc) if l.name == name => Some(sc.scene.clone()),
        _ => None,
    })
}

fn spec_of(item: assembly_project::ItemId, project: &ec::project::Project, root: u64) -> Result<Value> {
    ec::comp_spec::to_spec(project, ec::project::ItemId(root), &|_, l| json!({"item": item.0, "layer": l.name})).map_err(|e| bad(TO, e))
}

/// The composition `compPath` names (nested layer ids from the graphic's root), or the root.
fn comp_of(project: &ec::project::Project, root: u64, p: &Value, cmd: &str) -> Result<u64> {
    let Some(v) = p.get("compPath") else { return Ok(root) };
    let path: Vec<u64> = serde_json::from_value(v.clone()).map_err(|_| bad(cmd, "compPath must contain nested layer ids"))?;
    Ok(crate::podcast_composition::resolve_path(project, root, &path, Tick::ZERO)?.0)
}

/// `whole` (the graphic's spec) with the compositions of `current` (the spec of a nested comp as
/// it is now) replaced by those of `nested` (its edited spec).
fn splice(mut whole: Value, current: &Value, nested: &Value) -> Result<Value> {
    let root = &current["root"];
    if nested.get("root").is_some_and(|r| r != root) || nested["comps"].get(root.as_str().unwrap_or_default()).is_none() {
        return Err(bad(FROM, format!("keep {root} as the root of a spec written back with compPath")));
    }
    // ponytail: comp keys are names; with repeats a nested spec's keys can differ from the
    // whole graphic's, so those graphics are edited whole (no compPath).
    let renamed = |k: &str| whole[k].as_object().is_some_and(|m| m.values().any(|c| c.get("name").is_some()));
    if renamed("comps") || renamed("footage") {
        return Err(bad(FROM, "composition or footage names repeat in this graphic: write the whole graphic back (toSpec without compPath)"));
    }
    for k in ["comps", "footage"] {
        let Some(cur) = current[k].as_object() else { continue };
        if let Some(w) = whole[k].as_object_mut() {
            cur.keys().for_each(|ck| _ = w.remove(ck));
        }
    }
    for k in ["comps", "footage"] {
        if let Some(new) = nested[k].as_object() {
            if !whole[k].is_object() {
                whole[k] = json!({});
            }
            whole[k].as_object_mut().into_iter().for_each(|w| w.extend(new.clone()));
        }
    }
    Ok(whole)
}

/// Locked layers keep everything but their lock (unlocking is allowed, as with
/// `layer.setSwitch`), and so does the composition a locked precomp layer shows.
fn check_locks(old: &ec::project::Project, new: &ec::project::Project) -> Result<()> {
    for (cid, c) in old.comps() {
        for l in c.layers.iter().filter(|l| l.switches.locked) {
            let kept = new.comp(*cid).and_then(|n| n.layer(l.id)).is_some_and(|n| {
                let mut n = n.clone();
                n.switches.locked = true;
                n == *l
            });
            // ponytail: one level; a comp nested deeper under a locked precomp can still change.
            let inner = match l.source {
                ec::project::LayerSource::Comp { item } => new.comp(item) == old.comp(item),
                _ => true,
            };
            if !kept || !inner {
                return Err(bad(FROM, format!("Unlock layer `{}` before changing it (or what it shows)", l.name)));
            }
        }
    }
    Ok(())
}

/// Footage files a spec names must already be in the project (a media item's file or another
/// graphic's footage) or inside an approved folder (`media.importApproved`'s rule): a spec is no
/// way around `podcast.graphic.addFootage` and its approval in Chat.
fn check_footage(s: &Session, old: Option<&ec::project::Project>, new: &ec::project::Project) -> Result<()> {
    let paths = |p: &ec::project::Project| -> Vec<String> {
        p.items.values().filter_map(|i| if let ec::project::ItemKind::Footage(f) = &i.kind { Some(f.path.clone()) } else { None }).collect()
    };
    let mut known: Vec<String> = old.map(paths).unwrap_or_default();
    known.extend(s.project.items.values().filter_map(|i| match &i.kind {
        assembly_project::ItemKind::Media(m) => match &m.media {
            assembly_project::MediaRef::File { path } => Some(path.clone()),
            _ => None,
        },
        _ => None,
    }));
    let unknown: Vec<String> = paths(new).into_iter().filter(|f| !f.is_empty() && !known.contains(f)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    // ponytail: other graphics are decoded only when a path is new to this one (a copy of a graphic).
    let others: Vec<String> =
        s.project.podcast_graphics.values().filter_map(|g| crate::podcast_graphics::load(g).ok()).flat_map(|g| paths(&g.project)).collect();
    let roots = crate::media_import::approved_roots(s);
    for f in unknown.iter().filter(|f| !others.contains(f)) {
        crate::media_import::resolve_any(f, &roots).map_err(|e| bad(FROM, format!("footage {e}; import it with podcast.graphic.addFootage first")))?;
    }
    Ok(())
}

/// A code layer's `assets` folder new to this graphic must be inside the approved import folders,
/// like new footage (the script reads every file in it).
fn check_code_assets(s: &Session, old: Option<&ec::project::Project>, new: &ec::project::Project) -> Result<()> {
    let folders = |p: &ec::project::Project| -> Vec<String> {
        p.comps()
            .flat_map(|(_, c)| &c.layers)
            .filter_map(|l| match &l.source {
                ec::project::LayerSource::Code(c) if !c.assets.is_empty() => Some(c.assets.clone()),
                _ => None,
            })
            .collect()
    };
    let known = old.map(folders).unwrap_or_default();
    let roots = crate::media_import::approved_roots(s);
    for f in folders(new).into_iter().filter(|f| !known.contains(f)) {
        crate::media_import::resolve_any(&f, &roots).map_err(|e| bad(FROM, format!("code layer assets folder {e}")))?;
    }
    Ok(())
}

pub(crate) fn to_spec(s: &mut Session, p: &Value) -> Result<Value> {
    let item = crate::podcast_graphics::target(s, p)?;
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad(TO, "missing graphic"))?;
    let ec = crate::podcast_graphics::load(graphic)?;
    let root = comp_of(&ec.project, graphic.comp, p, TO)?;
    let spec = spec_of(item, &ec.project, root)?;
    Ok(json!({"item": item.0, "revision": crate::podcast_scene::metadata(graphic)["revision"].as_u64().unwrap_or(0), "spec": spec}))
}

/// Common shorthand agents write for a stroke's dashes: `[dash, gap, offset?]` numbers, or a list
/// of one-key items (`[{"dash":20},{"gap":10}]`), become the `{dash, gap, offset}` group.
fn normalize_dashes(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if k == "dashes"
                    && let Some(a) = x.as_array()
                {
                    let keys = ["dash", "gap", "offset"];
                    let numbers = !a.is_empty() && a.len() <= 3 && a.iter().all(Value::is_number);
                    let singles =
                        !a.is_empty() && a.iter().all(|i| i.as_object().is_some_and(|m| m.len() == 1 && m.keys().all(|k| keys.contains(&k.as_str()))));
                    if numbers {
                        *x = Value::Object(keys.iter().zip(a).map(|(k, n)| (k.to_string(), n.clone())).collect());
                    } else if singles {
                        *x = Value::Object(a.iter().filter_map(Value::as_object).flat_map(|m| m.clone()).collect());
                    }
                    continue;
                }
                normalize_dashes(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize_dashes),
        _ => {}
    }
}

/// The root comp of a spec: `root`, or its only comp.
fn root_key(spec: &Value) -> Option<String> {
    spec["root"].as_str().map(str::to_string).or_else(|| spec["comps"].as_object().filter(|m| m.len() == 1).and_then(|m| m.keys().next().cloned()))
}

/// `project` as its file JSON (`Project::to_file_json`'s fields, `savedBy` first), without the pretty printing: a
/// page replay's dense keys are a third of the size on one line (indentation and the line breaks of every key, all
/// escaped again inside the `.assembly` file, were ~3/4 of a 500 MB project). Checked by [`decode`] right after,
/// which reads it like any graphic.
///
/// [`decode`]: crate::podcast_composition::decode
fn compact_file_json(project: &ec::project::Project) -> Result<String> {
    #[derive(serde::Serialize)]
    struct File<'a> {
        #[serde(rename = "savedBy")]
        saved_by: &'a str,
        #[serde(flatten)]
        project: &'a ec::project::Project,
    }
    serde_json::to_string(&File { saved_by: ec::project::APP_VERSION, project }).map_err(|e| bad(FROM, format!("the project can't be saved: {e}")))
}

/// A new (not yet placed) graphic built from `spec`, checked like `podcast.graphic.fromSpec` checks one
/// (caps, footage approval), with its root composition's name.
pub(crate) fn new_graphic(s: &Session, spec: &Value) -> Result<(PodcastGraphic, String)> {
    let scenes = |r: &Value| scene_doc(s, r);
    let (project, root) = ec::comp_spec::from_spec(spec, None, &scenes).map_err(|e| bad(FROM, e))?;
    check_footage(s, None, &project)?;
    check_code_assets(s, None, &project)?;
    let graphic = PodcastGraphic { project: compact_file_json(&project)?.into(), comp: root.0, title: 0, subtitle: 0 };
    crate::podcast_composition::decode(&graphic.project, graphic.comp)?;
    crate::podcast_composition::Footage::new(&project, &s.media, s.services.as_ref())?;
    let name = project.item(root).map(|i| i.name.clone()).unwrap_or_else(|| "Motion Graphic".into());
    Ok((graphic, name))
}

/// `podcast.graphic.fromSpec`; an optional `metadata` object (fields as `metadata.set` takes them)
/// is set on the graphic's project item in the same undo step as the layer change.
pub(crate) fn from_spec(s: &mut Session, p: &Value) -> Result<Value> {
    let meta = p.get("metadata").filter(|m| !m.is_null());
    if meta.is_some_and(|m| !m.is_object()) {
        return Err(bad(FROM, "metadata must be an object of item metadata fields (as metadata.set fields)"));
    }
    let undo0 = s.history.undo.len();
    let out = build(s, p)?;
    if let Some(fields) = meta {
        let item = out["item"].as_u64().ok_or_else(|| bad(FROM, "the graphic has no item"))?;
        s.execute("metadata.set", json!({"item": item, "fields": fields}))?;
        let steps = s.history.undo.len().saturating_sub(undo0);
        if steps > 1 {
            // one step, named like the layer change's own step
            let label = s.history.undo.get(undo0).map(|u| u.0.clone()).unwrap_or_default();
            s.history.squash_last(steps, &label);
        }
    }
    Ok(out)
}

fn build(s: &mut Session, p: &Value) -> Result<Value> {
    let mut spec_owned = p.get("spec").cloned().ok_or_else(|| bad(FROM, "spec is required (podcast.graphic.toSpec writes one)"))?;
    normalize_dashes(&mut spec_owned);
    let spec = &spec_owned;
    if spec.to_string().len() > 16_000_000 {
        return Err(bad(FROM, "spec exceeds 16 MB"));
    }
    let scenes = |r: &Value| scene_doc(s, r);
    let Some(item) = p.get("item").map(|_| crate::podcast_graphics::target(s, p)).transpose()? else {
        if p.get("mode").is_some_and(|m| m != "replace") || p.get("compPath").is_some() {
            return Err(bad(FROM, "mode merge and compPath edit a graphic: pass its item"));
        }
        // A new graphic at the playhead (or `time`).
        let (graphic, root_name) = new_graphic(s, spec)?;
        let name = p["name"].as_str().unwrap_or(&root_name).chars().take(240).collect::<String>();
        let time = match p.get("time") {
            None => s.playhead(),
            Some(v) => Tick(v.as_i64().ok_or_else(|| bad(FROM, "time must be ticks"))?),
        };
        return crate::podcast_composition::place(s, graphic, &name, time);
    };
    let mut graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad(FROM, "missing graphic"))?;
    crate::podcast_scene::check_revision(&graphic, p)?;
    let mut work = crate::podcast_graphics::load(&graphic)?;
    let old = work.project.clone();
    let sub = comp_of(&old, graphic.comp, p, FROM)?;
    let whole = spec_of(item, &old, graphic.comp)?;
    let current = if sub == graphic.comp { whole.clone() } else { spec_of(item, &old, sub)? };
    let edited = match p["mode"].as_str() {
        None | Some("replace") => spec.clone(),
        Some("merge") => {
            let mut e = current.clone();
            ec::comp_spec::merge(&mut e, spec).map_err(|e| bad(FROM, e))?;
            e
        }
        Some(m) => return Err(bad(FROM, format!("mode `{m}`: use replace or merge"))),
    };
    // A timeline graphic keeps its canvas, frame rate and length (the clip on the timeline owns
    // them): a root comp written with another duration or fps keeps the graphic's, and says so.
    let mut kept = Vec::new();
    let mut edited = edited;
    if sub == graphic.comp
        && let (Some(nk), Some(ok)) = (root_key(&edited), root_key(&current))
    {
        let old_root = current["comps"][&ok].clone();
        if let Some(c) = edited["comps"].get_mut(&nk).and_then(Value::as_object_mut) {
            if c.get("size").is_some_and(|v| *v != old_root["size"]) {
                return Err(bad(
                    FROM,
                    format!(
                        "this graphic's canvas is {} (fixed for timeline graphics); send `comps.{nk}.size` as {} and lay the layers out on it, or make a new graphic (fromSpec without `item`)",
                        old_root["size"], old_root["size"]
                    ),
                ));
            }
            for k in ["fps", "duration"] {
                if c.get(k).is_some_and(|v| *v != old_root[k] && v.as_f64() != old_root[k].as_f64()) {
                    kept.push(format!("{k} {} (asked {})", old_root[k], c[k]));
                }
                c.insert(k.to_string(), old_root[k].clone());
            }
        }
    }
    let spec = if sub == graphic.comp { edited } else { splice(whole.clone(), &current, &edited)? };
    // A nested comp's spec written back without its compPath would replace the whole graphic.
    let single = spec["comps"].as_object().filter(|m| m.len() == 1).and_then(|m| m.keys().next());
    if let Some(r) = spec["root"].as_str().or(single.map(String::as_str)).filter(|r| Some(*r) != whole["root"].as_str() && whole["comps"].get(*r).is_some()) {
        return Err(bad(FROM, format!("`{r}` is nested in this graphic: write its spec back with the compPath toSpec was given")));
    }
    let (project, root) = ec::comp_spec::from_spec(&spec, Some((&*old, ec::project::ItemId(graphic.comp))), &scenes).map_err(|e| bad(FROM, e))?;
    let changed = project != *old;
    if changed {
        let (a, b) = (project.comp(root), old.comp(root));
        if a.map(|c| (c.width, c.height, c.duration, c.frame_rate)) != b.map(|c| (c.width, c.height, c.duration, c.frame_rate)) {
            return Err(bad(FROM, "keep the root canvas and duration fixed while editing timeline graphics"));
        }
        check_locks(&old, &project)?;
        check_footage(s, Some(&*old), &project)?;
        check_code_assets(s, Some(&*old), &project)?;
        crate::podcast_composition::Footage::new(&project, &s.media, s.services.as_ref())?;
        work.replace_project(project, None);
        crate::podcast_graphics::save(&mut graphic, &work)?;
        s.edit("Edit motion composition", |project, _| {
            project.podcast_graphics.insert(item, graphic);
            Ok(())
        })?;
    }
    let mut out = json!({"item": item.0, "changed": changed});
    if !kept.is_empty() {
        out["note"] =
            json!(format!("kept the graphic's {}: a timeline graphic's length follows its clip (change it with timeline.trim on the clip)", kept.join(", ")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::ItemId;

    fn project(s: &Session, item: u64) -> ec::project::Project {
        let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
        (*crate::podcast_graphics::load(g).unwrap().project).clone()
    }

    /// One graphic built with commands; returns its item.
    fn graphic(s: &mut Session) -> u64 {
        s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
        let item = s
            .execute("podcast.graphic.new", json!({"duration":3,"name":"Card","commands":[{"id":"layer.newText","params":{"text":"Hello","size":30}}]}))
            .unwrap()["item"]
            .as_u64()
            .unwrap();
        let ops = json!([
            {"id":"layer.newShape","params":{"kind":"rounded","size":[200,80],"position":[160,90],"fill":"#17171b","name":"Bar"}},
            {"id":"prop.addKey","params":{"layer":"Bar","path":"transform/opacity","time":0,"value":0}},
            {"id":"prop.addKey","params":{"layer":"Bar","path":"transform/opacity","time":0.4,"value":100}},
            {"id":"layer.precompose","params":{"layers":["Bar"],"name":"Bar comp","mode":"move"}}
        ]);
        s.execute("podcast.graphic.command", json!({"item":item,"commands":ops})).unwrap();
        item
    }

    #[test]
    fn to_spec_and_back_changes_nothing_and_records_no_undo() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        let out = s.execute(TO, json!({"item":item})).unwrap();
        let spec = &out["spec"];
        assert_eq!(spec["root"], "Card");
        assert!(spec["comps"]["Bar comp"]["layers"][0]["shape"].is_array(), "{spec}");
        let undo = s.history.undo.len();
        let back = s.execute(FROM, json!({"item":item,"spec":spec})).unwrap();
        assert_eq!(back["changed"], false);
        assert_eq!(s.history.undo.len(), undo);
    }

    #[test]
    fn an_edited_spec_is_one_undo_and_merge_patches_by_name() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        let before = project(&s, item);
        let undo = s.history.undo.len();
        let patch = json!({"comps":{"Card":{"layers":[{"name":"Hello","position":[40,40]},{"name":"Note","text":{"text":"New"},"position":[20,160]}]}}});
        assert_eq!(s.execute(FROM, json!({"item":item,"mode":"merge","spec":patch})).unwrap()["changed"], true);
        assert_eq!(s.history.undo.len(), undo + 1);
        let after = project(&s, item);
        let root = after.comps().find(|(_, c)| c.layer_by_name("Note").is_some()).map(|(_, c)| c.clone()).unwrap();
        assert_eq!(root.layer_by_name("Hello").unwrap().props.prop("transform/position").unwrap().value, ec::keyframe::Value::Vec3([40.0, 40.0, 0.0]));
        // The precomp is untouched (same item, same layers).
        let bar = |p: &ec::project::Project| p.items.values().find(|i| i.name == "Bar comp").cloned();
        assert_eq!(bar(&after), bar(&before));
        assert!(s.undo().is_some());
        assert_eq!(project(&s, item), before);
        // The root canvas stays fixed on a timeline graphic.
        let mut spec = s.execute(TO, json!({"item":item})).unwrap()["spec"].clone();
        spec["comps"]["Card"]["size"] = json!([100, 100]);
        assert!(s.execute(FROM, json!({"item":item,"spec":spec})).unwrap_err().to_string().contains("canvas"));
    }

    #[test]
    fn a_spec_without_item_places_a_new_graphic_that_matches() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        let spec = s.execute(TO, json!({"item":item})).unwrap()["spec"].clone();
        let made = s.execute(FROM, json!({"spec":spec,"time":0})).unwrap();
        let copy = made["item"].as_u64().unwrap();
        assert_ne!(copy, item);
        assert!(made["clip"].is_u64());
        assert_eq!(s.execute(TO, json!({"item":copy})).unwrap()["spec"], spec);
        // Stored on one line (not pretty-printed), as the same file JSON.
        let text = &s.project.podcast_graphics[&ItemId(copy)].project;
        assert!(!text.contains('\n') && text.starts_with("{\"savedBy\":"), "{}", &text[..text.len().min(80)]);
        assert!(ec::project::Project::from_json(text).is_ok());
        // Nested comps by compPath.
        let p = project(&s, item);
        let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
        let pre = p.comp(ec::project::ItemId(g.comp)).unwrap().layer_by_name("Bar comp").unwrap().id.0;
        let nested = s.execute(TO, json!({"item":item,"compPath":[pre]})).unwrap();
        assert_eq!(nested["spec"]["root"], "Bar comp");
        assert!(s.execute(FROM, json!({"spec":{"comps":{}}})).is_err());
    }

    /// A nested comp's spec goes back with its compPath; without it the call is refused instead
    /// of replacing the whole graphic with the nested comp (same canvas, so the canvas guard passes).
    #[test]
    fn a_nested_spec_writes_back_only_with_its_comp_path() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        let before = project(&s, item);
        let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
        let root = ec::project::ItemId(g.comp);
        let pre = before.comp(root).unwrap().layer_by_name("Bar comp").unwrap().id.0;
        let mut nested = s.execute(TO, json!({"item":item,"compPath":[pre]})).unwrap()["spec"].clone();
        nested["comps"]["Bar comp"]["layers"][0]["opacity"] = json!(40);
        let err = s.execute(FROM, json!({"item":item,"spec":nested})).unwrap_err().to_string();
        assert!(err.contains("compPath"), "{err}");
        assert_eq!(project(&s, item), before);
        assert_eq!(s.execute(FROM, json!({"item":item,"compPath":[pre],"spec":nested})).unwrap()["changed"], true);
        let after = project(&s, item);
        assert_eq!(after.comp(root), before.comp(root), "the root is untouched");
        let bar = after.items.values().find(|i| i.name == "Bar comp").and_then(|i| i.as_comp()).unwrap();
        assert_eq!(bar.layers[0].props.prop("transform/opacity").unwrap().value, ec::keyframe::Value::Scalar(40.0));
        // Merge under a compPath patches the nested comp by name.
        let patch = json!({"comps":{"Bar comp":{"layers":[{"name":"Bar","opacity":70}]}}});
        assert_eq!(s.execute(FROM, json!({"item":item,"compPath":[pre],"mode":"merge","spec":patch})).unwrap()["changed"], true);
        let bar = project(&s, item).items.values().find(|i| i.name == "Bar comp").and_then(|i| i.as_comp()).cloned().unwrap();
        assert_eq!(bar.layers[0].props.prop("transform/opacity").unwrap().value, ec::keyframe::Value::Scalar(70.0));
        assert_eq!(project(&s, item).comp(root), before.comp(root));
    }

    #[test]
    fn locked_layers_misspelled_names_and_merge_without_item_are_refused() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        s.execute(
            "podcast.graphic.command",
            json!({"item":item,"commands":[{"id":"layer.setSwitch","params":{"layer":"Hello","switch":"lock","value":true}}]}),
        )
        .unwrap();
        let before = project(&s, item);
        let edit = |s: &mut Session, layer: Value| s.execute(FROM, json!({"item":item,"mode":"merge","spec":{"comps":{"Card":{"layers":[layer]}}}}));
        let err = edit(&mut s, json!({"name":"Hello","opacity":0})).unwrap_err().to_string();
        assert!(err.contains("Unlock"), "{err}");
        let err = edit(&mut s, json!({"name":"Helo","opacity":0})).unwrap_err().to_string();
        assert!(err.contains("no layer \"Helo\""), "{err}");
        assert_eq!(project(&s, item), before);
        let err = s.execute(FROM, json!({"mode":"merge","spec":{"comps":{}}})).unwrap_err().to_string();
        assert!(err.contains("item"), "{err}");
    }

    /// A spec can't bring in a file outside the approved folders (Chat runs fromSpec without
    /// asking, while podcast.graphic.addFootage asks), in a new graphic or an edited one.
    #[test]
    fn footage_outside_the_approved_folders_is_refused() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        let before = project(&s, item);
        let patch = json!({"footage":{"Secret":{"path":"/etc/hosts"}},"comps":{"Card":{"layers":[{"name":"S","footage":"Secret"}]}}});
        let err = s.execute(FROM, json!({"item":item,"mode":"merge","spec":patch})).unwrap_err().to_string();
        assert!(err.contains("approved"), "{err}");
        assert_eq!(project(&s, item), before);
        let mut spec = s.execute(TO, json!({"item":item})).unwrap()["spec"].clone();
        ec::comp_spec::merge(&mut spec, &patch).unwrap();
        let err = s.execute(FROM, json!({"spec":spec,"time":0})).unwrap_err().to_string();
        assert!(err.contains("approved"), "{err}");
    }

    /// The example in docs/comp-spec.md builds as written.
    #[test]
    fn the_documented_example_builds() {
        let doc = include_str!("../../../docs/comp-spec.md");
        let example = doc.split("```json").nth(1).and_then(|r| r.split("```").next()).unwrap();
        let spec: Value = serde_json::from_str(example).unwrap();
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":1920,"height":1080,"fps":30,"video":2,"audio":1})).unwrap();
        let made = s.execute(FROM, json!({"spec":spec})).unwrap();
        let p = project(&s, made["item"].as_u64().unwrap());
        let badge = p.items.values().find(|i| i.name == "Badge").and_then(|i| i.as_comp()).unwrap();
        assert!(badge.layer_by_name("Ring").unwrap().props.prop("transform/rotation").unwrap().expr.is_some());
    }

    #[test]
    fn metadata_lands_in_the_same_undo_step_as_the_layers() {
        let mut s = Session::default();
        let item = graphic(&mut s);
        let before = project(&s, item);
        let meta = |s: &Session, k: &str| s.project.item(ItemId(item)).and_then(|i| i.metadata.get(k).cloned());
        let mut spec = s.execute(TO, json!({"item":item})).unwrap()["spec"].clone();
        spec["comps"]["Card"]["layers"][0]["position"] = json!([30, 30]);
        let undo = s.history.undo.len();
        let r = s.execute(FROM, json!({"item":item,"mode":"replace","spec":spec,"metadata":{"upgraded":"yes"}})).unwrap();
        assert_eq!(r["changed"], true);
        assert_eq!(s.history.undo.len(), undo + 1, "layers + metadata = one step");
        assert_eq!(meta(&s, "upgraded").as_deref(), Some("yes"));
        assert!(s.undo().is_some());
        assert_eq!(project(&s, item), before);
        assert_eq!(meta(&s, "upgraded"), None);
        // a new graphic takes its metadata in its one step too
        let undo = s.history.undo.len();
        let n = s.execute(FROM, json!({"spec":spec,"time":0,"metadata":{"upgraded":"new"}})).unwrap()["item"].as_u64().unwrap();
        assert_eq!(s.history.undo.len(), undo + 1);
        assert_eq!(s.project.item(ItemId(n)).and_then(|i| i.metadata.get("upgraded").cloned()).as_deref(), Some("new"));
        assert!(s.execute(FROM, json!({"spec":spec,"metadata":"yes"})).is_err());
    }

    #[test]
    fn a_400_layer_spec_builds() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
        let layers: Vec<Value> = (0..400)
            .map(|i| json!({"name": format!("Dot {i}"), "shape": [{"ellipse": {"size": [4, 4]}}, {"fill": {"color": "#ffffff"}}], "position": [i % 320, 10]}))
            .collect();
        let spec = json!({"format": "appa-comp-spec-1", "root": "Dots", "comps": {"Dots": {"size": [320, 180], "fps": 30, "duration": 1, "layers": layers}}});
        let item = s.execute(FROM, json!({"spec":spec,"time":0})).unwrap()["item"].as_u64().unwrap();
        let p = project(&s, item);
        assert!(p.comps().any(|(_, c)| c.layers.len() == 400));
    }

    #[test]
    fn a_code_layer_assets_folder_must_be_approved_like_footage() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
        let dir = std::env::temp_dir().join(format!("fc-spec-code-assets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let folder = std::fs::canonicalize(&dir).unwrap().to_string_lossy().into_owned();
        let code = json!({"code": "export function render() {}", "why": "a pattern the layers cannot draw", "assets": folder});
        let spec = json!({"format": "appa-comp-spec-1", "root": "C", "comps": {"C": {"size": [320, 180], "fps": 30, "duration": 1, "layers": [{"name": "Code", "code": code}]}}});
        let e = s.execute(FROM, json!({"spec":spec,"time":0})).unwrap_err().to_string();
        assert!(e.contains("assets folder") && e.contains("approved"), "{e}");
        s.prefs.media.approved_import_folders.push(folder.clone());
        let item = s.execute(FROM, json!({"spec":spec,"time":0})).unwrap()["item"].as_u64().unwrap();
        let back = s.execute(TO, json!({"item":item})).unwrap()["spec"].clone();
        assert_eq!(back["comps"]["C"]["layers"][0]["code"]["assets"], json!(folder));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The phone-photo showcase (2026-11-14 benchmark): `FC_COMP_SPEC_PROJECT=<.assembly>` (graphic
    /// item `FC_COMP_SPEC_ITEM`, default 9) checks a real graphic: its own spec changes nothing,
    /// and a new graphic built from it writes the same spec back.
    #[test]
    fn a_real_project_round_trips_when_given() {
        let Ok(path) = std::env::var("FC_COMP_SPEC_PROJECT") else { return };
        let item: u64 = std::env::var("FC_COMP_SPEC_ITEM").ok().and_then(|i| i.parse().ok()).unwrap_or(9);
        let mut s = Session::default();
        s.execute("file.open", json!({"path": path, "force": true})).unwrap();
        let spec = s.execute(TO, json!({"item":item})).unwrap()["spec"].clone();
        assert_eq!(s.execute(FROM, json!({"item":item,"spec":spec})).unwrap()["changed"], false);
        let copy = s.execute(FROM, json!({"spec":spec,"time":0})).unwrap()["item"].as_u64().unwrap();
        // The copy's 3D Scene layers now name the copy as where their scene lives.
        let text = s.execute(TO, json!({"item":copy})).unwrap()["spec"].to_string().replace(&format!("{{\"item\":{copy},"), &format!("{{\"item\":{item},"));
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), spec);
        // Every precomp on the root reads and writes back by compPath (and only by it).
        let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
        let p = project(&s, item);
        for l in p.comp(ec::project::ItemId(g.comp)).unwrap().layers.iter().filter(|l| matches!(l.source, ec::project::LayerSource::Comp { .. })) {
            let nested = s.execute(TO, json!({"item":item,"compPath":[l.id.0]})).unwrap()["spec"].clone();
            assert!(s.execute(FROM, json!({"item":item,"spec":nested})).is_err(), "{}", l.name);
            assert_eq!(s.execute(FROM, json!({"item":item,"compPath":[l.id.0],"spec":nested})).unwrap()["changed"], false, "{}", l.name);
        }
        println!("spec {} bytes, graphic {} bytes", spec.to_string().len(), s.project.podcast_graphics.get(&ItemId(item)).unwrap().project.len());
    }
}
