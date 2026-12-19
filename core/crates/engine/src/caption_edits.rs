//! One-call caption edits on an existing caption track: emphasise words (by transcript word index or by
//! phrase) and move the block (safe-zone aware). The AI names the words or the spot; the engine finds the
//! caption words and does the layout. On a timeline of nested shorts, its copy of the shorts' captions
//! ([`NEST_CAPTIONS`]) is not edited on its own: the edit goes to each short's
//! captions and the copy is made again, so the shorts and the review timeline never disagree.

use serde_json::{Value, json};

use assembly_project::safe_zone::SafePlatform;
use assembly_project::{Caption, CaptionFormat, CaptionStyle, CaptionTrack, ClipId, ItemId, Project, TrackId, merge_look};
use assembly_time::Tick;

use crate::commands::{CommandSpec, bad, bool_p, has_seq};
use crate::{EngineError, Result, Session};

/// Most words or phrases one call takes.
const MAX_WORDS: usize = 5000;

/// A caption track an edit lands on, and where its sequence's time `0` sits on the sequence the call
/// addressed: a time `t` there is `t - at + src_in` on the target, inside `[at, at + dur)`.
#[derive(Clone, Copy)]
pub(crate) struct Target {
    pub seq: ItemId,
    pub track: TrackId,
    at: Tick,
    src_in: Tick,
    dur: Tick,
}

impl Target {
    /// Target time -> the addressed sequence's time, when the target shows there.
    fn to_addressed(self, t: Tick) -> Option<Tick> {
        let a = t - self.src_in + self.at;
        (a >= self.at && a < self.at + self.dur).then_some(a)
    }
}

/// The caption track a nested sequence shows its captions from (the one the copy is made of).
fn nest_source(project: &Project, seq: ItemId) -> Option<TrackId> {
    project.sequence(seq)?.caption_tracks.iter().find(|t| t.enabled && !t.captions.is_empty()).map(|t| t.id)
}

/// Where an edit of track `tid` on sequence `seq` lands: the track itself, or, for a timeline's copy of its
/// nested shorts' captions, each nested short's own caption track (once per short).
pub(crate) fn targets(project: &Project, seq: ItemId, tid: TrackId) -> Vec<Target> {
    let Some(q) = project.sequence(seq) else { return vec![] };
    let me = Target { seq, track: tid, at: Tick::ZERO, src_in: Tick::ZERO, dur: Tick::MAX };
    if q.caption_track(tid).is_none_or(|t| t.name != NEST_CAPTIONS) {
        return vec![me];
    }
    let mut out: Vec<Target> = vec![];
    for c in q.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|c| c.enabled && c.speed == 1.0) {
        if let Some(track) = nest_source(project, c.item) {
            out.push(Target { seq: c.item, track, at: c.start, src_in: c.source_in, dur: c.duration });
        }
    }
    out
}

/// Name of the caption track a timeline of nested shorts carries: the shorts' own captions, copied at each nest
/// (a nest shows its picture, not its captions). Same name and rules as the shorts2 lane's review timeline copy.
pub(crate) const NEST_CAPTIONS: &str = "Shorts captions";

