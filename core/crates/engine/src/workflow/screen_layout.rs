//! Screen layout (spec: apps/editor/docs/screen-layout-spec-20261105.md): where things may go on a sequence's frame.
//! Element roles decide stacking; zones are measured from what is on screen; the show's style kit holds per-show
//! settings.
use crate::Session;
use assembly_project::Sequence;

/// A rectangle in sequence pixels: x, y (top left), width, height.
pub type Rect = [f64; 4];

/// The role an element plays on screen (spec section 1), recorded on its clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Cameras and the key background under them.
    People,
    /// Stays for the episode over the people (sidebar, logo bug, frame).
    Furniture,
    /// Replaces the picture (full-screen B-roll, charts, maps).
    Visual,
    /// A box of information over the picture (lower thirds, definitions, callouts, framed images).
    Popup,
    /// Captions.
    Captions,
}

/// The zones of one sequence (spec section 3).
#[derive(Clone, Debug, PartialEq)]
pub struct Zones {
    pub frame: [f64; 2],
    /// The frame minus the furniture on screen for the episode (the widest furniture).
    pub visible: Rect,
    /// The episode's fixed caption box, bottom center of the visible area.
    pub caption_box: Rect,
    /// Where popups may go: bottom left of the visible area, beside and above the caption box.
    pub popup_area: Rect,
}

/// Caption font size in px at 1080 lines when the show sets none (about 4.2 % of the frame height; run 3 used 54).
pub const CAPTION_SIZE_PX: f64 = 45.0;
/// Caption lines when the show sets none.
pub const CAPTION_LINES: f64 = 2.0;
/// Caption line height over the font size (the caption style's default line spacing).
const LINE_SPACING: f64 = 1.25;
/// Space under the caption box, as a share of the frame height.
pub const CAPTION_MARGIN: f64 = 0.05;
/// A graphic on screen for at least this share of the sequence is furniture (stays for the episode).
const FURNITURE_SPAN: f64 = 0.5;
/// A graphic covering more than this share of the frame replaces the picture: never furniture.
const FURNITURE_MAX_AREA: f64 = 0.6;

/// The zones of `q` (spec section 3), all in sequence pixels:
/// - visible: the frame minus the measured box of every furniture graphic on `q` (a graphic, not full screen, on screen
///   for at least half the sequence, e.g. the topic sidebar): for each one the largest part of the frame beside it.
///   One area for the whole sequence (the widest furniture), so captions never move. No furniture: the style kit's
///   `reserve`, else the whole frame.
/// - caption box: the kit's caption size (`captions.size`, px at 1080 lines, else [`CAPTION_SIZE_PX`]) x lines
///   (`captions.lines`, else 2) x line width (`captions.width`, share of the visible width, else 0.6, or 0.9 on a
///   vertical frame), bottom centre of the visible area, [`CAPTION_MARGIN`] above its bottom. Fixed for the sequence.
/// - popup area: bottom left of the visible area (left half, 92 % of the width on a vertical frame), from 40 % of its
///   height down to the caption box's bottom; popups keep clear of the caption box inside it.
///
/// ponytail: a graphic's box is its scene layers at rest; a clip transform on the graphic itself is not applied.
pub fn zones(s: &Session, q: &Sequence) -> Zones {
    let (w, h) = (f64::from(q.settings.width.max(1)), f64::from(q.settings.height.max(1)));
    let kit = super::show_library::style_kit(s).unwrap_or_default();
    let frame = [0.0, 0.0, w, h];
    let furniture = furniture(s, q);
    let visible = if furniture.is_empty() {
        let num = |key: &str| kit["reserve"][key].as_f64().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
        let (l, r, t, b) = (num("left_px"), num("right_px"), num("top_px"), num("bottom_px"));
        [l.min(w * 0.8), t.min(h * 0.8), (w - l - r).max(w * 0.2), (h - t - b).max(h * 0.2)]
    } else {
        furniture.iter().fold(frame, |v, b| beside(v, *b))
    };
    let c = &kit["captions"];
    let size = c["size"].as_f64().filter(|v| (4.0..=400.0).contains(v)).unwrap_or(CAPTION_SIZE_PX) * h / 1080.0;
    let lines = c["lines"].as_f64().filter(|v| (1.0..=3.0).contains(v)).unwrap_or(CAPTION_LINES);
    let share = c["width"].as_f64().filter(|v| (0.2..=1.0).contains(v)).unwrap_or(if h > w { 0.9 } else { 0.6 });
    let (cap_w, cap_h) = (visible[2] * share, size * LINE_SPACING * lines);
    let bottom = visible[1] + visible[3] - CAPTION_MARGIN * h;
    let caption_box = [visible[0] + (visible[2] - cap_w) / 2.0, bottom - cap_h, cap_w, cap_h];
    let top = visible[1] + visible[3] * 0.4;
    let popup_area = [visible[0] + visible[2] * 0.04, top, visible[2] * if h > w { 0.92 } else { 0.5 }, (bottom - top).max(1.0)];
    Zones { frame: [w, h], visible, caption_box, popup_area }
}

