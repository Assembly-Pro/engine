//! `sequence.makeShort`: one vertical (or square) short from a source range in one call and one Undo,
//! instead of new sequence + place + scale + position + captions + check (about 7 calls per short).
//! Built from those commands; returns what was said and the check findings, so the AI only looks once.
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, str_p};
use crate::{Result, Session};

const CMD: &str = "sequence.makeShort";
/// Social apps draw their own buttons and text over the bottom and top of a 9:16 frame: captions closer
/// to the edge than this (share of the frame height) are hidden under them.
const UI_BOTTOM: f32 = 0.15;
const UI_TOP: f32 = 0.10;

fn make_short(s: &mut Session, p: &Value) -> Result<Value> {
    let item = p.get("item").and_then(Value::as_u64).map(assembly_project::ItemId).ok_or_else(|| bad(CMD, "need `item` (a video in the project)"))?;
    let secs = |k: &str| p.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0);
    let (start, end) =
        (secs("start").ok_or_else(|| bad(CMD, "need `start` (source seconds)"))?, secs("end").ok_or_else(|| bad(CMD, "need `end` (source seconds)"))?);
    if end <= start || end - start > 600.0 {
        return Err(bad(CMD, "`end` must be after `start`, at most 10 minutes later"));
    }
    let video =
        s.project.item(item).and_then(|i| i.as_media()).and_then(|m| m.info.video.clone()).ok_or_else(|| bad(CMD, "`item` is not a video in the project"))?;
    let (sw, sh) = (f64::from(video.width.max(1)), f64::from(video.height.max(1)));
    // `into`: lay this short out on an existing sequence (several shorts on one timeline), at `at`
    // seconds (default: its end), instead of making a new sequence
    let into = p.get("into").and_then(Value::as_u64).map(assembly_project::ItemId);
    let into_size = match into {
        Some(id) => Some(
            s.project
                .sequence(id)
                .map(|q| (q.settings.width, q.settings.height))
                .ok_or_else(|| bad(CMD, format!("`into`: item {} is not a sequence", id.0)))?,
        ),
        None => None,
    };
    let at = match p.get("at") {
        None => None,
        Some(v) => Some(v.as_f64().filter(|x| x.is_finite() && *x >= 0.0).ok_or_else(|| bad(CMD, "`at` is seconds on the sequence (0 or more)"))?),
    };
    let aspect = str_p(p, "aspect").unwrap_or("9:16");
    let (w, h) = match (into_size, aspect) {
        (Some(size), _) => size,
        (None, "9:16") => (1080u32, 1920u32),
        (None, "4:5") => (1080, 1350),
        (None, "1:1") => (1080, 1080),
        (None, a) => return Err(bad(CMD, format!("unknown aspect `{a}` (9:16, 4:5, 1:1)"))),
    };
    let aspect = if into_size.is_some() { if w * 16 == h * 9 { "9:16" } else { "" } } else { aspect };
    let (fw, fh) = (f64::from(w), f64::from(h));
    let cover = (fw / sw).max(fh / sh) * 100.0;
    let scale = match p.get("scale") {
        None => cover,
        Some(v) => v.as_f64().filter(|x| x.is_finite() && (1.0..=2000.0).contains(x)).ok_or_else(|| bad(CMD, "`scale` is a percent, 1–2000"))?,
    };
    // `focus`: the source pixel to keep in the middle (the speaker's face); "auto": Reframe follows the subject.
    let focus = match p.get("focus") {
        None => None,
        Some(Value::String(a)) if a == "auto" || a == "speaker" => None,
        Some(v) => Some(
            [v.get(0).and_then(Value::as_f64), v.get(1).and_then(Value::as_f64)]
                .into_iter()
                .collect::<Option<Vec<f64>>>()
                .filter(|a| a.iter().all(|x| x.is_finite()))
                .ok_or_else(|| bad(CMD, "`focus` is [x, y] in source pixels, \"speaker\" or \"auto\""))?,
        ),
    };
    let auto = p.get("focus").and_then(Value::as_str) == Some("auto");
    let speaker = p.get("focus").and_then(Value::as_str) == Some("speaker");
    let captions = match p.get("captions") {
        None => Some("vertical"),
        Some(Value::Bool(false)) => None,
        Some(Value::String(c)) => Some(c.as_str()),
        Some(v) => return Err(bad(CMD, format!("`captions` is a preset (social, karaoke, subtitle) or false, not {v}"))),
    };
    let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| format!("Short {start:.0}-{end:.0}s"));
    let fps = p.get("fps").cloned().unwrap_or(json!(30));
    let mut findings: Vec<String> = vec![];
    // Whole words: an edge inside a word moves out to the word's edge, so no word is cut off.
    let asked = (start, end);
    let (mut start, mut end) = asked;
    if let Some(tr) = crate::transcript::media_item(s, item).and_then(|m| s.project.transcripts.get(&m)) {
        for w in &tr.words {
            let (a, b) = (w.start.seconds(), w.end.seconds());
            if a < start && start < b {
                start = a;
            }
            if a < end && end < b {
                end = b;
            }
        }
    }
    if (start, end) != asked {
        findings.push(format!("Cut: moved out to whole words, {start:.2}-{end:.2}s"));
    }
    // A short opens on the start of a sentence: forward to the next one when it stands alone, else back,
    // with the line before it (at most 4 s) when it leans on that one ("so ...", "he ...");
    // `sentenceStart: false` keeps the asked start (the warning stays).
    if let Some(t) = crate::transcript::media_item(s, item).and_then(|m| s.project.transcripts.get(&m)) {
        let said: Vec<crate::talk::Said> = t
            .words
            .iter()
            .map(|w| crate::talk::Said {
                text: &w.text,
                start: w.start,
                end: w.end,
                speaker: w.speaker.and_then(|n| t.speakers.get(n as usize)).map(|sp| sp.name.as_str()),
            })
            .collect();
        let at = assembly_time::Tick::from_seconds_f64(start);
        if let Some(i) = said.iter().position(|w| w.end > at && w.start.seconds() < end) {
            let until = assembly_time::Tick::from_seconds_f64(end);
            let o = crate::talk::short_opening(&said, i, until, assembly_time::Tick::from_seconds_f64(15.0));
            let apply = p.get("sentenceStart") != Some(&json!(false));
            if let Some(note) = opening_note(&said, i, &o, start, apply) {
                if o.index != i && apply {
                    let lead = crate::talk::lead_in(&said, o.index).seconds();
                    start = if o.forward { lead.max(start) } else { lead.min(start) };
                }
                findings.insert(0, note);
            }
        }
        // say what the opening did to the length, so nobody rebuilds the short to find out
        let (len, want) = (end - start, asked.1 - asked.0);
        if (len - want).abs() >= 0.5 {
            let how = if len > want { "longer" } else { "shorter" };
            findings.insert(
                1.min(findings.len()),
                format!(
                    "Length: {len:.1}s, {:.1}s {how} than asked ({want:.1}s) because of the opening; the rest is as picked. To keep the asked length trim the end (sequence.rippleDelete), no rebuild needed",
                    (len - want).abs()
                ),
            );
        }
    }
    let r = crate::podcast_sources::atomic(s, "Make Short", |work| {
        let seq = match into {
            Some(id) => {
                work.state.active_sequence = Some(id);
                json!(id.0)
            }
            None => work.execute("file.newSequence", json!({"name": name, "width": w, "height": h, "fps": fps}))?["sequence"].clone(),
        };
        let at = at.unwrap_or_else(|| if into.is_some() { work.active_sequence().map_or(0.0, |q| q.duration().seconds()) } else { 0.0 });
        // the edges already on a shared sequence stay where they are
        let skip = match into {
            Some(id) => crate::edit_list::edit_list(work, &json!({"sequence": id.0})).map(|l| crate::audio_snap::join_keys(&l)).unwrap_or_default(),
            None => Default::default(),
        };
        let placed = work.execute(
            "timeline.place",
            json!({"item": item.0, "track": "V1", "audioTrack": "A1", "seconds": at, "insert": false, "sourceInSeconds": start, "durationSeconds": end - start}),
        )?;
        let clip = placed["clips"].get(0).cloned().ok_or_else(|| bad(CMD, "the clip was not placed"))?;
        // the short's first in and last out land on clean points of the sound (audio_snap), like any cut;
        // `snap: false` keeps the asked edges. On a shared sequence only this short's edges move.
        let (mut start, mut end) = (start, end);
        if let (Some(id), true) = (seq.as_u64().map(assembly_project::ItemId), p.get("snap") != Some(&json!(false))) {
            let r = crate::audio_snap::snap_sequence(work, id, &skip)?;
            if r.edges > 0 {
                let c = clip.as_u64().map(assembly_project::ClipId);
                if let Some(c) = work.active_sequence().and_then(|q| q.video_tracks.first()?.items.iter().find(|x| Some(x.id) == c).cloned()) {
                    (start, end) = (c.source_in.seconds(), (c.source_in + c.duration).seconds());
                    findings.push(format!("Edges: on clean points of the sound, source {start:.2}-{end:.2}s"));
                }
            }
        }
        // "speaker": one piece per camera shot, each framed on whoever moves most in it (the talker)
        let mut shots = if speaker { talker_shots(work, item, start, end, (fw / fh) / (sw / sh)) } else { vec![] };
        // a camera change a few frames before the end (the air after the last word reaches the next shot): the
        // short ends at that change when the sound there is a pause, so the other camera does not flash at the end
        if let [.., (t_last, _)] = shots[..]
            && shots.len() >= 2
        {
            let fps = work.sequence_rate().as_f64();
            let n = ((end - t_last) * fps).round() as i64;
            if n > 0 && (n as f64) < crate::qc::SHORT_CLIP_FRAMES && crate::audio_snap::measured_clean(work, item, t_last, false) {
                work.execute("timeline.trim", json!({"clip": clip, "edge": "out", "mode": "ripple", "deltaFrames": -n, "linked": true}))?;
                end -= n as f64 / fps;
                shots.pop();
                findings.push(format!("End: on the camera change, {n} frame(s) earlier (in the pause after the last word), so the next shot does not flash"));
            }
        }
        if speaker && !shots.is_empty() {
            let k = cover / 100.0;
            let mx = ((sw * k - fw) / 2.0).max(0.0);
            let rate = work.sequence_rate();
            let seq_t = |src: f64| rate.snap_nearest(assembly_time::Tick::from_seconds_f64(at + src - start));
            // picture and sound are cut together: each piece stays linked to its sound (trims, ripple deletes and
            // moves keep them in sync)
            for &(t0, _) in shots.iter().skip(1) {
                let t = seq_t(t0);
                let piece = work.active_sequence().and_then(|q| q.video_tracks.first()?.items.iter().find(|c| c.start < t && t < c.end()).map(|c| c.id.0));
                if let Some(c) = piece {
                    work.execute("timeline.razor", json!({"time": t.0, "clip": c, "linked": true}))?;
                }
            }
            let (a, b) = (seq_t(start), seq_t(end));
            let pieces: Vec<(u64, f64, f64)> = work
                .active_sequence()
                .and_then(|q| q.video_tracks.first())
                .map(|t| t.items.iter().filter(|c| c.start >= a && c.start < b).map(|c| (c.id.0, c.start.seconds() - at, c.end().seconds() - at)).collect())
                .unwrap_or_default();
            let mut list = vec![];
            for (n, (id, p0, p1)) in pieces.iter().enumerate() {
                let x = shots.get(n).map_or(0.5, |s| s.1);
                let px = fw / 2.0 - ((x - 0.5) * sw * k).clamp(-mx, mx);
                work.execute("effects.setParam", json!({"clip": id, "effect": "motion", "param": "scale", "value": cover}))?;
                work.execute("effects.setParam", json!({"clip": id, "effect": "motion", "param": "position", "value": [px, fh / 2.0]}))?;
                list.push(format!("clip {id} {p0:.1}-{p1:.1}s x {:.0}%", x * 100.0));
            }
            findings.push(format!(
                "Framing: {} camera shot(s), each framed on whoever moves most (the talker): {}. To move one: effects.setParam clip=ID effect=motion param=position value=[X, {:.0}], X = {:.0} - {:.2} x (x = percent across the source picture)",
                pieces.len(),
                list.join(", "),
                fh / 2.0,
                fw / 2.0 + sw * k / 2.0,
                sw * k / 100.0
            ));
        } else if auto || speaker {
            // Reframe covers the frame by itself (Motion stays at 100 %, or it would zoom twice)
            work.execute("effects.setParam", json!({"clip": clip, "effect": "motion", "param": "scale", "value": 100.0}))?;
            work.execute("effects.apply", json!({"clips": [clip], "effect": "reframe"}))?;
        } else {
            let k = scale / 100.0;
            // Keep the scaled source covering the frame: the focus moves as far as the picture allows.
            let (mx, my) = (((sw * k - fw) / 2.0).max(0.0), ((sh * k - fh) / 2.0).max(0.0));
            let (dx, dy) = focus.as_deref().map_or((0.0, 0.0), |f| ((f[0] - sw / 2.0) * k, (f[1] - sh / 2.0) * k));
            if dx.abs() > mx + 0.5 || dy.abs() > my + 0.5 {
                findings.push(
                    format!("Reframe: focus kept inside the picture (moved by {:.0}, {:.0} px); zoom in (`scale`) to centre it", dx.abs() - mx, dy.abs() - my)
                        .replace("-0", "0"),
                );
            }
            if scale + 1e-6 < cover {
                findings.push(format!("Reframe: scale {scale:.0}% leaves black edges; at least {cover:.0}% fills the {aspect} frame"));
            }
            work.execute("effects.setParam", json!({"clip": clip, "effect": "motion", "param": "scale", "value": scale}))?;
            work.execute(
                "effects.setParam",
                json!({"clip": clip, "effect": "motion", "param": "position", "value": [fw / 2.0 - dx.clamp(-mx, mx), fh / 2.0 - dy.clamp(-my, my)]}),
            )?;
        }
        let words = crate::transcript::sequence_words(work);
        let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        let mut n = 0;
        match captions {
            Some(_) if words.is_empty() => findings.push("Captions: none, the item has no transcript (import one first: transcript.set)".into()),
            Some(preset) => {
                let mut q = json!({"preset": preset});
                for k in ["highlight", "style", "maxWords", "maxChars", "lines"] {
                    if let Some(v) = p.get(k) {
                        q[k] = v.clone();
                    }
                }
                n = work.execute("transcript.createCaptions", q)?["captions"].as_u64().unwrap_or(0);
                // Captions hold at least a second, so the last one can outlast the video: end it with the clip.
                let span = work.active_sequence().and_then(|q| {
                    let id = assembly_project::ClipId(clip.as_u64()?);
                    let t = q.video_tracks.first()?;
                    let c = t.items.iter().find(|c| c.id == id)?;
                    // a short cut into camera shots: up to the end of its last piece
                    let last = assembly_time::Tick::from_seconds_f64(c.start.seconds() + end - start - 0.01);
                    let stop = t.items.iter().filter(|x| x.start >= c.start && x.start < last).map(|x| x.end()).max().unwrap_or(c.end());
                    Some((c.start, stop))
                });
                let q = seq.as_u64().and_then(|id| std::sync::Arc::make_mut(&mut work.project).sequence_mut(assembly_project::ItemId(id)));
                if let (Some((begin, stop)), Some(q)) = (span, q) {
                    // (on a shared sequence: only this short's captions; the others keep theirs)
                    let shared = into.is_some();
                    for t in &mut q.caption_tracks {
                        t.captions.retain(|c| shared || c.start < stop);
                        for c in t.captions.iter_mut().filter(|c| c.start >= begin && c.start < stop) {
                            c.duration = c.duration.min(stop - c.start);
                            c.crop_words(assembly_time::Tick::ZERO, c.duration);
                        }
                    }
                }
                if let Some(st) = work.active_sequence().and_then(|q| q.caption_tracks.first()).map(|t| &t.style) {
                    use assembly_project::CaptionAnchor as A;
                    let low = match (st.y, st.anchor) {
                        (Some(y), _) => (y > 1.0 - UI_BOTTOM).then_some("bottom").or((y < UI_TOP).then_some("top")),
                        (None, A::Bottom) => (st.margin < UI_BOTTOM).then_some("bottom"),
                        (None, A::Top) => (st.margin < UI_TOP).then_some("top"),
                        (None, A::Middle) => None,
                    };
                    if let (Some(edge), true) = (low, aspect == "9:16") {
                        findings.push(format!("Captions: too close to the {edge} edge, under the app's buttons; style {{margin: 0.2}} or {{y: 0.7}}"));
                    }
                }
            }
            None => {}
        }
        // `hook`: the hook title over the first seconds, at the top (clear of the face and the captions).
        if let Some(hook) = str_p(p, "hook").map(str::trim).filter(|h| !h.is_empty()) {
            let look = str_p(p, "look").unwrap_or("auto");
            work.execute("graphics.make.title", json!({"title": hook, "start": 0.0, "duration": (end - start).clamp(0.5, 4.0), "look": look}))?;
        }
        let qc = work.execute("qc.sequence", json!({}))?;
        let mut lines: Vec<String> = qc["findings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        // a face the crop cuts off is moved into the frame here (framing mechanics, as the talker framing above)
        let faces: Vec<String> =
            lines.iter().filter_map(|l| l.strip_prefix('[')?.split(']').next().filter(|id| id.starts_with("face-")).map(str::to_string)).collect();
        if !faces.is_empty() {
            let fixed = work.execute("qc.fix", json!({"ids": faces}))?;
            let done: Vec<String> = fixed["fixed"].as_array().into_iter().flatten().filter_map(|d| Some(d.as_str()?.split(':').next()?.to_string())).collect();
            if !done.is_empty() {
                lines.retain(|l| !done.iter().any(|id| l.starts_with(&format!("[{id}]"))));
                lines.push(format!("Faces: {} cut off by the crop, moved into the frame", done.len()));
            }
        }
        findings.extend(lines);
        Ok(json!({"sequence": seq, "clip": clip, "captions": n, "text": text, "source": [start, end]}))
    })?;
    if let Some(id) = r["sequence"].as_u64().filter(|_| into.is_none()) {
        s.events.push(crate::Event::OpenSequence(assembly_project::ItemId(id)));
    }
    let mut r = r;
    r["findings"] = json!(findings);
    Ok(r)
}