/// Gives sequence `seq` its copy of the captions of the sequences nested on it (each nest's caption track,
/// the part the nest shows, at the nest's place; styled like the first one), replacing the copy made before.
/// Returns the count.
pub(crate) fn make_nest_copy(project: &mut Project, seq: ItemId) -> usize {
    let Some(q) = project.sequence(seq) else { return 0 };
    let mut nests: Vec<(Tick, Tick, Tick, ItemId)> = q
        .video_tracks
        .iter()
        .flat_map(|t| t.items.iter())
        .filter(|c| c.enabled && c.speed == 1.0)
        .map(|c| (c.start, c.source_in, c.duration, c.item))
        .collect();
    nests.sort_by_key(|n| n.0);
    let mut style: Option<CaptionStyle> = None;
    let mut format = CaptionFormat::default();
    let mut caps: Vec<Caption> = vec![];
    for (start, src_in, dur, item) in nests {
        let Some(t) = nest_source(project, item).and_then(|id| project.sequence(item)?.caption_track(id)) else { continue };
        if style.is_none() {
            style = Some(t.style.clone());
            format = t.format;
        }
        // each short keeps its own height and size on the copy (each is placed for its own shots)
        let first = style.as_ref().map(|f| (f.y, f.size));
        let own_y = t.style.y.filter(|y| first.is_some_and(|f| f.0 != Some(*y)));
        let own_size = Some(t.style.size).filter(|z| first.is_some_and(|f| f.1 != *z));
        for c in t.captions.iter().filter(|c| c.start + c.duration > src_in && c.start < src_in + dur) {
            let mut c = c.clone();
            c.style.y = c.style.y.or(own_y);
            c.style.size = c.style.size.or(own_size);
            let cut = (src_in - c.start).max(Tick::ZERO);
            if cut > Tick::ZERO {
                c.crop_words(cut, c.duration);
                c.duration -= cut;
                c.start = src_in;
            }
            let room = src_in + dur - c.start;
            if c.duration > room {
                c.duration = room;
                c.crop_words(Tick::ZERO, room);
            }
            c.start = start + (c.start - src_in);
            caps.push(c);
        }
    }
    for c in &mut caps {
        c.id = ClipId(project.alloc_id());
        for m in &mut c.media {
            m.id = ClipId(project.alloc_id());
        }
    }
    let tid = TrackId(project.alloc_id());
    let Some(q) = project.sequence_mut(seq) else { return 0 };
    let at = q.caption_tracks.iter().position(|t| t.name == NEST_CAPTIONS).unwrap_or(0);
    q.caption_tracks.retain(|t| t.name != NEST_CAPTIONS);
    let n = caps.len();
    if let Some(style) = style {
        let mut t = CaptionTrack::new(tid, NEST_CAPTIONS.into(), format);
        t.style = style;
        t.captions = caps;
        q.caption_tracks.insert(at.min(q.caption_tracks.len()), t);
    }
    n
}

/// After the targets changed: every timeline that nests one of them and carries a copy of nested captions gets
/// its copy made again (inside the same edit, so one Undo).
pub(crate) fn refresh_copies(project: &mut Project, changed: &[Target]) {
    let ids: Vec<ItemId> = changed.iter().map(|t| t.seq).collect();
    let on: Vec<ItemId> = project
        .sequences()
        .map(|i| i.id)
        .filter(|id| !ids.contains(id))
        .filter(|id| {
            project.sequence(*id).is_some_and(|q| {
                q.caption_tracks.iter().any(|t| t.name == NEST_CAPTIONS) && q.video_tracks.iter().flat_map(|t| t.items.iter()).any(|c| ids.contains(&c.item))
            })
        })
        .collect();
    for q in on {
        make_nest_copy(project, q);
    }
}

/// Apply `f` to every target track of the call's track (one Undo); the copies follow.
pub(crate) fn edit_targets<R: Default + std::ops::AddAssign>(
    s: &mut Session,
    tid: TrackId,
    label: &str,
    mut f: impl FnMut(&mut CaptionTrack, &Target) -> std::result::Result<R, String>,
) -> Result<(R, usize)> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let list = targets(&s.project, seq, tid);
    if list.is_empty() {
        return Err(EngineError::Other("the nested shorts have no captions of their own".into()));
    }
    let n = list.len();
    let r = s.edit(label, |pr, _| {
        let mut total = R::default();
        for t in &list {
            let tr = pr.sequence_mut(t.seq).and_then(|q| q.caption_track_mut(t.track)).ok_or(EngineError::NoSequence)?;
            total += f(tr, t).map_err(EngineError::Other)?;
        }
        refresh_copies(pr, &list);
        Ok(total)
    })?;
    Ok((r, n))
}

fn norm(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric() || *c == '\'').flat_map(char::to_lowercase).collect()
}

/// The spans (addressed sequence time) of `words`: transcript word indexes (`transcript.read`), each an
/// index or `[from, to]`.
fn word_spans(s: &Session, v: &Value, cmd: &str) -> Result<Vec<(Tick, Tick)>> {
    let a = v.as_array().filter(|a| a.len() <= MAX_WORDS).ok_or_else(|| bad(cmd, "`words` is a list of word indexes (or [from, to]) from transcript.read"))?;
    let mut words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        words = crate::transcript::nested_words(s);
    }
    if words.is_empty() {
        return Err(bad(cmd, "the sequence has no transcript: emphasise by `phrase`"));
    }
    let ix = |x: &Value| x.as_u64().and_then(|n| usize::try_from(n).ok());
    let mut out = vec![];
    for x in a {
        let (from, to) = match x {
            Value::Array(r) if r.len() == 2 => (r.first().and_then(ix), r.get(1).and_then(ix)),
            x => (ix(x), ix(x)),
        };
        let (Some(from), Some(to)) = (from, to) else { return Err(bad(cmd, format!("`{x}` is not a word index or [from, to]"))) };
        let (Some(a), Some(b)) = (words.get(from), words.get(to.max(from))) else {
            return Err(bad(cmd, format!("word {} is past the transcript's last ({})", to.max(from), words.len() - 1)));
        };
        out.push((a.start, b.end.max(a.start + Tick(1))));
    }
    Ok(out)
}