/// Whether `it` is a placed `half_right` graphic (a lecture board): the speaker moves to the left half under it.
pub fn half_right(s: &Session, it: &assembly_project::TrackItem) -> bool {
    s.project.podcast_graphics.get(&it.item).is_some_and(|g| crate::podcast_scene::metadata(g)["source"]["layout"] == "half_right")
}

/// The boxes (sequence pixels) of the furniture graphics on `q`.
fn furniture(s: &Session, q: &Sequence) -> Vec<Rect> {
    let (w, h) = (f64::from(q.settings.width.max(1)), f64::from(q.settings.height.max(1)));
    let span = q.duration().seconds() * FURNITURE_SPAN;
    let mut out = vec![];
    for it in q.video_tracks.iter().flat_map(|t| &t.items).filter(|it| it.enabled && it.duration.seconds() >= span && span > 0.0) {
        let Some(meta) = s.project.podcast_graphics.get(&it.item).map(crate::podcast_scene::metadata) else { continue };
        if meta["source"]["layout"] == "full_screen" {
            continue;
        }
        let scene = &meta["recipe"];
        let (sw, sh) = (scene["width"].as_f64().filter(|v| *v > 0.0).unwrap_or(w), scene["height"].as_f64().filter(|v| *v > 0.0).unwrap_or(h));
        let Some([x, y, bw, bh]) = super::graphic_helpers::scene_box(scene) else { continue };
        let b = [x * w / sw, y * h / sh, bw * w / sw, bh * h / sh];
        if b[2] * b[3] <= FURNITURE_MAX_AREA * w * h {
            out.push(b);
        }
    }
    out
}

/// The largest part of `v` beside box `b` (left, right, above or below it); `v` itself when `b` misses it.
fn beside(v: Rect, b: Rect) -> Rect {
    let (vr, vb, br, bb) = (v[0] + v[2], v[1] + v[3], b[0] + b[2], b[1] + b[3]);
    if br <= v[0] || b[0] >= vr || bb <= v[1] || b[1] >= vb {
        return v;
    }
    [[v[0], v[1], b[0] - v[0], v[3]], [br, v[1], vr - br, v[3]], [v[0], v[1], v[2], b[1] - v[1]], [v[0], bb, v[2], vb - bb]]
        .into_iter()
        .filter(|r| r[2] > 0.0 && r[3] > 0.0)
        .max_by(|a, c| (a[2] * a[3]).total_cmp(&(c[2] * c[3])))
        .unwrap_or(v)
}

// ---- Element roles and stacking (spec sections 1 and 2) ----
use assembly_project::{ClipId, ItemKind, TrackItem};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};

/// Placed media records its role in a clip marker whose comment starts with this (`role_marker`); graphics carry the
/// same facts in their scene `source` (`role`, `span`, `cover`, `stays_over_visuals`). Not on the project item: the
/// import step's result owns that.
pub const MARKER_PREFIX: &str = "Screen role: ";

/// The clip marker (name, comment) recording `role`: "Screen role: visual; span: moment; cover: full frame".
pub fn role_marker(role: Role, over_visuals: bool) -> (String, String) {
    let span = if role == Role::Furniture { "episode" } else { "moment" };
    let cover = if role == Role::Visual { "full frame" } else { "box" };
    let over = if over_visuals && role == Role::Furniture { "; stays over visuals" } else { "" };
    let mut name = role.name().to_owned();
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    (name, format!("{MARKER_PREFIX}{}; span: {span}; cover: {cover}{over}", role.name()))
}

/// The role a clip's [`role_marker`] records.
fn marked(it: &TrackItem) -> Option<(Role, bool)> {
    let m = it.markers.iter().find_map(|m| m.comment.strip_prefix(MARKER_PREFIX))?;
    Some((Role::parse(m.split(';').next()?.trim())?, m.contains("stays over visuals")))
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::People => "people",
            Role::Furniture => "furniture",
            Role::Visual => "visual",
            Role::Popup => "popup",
            Role::Captions => "captions",
        }
    }
    pub fn parse(text: &str) -> Option<Role> {
        [Role::People, Role::Furniture, Role::Visual, Role::Popup, Role::Captions].into_iter().find(|r| r.name() == text)
    }
}