/// The picture clip of `clip` (itself, or the video clip linked to it) on the open sequence.
fn picture_clip(s: &Session, clip: u64) -> Option<assembly_project::TrackItem> {
    let q = s.active_sequence()?;
    let link = q.video_tracks.iter().chain(q.audio_tracks.iter()).flat_map(|t| t.items.iter()).find(|c| c.id.0 == clip)?.link;
    q.video_tracks.iter().flat_map(|t| t.items.iter()).find(|c| c.id.0 == clip || (link.is_some() && c.link == link)).cloned()
}

/// The source span (seconds) the picture of `clip` shows, before a trim ([`frame_gained`]).
pub(crate) fn picture_span(s: &Session, clip: u64) -> Option<(f64, f64)> {
    picture_clip(s, clip).map(|c| (c.source_in.seconds(), c.source_out().seconds()))
}

/// A clip of a short framed shot by shot (filled to the frame, the picture wider than the frame) was lengthened
/// from source span `before`: the part it gained is cut at each camera change in it and each other shot is framed
/// on whoever moves most, as the short's own shots are ([`talker_shots`]); a gained part of the same shot keeps
/// the clip's framing. One line when it framed something.
pub(crate) fn frame_gained(s: &mut Session, clip: u64, before: (f64, f64)) -> Result<Option<String>> {
    let Some(c) = picture_clip(s, clip) else { return Ok(None) };
    let (a, b) = (c.source_in.seconds(), c.source_out().seconds());
    let edge_in = a < before.0 - 0.1;
    if !(edge_in || b > before.1 + 0.1) || c.speed != 1.0 || c.reverse {
        return Ok(None);
    }
    let Some(q) = s.active_sequence() else { return Ok(None) };
    let (fw, fh) = (f64::from(q.settings.width), f64::from(q.settings.height));
    let Some(v) = s.project.item(c.item).and_then(|i| i.as_media()).and_then(|m| m.info.video.clone()) else { return Ok(None) };
    let (sw, sh) = (f64::from(v.width.max(1)), f64::from(v.height.max(1)));
    let cover = (fw / sw).max(fh / sh) * 100.0;
    let motion = c.effects.iter().find(|e| e.effect == "motion");
    let scale = motion.and_then(|m| m.param("scale")).and_then(|p| p.value.as_f64()).unwrap_or(100.0);
    let y = motion.and_then(|m| m.param("position")).and_then(|p| p.value.as_vec2()).map_or(fh / 2.0, |p| p.y);
    // only a short's crop: the picture filled to a narrower frame
    if fw / fh > 0.9 * sw / sh || (scale - cover).abs() > 1.0 {
        return Ok(None);
    }
    let fps = s.sequence_rate().as_f64();
    // the gained part, with half a second of the old one (a camera change right at the old edge counts)
    let (g0, g1) = if edge_in { (a, (before.0 + 0.5).min(b)) } else { ((before.1 - 0.5).max(a), b) };
    let shots = talker_shots(s, c.item, g0, g1, (fw / fh) / (sw / sh));
    // camera changes inside the gained part (to the frame of the old edge)
    let edge = if edge_in { before.0 } else { before.1 };
    let changes: Vec<f64> = shots.iter().skip(1).map(|x| x.0).filter(|t| if edge_in { *t < edge + 2.0 / fps } else { *t > edge - 2.0 / fps }).collect();
    if changes.is_empty() {
        return Ok(None);
    }
    let rate = s.sequence_rate();
    let seq_t = |src: f64| rate.snap_nearest(assembly_time::Tick::from_seconds_f64(c.start.seconds() + src - a));
    let cuts: Vec<assembly_time::Tick> = changes.iter().map(|t| seq_t(*t)).collect();
    for t in &cuts {
        let piece = s
            .active_sequence()
            .and_then(|q| q.video_tracks.iter().flat_map(|tr| tr.items.iter()).find(|x| x.item == c.item && x.start < *t && *t < x.end()).map(|x| x.id.0));
        if let Some(id) = piece {
            s.execute("timeline.razor", json!({"time": t.0, "clip": id, "linked": true}))?;
        }
    }
    // the new shots: before the last change (edge in) or after the first (edge out)
    let (lo, hi) = if edge_in { (seq_t(a), cuts[cuts.len() - 1]) } else { (cuts[0], seq_t(b)) };
    let k = scale / 100.0;
    let mx = ((sw * k - fw) / 2.0).max(0.0);
    let pieces: Vec<(u64, f64)> = s
        .active_sequence()
        .map(|q| {
            q.video_tracks
                .iter()
                .flat_map(|tr| tr.items.iter())
                .filter(|x| x.item == c.item && x.start >= lo && x.start < hi)
                .map(|x| (x.id.0, x.source_in.seconds()))
                .collect()
        })
        .unwrap_or_default();
    let mut said = vec![];
    for (id, src) in &pieces {
        let x = shots.iter().rev().find(|sh| sh.0 <= src + 0.5 / fps).map_or(0.5, |sh| sh.1);
        let px = fw / 2.0 - ((x - 0.5) * sw * k).clamp(-mx, mx);
        s.execute("effects.setParam", json!({"clip": id, "effect": "motion", "param": "position", "value": [px, y]}))?;
        said.push(format!("clip {id} x {:.0}%", x * 100.0));
    }
    Ok(Some(format!("Framing: the added part holds {} other camera shot(s), cut there and framed on the talker: {}", pieces.len(), said.join(", "))))
}

