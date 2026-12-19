//! Portable native layer bundles. IDs never retain meaning in a destination project.
use super::{CMD, decode};
use crate::Result;
use crate::commands::bad;
use assembly_motion_engine as ec;
use ec::project::{GroupKind, ItemId, ItemKind, LayerId, LayerSource, Node, ParamUi, Project, PropGroup};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

const LIMIT: usize = 16 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bundle {
    version: u32,
    source_comp: u64,
    project: Project,
}
struct Size(usize);
impl std::io::Write for Size {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .filter(|n| *n <= LIMIT)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "Layer clipboard exceeds 16 MiB"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn encoded<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_writer(Size(0), value).map_err(|e| bad(CMD, e.to_string()))?;
    serde_json::to_string(value).map_err(|e| bad(CMD, e.to_string()))
}
fn identity(seen: &mut BTreeSet<u64>, id: u64) -> Result<()> {
    if id == 0 || id > u64::MAX - 1_000_000 || !seen.insert(id) {
        return Err(bad(CMD, "Layer clipboard contains duplicate, zero or exhausted identifiers"));
    }
    Ok(())
}
fn group(g: &PropGroup, seen: &mut BTreeSet<u64>, depth: usize) -> Result<()> {
    if depth > 32 || seen.len() > 100_000 {
        return Err(bad(CMD, "Layer clipboard property tree exceeds supported limits"));
    }
    identity(seen, g.uid)?;
    if matches!(g.kind, GroupKind::Tracker { .. } | GroupKind::Essential { .. }) {
        return Err(bad(CMD, "Layer clipboard does not support tracker or Essential Properties references"));
    }
    for node in &g.children {
        match node {
            Node::Group(child) => group(child, seen, depth + 1)?,
            Node::Prop(p) => {
                identity(seen, p.uid)?;
                if matches!(p.ui, ParamUi::Layer) {
                    return Err(bad(CMD, "Layer clipboard does not support effect layer-reference properties"));
                }
            }
        }
    }
    Ok(())
}
fn validate(bundle: &Bundle) -> Result<()> {
    if bundle.version != 1 {
        return Err(bad(CMD, "Unsupported native layer clipboard version"));
    }
    let p = &bundle.project;
    if !p.render_queue.is_empty() {
        return Err(bad(CMD, "Layer clipboard cannot contain render queue jobs"));
    }
    let root = p.comp(ItemId(bundle.source_comp)).ok_or_else(|| bad(CMD, "Layer clipboard source composition is missing"))?;
    if root.layers.is_empty() {
        return Err(bad(CMD, "Layer clipboard is empty"));
    }
    let mut seen = BTreeSet::new();
    let mut count = 0usize;
    for (id, item) in &p.items {
        identity(&mut seen, id.0)?;
        if item.parent.is_some() || item.proxy.is_some() {
            return Err(bad(CMD, "Layer clipboard contains unsupported folder or proxy references"));
        }
        match &item.kind {
            ItemKind::Comp(c) => {
                if c.essential.is_some() {
                    return Err(bad(CMD, "Layer clipboard does not support exposed composition controls"));
                }
                count = count.checked_add(c.layers.len()).filter(|n| *n <= 256).ok_or_else(|| bad(CMD, "Layer clipboard exceeds 256 total layers"))?;
                for l in &c.layers {
                    identity(&mut seen, l.id.0)?;
                    group(&l.props, &mut seen, 0)?;
                    if !l.stretch.is_finite() || l.stretch == 0.0 || l.in_point >= l.out_point {
                        return Err(bad(CMD, "Layer clipboard has invalid layer timing"));
                    }
                    if l.parent.is_some_and(|id| c.layer(id).is_none()) || l.track_matte.is_some_and(|m| c.layer(m.layer).is_none()) {
                        return Err(bad(CMD, "Copy linked parent and matte layers together with their dependent layers"));
                    }
                    if let Some(source) = l.source.item() {
                        let source = p.item(source).ok_or_else(|| bad(CMD, "Missing clipboard source dependency"))?;
                        let valid = matches!(
                            (&l.source, &source.kind),
                            (LayerSource::Comp { .. }, ItemKind::Comp(_))
                                | (LayerSource::Solid { .. }, ItemKind::Solid(_))
                                | (LayerSource::Footage { .. }, ItemKind::Footage(_))
                        );
                        if !valid {
                            return Err(bad(CMD, "Unsupported or mismatched clipboard layer source"));
                        }
                    }
                }
            }
            ItemKind::Footage(f) => {
                if !matches!(f.kind, ec::project::FootageKind::Video | ec::project::FootageKind::Still)
                    || !Path::new(&f.path).is_absolute()
                    || !f.sequence.is_empty()
                    || f.layer.is_some()
                    || f.page != 0
                {
                    return Err(bad(
                        CMD,
                        "Layer clipboard supports absolute local video/still paths only; convert sequences, proxies and document layers first",
                    ));
                }
            }
            ItemKind::Solid(_) => {}
            ItemKind::Folder => return Err(bad(CMD, "Layer clipboard cannot contain folders")),
        }
    }
    // No detached items or untrusted extra project content may ride along with a bundle.
    let reachable = closure(p, ItemId(bundle.source_comp))?;
    if reachable.len() != p.items.len() {
        return Err(bad(CMD, "Layer clipboard contains unrelated source items"));
    }
    Ok(())
}
fn closure(p: &Project, root: ItemId) -> Result<BTreeSet<ItemId>> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        if seen.len() > 256 {
            return Err(bad(CMD, "Layer clipboard exceeds 256 source items"));
        }
        let item = p.item(id).ok_or_else(|| bad(CMD, "Missing clipboard source dependency"))?;
        if let ItemKind::Comp(c) = &item.kind {
            for l in &c.layers {
                if let Some(id) = l.source.item() {
                    pending.push(id);
                }
            }
        }
    }
    Ok(seen)
}
pub(super) fn copy(work: &ec::Session, params: &Value) -> Result<Value> {
    let refs = params["layers"].as_array().filter(|v| !v.is_empty() && v.len() <= 256).ok_or_else(|| bad(CMD, "Layer copy requires 1–256 explicit layers"))?;
    let active = work.state.active_comp.ok_or_else(|| bad(CMD, "Missing copy composition"))?;
    let comp = work.project.comp(active).ok_or_else(|| bad(CMD, "Missing copy composition"))?;
    let mut selected = BTreeSet::new();
    for value in refs {
        let id = super::layer_ref(comp, value).ok_or_else(|| bad(CMD, "Unknown copy layer"))?;
        if !selected.insert(id) {
            return Err(bad(CMD, "Duplicate copy layer"));
        }
    }
    let mut project = Project { settings: work.project.settings.clone(), ..Project::default() };
    let mut root = work.project.item(active).cloned().ok_or_else(|| bad(CMD, "Missing copy source"))?;
    root.parent = None;
    root.proxy = None;
    if let ItemKind::Comp(c) = &mut root.kind {
        Arc::make_mut(c).layers.retain(|l| selected.contains(&l.id));
    }
    project.items.insert(active, root);
    let mut pending = project.comp(active).into_iter().flat_map(|c| c.layers.iter().filter_map(|l| l.source.item())).collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        if project.items.contains_key(&id) {
            continue;
        }
        if project.items.len() >= 256 {
            return Err(bad(CMD, "Layer clipboard exceeds 256 source items"));
        }
        let mut item = work.project.item(id).cloned().ok_or_else(|| bad(CMD, "Missing copy source dependency"))?;
        item.parent = None;
        if let ItemKind::Comp(c) = &item.kind {
            pending.extend(c.layers.iter().filter_map(|l| l.source.item()));
        }
        project.items.insert(id, item);
    }
    project.fix_next_id();
    let bundle = Bundle { version: 1, source_comp: active.0, project };
    validate(&bundle)?;
    let raw = encoded(&bundle)?;
    // Use the import validator too: cycles, rendering cost, expressions and composition caps.
    decode(&encoded(&bundle.project)?, bundle.source_comp)?;
    serde_json::from_str(&raw).map_err(|e| bad(CMD, e.to_string()))
}
fn alloc(next: &mut u64) -> Result<u64> {
    let id = *next;
    *next = next.checked_add(1).filter(|n| *n <= u64::MAX - 1_000_000).ok_or_else(|| bad(CMD, "Destination composition identifiers exhausted"))?;
    Ok(id)
}
fn reid_group(group: &mut PropGroup, next: &mut u64) -> Result<()> {
    group.uid = alloc(next)?;
    for node in &mut group.children {
        match node {
            Node::Group(child) => reid_group(child, next)?,
            Node::Prop(p) => p.uid = alloc(next)?,
        }
    }
    Ok(())
}
/// Install only validated, remapped dependencies; native paste then inserts the selected layers.
pub(super) fn prepare(work: &mut ec::Session, value: &Value) -> Result<()> {
    let raw = encoded(value)?;
    let mut bundle: Bundle = serde_json::from_str(&raw).map_err(|e| bad(CMD, e.to_string()))?;
    // Check strict identities before decode repairs next_id.
    validate(&bundle)?;
    bundle.project = decode(&encoded(&bundle.project)?, bundle.source_comp)?;
    let active = work.state.active_comp.ok_or_else(|| bad(CMD, "Missing paste composition"))?;
    let mut next = work.project.next_id;
    let mut items = BTreeMap::new();
    for id in bundle.project.items.keys() {
        items.insert(*id, ItemId(alloc(&mut next)?));
    }
    let mut remapped = BTreeMap::new();
    for (old, mut item) in bundle.project.items {
        item.id = *items.get(&old).ok_or_else(|| bad(CMD, "Missing item remapping"))?;
        if let ItemKind::Comp(c) = &mut item.kind {
            let c = Arc::make_mut(c);
            let mut layers = BTreeMap::new();
            for l in &c.layers {
                layers.insert(l.id, LayerId(alloc(&mut next)?));
            }
            for l in &mut c.layers {
                l.id = *layers.get(&l.id).ok_or_else(|| bad(CMD, "Missing layer remapping"))?;
                l.parent = l.parent.map(|id| layers.get(&id).copied().ok_or_else(|| bad(CMD, "Missing parent remapping"))).transpose()?;
                if let Some(m) = &mut l.track_matte {
                    m.layer = *layers.get(&m.layer).ok_or_else(|| bad(CMD, "Missing matte remapping"))?;
                }
                match &mut l.source {
                    LayerSource::Comp { item } | LayerSource::Solid { item } | LayerSource::Footage { item } => {
                        *item = *items.get(item).ok_or_else(|| bad(CMD, "Missing source remapping"))?
                    }
                    _ => {}
                }
                reid_group(&mut l.props, &mut next)?;
            }
        }
        remapped.insert(item.id, item);
    }
    let root_id = *items.get(&ItemId(bundle.source_comp)).ok_or_else(|| bad(CMD, "Missing root remapping"))?;
    let root = remapped
        .remove(&root_id)
        .and_then(|i| match i.kind {
            ItemKind::Comp(c) => Some(c),
            _ => None,
        })
        .ok_or_else(|| bad(CMD, "Missing pasted layer bundle"))?;
    let target = work.project.comp(active).ok_or_else(|| bad(CMD, "Missing paste composition"))?;
    if target.layers.len().checked_add(root.layers.len()).is_none_or(|n| n > 256)
        || work.project.items.len().checked_add(remapped.len()).is_none_or(|n| n > 256)
    {
        return Err(bad(CMD, "Paste would exceed composition layer or source item limits"));
    }
    // Reserve enough headroom for native paste's second layer/property ID assignment.
    if next > u64::MAX - 1_000_000 {
        return Err(bad(CMD, "Destination composition identifiers exhausted"));
    }
    let project = Arc::make_mut(&mut work.project);
    project.items.extend(remapped);
    project.next_id = next;
    work.state.clipboard = root.layers.clone();
    work.state.clip_is_keys = false;
    work.state.key_clipboard.clear();
    work.state.effect_clipboard.clear();
    work.state.link_clipboard = None;
    Ok(())
}