/// The spans (addressed sequence time) where the track's captions show `phrases` (case and punctuation
/// ignored; every occurrence; a phrase may run across two captions). Errors name a phrase not found.
fn phrase_spans(track: &CaptionTrack, phrases: &[String], cmd: &str) -> Result<Vec<(Tick, Tick)>> {
    let mut flat: Vec<(String, Tick, Tick)> = vec![];
    for c in track.captions.iter().filter(|c| c.media.is_empty()) {
        let mut c = c.clone();
        c.ensure_words();
        flat.extend(c.words.iter().map(|w| (norm(&w.text), c.start + w.start, c.start + w.end.max(w.start))));
    }
    let mut out = vec![];
    for ph in phrases {
        let want: Vec<String> = ph.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
        if want.is_empty() {
            return Err(bad(cmd, "an empty phrase"));
        }
        let before = out.len();
        for i in 0..flat.len().saturating_sub(want.len() - 1) {
            if want.iter().enumerate().all(|(k, w)| flat[i + k].0 == *w) {
                out.push((flat[i].1, flat[i + want.len() - 1].2.max(flat[i].1 + Tick(1))));
            }
        }
        if out.len() == before {
            return Err(bad(cmd, format!("\"{ph}\" is not in the captions")));
        }
    }
    Ok(out)
}

fn emphasize(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.emphasize";
    let tid = crate::captions::track_param(s, p).ok_or_else(|| bad(CMD, "no such caption track"))?;
    let track = s.active_sequence().and_then(|q| q.caption_track(tid)).cloned().ok_or_else(|| bad(CMD, "no such caption track"))?;
    if track.captions.iter().any(|c| !c.media.is_empty()) {
        return Err(bad(CMD, "regenerate styled captions in Captions/Picture to change them"));
    }
    let phrases: Vec<String> = match p.get("phrase") {
        None => vec![],
        Some(Value::String(x)) => vec![x.clone()],
        Some(Value::Array(a)) if a.len() <= MAX_WORDS => {
            a.iter().map(|x| x.as_str().map(str::to_string)).collect::<Option<_>>().ok_or_else(|| bad(CMD, "`phrase` is text or a list of texts"))?
        }
        Some(_) => return Err(bad(CMD, "`phrase` is text or a list of texts")),
    };
    let mut spans = phrase_spans(&track, &phrases, CMD)?;
    if let Some(w) = p.get("words") {
        spans.extend(word_spans(s, w, CMD)?);
    }
    if spans.is_empty() && !bool_p(p, "only").unwrap_or(false) {
        return Err(bad(CMD, "need `words` (indexes from transcript.read) or `phrase`"));
    }
    let on = !bool_p(p, "off").unwrap_or(false);
    let only = bool_p(p, "only").unwrap_or(false);
    // the key-word look: the call's `look` over the track's; with none, the look's own accent (never a new colour)
    let mut key = p.get("look").cloned();
    let mut note = None;
    if key.is_none() && on && track.style.key.is_empty() {
        let accent = track.style.active.color.or(track.style.highlight);
        match accent {
            Some(c) => key = Some(json!({"color": format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])})),
            None => note = Some("this look does not style key words: pass `look` (e.g. {\"color\": \"#rrggbb\", \"scale\": 1.15}) or a preset that does"),
        }
    }
    let key_style = match &key {
        Some(k) => Some(merge_look(&track.style, &json!({"key": k})).map_err(|e| bad(CMD, e))?.key),
        None => None,
    };
    let (changed, n) = edit_targets(s, tid, "Emphasise Caption Words", |tr, t| {
        if let Some(k) = &key_style {
            tr.style.key = k.clone();
        }
        let mut changed = 0usize;
        for c in tr.captions.iter_mut().filter(|c| c.media.is_empty()) {
            c.ensure_words();
            for w in &mut c.words {
                let mid = c.start + Tick(w.start.0 + (w.end.0 - w.start.0).max(0) / 2);
                let hit = t.to_addressed(mid).is_some_and(|m| spans.iter().any(|(a, b)| m >= *a && m < *b));
                let want = if hit {
                    on
                } else if only {
                    false
                } else {
                    w.key
                };
                changed += usize::from(w.key != want);
                w.key = want;
            }
        }
        Ok(changed)
    })?;
    let keys: usize = targets(&s.project, s.state.active_sequence.unwrap_or_default(), tid)
        .iter()
        .filter_map(|t| s.project.sequence(t.seq).and_then(|q| q.caption_track(t.track)))
        .flat_map(|tr| tr.captions.iter().flat_map(|c| c.words.iter()))
        .filter(|w| w.key)
        .count();
    let mut r = json!({"changed": changed, "keys": keys});
    if n > 1 || track.name == NEST_CAPTIONS {
        r["shorts"] = json!(n);
    }
    if let Some(note) = note {
        r["note"] = json!(note);
    }
    Ok(r)
}

