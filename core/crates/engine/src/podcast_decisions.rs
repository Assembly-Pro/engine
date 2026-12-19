//! Apply saved source-time decisions to a separate podcast version, then ripple once.
use crate::commands::{CommandSpec, always, bad};
use crate::{EngineError, Result, Session};
use assembly_media::{Generator, MediaSource};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, Param, ParamValue, PodcastSource, Project, Sequence, Track, TrackId, TrackKind};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
const CMD: &str = "podcast.episode.applyEdits";
fn document(record: &assembly_project::PodcastEpisode, name: &str) -> Result<Value> {
    match record.documents.get(name) {
        Some(raw) => serde_json::from_str(raw).map_err(|e| bad(CMD, e.to_string())),
        None => Ok(json!({})),
    }
}
fn range(v: &Value, q: &Sequence) -> Result<TimeRange> {
    let t =
        |k| v[k].as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n <= 43200.0).map(Tick::from_seconds_f64).ok_or_else(|| bad(CMD, "invalid decision range"));
    let a = t("start")?;
    let b = t("end")?;
    if b <= a || b > q.duration() + q.settings.frame_rate.frame_duration() {
        return Err(bad(CMD, "decision lies outside episode"));
    }
    let snap = |t: Tick| if q.video_tracks.iter().any(|t| !t.items.is_empty()) { q.settings.frame_rate.snap_nearest(t) } else { t };
    let r = TimeRange::from_bounds(snap(a), snap(b).min(q.duration()));
    if r.duration <= Tick::ZERO {
        return Err(bad(CMD, "decision is shorter than a timeline frame"));
    }
    Ok(r)
}
fn modify(s: &mut Session, label: &str, f: impl FnOnce(&mut Project, &mut Sequence) -> Result<()>) -> Result<()> {
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let mut q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
    s.edit(label, |p, _| {
        f(p, &mut q)?;
        q.check().map_err(EngineError::Other)?;
        *p.sequence_mut(id).ok_or(EngineError::NoSequence)? = q;
        Ok(())
    })
}
fn split(p: &mut Project, q: &mut Sequence, r: TimeRange, kind: TrackKind) {
    let snapshot = p.clone();
    let duration = |id| snapshot.item(id).and_then(|i| i.as_media()).map(|m| m.duration());
    let start = |_| Tick::ZERO;
    let mut ctx = assembly_edit::EditCtx { next_id: &mut p.next_id, media_duration: &duration, media_start: &start, min_duration: Tick(1) };
    let mut links = std::collections::HashMap::new();
    for t in q.all_tracks_mut().filter(|t| t.kind == kind) {
        assembly_edit::split_track_at(t, r.start, &mut ctx, &mut links);
        assembly_edit::split_track_at(t, r.end(), &mut ctx, &mut links);
    }
}
fn set(clip: &mut assembly_project::TrackItem, effect: &str, key: &str, value: ParamValue) {
    if let Some(e) = clip.effects.iter_mut().find(|e| e.effect == effect) {
        e.params.insert(key.into(), Param::new(value));
    }
}
fn source_for_feed<'a>(feed: &Value, sources: &'a [PodcastSource], q: &Sequence, sheet: &Value) -> Result<(&'a PodcastSource, [f64; 4])> {
    let mut feed = feed;
    let mut regions = vec![];
    while feed["kind"] == "crop" {
        if regions.len() >= 12 {
            return Err(bad(CMD, "cyclic or overly nested camera crop"));
        }
        let fallback = json!({"x":0,"y":0,"w":1,"h":1});
        let r = if feed["region"].is_null() { &fallback } else { &feed["region"] };
        let vals = ["x", "y", "w", "h"].map(|k| r[k].as_f64().filter(|n| n.is_finite()));
        let [Some(x), Some(y), Some(w), Some(h)] = vals else {
            return Err(bad(CMD, "crop feed needs an explicit x/y/w/h region"));
        };
        if x < 0.0 || y < 0.0 || w <= 0.0 || h <= 0.0 || x + w > 1.0 || y + h > 1.0 {
            return Err(bad(CMD, "camera crop lies outside its parent"));
        }
        regions.push([x, y, w, h]);
        feed = sheet["feeds"].as_array().and_then(|v| v.iter().find(|f| f["id"] == feed["parent"])).ok_or_else(|| bad(CMD, "crop feed parent is missing"))?;
    }
    let source = if let Some(id) = feed["source"].as_str() {
        sources.iter().find(|s| s.id == id)
    } else {
        feed["track"].as_u64().and_then(|index| q.video_tracks.get(index as usize)).and_then(|t| sources.iter().find(|s| s.video_track == Some(t.id)))
    }
    .filter(|s| s.video_track.is_some())
    .ok_or_else(|| bad(CMD, "camera feed has no synchronized source"))?;
    let mut region = [0.0, 0.0, 1.0, 1.0];
    for r in regions.iter().rev() {
        region = [region[0] + r[0] * region[2], region[1] + r[1] * region[3], region[2] * r[2], region[3] * r[3]];
    }
    Ok((source, region))
}
fn crop(clip: &mut assembly_project::TrackItem, region: [f64; 4]) -> Result<()> {
    if !clip.effects.iter().any(|e| e.effect == "crop") {
        clip.effects.push(assembly_project::effect::find_effect("crop").ok_or_else(|| bad(CMD, "crop effect is unavailable"))?.instance());
    }
    for (key, value) in [("left", region[0]), ("top", region[1]), ("right", 1.0 - region[0] - region[2]), ("bottom", 1.0 - region[1] - region[3])] {
        set(clip, "crop", key, ParamValue::Float((value * 100.0).clamp(0.0, 100.0)));
    }
    Ok(())
}