/// Place in the stacking order (spec section 2): key background and cameras < furniture < visuals < popups < furniture
/// that stays over visuals < captions. Visuals and popups share "Graphics" tracks, so a logo that stays over visuals
/// goes above both on its own track (between them it would split every Graphics track holding both).
pub fn rank(role: Role, over_visuals: bool) -> u8 {
    match role {
        Role::People => 0,
        Role::Furniture if over_visuals => 4,
        Role::Furniture => 1,
        Role::Visual => 2,
        Role::Popup => 3,
        Role::Captions => 5,
    }
}

/// Whether something on screen for `length` spans the episode of length `episode` (at least half of it).
// ponytail: half the sequence is "the episode"; a per-show setting if a show places furniture per segment.
pub fn episode_long(length: Tick, episode: Tick) -> bool {
    length.0 > 0 && episode.0 > 0 && length.0.saturating_mul(2) >= episode.0
}

/// The role facts a graphic step records in its scene `source`: `layout` (full_screen = visual, corner_card and
/// center_modal = popup, half_right = visual: it replaces the right half of the picture), else an episode-long design is furniture (sidebar, logo bug) and anything shorter a popup.
pub fn graphic_tag(layout: Option<&str>, length: Tick, episode: Tick, over_visuals: bool) -> Value {
    let role = match layout {
        Some("full_screen" | "half_right") => Role::Visual,
        Some(_) => Role::Popup,
        None if episode_long(length, episode) => Role::Furniture,
        None => Role::Popup,
    };
    let mut tag = json!({"role":role.name(),"span":if role == Role::Furniture { "episode" } else { "moment" },
        "cover":if layout == Some("full_screen") { "full_frame" } else { "box" }});
    if over_visuals && role == Role::Furniture {
        tag["stays_over_visuals"] = json!(true);
    }
    tag
}

/// [`graphic_tag`] for the scenes a graphic step places on the open sequence (their lengths add up), with "stays over
/// visuals" from the step's setting or the design's own scene `source`.
pub fn placed_tag(s: &Session, scenes: &[&Value], layout: Option<&str>, settings: &Value) -> Value {
    let seconds: f64 = scenes.iter().filter_map(|sc| sc["duration"].as_f64()).filter(|d| d.is_finite() && *d > 0.0).sum();
    let episode = s.active_sequence().map_or(Tick::ZERO, Sequence::duration);
    let over = settings["stays_over_visuals"] == true || scenes.iter().any(|sc| sc["source"]["stays_over_visuals"] == true);
    graphic_tag(layout, Tick::from_seconds_f64(seconds.min(1e7)), episode, over)
}

/// Role and "stays over visuals" from a graphic's scene `source`, else inferred like [`graphic_tag`].
fn from_source(source: &Value, length: Tick, episode: Tick) -> (Role, bool) {
    let over = source["stays_over_visuals"] == true;
    let role = source["role"].as_str().and_then(Role::parse).unwrap_or_else(|| {
        let tag = graphic_tag(source["layout"].as_str(), length, episode, false);
        tag["role"].as_str().and_then(Role::parse).unwrap_or(Role::Popup)
    });
    (role, over)
}

/// Role of a podcast graphic about to be placed for `length` on a sequence of length `episode`.
pub fn graphic_role(g: &assembly_project::PodcastGraphic, length: Tick, episode: Tick) -> (Role, bool) {
    from_source(&crate::podcast_scene::metadata(g)["source"], length, episode)
}

/// Role of one clip on a video track named `track`: what its step recorded, else inferred. Adjustment layers (the
/// show look, blur behind a graphic) are effects, not elements: None.
fn layer_of(s: &Session, episode: Tick, track: &str, it: &TrackItem) -> Option<(Role, bool)> {
    let item = s.project.item(it.item)?;
    if matches!(item.kind, ItemKind::AdjustmentLayer { .. }) {
        return None;
    }
    if let Some(g) = s.project.podcast_graphics.get(&it.item) {
        return Some(graphic_role(g, it.duration, episode));
    }
    if let Some(layer) = marked(it) {
        return Some(layer);
    }
    let span = || if episode_long(it.duration, episode) { Role::Furniture } else { Role::Popup };
    Some(match (&item.kind, track) {
        (ItemKind::Graphic { .. }, _) | (_, "Graphics" | SIDEBAR) => (span(), false),
        (_, "B-roll") => (Role::Visual, false),
        (_, "Backdrop") => (Role::Popup, false),
        // Cameras, multi-camera pieces, the key background, cutouts and two-ups.
        _ => (Role::People, false),
    })
}

/// The role of `clip` on `q` (None for an adjustment layer or a clip not on a video track).
pub fn role_of(s: &Session, q: &Sequence, clip: ClipId) -> Option<Role> {
    let (track, it) = q.find_item(clip)?;
    let name = &q.video_tracks.iter().find(|t| t.id == track)?.name;
    layer_of(s, q.duration(), name, it).map(|(r, _)| r)
}