/// The vertical safe band (top, bottom; shares of the frame height) of a `w`x`h` frame on `platform`.
fn safe_band(platform: Option<SafePlatform>, w: u32, h: u32) -> (f32, f32) {
    match platform {
        Some(pl) => {
            let i = pl.insets(w, h);
            (i.top, 1.0 - i.bottom)
        }
        None => (0.05, 0.95),
    }
}

/// The centre height for a named spot inside the safe band (a two-line block is about 0.1 of a 9:16 frame).
fn spot_y(at: &Value, band: (f32, f32), cmd: &str) -> Result<(f32, bool)> {
    let (a, b) = band;
    let pad = ((b - a) * 0.16).min(0.08);
    let y = match at {
        Value::String(x) => match x.as_str() {
            "top" => a + pad,
            "upper" => a + (b - a) * 0.3,
            "middle" | "center" | "centre" => (a + b) / 2.0,
            "lower" => a + (b - a) * 0.75,
            "bottom" => b - pad,
            o => return Err(bad(cmd, format!("`at` is top, upper, middle, lower, bottom or 0..1, not `{o}`"))),
        },
        Value::Number(n) => {
            n.as_f64().filter(|y| (0.0..=1.0).contains(y)).ok_or_else(|| bad(cmd, "`at` as a number is 0..1 (share of the frame height)"))? as f32
        }
        _ => return Err(bad(cmd, "need `at`: top, upper, middle, lower, bottom or 0..1")),
    };
    let c = y.clamp(a + pad.min(0.04), b - pad.min(0.04));
    Ok((c, (c - y).abs() > 0.001))
}

