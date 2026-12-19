//! The command registry. Ids follow the reference editor's menu structure; every menu item, panel button,
//! shortcut and timeline gesture maps to exactly one of these.

use std::sync::OnceLock;

use assembly_edit as edit;
use assembly_edit::{Edge, TrimMode};
use assembly_media::Generator;
use assembly_media::generators::GeneratorSource;
use assembly_project::{
    ClipId, ItemId, ItemKind, Label, Marker, MarkerId, MarkerKind, MediaClip, MediaRef, ParamValue, SequenceSettings, TrackId, TrackKind, Transition,
    TransitionAlign, TransitionId, resolve_auto_points,
};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange, parse_timecode};
use serde_json::{Value, json};

use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

/// Metadata + implementation for one command.
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Menu placement, e.g. `["Sequence"]` or `["File", "New"]`. Empty = not in menus.
    pub menu: &'static [&'static str],
    /// Default shortcut (egui-style names, `Cmd` = ⌘ on macOS / Ctrl elsewhere).
    pub shortcut: Option<&'static str>,
    /// Parameter description (JSON-ish, for agents and the MCP schema).
    pub params: &'static str,
    pub enabled: Enabled,
    pub run: Run,
    /// Record in the journal (false for pure queries).
    pub journal: bool,
}

macro_rules! cmd {
    ($id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, params: $params, enabled: $en, run: $run, journal: true }
    };
}
macro_rules! query {
    ($id:literal, $label:literal, $params:literal, $run:expr) => {
        CommandSpec { id: $id, label: $label, menu: &[], shortcut: None, params: $params, enabled: always, run: $run, journal: false }
    };
}

pub fn command_specs() -> &'static [CommandSpec] {
    static SPECS: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    SPECS.get_or_init(build)
}

/// The command `id` names; a deprecated alias names the command that replaced it.
pub fn find(id: &str) -> Option<&'static CommandSpec> {
    let id = crate::deprecated::alias(id).unwrap_or(id);
    command_specs().iter().find(|c| c.id == id)
}

/// Annotation markers are separate from edit/export In/Out range points.
pub fn is_annotation_marker_command(id: &str) -> bool {
    id.starts_with("markers.")
        && !matches!(
            id,
            "markers.markIn"
                | "markers.markOut"
                | "markers.markClip"
                | "markers.markSelection"
                | "markers.goToIn"
                | "markers.goToOut"
                | "markers.clearIn"
                | "markers.clearOut"
                | "markers.clearInOut"
                | "markers.setInOut"
        )
        && !id.starts_with("markers.markSplit")
        && !id.starts_with("markers.goToSplit")
}

// ---------- enablement ----------

/// SRC-042: before `item` opens in the Source monitor, note where the current clip was left and
/// move `item` to the front of the history. Returns where `item` was left last time.
pub(crate) fn remember_source(s: &mut Session, item: ItemId) -> Option<Tick> {
    let h = &mut s.state.source_history;
    if let Some(cur) = s.state.source_item {
        match h.iter_mut().find(|(i, _)| *i == cur) {
            Some(e) => e.1 = s.state.source_playhead,
            None => h.insert(0, (cur, s.state.source_playhead)),
        }
    }
    let back = h.iter().position(|(i, _)| *i == item).map(|k| h.remove(k).1);
    h.insert(0, (item, Tick::ZERO));
    h.truncate(SOURCE_HISTORY);
    back
}

/// Clips kept in the Source monitor history.
const SOURCE_HISTORY: usize = 20;

fn source_loaded(s: &Session) -> std::result::Result<(), String> {
    s.state.source_item.map(|_| ()).ok_or_else(|| "no clip in the Source monitor".into())
}

pub(crate) fn always(_: &Session) -> std::result::Result<(), String> {
    Ok(())
}
fn has_edit_points(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.edit_points.is_empty() { Err("no edit points selected".into()) } else { Ok(()) }
}

fn has_saved_path(s: &Session) -> std::result::Result<(), String> {
    if s.path.is_some() { Ok(()) } else { Err("the project has not been saved yet".into()) }
}
fn has_recovery(s: &Session) -> std::result::Result<(), String> {
    if s.recovery_candidates().is_empty() { Err("there are no unsaved changes to recover".into()) } else { Ok(()) }
}

pub(crate) fn has_seq(s: &Session) -> std::result::Result<(), String> {
    s.active_sequence().map(|_| ()).ok_or_else(|| "no sequence is open".into())
}
pub(crate) fn has_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.selection.is_empty() { Err("no clips selected".into()) } else { Ok(()) }
}
/// Clips or captions selected (Clear / Ripple Delete work on either).
fn has_any_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.selection.is_empty() && s.state.caption_selection.is_empty() { Err("nothing selected".into()) } else { Ok(()) }
}
fn has_clear_target(s: &Session) -> std::result::Result<(), String> {
    let id = s.state.selected_transition.filter(|_| s.state.selection.is_empty());
    match (id, s.active_sequence()) {
        (Some(id), Some(q)) if q.all_tracks().any(|t| t.transitions.iter().any(|x| x.id == id)) => Ok(()),
        _ => has_any_selection(s),
    }
}
fn has_source(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    s.state.source_item.map(|_| ()).ok_or_else(|| "no clip in the Source monitor".into())
}
/// SRC-029: Insert / Overwrite also work on the Project panel's selection.
fn has_source_or_project_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.project_selection.is_empty() { has_source(s) } else { Ok(()) }
}
fn can_undo(s: &Session) -> std::result::Result<(), String> {
    if s.history.can_undo() { Ok(()) } else { Err("nothing to undo".into()) }
}
fn can_redo(s: &Session) -> std::result::Result<(), String> {
    if s.history.can_redo() { Ok(()) } else { Err("nothing to redo".into()) }
}
fn has_history(s: &Session) -> std::result::Result<(), String> {
    if s.history.can_undo() || s.history.can_redo() { Ok(()) } else { Err("the history is empty".into()) }
}
fn has_in_out(s: &Session) -> std::result::Result<(), String> {
    let seq = s.active_sequence().ok_or("no sequence is open")?;
    if seq.mark_in.is_some() || seq.mark_out.is_some() { Ok(()) } else { Err("mark an In or Out point first".into()) }
}
fn has_previews(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.previews.count() == 0 { Err("there are no render files".into()) } else { Ok(()) }
}
pub(crate) fn has_project_selection(s: &Session) -> std::result::Result<(), String> {
    if s.state.project_selection.is_empty() { Err("select an item in the Project panel".into()) } else { Ok(()) }
}
fn has_clipboard(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.clipboard.is_empty() { Err("clipboard is empty".into()) } else { Ok(()) }
}
/// Copy: selected clips, or the selected transition.
fn has_copy_target(s: &Session) -> std::result::Result<(), String> {
    if selected_transition(s).is_some() { Ok(()) } else { has_selection(s) }
}
/// Paste: copied clips, or a copied transition.
fn has_paste(s: &Session) -> std::result::Result<(), String> {
    if s.state.transition_clipboard.is_some() { has_seq(s) } else { has_clipboard(s) }
}
/// Every selected transition (the primary one first) still in the sequence, when no clips are selected.
fn selected_transitions(s: &Session) -> Vec<assembly_project::TransitionId> {
    let Some(q) = s.active_sequence().filter(|_| s.state.selection.is_empty()) else { return Vec::new() };
    let mut ids: Vec<_> = s.state.selected_transition.into_iter().chain(s.state.more_transitions.iter().copied()).collect();
    ids.dedup();
    ids.retain(|id| q.all_tracks().any(|t| t.transitions.iter().any(|x| x.id == *id)));
    ids
}
/// The selected transition (with its track kind) when no clips are selected.
fn selected_transition(s: &Session) -> Option<(TrackKind, Transition)> {
    let id = s.state.selected_transition.filter(|_| s.state.selection.is_empty())?;
    s.active_sequence()?.all_tracks().find_map(|t| t.transitions.iter().find(|x| x.id == id).map(|x| (t.kind, x.clone())))
}

// ---------- param helpers ----------

pub(crate) fn bad(cmd: &str, msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: cmd.into(), msg: msg.into() }
}
/// Params of the command catalogs (`command.list`, `podcast.graphic.commands`), read by [`filter_catalog`].
pub(crate) const CATALOG_FILTER: &str = r#"{"area":str? (id prefix: "timeline", "layer.style"),"query":str? (alias filter; every word in id, label or params),"compact":bool? (id and params only)} start with guide.editing"#;

/// The rows of a command catalog that match `area` and `query`; `compact` keeps only id and params.
/// A filter of the wrong type, or one that matches nothing, is an error naming the areas (never the full list).
pub(crate) fn filter_catalog(cmd: &str, rows: Vec<Value>, p: &Value) -> Result<Vec<Value>> {
    let text_p = |k: &str| match p.get(k) {
        None | Some(Value::Null) => Ok(""),
        Some(v) => v.as_str().ok_or_else(|| bad(cmd, format!("`{k}` must be a string"))),
    };
    let area = text_p("area")?;
    let query = format!("{} {}", text_p("query")?, text_p("filter")?).to_lowercase();
    let compact = match p.get("compact") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| bad(cmd, "`compact` must be true or false"))?,
    };
    let areas: std::collections::BTreeSet<String> = rows.iter().filter_map(|r| r["id"].as_str()?.split('.').next().map(String::from)).collect();
    let out: Vec<Value> = rows
        .into_iter()
        .filter(|r| {
            let id = r["id"].as_str().unwrap_or("");
            let text = format!("{id} {} {}", r["label"].as_str().unwrap_or(""), r["params"].as_str().unwrap_or("")).to_lowercase();
            id.strip_prefix(area).is_some_and(|rest| area.is_empty() || rest.is_empty() || rest.starts_with('.'))
                && query.split_whitespace().all(|w| text.contains(w))
        })
        .map(|r| if compact { json!({"id": r["id"], "params": r["params"]}) } else { r })
        .collect();
    if out.is_empty() {
        return Err(bad(cmd, format!("no command matches; areas: {}", areas.into_iter().collect::<Vec<_>>().join(", "))));
    }
    Ok(out)
}

pub(crate) fn str_p<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str)
}
pub(crate) fn f64_p(p: &Value, k: &str) -> Option<f64> {
    p.get(k).and_then(Value::as_f64)
}
/// `fps` as a sequence frame rate; zero or negative rates are refused (all frame maths divides by them).
/// Sequence Settings video extras: `par` [num, den] (pixel aspect, 1:10–10:1), `fields`,
/// `previewCodec` (a short name), `maxBitDepth`, `maxRenderQuality`, `compositeLinear`.
fn video_settings_p(p: &Value, st: &mut SequenceSettings, cmd: &str) -> Result<()> {
    if let Some(v) = p.get("par") {
        let nd = v.as_array().map(|a| a.iter().map(Value::as_u64).collect::<Vec<_>>());
        match nd.as_deref() {
            Some([Some(n), Some(d)]) if *n > 0 && *d > 0 && *n <= d * 10 && *d <= n * 10 && *n <= u32::MAX as u64 && *d <= u32::MAX as u64 => {
                st.par = (*n as u32, *d as u32)
            }
            _ => return Err(bad(cmd, "`par` must be [num, den] between 1:10 and 10:1")),
        }
    }
    if let Some(f) = str_p(p, "fields") {
        st.fields = assembly_project::FieldOrder::from_name(f).ok_or_else(|| bad(cmd, format!("unknown fields `{f}` (progressive, upper, lower)")))?;
    }
    if let Some(c) = str_p(p, "previewCodec") {
        if c.trim().is_empty() || c.len() > 64 {
            return Err(bad(cmd, "`previewCodec` must be a codec name"));
        }
        st.preview_codec = c.trim().to_string();
    }
    if let Some(b) = bool_p(p, "maxBitDepth") {
        st.max_bit_depth = b;
    }
    if let Some(b) = bool_p(p, "maxRenderQuality") {
        st.max_render_quality = b;
    }
    if let Some(b) = bool_p(p, "compositeLinear") {
        st.composite_linear = b;
    }
    // Display Format, per sequence (the reference editor)
    if let Some(d) = str_p(p, "videoDisplay") {
        st.video_display = Some(crate::project_tools::video_display_p(d).ok_or_else(|| bad(cmd, format!("unknown video display format `{d}`")))?);
    }
    Ok(())
}

pub(crate) fn fps_p(p: &Value, cmd: &str) -> Result<Option<FrameRate>> {
    let Some(fps) = f64_p(p, "fps") else { return Ok(None) };
    let r = FrameRate::from_f64(fps);
    if r.num <= 0 || r.frame_duration() <= Tick::ZERO || fps > 1000.0 {
        return Err(bad(cmd, format!("`fps` must be a frame rate above 0 and at most 1000 (23.976, 30, 60...), got {}", p["fps"])));
    }
    Ok(Some(r))
}
pub(crate) fn bool_p(p: &Value, k: &str) -> Option<bool> {
    p.get(k).and_then(Value::as_bool)
}
/// The opt-in `compact` flag: absent = false; anything but a boolean is an error, so a
/// `"true"` does not silently return the full (often megabyte) read.
pub(crate) fn compact_p(cmd: &str, p: &Value) -> Result<bool> {
    match p.get("compact") {
        None | Some(Value::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or_else(|| bad(cmd, "compact must be true or false")),
    }
}
pub(crate) fn u64_p(p: &Value, k: &str) -> Option<u64> {
    p.get(k).and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)))
}
/// A whole-number param within `lo..=hi` (absent: `None`). Anything else is an error naming the
/// param, the range and the value, so a huge track count or frame size never reaches allocation.
pub(crate) fn bounded_p(cmd: &str, p: &Value, k: &str, lo: u64, hi: u64) -> Result<Option<u64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().filter(|n| (lo..=hi).contains(n)).map(Some).ok_or_else(|| bad(cmd, format!("`{k}` must be a whole number {lo}..{hi}, got {v}"))),
    }
}
/// Frame width/height limits of new sequences and synthetic media.
pub(crate) const MAX_FRAME_SIDE: u64 = 16384;
/// A `seconds` length param: finite, above zero and at most 24 hours.
pub(crate) fn length_p(cmd: &str, p: &Value, k: &str) -> Result<Option<f64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|x| *x > 0.0 && *x <= 86_400.0)
            .map(Some)
            .ok_or_else(|| bad(cmd, format!("`{k}` must be seconds above 0 and at most 86400, got {v}"))),
    }
}

/// Parse a time from params: `time` (ticks), `frame`, `seconds` or `timecode`, with `prefix`.
pub(crate) fn time_p(s: &Session, p: &Value, prefix: &str) -> Option<Tick> {
    let rate = s.sequence_rate();
    let k = |n: &str| if prefix.is_empty() { n.to_string() } else { format!("{prefix}{}{}", n[..1].to_uppercase(), &n[1..]) };
    if let Some(t) = p.get(k("time")).and_then(Value::as_i64) {
        return Some(Tick(t));
    }
    if let Some(f) = p.get(k("frame")).and_then(Value::as_i64) {
        return Some(rate.tick_of(f));
    }
    if let Some(sec) = p.get(k("seconds")).and_then(Value::as_f64) {
        return Some(Tick::from_seconds_f64(sec));
    }
    if let Some(tc) = p.get(k("timecode")).and_then(Value::as_str) {
        // TL-097: a timecode is the one shown, so it counts from the sequence's Start Time
        let (df, start) = s.active_sequence().map(|q| (q.settings.drop_frame, q.start_timecode)).unwrap_or((false, 0));
        let cur = rate.frame_at(s.playhead()).saturating_add(start);
        return parse_timecode(tc, rate, df, cur).ok().map(|f| rate.tick_of(f.saturating_sub(start)));
    }
    None
}

pub(crate) fn clip_p(p: &Value, k: &str) -> Option<ClipId> {
    u64_p(p, k).map(ClipId)
}
/// Effect by id or display name. Names shared by several definitions ("Invert", "Volume",
/// "Channel Volume") resolve to an applicable (non-intrinsic) effect whose kind matches the
/// target clips' tracks.
pub(crate) fn resolve_effect_name(s: &Session, p: &Value, name: &str) -> Option<&'static assembly_project::EffectDef> {
    if let Some(d) = assembly_project::find_effect(name) {
        return Some(d);
    }
    // a display name renamed before launch finds the effect by its new name
    let name = assembly_project::renamed::effect_name(name).unwrap_or(name);
    let n = name.to_ascii_lowercase();
    let cands: Vec<_> = assembly_project::effect_defs().iter().filter(|e| e.name.to_ascii_lowercase() == n).collect();
    if cands.len() <= 1 {
        return cands.first().copied().or_else(|| assembly_project::find_effect(&n)).or_else(|| assembly_project::effect::find_effect_by_name(name));
    }
    let on_audio = s.active_sequence().is_some_and(|q| {
        let clips = clips_p(s, p);
        !clips.is_empty() && clips.iter().all(|c| q.find_item(*c).and_then(|(t, _)| q.track(t)).is_some_and(|t| t.kind == TrackKind::Audio))
    });
    let want = if on_audio { assembly_project::EffectKind::Audio } else { assembly_project::EffectKind::Video };
    cands.iter().find(|d| !d.intrinsic && d.kind == want).or_else(|| cands.iter().find(|d| !d.intrinsic)).or(cands.first()).copied()
}

pub(crate) fn clips_p(s: &Session, p: &Value) -> Vec<ClipId> {
    match p.get("clips").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_u64().map(ClipId)).collect(),
        None => clip_p(p, "clip").map(|c| vec![c]).unwrap_or_else(|| s.state.selection.clone()),
    }
}
pub(crate) fn track_p(s: &Session, p: &Value, k: &str) -> Option<TrackId> {
    let v = p.get(k)?;
    if let Some(id) = v.as_u64() {
        return Some(TrackId(id));
    }
    // "V1", "A2"
    let name = v.as_str()?;
    let seq = s.active_sequence()?;
    let (kind, idx) = name.split_at_checked(1)?;
    let i: usize = idx.parse().ok()?;
    let tracks = if kind.eq_ignore_ascii_case("v") { &seq.video_tracks } else { &seq.audio_tracks };
    tracks.get(i.checked_sub(1)?).map(|t| t.id)
}
/// TL-006 (`"addTracks": true`): track names past the last track ("V4" on a 3-track sequence)
/// append the missing tracks first. Callers run it inside `podcast_sources::atomic`, so the
/// new tracks and the edit are one undo step.
/// `name` (optional) names the new tracks.
fn add_named_tracks<'a>(s: &mut Session, names: impl Iterator<Item = &'a Value>, name: Option<&str>) -> Result<()> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (mut video, mut audio) = (0usize, 0usize);
    for track in names.filter_map(Value::as_str) {
        let Some((kind, n)) = track.split_at_checked(1) else { continue };
        let Ok(n) = n.parse::<usize>() else { continue };
        if kind.eq_ignore_ascii_case("v") {
            video = video.max(n.saturating_sub(seq.video_tracks.len()));
        } else if kind.eq_ignore_ascii_case("a") {
            audio = audio.max(n.saturating_sub(seq.audio_tracks.len()));
        }
    }
    if video + audio > 0 {
        let mut p = json!({"video": video, "audio": audio});
        if let Some(name) = name {
            p["name"] = json!(name);
        }
        s.execute("sequence.addTracks", p)?;
    }
    Ok(())
}
/// `tr` alone, or with `all` every track of the same kind (video or audio) in the active sequence.
fn same_kind_tracks(s: &Session, tr: TrackId, all: bool) -> Vec<TrackId> {
    let kind = s.active_sequence().and_then(|q| q.track(tr)).map(|t| t.kind);
    match (all, kind, s.active_sequence()) {
        (true, Some(kind), Some(q)) => q.tracks(kind).iter().map(|t| t.id).collect(),
        _ => vec![tr],
    }
}
pub(crate) fn item_p(p: &Value, k: &str) -> Option<ItemId> {
    u64_p(p, k).map(ItemId)
}

/// The clips a gesture on `c` edits: `c` alone with `"linked": false` (Option-drag), else `c`
/// and its linked partners (when linked selection is on).
pub fn trim_partners(s: &Session, p: &Value, c: ClipId) -> Vec<ClipId> {
    if bool_p(p, "linked") == Some(false) { vec![c] } else { with_links(s, &[c]) }
}

/// Trim `c` and its partners `clips` by one delta clamped across all of them (Ripple: as one
/// group edit). Returns the applied delta. Shared by `timeline.trim` and the live drag preview.
pub fn trim_linked(
    q: &mut assembly_project::Sequence,
    ctx: &mut edit::EditCtx,
    c: ClipId,
    clips: &[ClipId],
    edge: Edge,
    mode: TrimMode,
    d: Tick,
) -> Result<Tick> {
    let mut dd = d;
    for c in clips {
        let x = edit::clamp_trim(q, *c, edge, mode, dd, ctx)?;
        if x.abs() < dd.abs() {
            dd = x;
        }
    }
    if mode == TrimMode::Ripple {
        // the clip and its linked partners ripple as one edit
        let mut group = vec![c];
        group.extend(clips.iter().copied().filter(|o| *o != c));
        return Ok(edit::ripple_trim_group(q, &group, edge, dd, ctx)?);
    }
    for c in clips {
        edit::trim(q, *c, edge, mode, dd, ctx)?;
    }
    Ok(dd)
}

/// Roll the cut between `l` and `r` (and, when `linked`, the partners' cuts) by one delta valid on
/// every track. Returns the applied delta. Shared by `timeline.roll` and the live drag preview.
pub fn roll_linked(q: &mut assembly_project::Sequence, ctx: &mut edit::EditCtx, l: ClipId, r: ClipId, d: Tick, linked: bool) -> Result<Tick> {
    let (track_id, left) = q.find_item(l).ok_or_else(|| bad("timeline.roll", "left clip is missing"))?;
    let (right_track_id, right) = q.find_item(r).ok_or_else(|| bad("timeline.roll", "right clip is missing"))?;
    if track_id != right_track_id || left.end() != right.start {
        return Err(bad("timeline.roll", "clips must share an adjacent cut"));
    }
    if q.track(track_id).is_some_and(|track| track.locked) {
        return Err(bad("timeline.roll", "the edit track is locked"));
    }
    let mut pairs = vec![(l, r)];
    if linked {
        let (left_link, right_link) = (left.link, right.link);
        for track in q.all_tracks().filter(|track| track.id != track_id) {
            let left_peers: Vec<_> = track.items.iter().filter(|item| item.link.is_some() && item.link == left_link).collect();
            let right_peers: Vec<_> = track.items.iter().filter(|item| item.link.is_some() && item.link == right_link).collect();
            if left_peers.is_empty() && right_peers.is_empty() {
                continue;
            }
            // a split (J/L) edit: the partners' cut may sit elsewhere; it rolls by the same delta
            if track.locked
                || left_peers.len() != 1
                || right_peers.len() != 1
                || left_peers[0].end() != right_peers[0].start
                || left_peers[0].id == right_peers[0].id
            {
                return Err(bad("timeline.roll", "linked clips do not share an unlocked cut"));
            }
            pairs.push((left_peers[0].id, right_peers[0].id));
        }
    }
    // Each source may have different available handles. Find one delta valid for every
    // track before applying anything, so audio and video cannot settle at different cuts.
    let mut common = d;
    for &(left, right) in &pairs {
        let applied = edit::roll(&mut q.clone(), left, right, d, ctx)?;
        common = if d < Tick::ZERO { common.max(applied) } else { common.min(applied) };
    }
    for &(left, right) in &pairs {
        edit::roll(q, left, right, common, ctx)?;
    }
    Ok(common)
}

/// Rate-stretch `clips` by one delta clamped across all of them. Returns the new speed. Shared by
/// `timeline.rateStretch` and the live drag preview.
pub fn stretch_linked(q: &mut assembly_project::Sequence, ctx: &mut edit::EditCtx, clips: &[ClipId], edge: Edge, d: Tick) -> Result<f64> {
    let mut dd = d;
    for c in clips {
        let applied = edit::clamp_rate_stretch(q, *c, edge, dd, ctx)?;
        if applied.0.unsigned_abs() < dd.0.unsigned_abs() {
            dd = applied;
        }
    }
    let mut sp = 1.0;
    for c in clips {
        sp = edit::rate_stretch(q, *c, edge, dd, ctx)?;
    }
    Ok(sp)
}

/// TL-028: drop clips on locked tracks (the reference editor: they can't be selected).
pub fn unlocked(s: &Session, clips: Vec<ClipId>) -> Vec<ClipId> {
    let Some(seq) = s.active_sequence() else { return clips };
    clips.into_iter().filter(|c| !seq.find_item(*c).is_some_and(|(t, _)| seq.track(t).is_some_and(|tr| tr.locked))).collect()
}

/// The source (In, end) an edit of `item` places by default: its marked In/Out (or a subclip's
/// range), else the whole item (stills: the default still duration). Shared by `timeline.place`
/// and the timeline's drop preview.
pub fn place_range(s: &Session, item: ItemId) -> Option<(Tick, Tick)> {
    let pi = s.project.item(item)?;
    let full = match &pi.kind {
        // Settings ▸ Timeline ▸ Still Image Default Duration
        ItemKind::Media(m)
            if matches!(m.info.kind, assembly_media::MediaKind::Still)
                || (matches!(m.info.kind, assembly_media::MediaKind::Synthetic) && m.info.duration.0 <= 0) =>
        {
            s.prefs.timeline.still_duration(s.sequence_rate())
        }
        _ => pi.duration(),
    };
    let (mi, mo) = match &pi.kind {
        ItemKind::Media(m) => (m.mark_in, m.mark_out.map(|o| o + pi.frame_rate().frame_duration())),
        ItemKind::Subclip { range, .. } => (Some(range.start), Some(range.end())),
        _ => (None, None),
    };
    Some((mi.unwrap_or_default(), mo.unwrap_or(full)))
}

/// Expand a clip selection with the other members of each clip's group (Clip ▸ Group).
pub fn with_groups(s: &Session, clips: &[ClipId]) -> Vec<ClipId> {
    let Some(seq) = s.active_sequence() else { return clips.to_vec() };
    let groups: Vec<u64> = clips.iter().filter_map(|c| seq.find_item(*c).and_then(|(_, i)| i.group)).collect();
    let mut out = clips.to_vec();
    for i in seq.all_tracks().flat_map(|t| &t.items) {
        if i.group.is_some_and(|g| groups.contains(&g)) && !out.contains(&i.id) {
            out.push(i.id);
        }
    }
    out
}

/// Expand a clip selection with linked partners (when linked selection is on).
pub fn with_links(s: &Session, clips: &[ClipId]) -> Vec<ClipId> {
    let Some(seq) = s.active_sequence() else { return clips.to_vec() };
    let mut out = clips.to_vec();
    if s.state.linked_selection {
        let links: Vec<u64> = clips.iter().filter_map(|c| seq.find_item(*c).and_then(|(_, i)| i.link)).collect();
        for t in seq.all_tracks() {
            for i in &t.items {
                if i.link.is_some_and(|l| links.contains(&l)) && !out.contains(&i.id) {
                    out.push(i.id);
                }
            }
        }
    }
    out
}

pub(crate) fn default_seq_settings_for(info: &assembly_media::MediaInfo) -> SequenceSettings {
    let mut st = SequenceSettings::default();
    if let Some(v) = &info.video {
        st.width = v.width;
        st.height = v.height;
        st.frame_rate = v.frame_rate;
        st.preset = format!("{}x{} {}", v.width, v.height, v.frame_rate.label());
        // anamorphic (DVD 16:9, HDV) and interlaced footage: the sequence matches the clip
        if v.par.0 > 0 && v.par.1 > 0 {
            st.par = v.par;
        }
        st.fields = match v.field_order() {
            Some(true) => assembly_project::FieldOrder::UpperFirst,
            Some(false) => assembly_project::FieldOrder::LowerFirst,
            None => assembly_project::FieldOrder::Progressive,
        };
    }
    if let Some(a) = &info.audio {
        st.sample_rate = a.sample_rate.max(8000);
    }
    st
}

/// File ▸ Import of a folder: a bin named after it (inside `bin`), its media files and sub-folders
/// (recursively); a file path is one job as is.
fn import_jobs(
    s: &mut Session,
    path: String,
    bin: Option<assembly_project::BinId>,
    depth: usize,
    jobs: &mut Vec<(String, Option<assembly_project::BinId>)>,
    bins: &mut Vec<u64>,
) -> Result<()> {
    let Ok(entries) = crate::media_browser::list(&*s.services, &path, "all") else {
        jobs.push((path, bin));
        return Ok(());
    };
    // ponytail: hard caps instead of a progress UI for huge trees
    if depth >= 16 || jobs.len() >= 10_000 {
        return Ok(());
    }
    let name = std::path::Path::new(path.trim_end_matches(['/', '\\'])).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().to_string());
    let b = s.edit("New Bin", |pr, _| Ok(pr.add_bin(&name, bin)))?;
    bins.push(b.0);
    for e in entries {
        if e.is_dir {
            import_jobs(s, e.path, Some(b), depth + 1, jobs, bins)?;
        } else {
            jobs.push((e.path, Some(b)));
        }
    }
    Ok(())
}

/// Delete project items: from the project, their bins, and every sequence that uses them.
pub(crate) fn clear_items(pr: &mut assembly_project::Project, items: &[ItemId]) {
    for i in items {
        pr.items.remove(i);
        pr.podcast_graphics.remove(i);
        pr.podcast_episodes.remove(i);
        pr.root.remove_item(*i);
    }
    // remove track items that referenced deleted media
    let seq_ids: Vec<ItemId> = pr.sequences().map(|q| q.id).collect();
    for sid in seq_ids {
        if let Some(q) = pr.sequence_mut(sid) {
            for t in q.all_tracks_mut() {
                t.items.retain(|x| !items.contains(&x.item));
                assembly_edit::remove_orphan_transitions(t);
            }
        }
    }
}

/// Import bytes as a media item (engine-level; the UI reads files through services).
pub fn import_bytes(s: &mut Session, path: &str, bytes: std::sync::Arc<[u8]>, bin: Option<assembly_project::BinId>) -> Result<ItemId> {
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
    let identity = crate::relink::identity_of_bytes(&bytes);
    let src = s.media.open_bytes(&name, bytes)?;
    import_source(s, path, name, src, identity, bin)
}