/// One clip on a video track: its track (0 = V1), time, stacking rank (None: an adjustment layer, counted only as
/// taking room on its track).
#[derive(Clone, Debug)]
pub struct Layer {
    pub clip: Option<ClipId>,
    pub track: usize,
    pub range: TimeRange,
    pub rank: Option<u8>,
    pub role: Option<Role>,
}

/// The video tracks of a sequence as the stacking order sees them. Placement steps ask it for the track of each new
/// element ([`Stack::place`]), which also records the element so the next one of the same step sees it.
#[derive(Clone, Debug)]
pub struct Stack {
    pub names: Vec<String>,
    pub locked: Vec<bool>,
    pub layers: Vec<Layer>,
}

/// The track inserted for furniture (the topic sidebar, a logo bug).
pub const SIDEBAR: &str = "Sidebar";
/// Track names earlier versions gave visuals ("Full screen" charts, "B-roll"); visuals still use them.
const OLD_VISUAL_TRACKS: [&str; 2] = ["Full screen", "B-roll"];

/// The name of a track inserted for an element of `role`: one its role may use again ([`takes`]). Visuals and popups
/// share "Graphics" (both are graphics); a second one is inserted only where two of them are on screen at once.
pub fn graphic_track_name(role: Role) -> &'static str {
    if role == Role::Furniture { SIDEBAR } else { "Graphics" }
}

/// A track with only its default name ("Video 2") takes anything.
fn default_name(name: &str) -> bool {
    name.strip_prefix("Video ").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a free stretch of a track named `name` may take an element of `role`: tracks keep their role names.
fn takes(name: &str, role: Role) -> bool {
    match role {
        _ if default_name(name) => true,
        Role::People => {
            !(OLD_VISUAL_TRACKS.contains(&name) || matches!(name, "Graphics" | SIDEBAR | "Backdrop" | super::graph_picture::LOOK | super::blur_behind::NAME))
        }
        Role::Furniture => name == SIDEBAR,
        Role::Visual => name == "Graphics" || OLD_VISUAL_TRACKS.contains(&name),
        Role::Popup => matches!(name, "Graphics" | "Backdrop"),
        Role::Captions => false,
    }
}

impl Stack {
    pub fn of(s: &Session, q: &Sequence) -> Stack {
        let episode = q.duration();
        let mut layers = vec![];
        for (k, t) in q.video_tracks.iter().enumerate() {
            for it in &t.items {
                let layer = layer_of(s, episode, &t.name, it);
                layers.push(Layer { clip: Some(it.id), track: k, range: it.range(), rank: layer.map(|(r, o)| rank(r, o)), role: layer.map(|(r, _)| r) });
            }
        }
        Stack { names: q.video_tracks.iter().map(|t| t.name.clone()).collect(), locked: q.video_tracks.iter().map(|t| t.locked).collect(), layers }
    }

    /// The track (0 = V1) for a new element of `role` over `range`, and whether a track named `name` must first be
    /// inserted there (the tracks from that index up move up one). It goes above every element of its rank or lower
    /// on screen at that time and below every higher one, on the lowest free track between them that its role may
    /// use; only people go on V1. When the elements on screen are already out of order it goes above the lower ones.
    pub fn place(&mut self, role: Role, over_visuals: bool, range: TimeRange, name: &str) -> (usize, bool) {
        let r = rank(role, over_visuals);
        let hits = || self.layers.iter().filter(|l| l.range.overlaps(&range));
        let floor = usize::from(role != Role::People).min(self.names.len());
        let lo = hits().filter(|l| l.rank.is_some_and(|k| k <= r)).map(|l| l.track + 1).max().unwrap_or(0).max(floor);
        let hi = hits().filter(|l| l.rank.is_some_and(|k| k > r)).map(|l| l.track).min().unwrap_or(self.names.len());
        let free = |t: usize| !hits().any(|l| l.track == t);
        let found = (lo..hi).find(|&t| free(t) && !self.locked.get(t).copied().unwrap_or(true) && self.names.get(t).is_some_and(|n| takes(n, role)));
        let (t, insert) = match found {
            Some(t) => (t, false),
            None => ((if lo <= hi { hi } else { lo }).min(self.names.len()), true),
        };
        if insert {
            self.layers.iter_mut().filter(|l| l.track >= t).for_each(|l| l.track += 1);
            self.names.insert(t, name.to_owned());
            self.locked.insert(t, false);
        }
        self.layers.push(Layer { clip: None, track: t, range, rank: Some(r), role: Some(role) });
        (t, insert)
    }
}

/// The `videoPlacement` of `sequence.addTracks` that inserts a track at index `t` (0 = V1).
pub fn insert_at(t: usize) -> String {
    if t == 0 { "first".into() } else { format!("V{t}") }
}