fn position(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.position";
    let tid = crate::captions::track_param(s, p).ok_or_else(|| bad(CMD, "no such caption track"))?;
    if p.get("at").and_then(Value::as_str) == Some("auto") {
        return crate::caption_place::auto_place(s, tid, p, CMD);
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h) = (q.settings.width, q.settings.height);
    let style = q.caption_track(tid).map(|t| t.style.clone()).unwrap_or_default();
    // `safe` (pixels kept clear from each edge) instead of a platform's zone, as at=auto takes it
    let safe = p.get("safe").filter(|v| !v.is_null()).map(|v| crate::caption_place::safe_reserve(v, h, CMD)).transpose()?;
    // platform: the call's (null = none), else the track's, else "all" on a vertical frame
    let platform = match p.get("platform") {
        _ if safe.is_some() => None,
        Some(Value::Null) => None,
        Some(Value::String(x)) => Some(SafePlatform::from_id(x).ok_or_else(|| bad(CMD, format!("unknown platform `{x}` (tiktok, reels, shorts, all, null)")))?),
        Some(_) => return Err(bad(CMD, "`platform` is tiktok, reels, shorts, all or null")),
        None => style.platform.or((h > w).then_some(SafePlatform::All)),
    };
    let band = safe.map_or_else(|| safe_band(platform, w, h), |r| (r.top_px / 1080.0, 1.0 - r.bottom_px / 1080.0));
    let (y, clamped) = spot_y(p.get("at").unwrap_or(&Value::Null), band, CMD)?;
    let apply = |st: &mut CaptionStyle| {
        st.y = Some(y);
        st.platform = platform;
        if let Some(r) = safe {
            st.reserve = r;
        }
        if !st.preset.is_empty() && !st.preset.ends_with('*') {
            st.preset.push('*');
        }
    };
    let (_, n) = edit_targets(s, tid, "Caption Position", |tr, _| {
        apply(&mut tr.style);
        // one place for every caption (pages moved clear of a face by at=auto follow it again)
        tr.captions.iter_mut().for_each(|c| c.style.y = None);
        Ok(0usize)
    })?;
    // captions past the platform's safe zone after the move (on the addressed track: a copy shows the shorts' look)
    let qc = s.execute("qc.captions", json!(platform.map_or(json!({}), |pl| json!({"platform": pl.id()}))))?;
    let ids: Vec<u64> = s.active_sequence().and_then(|q| q.caption_track(tid)).map(|t| t.captions.iter().map(|c| c.id.0).collect()).unwrap_or_default();
    let out = qc["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| (f["kind"] == "safeZone" || f["kind"] == "offscreen") && f["id"].as_u64().is_some_and(|i| ids.contains(&i)))
        .count();
    let mut r = json!({"y": (y * 1000.0).round() / 1000.0, "platform": platform.map(SafePlatform::id), "safe": [band.0, band.1], "outside": out});
    // where the block is drawn (the look keeps it inside its safe zone, so a centre past it does not move it)
    let drawn = s.active_sequence().and_then(|q| q.caption_track(tid)).map(|t| {
        let caps: Vec<&Caption> = t.captions.iter().filter(|c| c.media.is_empty()).collect();
        crate::qc_captions::shown(&caps)
            .iter()
            .filter_map(|b| crate::qc_captions::caption_box(b.first, &t.style, w, h))
            .fold((f32::MAX, f32::MIN), |a, b| (a.0.min(b[1]), a.1.max(b[3])))
    });
    let mut clamped = clamped;
    if let Some((top, bottom)) = drawn.filter(|d| d.0 <= d.1) {
        r["block"] = json!([top.round() as i64, bottom.round() as i64]);
        // the tallest page's centre is not where the call asked: held inside the safe zone
        clamped |= top > y * h as f32 + 1.0 || bottom < y * h as f32 - 1.0 || ((top + bottom) / 2.0 - y * h as f32).abs() > 0.03 * h as f32;
    }
    if clamped {
        r["clamped"] = json!(true);
    }
    if n > 1 {
        r["shorts"] = json!(n);
    }
    // the spot checked like at=auto's (faces, safe zone, how high they can go): one line, one per short on a review timeline
    if s.caption_lines {
        match crate::caption_place::where_lines(s, true)?.as_slice() {
            [one] if n == 1 => r["line"] = json!(one),
            l => r["report"] = json!(l),
        }
    }
    Ok(r)
}

fn has_captions(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.active_sequence().is_some_and(|q| q.caption_tracks.iter().any(|t| !t.captions.is_empty())) { Ok(()) } else { Err("there are no captions".into()) }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "captions.emphasize",
            label: "Emphasise Caption Words",
            menu: &[],
            shortcut: None,
            params: r##"{"track":id|"C1"?, "words":[index|[from,to]]? (transcript.read word indexes), "phrase":text|[text]? (every occurrence, case/punctuation ignored), "look":{key-word look: color, scale, gradient, bg...}? (default: the look's own; none -> the look's accent colour), "off":bool? (un-emphasise them), "only":bool? (every other word stops being a key word)} -> {changed, keys, shorts?, note?}; on a timeline of nested shorts its "Shorts captions" track edits the shorts' own captions and is made again"##,
            enabled: has_captions,
            run: emphasize,
            journal: true,
        },
        CommandSpec {
            id: "captions.position",
            label: "Caption Position",
            menu: &[],
            shortcut: None,
            params: r#"{"track":id|"C1"?, "at":"auto"|"top"|"upper"|"middle"|"lower"|"bottom"|0..1 (centre height, share of the frame), "platform":"tiktok"|"reels"|"shorts"|"all"|null? (default: the track's, else all on a vertical frame), "safe":{"top","bottom","left","right"}? (pixels kept clear from each edge, instead of a platform)} -> {y, platform, safe: [top, bottom], outside (captions past the safe zone), block: [top, bottom] px as drawn, clamped? (held inside the safe zone), shorts?}; named spots sit inside the platform's safe zone. at=auto: the engine finds the faces, puts the block clear of them inside the safe zone, shrinks the look if it must, checks every page as drawn and runs qc.captions -> {y, block: [top, bottom] px, face: [x0, y0, x1, y1] px (room kept), safe: [x0, y0, x1, y1] px, pages, onFace, outsideSafe, qc: {kind: count}, fixes?}; run it again after a look or size change"#,
            enabled: has_captions,
            run: position,
            journal: true,
        },
    ]
}

#[cfg(test)]
#[path = "caption_edits_tests.rs"]
mod tests;