/// Import a media file through the host's random-access reader ([`crate::Services::reader`]):
/// only the container index is read now (web `Blob`s are never copied whole for containers).
pub fn import_streamed(s: &mut Session, path: &str, bin: Option<assembly_project::BinId>) -> Result<ItemId> {
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
    let identity = crate::relink::identity_of(&*s.services, path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let src = s.media.open_file(path, &*s.services)?;
    import_source(s, path, name, src, identity, bin)
}

/// A copy of project item `id` named `name`, in the original's bin right after it (PRJ-025),
/// with its native graphic and episode record (Edit ▸ Duplicate, revision.apply).
pub(crate) fn duplicate_item(p: &mut assembly_project::Project, id: ItemId, name: &str) -> Option<ItemId> {
    let it = p.item(id)?.clone();
    let bin = p.root.parent_of(id).unwrap_or(p.root.id);
    let nid = p.add_item(name, it.label, it.kind.clone(), Some(bin));
    if let Some(b) = p.root.find_bin_mut(bin)
        && let Some(k) = b.children.iter().position(|e| matches!(e, assembly_project::BinEntry::Item(i) if *i == id))
        && let Some(entry) = b.children.pop()
    {
        b.children.insert((k + 1).min(b.children.len()), entry);
    }
    if let Some(graphic) = p.podcast_graphics.get(&id).cloned() {
        p.podcast_graphics.insert(nid, graphic);
    }
    if let Some(episode) = p.podcast_episodes.get(&id).cloned() {
        p.podcast_episodes.insert(nid, episode);
    }
    Some(nid)
}

/// Import the image sequence that the numbered still `path` starts (File ▸ Import with Image
/// Sequence): one movie item at Settings ▸ Media ▸ Indeterminate Media Timebase. Returns the item,
/// the frame count and the missing frame numbers (relative to the first).
pub fn import_image_sequence(s: &mut Session, path: &str, bin: Option<assembly_project::BinId>) -> Result<(ItemId, usize, Vec<usize>)> {
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
    let rate = crate::settings::timebase_rate(&s.prefs.media.indeterminate_timebase);
    let frames = crate::media_pool::image_sequence_frames(path, &*s.services)?;
    let missing: Vec<usize> = frames.iter().enumerate().filter(|(_, f)| f.is_none()).map(|(i, _)| i).collect();
    let src = crate::media_pool::open_image_sequence(path, &*s.services, rate, &name)?;
    let identity = crate::relink::identity_of(&*s.services, path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let id = import_source(s, path, name, src, identity, bin)?;
    Ok((id, frames.len(), missing))
}

/// Settings ▸ Media ▸ Import image sequences: a single numbered still with later frames beside it.
fn detect_image_sequence(s: &Session, path: &str) -> bool {
    assembly_media::sequence::Numbered::parse(path).is_some() && crate::media_pool::image_sequence_frames(path, &*s.services).is_ok_and(|f| f.len() > 1)
}

fn import_source(
    s: &mut Session,
    path: &str,
    name: String,
    src: assembly_media::SharedSource,
    identity: assembly_project::MediaIdentity,
    bin: Option<assembly_project::BinId>,
) -> Result<ItemId> {
    let (label, kind) = media_item(s, path, &src, identity);
    let id = s.edit(&format!("Import {name}"), |p, _| Ok(p.add_item(&name, label, kind, bin)))?;
    s.media.insert_file(id, path, src);
    Ok(id)
}

/// The project item for media opened from `path`: its label and clip.
pub(crate) fn media_item(s: &Session, path: &str, src: &assembly_media::SharedSource, identity: assembly_project::MediaIdentity) -> (Label, ItemKind) {
    let mut info = src.info().clone();
    // Settings ▸ Labels ▸ Label Defaults
    let label = s.prefs.labels.for_media(info.kind, info.has_video(), info.has_audio());
    // Settings ▸ Media ▸ Indeterminate Media Timebase: the frame rate stills report
    if info.kind == assembly_media::MediaKind::Still
        && let Some(v) = info.video.as_mut()
    {
        v.frame_rate = crate::settings::timebase_rate(&s.prefs.media.indeterminate_timebase);
    }
    let clip = MediaClip {
        media: MediaRef::File { path: path.to_string() },
        info,
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: Some(identity),
    };
    (label, ItemKind::Media(clip))
}

fn new_generator(s: &mut Session, g: Generator, name: &str, label: Label, p: &Value, cmd: &str) -> Result<Value> {
    let st = s.active_sequence().map(|q| q.settings.clone()).unwrap_or_default();
    let w = bounded_p(cmd, p, "width", 1, MAX_FRAME_SIDE)?.map(|v| v as u32).unwrap_or(st.width);
    let h = bounded_p(cmd, p, "height", 1, MAX_FRAME_SIDE)?.map(|v| v as u32).unwrap_or(st.height);
    let secs = length_p(cmd, p, "seconds")?.unwrap_or(5.0);
    let name = str_p(p, "name").unwrap_or(name).to_string();
    let src = GeneratorSource::new(g, w, h, st.frame_rate, Tick::from_seconds_f64(secs));
    let pool = s.media.clone();
    let id = s.edit(&format!("New {name}"), |pr, st| {
        let id = crate::demo::add_generator(pr, &pool, src, &name, label, None);
        st.project_selection = vec![id];
        Ok(id)
    })?;
    Ok(json!({"item": id.0}))
}

/// Place a project item on the timeline (drag from Project, or Insert/Overwrite from source).
/// SRC-012: where each of a source's `n` audio clips goes. Clip 0 goes to `adest`; with `patched`
/// (placed through source patching) clip k follows `audio_channel_dests[k-1]` when set, else the
/// k-th track below `adest` (A2 → A2 by default). Destinations that are not audio tracks of the
/// sequence (deleted) are dropped.
pub fn audio_channel_dests(tg: &crate::Targeting, adest: Option<TrackId>, tracks: &[TrackId], n: usize, patched: bool) -> Vec<Option<TrackId>> {
    let base = adest.and_then(|a| tracks.iter().position(|t| *t == a)).unwrap_or(0);
    (0..n.max(1))
        .map(|k| {
            let d = if k == 0 {
                adest
            } else if let Some(set) = tg.audio_channel_dests.get(k - 1).filter(|_| patched) {
                *set
            } else {
                tracks.get(base.saturating_add(k)).copied()
            };
            d.filter(|t| tracks.contains(t))
        })
        .collect()
}

/// How many audio clips `item` edits in as (one per Modify ▸ Audio Channels clip); 0 without audio.
pub fn audio_clip_count(s: &Session, item: ItemId) -> usize {
    let Some(pi) = s.project.item(item).filter(|i| i.has_audio()) else { return 0 };
    pi.as_media().and_then(|m| m.interpret.audio_channels.as_ref()).map_or(1, |m| m.clips.len().max(1))
}

pub(crate) fn place_item(
    s: &mut Session,
    item: ItemId,
    range: TimeRange,
    at: Tick,
    vdest: Option<TrackId>,
    adest: Option<TrackId>,
    insert: bool,
    label: &str,
    audio_split: Option<(TimeRange, Tick)>,
) -> Result<Vec<ClipId>> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if !s.project.podcast_episodes.get(&seq).is_some_and(|record| record.documents.contains_key("native-panel-media.json")) {
        return place_item_with_lineage(s, item, range, at, vdest, adest, insert, label, audio_split).map(|result| result.0);
    }
    let mut placed = Vec::new();
    crate::podcast_sources::atomic(s, label, |work| {
        let (ids, lineage) = place_item_with_lineage(work, item, range, at, vdest, adest, insert, label, audio_split)?;
        crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
        placed = ids;
        Ok(Value::Null)
    })?;
    Ok(placed)
}

fn place_item_with_lineage(
    s: &mut Session,
    item: ItemId,
    range: TimeRange,
    at: Tick,
    vdest: Option<TrackId>,
    adest: Option<TrackId>,
    insert: bool,
    label: &str,
    audio_split: Option<(TimeRange, Tick)>,
) -> Result<(Vec<ClipId>, Vec<(ClipId, ClipId)>)> {
    let pi = s.project.item(item).ok_or_else(|| bad(label, "no such item"))?.clone();
    let has_v = pi.has_video() && vdest.is_some();
    let tg = s.targeting();
    let tracks: Vec<TrackId> = s.active_sequence().map(|q| q.audio_tracks.iter().map(|t| t.id).collect()).unwrap_or_default();
    // ponytail: "placed through source patching" = the audio goes to the patched A track (Insert,
    // Overwrite, a plain timeline.place); an explicit other track keeps the clips stacked below it.
    let adests = audio_channel_dests(&tg, adest, &tracks, audio_clip_count(s, item), adest == tg.audio_dest);
    let has_a = pi.has_audio() && adests.iter().any(Option::is_some);
    if !has_v && !has_a {
        return Err(EngineError::Other("no destination track for this media (check source patching)".into()));
    }
    let src_size = match &pi.kind {
        ItemKind::Media(m) => m.display_size(),
        ItemKind::Sequence(q) => Some((q.settings.width, q.settings.height)),
        ItemKind::AdjustmentLayer { width, height, .. } => Some((*width, *height)),
        ItemKind::Scene3d(sc) => Some((sc.width, sc.height)),
        _ => None,
    }
    .unwrap_or((1920, 1080));
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let media = s.media.clone();
    let scaling = s.prefs.media.default_media_scaling.clone();
    let is_media = matches!(pi.kind, ItemKind::Media(_) | ItemKind::Subclip { .. } | ItemKind::Scene3d(_));
    let nested = match &pi.kind {
        ItemKind::Sequence(q) if s.state.sequences_as_clips => Some((**q).clone()),
        _ => None,
    };
    s.edit(label, |p, st| {
        let seq = p.sequence(seq_id).ok_or(EngineError::NoSequence)?;
        let rate = seq.settings.frame_rate;
        let frame = (seq.settings.width, seq.settings.height);
        // footage in sequence pixels (a sequence with non-square pixels)
        let src_size = if is_media { assembly_render::layer_size(p, seq, item).unwrap_or(src_size) } else { src_size };
        let mut placements = Vec::new();
        let link = if has_v && has_a { Some(p.alloc_id()) } else { None };
        if let Some(vdest) = vdest.filter(|_| has_v) {
            let mut v = p.make_track_item(item, TrackKind::Video, at, range, rate).ok_or_else(|| bad(label, "bad item"))?;
            v.link = link;
            for e in &mut v.effects {
                resolve_auto_points(e, frame, src_size);
            }
            if is_media && src_size != frame {
                crate::settings::apply_media_scaling(&mut v, &scaling, frame, src_size);
            }
            placements.push((vdest, v));
        }
        if has_a {
            let (arange, aat) = audio_split.unwrap_or((range, at));
            let mut a = p.make_track_item(item, TrackKind::Audio, aat, arange, rate).ok_or_else(|| bad(label, "bad item"))?;
            // Modify ▸ Audio Channels with several audio clips: one per clip, each on its patched track
            let extra: Vec<Vec<u16>> = p
                .item(item)
                .and_then(|i| i.as_media())
                .and_then(|m| m.interpret.audio_channels.as_ref())
                .map(|m| m.clips.iter().skip(1).cloned().collect())
                .unwrap_or_default();
            a.link = if link.is_none() && adests.iter().flatten().count() > 1 { Some(p.alloc_id()) } else { link };
            let mut first = true;
            for (k, dest) in adests.iter().enumerate() {
                let Some(tid) = dest else { continue };
                let mut b = a.clone();
                if !first {
                    b.id = ClipId(p.alloc_id());
                }
                if let Some(chans) = k.checked_sub(1).and_then(|i| extra.get(i)) {
                    b.source_channels = chans.clone();
                }
                first = false;
                placements.push((*tid, b));
            }
        }
        let snapshot = std::sync::Arc::new(p.clone());
        let snap = snapshot.clone();
        let durations = move |id: ItemId| crate::media_duration(&snapshot, &media, id);
        let starts = move |id: ItemId| crate::media_start(&snap, id);
        let min = rate.frame_duration();
        let mut next = p.next_id;
        let seq = p.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let mut ctx = edit::EditCtx { next_id: &mut next, media_duration: &durations, media_start: &starts, min_duration: min };
        let span = placements.iter().map(|x| x.1.start).min().zip(placements.iter().map(|x| x.1.end()).max());
        let (ids, lineage) = match &nested {
            Some(nq) => {
                let pieces = sequence_clips(seq, nq, placements, &mut ctx)?;
                let (a, b) = span.unwrap_or_default();
                if insert {
                    edit::insert_span_with_lineage(seq, pieces, TimeRange::from_bounds(a, b), &mut ctx)?
                } else {
                    edit::overwrite_with_lineage(seq, pieces, &mut ctx)?
                }
            }
            None if insert => edit::insert_with_lineage(seq, placements, &mut ctx)?,
            None => edit::overwrite_with_lineage(seq, placements, &mut ctx)?,
        };
        if insert
            && st.ripple_sequence_markers
            && let Some((a, b)) = span
        {
            crate::sequence_tools::ripple_markers(&mut seq.markers, a, b - a);
        }
        p.next_id = next;
        st.selection = ids.clone();
        Ok((ids, lineage))
    })
}

/// MC-019: a sequence edited in as individual clips. Each nested clip `placements` would have
/// placed is replaced by the clips of `nested` it shows, nested track k going to the k-th track
/// from the destination (tracks are added when the sequence has more). Inner links are kept.
fn sequence_clips(
    seq: &mut assembly_project::Sequence,
    nested: &assembly_project::Sequence,
    placements: Vec<(TrackId, assembly_project::TrackItem)>,
    ctx: &mut edit::EditCtx,
) -> Result<Vec<(TrackId, assembly_project::TrackItem)>> {
    let mut links = std::collections::HashMap::new();
    let mut out = Vec::new();
    for (dest, outer) in placements {
        let kind = if seq.video_tracks.iter().any(|t| t.id == dest) { TrackKind::Video } else { TrackKind::Audio };
        let first = seq.tracks(kind).iter().position(|t| t.id == dest).unwrap_or(0);
        for (k, nt) in nested.tracks(kind).iter().enumerate() {
            let pieces = edit::multicam::flatten_items(&outer, nt, ctx, &mut links)?;
            if pieces.is_empty() {
                continue;
            }
            while seq.tracks(kind).len() <= first + k {
                let n = seq.tracks(kind).len() + 1;
                let name = if kind == TrackKind::Video { format!("Video {n}") } else { format!("Audio {n}") };
                seq.tracks_mut(kind).push(assembly_project::Track::new(TrackId(ctx.alloc()), kind, name));
            }
            let Some(tid) = seq.tracks(kind).get(first + k).map(|t| t.id) else { continue };
            out.extend(pieces.into_iter().map(|x| (tid, x)));
        }
    }
    Ok(out)
}

pub(crate) fn source_range(s: &Session) -> Option<(ItemId, TimeRange)> {
    let item = s.state.source_item?;
    if let Some(c) = crate::clip_ops::source_instance(s, item) {
        return Some((item, TimeRange::from_bounds(c.source_in, c.source_out())));
    }
    let pi = s.project.item(item)?;
    let dur = match &pi.kind {
        ItemKind::Media(m) if matches!(m.info.kind, assembly_media::MediaKind::Still) => s.prefs.timeline.still_duration(s.sequence_rate()),
        _ => pi.duration(),
    };
    let (mi, mo) = match &pi.kind {
        ItemKind::Media(m) => (m.mark_in, m.mark_out),
        ItemKind::Sequence(q) => (q.mark_in, q.mark_out),
        _ => (None, None),
    };
    // a subclip shows its range of the parent's media (its clips use the parent's media time)
    if let ItemKind::Subclip { range, .. } = &pi.kind {
        return Some((item, *range));
    }
    let start = mi.unwrap_or(Tick::ZERO);
    let rate = pi.frame_rate();
    let end = mo.map(|o| o + rate.frame_duration()).unwrap_or(dur).min(if dur.0 > 0 { dur } else { Tick::MAX });
    Some((item, TimeRange::from_bounds(start, end.max(start + rate.frame_duration()))))
}

/// SRC-029: Insert / Overwrite with `items` (the Project panel's selection) edits those items one
/// after another, without loading them in Source: the first one honours the sequence In / Out
/// like a Source edit, the rest follow at the playhead. The Source monitor is left as it was.
fn edit_items_or_source(s: &mut Session, p: &Value, insert: bool) -> Result<Value> {
    let fit = str_p(p, "fit");
    let Some(list) = p.get("items").and_then(Value::as_array) else { return edit_at_source(s, insert, false, fit) };
    let items: Vec<ItemId> = list
        .iter()
        .filter_map(Value::as_u64)
        .map(ItemId)
        .filter(|i| s.project.item(*i).is_some_and(|it| matches!(it.kind, ItemKind::Media(_) | ItemKind::Sequence(_) | ItemKind::Subclip { .. })))
        .take(1000)
        .collect();
    let cmd = if insert { "source.insert" } else { "source.overwrite" };
    if items.is_empty() {
        return Err(bad(cmd, "`items` names no clips"));
    }
    if items.iter().any(|i| Some(*i) == s.state.active_sequence) {
        return Err(bad(cmd, "a sequence can't be edited into itself"));
    }
    let saved = (s.state.source_item, s.state.source_clip.take());
    let mut clips = Vec::new();
    let mut result = Ok(());
    for (n, item) in items.into_iter().enumerate() {
        s.state.source_item = Some(item);
        match edit_at_source(s, insert, n > 0, fit) {
            Ok(v) => clips.extend(v["clips"].as_array().cloned().unwrap_or_default()),
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    (s.state.source_item, s.state.source_clip) = saved;
    result?;
    Ok(json!({"clips": clips}))
}

/// `at_playhead`: ignore the sequence In / Out (the later items of an SRC-029 edit). `fit`: the
/// Fit Clip choice for a four-point edit whose durations differ (SRC-009, the reference editor's dialog):
/// `speed` (Change Clip Speed, fit to fill), `ignoreSourceIn`, `ignoreSourceOut`,
/// `ignoreSequenceIn`, `ignoreSequenceOut`; without it such an edit is refused.
fn edit_at_source(s: &mut Session, insert: bool, at_playhead: bool, fit: Option<&str>) -> Result<Value> {
    let (item, mut range) = source_range(s).ok_or_else(|| EngineError::Other("no source clip".into()))?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let fd = s.sequence_rate().frame_duration();
    // which source marks the user set (a subclip counts as marked on both sides)
    let (src_in, src_out, media_end) = match s.project.item(item).map(|i| (i, &i.kind)) {
        Some((_, ItemKind::Media(m))) if matches!(m.info.kind, assembly_media::MediaKind::Still) => (m.mark_in.is_some(), m.mark_out.is_some(), Tick::MAX),
        Some((i, ItemKind::Media(m))) => (m.mark_in.is_some(), m.mark_out.is_some(), i.duration()),
        Some((i, ItemKind::Sequence(q))) => (q.mark_in.is_some(), q.mark_out.is_some(), i.duration()),
        _ => (true, true, Tick::MAX),
    };
    let media_end = if media_end.0 > 0 { media_end } else { Tick::MAX };
    // Three-point editing (the reference editor): any three of source In/Out and sequence In/Out set the
    // edit. Sequence In wins over the playhead; sequence In→Out sets the duration; a sequence
    // Out alone backtimes the clip so it ends there.
    let mut marks = if at_playhead { (None, None) } else { (seq.mark_in, seq.mark_out.map(|o| o + fd)) };
    let (mut src_in, mut src_out) = (src_in, src_out);
    let mut fit_speed = None;
    if let (Some(a), Some(b)) = marks
        && b > a
        && src_in
        && src_out
        && (range.duration - (b - a)).abs() >= fd
    {
        match fit {
            Some("speed") => fit_speed = Some(range.duration.0 as f64 / (b - a).0 as f64),
            Some("ignoreSourceIn") => src_in = false,
            Some("ignoreSourceOut") => src_out = false,
            Some("ignoreSequenceIn") => marks.0 = None,
            Some("ignoreSequenceOut") => marks.1 = None,
            Some(other) => return Err(bad(if insert { "source.insert" } else { "source.overwrite" }, format!("unknown fit `{other}`"))),
            None => {
                return Err(EngineError::Other(format!("{FOUR_POINT_MISMATCH}. Choose a Fit Clip option or clear one mark")));
            }
        }
    }
    let at = match marks {
        (Some(a), Some(b)) if b > a => {
            let want = b - a;
            range = if src_out && !src_in {
                // backtime in the source from its Out
                TimeRange::from_bounds((range.end() - want).max(Tick::ZERO), range.end())
            } else {
                // ponytail: short media makes a shorter edit (the reference editor asks first); a Change Clip
                // Speed fit plays the marked range over `want` (the speed is set below)
                let end = if fit_speed.is_some() { range.start + want } else { (range.start + want).min(media_end) };
                TimeRange::from_bounds(range.start, end.max(range.start + fd))
            };
            a
        }
        (None, Some(b)) => (b - range.duration).max(Tick::ZERO),
        (Some(a), _) => a,
        (None, None) => s.playhead(),
    };
    let tg = s.targeting();
    let label = if insert { "Insert" } else { "Overwrite" };
    // split points: each channel takes its own range, offset by the difference of the In points
    let (vr, ar) = crate::sequence_tools::split_source_ranges(s, item, range);
    let base = vr.start.min(ar.start);
    let (vat, aat) = (at + (vr.start - base), at + (ar.start - base));
    let n0 = s.history.undo.len();
    let ids = if vr == ar {
        place_item(s, item, range, at, tg.video_dest, tg.audio_dest, insert, label, None)?
    } else {
        place_item(s, item, vr, vat, tg.video_dest, tg.audio_dest, insert, label, Some((ar, aat)))?
    };
    // Fit Clip ▸ Change Clip Speed: the placed clips keep the sequence In→Out length and play the
    // whole marked source range (one undo step with the edit)
    if let Some(speed) = fit_speed {
        // ponytail: split (J / L-cut) channel ranges keep their own offsets at the new speed
        s.edit_sequence(label, |q, _, _| {
            for id in &ids {
                if let Some((_, it)) = q.find_item_mut(*id) {
                    it.speed = speed;
                }
            }
            Ok(())
        })?;
        crate::clip_ops::collapse_history(s, n0, label);
    }
    let end =
        if vr == ar { at + s.sequence_rate().snap_nearest(range.duration) } else { s.sequence_rate().snap_nearest((vat + vr.duration).max(aat + ar.duration)) };
    s.set_playhead(end);
    Ok(json!({"clips": ids.iter().map(|c| c.0).collect::<Vec<_>>()}))
}

/// The start of the error a four-point edit with mismatched durations returns without `fit`
/// (the UI opens the Fit Clip dialog on it).
pub const FOUR_POINT_MISMATCH: &str = "Four-point edit: the source and sequence In/Out durations differ";

fn marker_list_mut(s: &mut Session) -> Result<(ItemId, Tick)> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    Ok((seq, s.playhead()))
}

fn build() -> Vec<CommandSpec> {
    let mut v = vec![
        // ================= File =================
        cmd!("file.newProject", "Project…", ["File", "New"], Some("Cmd+Alt+N"), r#"{"name":str,"force":bool?}"#, always, |s, p| {
            require_saved_or_discarded(s, p)?;
            let name = str_p(p, "name").unwrap_or("Untitled").to_string();
            s.project = std::sync::Arc::new(assembly_project::Project::new(&name));
            s.assistant_project_epoch = s.assistant_project_epoch.saturating_add(1);
            s.history = Default::default();
            s.history.limit = 200;
            s.state = crate::Session::default().state;
            if s.path.take().is_some() {
                s.previews.reset_temp();
            }
            s.revision += 1;
            s.saved_revision = s.revision;
            s.events.push(crate::Event::ProjectChanged { revision: s.revision });
            Ok(Value::Null)
        }),
        cmd!("file.openDemoProject", "Demo Project", ["File", "New"], None, r#"{"force":bool?}"#, always, |s, p| {
            // Replaces the open project, like File > Open: unsaved changes block it.
            require_saved_or_discarded(s, p)?;
            let seq = crate::demo::open(s)?;
            Ok(json!({"sequence": seq.0}))
        }),
        cmd!(
            "file.newSequence",
            "Sequence…",
            ["File", "New"],
            Some("Cmd+N"),
            r#"{"name":str,"width":u32=1920,"height":u32=1080,"fps":f64=23.976,"sampleRate":u32=48000,"video":n=3,"audio":n=3,"mix":"Stereo|Mono|5.1|Adaptive"?,"trackType":"Standard|Mono|5.1|Adaptive"?,"dropFrame":bool?,"preset":str?,"fromItem":itemId?,"par":[num,den]?,"fields":"progressive|upper|lower"?,"previewCodec":str?,"maxBitDepth":bool?,"maxRenderQuality":bool?,"compositeLinear":bool?,"videoDisplay":"timecode|feet35|feet16|frames"?}"#,
            always,
            |s, p| {
                let mut st = SequenceSettings::default();
                if let Some(from) = item_p(p, "fromItem").and_then(|i| s.project.item(i)).and_then(|i| i.as_media()) {
                    st = default_seq_settings_for(&from.info);
                }
                const CMD: &str = "file.newSequence";
                if let Some(w) = bounded_p(CMD, p, "width", 1, MAX_FRAME_SIDE)? {
                    st.width = w as u32;
                }
                if let Some(h) = bounded_p(CMD, p, "height", 1, MAX_FRAME_SIDE)? {
                    st.height = h as u32;
                }
                if let Some(fps) = fps_p(p, "file.newSequence")? {
                    st.frame_rate = fps;
                }
                if let Some(sr) = bounded_p(CMD, p, "sampleRate", 8000, 384_000)? {
                    st.sample_rate = sr as u32;
                }
                if let Some(m) = str_p(p, "mix") {
                    st.audio_master =
                        crate::mixer::channels_from(m).ok_or_else(|| bad("file.newSequence", format!("unknown mix `{m}` (Stereo, Mono, 5.1, Adaptive)")))?;
                }
                let track_type = match str_p(p, "trackType") {
                    Some(t) => Some(
                        crate::mixer::channels_from(t)
                            .ok_or_else(|| bad("file.newSequence", format!("unknown track type `{t}` (Standard, Mono, 5.1, Adaptive)")))?,
                    ),
                    None => None,
                };
                st.preset = str_p(p, "preset").map(str::to_string).unwrap_or_else(|| format!("{}x{} {}", st.width, st.height, st.frame_rate.label()));
                if let Some(df) = bool_p(p, "dropFrame") {
                    st.drop_frame = df;
                }
                video_settings_p(p, &mut st, "file.newSequence")?;
                let nv = bounded_p(CMD, p, "video", 0, 99)?.unwrap_or(3) as usize;
                let na = bounded_p(CMD, p, "audio", 0, 99)?.unwrap_or(3) as usize;
                let n = s.project.sequences().count() + 1;
                let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| format!("Sequence {n:02}"));
                let seq_label = s.prefs.labels.defaults.sequence;
                let id = s.edit("New Sequence", |pr, st2| {
                    let id = pr.new_sequence(&name, st, nv, na, None);
                    if let Some(it) = pr.item_mut(id) {
                        it.label = seq_label;
                    }
                    if let (Some(c), Some(q)) = (track_type, pr.sequence_mut(id)) {
                        q.audio_tracks.iter_mut().for_each(|t| t.channels = c);
                    }
                    st2.active_sequence = Some(id);
                    if !st2.open_sequences.contains(&id) {
                        st2.open_sequences.push(id);
                    }
                    Ok(id)
                })?;
                if let Some(from) = item_p(p, "fromItem") {
                    let dur = s.project.item(from).map(|i| i.duration()).unwrap_or_default();
                    let tg = s.targeting();
                    place_item(s, from, TimeRange::new(Tick::ZERO, dur), Tick::ZERO, tg.video_dest, tg.audio_dest, false, "New Sequence From Clip", None)?;
                }
                s.events.push(crate::Event::OpenSequence(id));
                Ok(json!({"sequence": id.0}))
            }
        ),
        cmd!("file.newBin", "Bin", ["File", "New"], Some("Cmd+B"), r#"{"name":str,"parent":binId?}"#, always, |s, p| {
            let n = str_p(p, "name").unwrap_or("New Bin").to_string();
            let parent = u64_p(p, "parent").map(assembly_project::BinId);
            let id = s.edit("New Bin", |pr, _| Ok(pr.add_bin(&n, parent)))?;
            Ok(json!({"bin": id.0}))
        }),
        cmd!("file.newAdjustmentLayer", "Adjustment Layer…", ["File", "New"], None, r#"{"seconds":f64=5}"#, always, |s, p| {
            let st = s.active_sequence().map(|q| q.settings.clone()).unwrap_or_default();
            let secs = f64_p(p, "seconds").unwrap_or(5.0);
            let id = s.edit("New Adjustment Layer", |pr, st2| {
                let id = pr.add_item(
                    "Adjustment Layer",
                    Label::Lavender,
                    ItemKind::AdjustmentLayer { width: st.width, height: st.height, rate: st.frame_rate, duration: Tick::from_seconds_f64(secs) },
                    None,
                );
                st2.project_selection = vec![id];
                Ok(id)
            })?;
            Ok(json!({"item": id.0}))
        }),
        cmd!("file.newBarsAndTone", "Bars and Tone…", ["File", "New"], None, r#"{"seconds":f64=10}"#, always, |s, p| new_generator(
            s,
            Generator::BarsAndTone,
            "Bars and Tone",
            Label::Lavender,
            p,
            "file.newBarsAndTone"
        )),
        cmd!("file.newBlackVideo", "Black Video…", ["File", "New"], None, r#"{"seconds":f64}"#, always, |s, p| new_generator(
            s,
            Generator::BlackVideo,
            "Black Video",
            Label::Lavender,
            p,
            "file.newBlackVideo"
        )),
        cmd!("file.newColorMatte", "Color Matte…", ["File", "New"], None, r##"{"color":"#rrggbb","seconds":f64}"##, always, |s, p| {
            let c = str_p(p, "color").and_then(assembly_color::parse_hex).unwrap_or([0.1, 0.1, 0.1, 1.0]);
            new_generator(s, Generator::ColorMatte { color: c }, "Color Matte", Label::Lavender, p, "file.newColorMatte")
        }),
        cmd!("file.newCountingLeader", "Universal Counting Leader…", ["File", "New"], None, "{}", always, |s, p| new_generator(
            s,
            Generator::CountingLeader,
            "Universal Counting Leader",
            Label::Lavender,
            p,
            "file.newCountingLeader"
        )),
        cmd!("file.newTransparentVideo", "Transparent Video…", ["File", "New"], None, "{}", always, |s, p| new_generator(
            s,
            Generator::TransparentVideo,
            "Transparent Video",
            Label::Lavender,
            p,
            "file.newTransparentVideo"
        )),
        cmd!(
            "file.importDemoFootage",
            "Demo Footage",
            ["File", "Import From"],
            None,
            r#"{"scene":"OceanSunset|Aurora|CityNight|Dunes|Plasma|Forest"}"#,
            always,
            |s, p| {
                let scenes: Vec<assembly_media::DemoScene> = match str_p(p, "scene") {
                    Some(n) => assembly_media::DemoScene::ALL.iter().copied().filter(|d| format!("{d:?}").eq_ignore_ascii_case(n)).collect(),
                    None => assembly_media::DemoScene::ALL.to_vec(),
                };
                let pool = s.media.clone();
                let ids = s.edit("Import Demo Footage", |pr, _| {
                    Ok(scenes
                        .iter()
                        .map(|sc| crate::demo::add_generator(pr, &pool, GeneratorSource::demo(*sc), sc.file_name(), Label::Iris, None))
                        .collect::<Vec<_>>())
                })?;
                Ok(json!({"items": ids.iter().map(|i| i.0).collect::<Vec<_>>()}))
            }
        ),
        cmd!("file.import", "Import…", ["File"], Some("Cmd+I"), r#"{"paths":[str],"bin":binId?,"imageSequence":bool?}"#, always, |s, p| {
            let bin = u64_p(p, "bin").map(assembly_project::BinId);
            let paths: Vec<String> = match p.get("paths").and_then(Value::as_array) {
                Some(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                None => str_p(p, "path").map(|x| vec![x.to_string()]).unwrap_or_default(),
            };
            if paths.is_empty() {
                return Err(bad("file.import", "need `paths`"));
            }
            let mut ids = Vec::new();
            let mut errors = Vec::new();
            let mut sequences = Vec::new();
            let mut reports = Vec::new();
            let mut image_sequences = Vec::new();
            // Image Sequence: each path is the first frame of a numbered still sequence. With
            // Settings ▸ Media ▸ Import image sequences on, a single numbered still is detected.
            let as_sequence = p.get("imageSequence").and_then(Value::as_bool).unwrap_or(false);
            // Folders import their media into new bins named after them, keeping the hierarchy.
            let mut jobs = Vec::new();
            let mut bins = Vec::new();
            for path in paths {
                import_jobs(s, path, bin, 0, &mut jobs, &mut bins)?;
            }
            let detect = !as_sequence && s.prefs.media.import_image_sequences && jobs.len() == 1;
            for (path, bin) in jobs {
                if as_sequence || (detect && detect_image_sequence(s, &path)) {
                    match import_image_sequence(s, &path, bin) {
                        Ok((id, frames, missing)) => {
                            ids.push(id.0);
                            image_sequences.push(json!({"item": id.0, "frames": frames, "missing": missing}));
                        }
                        Err(e) => errors.push(format!("{path}: {e}")),
                    }
                    continue;
                }
                // Media files through the host's reader (no whole-file read) when it has one.
                let streamed = assembly_media::is_importable(std::path::Path::new(&path)) && s.services.reader(&path).is_some();
                let read = if streamed { Ok(Vec::new()) } else { s.services.read_file(&path) };
                match read {
                    Ok(_) if streamed => match import_streamed(s, &path, bin) {
                        Ok(id) => ids.push(id.0),
                        Err(e) => errors.push(format!("{path}: {e}")),
                    },
                    Ok(b) => {
                        if let Some(fmt) = crate::captions::detect(&path, &b) {
                            match crate::captions::import(s, &path, &b, fmt, None) {
                                Ok(r) => reports.push(r),
                                Err(e) => errors.push(format!("{path}: {e}")),
                            }
                        } else if let Some(fmt) = crate::interchange::detect(&path, &b) {
                            match crate::interchange::import(s, &path, &b, fmt) {
                                Ok(r) => {
                                    sequences.extend(r["sequences"].as_array().cloned().unwrap_or_default());
                                    reports.push(r);
                                }
                                Err(e) => errors.push(format!("{path}: {e}")),
                            }
                        } else {
                            match import_bytes(s, &path, b.into(), bin) {
                                Ok(id) => ids.push(id.0),
                                Err(e) => errors.push(format!("{path}: {e}")),
                            }
                        }
                    }
                    Err(e) => errors.push(format!("{path}: {e}")),
                }
            }
            if ids.is_empty() && sequences.is_empty() && reports.is_empty() && !errors.is_empty() {
                return Err(EngineError::Other(errors.join("; ")));
            }
            // Project Settings ▸ Ingest: copy / transcode / create proxies
            // (image sequences are many files: ingest copies and transcodes single files only)
            let item_ids: Vec<ItemId> = ids.iter().filter(|i| !image_sequences.iter().any(|q| q["item"].as_u64() == Some(**i))).map(|i| ItemId(*i)).collect();
            let ingest = match crate::proxies::ingest(s, &item_ids) {
                Ok(v) => v,
                Err(e) => {
                    errors.push(format!("ingest: {e}"));
                    Value::Null
                }
            };
            let mut out = if !ingest.is_null() {
                json!({"items": ids, "sequences": sequences, "documents": reports, "errors": errors, "ingest": ingest})
            } else if reports.is_empty() {
                json!({"items": ids, "errors": errors})
            } else {
                json!({"items": ids, "sequences": sequences, "documents": reports, "errors": errors})
            };
            if !image_sequences.is_empty() {
                out["imageSequences"] = json!(image_sequences);
            }
            // Smart import (Settings > Media > Make proxies on import)
            match crate::proxies::smart_import(s, &item_ids) {
                Ok(v) if !v.is_null() => out["proxies"] = v,
                Ok(_) => {}
                Err(e) => out["proxies"] = json!({"error": e.to_string()}),
            }
            if !bins.is_empty() {
                out["bins"] = json!(bins);
            }
            Ok(out)
        }),
        cmd!("file.exportInterchange", "Export Interchange", [], None, r#"{"format":"edl|xml|fcpxml|otio","path":str,"sequence":id?}"#, has_seq, |s, p| {
            crate::interchange::export(s, p)
        }),
        cmd!(
            "file.exportEdl",
            "EDL…",
            ["File", "Export"],
            None,
            r#"{"path":str,"title":str?,"videoTrack":int|null?,"audioTracks":[int]?,"reelMode":"fileName|clipName|ax"?,"reelLen":"8|32"?,"clipNames":bool?,"sourceFiles":bool?,"effectNames":bool?,"videoLevels":bool?,"audioLevels":bool?,"audioProcessing":"followsVideo|separately|atEnd"?,"startTimecode":"hh:mm:ss:ff"|frames?}"#,
            has_seq,
            |s, p| {
                let mut q = p.clone();
                q["format"] = json!("edl");
                crate::interchange::export(s, &q)
            }
        ),
        cmd!("file.exportXmeml", "Editing Project XML (xmeml)…", ["File", "Export"], None, r#"{"path":str}"#, has_seq, |s, p| {
            let mut q = p.clone();
            q["format"] = json!("xml");
            crate::interchange::export(s, &q)
        }),
        cmd!("file.exportFcpxml", "FCPXML…", ["File", "Export"], None, r#"{"path":str}"#, has_seq, |s, p| {
            let mut q = p.clone();
            q["format"] = json!("fcpxml");
            crate::interchange::export(s, &q)
        }),
        cmd!("file.exportOtio", "OpenTimelineIO…", ["File", "Export"], None, r#"{"path":str}"#, has_seq, |s, p| {
            let mut q = p.clone();
            q["format"] = json!("otio");
            crate::interchange::export(s, &q)
        }),
        cmd!(
            "file.exportAaf",
            "AAF…",
            ["File", "Export"],
            None,
            r#"{"path":str,"sequence":id?,"mixdownVideo":bool?,"mixdownFormat":"mov|mxf"?,"breakoutToMono":bool?,"audio":"embedded|separate|linked"?,"audioFormat":"wav|aiff|mxf"?,"sampleRate":int?,"bitDepth":"16|24"?,"trimAudio":bool?,"handles":frames?,"renderAudioEffects":bool?,"smallSectors":bool?}"#,
            has_seq,
            |s, p| crate::aaf_omf::export_aaf(s, p)
        ),
        cmd!(
            "file.exportOmf",
            "OMF…",
            ["File", "Export"],
            None,
            r#"{"path":str,"sequence":id?,"title":str?,"audio":"embedded|separate"?,"audioFormat":"wav|aiff"?,"sampleRate":int?,"bitDepth":"16|24"?,"trimAudio":bool?,"handles":frames?,"renderAudioEffects":bool?,"breakoutToMono":bool?}"#,
            has_seq,
            |s, p| crate::aaf_omf::export_omf(s, p)
        ),
        cmd!("file.importAaf", "Import AAF…", [], None, r#"{"path":str}"#, always, |s, p| crate::aaf_omf::import_document(s, p, "file.importAaf")),
        cmd!("file.save", "Save", ["File"], Some("Cmd+S"), r#"{"path":str?}"#, always, |s, p| {
            let path = str_p(p, "path").map(str::to_string).or_else(|| s.path.clone()).ok_or_else(|| bad("file.save", "no path (use Save As)"))?;
            let saved = write_project(s, &path, true)?;
            crate::versions::record_save(s);
            s.capture_project_preview();
            crate::project_note::write(s, "assembly");
            Ok(saved)
        }),
        cmd!("file.saveAs", "Save As…", ["File"], Some("Cmd+Shift+S"), r#"{"path":str}"#, always, |s, p| {
            let path = str_p(p, "path").ok_or_else(|| bad("file.saveAs", "need `path`"))?.to_string();
            let saved = write_project(s, &path, true)?;
            crate::versions::record_save(s);
            s.capture_project_preview();
            crate::project_note::write(s, "assembly");
            Ok(saved)
        }),
        cmd!("file.saveCopy", "Save a Copy…", ["File"], Some("Cmd+Alt+S"), r#"{"path":str}"#, always, |s, p| {
            let path = str_p(p, "path").ok_or_else(|| bad("file.saveCopy", "need `path`"))?.to_string();
            write_project(s, &path, false)
        }),
        cmd!("file.revert", "Revert", ["File"], None, "{}", has_saved_path, |s, _| {
            let path = s.path.clone().ok_or_else(|| bad("file.revert", "project was never saved"))?;
            let keep = s.state.active_sequence;
            let r = open_project(s, &path)?;
            if let Some(k) = keep.filter(|k| s.project.sequence(*k).is_some()) {
                s.state.active_sequence = Some(k);
                s.state.open_sequences = vec![k];
            }
            Ok(r)
        }),
        query!("version.list", "List Saved Versions", "{}", crate::versions::list),
        cmd!("version.checkpoint", "Save Checkpoint", [], None, r#"{"label":str}"#, has_saved_path, crate::versions::checkpoint),
        cmd!("version.branch", "New Branch", [], None, r#"{"name":str,"from":id?}"#, has_saved_path, crate::versions::branch),
        cmd!("version.switch", "Switch Branch", [], None, r#"{"name":str}"#, has_saved_path, crate::versions::switch),
        cmd!("version.restore", "Restore Checkpoint", [], None, r#"{"id":id}"#, has_saved_path, crate::versions::restore),
        cmd!("file.open", "Open Project…", ["File"], Some("Cmd+O"), r#"{"path":str,"force":bool?}"#, always, |s, p| {
            require_saved_or_discarded(s, p)?;
            let path = str_p(p, "path").ok_or_else(|| bad("file.open", "need `path`"))?.to_string();
            open_project(s, &path)
        }),
        cmd!("file.recover", "Recover Unsaved Changes…", ["File"], None, r#"{"id":str?}"#, has_recovery, |s, p| recover(s, str_p(p, "id"))),
        cmd!("file.discardRecovery", "Discard Unsaved Changes", [], None, r#"{"id":str?,"all":bool?}"#, has_recovery, |s, p| {
            let all = bool_p(p, "all").unwrap_or(false);
            let id = str_p(p, "id").map(str::to_string);
            let Some(per) = s.persistence.as_mut() else { return Ok(json!({"discarded": 0})) };
            let mut n = 0;
            let mut keep = Vec::new();
            for (i, c) in std::mem::take(&mut per.candidates).into_iter().enumerate() {
                let hit = all || id.as_deref().map_or(i == 0, |want| want == c.id);
                if hit {
                    crate::autosave::discard_candidate(&c).map_err(|e| EngineError::Other(e.to_string()))?;
                    n += 1;
                } else {
                    keep.push(c);
                }
            }
            per.candidates = keep;
            if n == 0 {
                return Err(bad("file.discardRecovery", "no such recovery session"));
            }
            Ok(json!({"discarded": n}))
        }),
        query!("file.recoveryList", "List Recoverable Sessions", "{}", |s, _| {
            Ok(s.persistence.as_ref().map(|p| p.candidates_json()).unwrap_or_else(|| json!([])))
        }),
        cmd!("file.autoSaveNow", "Auto Save Now", [], None, "{}", always, |s, _| {
            let per = s.persistence.as_ref().ok_or_else(|| EngineError::Other("auto-save is not running in this session".into()))?;
            let r = per.auto_save_now().map_err(EngineError::Other)?;
            s.poll_persistence();
            Ok(json!({"path": r.map(|p| p.to_string_lossy().into_owned())}))
        }),
        query!("file.autoSaveStatus", "Auto Save Status", "{}", |s, _| {
            let Some(per) = s.persistence.as_ref() else { return Ok(json!({"running": false, "prefs": s.prefs.auto_save})) };
            Ok(json!({
                "running": true,
                "prefs": s.prefs.auto_save,
                "dataDir": per.data_dir,
                "sessionDir": per.session_dir,
                "autoSaveDir": auto_save_dir(s),
                "status": per.status,
                "lastAutoSaveAt": per.status.last_auto_save_unix.map(|u| per.local_time(u)),
                "lastJournalAt": per.status.last_journal_unix.map(|u| per.local_time(u)),
                "recoverable": per.candidates.len(),
            }))
        }),
        query!("file.listAutoSaves", "Browse Auto-Saves", "{}", |s, _| {
            let dir = auto_save_dir(s);
            let files = assembly_format::autosave::list_auto_saves(&dir, &auto_save_name(s));
            Ok(json!({"dir": dir, "files": files.iter().rev().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>()}))
        }),
        query!("prefs.get", "Get Preferences", r#"{"key":str?}"#, |s, p| match str_p(p, "key") {
            Some(k) => s.prefs.shown().get(k).ok_or_else(|| bad("prefs.get", format!("unknown preference `{k}`"))),
            None => Ok(json!({"values": s.prefs.shown().to_value(), "keys": s.prefs.keys()})),
        }),
        cmd!("prefs.set", "Set Preferences", [], None, r#"{"key":str,"value":any}|{"values":{key:value}}"#, always, |s, p| {
            let mut next = s.prefs.clone();
            if let Some(k) = str_p(p, "key") {
                next.set(k, p.get("value").cloned().ok_or_else(|| bad("prefs.set", "need `value`"))?).map_err(|e| bad("prefs.set", e))?;
            }
            if let Some(m) = p.get("values").and_then(Value::as_object) {
                for (k, v) in m {
                    next.set(k, v.clone()).map_err(|e| bad("prefs.set", e))?;
                }
            }
            s.set_prefs(next).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
            Ok(s.prefs.shown().to_value())
        }),
        cmd!("prefs.reset", "Reset Preferences", [], None, r#"{"category":str?}"#, always, |s, p| {
            let next = match str_p(p, "category") {
                Some(c) => {
                    let mut n = s.prefs.clone();
                    n.reset_category(c).map_err(|e| bad("prefs.reset", e))?;
                    n
                }
                None => Default::default(),
            };
            s.set_prefs(next).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
            Ok(s.prefs.shown().to_value())
        }),
        cmd!(
            "file.exportMedia",
            "Media…",
            ["File", "Export"],
            None,
            r#"{"path":str,"preset":str?,"settings":ExportSettings?,"format":"h264|hevc|prores|dnxhr|mjpeg|mxf-op1a|mxf-opatom|png|tiff|bmp|gif|wav|aiff"?,"width":u32?,"height":u32?,"fps":f64?,"bitrateKbps":u32?,"bitrateMode":"cbr|vbr1Pass|vbr2Pass"?,"scale":f32=1,"audio":bool=true,"quality":0..100,"burnCaptions":bool=false,"captionSidecar":"srt|vtt"?,"loudnessLufs":f64?,"hevcProfile":"main|main10"?,"proresProfile":"proxy|lt|standard|hq"?,"dnxProfile":"lb|sq|hq|hqx"?,"mxfVideoCodec":"dnxhr|proRes|h264"?,"sequence":id?,"item":id?,"range":"entire|inOut|workArea|custom"?,"startSeconds":f64?,"endSeconds":f64?,"wait":bool=false}"#,
            crate::export_tools::has_seq_or_clip,
            crate::export_tools::export_media
        ),
        query!("jobs.list", "List Jobs", "{}", |s, _| Ok(Value::Array(s.jobs.iter().map(crate::Job::to_json).collect()))),
        query!("perf.stats", "Performance Statistics", "{}", |s, _| Ok(crate::perf::stats(s))),
        cmd!("jobs.cancel", "Cancel Job", [], None, r#"{"job":id}"#, always, |s, p| {
            let id = u64_p(p, "job").ok_or_else(|| bad("jobs.cancel", "need `job`"))?;
            let j = s.jobs.iter().find(|j| j.id == id).ok_or_else(|| bad("jobs.cancel", "no such job"))?;
            j.progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(Value::Null)
        }),
        // ================= Edit =================
        cmd!("edit.undo", "Undo", ["Edit"], Some("Cmd+Z"), "{}", can_undo, |s, _| Ok(json!({"undone": s.undo()}))),
        cmd!("edit.redo", "Redo", ["Edit"], Some("Cmd+Shift+Z"), "{}", can_redo, |s, _| Ok(json!({"redone": s.redo()}))),
        // History panel menu (the reference editor): Delete removes the current state and every state after it
        // (the project goes back to the state before it); Clear History forgets every state and
        // keeps the project as it is. Neither can be undone.
        cmd!("history.delete", "Delete", [], None, "{}", can_undo, |s, _| {
            let label = s.undo();
            s.history.redo.clear();
            Ok(json!({"deleted": label}))
        }),
        cmd!("history.clear", "Clear History", [], None, "{}", has_history, |s, _| {
            let n = s.history.undo.len() + s.history.redo.len();
            s.history.undo.clear();
            s.history.redo.clear();
            s.history.merge_key = None;
            Ok(json!({"cleared": n}))
        }),
        cmd!("edit.cut", "Cut", ["Edit"], Some("Cmd+X"), "{}", has_selection, |s, _| {
            // the newer copy wins Cmd+V: copied keyframes give way to the cut clips
            s.state.keyframe_clipboard.clear();
            copy_selection(s);
            let sel = s.state.selection.clone();
            s.edit_sequence("Cut", |q, _, st| {
                edit::delete_items(q, &sel);
                st.selection.clear();
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("edit.copy", "Copy", ["Edit"], Some("Cmd+C"), "{}", has_copy_target, |s, _| {
            s.state.keyframe_clipboard.clear();
            if let Some(tr) = selected_transition(s) {
                s.state.transition_clipboard = Some(tr);
                s.state.clipboard.clear();
                return Ok(json!({"copied": 1, "transition": true}));
            }
            copy_selection(s);
            s.state.transition_clipboard = None;
            Ok(json!({"copied": s.state.clipboard.len()}))
        }),
        cmd!("edit.paste", "Paste", ["Edit"], Some("Cmd+V"), "{}", has_paste, |s, _| {
            if s.state.transition_clipboard.is_some() { paste_transition(s) } else { paste(s, false) }
        }),
        cmd!("edit.pasteInsert", "Paste Insert", ["Edit"], Some("Cmd+Shift+V"), "{}", has_clipboard, |s, _| paste(s, true)),
        cmd!("edit.clear", "Clear", ["Edit"], Some("Backspace"), r#"{"clips":[id]?}"#, has_clear_target, |s, p| {
            if p.get("clips").is_none() && p.get("clip").is_none() && s.state.selection.is_empty() && s.state.selected_transition.is_some() {
                let ids = selected_transitions(s);
                s.edit_sequence(if ids.len() > 1 { "Clear Transitions" } else { "Clear Transition" }, |q, _, st| {
                    for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
                        t.transitions.retain(|x| !ids.contains(&x.id));
                    }
                    st.selected_transition = None;
                    st.more_transitions.clear();
                    Ok(())
                })?;
                return Ok(Value::Null);
            }
            if p.get("clips").is_none() && p.get("clip").is_none() && s.state.selection.is_empty() {
                let caps = s.state.caption_selection.clone();
                return crate::captions::delete(s, &caps, false);
            }
            let sel = if p.get("clips").is_some() || p.get("clip").is_some() { with_links(s, &clips_p(s, p)) } else { s.state.selection.clone() };
            s.edit_sequence("Clear", |q, _, st| {
                edit::delete_items(q, &sel);
                st.selection.clear();
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("edit.rippleDelete", "Ripple Delete", ["Edit"], Some("Shift+Delete"), r#"{"clips":[id]?}"#, has_any_selection, |s, p| {
            if p.get("clips").is_none() && p.get("clip").is_none() && s.state.selection.is_empty() {
                let caps = s.state.caption_selection.clone();
                return crate::captions::delete(s, &caps, true);
            }
            let sel = if p.get("clips").is_some() || p.get("clip").is_some() { with_links(s, &clips_p(s, p)) } else { s.state.selection.clone() };
            s.edit_sequence("Ripple Delete", |q, _, st| {
                let spans = edit::transcript::merge_ranges(
                    sel.iter()
                        .filter_map(|c| q.find_item(*c))
                        .filter(|(track, _)| q.track(*track).is_some_and(|track| !track.locked))
                        .map(|(_, item)| item.range())
                        .collect(),
                );
                edit::ripple_delete_items(q, &sel)?;
                if st.ripple_sequence_markers {
                    for r in spans.iter().rev() {
                        crate::sequence_tools::ripple_markers(&mut q.markers, r.end(), -r.duration);
                    }
                }
                st.selection.clear();
                Ok(())
            })
            .map_err(|e| match e {
                // the way out, named: removing without closing the gap keeps every track in sync
                EngineError::Edit(edit::EditError::SyncLockConflict) => {
                    EngineError::Other("this edit would break sync on a sync-locked track; to remove without closing the gap: edit.clear (same params)".into())
                }
                e => e,
            })?;
            Ok(Value::Null)
        }),
        cmd!("edit.selectAll", "Select All", ["Edit"], Some("Cmd+A"), "{}", has_seq, |s, _| {
            let all: Vec<ClipId> = s.active_sequence().map(|q| q.all_tracks().flat_map(|t| t.items.iter().map(|i| i.id)).collect()).unwrap_or_default();
            s.state.selection = unlocked(s, all);
            s.state.caption_selection.clear();
            s.state.edit_points.clear();
            s.state.trim_shift = Default::default();
            Ok(json!({"selected": s.state.selection.len()}))
        }),
        cmd!("edit.deselectAll", "Deselect All", ["Edit"], Some("Cmd+Shift+A"), "{}", always, |s, _| {
            s.state.selection.clear();
            s.state.caption_selection.clear();
            s.state.edit_points.clear();
            s.state.trim_shift = Default::default();
            Ok(Value::Null)
        }),
        cmd!("edit.duplicate", "Duplicate", ["Edit"], Some("Cmd+Shift+/"), "{}", has_project_selection, |s, _| {
            let sel = s.state.project_selection.clone();
            let ids = s.edit("Duplicate", |p, st| {
                let mut out = Vec::new();
                for id in sel {
                    if let Some(it) = p.item(id) {
                        let name = format!("{} Copy", it.name);
                        out.extend(duplicate_item(p, id, &name));
                    }
                }
                st.project_selection = out.clone();
                Ok(out)
            })?;
            Ok(json!({"items": ids.iter().map(|i| i.0).collect::<Vec<_>>()}))
        }),
        cmd!("edit.label", "Label", [], None, r#"{"label":"Violet|Iris|…"}"#, always, |s, p| {
            let l = str_p(p, "label").and_then(Label::from_name).ok_or_else(|| bad("edit.label", "unknown label"))?;
            let clips = s.state.selection.clone();
            let items = s.state.project_selection.clone();
            let seq = s.state.active_sequence;
            s.edit("Label", |pr, _| {
                for i in &items {
                    if let Some(it) = pr.item_mut(*i) {
                        it.label = l;
                    }
                }
                if let Some(q) = seq.and_then(|q| pr.sequence_mut(q)) {
                    for c in &clips {
                        if let Some((_, it)) = q.find_item_mut(*c) {
                            it.label = l;
                        }
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        // ================= Clip =================
        cmd!("clip.rename", "Rename…", ["Clip"], None, r#"{"clip":id?,"item":id?,"name":str}"#, always, |s, p| {
            let name = str_p(p, "name").ok_or_else(|| bad("clip.rename", "need `name`"))?.to_string();
            let item = item_p(p, "item");
            let clip = clip_p(p, "clip").or_else(|| s.state.selection.first().copied());
            let seq = s.state.active_sequence;
            s.edit("Rename", |pr, _| {
                if let Some(i) = item {
                    pr.item_mut(i).ok_or_else(|| bad("clip.rename", "no such item"))?.name = name;
                } else if let (Some(c), Some(q)) = (clip, seq) {
                    pr.sequence_mut(q).and_then(|q| q.find_item_mut(c)).ok_or_else(|| bad("clip.rename", "no such clip"))?.1.name = name;
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!(
            "clip.speedDuration",
            "Speed/Duration…",
            ["Clip"],
            Some("Cmd+R"),
            r#"{"clips":[id]?,"speed":percent=100,"reverse":bool,"ripple":bool,"maintainPitch":bool?,"interpolation":"frameSampling|frameBlending|opticalFlow"?,"duration":ticks?}"#,
            has_selection,
            |s, p| {
                let speed = f64_p(p, "speed").unwrap_or(100.0) / 100.0;
                // unlinked speed/duration: after the speed change, trim each clip's out point to this length
                let duration = u64_p(p, "duration").map(|d| Tick(d.min(i64::MAX as u64) as i64));
                let reverse = bool_p(p, "reverse").unwrap_or(false);
                let ripple = bool_p(p, "ripple").unwrap_or(false);
                let pitch = bool_p(p, "maintainPitch");
                let interp = match str_p(p, "interpolation") {
                    Some(m) => Some(assembly_project::TimeInterpolation::from_name(m).ok_or_else(|| bad("clip.speedDuration", "unknown interpolation"))?),
                    None => None,
                };
                let sel = with_links(s, &clips_p(s, p));
                s.edit_sequence("Speed/Duration", |q, ctx, _| {
                    if ripple {
                        edit::set_speed_group(q, &sel, speed, reverse, ctx)?;
                    }
                    for c in &sel {
                        if !ripple {
                            edit::set_speed(q, *c, speed, reverse, false, ctx)?;
                        }
                        if let (Some(m), Some((_, it))) = (interp, q.find_item_mut(*c)) {
                            it.time_interpolation = m;
                        }
                        if let (Some(m), Some((_, it))) = (pitch, q.find_item_mut(*c)) {
                            it.maintain_pitch = m;
                        }
                    }
                    if let Some(want) = duration {
                        let current = |q: &assembly_project::Sequence, c: ClipId| q.find_item(c).map(|(_, it)| it.duration);
                        if ripple {
                            // ponytail: one delta for the whole selection (taken from the first clip); per-clip ripple deltas would double-shift linked partners
                            if let Some(have) = sel.first().and_then(|c| current(q, *c)) {
                                edit::ripple_trim_group(q, &sel, Edge::Out, want - have, ctx)?;
                            }
                        } else {
                            for c in &sel {
                                if let Some(have) = current(q, *c) {
                                    edit::trim(q, *c, Edge::Out, TrimMode::Regular, want - have, ctx)?;
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
                Ok(Value::Null)
            }
        ),
        cmd!("clip.enable", "Enable", ["Clip"], Some("Shift+E"), r#"{"clips":[id]?,"linked":bool?}"#, has_selection, |s, p| {
            // `"linked": false` toggles the picture alone and leaves its sound playing
            let sel = if bool_p(p, "linked") == Some(false) { clips_p(s, p) } else { with_links(s, &clips_p(s, p)) };
            s.edit_sequence("Enable", |q, _, _| {
                let target = !sel.iter().all(|c| q.find_item(*c).is_some_and(|(_, i)| i.enabled));
                for c in &sel {
                    if let Some((_, i)) = q.find_item_mut(*c) {
                        i.enabled = target;
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("clip.link", "Link", ["Clip"], Some("Cmd+L"), r#"{"clips":[id]?}"#, has_selection, |s, p| {
            let sel = clips_p(s, p);
            let linked = sel.iter().all(|c| s.active_sequence().and_then(|q| q.find_item(*c)).is_some_and(|(_, i)| i.link.is_some()));
            s.edit_sequence(if linked { "Unlink" } else { "Link" }, |q, ctx, _| {
                let l = if linked { None } else { Some(ctx.alloc()) };
                for c in &sel {
                    if let Some((_, i)) = q.find_item_mut(*c) {
                        i.link = l;
                    }
                }
                Ok(())
            })?;
            Ok(json!({"linked": !linked}))
        }),
        cmd!("clip.group", "Group", ["Clip"], Some("Cmd+G"), "{}", has_selection, |s, _| {
            let sel = s.state.selection.clone();
            s.edit_sequence("Group", |q, ctx, _| {
                let g = ctx.alloc();
                for c in &sel {
                    if let Some((_, i)) = q.find_item_mut(*c) {
                        i.group = Some(g);
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("clip.ungroup", "Ungroup", ["Clip"], Some("Cmd+Shift+G"), "{}", has_selection, |s, _| {
            let sel = s.state.selection.clone();
            s.edit_sequence("Ungroup", |q, _, _| {
                for c in &sel {
                    if let Some((_, i)) = q.find_item_mut(*c) {
                        i.group = None;
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("clip.scaleToFrameSize", "Scale to Frame Size", ["Clip", "Video Options"], None, "{}", has_selection, |s, _| {
            let sel = s.state.selection.clone();
            s.edit_sequence("Scale to Frame Size", |q, _, _| {
                for c in &sel {
                    if let Some((_, i)) = q.find_item_mut(*c) {
                        i.scale_to_frame = !i.scale_to_frame;
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!(
            "clip.audioGain",
            "Audio Gain…",
            ["Clip", "Audio Options"],
            Some("G"),
            r#"{"clips":[id]?,"mode":"set|adjust|normalizeMax|normalizeAll"?,"db":f64,"relative":bool?}"#,
            has_selection,
            |s, p| crate::mixer::audio_gain(s, p)
        ),
        cmd!(
            "project.audioGain",
            "Audio Gain…",
            [],
            None,
            r#"{"items":[id]?,"mode":"set|adjust|normalizeMax|normalizeAll"?,"db":f64}"#,
            has_project_selection,
            |s, p| crate::mixer::item_audio_gain(s, p)
        ),
        query!("clip.audioPeak", "Audio Clip Peak Amplitude", r#"{"clips":[id]?}"#, |s, p| crate::mixer::audio_peak(s, p)),
        query!("clip.loudness", "Audio Clip Loudness", r#"{"clip":id,"effect":i64?}"#, crate::essential_sound::clip_loudness_query),
        cmd!("clip.frameHold", "Add Frame Hold", ["Clip", "Video Options"], None, r#"{"clips":[id]?,"time":ticks?}"#, has_seq, |s, p| {
            crate::clip_ops::add_frame_hold(s, p)
        }),
        cmd!("clip.nest", "Nest…", ["Clip"], None, r#"{"name":str?}"#, has_selection, |s, p| nest(s, p)),
        cmd!(
            "stack.create",
            "Create Stack",
            [],
            None,
            r#"{"clips":[id]?,"stacks":[id]?,"tracks":[id]?,"name":str?,"label":str?}"#,
            has_seq,
            crate::timeline_stacks::create
        ),
        cmd!("stack.unstack", "Unstack", [], None, r#"{"stack":id}"#, has_seq, crate::timeline_stacks::unstack),
        cmd!("stack.move", "Move Stack", [], None, r#"{"stack":id,"delta":ticks}"#, has_seq, crate::timeline_stacks::move_stack),
        cmd!("stack.rename", "Rename Stack", [], None, r#"{"stack":id,"name":str}"#, has_seq, crate::timeline_stacks::rename),
        cmd!("stack.label", "Label Stack", [], None, r#"{"stack":id,"label":str}"#, has_seq, crate::timeline_stacks::set_label),
        // ================= Sequence =================
        cmd!("sequence.open", "Open in Timeline", [], None, r#"{"item":id,"sequence":id? (the same: the sequence to open)}"#, always, |s, p| {
            let id = item_p(p, "item").or_else(|| item_p(p, "sequence")).ok_or_else(|| bad("sequence.open", "need `item`: {\"item\":<sequence id>}"))?;
            s.project.sequence(id).ok_or_else(|| bad("sequence.open", "not a sequence"))?;
            s.state.active_sequence = Some(id);
            if !s.state.open_sequences.contains(&id) {
                s.state.open_sequences.push(id);
            }
            s.state.selection.clear();
            s.events.push(crate::Event::OpenSequence(id));
            Ok(Value::Null)
        }),
        cmd!("sequence.close", "Close Sequence", [], None, r#"{"item":id?}"#, has_seq, |s, p| {
            let id = item_p(p, "item").or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
            s.state.open_sequences.retain(|x| *x != id);
            if s.state.active_sequence == Some(id) {
                s.state.active_sequence = s.state.open_sequences.last().copied();
            }
            Ok(Value::Null)
        }),
        cmd!("sequence.addEdit", "Add Edit", ["Sequence"], Some("Cmd+K"), r#"{"time":ticks?}"#, has_seq, |s, p| {
            let t = time_p(s, p, "").unwrap_or(s.playhead());
            let tg = s.targeting().targeted;
            // TRM-006: selected clips under the playhead are cut alone (the reference editor); otherwise the targeted tracks.
            // ponytail: a selection away from the playhead falls back to targeting instead of cutting nothing
            let sel: Vec<ClipId> = s
                .state
                .selection
                .iter()
                .copied()
                .filter(|c| s.active_sequence().and_then(|q| q.find_item(*c)).is_some_and(|(_, i)| i.start < t && t < i.end()))
                .collect();
            crate::podcast_panel_media::razor(s, "Add Edit", |work| {
                work.edit_sequence_copies("Add Edit", |q, ctx, _| {
                    Ok(if sel.is_empty() { edit::razor(q, &tg, t, ctx) } else { edit::razor_items(q, &sel, t, ctx) })
                })
            })
        }),
        cmd!("sequence.addEditAllTracks", "Add Edit to All Tracks", ["Sequence"], Some("Cmd+Shift+K"), r#"{"time":ticks?}"#, has_seq, |s, p| {
            let t = time_p(s, p, "").unwrap_or(s.playhead());
            crate::podcast_panel_media::razor(s, "Add Edit to All Tracks", |work| {
                work.edit_sequence_copies("Add Edit to All Tracks", |q, ctx, _| {
                    let mut n = edit::razor(q, &[], t, ctx);
                    n.extend(edit::captions::split_captions_at(q, &[], t, ctx));
                    Ok(n)
                })
            })
        }),
        cmd!("sequence.lift", "Lift", ["Sequence"], Some(";"), "{}", has_in_out, |s, _| {
            let r = in_out_range(s)?;
            let tg = s.targeting().targeted;
            crate::podcast_sources::atomic(s, "Lift", |work| {
                let seq = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
                let lineage = work.edit_sequence("Lift", |q, ctx, _| Ok(edit::lift_with_lineage(q, &tg, r, ctx).1))?;
                crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
                Ok(Value::Null)
            })?;
            Ok(Value::Null)
        }),
        cmd!("sequence.extract", "Extract", ["Sequence"], Some("'"), "{}", has_in_out, |s, _| {
            let r = in_out_range(s)?;
            let tg = s.targeting().targeted;
            crate::podcast_sources::atomic(s, "Extract", |work| {
                let seq = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
                let lineage = work.edit_sequence("Extract", |q, ctx, st| {
                    let (_, lineage) = edit::extract_with_lineage(q, &tg, r, ctx);
                    if st.ripple_sequence_markers {
                        crate::sequence_tools::ripple_markers(&mut q.markers, r.end(), -r.duration);
                    }
                    q.mark_in = None;
                    q.mark_out = None;
                    q.split = Default::default();
                    Ok(lineage)
                })?;
                crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
                work.set_playhead(r.start);
                Ok(Value::Null)
            })?;
            Ok(Value::Null)
        }),
        cmd!(
            "sequence.applyVideoTransition",
            "Apply Video Transition",
            ["Sequence"],
            Some("Cmd+D"),
            r#"{"clip":id?,"effect":"cross_dissolve|Cross Dissolve|…"?,"frames":i64?,"edge":"in"|"out"?,"align":"center"|"start"|"end"?,"params":{param:value}?,"reverse":bool?,"single":bool?}"#,
            has_seq,
            |s, p| apply_transition(s, p, TrackKind::Video)
        ),
        cmd!(
            "sequence.applyAudioTransition",
            "Apply Audio Transition",
            ["Sequence"],
            Some("Cmd+Shift+D"),
            r#"{"clip":id?,"effect":str?,"frames":i64?,"edge":"in"|"out"?,"align":"center"|"start"|"end"?,"single":bool?}"#,
            has_seq,
            |s, p| apply_transition(s, p, TrackKind::Audio)
        ),
        cmd!(
            "sequence.duplicateTransition",
            "Duplicate Transition",
            [],
            None,
            r#"{"transition":id,"clip":id,"edge":"in"|"out","align":"center"|"start"|"end"?}"#,
            has_seq,
            duplicate_transition
        ),
        cmd!(
            "sequence.setTransition",
            "Edit Transition Settings",
            [],
            None,
            r#"{"transition":id,"effect":str?,"params":{param:value}?,"reverse":bool?,"reset":bool?,"align":"center"|"start"|"end"?,"duration":ticks?,"frames":i64?,"start":ticks?}"#,
            has_seq,
            set_transition
        ),
        cmd!(
            "sequence.setTransitionDuration",
            "Set Transition Duration...",
            [],
            None,
            r#"{"transitions":[id]? (default: the selected ones),"duration":ticks?,"frames":i64?}"#,
            has_seq,
            set_transition_duration
        ),
        cmd!("sequence.closeGap", "Close Gap", ["Sequence"], None, r#"{"track":"V1"|id,"time":ticks}"#, has_seq, |s, p| {
            let tr = track_p(s, p, "track").ok_or_else(|| bad("sequence.closeGap", "need `track`"))?;
            let t = time_p(s, p, "").unwrap_or(s.playhead());
            s.edit_sequence("Ripple Delete", |q, _, st| {
                let before: Vec<(ClipId, Tick)> = q.track(tr).map(|x| x.items.iter().map(|i| (i.id, i.start)).collect()).unwrap_or_default();
                edit::close_gap(q, tr, t)?;
                if st.ripple_sequence_markers {
                    // the gap ended where the first clip that moved started
                    let moved = before
                        .iter()
                        .filter_map(|(id, old)| q.find_item(*id).filter(|(_, i)| i.start != *old).map(|(_, i)| (*old, *old - i.start)))
                        .min_by_key(|m| m.0);
                    if let Some((end, len)) = moved {
                        crate::sequence_tools::ripple_markers(&mut q.markers, end, -len);
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("sequence.snap", "Snap in Timeline", ["Sequence"], Some("S"), r#"{"on":bool?}"#, always, |s, p| {
            s.state.snapping = bool_p(p, "on").unwrap_or(!s.state.snapping);
            Ok(json!({"snapping": s.state.snapping}))
        }),
        cmd!("sequence.insertSequencesAsNests", "Insert and Overwrite Sequences as Nests or Individual Clips", [], None, r#"{"on":bool?}"#, always, |s, p| {
            s.state.sequences_as_clips = !bool_p(p, "on").unwrap_or(s.state.sequences_as_clips);
            Ok(json!({"nests": !s.state.sequences_as_clips}))
        }),
        cmd!("sequence.linkedSelection", "Linked Selection", ["Sequence"], None, r#"{"on":bool?}"#, always, |s, p| {
            s.state.linked_selection = bool_p(p, "on").unwrap_or(!s.state.linked_selection);
            Ok(json!({"linkedSelection": s.state.linked_selection}))
        }),
        cmd!(
            "sequence.addTracks",
            "Add Tracks…",
            ["Sequence"],
            None,
            r#"{"video":n=1,"audio":n=0,"videoPlacement":"first|last"|"V1"|id?,"audioPlacement":"first|last"|"A1"|id?,"audioType":"Standard|Mono|5.1|Adaptive"?,"submix":n=0,"submixType":"Mono|Stereo|5.1|Adaptive"?,"submixPlacement":"first|last"|"S1"|id?,"name":str?}"#,
            has_seq,
            |s, p| {
                // ponytail: 99 per kind per call, the reference editor's dialog limit; guards a hostile count
                let nv = u64_p(p, "video").unwrap_or(1).min(99) as usize;
                let na = u64_p(p, "audio").unwrap_or(0).min(99) as usize;
                // placement: "first" = before the first track, a track = after it, else after the last
                let at = |key: &str, kind: TrackKind| -> Option<usize> {
                    if str_p(p, key) == Some("first") {
                        return Some(0);
                    }
                    let id = track_p(s, p, key)?;
                    s.active_sequence()?.tracks(kind).iter().position(|t| t.id == id).map(|i| i + 1)
                };
                let (vat, aat) = (at("videoPlacement", TrackKind::Video), at("audioPlacement", TrackKind::Audio));
                let audio_type = match str_p(p, "audioType") {
                    Some(t) => crate::mixer::channels_from(t)
                        .ok_or_else(|| bad("sequence.addTracks", format!("unknown audio track type `{t}` (Standard, Mono, 5.1, Adaptive)")))?,
                    None => assembly_project::AudioChannels::Stereo,
                };
                // Audio Submix Tracks (S1… rows under the audio tracks): before the first, after a
                // submix ("S2" or its id) or after the last
                let ns = u64_p(p, "submix").unwrap_or(0).min(99) as usize;
                let sat = s.active_sequence().and_then(|q| match p.get("submixPlacement") {
                    Some(Value::String(v)) if v == "first" => Some(0),
                    Some(Value::String(v)) => {
                        v.strip_prefix(['S', 's']).and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=q.submix_tracks.len()).contains(n))
                    }
                    Some(Value::Number(n)) => q.submix_tracks.iter().position(|t| Some(t.id.0) == n.as_u64()).map(|i| i + 1),
                    _ => None,
                });
                let submix_type = match str_p(p, "submixType") {
                    Some(t) => crate::mixer::channels_from(t)
                        .ok_or_else(|| bad("sequence.addTracks", format!("unknown submix track type `{t}` (Mono, Stereo, 5.1, Adaptive)")))?,
                    None => assembly_project::AudioChannels::Stereo,
                };
                // a workflow step names its tracks by role ("Background", "B-roll"); else "Video N"
                let name = str_p(p, "name").map(|n| n.chars().take(120).collect::<String>()).filter(|n| !n.trim().is_empty());
                let added = s.edit_sequence("Add Tracks", |q, ctx, _| {
                    let mut added = Vec::new();
                    for (n, kind, at, label) in [(nv, TrackKind::Video, vat, "Video"), (na, TrackKind::Audio, aat, "Audio")] {
                        let tracks = if kind == TrackKind::Video { &mut q.video_tracks } else { &mut q.audio_tracks };
                        let first = at.unwrap_or(tracks.len()).min(tracks.len());
                        for i in first..first + n {
                            let id = TrackId(ctx.alloc());
                            let mut t = assembly_project::Track::new(id, kind, name.clone().unwrap_or_else(|| format!("{label} {}", tracks.len() + 1)));
                            if kind == TrackKind::Audio {
                                t.channels = audio_type;
                            }
                            tracks.insert(i, t);
                            added.push(id.0);
                        }
                    }
                    let first = sat.unwrap_or(q.submix_tracks.len()).min(q.submix_tracks.len());
                    for i in first..first + ns {
                        let id = TrackId(ctx.alloc());
                        let mut t = assembly_project::Track::new(id, TrackKind::Audio, format!("Submix {}", q.submix_tracks.len() + 1));
                        t.channels = submix_type;
                        q.submix_tracks.insert(i, t);
                        added.push(id.0);
                    }
                    Ok(added)
                })?;
                Ok(json!({"tracks": added}))
            }
        ),
        cmd!("sequence.deleteTrack", "Delete Track", [], None, r#"{"track":"V3"|id}"#, has_seq, |s, p| {
            let tr = track_p(s, p, "track").ok_or_else(|| bad("sequence.deleteTrack", "need `track`"))?;
            s.edit_sequence("Delete Track", |q, _, _| {
                q.video_tracks.retain(|t| t.id != tr);
                q.audio_tracks.retain(|t| t.id != tr);
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!(
            "sequence.settings",
            "Sequence Settings…",
            ["Sequence"],
            None,
            r#"{"width":u32?,"height":u32?,"fps":f64?,"name":str?,"sampleRate":u32?,"mix":"Stereo|Mono|5.1|Adaptive"?,"dropFrame":bool?,"par":[num,den]?,"fields":"progressive|upper|lower"?,"previewCodec":str?,"maxBitDepth":bool?,"maxRenderQuality":bool?,"compositeLinear":bool?,"videoDisplay":"timecode|feet35|feet16|frames"?,"startTime":str?}"#,
            has_seq,
            |s, p| {
                let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
                let fps = fps_p(p, "sequence.settings")?;
                // the same limits as file.newSequence: a saved project always opens again
                bounded_p("sequence.settings", p, "width", 1, MAX_FRAME_SIDE)?;
                bounded_p("sequence.settings", p, "height", 1, MAX_FRAME_SIDE)?;
                bounded_p("sequence.settings", p, "sampleRate", 8000, 384_000)?;
                let mix = match str_p(p, "mix") {
                    Some(m) => Some(
                        crate::mixer::channels_from(m).ok_or_else(|| bad("sequence.settings", format!("unknown mix `{m}` (Stereo, Mono, 5.1, Adaptive)")))?,
                    ),
                    None => None,
                };
                let mut extra = s.active_sequence().ok_or(EngineError::NoSequence)?.settings.clone();
                video_settings_p(p, &mut extra, "sequence.settings")?;
                // TL-097: Start Time, the timecode of the sequence's first frame (at the new rate)
                let start = match str_p(p, "startTime") {
                    Some(tc) => {
                        let df = bool_p(p, "dropFrame").unwrap_or(extra.drop_frame);
                        Some(
                            parse_timecode(tc, fps.unwrap_or(extra.frame_rate), df, 0)
                                .ok()
                                .filter(|f| *f >= 0 && !tc.trim_start().starts_with(['+', '-']))
                                .ok_or_else(|| bad("sequence.settings", format!("`startTime` is a timecode like 01:00:00:00, not `{tc}`")))?,
                        )
                    }
                    None => None,
                };
                let p = p.clone();
                s.edit("Sequence Settings", |pr, _| {
                    if let Some(n) = str_p(&p, "name") {
                        pr.item_mut(id).ok_or(EngineError::NoSequence)?.name = n.to_string();
                    }
                    let q = pr.sequence_mut(id).ok_or(EngineError::NoSequence)?;
                    if let Some(w) = u64_p(&p, "width") {
                        q.settings.width = w as u32;
                    }
                    if let Some(h) = u64_p(&p, "height") {
                        q.settings.height = h as u32;
                    }
                    if let Some(f) = fps {
                        q.settings.frame_rate = f;
                    }
                    if let Some(sr) = u64_p(&p, "sampleRate") {
                        q.settings.sample_rate = sr as u32;
                    }
                    if let Some(m) = mix {
                        q.settings.audio_master = m;
                    }
                    if let Some(df) = bool_p(&p, "dropFrame") {
                        q.settings.drop_frame = df;
                    }
                    q.settings.par = extra.par;
                    q.settings.fields = extra.fields;
                    q.settings.preview_codec = extra.preview_codec.clone();
                    q.settings.max_bit_depth = extra.max_bit_depth;
                    q.settings.max_render_quality = extra.max_render_quality;
                    q.settings.composite_linear = extra.composite_linear;
                    q.settings.video_display = extra.video_display;
                    if let Some(f) = start {
                        q.start_timecode = f;
                    }
                    Ok(())
                })?;
                Ok(Value::Null)
            }
        ),
        cmd!(
            "sequence.savePreset",
            "Save Sequence Preset",
            [],
            None,
            r#"{"name":str,"description":str?,"width":u32?,"height":u32?,"fps":f64?,"sampleRate":u32?,"mix":str?,"dropFrame":bool?,"par":[num,den]?,"fields":str?,"previewCodec":str?,"maxBitDepth":bool?,"maxRenderQuality":bool?,"compositeLinear":bool?,"video":n?,"audio":n?}"#,
            always,
            |s, p| {
                const CMD: &str = "sequence.savePreset";
                let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty() && n.len() <= 128).ok_or_else(|| bad(CMD, "need a preset `name`"))?;
                let mut st = SequenceSettings::default();
                if let Some(w) = u64_p(p, "width") {
                    st.width = w.clamp(16, 16_384) as u32;
                }
                if let Some(h) = u64_p(p, "height") {
                    st.height = h.clamp(16, 16_384) as u32;
                }
                if let Some(fps) = fps_p(p, CMD)? {
                    st.frame_rate = fps;
                }
                if let Some(sr) = u64_p(p, "sampleRate") {
                    st.sample_rate = sr.clamp(8_000, 192_000) as u32;
                }
                if let Some(m) = str_p(p, "mix") {
                    st.audio_master = crate::mixer::channels_from(m).ok_or_else(|| bad(CMD, format!("unknown mix `{m}`")))?;
                }
                st.drop_frame = bool_p(p, "dropFrame").unwrap_or(false);
                video_settings_p(p, &mut st, CMD)?;
                st.preset = name.to_string();
                let preset = crate::autosave::UserSequencePreset {
                    name: name.to_string(),
                    description: str_p(p, "description").unwrap_or("").chars().take(1024).collect(),
                    settings: st,
                    video: u64_p(p, "video").unwrap_or(3).min(64) as u32,
                    audio: u64_p(p, "audio").unwrap_or(3).min(64) as u32,
                };
                let mut prefs = s.prefs.clone();
                // same name replaces the old preset
                prefs.sequence_presets.retain(|x| x.name != preset.name);
                prefs.sequence_presets.push(preset);
                s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
                Ok(json!({"presets": s.prefs.sequence_presets.len()}))
            }
        ),
        cmd!("sequence.deletePreset", "Delete Sequence Preset", [], None, r#"{"name":str}"#, always, |s, p| {
            let name = str_p(p, "name").ok_or_else(|| bad("sequence.deletePreset", "need `name`"))?;
            let mut prefs = s.prefs.clone();
            let n = prefs.sequence_presets.len();
            prefs.sequence_presets.retain(|x| x.name != name);
            if prefs.sequence_presets.len() == n {
                return Err(bad("sequence.deletePreset", format!("no preset named `{name}`")));
            }
            s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
            Ok(json!({"presets": s.prefs.sequence_presets.len()}))
        }),
        cmd!("sequence.renderEffectsInToOut", "Render Effects In to Out", ["Sequence"], Some("Enter"), r#"{"wait":bool=false}"#, has_seq, |s, p| {
            crate::previews::render(s, crate::previews::RenderMode::EffectsInToOut, p)
        }),
        cmd!("sequence.renderInToOut", "Render In to Out", ["Sequence"], None, r#"{"wait":bool=false}"#, has_seq, |s, p| {
            crate::previews::render(s, crate::previews::RenderMode::InToOut, p)
        }),
        cmd!("sequence.renderSelection", "Render Selection", ["Sequence"], None, r#"{"wait":bool=false}"#, has_selection, |s, p| {
            crate::previews::render(s, crate::previews::RenderMode::Selection, p)
        }),
        cmd!("sequence.renderAudio", "Render Audio", ["Sequence"], None, r#"{"wait":bool=false}"#, has_seq, |s, p| crate::previews::render_audio(s, p)),
        cmd!("sequence.deleteRenderFiles", "Delete Render Files", ["Sequence"], None, "{}", has_previews, |s, _| crate::previews::delete(s, false)),
        cmd!("sequence.deleteRenderFilesInToOut", "Delete Render Files In to Out", ["Sequence"], None, "{}", has_in_out, |s, _| {
            crate::previews::delete(s, true)
        }),
        query!("sequence.renderBar", "Render Bar", "{}", |s, _| crate::previews::bar_json(s)),
        cmd!("sequence.matchFrame", "Match Frame", ["Sequence"], Some("F"), "{}", has_seq, |s, _| {
            let t = s.playhead();
            let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
            // SRC-019: a selected clip under the playhead wins, then the topmost targeted track
            // (video top-down, then audio); any track only when no targeted track has a clip
            let tg = s.targeting().targeted;
            let order: Vec<&assembly_project::Track> = seq.video_tracks.iter().rev().chain(seq.audio_tracks.iter()).collect();
            let hit = order
                .iter()
                .filter_map(|tr| tr.item_at(t))
                .find(|i| s.state.selection.contains(&i.id))
                .or_else(|| order.iter().filter(|tr| tg.contains(&tr.id)).find_map(|tr| tr.item_at(t)))
                .or_else(|| order.iter().find_map(|tr| tr.item_at(t)));
            let hit = hit.ok_or_else(|| EngineError::Other("no clip at the playhead".into()))?.clone();
            let (mut item, mut st) = (hit.item, hit.source_time_at(t));
            let mut marks = true;
            // MC-046: a multi-camera clip matches the active angle's clip, not the source sequence
            if let Some(nested) = s.project.sequence(hit.item)
                && let Some(angle) = hit.multicam_angle(nested)
                && let Some(inner) = nested.angle_video_track_index(angle).and_then(|i| nested.video_tracks.get(i)).and_then(|tr| tr.item_at(st))
            {
                (item, st) = (inner.item, inner.source_time_at(st));
                marks = false; // ponytail: no source marks for a multicam angle's clip
            }
            // Source In/Out = the part of the media the timeline clip uses; Settings ▸ Timeline ▸
            // "Match frame sets in point" sets the In at the matched frame instead (no Out)
            if marks && s.project.item(item).is_some_and(|i| i.as_media().is_some()) {
                let src_fd = s.project.item(item).map_or(Tick(1), |i| i.frame_rate().frame_duration());
                let (a, b) = (hit.source_time_at(hit.start), hit.source_time_at(hit.end()));
                let (first, last) = (a.min(b), (a.max(b) - src_fd).max(a.min(b)));
                let (mark_in, mark_out) = if s.prefs.timeline.match_frame_sets_in { (st, None) } else { (first, Some(last)) };
                s.execute("project.setMarks", json!({"item": item.0, "in": mark_in.0, "out": mark_out.map(|o| o.0)}))?;
            }
            remember_source(s, item);
            s.state.source_item = Some(item);
            s.state.source_playhead = st;
            s.events.push(crate::Event::OpenSource(item));
            Ok(json!({"item": item.0}))
        }),
        // ================= Markers =================
        cmd!("markers.markIn", "Mark In", ["Markers"], Some("I"), r#"{"time":ticks?,"target":"program|source"}"#, always, |s, p| mark(s, p, true)),
        cmd!("markers.markOut", "Mark Out", ["Markers"], Some("O"), r#"{"time":ticks?,"target":"program|source"}"#, always, |s, p| mark(s, p, false)),
        cmd!("markers.markClip", "Mark Clip", ["Markers"], Some("X"), "{}", has_seq, |s, _| {
            let t = s.playhead();
            let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
            let tg = s.targeting().targeted;
            // SRC-017: the clip on the topmost targeted track (top video track down, then A1 down)
            let r = seq
                .video_tracks
                .iter()
                .rev()
                .chain(seq.audio_tracks.iter())
                .filter(|tr| tg.contains(&tr.id))
                .find_map(|tr| tr.item_at(t).map(|i| i.range()))
                .ok_or_else(|| EngineError::Other("no clip at the playhead".into()))?;
            let fd = s.sequence_rate().frame_duration();
            s.edit_sequence("Mark Clip", |q, _, _| {
                q.mark_in = Some(r.start);
                q.mark_out = Some(r.end() - fd);
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("markers.markSelection", "Mark Selection", ["Markers"], Some("/"), "{}", has_selection, |s, _| {
            let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
            let sel = s.state.selection.clone();
            let items: Vec<_> = sel.iter().filter_map(|c| seq.find_item(*c).map(|(_, i)| i.range())).collect();
            let a = items.iter().map(|r| r.start).min().unwrap_or_default();
            let b = items.iter().map(|r| r.end()).max().unwrap_or_default();
            let fd = s.sequence_rate().frame_duration();
            s.edit_sequence("Mark Selection", |q, _, _| {
                q.mark_in = Some(a);
                q.mark_out = Some(b - fd);
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("markers.goToIn", "Go to In", ["Markers"], Some("Shift+I"), "{}", has_seq, |s, _| {
            if let Some(i) = s.active_sequence().and_then(|q| q.mark_in) {
                s.set_playhead(i);
            }
            Ok(Value::Null)
        }),
        cmd!("markers.goToOut", "Go to Out", ["Markers"], Some("Shift+O"), "{}", has_seq, |s, _| {
            if let Some(o) = s.active_sequence().and_then(|q| q.mark_out) {
                s.set_playhead(o);
            }
            Ok(Value::Null)
        }),
        cmd!("markers.clearIn", "Clear In", ["Markers"], Some("Cmd+Shift+I"), "{}", has_seq, |s, _| {
            s.edit_sequence("Clear In", |q, _, _| {
                q.mark_in = None;
                q.split.video_in = None;
                q.split.audio_in = None;
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("markers.clearOut", "Clear Out", ["Markers"], Some("Cmd+Shift+O"), "{}", has_seq, |s, _| {
            s.edit_sequence("Clear Out", |q, _, _| {
                q.mark_out = None;
                q.split.video_out = None;
                q.split.audio_out = None;
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("markers.clearInOut", "Clear In and Out", ["Markers"], Some("Cmd+Shift+X"), "{}", has_seq, |s, _| {
            s.edit_sequence("Clear In and Out", |q, _, _| {
                q.mark_in = None;
                q.mark_out = None;
                q.split = Default::default();
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        // TL-072: dragging the shaded In/Out range on the ruler moves both marks in one undo step
        cmd!("markers.setInOut", "Move In and Out", [], None, r#"{"in":ticks,"out":ticks}"#, has_seq, |s, p| {
            let (Some(a), Some(b)) = (p.get("in").and_then(Value::as_i64).map(Tick), p.get("out").and_then(Value::as_i64).map(Tick)) else {
                return Err(bad("markers.setInOut", "need `in` and `out`"));
            };
            if a < Tick::ZERO || b < a {
                return Err(bad("markers.setInOut", "In must be at or after 0 and not after Out"));
            }
            s.edit_sequence("Move In and Out", |q, _, _| {
                (q.mark_in, q.mark_out) = (Some(a), Some(b));
                q.split = Default::default();
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!(
            "markers.add",
            "Add Marker",
            ["Markers"],
            Some("M"),
            r#"{"time":ticks?,"name":str?,"comment":str?,"color":label?,"durationFrames":i64?,"clip":id? (a clip marker on that timeline clip),"target":"source"? (a clip marker on the Source monitor clip)}"#,
            has_seq,
            |s, p| {
                if p.get("clip").is_some() || str_p(p, "target") == Some("source") {
                    return crate::marker_tools::add_clip_marker(s, p);
                }
                let (_seq, ph) = marker_list_mut(s)?;
                let t = time_p(s, p, "").unwrap_or(ph);
                let name = str_p(p, "name").unwrap_or("").to_string();
                let comment = str_p(p, "comment").unwrap_or("").to_string();
                let color = crate::marker_tools::marker_color("markers.add", p)?;
                let dur = p.get("durationFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f)).unwrap_or_default();
                let id = s.edit_sequence("Add Marker", |q, ctx, _| {
                    let id = MarkerId(ctx.alloc());
                    q.markers.push(Marker { id, start: t, duration: dur, name, comment, kind: MarkerKind::Comment, color });
                    q.markers.sort_by_key(|m| m.start);
                    Ok(id)
                })?;
                Ok(json!({"marker": id.0}))
            }
        ),
        cmd!("markers.goNext", "Go to Next Marker", ["Markers"], Some("Shift+M"), "{}", has_seq, |s, _| {
            let t = s.playhead();
            if let Some(m) = s.active_sequence().and_then(|q| q.markers.iter().map(|m| m.start).find(|m| *m > t)) {
                s.set_playhead(m);
            }
            Ok(Value::Null)
        }),
        cmd!("markers.goPrev", "Go to Previous Marker", ["Markers"], Some("Cmd+Shift+M"), "{}", has_seq, |s, _| {
            let t = s.playhead();
            if let Some(m) = s.active_sequence().and_then(|q| q.markers.iter().rev().map(|m| m.start).find(|m| *m < t)) {
                s.set_playhead(m);
            }
            Ok(Value::Null)
        }),
        cmd!("markers.clearCurrent", "Clear Selected Marker", ["Markers"], Some("Cmd+Alt+M"), r#"{"marker":id?}"#, has_seq, |s, p| {
            if let Some(id) = u64_p(p, "marker") {
                return crate::marker_tools::delete(s, MarkerId(id));
            }
            let t = s.playhead();
            s.edit_sequence("Clear Marker", |q, _, _| {
                q.markers.retain(|m| m.start != t);
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("markers.clearAll", "Clear Markers", ["Markers"], Some("Cmd+Alt+Shift+M"), "{}", has_seq, |s, _| {
            s.edit_sequence("Clear All Markers", |q, _, _| {
                q.markers.clear();
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!(
            "markers.edit",
            "Edit Marker…",
            [],
            None,
            r#"{"marker":id,"name":str?,"comment":str?,"color":label?,"kind":"comment|chapter|segmentation|webLink|flashCue"?,"time":ticks?,"duration":ticks?|"durationFrames":i64?|"durationTimecode":str?}"#,
            has_seq,
            crate::marker_tools::edit
        ),
        cmd!(
            "markers.export",
            "Markers…",
            ["File", "Export"],
            None,
            r#"{"path":str,"format":"csv|html"? (default: from the extension)}"#,
            has_seq,
            crate::marker_tools::export
        ),
        cmd!(
            "markers.import",
            "Import Markers…",
            [],
            None,
            r#"{"path":str (a marker CSV: In and optional Marker Name, Description, Out, Duration, Marker Type, Color columns)}"#,
            has_seq,
            crate::marker_tools::import
        ),
        // ================= Playhead / navigation =================
        cmd!(
            "playhead.set",
            "Go to Time",
            [],
            None,
            r#"{"time":ticks|"frame":i64|"seconds":f64|"timecode":str,"audioUnits":bool? (AUD-079: snap to an audio sample, not a frame)}"#,
            has_seq,
            |s, p| {
                let t = time_p(s, p, "").ok_or_else(|| bad("playhead.set", "need time/frame/seconds/timecode"))?;
                if bool_p(p, "audioUnits").unwrap_or(false) {
                    s.set_playhead_sample(t);
                } else {
                    s.set_playhead(t);
                }
                Ok(json!({"time": s.playhead().0}))
            }
        ),
        cmd!("playhead.step", "Step Frames", [], None, r#"{"frames":i64|"samples":i64 (AUD-079: audio samples, Show Audio Time Units)}"#, has_seq, |s, p| {
            if let Some(n) = p.get("samples").and_then(Value::as_i64) {
                let sr = s.active_sequence().map_or(48_000, |q| q.settings.sample_rate.max(1)) as i64;
                // ponytail: clamped to a huge but representable time (hostile counts)
                let at = s.playhead().to_units_floor(sr).saturating_add(n).min(Tick(i64::MAX / 2).to_units_floor(sr));
                s.set_playhead_sample(Tick::from_units(at.max(0), sr));
                return Ok(json!({"sample": s.playhead().to_units_floor(sr)}));
            }
            let n = p.get("frames").and_then(Value::as_i64).unwrap_or(1);
            let r = s.sequence_rate();
            let f = r.frame_at(s.playhead()) + n;
            s.set_playhead(r.tick_of(f.max(0)));
            Ok(json!({"frame": r.frame_at(s.playhead())}))
        }),
        cmd!("playhead.stepForward", "Step Forward One Frame", [], Some("Right"), "{}", has_seq, |s, _| s.execute("playhead.step", json!({"frames": 1}))),
        cmd!("playhead.stepBack", "Step Back One Frame", [], Some("Left"), "{}", has_seq, |s, _| s.execute("playhead.step", json!({"frames": -1}))),
        // Settings ▸ Playback ▸ Step forward/back many
        cmd!("playhead.stepForward5", "Step Forward Five Frames", [], Some("Shift+Right"), "{}", has_seq, |s, _| {
            let n = s.prefs.playback.step_many_frames as i64;
            s.execute("playhead.step", json!({"frames": n}))
        }),
        cmd!("playhead.stepBack5", "Step Back Five Frames", [], Some("Shift+Left"), "{}", has_seq, |s, _| {
            let n = s.prefs.playback.step_many_frames as i64;
            s.execute("playhead.step", json!({"frames": -n}))
        }),
        // Up / Down: edit points on the targeted tracks (Shift+Up / Shift+Down: any track)
        cmd!("playhead.nextEdit", "Go to Next Edit Point", [], Some("Down"), "{}", has_seq, |s, _| crate::keyboard::go_to_edit(s, true, false)),
        cmd!("playhead.prevEdit", "Go to Previous Edit Point", [], Some("Up"), "{}", has_seq, |s, _| crate::keyboard::go_to_edit(s, false, false)),
        cmd!("playhead.start", "Go to Sequence Start", [], Some("Home"), "{}", has_seq, |s, _| {
            s.set_playhead(Tick::ZERO);
            Ok(Value::Null)
        }),
        cmd!("playhead.end", "Go to Sequence End", [], Some("End"), "{}", has_seq, |s, _| {
            let e = s.active_sequence().map(|q| q.duration()).unwrap_or_default();
            s.set_playhead(e);
            Ok(Value::Null)
        }),
        // ================= Source monitor =================
        cmd!("source.open", "Open in Source Monitor", [], None, r#"{"item":id?,"recent":bool?}"#, always, |s, p| {
            let id = item_p(p, "item")
                .or(s.state.project_selection.first().copied())
                .ok_or_else(|| bad("source.open", "need `item` (or a Project panel selection)"))?;
            s.project.item(id).ok_or_else(|| bad("source.open", "no such item"))?;
            // `recent`: reopened from the history drop-down, at the position it was left at
            let back = remember_source(s, id).filter(|_| bool_p(p, "recent").unwrap_or(false));
            s.state.source_item = Some(id);
            s.state.source_clip = None;
            // a subclip opens at its In point
            s.state.source_playhead = back.unwrap_or_else(|| crate::clip_ops::source_view(s, id).map(|v| v.start).unwrap_or_default());
            s.events.push(crate::Event::OpenSource(id));
            Ok(Value::Null)
        }),
        // SRC-042: the Source monitor history drop-down's Close / Close All
        cmd!("source.close", "Close", [], None, "{}", source_loaded, |s, _| {
            let cur = s.state.source_item.ok_or_else(|| bad("source.close", "no clip in the Source monitor"))?;
            s.state.source_history.retain(|(i, _)| *i != cur);
            s.state.source_history.retain(|(i, _)| s.project.item(*i).is_some());
            s.state.source_clip = None;
            match s.state.source_history.first().copied() {
                Some((next, at)) => {
                    s.state.source_item = Some(next);
                    s.state.source_playhead = at;
                    s.events.push(crate::Event::OpenSource(next));
                }
                None => s.state.source_item = None,
            }
            Ok(json!({"item": s.state.source_item.map(|i| i.0)}))
        }),
        cmd!("source.closeAll", "Close All", [], None, "{}", source_loaded, |s, _| {
            s.state.source_history.clear();
            s.state.source_item = None;
            s.state.source_clip = None;
            Ok(Value::Null)
        }),
        // SRC-045: double-click a timeline clip; Source marks then trim that clip
        cmd!("source.openClip", "Open Clip in Source Monitor", [], None, r#"{"clip":id}"#, has_seq, |s, p| {
            let id = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad("source.openClip", "need `clip`"))?;
            let c = s.active_sequence().and_then(|q| q.find_item(id)).map(|(_, c)| c.clone()).ok_or_else(|| bad("source.openClip", "no such clip"))?;
            s.project.item(c.item).ok_or_else(|| bad("source.openClip", "the clip's media is gone"))?;
            remember_source(s, c.item);
            s.state.source_item = Some(c.item);
            s.state.source_clip = Some(id);
            s.state.source_playhead = c.source_in;
            s.events.push(crate::Event::OpenSource(c.item));
            Ok(Value::Null)
        }),
        cmd!("source.setPlayhead", "Set Source Playhead", [], None, r#"{"time":ticks|"frame":i64|"seconds":f64|"timecode":str}"#, always, |s, p| {
            let item = s.state.source_item.ok_or_else(|| EngineError::Other("no source clip".into()))?;
            let view = crate::clip_ops::source_view(s, item);
            let rate = view.as_ref().map(|v| v.rate).unwrap_or_default();
            // typed timecode: absolute, or +/- relative to the Source playhead
            let typed = match str_p(p, "timecode") {
                Some(tc) => Some(
                    parse_timecode(tc, rate, false, rate.frame_at(s.state.source_playhead))
                        .map(|f| rate.tick_of(f))
                        .map_err(|e| bad("source.setPlayhead", format!("timecode: {e}")))?,
                ),
                None => None,
            };
            let t = typed
                .or(p.get("time").and_then(Value::as_i64).map(Tick))
                .or_else(|| p.get("frame").and_then(Value::as_i64).map(|f| rate.tick_of(f)))
                .or_else(|| f64_p(p, "seconds").map(Tick::from_seconds_f64))
                .unwrap_or_default();
            // the Source monitor's span: a subclip that restricts trims keeps the playhead inside it
            let (lo, hi) = view.map(|v| (v.start, v.end)).unwrap_or((Tick::ZERO, Tick::MAX));
            s.state.source_playhead = rate.snap(t.clamp(lo, (hi - rate.frame_duration()).max(lo))).max(lo);
            Ok(json!({"time": s.state.source_playhead.0}))
        }),
        query!("source.inspect", "Inspect Source Monitor", "{}", |s, _| {
            let Some(item) = s.state.source_item else { return Ok(json!({"item": null})) };
            let v = crate::clip_ops::source_view(s, item).ok_or_else(|| bad("source.inspect", "the source item is gone"))?;
            Ok(v.to_json(s.state.source_playhead))
        }),
        cmd!(
            "source.insert",
            "Insert",
            ["Clip"],
            Some(","),
            r#"{"items":[id]?,"fit":"speed"|"ignoreSourceIn"|"ignoreSourceOut"|"ignoreSequenceIn"|"ignoreSequenceOut"?}"#,
            has_source_or_project_selection,
            |s, p| edit_items_or_source(s, p, true)
        ),
        cmd!(
            "source.overwrite",
            "Overwrite",
            ["Clip"],
            Some("."),
            r#"{"items":[id]?,"fit":"speed"|"ignoreSourceIn"|"ignoreSourceOut"|"ignoreSequenceIn"|"ignoreSequenceOut"?}"#,
            has_source_or_project_selection,
            |s, p| edit_items_or_source(s, p, false)
        ),
        // ================= Timeline gestures =================
        cmd!(
            "timeline.place",
            "Place Clip",
            [],
            None,
            r#"{"item":id,"track":"V1"|id?,"audioTrack":"A1"|id?,"time":ticks|"frame":i64|"seconds":f64|"at":f64|"marker:<ref>" (+"offset":f64 s),"until":f64|"marker:<ref>"? (sets duration),"insert":bool,"sourceIn":ticks?,"duration":ticks?,"sourceInSeconds":f64 (from the media start)?,"durationSeconds":f64?,"video":bool?,"audio":bool?,"addTracks":bool?,"trackName":str?,"fit":"fill" (cover the frame, centred crop)|"follow" (cover + Reframe follows the subject)|"fit" (whole picture, bars)|"none" (100%)? (default: the Default Media Scaling setting; other-orientation footage fills)}"#,
            has_seq,
            |s, p| {
                if bool_p(p, "addTracks") == Some(true) {
                    let mut rest = p.clone();
                    if let Some(o) = rest.as_object_mut() {
                        o.remove("addTracks");
                        o.remove("trackName");
                    }
                    return crate::podcast_sources::atomic(s, "Place Clip", |work| {
                        add_named_tracks(work, ["track", "audioTrack"].into_iter().filter_map(|k| p.get(k)), str_p(p, "trackName"))?;
                        work.execute("timeline.place", rest)
                    });
                }
                let item = item_p(p, "item").ok_or_else(|| bad("timeline.place", "need `item`"))?;
                let at_raw = time_p(s, p, "").unwrap_or(s.playhead());
                // on the frame grid (seconds rarely land on a frame): start and end snap on their
                // own, so clips placed end to end stay end to end (no sub-frame gaps or slivers)
                let at = if p.get("time").is_some() { at_raw } else { s.sequence_rate().snap_nearest(at_raw) };
                let tg = s.targeting();
                // `video` / `audio: false`: Drag Video Only / Drag Audio Only
                let v = track_p(s, p, "track").or(tg.video_dest).filter(|_| bool_p(p, "video").unwrap_or(true));
                let a = track_p(s, p, "audioTrack").or(tg.audio_dest).filter(|_| bool_p(p, "audio").unwrap_or(true));
                let (mi, end) = place_range(s, item).ok_or_else(|| bad("timeline.place", "no such item"))?;
                let secs = |k: &str| f64_p(p, k).filter(|x| x.is_finite() && *x >= 0.0).map(|x| s.sequence_rate().snap_nearest(Tick::from_seconds_f64(x)));
                let sin = p.get("sourceIn").and_then(Value::as_i64).map(Tick).or_else(|| secs("sourceInSeconds").map(|t| mi + t)).unwrap_or(mi);
                let dur_end = f64_p(p, "durationSeconds")
                    .filter(|x| x.is_finite() && *x >= 0.0 && p.get("time").is_none())
                    .map(|x| s.sequence_rate().snap_nearest(at_raw + Tick::from_seconds_f64(x)) - at)
                    .filter(|d| *d > Tick::ZERO);
                let dur = p.get("duration").and_then(Value::as_i64).map(Tick).or(dur_end).or_else(|| secs("durationSeconds")).unwrap_or_else(|| end - sin);
                // `fit`: this placement's media scaling, in place of the Default Media Scaling setting
                let fit = match str_p(p, "fit") {
                    None => None,
                    Some("fill" | "cover" | "crop") => Some("fill"),
                    Some("follow" | "auto" | "reframe") => Some("follow"),
                    Some("fit" | "contain" | "letterbox") => Some("setToFrameSize"),
                    Some("none") => Some("keep"),
                    Some(f) => return Err(bad("timeline.place", format!("unknown fit `{f}` (fill, follow, fit, none)"))),
                };
                let saved = fit.map(|f| std::mem::replace(&mut s.prefs.media.default_media_scaling, f.into()));
                let placed = place_item(s, item, TimeRange::new(sin, dur), at, v, a, bool_p(p, "insert").unwrap_or(false), "Place Clip", None);
                if let Some(old) = saved {
                    s.prefs.media.default_media_scaling = old;
                }
                let ids = placed?;
                Ok(json!({"clips": ids.iter().map(|c| c.0).collect::<Vec<_>>()}))
            }
        ),
        cmd!("timeline.placeMany", "Place Clips", [], None, r#"{"clips":[timeline.place params, 1..500] (all placed or none; one Undo)}"#, has_seq, |s, p| {
            const CMD: &str = "timeline.placeMany";
            let list = p.get("clips").and_then(Value::as_array).filter(|a| !a.is_empty() && a.len() <= 500).cloned();
            let list = list.ok_or_else(|| bad(CMD, "`clips` is a list of 1–500 timeline.place params"))?;
            crate::podcast_sources::atomic(s, "Place Clips", |work| {
                let mut out = Vec::new();
                for (i, c) in list.into_iter().enumerate() {
                    let r = work.execute("timeline.place", c).map_err(|e| bad(CMD, format!("clips[{i}]: {e}")))?;
                    out.push(r["clips"].clone());
                }
                Ok(json!({"clips": out}))
            })
        }),
        cmd!("timeline.select", "Select Clips", [], None, r#"{"clips":[id],"add":bool,"toggle":bool,"linked":bool?}"#, has_seq, |s, p| {
            let clips: Vec<ClipId> =
                p.get("clips").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_u64().map(ClipId)).collect()).unwrap_or_default();
            // a click on a locked clip selects nothing, not even its unlocked partner
            let clips = unlocked(s, clips);
            // TL-088: grouped clips select together (and then their links); Option-click (linked:false) picks one
            let clips = if bool_p(p, "linked").unwrap_or(true) { unlocked(s, with_links(s, &with_groups(s, &clips))) } else { clips };
            // selecting clips leaves trim mode (the reference editor: clip and edit point selections are exclusive)
            s.state.edit_points.clear();
            s.state.selected_transition = None;
            s.state.more_transitions.clear();
            s.state.trim_shift = Default::default();
            if bool_p(p, "toggle").unwrap_or(false) {
                for c in clips {
                    if let Some(i) = s.state.selection.iter().position(|x| *x == c) {
                        s.state.selection.remove(i);
                    } else {
                        s.state.selection.push(c);
                    }
                }
            } else if bool_p(p, "add").unwrap_or(false) {
                for c in clips {
                    if !s.state.selection.contains(&c) {
                        s.state.selection.push(c);
                    }
                }
            } else {
                s.state.selection = clips;
                s.state.caption_selection.clear();
            }
            Ok(json!({"selection": s.state.selection.iter().map(|c| c.0).collect::<Vec<_>>()}))
        }),
        cmd!(
            "timeline.selectTransition",
            "Select Transition",
            [],
            None,
            r#"{"transition":id|null,"add":bool? (Shift-click: toggle it in the selection)}"#,
            has_seq,
            |s, p| {
                const CMD: &str = "timeline.selectTransition";
                let id = p.get("transition").and_then(Value::as_u64).map(TransitionId);
                if let Some(id) = id {
                    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
                    if !q.all_tracks().any(|t| t.transitions.iter().any(|x| x.id == id)) {
                        return Err(bad(CMD, format!("no transition {}", id.0)));
                    }
                }
                // a transition selection replaces the clip, caption and edit point selections
                s.state.selection.clear();
                s.state.caption_selection.clear();
                s.state.edit_points.clear();
                s.state.trim_shift = Default::default();
                match id {
                    // Shift-click: toggle it; the newest one is the primary (shown in Effect Controls)
                    Some(id) if bool_p(p, "add").unwrap_or(false) => {
                        let mut all = selected_transitions(s);
                        if let Some(i) = all.iter().position(|x| *x == id) {
                            all.remove(i);
                        } else {
                            all.insert(0, id);
                        }
                        s.state.selected_transition = all.first().copied();
                        s.state.more_transitions = all.get(1..).unwrap_or_default().to_vec();
                    }
                    _ => {
                        s.state.selected_transition = id;
                        s.state.more_transitions.clear();
                    }
                }
                let all: Vec<u64> = selected_transitions(s).iter().map(|t| t.0).collect();
                Ok(json!({"transition": s.state.selected_transition.map(|i| i.0), "transitions": all}))
            }
        ),
        cmd!(
            "timeline.move",
            "Move Clips",
            [],
            None,
            r#"{"moves":[{"clip":id,"track":id|"V2","time":ticks|"seconds":f64}],"insert":bool,"copy":bool?,"rearrange":bool?,"addTracks":bool?}"#,
            has_seq,
            |s, p| {
                let parse = |s: &Session| -> Vec<(ClipId, TrackId, Tick)> {
                    p.get("moves")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|m| {
                                    let t = m
                                        .get("time")
                                        .and_then(Value::as_i64)
                                        .map(Tick)
                                        .or_else(|| m.get("seconds").and_then(Value::as_f64).map(Tick::from_seconds_f64))?;
                                    Some((clip_p(m, "clip")?, track_p(s, m, "track")?, t))
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let add_tracks = bool_p(p, "addTracks").unwrap_or(false);
                if !add_tracks && parse(s).is_empty() {
                    return Err(bad("timeline.move", "need `moves`"));
                }
                let ins = bool_p(p, "insert").unwrap_or(false);
                // Option-drag: duplicate the clips at the destination, originals stay
                let copy = bool_p(p, "copy").unwrap_or(false);
                // Cmd+Option drag (TL-061): extract from the old place, insert at the drop point
                let rearrange = bool_p(p, "rearrange").unwrap_or(false);
                let label = match (copy, ins) {
                    _ if rearrange => "Rearrange",
                    (true, _) => "Duplicate",
                    (false, true) => "Move (Insert)",
                    (false, false) => "Move",
                };
                crate::podcast_sources::atomic(s, label, |work| {
                    if add_tracks {
                        add_named_tracks(work, p.get("moves").and_then(Value::as_array).into_iter().flatten().filter_map(|m| m.get("track")), None)?;
                    }
                    let moves = parse(work);
                    if moves.is_empty() {
                        return Err(bad("timeline.move", "need `moves`"));
                    }
                    let seq = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
                    let lineage = work.edit_sequence_with(label, copy, |q, ctx, st| {
                        if rearrange {
                            return Ok(edit::rearrange_items_with_lineage(q, &moves, ctx)?);
                        }
                        if !copy {
                            return Ok(edit::move_items_with_lineage(q, &moves, ins, ctx)?);
                        }
                        let mut links = std::collections::HashMap::new();
                        let mut placements = Vec::new();
                        // a copy stays linked only to copies of its partners (AUD-027: Option-drag of
                        // just the audio side gives an unlinked audio clip)
                        let copied: Vec<u64> = moves.iter().filter_map(|(c, _, _)| q.find_item(*c).and_then(|(_, i)| i.link)).collect();
                        for (c, track, time) in &moves {
                            let Some((_, it)) = q.find_item(*c) else { continue };
                            let mut it = it.clone();
                            it.id = ClipId(ctx.alloc());
                            it.start = *time;
                            if let Some(l) = it.link {
                                it.link = (copied.iter().filter(|x| **x == l).count() > 1).then(|| *links.entry(l).or_insert_with(|| ctx.alloc()));
                            }
                            placements.push((*track, it));
                        }
                        let (ids, lineage) =
                            if ins { edit::insert_with_lineage(q, placements, ctx)? } else { edit::overwrite_with_lineage(q, placements, ctx)? };
                        st.selection = ids;
                        Ok(lineage)
                    })?;
                    crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
                    Ok(Value::Null)
                })?;
                Ok(Value::Null)
            }
        ),
        cmd!(
            "timeline.trim",
            "Trim Edit",
            [],
            None,
            r#"{"clip":id,"edge":"in|out","mode":"regular|ripple","delta":ticks|"deltaFrames":i64|"deltaSeconds":f64 (+ = later, - = earlier),"linked":bool?,"cut":bool?} cut (ripple): every clip cut at that frame (picture, sound, B-roll) trims with it and sync-locked tracks stay in sync"#,
            has_seq,
            |s, p| {
                let c = clip_p(p, "clip").ok_or_else(|| bad("timeline.trim", "need `clip`"))?;
                let whole_cut = bool_p(p, "cut") == Some(true);
                let edge = if str_p(p, "edge") == Some("in") { Edge::In } else { Edge::Out };
                let mode = if str_p(p, "mode") == Some("ripple") { TrimMode::Ripple } else { TrimMode::Regular };
                let d = p
                    .get("delta")
                    .and_then(Value::as_i64)
                    .map(Tick)
                    .or_else(|| p.get("deltaFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f)))
                    // seconds snap to the nearest frame, like every trim
                    .or_else(|| {
                        p.get("deltaSeconds").and_then(Value::as_f64).map(|x| s.sequence_rate().tick_of((x * s.sequence_rate().as_f64()).round() as i64))
                    })
                    .unwrap_or_default();
                let clips = trim_partners(s, p, c);
                let applied = s.edit_sequence(if mode == TrimMode::Ripple { "Ripple Trim" } else { "Trim" }, |q, ctx, st| {
                    let before = q.find_item(c).map(|(_, i)| i.range());
                    let dd = if whole_cut && mode == TrimMode::Ripple {
                        edit::ripple_trim_cut(q, c, edge, d, ctx)?
                    } else {
                        trim_linked(q, ctx, c, &clips, edge, mode, d)?
                    };
                    if mode == TrimMode::Ripple
                        && st.ripple_sequence_markers
                        && let Some(r) = before
                    {
                        let (from, shift) = match edge {
                            Edge::In if dd > Tick::ZERO => (r.start + dd, -dd),
                            Edge::In => (r.start, -dd),
                            Edge::Out => (r.end(), dd),
                        };
                        crate::sequence_tools::ripple_markers(&mut q.markers, from, shift);
                    }
                    Ok(dd)
                })?;
                Ok(json!({"delta": applied.0}))
            }
        ),
        // ================= Trim mode =================
        cmd!(
            "trim.selectEditPoint",
            "Select Edit Point",
            [],
            None,
            r#"{"clip":id,"edge":"in|out","kind":"trim|ripple|roll","add":bool?,"linked":bool?}"#,
            has_seq,
            |s, p| { crate::trim::select(s, p) }
        ),
        cmd!("trim.selectNearest", "Select Nearest Edit Point", [], None, r#"{"kind":"rippleIn|rippleOut|roll|trimIn|trimOut"}"#, has_seq, |s, p| {
            crate::trim::select_nearest(s, p)
        }),
        cmd!("trim.edit", "Trim Edit", ["Sequence"], Some("Shift+T"), "{}", has_seq, |s, _| {
            if s.state.edit_points.is_empty() {
                crate::trim::select_nearest(s, &json!({"kind": "roll"}))
            } else {
                Ok(json!({"editPoints": s.state.edit_points}))
            }
        }),
        cmd!("trim.clear", "Clear Edit Point Selection", [], None, "{}", has_edit_points, |s, _| {
            s.state.edit_points.clear();
            s.state.trim_shift = Default::default();
            s.trim_play.around = None;
            Ok(Value::Null)
        }),
        cmd!("trim.toggleType", "Toggle Trim Type", [], Some("Ctrl+T"), "{}", has_edit_points, |s, _| crate::trim::toggle_type(s)),
        cmd!("trim.backward", "Trim Backward", [], Some("Alt+Left"), "{}", has_edit_points, |s, _| crate::trim::nudge(s, &json!({"frames": -1}))),
        cmd!("trim.forward", "Trim Forward", [], Some("Alt+Right"), "{}", has_edit_points, |s, _| crate::trim::nudge(s, &json!({"frames": 1}))),
        cmd!("trim.backwardMany", "Trim Backward Many", [], Some("Alt+Shift+Left"), "{}", has_edit_points, |s, _| {
            let n = -(s.prefs.trim.large_trim_offset as i64);
            crate::trim::nudge(s, &json!({"frames": n}))
        }),
        cmd!("trim.forwardMany", "Trim Forward Many", [], Some("Alt+Shift+Right"), "{}", has_edit_points, |s, _| {
            let n = s.prefs.trim.large_trim_offset as i64;
            crate::trim::nudge(s, &json!({"frames": n}))
        }),
        // Shift+D (the reference editor preset): selected clips get transitions at their edges, else the
        // selected edit points (trim mode) do.
        cmd!(
            "trim.applyDefaultTransition",
            "Apply Default Transitions to Selection",
            ["Sequence"],
            None,
            "{}",
            crate::sequence_extras::has_clips_or_edit_points,
            |s, _| { crate::sequence_extras::apply_default_transitions(s, &json!({})) }
        ),
        cmd!("trim.shuttle", "Dynamic Trim (Shuttle)", [], None, r#"{"direction":"forward|reverse","slow":bool?,"clock":seconds}"#, has_edit_points, |s, p| {
            crate::trim::shuttle(s, p)
        }),
        cmd!("trim.drag", "Drag Trim (Trim Monitor)", [], None, r#"{"frames":i64}"#, has_edit_points, |s, p| crate::trim::drag(s, p)),
        cmd!("trim.shuttleStop", "Dynamic Trim Stop", [], None, r#"{"clock":seconds?}"#, has_seq, |s, p| crate::trim::stop(s, p)),
        cmd!("trim.cancelDynamic", "Cancel Dynamic Trim", [], None, "{}", has_seq, |s, _| crate::trim::cancel(s)),
        cmd!("trim.playAround", "Play Around Edit", [], None, r#"{"clock":seconds,"loop":bool=true,"toggle":bool?}"#, has_seq, |s, p| {
            crate::trim::play_around(s, p)
        }),
        CommandSpec {
            id: "trim.tick",
            label: "Advance Trim Playback",
            menu: &[],
            shortcut: None,
            params: r#"{"clock":seconds}"#,
            enabled: has_seq,
            run: |s, p| crate::trim::tick(s, p.get("clock").and_then(Value::as_f64).unwrap_or(0.0)),
            journal: false,
        },
        query!("trim.monitor", "Trim Monitor State", "{}", |s, _| Ok(crate::trim::monitor_info(s))),
        cmd!("trim.nudge", "Trim by Frames", [], None, r#"{"frames":i64}"#, has_edit_points, |s, p| crate::trim::nudge(s, p)),
        cmd!("trim.extendToPlayhead", "Extend Selected Edit to Playhead", [], Some("E"), "{}", has_edit_points, |s, _| { crate::trim::extend_to_playhead(s) }),
        cmd!("trim.ripplePrevious", "Ripple Trim Previous Edit to Playhead", [], Some("Q"), "{}", has_seq, |s, _| crate::trim::to_playhead(
            s,
            &json!({"side": "previous", "ripple": true})
        )),
        cmd!("trim.rippleNext", "Ripple Trim Next Edit to Playhead", [], Some("W"), "{}", has_seq, |s, _| crate::trim::to_playhead(
            s,
            &json!({"side": "next", "ripple": true})
        )),
        cmd!("trim.previous", "Trim Previous Edit to Playhead", [], Some("Alt+Q"), "{}", has_seq, |s, _| crate::trim::to_playhead(
            s,
            &json!({"side": "previous", "ripple": false})
        )),
        cmd!("trim.next", "Trim Next Edit to Playhead", [], Some("Alt+W"), "{}", has_seq, |s, _| crate::trim::to_playhead(
            s,
            &json!({"side": "next", "ripple": false})
        )),
        cmd!("timeline.roll", "Rolling Edit", [], None, r#"{"left":id,"right":id,"delta":ticks|"deltaFrames":i64,"linked":bool?}"#, has_seq, |s, p| {
            let (l, r) = (
                clip_p(p, "left").ok_or_else(|| bad("timeline.roll", "need `left`"))?,
                clip_p(p, "right").ok_or_else(|| bad("timeline.roll", "need `right`"))?,
            );
            let d = p
                .get("delta")
                .and_then(Value::as_i64)
                .map(Tick)
                .or_else(|| p.get("deltaFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f)))
                .unwrap_or_default();
            let linked = bool_p(p, "linked") != Some(false) && s.state.linked_selection;
            let x = s.edit_sequence("Rolling Edit", |q, ctx, _| roll_linked(q, ctx, l, r, d, linked))?;
            Ok(json!({"delta": x.0}))
        }),
        cmd!("timeline.slip", "Slip", [], None, r#"{"clip":id,"delta":ticks|"deltaFrames":i64}"#, has_seq, |s, p| {
            let c = clip_p(p, "clip").ok_or_else(|| bad("timeline.slip", "need `clip`"))?;
            let d = p
                .get("delta")
                .and_then(Value::as_i64)
                .map(Tick)
                .or_else(|| p.get("deltaFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f)))
                .unwrap_or_default();
            let clips = with_links(s, &[c]);
            s.edit_sequence("Slip", |q, ctx, _| {
                // Linked partners stop together at the shortest available source handle.
                let mut dd = d;
                for c in &clips {
                    let applied = edit::slip(&mut q.clone(), *c, dd, ctx)?;
                    if applied.0.unsigned_abs() < dd.0.unsigned_abs() {
                        dd = applied;
                    }
                }
                for c in &clips {
                    edit::slip(q, *c, dd, ctx)?;
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("timeline.slide", "Slide", [], None, r#"{"clip":id,"delta":ticks|"deltaFrames":i64}"#, has_seq, |s, p| {
            let c = clip_p(p, "clip").ok_or_else(|| bad("timeline.slide", "need `clip`"))?;
            let d = p
                .get("delta")
                .and_then(Value::as_i64)
                .map(Tick)
                .or_else(|| p.get("deltaFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f)))
                .unwrap_or_default();
            let clips = with_links(s, &[c]);
            s.edit_sequence("Slide", |q, ctx, _| {
                // clamp across all linked partners, then slide them by the common delta
                let mut dd = d;
                for c in &clips {
                    let x = edit::slide(&mut q.clone(), *c, dd, ctx)?;
                    // unsigned: an extreme delta (i64::MIN) has no signed absolute value
                    if x.0.unsigned_abs() < dd.0.unsigned_abs() {
                        dd = x;
                    }
                }
                for c in &clips {
                    edit::slide(q, *c, dd, ctx)?;
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("timeline.rateStretch", "Rate Stretch", [], None, r#"{"clip":id,"edge":"in|out","delta":ticks}"#, has_seq, |s, p| {
            let c = clip_p(p, "clip").ok_or_else(|| bad("timeline.rateStretch", "need `clip`"))?;
            let edge = if str_p(p, "edge") == Some("in") { Edge::In } else { Edge::Out };
            let d = p
                .get("delta")
                .and_then(Value::as_i64)
                .map(Tick)
                .or_else(|| p.get("deltaFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f)))
                .unwrap_or_default();
            let clips = with_links(s, &[c]);
            let sp = s.edit_sequence("Rate Stretch", |q, ctx, _| stretch_linked(q, ctx, &clips, edge, d))?;
            Ok(json!({"speed": sp}))
        }),
        cmd!("timeline.razor", "Razor", [], None, r#"{"time":ticks|"seconds":f64,"track":"V1"|id?,"clip":id?,"linked":bool?}"#, has_seq, |s, p| {
            let t = time_p(s, p, "").unwrap_or(s.playhead());
            let tr = track_p(s, p, "track");
            let clip = clip_p(p, "clip");
            crate::podcast_panel_media::razor(s, "Razor", |work| {
                if let Some(c) = clip {
                    let clips = trim_partners(work, p, c);
                    work.edit_sequence_copies("Razor", |q, ctx, _| Ok(edit::razor_items(q, &clips, t, ctx)))
                } else {
                    let tracks: Vec<TrackId> = tr.into_iter().collect();
                    work.edit_sequence_copies("Razor", |q, ctx, _| Ok(edit::razor(q, &tracks, t, ctx)))
                }
            })
        }),
        cmd!(
            "timeline.setTrack",
            "Track Settings",
            [],
            None,
            r#"{"track":"V1"|id,"locked":bool?,"syncLock":bool?,"enabled":bool?,"muted":bool?,"solo":bool?,"name":str?,"volumeDb":f64?,"pan":f64?,"all":bool?}"#,
            has_seq,
            |s, p| {
                crate::assistant_parameters::validate_track_settings(p)?;
                let tr = track_p(s, p, "track").ok_or_else(|| bad("timeline.setTrack", "need `track`"))?;
                // TL-074 (Shift-click a header toggle): `all` = every track of that kind
                let targets = same_kind_tracks(s, tr, bool_p(p, "all").unwrap_or(false));
                let p = p.clone();
                s.edit_sequence("Track Settings", |q, _, _| {
                    for tr in targets {
                        let t = q.track_mut(tr).ok_or(assembly_edit::EditError::NoTrack(tr))?;
                        if let Some(v) = bool_p(&p, "locked") {
                            t.locked = v;
                        }
                        if let Some(v) = bool_p(&p, "syncLock") {
                            t.sync_lock = v;
                        }
                        if let Some(v) = bool_p(&p, "enabled") {
                            t.enabled = v;
                        }
                        if let Some(v) = bool_p(&p, "muted") {
                            t.muted = v;
                        }
                        if let Some(v) = bool_p(&p, "solo") {
                            t.solo = v;
                        }
                        if let Some(v) = str_p(&p, "name") {
                            t.name = v.to_string();
                        }
                        if let Some(v) = f64_p(&p, "volumeDb") {
                            t.volume_db = v;
                        }
                        if let Some(v) = f64_p(&p, "pan") {
                            t.pan = v.clamp(-100.0, 100.0);
                        }
                    }
                    Ok(())
                })?;
                Ok(Value::Null)
            }
        ),
        cmd!(
            "timeline.setTargeting",
            "Track Targeting",
            [],
            None,
            r#"{"track":"V1"|id,"targeted":bool?,"sourcePatch":bool?,"channel":n?,"all":bool?}"#,
            has_seq,
            |s, p| {
                let tr = track_p(s, p, "track").ok_or_else(|| bad("timeline.setTargeting", "need `track`"))?;
                let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
                let mut tg = s.targeting();
                let is_video = s.active_sequence().is_some_and(|q| q.video_tracks.iter().any(|t| t.id == tr));
                if let Some(on) = bool_p(p, "targeted") {
                    // TL-074: `all` targets/untargets every track of that kind
                    for tr in same_kind_tracks(s, tr, bool_p(p, "all").unwrap_or(false)) {
                        tg.targeted.retain(|t| *t != tr);
                        if on {
                            tg.targeted.push(tr);
                        }
                    }
                }
                let channel = p.get("channel").and_then(Value::as_u64).unwrap_or(1).max(1);
                let source_n = s.state.source_item.map_or(0, |i| audio_clip_count(s, i));
                if let Some(on) = bool_p(p, "sourcePatch")
                    && !is_video
                    && (channel > 1 || source_n > 1 || !tg.audio_channel_dests.is_empty())
                {
                    // SRC-012: patch source audio clip `channel` (1-based) of a multi-clip source; a
                    // channel moved onto a track another channel uses swaps with it
                    let tracks: Vec<TrackId> = s.active_sequence().map(|q| q.audio_tracks.iter().map(|t| t.id).collect()).unwrap_or_default();
                    let k = usize::try_from(channel - 1).unwrap_or(usize::MAX).min(tracks.len());
                    let n = (k + 1).max(source_n).max(tg.audio_channel_dests.len() + 1);
                    let mut d = audio_channel_dests(&tg, tg.audio_dest, &tracks, n, true);
                    let other = d.iter().position(|x| *x == Some(tr));
                    if let (true, Some(other)) = (on && k < d.len(), other) {
                        d.swap(other, k);
                    } else if let Some(slot) = d.get_mut(k) {
                        if on {
                            *slot = Some(tr);
                        } else if *slot == Some(tr) {
                            *slot = None;
                        }
                    }
                    tg.audio_dest = d.first().copied().flatten();
                    tg.audio_channel_dests = d.into_iter().skip(1).collect();
                } else if let Some(on) = bool_p(p, "sourcePatch") {
                    let slot = if is_video { &mut tg.video_dest } else { &mut tg.audio_dest };
                    *slot = if on {
                        Some(tr)
                    } else if *slot == Some(tr) {
                        None
                    } else {
                        *slot
                    };
                }
                s.state.targeting.insert(seq_id, tg);
                Ok(Value::Null)
            }
        ),
        // ================= Effects =================
        cmd!(
            "effects.apply",
            "Apply Effect",
            [],
            None,
            r#"{"clips":[id]?|"master":item?,"effect":"gaussian_blur|Gaussian Blur|…","at":n?}"#,
            has_seq,
            |s, p| {
                if let Some(r) = crate::master_effects::run(s, p, "effects.apply") {
                    return r;
                }
                let name = str_p(p, "effect").ok_or_else(|| bad("effects.apply", "need `effect`"))?;
                let def = resolve_effect_name(s, p, name).ok_or_else(|| bad("effects.apply", crate::plugins::unknown_effect(name)))?;
                if assembly_project::graphic::is_layer_id(def.id) {
                    return Err(bad("effects.apply", "graphic layers are added with graphics.newText / graphics.newShape"));
                }
                if matches!(def.kind, assembly_project::EffectKind::VideoTransition | assembly_project::EffectKind::AudioTransition) {
                    let mut q = p.clone();
                    q["effect"] = json!(def.id);
                    return apply_transition(
                        s,
                        &q,
                        if def.kind == assembly_project::EffectKind::VideoTransition { TrackKind::Video } else { TrackKind::Audio },
                    );
                }
                let clips = clips_p(s, p);
                if clips.is_empty() {
                    return Err(bad("effects.apply", "select clips first"));
                }
                let is_audio = def.kind == assembly_project::EffectKind::Audio;
                let compatible = s
                    .active_sequence()
                    .is_some_and(|q| q.all_tracks().any(|t| (t.kind == TrackKind::Audio) == is_audio && t.items.iter().any(|i| clips.contains(&i.id))));
                if !compatible {
                    let target = if is_audio { "an audio" } else { "a video" };
                    return Err(bad("effects.apply", format!("select {target} clip for {}", def.name)));
                }
                let (fw, fh) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).unwrap_or((1920, 1080));
                let at = u64_p(p, "at").map(|a| a as usize);
                let label = format!("Apply {}", def.name);
                // a green / blue screen (Chroma Key): each clip's footage measured, keyed clean, its room cropped
                let mut keyed = std::collections::HashMap::new();
                if def.id == "chroma_key"
                    && let Some(q) = s.active_sequence()
                {
                    for it in q.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| clips.contains(&i.id)) {
                        let mut inst = def.instance();
                        if let Some(a) = crate::green_screen::auto_key(s, it.item, &mut inst) {
                            keyed.insert(it.id, (inst, a));
                        }
                    }
                }
                let line = keyed.values().next().map(|(_, (screen, _))| crate::green_screen::key_line(screen));
                s.edit_sequence(&label, |q, _, _| {
                    let mut n = 0;
                    for t in q.all_tracks_mut() {
                        if (t.kind == TrackKind::Audio) != is_audio {
                            continue;
                        }
                        for i in t.items.iter_mut().filter(|i| clips.contains(&i.id)) {
                            let mut inst = def.instance();
                            resolve_auto_points(&mut inst, (fw, fh), (fw, fh));
                            // standard effects go before the intrinsic ones (render order)
                            let pos = i.effects.iter().position(|e| e.def().is_some_and(|d| d.intrinsic)).unwrap_or(i.effects.len());
                            let pos = if is_audio { i.effects.len() } else { pos };
                            // `at`: dropped at a place in Effect Controls (never below the intrinsics)
                            let pos = at.map_or(pos, |a| a.min(pos));
                            match keyed.get(&i.id) {
                                Some((key, (_, crop))) => {
                                    i.effects.insert(pos, key.clone());
                                    if let Some(c) = crop {
                                        i.effects.insert(pos + 1, c.clone());
                                    }
                                }
                                None => i.effects.insert(pos, inst),
                            }
                            n += 1;
                        }
                    }
                    Ok(n)
                })?;
                Ok(line.map_or(Value::Null, |l| json!({ "key": l })))
            }
        ),
        cmd!(
            "effects.remove",
            "Remove Effect",
            [],
            None,
            r#"{"clip":id|"master":item,"index":n | "indices":[n] (several in one undo step; Motion / Opacity among them are kept)}"#,
            has_seq,
            |s, p| {
                if let Some(r) = crate::master_effects::run(s, p, "effects.remove") {
                    return r;
                }
                let c = clip_p(p, "clip").ok_or_else(|| bad("effects.remove", "need `clip`"))?;
                let many = p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|v| v as usize).collect::<Vec<_>>());
                let mut idxs = match &many {
                    Some(v) => v.clone(),
                    None => vec![u64_p(p, "index").ok_or_else(|| bad("effects.remove", "need `index`"))? as usize],
                };
                idxs.sort_unstable();
                idxs.dedup();
                s.edit_sequence("Remove Effect", |q, _, _| {
                    let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
                    let intrinsic = |it: &assembly_project::TrackItem, i: usize| it.effects.get(i).and_then(|e| e.def()).is_some_and(|d| d.intrinsic);
                    if many.is_none() && idxs.iter().any(|&i| intrinsic(it, i)) {
                        return Err(EngineError::Other("intrinsic effects cannot be removed".into()));
                    }
                    let keep: Vec<usize> = idxs.iter().copied().filter(|&i| i < it.effects.len() && !intrinsic(it, i)).collect();
                    if many.is_some() && keep.is_empty() {
                        return Err(EngineError::Other("nothing to remove (Motion / Opacity can't be removed)".into()));
                    }
                    for i in keep.into_iter().rev() {
                        it.effects.remove(i);
                    }
                    Ok(())
                })?;
                Ok(Value::Null)
            }
        ),
        cmd!(
            "effects.setParam",
            "Set Effect Parameter",
            [],
            None,
            r##"{"clip":id|"master":item,"effect":"motion"|index,"param":str,"mask":n?,"value":num|[x,y]|"#rrggbb"|bool|path,"time":ticks?,"merge":key?} Motion units: position = [x,y] in pixels of the sequence frame ([960,540] = centre of 1920x1080; [1440,540] puts the clip's centre on the right third), anchor = [x,y] pixels of the clip's own frame, scale = percent (100 = original size; a clip scaled to the frame starts from its fit), rotation = degrees"##,
            has_seq,
            |s, p| {
                if let Some(r) = crate::master_effects::run(s, p, "effects.setParam") {
                    return r;
                }
                let c = clip_p(p, "clip").ok_or_else(|| bad("effects.setParam", "need `clip`"))?;
                let pid = str_p(p, "param").ok_or_else(|| bad("effects.setParam", "need `param`"))?.to_string();
                let val = p.get("value").cloned().ok_or_else(|| bad("effects.setParam", "need `value`"))?;
                let eff = p.get("effect").cloned().unwrap_or(json!("motion"));
                let ph = s.playhead();
                let tl = time_p(s, p, "").unwrap_or(ph);
                let pq = p.clone();
                let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
                // `merge`: one undo step for a continuous gesture (a Program-monitor Motion drag)
                let merge = str_p(p, "merge").map(|k| format!("param:{k}"));
                let body = move |pr: &mut assembly_project::Project, _: &mut crate::EditorState| -> Result<()> {
                    let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
                    let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
                    let mt = it.source_time_at(tl.clamp(it.start, it.end() - Tick(1)));
                    let ei = crate::effect_lookup::effect_pos(&it.effects, &eff)
                        .ok_or_else(|| crate::effect_lookup::no_effect("effects.setParam", c, &it.effects, &eff, &pq))?;
                    let e = &mut it.effects[ei];
                    if e.effect == "opacity" || e.effect == "motion" {
                        e.enabled = true;
                    }
                    let pid = if pq.get("mask").is_some() { pid.clone() } else { crate::effect_lookup::param_key(e, &pid).unwrap_or(pid.clone()) };
                    // instances saved before a parameter existed get it from the definition
                    if !e.params.contains_key(&pid)
                        && let Some(d) = e.def().and_then(|d| d.param(&pid))
                    {
                        e.params.insert(pid.clone(), assembly_project::Param::new(d.default.clone()));
                    }
                    let Some(prm) = crate::masks::target_param(e, &pq, &pid) else {
                        return Err(crate::effect_lookup::no_param("effects.setParam", &it.effects, ei, &pid, &pq));
                    };
                    let v = json_to_param(&prm.value, &val).ok_or_else(|| bad("effects.setParam", "value has the wrong type"))?;
                    prm.set_at(mt, v);
                    Ok(())
                };
                match merge {
                    Some(k) => s.edit_merged("Change Effect Parameter", &k, body)?,
                    None => s.edit("Change Effect Parameter", body)?,
                }
                Ok(Value::Null)
            }
        ),
        cmd!(
            "effects.toggleAnimation",
            "Toggle Animation",
            [],
            None,
            r#"{"clip":id|"master":item,"effect":str|index,"param":str,"mask":n?,"time":ticks? (master: source time)}"#,
            has_seq,
            |s, p| {
                if let Some(r) = crate::master_effects::run(s, p, "effects.toggleAnimation") {
                    return r;
                }
                let c = clip_p(p, "clip").ok_or_else(|| bad("effects.toggleAnimation", "need `clip`"))?;
                let pid = str_p(p, "param").ok_or_else(|| bad("effects.toggleAnimation", "need `param`"))?.to_string();
                let eff = p.get("effect").cloned().unwrap_or(json!("motion"));
                let ph = s.playhead();
                s.edit_sequence("Toggle Animation", |q, _, _| {
                    let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
                    let mt = it.source_time_at(ph.clamp(it.start, it.end() - Tick(1)));
                    let ei = crate::effect_lookup::effect_pos(&it.effects, &eff)
                        .ok_or_else(|| crate::effect_lookup::no_effect("effects.toggleAnimation", c, &it.effects, &eff, p))?;
                    let e = &mut it.effects[ei];
                    let pid = if p.get("mask").is_some() { pid.clone() } else { crate::effect_lookup::param_key(e, &pid).unwrap_or(pid.clone()) };
                    let Some(prm) = crate::masks::target_param(e, p, &pid) else {
                        return Err(crate::effect_lookup::no_param("effects.toggleAnimation", &it.effects, ei, &pid, p));
                    };
                    prm.toggle_animation(mt);
                    Ok(())
                })?;
                Ok(Value::Null)
            }
        ),
        cmd!("effects.toggleEnabled", "Toggle Effect", [], None, r#"{"clip":id|"master":item,"index":n}"#, has_seq, |s, p| {
            if let Some(r) = crate::master_effects::run(s, p, "effects.toggleEnabled") {
                return r;
            }
            let c = clip_p(p, "clip").ok_or_else(|| bad("effects.toggleEnabled", "need `clip`"))?;
            let idx = u64_p(p, "index").unwrap_or(0) as usize;
            s.edit_sequence("Toggle Effect", |q, _, _| {
                let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
                if let Some(e) = it.effects.get_mut(idx) {
                    e.enabled = !e.enabled;
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("effects.reset", "Reset Effect", [], None, r#"{"clip":id|"master":item,"index":n,"param":str?}"#, has_seq, |s, p| {
            if let Some(r) = crate::master_effects::run(s, p, "effects.reset") {
                return r;
            }
            // The reference editor: Reset sets every parameter (or just `param`) back to its default; an
            // animated parameter gets a default-valued keyframe at the playhead instead, and
            // masks stay.
            let c = clip_p(p, "clip").ok_or_else(|| bad("effects.reset", "need `clip`"))?;
            let idx = u64_p(p, "index").unwrap_or(0) as usize;
            let only = str_p(p, "param").map(str::to_string);
            let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
            let frame = (seq.settings.width, seq.settings.height);
            let source = seq.find_item(c).and_then(|(_, it)| assembly_render::layer_size(&s.project, seq, it.item)).unwrap_or(frame);
            let ph = s.playhead();
            s.edit_sequence("Reset Effect", |q, _, _| {
                let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
                let mt = it.source_time_at(ph.clamp(it.start, it.end() - Tick(1)));
                let e = it.effects.get_mut(idx).ok_or_else(|| bad("effects.reset", "no such effect on clip"))?;
                let d = e.def().ok_or_else(|| bad("effects.reset", "unknown effect"))?;
                let mut fresh = d.instance();
                resolve_auto_points(&mut fresh, frame, source);
                if only.as_deref().is_some_and(|o| !fresh.params.contains_key(o)) {
                    return Err(bad("effects.reset", "no such param"));
                }
                for (id, fp) in fresh.params {
                    if only.as_deref().is_some_and(|o| o != id) {
                        continue;
                    }
                    match e.params.get_mut(&id) {
                        Some(cur) if cur.is_animated() => cur.set_at(mt, fp.value),
                        _ => {
                            e.params.insert(id, fp);
                        }
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("effects.move", "Move Effect", [], None, r#"{"clip":id|"master":item,"index":n,"to":n}"#, has_seq, |s, p| {
            if let Some(r) = crate::master_effects::run(s, p, "effects.move") {
                return r;
            }
            // reorder standard effects (render order); Motion / Opacity / Time Remapping stay fixed
            let c = clip_p(p, "clip").ok_or_else(|| bad("effects.move", "need `clip`"))?;
            let from = u64_p(p, "index").ok_or_else(|| bad("effects.move", "need `index`"))? as usize;
            let to = u64_p(p, "to").ok_or_else(|| bad("effects.move", "need `to`"))? as usize;
            s.edit_sequence("Move Effect", |q, _, _| {
                let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
                let movable = |e: &assembly_project::EffectInstance| e.def().is_some_and(|d| !d.intrinsic) && !assembly_project::graphic::is_layer(e);
                if !it.effects.get(from).is_some_and(movable) || !it.effects.get(to).is_some_and(movable) {
                    return Err(bad("effects.move", "only standard effects can be reordered"));
                }
                let e = it.effects.remove(from);
                it.effects.insert(to, e);
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        cmd!("effects.copy", "Copy Effects", [], None, r#"{"clip":id,"indices":[n]}"#, has_seq, |s, p| {
            let c = clip_p(p, "clip").ok_or_else(|| bad("effects.copy", "need `clip`"))?;
            let idx: Vec<usize> =
                p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|i| i as usize).collect()).unwrap_or_default();
            let (_, it) = s.active_sequence().and_then(|q| q.find_item(c)).ok_or(assembly_edit::EditError::NoItem(c))?;
            let fx: Vec<_> = idx.iter().filter_map(|i| it.effects.get(*i)).filter(|e| !assembly_project::graphic::is_layer(e)).cloned().collect();
            if fx.is_empty() {
                return Err(bad("effects.copy", "no effects to copy"));
            }
            let n = fx.len();
            s.state.effect_clipboard = Some((it.clone(), fx));
            s.state.keyframe_clipboard.clear();
            Ok(json!({"effects": n}))
        }),
        cmd!("effects.paste", "Paste Effects", [], None, r#"{"clips":[id]?}"#, has_seq, |s, p| {
            // standard effects are appended; a copied Motion / Opacity / Time Remapping replaces the clip's own
            let (src, fx) = s.state.effect_clipboard.clone().ok_or_else(|| bad("effects.paste", "no copied effects"))?;
            let clips: Vec<ClipId> = match p.get("clips").and_then(Value::as_array) {
                Some(a) => a.iter().filter_map(Value::as_u64).map(ClipId).collect(),
                None => s.state.selection.clone(),
            };
            if clips.is_empty() {
                return Err(bad("effects.paste", "select clips first"));
            }
            let kind = fx.first().and_then(|e| e.def()).map(|d| d.kind);
            let n = s.edit_sequence("Paste Effects", |q, _, _| {
                let mut n = 0;
                for c in &clips {
                    let Some((tid, _)) = q.find_item(*c) else { continue };
                    let tk = q.track(tid).map(|t| t.kind);
                    let fits = match kind {
                        Some(assembly_project::EffectKind::Audio) => tk == Some(TrackKind::Audio),
                        _ => tk == Some(TrackKind::Video),
                    };
                    let Some((_, dst)) = q.find_item_mut(*c) else { continue };
                    if !fits {
                        continue;
                    }
                    let target = dst.clone();
                    for e in &fx {
                        let mut e = e.clone();
                        crate::clip_ops::retime_effect(&mut e, &src, &target, false);
                        let intrinsic = e.def().is_some_and(|d| d.intrinsic);
                        match dst.effects.iter_mut().find(|x| intrinsic && x.effect == e.effect) {
                            Some(slot) => *slot = e,
                            None if intrinsic => dst.effects.push(e),
                            // standard effects render before the intrinsics: append after the last one
                            None => {
                                let at = dst.effects.iter().rposition(|x| x.def().is_some_and(|d| !d.intrinsic)).map(|i| i + 1).unwrap_or(0);
                                dst.effects.insert(at, e);
                            }
                        }
                    }
                    n += 1;
                }
                Ok(n)
            })?;
            if n == 0 {
                return Err(bad("effects.paste", "no selected clip takes these effects"));
            }
            Ok(json!({"clips": n}))
        }),
        cmd!(
            "effects.addKeyframe",
            "Add/Remove Keyframe",
            [],
            None,
            r#"{"clip":id,"effect":str|index,"param":str,"mask":n?,"time":ticks?,"mediaTime":ticks?}"#,
            has_seq,
            |s, p| { keyframe_op(s, p, "add") }
        ),
        cmd!(
            "effects.deleteKeyframe",
            "Delete Keyframe",
            [],
            None,
            r#"{"clip":id,"effect":str|index,"param":str,"mediaTime":ticks,"mediaTimes":[ticks]?}"#,
            has_seq,
            |s, p| { keyframe_op(s, p, "delete") }
        ),
        cmd!(
            "effects.shiftKeyframes",
            "Move Keyframes",
            [],
            None,
            r#"{"clip":id,"effect":str|index,"param":str,"mediaTimes":[ticks],"dt":ticks?,"dv":num?}"#,
            has_seq,
            |s, p| keyframe_op(s, p, "shift")
        ),
        cmd!(
            "effects.moveKeyframe",
            "Move Keyframe",
            [],
            None,
            r#"{"clip":id,"effect":str|index,"param":str,"mediaTime":ticks,"to":ticks}"#,
            has_seq,
            |s, p| keyframe_op(s, p, "move")
        ),
        cmd!(
            "effects.setInterpolation",
            "Keyframe Interpolation",
            [],
            None,
            r#"{"clip":id,"effect":str|index,"param":str,"mediaTime":ticks|"mediaTimes":[ticks],"interpolation":"linear|bezier|autoBezier|continuousBezier|hold|easeIn|easeOut","spatial":bool? (point keyframes' Spatial Interpolation: linear|bezier|autoBezier|continuousBezier)}"#,
            has_seq,
            |s, p| keyframe_op(s, p, "interp")
        ),
        cmd!(
            "effects.setKeyframe",
            "Edit Keyframe",
            [],
            None,
            r#"{"clip":id,"effect":str|index,"param":str,"mediaTime":ticks,"value":any?,"inInfluence":0..1?,"outInfluence":0..1?,"inTangent":[dx,dy]?,"outTangent":[dx,dy]? (spatial handles of a point keyframe, offsets from its value)}"#,
            has_seq,
            |s, p| keyframe_op(s, p, "set")
        ),
        // ================= Project panel =================
        cmd!("project.select", "Select Project Items", [], None, r#"{"items":[id]}"#, always, |s, p| {
            s.state.project_selection =
                p.get("items").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_u64().map(ItemId)).collect()).unwrap_or_default();
            Ok(Value::Null)
        }),
        cmd!("project.delete", "Clear", [], Some("Delete"), r#"{"items":[id]?}"#, has_project_selection, |s, p| {
            let items: Vec<ItemId> = p
                .get("items")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_u64().map(ItemId)).collect())
                .unwrap_or_else(|| s.state.project_selection.clone());
            s.edit("Clear", |pr, st| {
                clear_items(pr, &items);
                st.project_selection.clear();
                Ok(())
            })?;
            for i in &items {
                s.media.remove(*i);
            }
            s.fix_state();
            Ok(Value::Null)
        }),
        // PRJ-010 / KEY-092: Delete with Options. `instances` true (default) = like Clear (the
        // sequence uses go too); false = items used in a sequence stay, only unused ones go.
        cmd!("project.deleteWithOptions", "Delete with Options", [], None, r#"{"items":[id]?,"instances":bool?}"#, has_project_selection, |s, p| {
            let mut items: Vec<ItemId> = p
                .get("items")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_u64().map(ItemId)).collect())
                .unwrap_or_else(|| s.state.project_selection.clone());
            items.retain(|i| s.project.item(*i).is_some());
            if !bool_p(p, "instances").unwrap_or(true) {
                items.retain(|i| crate::project_panel::usage(&s.project, *i) == (0, 0));
            }
            if items.is_empty() {
                return Ok(json!({"deleted": 0}));
            }
            s.edit("Delete with Options", |pr, st| {
                clear_items(pr, &items);
                st.project_selection.retain(|i| !items.contains(i));
                Ok(())
            })?;
            for i in &items {
                s.media.remove(*i);
            }
            s.fix_state();
            Ok(json!({"deleted": items.len()}))
        }),
        cmd!("project.moveToBin", "Move to Bin", [], None, r#"{"items":[id]?,"bin":binId|null}"#, always, |s, p| {
            let items: Vec<ItemId> = match p.get("items").and_then(Value::as_array) {
                Some(a) => a.iter().filter_map(|v| v.as_u64().map(ItemId)).collect(),
                None => s.state.project_selection.clone(),
            };
            if items.is_empty() {
                return Err(bad("project.moveToBin", "need `items` (or a Project panel selection)"));
            }
            let bin = u64_p(p, "bin").map(assembly_project::BinId);
            let moved = s.edit("Move to Bin", |pr, _| pr.move_to_bin(&items, bin).ok_or_else(|| bad("project.moveToBin", "no such bin")))?;
            Ok(json!({"moved": moved}))
        }),
        // PRJ-027: Project panel Copy then Paste: full copies (same name, metadata, effects) in `bin`
        cmd!("project.pasteItems", "Paste Items", [], None, r#"{"items":[id],"bin":binId|null}"#, always, |s, p| {
            let items: Vec<ItemId> =
                p.get("items").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_u64().map(ItemId)).collect()).unwrap_or_default();
            if items.is_empty() {
                return Err(bad("project.pasteItems", "need `items`"));
            }
            let bin = u64_p(p, "bin").map(assembly_project::BinId);
            let ids = s.edit("Paste", |pr, st| {
                let target = bin.unwrap_or(pr.root.id);
                if pr.root.find_bin(target).is_none() {
                    return Err(bad("project.pasteItems", "no such bin"));
                }
                let mut out = Vec::new();
                for id in &items {
                    let Some(it) = pr.item(*id).cloned() else { continue };
                    let nid = pr.add_item(&it.name, it.label, it.kind.clone(), (target != pr.root.id).then_some(target));
                    if let Some(copy) = pr.item_mut(nid) {
                        *copy = assembly_project::ProjectItem { id: nid, ..it };
                    }
                    if let Some(graphic) = pr.podcast_graphics.get(id).cloned() {
                        pr.podcast_graphics.insert(nid, graphic);
                    }
                    out.push(nid);
                }
                if out.is_empty() {
                    return Err(bad("project.pasteItems", "the copied items are no longer in the project"));
                }
                st.project_selection = out.clone();
                Ok(out)
            })?;
            Ok(json!({"items": ids.iter().map(|i| i.0).collect::<Vec<_>>()}))
        }),
        cmd!("project.setMarks", "Set Source In/Out", [], None, r#"{"item":id,"in":ticks?|null,"out":ticks?|null}"#, always, |s, p| {
            let id = item_p(p, "item").or(s.state.source_item).ok_or_else(|| bad("project.setMarks", "need `item`"))?;
            let p = p.clone();
            s.edit("Mark", |pr, _| {
                let it = pr.item_mut(id).ok_or_else(|| bad("project.setMarks", "no such item"))?;
                // an ordinary In/Out replaces that side's split points
                if p.get("in").is_some() {
                    it.split.video_in = None;
                    it.split.audio_in = None;
                }
                if p.get("out").is_some() {
                    it.split.video_out = None;
                    it.split.audio_out = None;
                }
                // SRC-043: a sequence loaded in the Source monitor uses its own In / Out
                let marks = match &mut it.kind {
                    ItemKind::Media(m) => Some((&mut m.mark_in, &mut m.mark_out)),
                    ItemKind::Sequence(q) => {
                        let q = &mut **q;
                        Some((&mut q.mark_in, &mut q.mark_out))
                    }
                    _ => None,
                };
                if let Some((mark_in, mark_out)) = marks {
                    if let Some(v) = p.get("in") {
                        *mark_in = v.as_i64().map(Tick);
                    }
                    if let Some(v) = p.get("out") {
                        *mark_out = v.as_i64().map(Tick);
                    }
                    // SRC-052: a single new mark past the other one clears the other (as in sequences)
                    if let (Some(a), Some(b)) = (*mark_in, *mark_out)
                        && b < a
                    {
                        match (p.get("in").is_some(), p.get("out").is_some()) {
                            (true, false) => *mark_out = None,
                            (false, true) => *mark_in = None,
                            _ => {}
                        }
                    }
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        // ================= Queries =================
        CommandSpec {
            id: "command.list",
            label: "List Commands",
            menu: &[],
            shortcut: None,
            params: CATALOG_FILTER,
            enabled: always,
            run: |s, p| {
                // deprecated commands still run but are not offered (crate::deprecated)
                let rows = command_specs()
                    .iter()
                    .filter(|c| crate::deprecated::instead(c.id).is_none())
                    .map(|c| {
                        let all: Vec<&str> = s.shortcuts.for_command(c.id).iter().map(|b| b.keys.as_str()).collect();
                        json!({"id": c.id, "label": c.label, "menu": c.menu, "shortcut": s.shortcuts.primary(c.id), "shortcuts": all, "defaultShortcut": c.shortcut, "params": c.params, "enabled": s.is_enabled(c.id)})
                    })
                    .collect();
                Ok(Value::Array(filter_catalog("command.list", rows, p)?))
            },
            journal: false,
        },
        query!("project.inspect", "Inspect Project", "{}", |s, _| Ok(crate::commands::inspect_project(s))),
        query!(
            "sequence.inspect",
            "Inspect Sequence",
            r#"{"item":id?,"compact":bool? (small agent read in seconds, "from"/"to" seconds limit it to a span: tracks V1../A1.. with clips id/name/start/end/in/source, gaps, transitions, changed or keyed effect params (a track's shared `fx` once; a clip's own `fx` when it differs); markers; caption tracks, "captions":true adds each caption)}"#,
            |s, p| {
                let id = item_p(p, "item").or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
                let q = s.project.sequence(id).ok_or(EngineError::NoSequence)?;
                Ok(if compact_p("sequence.inspect", p)? { inspect_sequence_compact(s, id, q, p) } else { inspect_sequence(s, id, q) })
            }
        ),
        query!("state.inspect", "Inspect Editor State", "{}", |s, _| Ok(serde_json::to_value(&s.state).unwrap_or_default())),
        query!(
            "effects.list",
            "List Effects",
            r#"{"kind":"Video"|"Audio"|"VideoTransition"|"AudioTransition"?,"folder":"Video Transitions/Wipe"?,"detail":bool?}"#,
            |_, p| Ok(list_effects(p))
        ),
        query!("history.list", "List History", "{}", |s, _| Ok(
            json!({"undo": s.history.undo.iter().map(|h| &h.0).collect::<Vec<_>>(), "redo": s.history.redo.iter().map(|h| &h.0).collect::<Vec<_>>()})
        )),
    ];
    crate::sequence_tools::splice(&mut v);
    v.extend(crate::captions::commands());
    v.extend(crate::project_summary::commands());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(crate::share_process::commands());
    v.extend(crate::effect_lookup::commands());
    v.extend(crate::caption_words::commands());
    v.extend(crate::caption_look::commands());
    v.extend(crate::caption_edits::commands());
    v.extend(crate::caption_match::commands());
    v.extend(crate::caption_speech::commands());
    v.extend(crate::settings::commands());
    v.extend(crate::mixer::commands());
    v.extend(crate::multicam::commands());
    v.extend(crate::multicam_auto::commands());
    v.extend(crate::media_import::commands());
    v.extend(crate::bobblehead::commands());
    v.extend(crate::enhance::commands());
    v.extend(crate::analysis_view::commands());
    v.extend(crate::plugins::commands());
    v.extend(crate::tools_library::commands());
    v.extend(crate::essential_sound::commands());
    v.extend(crate::color::commands());
    v.extend(crate::graphics::commands());
    v.extend(crate::guides::commands());
    v.extend(crate::revisions::commands());
    v.extend(crate::edit_versions::commands());
    v.extend(crate::version_mix::commands());
    v.extend(crate::scene_alternatives::commands());
    v.extend(crate::review::commands());
    v.extend(crate::review_checks::commands());
    v.extend(crate::review_media::commands());
    v.extend(crate::review_round::commands());
    v.extend(crate::review_plan::commands());
    v.extend(crate::review_bigchange::commands());
    v.extend(crate::scene3d::commands());
    v.extend(crate::compose3d::commands());
    v.extend(crate::scene3d_chat::commands());
    v.extend(crate::podcast_assistant::commands());
    v.extend(crate::podcast_graphics::commands());
    v.extend(crate::narration::commands());
    v.extend(crate::notes::commands());
    v.extend(crate::assistant_make::commands());
    v.extend(crate::look_gallery::commands());
    v.extend(crate::graphic_code::commands());
    v.extend(crate::page_layout::commands());
    v.extend(crate::edges::commands());
    v.extend(crate::podcast_composition::commands());
    v.extend(crate::graphic_import::commands());
    v.extend(crate::podcast_episode::commands());
    v.extend(crate::workflow::authored::commands());
    v.extend(crate::workflow::graph_runtime::commands());
    v.extend(crate::workflow::stages::commands());
    v.extend(crate::workflow::footage_offer::commands());
    v.extend(crate::footage_overview::commands());
    v.extend(crate::workflow::project_intake::commands());
    v.extend(crate::workflow::episode_prepare::commands());
    v.extend(crate::podcast_panel::commands());
    v.extend(crate::podcast_panel_timeline::commands());
    v.extend(crate::podcast_panel_media::commands());
    v.extend(crate::podcast_scene::commands());
    v.extend(crate::podcast_panel_picture::commands());
    v.extend(crate::color_pick::commands());
    v.extend(crate::podcast_sources::commands());
    v.extend(crate::podcast_intake::commands());
    v.extend(crate::podcast_decisions::commands());
    v.extend(crate::graphic_templates::commands());
    v.extend(crate::shortcuts::commands());
    v.extend(crate::relink::commands());
    v.extend(crate::proxies::commands());
    v.extend(crate::project_manager::commands());
    v.extend(crate::masks::commands());
    v.extend(crate::subjects::commands());
    v.extend(crate::keyframe_clipboard::commands());
    v.extend(crate::presets::commands());
    v.extend(crate::export_tools::commands());
    v.extend(crate::transcript::commands());
    v.extend(crate::transcribe::commands());
    v.extend(crate::transcript_answers::commands());
    v.extend(crate::text_edit::commands());
    v.extend(crate::workflow::moment_ref::commands());
    v.extend(crate::workflow::show_library::commands());
    v.extend(crate::panels::commands());
    v.extend(crate::scopes::commands());
    v.extend(crate::remix::commands());
    v.extend(crate::voiceover::commands());
    v.extend(crate::review_voice::commands());
    v.extend(crate::dictation::commands());
    v.extend(crate::keyboard::commands());
    v.extend(crate::qc::commands());
    v.extend(crate::measure::commands());
    v.extend(crate::cutout::commands());
    v.extend(crate::qc_captions::commands());
    v.extend(crate::asset_library::commands());
    v.extend(crate::make_short::commands());
    v.extend(crate::rough_cut::commands());
    v.extend(crate::job_commands::commands());
    v.extend(crate::edit_list::commands());
    v.extend(crate::cut_check::commands());
    v.extend(crate::edit_apply::commands());
    v.extend(crate::audio_snap::commands());
    v.extend(crate::cut_framework::commands());
    v.extend(crate::qc_physics::commands());
    v.extend(crate::project_panel::commands());
    v.extend(crate::media_browser::commands());
    v.extend(crate::demo_check::commands());
    // the agent's verbs (add, find, cut, look, check...): macros over the commands above
    v.extend(crate::verbs::commands());
    // Edit ▸ Label ▸ <colour>, Paste Attributes, subclips, Video / Audio Options, Replace With Clip…
    // and their menu order
    crate::clip_ops::apply_layout(&mut v);
    // Search Bin, Find, Project Settings, Scene Edit Detection, Normalize Mix Track… (M3.11)
    crate::project_tools::apply_layout(&mut v);
    v.shrink_to_fit();
    v
}

/// A keyframe interpolation by its command name (`linear`, `bezier`, `autoBezier`,
/// `continuousBezier`, `hold`, `easeIn`, `easeOut`; case-insensitive).
pub(crate) fn parse_interpolation(name: &str) -> Option<assembly_project::Interpolation> {
    use assembly_project::Interpolation as I;
    Some(match name.to_ascii_lowercase().as_str() {
        "linear" => I::Linear,
        "bezier" => I::Bezier,
        "autobezier" => I::AutoBezier,
        "continuousbezier" => I::ContinuousBezier,
        "hold" => I::Hold,
        "easein" => I::EaseIn,
        "easeout" => I::EaseOut,
        _ => return None,
    })
}

fn keyframe_op(s: &mut Session, p: &Value, op: &str) -> Result<Value> {
    let c = clip_p(p, "clip").ok_or_else(|| bad("keyframe", "need `clip`"))?;
    let pid = str_p(p, "param").ok_or_else(|| bad("keyframe", "need `param`"))?.to_string();
    let eff = p.get("effect").cloned().unwrap_or(json!("motion"));
    let ph = time_p(s, p, "").unwrap_or(s.playhead());
    let mtime = p.get("mediaTime").and_then(Value::as_i64).map(Tick);
    let to = p.get("to").and_then(Value::as_i64).map(Tick);
    let interp = str_p(p, "interpolation").map(str::to_string);
    let mtimes: Vec<Tick> = p.get("mediaTimes").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).map(Tick).collect()).unwrap_or_default();
    if op == "delete" {
        // one implementation for both public ids (`effects.deleteKeyframes {keys}` too)
        let ts = if mtimes.is_empty() { vec![mtime.ok_or_else(|| bad("keyframe", "need `mediaTime`"))?] } else { mtimes };
        let ks: Vec<_> = ts.into_iter().map(|t| (eff.clone(), u64_p(p, "mask"), pid.clone(), t)).collect();
        crate::keyframe_clipboard::delete_keys(s, c, &ks, "Delete Keyframe")?;
        return Ok(Value::Null);
    }
    let label = match op {
        "add" => "Add Keyframe",
        "move" => "Move Keyframe",
        "shift" => "Move Keyframes",
        "set" => "Edit Keyframe",
        _ => "Keyframe Interpolation",
    };
    s.edit_sequence(label, |q, _, _| {
        let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
        let mt_now = it.source_time_at(ph.clamp(it.start, it.end() - Tick(1)));
        let (src_in, src_out) = (it.source_in, it.source_out() - Tick(1));
        let e = match &eff {
            Value::Number(n) => it.effects.get_mut(n.as_u64().unwrap_or(0) as usize),
            Value::String(sid) => it.effects.iter_mut().find(|e| &e.effect == sid),
            _ => None,
        }
        .ok_or_else(|| bad("keyframe", "no such effect"))?;
        let range = match e.def().and_then(|d| d.param(&pid)).map(|d| &d.kind) {
            Some(assembly_project::ParamKind::Float { min, max, .. }) => (*min, *max),
            _ => (f64::MIN, f64::MAX),
        };
        let prm = crate::masks::target_param(e, p, &pid).ok_or_else(|| bad("keyframe", "no such param"))?;
        match op {
            // a given media time (the timeline's ⌘-click / Pen on a rubber band) adds a keyframe
            // on the line there; otherwise toggle: remove if a keyframe sits at the playhead, else add
            "add" => match mtime {
                Some(t) => prm.add_keyframe(t),
                None => {
                    if !prm.remove_keyframe_at(mt_now) {
                        prm.add_keyframe(mt_now);
                    }
                }
            },
            "shift" => {
                if mtimes.is_empty() {
                    return Err(bad("keyframe", "need `mediaTimes`"));
                }
                let dt = Tick(p.get("dt").and_then(Value::as_i64).unwrap_or(0));
                let dv = f64_p(p, "dv").filter(|v| v.is_finite()).unwrap_or(0.0);
                prm.shift_keyframes(&mtimes, dt, dv, range, (src_in, src_out));
            }
            "move" => {
                let from = mtime.ok_or_else(|| bad("keyframe", "need `mediaTime`"))?;
                let to = to.ok_or_else(|| bad("keyframe", "need `to`"))?;
                if let Some(i) = prm.keyframes.iter().position(|k| k.time == from) {
                    let mut k = prm.keyframes.remove(i);
                    k.time = to;
                    prm.keyframes.retain(|x| x.time != to);
                    let at = prm.keyframes.partition_point(|x| x.time < to);
                    prm.keyframes.insert(at, k);
                }
            }
            "set" => {
                let at = mtime.ok_or_else(|| bad("keyframe", "need `mediaTime`"))?;
                // the keyframes there are, so the next call names one (or adds one) instead of guessing again
                let have: Vec<String> = prm.keyframes.iter().take(8).map(|k| k.time.0.to_string()).collect();
                let none = || {
                    bad("keyframe", format!("no keyframe at mediaTime {}; this param's keyframes: [{}] (effects.addKeyframe adds one)", at.0, have.join(", ")))
                };
                let k = prm.keyframes.iter_mut().find(|k| k.time == at).ok_or_else(none)?;
                if let Some(v) = p.get("value") {
                    k.value = json_to_param(&k.value, v).ok_or_else(|| bad("keyframe", "value has the wrong type"))?;
                }
                // FX-058: dragging a spatial handle; a Linear / Auto Bezier key becomes Continuous
                // Bezier (its handles stay in line), a Bezier key's handles move on their own
                let tan = |n: &str| {
                    p.get(n)
                        .and_then(Value::as_array)
                        .and_then(|a| Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?]))
                        .filter(|v| v.iter().all(|x| x.is_finite()))
                };
                let (tin, tout) = (tan("inTangent"), tan("outTangent"));
                if tin.is_some() || tout.is_some() {
                    use assembly_project::Interpolation as I;
                    if k.value.as_vec2().is_none() {
                        return Err(bad("keyframe", "tangents need a point keyframe"));
                    }
                    if !matches!(k.spatial, I::Bezier | I::ContinuousBezier) {
                        k.spatial = I::ContinuousBezier;
                    }
                    let along = |dir: [f64; 2], keep: [f64; 2]| {
                        let (l, m) = (dir[0].hypot(dir[1]), keep[0].hypot(keep[1]));
                        let m = if m > 0.0 { m } else { l };
                        if l > 0.0 { [-dir[0] / l * m, -dir[1] / l * m] } else { keep }
                    };
                    let cont = k.spatial == I::ContinuousBezier;
                    if let Some(v) = tout {
                        k.tan_out = v;
                        if cont && tin.is_none() {
                            k.tan_in = along(v, k.tan_in);
                        }
                    }
                    if let Some(v) = tin {
                        k.tan_in = v;
                        if cont && tout.is_none() {
                            k.tan_out = along(v, k.tan_out);
                        }
                    }
                }
                if let Some(x) = f64_p(p, "inInfluence") {
                    k.in_influence = x.clamp(0.01, 1.0);
                }
                if let Some(x) = f64_p(p, "outInfluence") {
                    k.out_influence = x.clamp(0.01, 1.0);
                }
            }
            _ if op == "interp" && p.get("spatial").and_then(Value::as_bool) == Some(true) => {
                // FX-058: spatial interpolation of point keyframes (the motion path's corners / curves)
                use assembly_project::Interpolation as I;
                let ats = if mtimes.is_empty() { vec![mtime.unwrap_or(mt_now)] } else { mtimes.clone() };
                let kind = parse_interpolation(interp.as_deref().unwrap_or("linear"))
                    .filter(|k| matches!(k, I::Linear | I::Bezier | I::AutoBezier | I::ContinuousBezier))
                    .ok_or_else(|| bad("keyframe", "spatial interpolation: linear, bezier, autoBezier or continuousBezier"))?;
                let idx: Vec<usize> =
                    (0..prm.keyframes.len()).filter(|&i| ats.contains(&prm.keyframes[i].time) && prm.keyframes[i].value.as_vec2().is_some()).collect();
                if idx.is_empty() {
                    return Err(bad("keyframe", "no point keyframe at that time"));
                }
                for i in idx {
                    // Bezier from a Linear / Auto key starts from the handles it showed
                    let (hi, ho) = assembly_project::keyframe::spatial_handles(&prm.keyframes, i);
                    let k = &mut prm.keyframes[i];
                    if matches!(kind, I::Bezier | I::ContinuousBezier) && !matches!(k.spatial, I::Bezier | I::ContinuousBezier) {
                        (k.tan_in, k.tan_out) = (hi, ho);
                    }
                    k.spatial = kind;
                }
            }
            _ => {
                // `mediaTimes`: every selected keyframe in one undo
                let ats = if mtimes.is_empty() { vec![mtime.unwrap_or(mt_now)] } else { mtimes.clone() };
                let kind = parse_interpolation(interp.as_deref().unwrap_or("linear")).unwrap_or(assembly_project::Interpolation::Linear);
                let mut hit = false;
                for k in prm.keyframes.iter_mut().filter(|k| ats.contains(&k.time)) {
                    k.interp = kind;
                    hit = true;
                }
                if !hit {
                    return Err(bad("keyframe", "no keyframe at that time"));
                }
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

pub(crate) fn in_out_range(s: &Session) -> Result<TimeRange> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let fd = q.settings.frame_rate.frame_duration();
    let a = q.mark_in.unwrap_or(Tick::ZERO);
    let b = q.mark_out.map(|o| o + fd).unwrap_or(q.duration());
    if b <= a {
        return Err(EngineError::Other("In point is after Out point".into()));
    }
    Ok(TimeRange::from_bounds(a, b))
}

fn mark(s: &mut Session, p: &Value, is_in: bool) -> Result<Value> {
    let target_source = str_p(p, "target") == Some("source");
    if target_source {
        let item = s.state.source_item.ok_or_else(|| EngineError::Other("no source clip".into()))?;
        let t = p.get("time").and_then(Value::as_i64).map(Tick).unwrap_or(s.state.source_playhead);
        // SRC-045: on a timeline clip's instance the marks trim that clip (and its links)
        if let Some(c) = crate::clip_ops::source_instance(s, item).cloned() {
            let fd = s.project.item(item).map_or(Tick(1), |i| i.frame_rate().frame_duration());
            let src = if is_in { t - c.source_in } else { t + fd - c.source_out() };
            let delta = Tick((src.0 as f64 / c.speed).round() as i64);
            return s.execute("timeline.trim", json!({"clip": c.id.0, "edge": if is_in {"in"} else {"out"}, "delta": delta.0}));
        }
        let key = if is_in { "in" } else { "out" };
        return s.execute("project.setMarks", json!({"item": item.0, key: t.0}));
    }
    let t = time_p(s, p, "").unwrap_or(s.playhead());
    s.edit_sequence(if is_in { "Mark In" } else { "Mark Out" }, |q, _, _| {
        if is_in {
            q.mark_in = Some(t);
            q.split.video_in = None;
            q.split.audio_in = None;
            if q.mark_out.is_some_and(|o| o < t) {
                q.mark_out = None;
            }
        } else {
            q.mark_out = Some(t);
            q.split.video_out = None;
            q.split.audio_out = None;
            if q.mark_in.is_some_and(|i| i > t) {
                q.mark_in = None;
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

pub(crate) fn json_to_param(template: &ParamValue, v: &Value) -> Option<ParamValue> {
    Some(match template {
        ParamValue::Float(_) => ParamValue::Float(v.as_f64()?),
        ParamValue::Vec2(_) => {
            let a = v.as_array()?;
            ParamValue::Vec2(assembly_geom::Vec2::new(a.first()?.as_f64()?, a.get(1)?.as_f64()?))
        }
        ParamValue::Color(_) => match v {
            Value::String(s) => ParamValue::Color(assembly_color::parse_hex(s)?),
            Value::Array(a) => ParamValue::Color([
                a.first()?.as_f64()? as f32,
                a.get(1)?.as_f64()? as f32,
                a.get(2)?.as_f64()? as f32,
                a.get(3).and_then(Value::as_f64).unwrap_or(1.0) as f32,
            ]),
            _ => return None,
        },
        ParamValue::Bool(_) => ParamValue::Bool(v.as_bool()?),
        ParamValue::Choice(_) => ParamValue::Choice(v.as_u64()? as u32),
        ParamValue::Text(_) => ParamValue::Text(v.as_str()?.to_string()),
        ParamValue::Path(_) => ParamValue::Path(crate::masks::path_from_json(v)?),
        ParamValue::Curve(_) => {
            ParamValue::Curve(v.as_array()?.iter().filter_map(|p| Some([p.get(0)?.as_f64()? as f32, p.get(1)?.as_f64()? as f32])).collect())
        }
    })
}

fn copy_selection(s: &mut Session) {
    let Some(q) = s.active_sequence() else { return };
    let sel = &s.state.selection;
    let min = sel.iter().filter_map(|c| q.find_item(*c).map(|(_, i)| i.start)).min().unwrap_or_default();
    let max = sel.iter().filter_map(|c| q.find_item(*c).map(|(_, i)| i.end())).max().unwrap_or_default();
    // Copy Paste Includes Sequence Markers: the markers inside the copied span go along
    let markers: Vec<Marker> = if s.state.copy_paste_sequence_markers {
        q.markers.iter().filter(|m| m.start >= min && m.start < max).map(|m| Marker { start: m.start - min, ..m.clone() }).collect()
    } else {
        Vec::new()
    };
    let mut clip = Vec::new();
    for (kind, tracks) in [(TrackKind::Video, &q.video_tracks), (TrackKind::Audio, &q.audio_tracks)] {
        for (ti, t) in tracks.iter().enumerate() {
            for i in t.items.iter().filter(|i| sel.contains(&i.id)) {
                let mut c = i.clone();
                c.start -= min;
                clip.push((kind, ti, c));
            }
        }
    }
    s.state.clipboard = clip;
    s.state.clipboard_markers = markers;
}

fn paste(s: &mut Session, insert: bool) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if !s.project.podcast_episodes.get(&seq).is_some_and(|record| record.documents.contains_key("native-panel-media.json")) {
        return paste_with_lineage(s, insert);
    }
    crate::podcast_sources::atomic(s, if insert { "Paste Insert" } else { "Paste" }, |work| paste_with_lineage(work, insert))
}

fn paste_with_lineage(s: &mut Session, insert: bool) -> Result<Value> {
    let at = s.playhead();
    let clip = s.state.clipboard.clone();
    let markers = if s.markers_enabled && s.state.copy_paste_sequence_markers { s.state.clipboard_markers.clone() } else { Vec::new() };
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    // The reference editor: the lowest copied track of each kind lands on the lowest targeted track of that
    // kind, the rest keep their spacing above it (no targeted track of a kind = original tracks).
    let targeted = s.targeting().targeted;
    let lowest_targeted = |q: &assembly_project::Sequence, kind: TrackKind| q.tracks(kind).iter().position(|t| targeted.contains(&t.id));
    let lowest_copied = |kind: TrackKind| clip.iter().filter(|c| c.0 == kind).map(|c| c.1).min().unwrap_or(0);
    let (min_v, min_a) = (lowest_copied(TrackKind::Video), lowest_copied(TrackKind::Audio));
    let (end, lineage) = s.edit_sequence_copies(if insert { "Paste Insert" } else { "Paste" }, |q, ctx, st| {
        let mut placements = Vec::new();
        let mut links = std::collections::HashMap::new();
        let (base_v, base_a) = (lowest_targeted(q, TrackKind::Video), lowest_targeted(q, TrackKind::Audio));
        for (kind, ti, item) in clip {
            let (base, min) = if kind == TrackKind::Video { (base_v, min_v) } else { (base_a, min_a) };
            let ti = base.map_or(ti, |b| b.saturating_add(ti.saturating_sub(min)));
            let tracks = q.tracks(kind);
            let Some(t) = tracks.get(ti).or(tracks.last()) else { continue };
            let mut it = item.clone();
            it.id = ClipId(ctx.alloc());
            it.start += at;
            if let Some(l) = it.link {
                it.link = Some(*links.entry(l).or_insert_with(|| ctx.alloc()));
            }
            placements.push((t.id, it));
        }
        let end = placements.iter().map(|p| p.1.end()).max().unwrap_or(at);
        let (ids, lineage) = if insert { edit::insert_with_lineage(q, placements, ctx)? } else { edit::overwrite_with_lineage(q, placements, ctx)? };
        if insert && st.ripple_sequence_markers {
            crate::sequence_tools::ripple_markers(&mut q.markers, at, end - at);
        }
        for m in &markers {
            q.markers.push(Marker { id: MarkerId(ctx.alloc()), start: m.start + at, ..m.clone() });
        }
        q.markers.sort_by_key(|m| m.start);
        st.selection = ids;
        Ok((end, lineage))
    })?;
    crate::podcast_panel_media::retain_fragments(s, seq, &lineage)?;
    s.set_playhead(end);
    Ok(Value::Null)
}

/// Clip ▸ Nest…'s default name: "Nested Sequence 01", "02", … (the first one not in the project).
pub fn next_nest_name(project: &assembly_project::Project) -> String {
    (1..=project.items.len() + 1)
        .map(|n| format!("Nested Sequence {n:02}"))
        .find(|name| !project.items.values().any(|i| &i.name == name))
        .unwrap_or_else(|| "Nested Sequence".into())
}

/// How many levels of nesting the renderer draws (`assembly_render` stops at depth > 8).
const MAX_NEST_DEPTH: usize = 8;

/// Levels of nested sequences inside `item` (0: not a sequence).
fn nest_depth(p: &assembly_project::Project, item: ItemId, guard: usize) -> usize {
    let Some(assembly_project::ItemKind::Sequence(q)) = p.item(item).map(|i| &i.kind) else { return 0 };
    if guard > 64 {
        return guard;
    }
    1 + q.all_tracks().flat_map(|t| &t.items).map(|c| nest_depth(p, c.item, guard + 1)).max().unwrap_or(0)
}

fn nest(s: &mut Session, p: &Value) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let sel = with_links(s, &s.state.selection.clone());
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| next_nest_name(&s.project));
    let mut items: Vec<(TrackKind, usize, assembly_project::TrackItem)> = Vec::new();
    for (k, ts) in [(TrackKind::Video, &q.video_tracks), (TrackKind::Audio, &q.audio_tracks)] {
        for (ti, t) in ts.iter().enumerate() {
            for i in t.items.iter().filter(|i| sel.contains(&i.id)) {
                items.push((k, ti, i.clone()));
            }
        }
    }
    if items.is_empty() {
        return Err(EngineError::Other("nothing selected".into()));
    }
    // The renderer draws 8 levels of nesting; a 9th would show black. Say so here instead.
    let deepest = items.iter().map(|i| nest_depth(&s.project, i.2.item, 0)).max().unwrap_or(0);
    if deepest + 1 > MAX_NEST_DEPTH {
        return Err(bad(
            "clip.nest",
            format!(
                "that would nest {} levels deep; sequences render at most {MAX_NEST_DEPTH} levels deep (deeper ones show black). Nest the clips of a shallower level instead",
                deepest + 1
            ),
        ));
    }
    let start = items.iter().map(|i| i.2.start).min().unwrap_or_default();
    let end = items.iter().map(|i| i.2.end()).max().unwrap_or_default();
    let lowest_v = items.iter().filter(|i| i.0 == TrackKind::Video).map(|i| i.1).min();
    let lowest_a = items.iter().filter(|i| i.0 == TrackKind::Audio).map(|i| i.1).min();
    s.edit("Nest", |pr, st| {
        let nid = pr.new_sequence(&name, q.settings.clone(), q.video_tracks.len(), q.audio_tracks.len(), None);
        {
            let nq = pr.sequence_mut(nid).ok_or(EngineError::NoSequence)?;
            for (k, ti, it) in &items {
                let mut it = it.clone();
                it.start -= start;
                nq.tracks_mut(*k)[*ti].items.push(it);
            }
            for t in nq.all_tracks_mut() {
                t.sort();
            }
        }
        let rate = q.settings.frame_rate;
        let mut v = pr
            .make_track_item(nid, TrackKind::Video, start, TimeRange::new(Tick::ZERO, end - start), rate)
            .ok_or_else(|| EngineError::Other("cannot place the nested sequence".into()))?;
        for e in &mut v.effects {
            resolve_auto_points(e, (q.settings.width, q.settings.height), (q.settings.width, q.settings.height));
        }
        let a = pr
            .make_track_item(nid, TrackKind::Audio, start, TimeRange::new(Tick::ZERO, end - start), rate)
            .ok_or_else(|| EngineError::Other("cannot place the nested sequence".into()))?;
        let link = pr.alloc_id();
        let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        edit::delete_items(seq, &sel);
        let mut ids = Vec::new();
        if let Some(vi) = lowest_v {
            let mut v = v;
            v.link = lowest_a.map(|_| link);
            ids.push(v.id);
            let t = &mut seq.video_tracks[vi];
            t.items.push(v);
            t.sort();
        }
        if let Some(ai) = lowest_a {
            let mut a = a;
            a.link = lowest_v.map(|_| link);
            ids.push(a.id);
            let t = &mut seq.audio_tracks[ai];
            t.items.push(a);
            t.sort();
        }
        st.selection = ids;
        Ok(nid)
    })
    .map(|n| json!({"sequence": n.0}))
}

/// `effects.list`: every effect definition with its Effects-panel folder (optionally filtered by
/// kind or folder prefix); `detail` adds each parameter's label, type, default and choices.
fn list_effects(p: &Value) -> Value {
    let kind = str_p(p, "kind");
    let folder = str_p(p, "folder");
    let detail = p.get("detail").and_then(Value::as_bool).unwrap_or(false);
    let out = assembly_project::effect_defs()
        .iter()
        .filter(|d| kind.is_none_or(|k| format!("{:?}", d.kind).eq_ignore_ascii_case(k)))
        .filter(|d| folder.is_none_or(|f| d.category.join("/").starts_with(f)))
        .map(|d| {
            let mut v = json!({
                "id": d.id,
                "name": d.name,
                "kind": format!("{:?}", d.kind),
                "category": d.category,
                "folder": d.category.get(1),
                "path": d.category.join("/"),
                "params": d.params.iter().map(|p| p.id).collect::<Vec<_>>(),
                "badges": {"accelerated": d.accelerated, "float32": d.float32, "yuv": d.yuv},
            });
            if detail {
                v["paramInfo"] = Value::Array(d.params.iter().map(param_info).collect());
            }
            v
        })
        .collect();
    Value::Array(out)
}

fn param_info(p: &assembly_project::ParamDef) -> Value {
    use assembly_project::ParamKind as K;
    let mut j = json!({"id": p.id, "label": p.label, "animatable": p.animatable, "default": serde_json::to_value(&p.default).unwrap_or_default()});
    let ty = match &p.kind {
        K::Choice(opts) => {
            j["options"] = json!(opts);
            "choice"
        }
        K::Float { min, max, unit, .. } => {
            j["min"] = json!(min);
            j["max"] = json!(max);
            j["unit"] = json!(unit);
            "float"
        }
        K::Point => "point",
        K::Color => "color",
        K::Bool => "bool",
        K::Angle => "angle",
        K::Text => "text",
        K::Curve { .. } => "curve",
        K::Wheel => "wheel",
        K::Path => "path",
    };
    j["type"] = json!(ty);
    j
}

/// Set transition parameters from a JSON object (`{"direction": 1}` or `{"direction": "From East"}`,
/// colours as `"#rrggbb"` or `[r,g,b]`, points as `[x,y]`). Floats are clamped to their range.
fn set_transition_params(e: &mut assembly_project::EffectInstance, params: &Value, cmd: &str) -> Result<()> {
    use assembly_project::{ParamKind as K, ParamValue as V};
    let Some(obj) = params.as_object() else { return Err(bad(cmd, "`params` must be an object")) };
    let def = e.def().ok_or_else(|| bad(cmd, "unknown transition"))?;
    for (k, v) in obj {
        let pd = def.param(k).ok_or_else(|| bad(cmd, format!("`{}` has no param `{k}`", def.name)))?;
        let val = match (&pd.kind, v) {
            (K::Choice(opts), Value::String(sv)) => {
                V::Choice(opts.iter().position(|o| o.eq_ignore_ascii_case(sv)).ok_or_else(|| bad(cmd, format!("`{k}` must be one of {opts:?}")))? as u32)
            }
            _ => json_to_param(&pd.default, v).ok_or_else(|| bad(cmd, format!("`{k}`: value has the wrong type")))?,
        };
        let val = match (&pd.kind, val) {
            (K::Choice(opts), V::Choice(c)) if c as usize >= opts.len() => return Err(bad(cmd, format!("`{k}` must be < {}", opts.len()))),
            (K::Float { min, max, .. }, V::Float(f)) => V::Float(f.clamp(*min, *max)),
            (_, v) => v,
        };
        match e.param_mut(k) {
            Some(prm) => prm.value = val,
            None => {
                e.params.insert(k.clone(), assembly_project::Param::new(val));
            }
        }
    }
    Ok(())
}

/// `sequence.setTransition`: edit an applied transition's settings (Effect Controls).
fn set_transition(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "sequence.setTransition";
    let id = p.get("transition").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "need `transition`"))?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let found = q.video_tracks.iter().chain(q.audio_tracks.iter()).find_map(|tr| tr.transitions.iter().find(|x| x.id.0 == id)).cloned();
    let mut cur = found.ok_or_else(|| bad(CMD, format!("no transition {id}")))?;
    if p.get("reset").and_then(Value::as_bool).unwrap_or(false)
        && let Some(def) = cur.effect.def()
    {
        cur.effect = def.instance();
    }
    // Replace the effect (a transition dropped onto this one): duration, alignment and reverse stay.
    if let Some(name) = str_p(p, "effect") {
        let kind = cur.effect.def().map(|d| d.kind).ok_or_else(|| bad(CMD, "unknown transition"))?;
        let def = assembly_project::vtransition::find_transition(name, kind).ok_or_else(|| bad(CMD, format!("unknown transition `{name}` for this track")))?;
        cur.effect = def.instance();
    }
    if let Some(params) = p.get("params") {
        set_transition_params(&mut cur.effect, params, CMD)?;
    }
    if let Some(r) = p.get("reverse").and_then(Value::as_bool) {
        cur.reverse = r;
    }
    // Duration / alignment move the transition relative to its cut (Effect Controls, edge drags).
    let align = match str_p(p, "align") {
        Some(a) => Some(TransitionAlign::parse(a).ok_or_else(|| bad(CMD, "`align` must be center, start or end"))?),
        None => None,
    };
    let rate = s.sequence_rate();
    let dur = match (p.get("duration").and_then(Value::as_i64), p.get("frames").and_then(Value::as_i64)) {
        (Some(d), _) => Some(Tick(d)),
        (None, Some(f)) => Some(rate.tick_of(f)),
        _ => None,
    };
    // `start` (a timeline drag of the body): Custom Start; a Custom Start transition keeps its
    // start when only the duration changes
    let start = p.get("start").and_then(Value::as_i64).map(Tick);
    if align.is_some() || dur.is_some() || start.is_some() {
        let track = q.video_tracks.iter().chain(q.audio_tracks.iter()).find(|tr| tr.transitions.iter().any(|x| x.id.0 == id));
        if let Some(track) = track {
            (cur.start, cur.duration, cur.align) = relocate_transition(track, &cur, dur, align, start, rate, CMD)?;
        }
    }
    let name = cur.effect.def().map_or("Transition", |d| d.name).to_string();
    s.edit_sequence(&format!("Edit {name}"), |q, _, _| {
        for tr in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
            if let Some(x) = tr.transitions.iter_mut().find(|x| x.id.0 == id) {
                x.effect = cur.effect.clone();
                x.reverse = cur.reverse;
                (x.start, x.duration, x.align) = (cur.start, cur.duration, cur.align);
            }
        }
        Ok(())
    })?;
    Ok(
        json!({"transition": id, "effect": cur.effect.effect, "reverse": cur.reverse, "start": cur.start.0, "duration": cur.duration.0, "align": cur.align.label()}),
    )
}

/// Where `cur` lands after a duration / alignment / `start` change, relative to its cut.
fn relocate_transition(
    track: &assembly_project::Track,
    cur: &Transition,
    dur: Option<Tick>,
    align: Option<TransitionAlign>,
    start: Option<Tick>,
    rate: FrameRate,
    cmd: &str,
) -> Result<(Tick, Tick, TransitionAlign)> {
    let cut = edit::transition_anchor(track, cur).ok_or_else(|| bad(cmd, "the transition has no clip"))?;
    // a Custom Start transition keeps its start when only the duration changes
    let custom = start.or_else(|| (align.is_none() && cur.align == TransitionAlign::CustomStart).then_some(cur.start));
    Ok(match (custom, cur.from.and_then(|c| track.item(c)), cur.to.and_then(|c| track.item(c))) {
        (Some(st), Some(a), Some(b)) => place_custom(a, b, cut, st, dur.unwrap_or(cur.duration), rate),
        (Some(_), _, _) if start.is_some() => return Err(bad(cmd, "a single-sided transition stays at its clip's edge")),
        _ => place_transition(track, cur.from, cur.to, cut, dur.unwrap_or(cur.duration), align.unwrap_or(cur.align), rate),
    })
}

/// `sequence.setTransitionDuration` (TRN-034): one duration for every selected transition, each
/// kept at its alignment and within its clips; one undo step.
fn set_transition_duration(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "sequence.setTransitionDuration";
    let ids: Vec<assembly_project::TransitionId> = match p.get("transitions").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_u64).map(assembly_project::TransitionId).collect(),
        None => selected_transitions(s),
    };
    let rate = s.sequence_rate();
    // frames may arrive as a float (dialog number field); `as` saturates, NaN = 0
    let dur = match (p.get("duration").and_then(Value::as_i64), p.get("frames").and_then(Value::as_f64)) {
        (Some(d), _) => Tick(d),
        (None, Some(f)) => rate.tick_of(f.round() as i64),
        _ => return Err(bad(CMD, "need `duration` or `frames`")),
    };
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut placed = Vec::new();
    for id in &ids {
        let found = q.all_tracks().find_map(|t| t.transitions.iter().find(|x| x.id == *id).map(|x| (t, x)));
        let (track, cur) = found.ok_or_else(|| bad(CMD, format!("no transition {}", id.0)))?;
        placed.push((*id, relocate_transition(track, cur, Some(dur), None, None, rate, CMD)?));
    }
    if placed.is_empty() {
        return Err(bad(CMD, "select one or more transitions"));
    }
    s.edit_sequence("Set Transition Duration", |q, _, _| {
        for tr in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
            for x in tr.transitions.iter_mut() {
                if let Some((_, (st, d, al))) = placed.iter().find(|(id, _)| *id == x.id) {
                    (x.start, x.duration, x.align) = (*st, *d, *al);
                }
            }
        }
        Ok(())
    })?;
    Ok(json!({"transitions": placed.iter().map(|(id, (_, d, _))| json!({"transition": id.0, "duration": d.0})).collect::<Vec<_>>()}))
}

/// The reference editor's "Insufficient media" check: how much of a transition's head (incoming clip before
/// its In point) and tail (outgoing clip after its Out point) has no media in the handles and
/// shows repeated frames. Unlimited media (stills, generators, frame holds) never runs short.
// ponytail: reversed clips are treated as having unlimited handles; add their mirrored handle maths if it matters
pub fn transition_shortfall(s: &Session, track: &assembly_project::Track, tr: &Transition) -> (Tick, Tick) {
    let p = &s.project;
    let limited = |it: &&assembly_project::TrackItem| it.frame_hold.is_none() && !it.reverse && it.speed != 0.0;
    let timeline = |media: Tick, speed: f64| Tick((media.0 as f64 / speed.abs()) as i64);
    let head = tr.to.and_then(|c| track.item(c)).filter(limited).filter(|b| crate::media_duration(p, &s.media, b.item).is_some()).map_or(Tick::ZERO, |b| {
        let avail = timeline(b.source_in - crate::media_start(p, b.item), b.speed);
        ((b.start - tr.start) - avail).max(Tick::ZERO)
    });
    let tail = tr.from.and_then(|c| track.item(c)).filter(limited).and_then(|a| crate::media_duration(p, &s.media, a.item).map(|d| (a, d))).map_or(
        Tick::ZERO,
        |(a, d)| {
            let avail = timeline(d - a.source_out(), a.speed);
            ((tr.end() - a.end()) - avail).max(Tick::ZERO)
        },
    );
    (head.min(tr.duration), tail.min(tr.duration))
}

/// The warning the reference editor shows for a transition without enough media in the handles.
pub const INSUFFICIENT_MEDIA: &str = "Insufficient media. This transition will contain repeated frames.";

/// Where a transition of `dur` at `cut` lands: single-sided transitions start (fade in) or end
/// (fade out) at the clip edge; the duration is kept within the clips it covers, at least a frame.
fn place_transition(
    track: &assembly_project::Track,
    from: Option<ClipId>,
    to: Option<ClipId>,
    cut: Tick,
    dur: Tick,
    align: TransitionAlign,
    rate: FrameRate,
) -> (Tick, Tick, TransitionAlign) {
    let a = from.and_then(|c| track.item(c));
    let b = to.and_then(|c| track.item(c));
    let align = match (a, b) {
        (None, Some(_)) => TransitionAlign::StartAtCut,
        (Some(_), None) => TransitionAlign::EndAtCut,
        _ => align,
    };
    let left = a.map_or(Tick::ZERO, |i| cut - i.start);
    let right = b.map_or(Tick::ZERO, |i| i.end() - cut);
    let max = match align {
        TransitionAlign::CenterAtCut | TransitionAlign::CustomStart => Tick(left.0.min(right.0) * 2),
        TransitionAlign::StartAtCut => right,
        TransitionAlign::EndAtCut => left,
    };
    let fd = rate.frame_duration();
    let dur = rate.snap(dur.min(max)).max(fd);
    (rate.snap(align.start(cut, dur)), dur, align)
}

/// A two-sided transition moved off-centre (the reference editor: drag the transition body; Alignment becomes
/// Custom Start): it still covers the cut and stays within clips A and B. Landing exactly on a
/// named alignment uses that alignment.
fn place_custom(
    a: &assembly_project::TrackItem,
    b: &assembly_project::TrackItem,
    cut: Tick,
    start: Tick,
    dur: Tick,
    rate: FrameRate,
) -> (Tick, Tick, TransitionAlign) {
    let fd = rate.frame_duration();
    let dur = rate.snap(dur).min(b.end() - a.start).max(fd);
    let start = rate.snap(start).min(cut).min(b.end() - dur).max(cut - dur).max(a.start);
    let align = [TransitionAlign::CenterAtCut, TransitionAlign::StartAtCut, TransitionAlign::EndAtCut]
        .into_iter()
        .find(|al| rate.snap(al.start(cut, dur)) == start)
        .unwrap_or(TransitionAlign::CustomStart);
    (start, dur, align)
}

fn apply_transition(s: &mut Session, p: &Value, kind: TrackKind) -> Result<Value> {
    let eff_id = str_p(p, "effect")
        .map(str::to_string)
        .unwrap_or_else(|| if kind == TrackKind::Video { s.state.default_video_transition.clone() } else { s.state.default_audio_transition.clone() });
    let ekind = if kind == TrackKind::Video { assembly_project::EffectKind::VideoTransition } else { assembly_project::EffectKind::AudioTransition };
    let def = assembly_project::vtransition::find_transition(&eff_id, ekind).ok_or_else(|| bad("transition", format!("unknown transition `{eff_id}`")))?;
    let mut instance = def.instance();
    if let Some(params) = p.get("params") {
        set_transition_params(&mut instance, params, "transition")?;
    }
    let reverse = p.get("reverse").and_then(Value::as_bool).unwrap_or(false);
    let rate = s.sequence_rate();
    // Settings ▸ Timeline ▸ Video / Audio Transition Default Duration
    let dur = match p.get("frames").and_then(Value::as_i64) {
        Some(frames) => rate.tick_of(frames),
        None if kind == TrackKind::Video => s.prefs.timeline.video_transition_duration(rate),
        None => s.prefs.timeline.audio_transition_duration(rate),
    };
    let t = s.playhead();
    let clip = clip_p(p, "clip");
    let edge = str_p(p, "edge").map(str::to_string);
    // The reference editor's Cmd-drag: single-sided even on a cut between two clips
    let single = p.get("single").and_then(Value::as_bool).unwrap_or(false);
    let targeted = s.targeting().targeted;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    // The reference editor: with clips of this kind selected, the selected clips' edit point nearest the
    // playhead on each of their tracks (targeting ignored)
    let selected: Vec<ClipId> = if clip.is_some() {
        Vec::new()
    } else {
        s.state.selection.iter().copied().filter(|c| q.find_item(*c).is_some_and(|(t, _)| q.track(t).is_some_and(|t| t.kind == kind))).collect()
    };
    // (track, from, to, cut): the clip's edge, or (the reference editor) the edit point nearest the playhead on
    // every targeted, unlocked track of this kind.
    let mut found = Vec::new();
    for tr in q.tracks(kind).iter().filter(|tr| {
        clip.is_some()
            || if selected.is_empty() { targeted.contains(&tr.id) && !tr.locked } else { !tr.locked && tr.items.iter().any(|i| selected.contains(&i.id)) }
    }) {
        let items = &tr.items;
        let mut best: Option<(Tick, (TrackId, Option<ClipId>, Option<ClipId>, Tick))> = None;
        for (i, it) in items.iter().enumerate() {
            if clip.is_some_and(|c| it.id != c) || (!selected.is_empty() && !selected.contains(&it.id)) {
                continue;
            }
            let prev = i.checked_sub(1).and_then(|j| items.get(j)).filter(|pv| !single && pv.end() == it.start);
            let next = items.get(i + 1).filter(|nx| !single && nx.start == it.end());
            let use_in = match edge.as_deref() {
                Some("in") => true,
                Some("out") => false,
                _ => (t - it.start).abs() <= (t - it.end()).abs(),
            };
            let cand = if use_in { (tr.id, prev.map(|x| x.id), Some(it.id), it.start) } else { (tr.id, Some(it.id), next.map(|x| x.id), it.end()) };
            let dist = (cand.3 - t).abs();
            if best.as_ref().is_none_or(|(d, _)| dist < *d) {
                best = Some((dist, cand));
            }
        }
        if let Some((_, c)) = best {
            found.push(c);
        }
        if clip.is_some() && !found.is_empty() {
            break;
        }
    }
    if found.is_empty() {
        return Err(EngineError::Other("no edit point near the playhead on targeted tracks".into()));
    }
    let align = match str_p(p, "align") {
        Some(a) => TransitionAlign::parse(a).ok_or_else(|| bad("transition", "`align` must be center, start or end"))?,
        None => TransitionAlign::CenterAtCut,
    };
    let mut adds = Vec::new();
    for (track, from, to, cut) in found {
        let Some(t) = q.track(track) else { continue };
        let (start, dur, align) = place_transition(t, from, to, cut, dur, align, rate);
        adds.push((track, Transition { id: TransitionId(0), effect: instance.clone(), start, duration: dur, from, to, align, reverse }));
    }
    let label = format!("Apply {}", def.name);
    let ids =
        s.edit_sequence(&label, |q, ctx, _| adds.into_iter().map(|(track, tr)| Ok(edit::add_transition(q, track, tr, ctx)?.0)).collect::<Result<Vec<u64>>>())?;
    let short = s.active_sequence().is_some_and(|q| {
        q.all_tracks().any(|t| t.transitions.iter().filter(|x| ids.contains(&x.id.0)).any(|x| transition_shortfall(s, t, x) != (Tick::ZERO, Tick::ZERO)))
    });
    let mut out = json!({"transition": ids.first(), "transitions": ids});
    if short {
        out["warning"] = json!(INSUFFICIENT_MEDIA);
    }
    Ok(out)
}

/// Edit ▸ Paste with a copied transition (the reference editor): the same transition, duration, alignment,
/// Reverse and settings at the edges of the selected clips, else at the selected edit points, else
/// at the edit nearest the playhead on the targeted tracks. An edit that already has a transition
/// gets the pasted one instead. One undo step.
fn paste_transition(s: &mut Session) -> Result<Value> {
    let (kind, tpl) = s.state.transition_clipboard.clone().ok_or_else(|| EngineError::Other("no copied transition".into()))?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut targets: Vec<(ClipId, &str)> = Vec::new();
    let mut cuts: Vec<(TrackId, Tick)> = Vec::new();
    for c in &s.state.selection {
        let Some((tid, it)) = q.find_item(*c) else { continue };
        for (edge, at) in [("in", it.start), ("out", it.end())] {
            if !cuts.contains(&(tid, at)) {
                cuts.push((tid, at));
                targets.push((*c, edge));
            }
        }
    }
    if targets.is_empty() {
        targets = s.state.edit_points.iter().map(|ep| (ep.clip, if ep.out { "out" } else { "in" })).collect();
    }
    place_transition_copies(s, kind, &tpl, &targets, "Paste")
}

/// `sequence.duplicateTransition` (Option-drag a transition onto another edit): a copy with the
/// same duration, Reverse and settings at `clip`'s `edge`, with its alignment or `align`.
fn duplicate_transition(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "sequence.duplicateTransition";
    let id = p.get("transition").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "need `transition`"))?;
    let clip = clip_p(p, "clip").ok_or_else(|| bad(CMD, "need `clip`"))?;
    let edge = match str_p(p, "edge") {
        Some("in") => "in",
        Some("out") => "out",
        _ => return Err(bad(CMD, "`edge` must be in or out")),
    };
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (kind, mut tpl) = q
        .all_tracks()
        .find_map(|t| t.transitions.iter().find(|x| x.id.0 == id).map(|x| (t.kind, x.clone())))
        .ok_or_else(|| bad(CMD, format!("no transition {id}")))?;
    if let Some(a) = str_p(p, "align") {
        tpl.align = TransitionAlign::parse(a).ok_or_else(|| bad(CMD, "`align` must be center, start or end"))?;
    }
    place_transition_copies(s, kind, &tpl, &[(clip, edge)], "Duplicate Transition")
}

/// Copies of `tpl` at each (clip, edge) target, or at the edit nearest the playhead on the targeted
/// tracks when there are none. One undo step named `label`.
fn place_transition_copies(s: &mut Session, kind: TrackKind, tpl: &Transition, targets: &[(ClipId, &str)], label: &str) -> Result<Value> {
    let cmd = if kind == TrackKind::Video { "sequence.applyVideoTransition" } else { "sequence.applyAudioTransition" };
    // ponytail: a Custom Start transition pastes centred; carry its offset from the cut if editors miss it
    let align = if tpl.align == TransitionAlign::CustomStart { TransitionAlign::CenterAtCut } else { tpl.align };
    let base = json!({"effect": tpl.effect.effect, "frames": s.sequence_rate().frame_at(tpl.duration), "align": align.label(), "reverse": tpl.reverse});
    let calls: Vec<Value> = if targets.is_empty() {
        vec![base]
    } else {
        targets
            .iter()
            .map(|(c, e)| {
                let mut p = base.clone();
                p["clip"] = json!(c.0);
                p["edge"] = json!(e);
                p
            })
            .collect()
    };
    let n0 = s.history.undo.len();
    let (mut ids, mut warning, mut errors) = (Vec::new(), None, Vec::new());
    for p in calls {
        match s.execute(cmd, p) {
            Ok(r) => {
                ids.extend(r["transitions"].as_array().into_iter().flatten().filter_map(Value::as_u64));
                warning = warning.or(r.get("warning").cloned());
            }
            Err(e) => errors.push(e.to_string()),
        }
    }
    if ids.is_empty() {
        return Err(EngineError::Other(errors.into_iter().next().unwrap_or_else(|| "nowhere to paste the transition".into())));
    }
    // the copied settings (border, colour, centre…) replace the defaults
    s.edit_sequence(label, |q, _, _| {
        for t in q.all_tracks_mut() {
            for x in t.transitions.iter_mut().filter(|x| ids.contains(&x.id.0)) {
                x.effect = tpl.effect.clone();
            }
        }
        Ok(())
    })?;
    crate::clip_ops::collapse_history(s, n0, label);
    let mut out = json!({"transitions": ids});
    if let Some(w) = warning {
        out["warning"] = w;
    }
    Ok(out)
}

/// JSON description of the project (bins, items) for agents.
pub fn inspect_project(s: &Session) -> Value {
    let p = &s.project;
    fn bin(b: &assembly_project::Bin, p: &assembly_project::Project) -> Value {
        json!({
            "id": b.id.0,
            "name": b.name,
            "children": b.children.iter().map(|c| match c {
                assembly_project::BinEntry::Item(i) => {
                    let it = p.item(*i);
                    json!({"item": i.0, "name": it.map(|x| x.name.clone()), "type": it.map(|x| x.type_label()), "duration": it.map(|x| x.duration().0), "label": it.map(|x| x.label.name())})
                }
                assembly_project::BinEntry::Bin(b) => bin(b, p),
            }).collect::<Vec<_>>()
        })
    }
    json!({
        "name": p.name,
        "path": s.path,
        "dirty": s.is_dirty(),
        "revision": s.revision,
        "root": bin(&p.root, p),
        "activeSequence": s.state.active_sequence.map(|i| i.0),
        "sourceItem": s.state.source_item.map(|i| i.0),
    })
}

pub fn inspect_sequence(s: &Session, id: ItemId, q: &assembly_project::Sequence) -> Value {
    let rate = q.settings.frame_rate;
    let tr = |t: &assembly_project::Track| {
        json!({
            "id": t.id.0, "name": t.name, "locked": t.locked, "syncLock": t.sync_lock, "enabled": t.enabled, "muted": t.muted, "solo": t.solo,
            "items": t.items.iter().map(|i| json!({
                "clip": i.id.0, "item": i.item.0, "name": i.name, "start": i.start.0, "duration": i.duration.0,
                "startFrame": rate.frame_at(i.start), "durationFrames": rate.frame_at(i.duration), "sourceIn": i.source_in.0, "speed": i.speed,
                "enabled": i.enabled, "link": i.link, "label": i.label.name(),
                "effects": i.effects.iter().map(|e| json!({"effect": e.effect, "enabled": e.enabled, "masks": e.masks.len(), "params": e.params.iter().map(|(k, p)| (k.clone(), json!({"value": format!("{:?}", p.value), "keyframes": p.keyframes.len()}))).collect::<serde_json::Map<_, _>>()})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "transitions": t.transitions.iter().map(|x| json!({"id": x.id.0, "effect": x.effect.effect, "start": x.start.0, "duration": x.duration.0, "align": x.align.label(), "from": x.from.map(|c| c.0), "to": x.to.map(|c| c.0), "reverse": x.reverse, "params": x.effect.params.iter().map(|(k, v)| (k.clone(), serde_json::to_value(&v.value).unwrap_or_default())).collect::<serde_json::Map<_, _>>()})).collect::<Vec<_>>(),
        })
    };
    json!({
        "id": id.0,
        "stacks": q.stacks,
        "name": s.project.item(id).map(|i| i.name.clone()),
        "settings": q.settings,
        "duration": q.duration().0,
        "durationFrames": rate.frame_at(q.duration()),
        "playhead": s.state.playheads.get(&id).map(|t| t.0),
        "in": q.mark_in.map(|t| t.0),
        "out": q.mark_out.map(|t| t.0),
        "split": q.split,
        "markers": q.markers.iter().map(|m| json!({"id": m.id.0, "start": m.start.0, "duration": m.duration.0, "kind": format!("{:?}", m.kind), "name": m.name, "color": m.color.name()})).collect::<Vec<_>>(),
        "video": q.video_tracks.iter().map(tr).collect::<Vec<_>>(),
        "audio": q.audio_tracks.iter().map(tr).collect::<Vec<_>>(),
        "selection": s.state.selection.iter().map(|c| c.0).collect::<Vec<_>>(),
    })
}

/// Seconds to the millisecond, for compact reads.
pub(crate) fn ms(t: Tick) -> f64 {
    (t.0 as f64 / TICKS_PER_SECOND as f64 * 1000.0).round() / 1000.0
}

pub(crate) fn compact_param(v: &ParamValue) -> Value {
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    match v {
        ParamValue::Float(x) => json!(r(*x)),
        ParamValue::Vec2(p) => json!([r(p.x), r(p.y)]),
        ParamValue::Color(c) => json!(c.map(|x| r(x as f64))),
        ParamValue::Bool(b) => json!(b),
        ParamValue::Choice(c) => json!(c),
        ParamValue::Text(t) => json!(t),
        ParamValue::Curve(c) => json!(c),
        ParamValue::Path(_) => json!("path"),
    }
}

/// A clip's effects that matter to an edit: every non-intrinsic one, and Motion / Opacity /
/// Volume… only when changed. `set` holds the params that differ from the effect's defaults, keyed
/// ones as `{keys:[[clip s, value]]}`.
// A center-default (NaN) point reads as default when untouched or at its center: the frame's for
// position, the source's for anchor (`source`, the clip's source center).
pub(crate) fn compact_effects(effects: &[assembly_project::EffectInstance], center: (f64, f64), source: (f64, f64)) -> Vec<Value> {
    effects
        .iter()
        .filter_map(|e| {
            let def = assembly_project::find_effect(&e.effect);
            let defaults = def.map(|d| d.instance());
            let set: serde_json::Map<String, Value> = e
                .params
                .iter()
                .filter_map(|(k, prm)| {
                    if !prm.keyframes.is_empty() {
                        return Some((
                            k.clone(),
                            json!({"keys": prm.keyframes.iter().map(|f| json!([ms(f.time), compact_param(&f.value)])).collect::<Vec<_>>()}),
                        ));
                    }
                    let same = match defaults.as_ref().and_then(|d| d.params.get(k)).map(|d| &d.value) {
                        Some(ParamValue::Vec2(d)) if d.x.is_nan() => {
                            prm.value.as_vec2().is_some_and(|v| v.x.is_nan() || (v.x, v.y) == if k == "anchor" { source } else { center })
                        }
                        Some(d) => *d == prm.value,
                        None => false,
                    };
                    (!same).then(|| (k.clone(), compact_param(&prm.value)))
                })
                .collect();
            if def.is_some_and(|d| d.intrinsic) && set.is_empty() && e.enabled && e.masks.is_empty() {
                return None;
            }
            let mut o = json!({"fx": e.effect});
            if !set.is_empty() {
                o["set"] = json!(set);
            }
            if !e.enabled {
                o["off"] = json!(true);
            }
            if !e.masks.is_empty() {
                o["masks"] = json!(e.masks.len());
            }
            Some(o)
        })
        .collect()
}

/// `sequence.inspect {compact:true}`: what an edit needs, in seconds, without default values.
pub fn inspect_sequence_compact(s: &Session, id: ItemId, q: &assembly_project::Sequence, p: &Value) -> Value {
    let center = (q.settings.width as f64 / 2.0, q.settings.height as f64 / 2.0);
    let captions = p["captions"] == true;
    // `from` / `to` (seconds): only what overlaps that span, for long timelines.
    let from = f64_p(p, "from").map_or(Tick::ZERO, secs);
    let to = f64_p(p, "to").map_or(Tick(i64::MAX), secs);
    let within = |a: Tick, b: Tick| a < to && b > from;
    let track = |t: &assembly_project::Track, label: String| {
        let mut o = json!({"id": t.id.0, "track": label});
        let default = ["Video ", "Audio "].iter().any(|p| t.name.strip_prefix(p).is_some_and(|n| n.parse::<u32>().is_ok()));
        if !default {
            o["name"] = json!(t.name);
        }
        for (k, on) in [("locked", t.locked), ("muted", t.muted), ("solo", t.solo), ("off", !t.enabled)] {
            if on {
                o[k] = json!(true);
            }
        }
        let mut items: Vec<_> = t.items.iter().collect();
        items.sort_by_key(|i| i.start);
        let mut gaps = vec![];
        let mut end = Tick::ZERO;
        for i in &items {
            if i.start > end && within(end, i.start) {
                gaps.push(json!([ms(end), ms(i.start)]));
            }
            end = end.max(i.end());
        }
        items.retain(|i| within(i.start, i.end()));
        // Clips of a camera track usually share one look: it is listed once as the track's `fx`, and
        // a clip lists `fx` only when it differs (`[]` = none).
        // ponytail: quadratic count per track; fine for timeline sizes (hundreds of clips).
        let looks: Vec<Vec<Value>> = items
            .iter()
            .map(|i| {
                let source = assembly_render::source_size(&s.project, i.item).map_or(center, |(w, h)| (w as f64 / 2.0, h as f64 / 2.0));
                compact_effects(&i.effects, center, source)
            })
            .collect();
        let common = looks
            .iter()
            .filter(|f| !f.is_empty())
            .max_by_key(|f| looks.iter().filter(|g| g == f).count())
            .filter(|f| looks.iter().filter(|g| g == f).count() > 1);
        if let Some(fx) = common {
            o["fx"] = json!(fx);
        }
        o["clips"] = json!(
            items
                .iter()
                .zip(&looks)
                .map(|(i, fx)| {
                    let mut c = json!({"id": i.id.0, "name": i.name, "start": ms(i.start), "end": ms(i.end()), "in": ms(i.source_in), "item": i.item.0});
                    if let Some(source) = s.project.item(i.item).map(|m| &m.name).filter(|n| **n != i.name) {
                        c["source"] = json!(source);
                    }
                    if !i.enabled {
                        c["off"] = json!(true);
                    }
                    if i.speed != 1.0 || i.reverse {
                        c["speed"] = json!(if i.reverse { -i.speed } else { i.speed });
                    }
                    if let Some(link) = i.link {
                        c["link"] = json!(link);
                    }
                    if Some(fx) != common && !(fx.is_empty() && common.is_none()) {
                        c["fx"] = json!(fx);
                    }
                    c
                })
                .collect::<Vec<_>>()
        );
        if !gaps.is_empty() {
            o["gaps"] = json!(gaps);
        }
        if !t.transitions.is_empty() {
            o["transitions"] = json!(t.transitions.iter().map(|x| json!({"id": x.id.0, "fx": x.effect.effect, "start": ms(x.start), "end": ms(x.start + x.duration), "from": x.from.map(|c| c.0), "to": x.to.map(|c| c.0)})).collect::<Vec<_>>());
        }
        o
    };
    // Top video track first (as the timeline shows them), then audio.
    let tracks: Vec<Value> = q
        .video_tracks
        .iter()
        .enumerate()
        .rev()
        .map(|(n, t)| track(t, format!("V{}", n + 1)))
        .chain(q.audio_tracks.iter().enumerate().map(|(n, t)| track(t, format!("A{}", n + 1))))
        .collect();
    let caption_tracks: Vec<Value> = q
        .caption_tracks
        .iter()
        .map(|t| {
            let mut o = json!({"id": t.id.0, "name": t.name, "count": t.captions.len()});
            if let (Some(a), Some(b)) = (t.captions.first(), t.captions.last()) {
                o["span"] = json!([ms(a.start), ms(b.end())]);
            }
            if !t.enabled {
                o["off"] = json!(true);
            }
            if captions {
                o["captions"] = json!(
                    t.captions.iter().filter(|c| within(c.start, c.end())).map(|c| json!([c.id.0, ms(c.start), ms(c.end()), c.text])).collect::<Vec<_>>()
                );
            }
            o
        })
        .collect();
    let rate = q.settings.frame_rate;
    let mut o = json!({
        "id": id.0, "name": s.project.item(id).map(|i| i.name.clone()), "size": [q.settings.width, q.settings.height],
        "fps": (rate.as_f64() * 1000.0).round() / 1000.0, "duration": ms(q.duration()), "tracks": tracks,
    });
    if let Some(t) = s.state.playheads.get(&id) {
        o["playhead"] = json!(ms(*t));
    }
    for (k, t) in [("in", q.mark_in), ("out", q.mark_out)] {
        if let Some(t) = t {
            o[k] = json!(ms(t));
        }
    }
    if !q.markers.is_empty() {
        o["markers"] = json!(
            q.markers
                .iter()
                .filter(|m| within(m.start, m.start + m.duration.max(Tick(1))))
                .map(|m| {
                    let mut v = json!({"id": m.id.0, "t": ms(m.start), "name": m.name});
                    if m.duration > Tick::ZERO {
                        v["dur"] = json!(ms(m.duration));
                    }
                    if !m.comment.is_empty() {
                        v["comment"] = json!(m.comment);
                    }
                    if m.kind != MarkerKind::Comment {
                        v["kind"] = json!(format!("{:?}", m.kind));
                    }
                    v
                })
                .collect::<Vec<_>>()
        );
    }
    if !caption_tracks.is_empty() {
        o["captionTracks"] = json!(caption_tracks);
    }
    if !s.state.selection.is_empty() {
        o["selection"] = json!(s.state.selection.iter().map(|c| c.0).collect::<Vec<_>>());
    }
    o
}

/// Seconds → ticks helper for callers.
pub fn secs(s: f64) -> Tick {
    Tick((s * TICKS_PER_SECOND as f64).round() as i64)
}

// ---------- project files ----------

/// Serialize the project in the current schema and write it (atomically) to `path`. `adopt` =
/// Save / Save As (the file becomes the project's path and the project is clean); otherwise Save a
/// Copy. The first save over a file upgraded from an older schema keeps the original as
/// `<name> (schema vN backup).assembly`. A save to a project path with the old extension writes `<name>.assembly`
/// beside it instead and leaves the old file unchanged (`old_project`).
/// A project is named after its file (as in the reference editor): `/a/b/Trailer v2.assembly` → `Trailer v2`.
fn project_name_for(path: &str) -> Option<String> {
    let stem = std::path::Path::new(path).file_stem()?.to_string_lossy().to_string();
    (!stem.is_empty()).then_some(stem)
}

fn name_project(p: &mut assembly_project::Project, name: String) {
    p.root.name.clone_from(&name);
    p.name = name;
}

pub(crate) fn write_project(s: &mut Session, path: &str, adopt: bool) -> Result<Value> {
    let t0 = web_time::Instant::now();
    // An old project file is never rewritten: the save goes to `<name>.assembly` beside it (`old_project`).
    let old = crate::old_project::is_old_project_path(path).then(|| path.to_string());
    let converted = match &old {
        Some(o) => Some(crate::old_project::save_target(o).ok_or_else(|| EngineError::Other(format!("{o}: no free name for its .assembly copy beside it")))?),
        None => None,
    };
    let path = converted.as_deref().unwrap_or(path);
    let mut project = s.project.clone();
    // Save As renames the project after its new file (not an edit: no undo step, not dirty).
    if adopt
        && !crate::versions::is_branch_path(path)
        && let Some(name) = project_name_for(path)
        && project.name != name
    {
        name_project(std::sync::Arc::make_mut(&mut project), name);
    }
    let active = s.state.active_sequence.filter(|id| project.sequence(*id).is_some());
    if project.last_active_sequence != active {
        std::sync::Arc::make_mut(&mut project).last_active_sequence = active;
    }
    let bytes = assembly_format::encode(&project, false).map_err(|e| EngineError::Other(e.to_string()))?;
    let mut backup = None;
    if adopt && s.path.as_deref() == Some(path) && s.loaded_schema < assembly_format::SCHEMA_VERSION {
        let b = schema_backup_path(path, s.loaded_schema);
        if s.services.read_file(&b).is_err()
            && let Ok(old) = s.services.read_file(path)
        {
            s.services.write_file(&b, &old).map_err(|e| EngineError::Other(format!("{b}: {e}")))?;
            backup = Some(b);
        }
    }
    // paths beside the project are written relative to it (`project_paths`); `bytes` keeps them absolute
    let disk = crate::project_paths::to_disk(&bytes, path);
    s.services.write_file(path, &disk).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    s.project = project;
    if adopt {
        // pages captured again since the last save: their old capture folders, once nothing uses them
        crate::graphic_code::sweep_superseded_captures(s, path, &bytes);
    }
    if adopt {
        s.path = Some(path.to_string());
        s.previews_follow_path();
        s.note_recent_project();
        s.saved_revision = s.revision;
        s.loaded_schema = assembly_format::SCHEMA_VERSION;
    }
    let mut out = json!({"path": path, "bytes": disk.len(), "ms": t0.elapsed().as_secs_f64() * 1000.0, "backup": backup});
    if let Some(o) = &old {
        out["oldProject"] = json!(o);
        if adopt {
            let (copied, warnings) = crate::old_project::finish_conversion(o, path);
            out["copied"] = json!(copied);
            if !warnings.is_empty() {
                out["warnings"] = json!(warnings);
            }
            out["note"] = json!(format!("saved as {path}; the old project file {o} is unchanged (older builds still open it). Use {path} from now on"));
            s.toast(format!("Saved as {}; the old project file is unchanged", project_name_for(path).unwrap_or_default()));
        }
    }
    Ok(out)
}

fn schema_backup_path(path: &str, schema: u32) -> String {
    let stem = assembly_format::strip_project_extension(path).unwrap_or(path);
    format!("{stem} (schema v{schema} backup).assembly")
}

/// Make `proj` the session's project (fresh history, media pool and editor state).
pub(crate) fn install_project(s: &mut Session, mut proj: assembly_project::Project, path: Option<String>, clean: bool) -> Result<()> {
    if let Some(path) = &path {
        crate::project_manager::restore_collected(&mut proj, path, &*s.services)?;
        crate::versions::rebase_assets(&mut proj, path);
        crate::project_paths::anchor_media(&mut proj, path, &*s.services);
    }
    let proxies = s.media.use_proxies();
    s.media = std::sync::Arc::new(crate::MediaPool::default());
    s.media.set_use_proxies(proxies);
    s.offline = Default::default();
    crate::scene3d::stop_helpers();
    let first = proj.last_active_sequence.filter(|id| proj.sequence(*id).is_some()).or_else(|| proj.sequences().next().map(|i| i.id));
    let (converted, kept) = crate::podcast_graphics::convert::convert_project(&mut proj);
    // 3D scenes from a file are hostile input: report damaged ones; their clips show the error.
    let damaged: Vec<String> = proj
        .items
        .values()
        .filter_map(|i| match &i.kind {
            ItemKind::Scene3d(sc) => sc.check().err().map(|e| format!("{}: {e}", i.name)),
            _ => None,
        })
        .collect();
    s.project = std::sync::Arc::new(proj);
    s.assistant_project_epoch = s.assistant_project_epoch.saturating_add(1);
    s.history = Default::default();
    s.history.limit = 200;
    s.state = crate::Session::default().state;
    s.state.active_sequence = first;
    s.state.open_sequences = first.into_iter().collect();
    if let Some(p) = &path
        && !cfg!(target_arch = "wasm32")
    {
        s.previews.set_dir(Some(crate::project_tools::previews_dir_for(&s.project, p)));
    }
    s.path = path;
    s.revision += 1;
    // A recovered project is unsaved: its saved revision is one that never existed.
    s.saved_revision = if clean { s.revision } else { 0 };
    s.loaded_schema = assembly_format::SCHEMA_VERSION;
    s.events.push(crate::Event::ProjectChanged { revision: s.revision });
    if converted > 0 {
        s.toast(format!("Converted {converted} old title{} to motion graphics", if converted == 1 { "" } else { "s" }));
    }
    if !kept.is_empty() {
        s.toast(format!("Kept as they were (could not convert to motion graphics): {}", kept.join(", ")));
    }
    if !damaged.is_empty() {
        s.toast(format!("Damaged 3D scenes: {}", damaged.join("; ")));
    }
    Ok(())
}

fn require_saved_or_discarded(s: &Session, p: &Value) -> Result<()> {
    if s.is_dirty() && p["force"].as_bool() != Some(true) {
        return Err(EngineError::Other("the project has unsaved changes: save it first, or pass {\"force\": true} to discard them".into()));
    }
    Ok(())
}

pub(crate) fn open_project(s: &mut Session, path: &str) -> Result<Value> {
    // An old project file that was saved before opens as its `.assembly` copy (`old_project`).
    if let Some(new) = crate::old_project::successor(path) {
        let bytes = s.services.read_file(&new).map_err(|e| EngineError::Other(format!("{new}: {e}")))?;
        let mut r = open_project_bytes(s, &new, &bytes)?;
        r["oldProject"] = json!(path);
        r["note"] = json!(format!("opened {new}, the saved copy of the old project file {path} (unchanged). Use {new} from now on"));
        s.toast(format!("Opened {}, saved earlier from the old project file", project_name_for(&new).unwrap_or_default()));
        return Ok(r);
    }
    let bytes = s.services.read_file(path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    open_project_bytes(s, path, &bytes)
}

pub(crate) fn open_project_bytes(s: &mut Session, path: &str, bytes: &[u8]) -> Result<Value> {
    let bytes = crate::project_paths::from_disk(bytes, path);
    let loaded = assembly_format::decode(&bytes).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let (from, migrated) = (loaded.schema_version, loaded.migrated());
    install_project(s, loaded.project, Some(path.to_string()), true)?;
    s.note_recent_project();
    s.loaded_schema = from;
    if migrated {
        let kept = if crate::old_project::is_old_project_path(path) {
            "saving writes a new .assembly file beside the original, which stays unchanged"
        } else {
            "the original is kept as a backup when you save"
        };
        s.toast(format!("Upgraded project from schema v{from} to v{}; {kept}", assembly_format::SCHEMA_VERSION));
    }
    let missing = crate::relink::on_open(s);
    Ok(json!({"path": path, "schemaVersion": from, "migrated": migrated, "missingMedia": missing}))
}

/// Load a recovery candidate (newest when `id` is None) as the current, unsaved project.
fn recover(s: &mut Session, id: Option<&str>) -> Result<Value> {
    let per = s.persistence.as_ref().ok_or_else(|| EngineError::Other("recovery is not running".into()))?;
    let idx = match id {
        Some(id) => per.candidates.iter().position(|c| c.id == id).ok_or_else(|| bad("file.recover", format!("no recovery session `{id}`")))?,
        None => 0,
    };
    let c = per.candidates.get(idx).ok_or_else(|| bad("file.recover", "no recovery session"))?.clone();
    let saved_at = per.local_time(c.meta.saved_unix);
    let loaded = crate::autosave::load_candidate(&c).map_err(EngineError::Other)?;
    install_project(s, loaded.project, c.meta.project_path.clone(), false)?;
    crate::relink::on_open(s);
    // Our own journal must hold the recovered state before the old one is deleted.
    s.sync_persistence();
    if let Some(per) = s.persistence.as_mut() {
        per.persist_checked(s.revision, s.project.last_active_sequence)
            .map_err(|e| EngineError::Other(format!("Recovered work is open, but safety copy retained: {e}")))?;
        crate::autosave::discard_candidate(&c).map_err(|e| EngineError::Other(format!("Recovered work is open, but safety copy retained: {e}")))?;
        per.candidates.remove(idx);
    }
    s.toast(format!("Recovered unsaved changes to {} from {saved_at}", c.meta.project_name));
    Ok(json!({"id": c.id, "name": c.meta.project_name, "path": c.meta.project_path, "savedAt": saved_at, "revision": c.meta.revision}))
}

/// Where auto-saves of the current project go.
fn auto_save_dir(s: &Session) -> std::path::PathBuf {
    if let Some(d) = s.project.settings.scratch.auto_save.as_deref().filter(|d| !d.is_empty() && s.path.is_some()) {
        return std::path::PathBuf::from(d);
    }
    match (&s.path, &s.persistence) {
        (Some(p), _) => assembly_format::autosave::auto_save_dir(std::path::Path::new(p)),
        (None, Some(per)) => per.data_dir.join(assembly_format::autosave::AUTO_SAVE_DIR),
        (None, None) => std::path::PathBuf::from(assembly_format::autosave::AUTO_SAVE_DIR),
    }
}

fn auto_save_name(s: &Session) -> String {
    s.path.as_deref().and_then(|p| std::path::Path::new(p).file_stem()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| s.project.name.clone())
}