/// Frames per second read to find camera changes and who moves (the cut points are then found to the frame).
const SHOT_STEP: f64 = 1.0 / 6.0;
#[cfg(test)]
thread_local! {
    /// Tests: the camera shots of any source, `(seconds after the short's start, x)` (no frames read).
    pub(crate) static TEST_SHOTS: std::cell::RefCell<Option<Vec<(f64, f64)>>> = const { std::cell::RefCell::new(None) };
}

/// Longest side of the frames read (speed; motion and shot changes need no detail).
const SHOT_WIDTH: f64 = 160.0;

/// The camera shots of source `[start, end)` (media seconds) and where to frame each one: `(shot start, x)`,
/// x = the middle of the window of width `crop` (a share of the source width) where the picture moves most,
/// as a share of the source width. In a talk the talker moves most (mouth, hands); a screen or a bright
/// monitor does not. Empty when the item has no picture to read.
pub(crate) fn talker_shots(s: &Session, item: assembly_project::ItemId, start: f64, end: f64, crop: f64) -> Vec<(f64, f64)> {
    #[cfg(test)]
    if let Some(v) = TEST_SHOTS.with(|t| t.borrow().clone()) {
        return v.into_iter().map(|(t, x)| (start + t, x)).filter(|(t, _)| *t < end).collect();
    }
    use assembly_media::FrameRequest;
    use assembly_time::Tick;
    let Some(src) = s.media.private_full_res_source(&s.project, item, &*s.services) else { return vec![] };
    let Some(v) = src.info().video.clone() else { return vec![] };
    let fps = v.frame_rate.sane().as_f64();
    let scale = (SHOT_WIDTH / f64::from(v.width.max(v.height).max(1))).min(1.0) as f32;
    let read = |src: &assembly_media::SharedSource, t: f64| -> Option<(Vec<u8>, Vec<f32>, usize, usize)> {
        let f = src.video_frame(FrameRequest { time: Tick::from_seconds_f64(t), scale }).ok()?;
        // a source may hand back the whole picture whatever the scale asked (a 4K frame: 33 MB, kept per sample)
        let max_w = (SHOT_WIDTH * f64::from(f.width) / f64::from(f.width.max(f.height).max(1))).round().max(1.0) as u32;
        let (rgba, w, h) = crate::source_facts::shrink(&f.to_rgba8(), f.width, f.height, max_w);
        let (w, h) = (w as usize, h as usize);
        let g = rgba.chunks_exact(4).map(|p| (0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])) / 255.0).collect();
        Some((rgba, g, w, h))
    };
    let gray = |t: f64| read(&src, t);
    let mut times = vec![];
    let mut t = start;
    while t < end - 1e-6 {
        times.push(t);
        t += SHOT_STEP;
    }
    // the samples, read in contiguous runs on decoders of their own side by side (the same frames, in order)
    let lanes = (times.len() / 60).clamp(1, 3);
    let per = times.len().div_ceil(lanes).max(1);
    let more: Vec<assembly_media::SharedSource> = (1..lanes).filter_map(|_| s.media.private_full_res_source(&s.project, item, &*s.services)).collect();
    let read_run = |src: &assembly_media::SharedSource, run: &[f64]| run.iter().map(|t| read(src, *t)).collect::<Vec<_>>();
    let samples: Vec<Option<(Vec<u8>, Vec<f32>, usize, usize)>> = if more.len() + 1 < lanes {
        read_run(&src, &times)
    } else {
        std::thread::scope(|sc| {
            let rest: Vec<_> = times.chunks(per).skip(1).zip(&more).map(|(run, src)| sc.spawn(move || read_run(src, run))).collect();
            let mut all = read_run(&src, times.chunks(per).next().unwrap_or_default());
            for (k, r) in rest.into_iter().enumerate() {
                // a run whose thread failed is read again here
                all.extend(r.join().unwrap_or_else(|_| read_run(&src, times.chunks(per).nth(k + 1).unwrap_or_default())));
            }
            all
        })
    };
    let mut det = assembly_render::scene::SceneDetector::new();
    let mut frames: Vec<Vec<f32>> = vec![];
    let mut wh = (0, 0);
    for sample in samples {
        let Some((rgba, g, w, h)) = sample else { return vec![] };
        det.push_rgba(&rgba, w, h);
        wh = (w, h);
        frames.push(g);
    }
    let w = wh.0;
    if frames.len() < 2 || w < 8 {
        return vec![];
    }
    let opts = assembly_render::scene::SceneOptions { sensitivity: 50.0, min_shot_frames: 3 };
    // sample index that starts each shot, and the frame where its picture starts
    let mut cuts: Vec<(usize, f64)> = vec![];
    for i in det.cuts(&opts) {
        if i == 0 || i >= frames.len() {
            continue;
        }
        // the cut is between samples i-1 and i: the frame that differs most from the one before it
        let (a, b) = (times[i - 1], times[i]);
        let mut best = (b, -1.0f32);
        let mut prev = frames[i - 1].clone();
        let mut k = 1;
        while a + k as f64 / fps < b - 0.5 / fps {
            let tk = a + k as f64 / fps;
            let Some((_, g, _, _)) = gray(tk) else { break };
            let d: f32 = g.iter().zip(&prev).map(|(x, y)| (x - y).abs()).sum();
            if d > best.1 {
                best = (tk, d);
            }
            prev = g;
            k += 1;
        }
        let d: f32 = frames[i].iter().zip(&prev).map(|(x, y)| (x - y).abs()).sum();
        if d > best.1 {
            best = (b, d);
        }
        cuts.push((i, best.0));
    }
    let mut shots = vec![];
    let bounds: Vec<(usize, f64)> = std::iter::once((0, start)).chain(cuts).collect();
    for (n, &(i0, t0)) in bounds.iter().enumerate() {
        let i1 = bounds.get(n + 1).map_or(frames.len(), |b| b.0);
        shots.push((t0, busiest_window(&frames[i0..i1], w, crop)));
    }
    shots
}