fn number(v: &Value, key: &str, default: f64, min: f64, max: f64) -> Result<f64> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_f64().filter(|n| n.is_finite() && *n >= min && *n <= max).ok_or_else(|| bad(CMD, format!("{key} must be {min}–{max}"))),
    }
}
fn color(v: &Value, default: &str) -> Result<[f32; 4]> {
    assembly_color::parse_hex(v.as_str().unwrap_or(default)).ok_or_else(|| bad(CMD, "invalid backdrop colour"))
}
fn media_clip(
    p: &mut Project,
    q: &Sequence,
    name: &str,
    media: MediaRef,
    info: assembly_media::MediaInfo,
    r: TimeRange,
    kind: TrackKind,
) -> Result<assembly_project::TrackItem> {
    let dims = info.video.as_ref().map(|v| (v.width, v.height)).unwrap_or((q.settings.width, q.settings.height));
    let item = p.add_item(
        name,
        Label::Teal,
        ItemKind::Media(MediaClip {
            media,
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
    let mut c =
        p.make_track_item(item, kind, r.start, TimeRange::new(Tick::ZERO, r.duration), q.settings.frame_rate).ok_or_else(|| bad(CMD, "invalid media"))?;
    for e in &mut c.effects {
        assembly_project::resolve_auto_points(e, (q.settings.width, q.settings.height), dims);
    }
    Ok(c)
}
fn asset(project: &Project, package: &str, path: &str) -> Result<String> {
    if path.is_empty() || path.len() > 4096 {
        return Err(bad(CMD, "invalid local asset path"));
    }
    let source = if std::path::Path::new(path).is_absolute() { path.into() } else { crate::podcast_sources::relative(package, path)? };
    Ok(crate::project_manager::collected_asset(project, package, &source).unwrap_or(source))
}
/// Resolve the active episode's saved custom censor sound without changing its recipe.
pub fn custom_censor_path(s: &Session) -> Result<String> {
    let seq = s.state.active_sequence.ok_or_else(|| bad(CMD, "Open an episode first"))?;
    let record = s.project.podcast_episodes.get(&seq).ok_or_else(|| bad(CMD, "Import an episode first"))?;
    let overrides = document(record, "premiere-overrides.json")?;
    let path = overrides["censorCustomPath"].as_str().filter(|path| !path.trim().is_empty()).ok_or_else(|| bad(CMD, "Choose the custom censor sound first"))?;
    asset(&s.project, &record.package_path, path)
}

fn cells(n: usize, sheet: &Value, aspect: f64) -> Result<Vec<[f64; 4]>> {
    let l = &sheet["layout"];
    let style = &sheet["_nativeStyle"];
    let aw = if l["sidebar"].as_bool().unwrap_or(false) { 1.0 - number(style, "width", 0.25, 0.1, 0.5)? } else { 1.0 };
    let ratio = number(style, "splitRatio", 0.5, 0.3, 0.7)?;
    let variant = l["variant"].as_str().unwrap_or("");
    let mut out = match n {
        1 => vec![[aw / 2.0, 0.5, aw, 1.0]],
        2 if variant == "stacked" => vec![[aw / 2.0, ratio / 2.0, aw, ratio], [aw / 2.0, (1.0 + ratio) / 2.0, aw, 1.0 - ratio]],
        2 => {
            let (y, h) = if variant == "header" { (0.6, 0.8) } else { (0.5, 1.0) };
            vec![[aw * ratio / 2.0, y, aw * ratio, h], [aw * (1.0 + ratio) / 2.0, y, aw * (1.0 - ratio), h]]
        }
        3 => vec![[aw / 4.0, 0.25, aw / 2.0, 0.5], [aw * 0.75, 0.25, aw / 2.0, 0.5], [aw / 2.0, 0.75, aw.min(0.5), 0.5]],
        4 => vec![[aw / 4.0, 0.25, aw / 2.0, 0.5], [aw * 0.75, 0.25, aw / 2.0, 0.5], [aw / 4.0, 0.75, aw / 2.0, 0.5], [aw * 0.75, 0.75, aw / 2.0, 0.5]],
        5 | 6 => {
            let mut v = vec![];
            for i in 0..n {
                let cols = if i < 3 || n == 6 { 3 } else { 2 };
                let col = if i < 3 { i } else { i - 3 };
                v.push([aw * (col as f64 + 0.5) / cols as f64, if i < 3 { 0.25 } else { 0.75 }, aw / cols as f64, 0.5]);
            }
            v
        }
        _ => return Err(bad(CMD, "camera layout needs 1–6 cells")),
    };
    let inset = number(style, "frameInset", 0.0, 0.0, 0.12)?;
    let gap = if n > 1 { number(l, "gap", 0.0, 0.0, 0.1)? } else { 0.0 };
    for c in &mut out {
        c[0] = inset + c[0] * (aw - 2.0 * inset) / aw;
        c[1] = inset * aspect + c[1] * (1.0 - 2.0 * inset * aspect);
        c[2] = (c[2] * (aw - 2.0 * inset) / aw - gap).max(0.05);
        c[3] = (c[3] * (1.0 - 2.0 * inset * aspect) - gap * aspect).max(0.05);
    }
    Ok(out)
}

fn derive_shots(sheet: &mut Value, transcript: &Value, end: f64) -> Result<()> {
    if sheet["activeComp"] != "shots" || sheet["shotPlan"].as_array().is_some_and(|v| !v.is_empty()) {
        return Ok(());
    }
    let Some(feeds) = sheet["feeds"].as_array().filter(|v| !v.is_empty()) else { return Ok(()) };
    let solo = |person: &Value| {
        feeds.iter().filter(|f| f["people"].as_array().is_some_and(|p| p.contains(person))).min_by_key(|f| f["people"].as_array().map_or(usize::MAX, Vec::len))
    };
    let mut grid = vec![];
    let mut covered = vec![];
    for person in feeds.iter().flat_map(|f| f["people"].as_array().into_iter().flatten()) {
        if covered.contains(person) {
            continue;
        }
        if let Some(feed) = solo(person) {
            if !grid.contains(&feed["id"]) {
                grid.push(feed["id"].clone());
            }
            covered.extend(feed["people"].as_array().into_iter().flatten().cloned());
        }
    }
    if grid.is_empty() {
        grid = feeds.iter().map(|f| f["id"].clone()).take(6).collect();
    }
    if grid.len() > 6 {
        return Err(bad(CMD, "automatic camera grid needs more than six feeds"));
    }
    if sheet["shotMode"] == "grid" || feeds.len() == 1 {
        sheet["shotPlan"] = json!([{"start":0,"end":end,"feeds":grid}]);
        return Ok(());
    }
    let pace = &sheet["_nativeCameraSwitch"];
    let mono = number(pace, "monoMin", 10.0, 0.1, 600.0)?;
    let back = number(pace, "backchannelMax", 3.0, 0.0, 30.0)?;
    let min = number(pace, "minSeg", 1.0, 0.0, 30.0)?;
    let mut turns: Vec<(Value, f64, f64)> = vec![];
    for word in transcript["words"].as_array().into_iter().flatten() {
        let (Some(a), Some(b)) = (word["start"].as_f64(), word["end"].as_f64()) else { continue };
        if a < 0.0 || b <= a || b > end + 0.1 {
            return Err(bad(CMD, "invalid speaker turn timing"));
        }
        if let Some(t) = turns.last_mut()
            && t.0 == word["speaker"]
            && a - t.2 < 2.5
        {
            t.2 = b;
            continue;
        }
        turns.push((word["speaker"].clone(), a, b));
    }
    let mut runs = vec![];
    let mut i = 0;
    while let Some(turn) = turns.get(i) {
        let mut run = turn.clone();
        let mut j = i + 1;
        while let Some(next) = turns.get(j) {
            if next.0 == run.0 {
                run.2 = next.2;
                j += 1;
            } else if next.2 - next.1 < back && turns.get(j + 1).is_some_and(|t| t.0 == run.0) {
                run.2 = turns.get(j + 1).map_or(run.2, |t| t.2);
                j += 2;
            } else {
                break;
            }
        }
        runs.push(run);
        i = j;
    }
    let mut segments: Vec<(f64, f64, Vec<Value>)> = vec![];
    for (speaker, a, b) in runs {
        let picks = if b - a >= mono { solo(&speaker).map(|f| vec![f["id"].clone()]).unwrap_or_else(|| grid.clone()) } else { grid.clone() };
        if let Some(last) = segments.last_mut() {
            last.1 = a;
            if last.2 == picks || b - a < min {
                last.1 = b;
                continue;
            }
        }
        segments.push((a, b, picks));
    }
    if segments.is_empty() {
        segments.push((0.0, end, grid));
    }
    sheet["shotPlan"] = json!(segments.into_iter().map(|(a, b, picks)| json!({"start":a,"end":b,"feeds":picks})).collect::<Vec<_>>());
    Ok(())
}
fn shots(s: &mut Session, sheet: &Value, sources: &[PodcastSource], package: &str) -> Result<usize> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let static_layout = sheet["activeComp"] == "layout" || (sheet["activeComp"].is_null() && sheet["layout"].is_object());
    let mut sheet = sheet.clone();
    if static_layout {
        let n = number(&sheet["layout"], "speakers", 1.0, 1.0, 6.0)?;
        if n.fract() != 0.0 {
            return Err(bad(CMD, "layout speakers must be a whole number"));
        }
        let n = n as usize;
        let mut feeds = vec![];
        let mut ids = vec![];
        for i in 0..n {
            let track = sheet["layout"]["order"].get(i).and_then(Value::as_u64).unwrap_or(i as u64);
            let id = format!("native-layout-{i}");
            feeds.push(json!({"id":id,"track":track,"kind":"camera","people":sheet["layout"]["cellSpeakers"].get(i).cloned().unwrap_or(json!([]))}));
            ids.push(id);
        }
        // Preserve original feeds for source/speaker attribution; only plan references these cells.
        let all = sheet.as_object_mut().ok_or_else(|| bad(CMD, "invalid sheet"))?.entry("feeds").or_insert(json!([]));
        all.as_array_mut().ok_or_else(|| bad(CMD, "feeds must be an array"))?.extend(feeds);
        sheet["shotPlan"] = json!([{"start":0,"end":q.duration().seconds(),"feeds":ids}]);
    }
    let Some(plan) = sheet["shotPlan"].as_array().filter(|v| !v.is_empty()) else { return Ok(0) };
    if plan.len() > 10000 {
        return Err(bad(CMD, "too many camera shots"));
    }
    let mut prepared = vec![];
    let mut last = Tick::ZERO;
    for (index, shot) in plan.iter().enumerate() {
        let mut r = range(shot, q)?;
        if r.start < last {
            return Err(bad(CMD, "camera shots overlap or are out of order"));
        }
        if index == 0 {
            r.duration = r.end();
            r.start = Tick::ZERO;
        }
        if let Some((previous, _, _)) = prepared.last_mut() {
            let previous: &mut TimeRange = previous;
            previous.duration = r.start - previous.start;
        }
        last = r.end();
        let ids = shot["feeds"].as_array().filter(|v| !v.is_empty() && v.len() <= 6).ok_or_else(|| bad(CMD, "camera shot needs 1–6 feeds"))?;
        let mut views = vec![];
        for id in ids {
            let feed = sheet["feeds"].as_array().and_then(|v| v.iter().find(|f| f["id"] == *id)).ok_or_else(|| bad(CMD, "shot references missing feed"))?;
            let (source, region) = source_for_feed(feed, sources, q, &sheet)?;
            let track = source.video_track.ok_or_else(|| bad(CMD, "camera missing"))?;
            let t = q.track(track).ok_or_else(|| bad(CMD, "camera missing"))?;
            if t.items.is_empty() || t.items.iter().any(|c| !c.enabled || c.speed != 1.0 || c.reverse || c.frame_hold.is_some()) {
                return Err(bad(CMD, "camera plan needs enabled recordings at normal source speed"));
            }
            let frame = q.video_tracks.iter().position(|t| t.id == track).and_then(|i| sheet["layout"]["frames"].get(i)).cloned().unwrap_or(json!({}));
            let mut clips = t.items.clone();
            clips.sort_by_key(|c| c.start);
            views.push((clips, region, frame));
        }
        let key = if ids.len() == 1 && !static_layout { ids.first().and_then(Value::as_str).unwrap_or("grid") } else { "grid" };
        let mut bg = sheet["shotBackgrounds"][key].clone();
        if bg.is_null() && (static_layout || ids.len() > 1) {
            let style = &sheet["_nativeStyle"];
            bg = if style["bgImagePath"].as_str().is_some_and(|v| !v.is_empty()) {
                json!({"kind":"image","image":style["bgImagePath"]})
            } else if style["bgGrad"].as_str().is_some_and(|v| !v.is_empty()) {
                json!({"kind":"gradient","a":sheet["layout"]["bg"],"b":style["bgGrad"]})
            } else {
                json!({"kind":"solid","a":sheet["layout"]["bg"]})
            };
        }
        prepared.push((r, views, bg));
    }
    if let Some((r, _, _)) = prepared.last_mut() {
        r.duration = q.duration() - r.start;
    }
    // Resolve every requested background before touching the project.
    let mut images = std::collections::BTreeMap::new();
    for (_, _, bg) in &prepared {
        if bg["kind"] == "image" {
            let path = asset(&s.project, package, crate::podcast_sources::string(bg, "image")?)?;
            let src = s.media.open_file(&path, s.services.as_ref()).map_err(|e| bad(CMD, e.to_string()))?;
            if src.info().video.is_none() {
                return Err(bad(CMD, "background image has no pictures"));
            }
            images.insert(path, src.info().clone());
        }
    }
    let sequence_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    modify(s, "Apply camera composition", |p, q| {
        let end = q.duration();
        let mut tracks: Vec<_> = (0..6).map(|i| Track::new(TrackId(p.alloc_id()), TrackKind::Video, format!("Podcast camera {}", i + 1))).collect();
        let mut background = Track::new(TrackId(p.alloc_id()), TrackKind::Video, "Podcast backdrop".into());
        for source in sources {
            if let Some(t) = source.video_track.and_then(|id| q.track_mut(id)) {
                t.enabled = false;
            }
        }
        for (r, views, bg) in &prepared {
            let bounds = cells(views.len(), &sheet, q.settings.width as f64 / q.settings.height as f64)?;
            if !bg.is_null() {
                let mut c = if bg["kind"] == "image" {
                    let path = asset(p, package, crate::podcast_sources::string(bg, "image")?)?;
                    let info = images.get(&path).ok_or_else(|| bad(CMD, "background missing"))?.clone();
                    let v = info.video.as_ref().ok_or_else(|| bad(CMD, "background has no pictures"))?;
                    let scale = (q.settings.width as f64 / v.width as f64).max(q.settings.height as f64 / v.height as f64) * 100.0;
                    let mut c = media_clip(p, q, "Backdrop", MediaRef::File { path }, info, *r, TrackKind::Video)?;
                    set(&mut c, "motion", "scale", ParamValue::Float(scale));
                    c
                } else {
                    if bg["kind"] != "solid" && bg["kind"] != "gradient" {
                        return Err(bad(CMD, "unknown background kind"));
                    }
                    let generator = Generator::ColorMatte { color: color(&bg["a"], "#000000")? };
                    let info = assembly_media::generators::GeneratorSource::new(
                        generator.clone(),
                        q.settings.width,
                        q.settings.height,
                        q.settings.frame_rate,
                        r.duration,
                    )
                    .info()
                    .clone();
                    media_clip(p, q, "Backdrop", MediaRef::Generator(generator), info, *r, TrackKind::Video)?
                };
                if bg["kind"] == "gradient" {
                    c.effects.push(assembly_project::effect::find_effect("ramp").ok_or_else(|| bad(CMD, "ramp unavailable"))?.instance());
                    for (k, v) in [
                        ("start_color", ParamValue::Color(color(&bg["a"], "#000000")?)),
                        ("end_color", ParamValue::Color(color(&bg["b"], "#FFFFFF")?)),
                        ("start", ParamValue::Vec2(assembly_geom::Vec2::new(0.0, 0.0))),
                        ("end", ParamValue::Vec2(assembly_geom::Vec2::new(q.settings.width as f64, q.settings.height as f64))),
                    ] {
                        set(&mut c, "ramp", k, v);
                    }
                }
                background.items.push(c);
            }
            for (index, ((originals, region, frame), cell)) in views.iter().zip(bounds).enumerate() {
                let originals: Vec<_> = originals.iter().filter(|c| c.start < r.end() && c.end() > r.start).collect();
                let mut cursor = r.start;
                for (part, original) in originals.iter().enumerate() {
                    let start = original.start.max(r.start);
                    let finish = original.end().min(r.end());
                    if start != cursor {
                        return Err(bad(CMD, "camera source does not cover complete shot"));
                    }
                    let tail = if part + 1 == originals.len() { r.end() - finish } else { Tick::ZERO };
                    if tail > Tick::ZERO && (r.end() != end || tail > Tick::from_seconds_f64(0.25)) {
                        return Err(bad(CMD, "camera source does not cover complete shot"));
                    }
                    let mut c = (*original).clone();
                    c.id = assembly_project::ClipId(p.alloc_id());
                    c.link = None;
                    c.start = start;
                    c.duration = finish - start;
                    c.source_in += start - original.start;
                    cursor = finish + tail;
                    let m = p.item(c.item).and_then(|i| i.as_media()).and_then(|m| m.info.video.as_ref()).ok_or_else(|| bad(CMD, "camera pictures missing"))?;
                    // in sequence pixels (footage with non-square pixels)
                    let (mw, mh) = assembly_render::layer_size(p, q, c.item).map_or((m.width as f64, m.height as f64), |(w, h)| (w as f64, h as f64));
                    let (w, h) = (cell[2] * q.settings.width as f64, cell[3] * q.settings.height as f64);
                    let z = number(frame, "z", 1.0, 0.1, 3.0)?;
                    let px = number(frame, "px", 0.0, -1.0, 1.0)?;
                    let py = number(frame, "py", 0.0, -1.0, 1.0)?;
                    let scale = (w / (mw * region[2])).max(h / (mh * region[3])) * z;
                    let dx = px * (mw * region[2] * scale - w).abs() / 2.0;
                    let dy = py * (mh * region[3] * scale - h).abs() / 2.0;
                    let lx = ((mw * region[2] * scale - w) / 2.0 - dx).max(0.0) / (mw * scale);
                    let rx = ((mw * region[2] * scale - w) / 2.0 + dx).max(0.0) / (mw * scale);
                    let ty = ((mh * region[3] * scale - h) / 2.0 - dy).max(0.0) / (mh * scale);
                    let by = ((mh * region[3] * scale - h) / 2.0 + dy).max(0.0) / (mh * scale);
                    crop(&mut c, [region[0] + lx, region[1] + ty, (region[2] - lx - rx).max(0.001), (region[3] - ty - by).max(0.001)])?;
                    set(
                        &mut c,
                        "motion",
                        "anchor",
                        ParamValue::Vec2(assembly_geom::Vec2::new(mw * (region[0] + region[2] / 2.0), mh * (region[1] + region[3] / 2.0))),
                    );
                    set(&mut c, "motion", "scale", ParamValue::Float(scale * 100.0));
                    set(
                        &mut c,
                        "motion",
                        "position",
                        ParamValue::Vec2(assembly_geom::Vec2::new(cell[0] * q.settings.width as f64 + dx, cell[1] * q.settings.height as f64 + dy)),
                    );
                    if tail > Tick::ZERO {
                        let mut hold = c.clone();
                        hold.id = assembly_project::ClipId(p.alloc_id());
                        hold.start = c.end();
                        hold.duration = tail;
                        hold.frame_hold = Some(original.source_in + (original.duration - q.settings.frame_rate.frame_duration()).max(Tick::ZERO));
                        tracks[index].items.push(c);
                        tracks[index].items.push(hold);
                        if let Some(record) = p.podcast_episodes.get_mut(&sequence_id) {
                            record.warnings.push(format!("Camera tail: held the last frame for {:.3} seconds to preserve the full audio.", tail.seconds()));
                        }
                    } else {
                        tracks[index].items.push(c);
                    }
                }
                if cursor != r.end() {
                    return Err(bad(CMD, "camera source does not cover complete shot"));
                }
            }
        }
        if !background.items.is_empty() {
            q.video_tracks.push(background);
        }
        q.video_tracks.extend(tracks.into_iter().filter(|t| !t.items.is_empty()));
        Ok(())
    })?;
    Ok(prepared.len())
}

fn punch(s: &mut Session, edit: &Value, sources: &[PodcastSource], sheet: &Value) -> Result<()> {
    let r = range(edit, s.active_sequence().ok_or(EngineError::NoSequence)?)?;
    let scale = edit["scale"].as_f64().filter(|v| v.is_finite() && *v >= 100.0 && *v <= 200.0).ok_or_else(|| bad(CMD, "punch-in scale must be 100–200%"))?;
    let targets: Vec<(ItemId, [f64; 4])> = if let Some(speaker) = edit.get("speaker") {
        let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
        sheet["feeds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["people"].as_array().is_some_and(|v| v.contains(speaker)))
            .map(|f| source_for_feed(f, sources, q, sheet))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flat_map(|(source, region)| sources.iter().filter(move |s| s.video_track == source.video_track).map(move |s| (s.item, region)))
            .collect()
    } else {
        sources.iter().filter(|s| s.video_track.is_some()).map(|s| (s.item, [0.0, 0.0, 1.0, 1.0])).collect()
    };
    if targets.is_empty() {
        return Err(bad(CMD, "punch-in needs the corresponding camera source"));
    }
    modify(s, "Apply punch-in", |p, q| {
        split(p, q, r, TrackKind::Video);
        for t in q.video_tracks.iter_mut().filter(|t| t.enabled) {
            for c in t.items.iter_mut().filter(|c| c.start >= r.start && c.end() <= r.end()) {
                let matches = targets.iter().any(|(item, region)| {
                    if c.item != *item {
                        return false;
                    }
                    if edit.get("speaker").is_none() {
                        return true;
                    }
                    // Two virtual speakers can share one wide camera. Match the
                    // saved feed centre, not just its underlying media item.
                    let dims = p.item(*item).and_then(|i| i.as_media()).and_then(|m| m.info.video.as_ref());
                    let anchor = c.effects.iter().find(|e| e.effect == "motion").and_then(|e| e.params.get("anchor")).and_then(|p| p.value.as_vec2());
                    match (dims, anchor) {
                        (Some(v), Some(a)) => {
                            (a.x / v.width as f64 - region[0] - region[2] / 2.0).abs() < 0.0001
                                && (a.y / v.height as f64 - region[1] - region[3] / 2.0).abs() < 0.0001
                        }
                        _ => false,
                    }
                });
                if !matches {
                    continue;
                }
                if let Some(effect) = c.effects.iter().find(|e| e.effect == "crop") {
                    let get = |key| {
                        effect
                            .params
                            .get(key)
                            .and_then(|p| match p.value {
                                ParamValue::Float(n) => Some(n / 100.0),
                                _ => None,
                            })
                            .unwrap_or(0.0)
                    };
                    let (x, y, w, h) = (get("left"), get("top"), 1.0 - get("left") - get("right"), 1.0 - get("top") - get("bottom"));
                    let k = scale / 100.0;
                    crop(c, [x + w * (1.0 - 1.0 / k) / 2.0, y + h * (1.0 - 1.0 / k) / 2.0, w / k, h / k])?;
                }
                if let Some(param) = c.effects.iter_mut().find(|e| e.effect == "motion").and_then(|e| e.params.get_mut("scale")) {
                    param.map_values(|v| match v {
                        ParamValue::Float(n) => ParamValue::Float(n * scale / 100.0),
                        v => v,
                    });
                }
            }
        }
        Ok(())
    })
}
fn insert(s: &mut Session, edit: &Value, package: &str) -> Result<()> {
    let r = range(edit, s.active_sequence().ok_or(EngineError::NoSequence)?)?;
    let file = asset(&s.project, package, crate::podcast_sources::string(&edit["media"], "file")?)?;
    let src = s.media.open_file(&file, s.services.as_ref()).map_err(|e| bad(CMD, format!("{file}: {e}")))?;
    let info = src.info().clone();
    let video = info.video.as_ref().ok_or_else(|| bad(CMD, "B-roll asset has no pictures"))?;
    let dims = (video.width, video.height);
    let still = matches!(info.kind, assembly_media::MediaKind::Still);
    if !still && info.duration < r.duration {
        return Err(bad(CMD, "B-roll video is shorter than its saved insert range"));
    }
    let name = edit["label"].as_str().unwrap_or("B-roll").to_string();
    modify(s, "Apply B-roll", |p, q| {
        let item = p.add_item(
            &name,
            Label::Teal,
            ItemKind::Media(MediaClip {
                media: MediaRef::File { path: file },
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
        let mut c = p
            .make_track_item(item, TrackKind::Video, r.start, TimeRange::new(Tick::ZERO, r.duration), q.settings.frame_rate)
            .ok_or_else(|| bad(CMD, "invalid B-roll media"))?;
        for e in &mut c.effects {
            assembly_project::resolve_auto_points(e, (q.settings.width, q.settings.height), dims);
        }
        let mode = edit["presentation"].as_str().unwrap_or("full_takeover");
        if !["full_takeover", "focus_pip", "pip"].contains(&mode) {
            return Err(bad(CMD, "unknown B-roll presentation"));
        }
        let (sx, sy) = (q.settings.width as f64 / dims.0 as f64, q.settings.height as f64 / dims.1 as f64);
        let scale = match edit["fit"].as_str().unwrap_or("contain") {
            "contain" => sx.min(sy),
            "cover" => sx.max(sy),
            _ => return Err(bad(CMD, "unknown B-roll fit")),
        } * 100.0;
        set(&mut c, "motion", "scale", ParamValue::Float(scale));
        let generator = Generator::BlackVideo;
        let info = assembly_media::generators::GeneratorSource::new(generator.clone(), q.settings.width, q.settings.height, q.settings.frame_rate, r.duration)
            .info()
            .clone();
        let matte = media_clip(p, q, "B-roll backdrop", MediaRef::Generator(generator), info, r, TrackKind::Video)?;
        let mut track = Track::new(TrackId(p.alloc_id()), TrackKind::Video, "Podcast B-roll backdrop".into());
        track.items.push(matte);
        q.video_tracks.push(track);
        let mut t = Track::new(TrackId(p.alloc_id()), TrackKind::Video, "Podcast B-roll".into());
        t.items.push(c);
        q.video_tracks.push(t);
        Ok(())
    })
}
fn censor(s: &mut Session, edit: &Value, overrides: &Value, package: &str) -> Result<()> {
    let r = range(edit, s.active_sequence().ok_or(EngineError::NoSequence)?)?;
    let mode = edit["treatment"].as_str().or_else(|| overrides["censorStyle"].as_str()).unwrap_or("beep");
    let presets = [
        "beep",
        "bleeplow",
        "bleepdouble",
        "static",
        "scratch",
        "airhorn",
        "trombone",
        "slidewhistle",
        "boing",
        "buzzer",
        "biterror",
        "coin",
        "register",
        "kazoo",
        "ahooga",
        "boxbell",
        "typewriter",
        "cuckoo",
        "whip",
        "foghorn",
        "harp",
        "dialup",
        "rewind",
        "squeak",
        "dolphin",
        "trainwhistle",
    ];
    let mode = if mode == "random" {
        presets[((r.start.seconds() * 1000.0).round() as usize) % presets.len()]
    } else if !presets.contains(&mode) && !["mute", "custom"].contains(&mode) {
        "beep"
    } else {
        mode
    };
    let audio = if !["mute", "beep"].contains(&mode) || overrides["censorAssets"][mode].is_string() {
        let file = overrides["censorAssets"][mode]
            .as_str()
            .or_else(|| if mode == "custom" { overrides["censorCustomPath"].as_str() } else { None })
            .ok_or_else(|| bad(CMD, format!("{mode}: import the saved panel choices with their censor asset")))?;
        let path = asset(&s.project, package, file)?;
        let source = s.media.open_file(&path, s.services.as_ref()).map_err(|e| bad(CMD, e.to_string()))?;
        if source.info().audio.is_none() || source.info().duration <= Tick::ZERO {
            return Err(bad(CMD, "censor asset has no audio"));
        }
        Some((path, source.info().clone()))
    } else {
        None
    };
    modify(s, "Apply audio censor", |p, q| {
        split(p, q, r, TrackKind::Audio);
        for t in &mut q.audio_tracks {
            for c in t.items.iter_mut().filter(|c| c.start >= r.start && c.end() <= r.end()) {
                c.enabled = false;
            }
        }
        if let Some((path, info)) = audio {
            let mut t = Track::new(TrackId(p.alloc_id()), TrackKind::Audio, "Censor SFX".into());
            let mut at = r.start;
            // Repeat a short sound only within the muted range; no change to episode duration.
            if r.duration.0 / info.duration.0 > 10000 {
                return Err(bad(CMD, "censor asset too short"));
            }
            while at < r.end() {
                let duration = info.duration.min(r.end() - at);
                let c = media_clip(p, q, "Censor SFX", MediaRef::File { path: path.clone() }, info.clone(), TimeRange::new(at, duration), TrackKind::Audio)?;
                t.items.push(c);
                at += duration;
            }
            q.audio_tracks.push(t);
        } else if mode == "beep" {
            let generator = Generator::Tone { hz: 1000.0, db: -18.0 };
            let info = assembly_media::generators::GeneratorSource::new(generator.clone(), 1, 1, q.settings.frame_rate, r.duration).info().clone();
            let item = p.add_item(
                "Censor beep",
                Label::Rose,
                ItemKind::Media(MediaClip {
                    media: MediaRef::Generator(generator),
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
            let c = p
                .make_track_item(item, TrackKind::Audio, r.start, TimeRange::new(Tick::ZERO, r.duration), q.settings.frame_rate)
                .ok_or_else(|| bad(CMD, "invalid censor range"))?;
            let mut t = Track::new(TrackId(p.alloc_id()), TrackKind::Audio, "Censor".into());
            t.items.push(c);
            q.audio_tracks.push(t);
        }
        Ok(())
    })
}

/// Union graphic intervals before framing cameras, so overlapping cards never compound a shift.
pub(crate) fn graphic_host_frames(s: &mut Session, frames: &[(f64, f64, f64)]) -> Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    let graphic_items: std::collections::BTreeSet<_> = s.project.podcast_graphics.keys().copied().collect();
    modify(s, "Frame podcast host beside graphics", |p, q| {
        for (a, b, _) in frames {
            split(
                p,
                q,
                TimeRange::from_bounds(
                    q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(*a)),
                    q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(*b)),
                ),
                TrackKind::Video,
            );
        }
        let width = q.settings.width as f64;
        for t in q
            .video_tracks
            .iter_mut()
            .filter(|t| t.enabled && !t.name.starts_with("Podcast B-roll") && !t.name.starts_with("B-roll speaker") && t.name != "Podcast backdrop")
        {
            for c in t.items.iter_mut().filter(|c| !graphic_items.contains(&c.item)) {
                let mid = (c.start + c.duration.mul_ratio(1, 2)).seconds();
                if let Some((_, _, x)) = frames.iter().rev().find(|(a, b, _)| mid >= *a && mid < *b)
                    && let Some(v) = c.effects.iter_mut().find(|e| e.effect == "motion").and_then(|e| e.params.get_mut("position"))
                {
                    v.map_values(|v| match v {
                        ParamValue::Vec2(pos) => ParamValue::Vec2(assembly_geom::Vec2::new(pos.x + width * (x - 0.5), pos.y)),
                        v => v,
                    });
                }
            }
        }
        Ok(())
    })
}
fn import_overrides(s: &mut Session, params: &Value) -> Result<Value> {
    let path = crate::podcast_sources::string(params, "path")?;
    if s.services.file_size(path).map_err(|e| bad(CMD, e.to_string()))? > 16 * 1024 * 1024 {
        return Err(bad(CMD, "override snapshot exceeds 16 MiB"));
    }
    let bytes = s.services.read_range(path, 0, 16 * 1024 * 1024 + 1).map_err(|e| bad(CMD, e.to_string()))?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(bad(CMD, "override snapshot exceeds 16 MiB"));
    }
    let raw = String::from_utf8(bytes).map_err(|e| bad(CMD, e.to_string()))?;
    let value: Value = serde_json::from_str(&raw).map_err(|e| bad(CMD, e.to_string()))?;
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let record = s.project.podcast_episodes.get(&id).ok_or_else(|| bad(CMD, "import an episode first"))?;
    if record.source_sequence.is_some() {
        return Err(bad(CMD, "import saved overrides into the source version"));
    }
    validate_overrides(&value, &document(record, "edits.json")?)?;
    s.edit("Import saved panel choices", |p, _| {
        p.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?.documents.insert("premiere-overrides.json".into(), raw.into());
        Ok(())
    })?;
    Ok(json!({"episodeId":value["episodeId"],"imported":true}))
}
pub(crate) fn validate_overrides(value: &Value, sheet: &Value) -> Result<()> {
    if !value.is_object()
        || value["version"] != 1
        || value["episodeId"].as_str().is_none_or(|id| id.trim().is_empty() || id.len() > 4096)
        || value["episodeId"] != sheet["episode"]["id"]
    {
        return Err(bad(CMD, "saved panel choices version or episode identity does not match"));
    }
    validate_override_tree(value, 0)?;
    for key in [
        "layout",
        "sidebarStyle",
        "shotBackgrounds",
        "hostBrollOverride",
        "brollChosen",
        "brollAdded",
        "brollStatus",
        "censorAssets",
        "cameraSwitch",
        "graphicsTriage",
        "censorDictionary",
    ] {
        if value.get(key).is_some_and(|v| !v.is_object()) {
            return Err(bad(CMD, format!("{key} must be an object")));
        }
    }
    for key in ["feeds", "shotPlan"] {
        if value.get(key).is_some_and(|v| !v.is_array()) {
            return Err(bad(CMD, format!("{key} must be an array")));
        }
    }
    if value.get("activeComp").is_some_and(|v| v != "layout" && v != "shots") {
        return Err(bad(CMD, "unknown active composition"));
    }
    if value.get("shotMode").is_some_and(|v| v != "auto" && v != "grid" && v != "manual") {
        return Err(bad(CMD, "unknown shot mode"));
    }
    if value.get("censorStyle").is_some_and(|v| v.as_str().is_none_or(|s| s.is_empty() || s.len() > 128)) {
        return Err(bad(CMD, "invalid censor style"));
    }
    for key in ["brollChosen", "brollAdded"] {
        if let Some(map) = value[key].as_object()
            && map.values().any(|v| v.as_u64().is_none_or(|n| n > 9_007_199_254_740_991))
        {
            return Err(bad(CMD, format!("{key} must contain nonnegative candidate indices")));
        }
    }
    if let Some(map) = value["censorAssets"].as_object()
        && map.values().any(|v| v.as_str().is_none_or(|p| p.is_empty() || p.len() > 4096 || p.contains('\0')))
    {
        return Err(bad(CMD, "invalid censor asset path"));
    }
    for key in ["status", "style", "placed", "promoted", "brollForced", "hostPlaced", "removedWithCut"] {
        if value["graphicsTriage"].get(key).is_some_and(|v| !v.is_object()) {
            return Err(bad(CMD, format!("graphicsTriage.{key} must be an object")));
        }
    }
    if let Some(map) = value["graphicsTriage"]["status"].as_object()
        && map.values().any(|v| v != "proposed" && v != "approved" && v != "dismissed")
    {
        return Err(bad(CMD, "unknown graphics triage status"));
    }
    Ok(())
}
fn validate_override_tree(value: &Value, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(bad(CMD, "saved panel choices nesting exceeds 32 levels"));
    }
    match value {
        Value::Array(rows) => {
            if rows.len() > 50_000 {
                return Err(bad(CMD, "saved panel choices collection exceeds 50000 entries"));
            }
            for row in rows {
                validate_override_tree(row, depth + 1)?;
            }
        }
        Value::Object(map) => {
            if map.len() > 50_000 {
                return Err(bad(CMD, "saved panel choices collection exceeds 50000 entries"));
            }
            for row in map.values() {
                validate_override_tree(row, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}
fn broll(s: &mut Session, record: &assembly_project::PodcastEpisode, overrides: &Value) -> Result<Vec<String>> {
    let mut applied = vec![];
    for name in ["broll-host.json", "broll-suggestions.json"] {
        let doc = document(record, name)?;
        let list = doc["suggestions"].as_array().or_else(|| doc["shots"].as_array());
        for row in list.into_iter().flatten() {
            let key = crate::podcast_sources::string(row, "id")?;
            let host = name == "broll-host.json" || row["origin"] == "host";
            let ov = &overrides["hostBrollOverride"][key];
            if ov["dismissed"] == true || overrides["brollStatus"][key] == "skipped" || overrides["brollStatus"][key] == "dismissed" {
                continue;
            }
            let chosen = if host {
                row["chosen"].as_u64().unwrap_or(0)
            } else {
                let Some(n) = overrides["brollChosen"][key].as_u64().or_else(|| overrides["brollAdded"][key].as_u64()) else { continue };
                n
            };
            let candidate = row["candidates"].get(chosen as usize).unwrap_or(&Value::Null);
            let file = candidate["assetPath"]
                .as_str()
                .or_else(|| row["asset"].as_str())
                .ok_or_else(|| bad(CMD, format!("{key}: selected B-roll needs a local asset")))?;
            let start = ov["start"]
                .as_f64()
                .or_else(|| row["span"]["start"].as_f64())
                .or_else(|| row["start"].as_f64())
                .or_else(|| row["hostAt"].as_f64())
                .unwrap_or(0.0);
            let end = ov["end"].as_f64().or_else(|| row["span"]["end"].as_f64()).or_else(|| row["end"].as_f64()).unwrap_or(start + 10.0);
            let mode = ov["presentation"]
                .as_str()
                .or_else(|| row["presentation"]["mode"].as_str())
                .or_else(|| row["presentation"].as_str())
                .unwrap_or("full_takeover");
            if mode == "scene_artifact" {
                continue;
            }
            let fit = ov["fit"].as_str().or_else(|| row["presentation"]["fit"].as_str()).unwrap_or("contain");
            let corner = ov["corner"].as_str().or_else(|| row["presentation"]["pip"]["corner"].as_str()).unwrap_or("br");
            let edit = json!({"start":start,"end":end,"label":key,"media":{"file":file},"presentation":mode,"fit":fit,"corner":corner});
            insert(s, &edit, &record.package_path)?;
            applied.push(format!("B-roll {key}"));
        }
    }
    Ok(applied)
}
fn apply(s: &mut Session, params: &Value) -> Result<Value> {
    apply_selected(s, params, false)
}
fn apply_selected(s: &mut Session, params: &Value, audio_only: bool) -> Result<Value> {
    crate::podcast_sources::atomic(s, "Apply saved podcast decisions", |work| {
        let original = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let sources = crate::podcast_sources::sources(work, original)?;
        let mut result = crate::podcast_episode::create_version(work, true)?;
        let id = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let record = work.project.podcast_episodes.get(&id).cloned().ok_or(EngineError::NoSequence)?;
        let mut sheet = document(&record, "edits.json")?;
        let overrides = document(&record, "premiere-overrides.json")?;
        if record.documents.contains_key("premiere-overrides.json") {
            validate_overrides(&overrides, &sheet)?;
            for key in ["layout", "feeds", "shotPlan", "shotBackgrounds", "activeComp", "shotMode"] {
                if let Some(v) = overrides.get(key) {
                    sheet[key] = v.clone();
                }
            }
            sheet["_nativeStyle"] = overrides["sidebarStyle"].clone();
            sheet["_nativeCameraSwitch"] = overrides["cameraSwitch"].clone();
        }
        let mut applied = vec![];
        let mut retained = vec![];
        let mut ranges = record.applied_cuts.clone();
        if !audio_only {
            derive_shots(&mut sheet, &document(&record, "transcript.json")?, work.active_sequence().ok_or(EngineError::NoSequence)?.duration().seconds())?;
            let count = shots(work, &sheet, &sources, &record.package_path)?;
            if count > 0 {
                applied.push(format!("{count} camera shots"));
            }
        }
        for edit in sheet["edits"].as_array().into_iter().flatten().filter(|e| e["status"] == "approved") {
            if audio_only && !matches!(edit["kind"].as_str(), Some("cut" | "censor")) {
                continue;
            }
            let key = edit["id"].as_str().unwrap_or("unnamed");
            match edit["kind"].as_str().unwrap_or("") {
                "cut" => continue,
                "punch_in" => punch(work, edit, &sources, &sheet)?,
                "insert" if edit["media"]["file"].is_string() => insert(work, edit, &record.package_path)?,
                "censor" if edit["treatment"].as_str().or_else(|| overrides["censorStyle"].as_str()) == Some("cut") => {
                    ranges.push(range(edit, work.active_sequence().ok_or(EngineError::NoSequence)?)?)
                }
                "censor" => censor(work, edit, &overrides, &record.package_path)?,
                _ => {
                    retained.push(format!("{key}: {} retained as a reference marker", edit["kind"].as_str().unwrap_or("unknown")));
                    continue;
                }
            }
            applied.push(key.to_string());
        }
        if !audio_only {
            applied.extend(broll(work, &record, &overrides)?);
            let (graphics, not_converted) = crate::podcast_templates::apply(work, &record)?;
            applied.extend(graphics);
            retained.extend(not_converted);
        }
        ranges = assembly_edit::transcript::merge_ranges(ranges);
        let removed = Tick(ranges.iter().map(|r| r.duration.0).sum());
        if removed >= work.active_sequence().ok_or(EngineError::NoSequence)?.duration() {
            return Err(bad(CMD, "decisions remove the entire episode"));
        }
        let media = work.media.clone();
        modify(work, "Ripple saved cuts", |p, q| {
            crate::podcast_episode::ripple(p, q, &ranges, &media, !q.video_tracks.iter().all(|t| t.items.is_empty()))?;
            crate::podcast_episode::smooth_cuts(p, q, &record, &ranges)?;
            let record = p.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?;
            record.applied_cuts = ranges.clone();
            record.applied_decisions = applied.clone();
            record.warnings.retain(|w| !w.starts_with("Source timeline:"));
            record.warnings.extend(retained.clone());
            Ok(())
        })?;
        if let Some(value) = params.get("captions").filter(|_| !audio_only) {
            let captions = value.as_bool().ok_or_else(|| bad(CMD, "captions must be boolean"))?;
            if captions {
                work.execute("transcript.createCaptions", json!({"maxChars":42,"lines":2,"name":"Podcast captions"}))?;
                applied.push("Podcast captions".into());
                work.edit("Record captions", |p, _| {
                    p.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?.applied_decisions = applied.clone();
                    Ok(())
                })?;
            }
        }
        result["removedSeconds"] = json!(removed.seconds());
        result["appliedDecisions"] = json!(applied);
        result["retained"] = json!(retained);
        Ok(result)
    })
}
pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "podcast.episode.importOverrides",
            label: "Import saved panel choices…",
            menu: &["File"],
            shortcut: None,
            params: "{path: string} episode-specific saved panel choices",
            enabled: always,
            run: import_overrides,
            journal: true,
        },
        CommandSpec {
            id: CMD,
            label: "Apply saved podcast decisions",
            menu: &[],
            shortcut: None,
            params: "{captions?: boolean} creates a separate edited version",
            enabled: always,
            run: apply,
            journal: true,
        },
    ]
}

/// Prepare an in-place censor/punch preview in an isolated project snapshot.
/// Native playback uses this snapshot; saving and history always use the real Session.
pub fn preview_one(s: &Session, id: &str, context: f64) -> Result<(std::sync::Arc<Project>, Vec<TimeRange>, Vec<TimeRange>, String)> {
    if !context.is_finite() || !(0.1..=30.0).contains(&context) {
        return Err(bad(CMD, "Invalid preview context"));
    }
    let sequence = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| bad(CMD, "Import an episode first"))?;
    if record.source_sequence.is_some() {
        return Err(bad(CMD, "Review the original recording"));
    }
    let sheet = document(record, "edits.json")?;
    let edit = sheet["edits"].as_array().and_then(|v| v.iter().find(|e| e["id"] == id)).ok_or_else(|| bad(CMD, "Unknown preview decision"))?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let range = range(edit, q)?;
    let a = (range.start - Tick::from_seconds_f64(context)).max(Tick::ZERO);
    let b = (range.end() + Tick::from_seconds_f64(context)).min(q.duration());
    let mapped = crate::podcast_episode::preview_source_range(s, sequence, TimeRange::from_bounds(a, b))?;
    if mapped.start != a {
        return Err(bad(CMD, "This preview needs the original recording at its original timeline position"));
    }
    let before = vec![TimeRange::from_bounds(a, b)];
    let mut after = before.clone();
    let mut work = Session::new(s.services.clone());
    work.project = s.project.clone();
    work.state = s.state.clone();
    work.media = s.media.clone();
    work.prefs = s.prefs.clone();
    work.markers_enabled = s.markers_enabled;
    let overrides = document(record, "premiere-overrides.json")?;
    let label = match edit["kind"].as_str() {
        Some("punch_in") => {
            let sources = crate::podcast_sources::sources(s, sequence)?;
            punch(&mut work, edit, &sources, &sheet)?;
            "AFTER · punched in"
        }
        Some("censor") => {
            let treatment = edit["treatment"].as_str().or_else(|| overrides["censorStyle"].as_str()).unwrap_or("beep");
            if treatment == "cut" {
                after.clear();
                if a < range.start {
                    after.push(TimeRange::from_bounds(a, range.start));
                }
                if range.end() < b {
                    after.push(TimeRange::from_bounds(range.end(), b));
                }
            } else {
                censor(&mut work, edit, &overrides, &record.package_path)?;
            }
            "AFTER · censored"
        }
        _ => return Err(bad(CMD, "This decision has no native before/after treatment")),
    };
    Ok((work.project, before, after, label.into()))
}