/// The middle of the window of width `crop` (share of the width) where consecutive gray frames (`w` wide,
/// 0..1) change most, as a share of the width; 0.5 when nothing moves (a still graphic or photo).
pub(crate) fn busiest_window(frames: &[Vec<f32>], w: usize, crop: f64) -> f64 {
    let mut col = vec![0.0f64; w];
    for pair in frames.windows(2) {
        for (j, (x, y)) in pair[0].iter().zip(&pair[1]).enumerate() {
            let d = (x - y).abs();
            // sensor noise and compression shimmer stay under this
            if d > 0.03 {
                col[j % w] += f64::from(d);
            }
        }
    }
    let cw = ((crop * w as f64).round() as usize).clamp(1, w);
    let total: f64 = col.iter().sum();
    if total <= 0.0 {
        return 0.5;
    }
    let mut sum: f64 = col[..cw].iter().sum();
    let mut best = (sum, 0usize);
    for j in 1..=w - cw {
        sum += col[j + cw - 1] - col[j - 1];
        if sum > best.0 {
            best = (sum, j);
        }
    }
    (best.1 as f64 + cw as f64 / 2.0) / w as f64
}

/// One line on how a cut opens: the asked start was mid-sentence (moved back, or kept when `apply` is
/// false), the setup line kept, or the opening still leaning on talk before it.
pub(crate) fn opening_note(said: &[crate::talk::Said], i: usize, o: &crate::talk::Opening, asked: f64, apply: bool) -> Option<String> {
    use crate::talk::quote;
    let at = |k: usize| said.get(k).map_or(0.0, |w| w.start.seconds());
    let before = |k: usize| {
        let j = (0..k).rev().find(|j| crate::talk::starts_sentence(said, *j));
        j.map(|j| format!("; before it: \"{}\"", quote(said, j, (k - j).min(12)))).unwrap_or_default()
    };
    let mut parts = vec![];
    if o.was_mid {
        if o.index == i {
            parts.push(format!("Opening: {asked:.2}s starts mid-sentence (\"{}\") and no sentence start is near; check the opening", quote(said, i, 8)));
        } else if o.forward && apply {
            parts.push(format!(
                "Opening: {asked:.2}s was mid-sentence (\"{}\"); starts {:.2}s later at the next sentence, {:.2}s: \"{}\"",
                quote(said, i, 6),
                at(o.index) - asked,
                at(o.index),
                quote(said, o.index, 10)
            ));
        } else if o.forward {
            parts.push(format!("Opening: {asked:.2}s starts mid-sentence (\"{}\"); the next sentence starts at {:.2}s", quote(said, i, 6), at(o.index)));
        } else if apply {
            parts.push(format!(
                "Opening: {asked:.2}s was mid-sentence (\"{}\"); starts at {:.2}s instead: \"{}\"",
                quote(said, i, 6),
                at(o.index),
                quote(said, o.index, 10)
            ));
        } else {
            parts.push(format!("Opening: {asked:.2}s starts mid-sentence (\"{}\"); the sentence starts at {:.2}s", quote(said, i, 6), at(o.index)));
        }
    } else if o.setup && apply {
        parts.push(format!("Opening: starts at {:.2}s, one line earlier: \"{}\"", at(o.index), quote(said, o.index, 10)));
    }
    if o.setup {
        parts.push("(the setup line is kept: the opening leans on it)".into());
    }
    if o.leans && parts.is_empty() {
        parts.push(format!("Opening: \"{}\" leans on earlier talk, check the setup{}", quote(said, o.index, 8), before(o.index)));
    } else if o.leans {
        parts.push(format!("it still leans on earlier talk, check the setup{}", before(o.index)));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Make Short",
        menu: &[],
        shortcut: None,
        params: r##"{item: video id, start: s, end: s (source seconds from the media start), name?, aspect?: "9:16"|"4:5"|"1:1" (default 9:16, 1080 wide), fps? (30), focus?: [x,y] source px to keep in the middle (the speaker's face) | "speaker" (cut at each camera change, each shot framed on whoever moves most: the talker) | "auto" (Reframe follows the subject) (default: centre), scale?: % (default: just fills the frame), captions?: a captions.presets id ("vertical", "social", "karaoke", "subtitle"...) | false (default vertical: bold, outlined, one key word per line in colour; needs a transcript), highlight?: bool|"#rrggbb", style?: {captions.setStyle fields}, hook?: text (a hook title over the first 4 s, top of the frame), look?: Clean|Boxed|Serif|auto (the hook's look; default auto = the project's style, else Clean), sentenceStart?: bool (default true: a start inside a sentence moves forward to the next sentence when that one is near and stands on its own, else back to the sentence start, plus the line before (at most 4 s) when the opening leans on it ("so ...", "he ..."); false keeps the asked start; either way findings say so, with the length change), into?: sequence id (lay the short out on that sequence instead of a new one; its size wins over aspect), at?: seconds on the sequence (default 0 for a new one, the end of `into`), snap?: bool (default true: the first in and last out move to clean points in the audio)} -> {sequence, clip, captions, text (what is said), source: [start, end] (as cut), findings: [one line each: reframe, caption safe area, then qc.sequence]}; a new sequence opens (unless `into`), one Undo; several shorts on one timeline: call it once per short with the same `into` and each one's `at`"##,
        enabled: always,
        run: make_short,
        journal: true,
    }]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::Session;

    /// The demo project, its first footage item (1920x1080) with a two-word transcript at 1.0-2.0 s.
    fn session() -> (Session, u64) {
        let mut s = Session::default();
        s.open_test_fixture().unwrap();
        let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
        let w = |t: &str, a: f64, b: f64| json!({"text": t, "start": (a * 254016000000.0) as i64, "end": (b * 254016000000.0) as i64});
        s.execute("transcript.set", json!({"item": item, "transcript": {"language": "en", "words": [w("hello", 1.0, 1.5), w("world", 1.6, 2.0)]}})).unwrap();
        (s, item)
    }

    #[test]
    fn one_call_makes_a_reframed_captioned_short_with_findings() {
        let (mut s, item) = session();
        let undo = s.history.undo.len();
        let r = s.execute("sequence.makeShort", json!({"item": item, "start": 0.5, "end": 3.0, "focus": [1700, 540], "highlight": "#ffd400"})).unwrap();
        assert_eq!(s.history.undo.len(), undo + 1, "one Undo");
        let q = s.active_sequence().unwrap();
        assert_eq!((q.settings.width, q.settings.height), (1080, 1920), "the new short is the active sequence");
        assert_eq!(r["text"], "hello world");
        assert_eq!(r["captions"].as_u64(), Some(1), "one caption per page; the highlight is drawn from its words: {r}");
        assert_eq!(q.caption_tracks[0].captions[0].words.len(), 2);
        let clip = &q.video_tracks[0].items[0];
        assert_eq!(clip.duration, s.sequence_rate().snap_nearest(assembly_time::Tick::from_seconds_f64(2.5)));
        let motion = clip.effect("motion").unwrap();
        let scale = motion.param("scale").unwrap().value.as_f64().unwrap();
        assert!((scale - 1920.0 / 1080.0 * 100.0).abs() < 0.01, "just fills the frame: {scale}");
        // The face at x 1700 is past what the picture allows: the frame edge stays covered, and it says so.
        let pos = motion.param("position").unwrap().value.as_vec2().unwrap();
        let k = scale / 100.0;
        assert!((pos.x - (540.0 - (1920.0 * k - 1080.0) / 2.0)).abs() < 0.01 && (pos.y - 960.0).abs() < 0.01, "{pos:?}");
        let findings: Vec<&str> = r["findings"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert!(findings.iter().any(|f| f.starts_with("Reframe: focus kept inside")), "{findings:?}");
        assert!(!findings.iter().any(|f| f.starts_with("Captions:")), "social captions sit above the app buttons: {findings:?}");
        assert!(s.undo().is_some());
        assert!(s.active_sequence().unwrap().settings.width != 1080, "undo removes the short");
    }

    #[test]
    fn an_end_inside_a_word_keeps_the_word_and_no_caption_outlasts_the_video() {
        let (mut s, item) = session();
        // 1.8 s is inside "world" (1.6-2.0): the short ends after it, and nothing is left to fix.
        let r = s.execute("sequence.makeShort", json!({"item": item, "start": 0.5, "end": 1.8})).unwrap();
        let findings: Vec<&str> = r["findings"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert!(findings.iter().any(|f| f.starts_with("Cut: moved out to whole words, 0.50-2.00s")), "{findings:?}");
        assert!(!findings.iter().any(|f| f.contains("gap with no video") || f.contains("mid-word")), "{findings:?}");
        let q = s.active_sequence().unwrap();
        let stop = q.video_tracks[0].items[0].end();
        assert_eq!(stop, s.sequence_rate().snap_nearest(assembly_time::Tick::from_seconds_f64(1.5)));
        assert!(q.caption_tracks[0].captions.iter().all(|c| c.start + c.duration <= stop), "captions end with the clip");
        assert_eq!(r["text"], "hello world");
    }

    #[test]
    fn checks_captions_scale_and_bad_input() {
        let (mut s, item) = session();
        let r = s
            .execute("sequence.makeShort", json!({"item": item, "start": 0, "end": 3, "scale": 100, "captions": "social", "style": {"margin": 0.03}}))
            .unwrap();
        let f = r["findings"].to_string();
        assert!(f.contains("leaves black edges") && f.contains("Captions: too close to the bottom"), "{f}");
        let r = s.execute("sequence.makeShort", json!({"item": item, "start": 0, "end": 3, "captions": false, "aspect": "1:1"})).unwrap();
        assert_eq!((r["captions"].as_u64(), s.active_sequence().unwrap().caption_tracks.len()), (Some(0), 0));
        for bad in [
            json!({"item": item, "start": 3, "end": 1}),
            json!({"item": item, "start": 0, "end": 2, "aspect": "2:1"}),
            json!({"start": 0, "end": 2}),
            json!({"item": item, "start": 0, "end": 2, "focus": [1, "x"]}),
        ] {
            assert!(s.execute("sequence.makeShort", bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_hook_is_placed_in_the_same_call_on_a_fresh_project() {
        let (mut s, item) = session();
        let undo = s.history.undo.len();
        let r = s.execute("sequence.makeShort", json!({"item": item, "start": 0.5, "end": 3.0, "hook": "The one thing nobody tells you"})).unwrap();
        assert_eq!(s.history.undo.len(), undo + 1, "still one Undo");
        let q = s.active_sequence().unwrap();
        let graphics = q
            .video_tracks
            .iter()
            .flat_map(|t| t.items.iter())
            .filter(|c| {
                s.project.podcast_graphics.contains_key(&c.item)
                    || s.project.item(c.item).is_some_and(|i| matches!(i.kind, assembly_project::ItemKind::Graphic { .. }))
            })
            .count();
        assert_eq!(graphics, 1, "the hook title is on the short: {r}");
    }
}
