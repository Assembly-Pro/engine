//! `media.place` and `audio.place`: put supplied media over the edit (B-roll, photos, logos, video inserts) and lay
//! audio under it (music beds, intro/outro music, sound effects). Deterministic, no AI. Items are named by their
//! `media.import` result name (the optional `media` input) or by project item id; times are a moment reference
//! (`when` / `until`, spoken words) or seconds (`when_seconds` / `until_seconds`). The plan resolves every time to a
//! frame, picks free tracks, previews the commands on a scratch copy and returns one proposal; `native.apply` replays
//! it in the candidate session as one Undo. Rerunning finds placements already on the timeline (same item, start and
//! length) and leaves them alone instead of stacking a copy.
use super::moment_ref::{self, Edge, MomentRef, Tolerances};
use super::screen_layout::{self, Role};
use crate::{Session, commands::bad};
use assembly_edit::transcript::SeqWord;
use assembly_project::{ClipId, ItemId, ItemKind, Sequence};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;

/// Audited editor actions each apply may run (`node_registry::contract`).
pub const MEDIA_EMITS: &[&str] = &[
    "timeline.place",
    "clip.fillFrame",
    "clip.fitToFrame",
    "effects.setParam",
    "effects.addKeyframe",
    "effects.setKeyframe",
    "file.newColorMatte",
    "masks.add",
    "sequence.addTracks",
    "podcast.graphic.importScene",
];
pub const AUDIO_EMITS: &[&str] =
    &["timeline.place", "clip.audioGain", "soundCleanup.setType", "soundCleanup.set", "soundCleanup.generateDucking", "sequence.applyAudioTransition"];
pub const MAX_ITEMS: usize = 64;
/// Slow zoom ends 10% larger; a pan also scales 10% and travels 4% of the frame width each side of its spot.
const ZOOM: f64 = 1.1;
const PAN: f64 = 0.04;
/// A corner logo sits this fraction of the frame height from the edges.
const MARGIN: f64 = 0.04;
/// `fit: framed` (archival images): the image at its own proportions, this fraction of the frame width clear of
/// every edge, corners rounded by `FRAMED_RADIUS` of the frame width, on a backdrop of the show kit's darkest color.
const FRAMED_MARGIN: f64 = 0.06;
const FRAMED_RADIUS: f64 = 0.03;
/// `motion: portrait` (a person's picture as they are named): framed, then a slow push (to `ZOOM`) about the face
/// (the item's `face` box), else about this point of the image (centre, upper part).
const PORTRAIT_POINT: [f64; 2] = [0.5, 0.3];

fn kind_of(audio: bool) -> &'static str {
    if audio { "audio-place" } else { "media-place" }
}

/// Clips of this sequence on video (or audio) tracks: (track number from 1, clip).
fn clips(q: &Sequence, audio: bool) -> impl Iterator<Item = (usize, &assembly_project::TrackItem)> {
    let tracks = if audio { &q.audio_tracks } else { &q.video_tracks };
    tracks.iter().enumerate().flat_map(|(i, t)| t.items.iter().map(move |it| (i + 1, it)))
}

/// The clip a previous apply placed: same item, start and length on a track of this kind.
fn existing(q: &Sequence, audio: bool, item: u64, start: i64, duration: i64) -> Option<(usize, ClipId)> {
    clips(q, audio).find(|(_, it)| it.item.0 == item && it.start.0 == start && it.duration.0 == duration).map(|(t, it)| (t, it.id))
}

fn track_number(label: &str, audio: bool) -> Option<usize> {
    let (k, n) = label.trim().split_at_checked(1)?;
    let ok = if audio { k.eq_ignore_ascii_case("a") } else { k.eq_ignore_ascii_case("v") };
    n.parse::<usize>().ok().filter(|n| ok && (1..=99).contains(n))
}

/// The reviewed proposal for `media.place` (`audio` false) or `audio.place` (`audio` true).
pub fn plan(s: &Session, binding: &Value, imported: Option<&Value>, settings: &Value, audio: bool) -> Result<Value> {
    if s.state.active_sequence.map(|id| id.0) != binding["sequence"].as_u64() {
        return Err("Open the bound sequence".into());
    }
    let q = s.active_sequence().ok_or("Open a sequence")?;
    let rate = q.settings.frame_rate;
    let list = settings["items"].as_array().filter(|l| !l.is_empty()).ok_or("Add at least one item")?;
    if list.len() > MAX_ITEMS {
        return Err(format!("At most {MAX_ITEMS} items per step"));
    }
    let mut words: Option<Vec<SeqWord>> = None;
    let mut resolve = |r: &Value, edge: Edge, what: &str| -> Result<(Tick, Value)> {
        let r: MomentRef = serde_json::from_value(r.clone()).map_err(|e| format!("{what}: not a moment reference: {e}"))?;
        let words = words.get_or_insert_with(|| assembly_edit::transcript::sequence_words(q, &s.project.transcripts));
        if words.is_empty() {
            return Err(format!("{what}: placing by words needs a transcript of this sequence. Import a transcript first, or use seconds."));
        }
        let scope = TimeRange::new(Tick::ZERO, q.duration());
        moment_ref::resolve(words, scope, &r, edge, rate, Tolerances::default())
            .map(|done| (done.at, done.report))
            .map_err(|report| format!("{what}: \"{}\" {}", r.quote, report["error"].as_str().unwrap_or("not found")))
    };
    let seconds = |v: &Value| v.as_f64().filter(|n| n.is_finite() && *n >= 0.0).map(|n| rate.snap(Tick::from_seconds_f64(n)));
    let mut placements: Vec<Value> = Vec::new();
    for (i, it) in list.iter().enumerate() {
        let n = i + 1;
        let name = it["name"].as_str().map(str::trim).filter(|t| !t.is_empty());
        let item = match (it["item"].as_u64(), name) {
            (Some(id), _) => id,
            (None, Some(name)) => imported
                .and_then(|r| r["items"][name].as_u64())
                .ok_or_else(|| format!("Item {n}: \"{name}\" is not in the imported media (connect an Import media step)"))?,
            (None, None) => return Err(format!("Item {n}: name the media to place")),
        };
        let pi = s.project.item(ItemId(item)).ok_or_else(|| format!("Item {n}: the media is no longer in the project"))?;
        let label = name.map_or_else(|| pi.name.clone(), str::to_owned);
        if if audio { !pi.has_audio() } else { !pi.has_video() } {
            return Err(format!("Item {n} ({label}): has no {}", if audio { "sound" } else { "picture" }));
        }
        let (at, moment) = match (&it["when"], seconds(&it["when_seconds"])) {
            (Value::Object(_), _) => resolve(&it["when"], Edge::Start, &format!("Item {n} ({label})"))?,
            (_, Some(t)) => (t, Value::Null),
            _ => return Err(format!("Item {n} ({label}): set when it starts (words or seconds)")),
        };
        let (mi, mo) = crate::commands::place_range(s, ItemId(item)).ok_or_else(|| format!("Item {n}: no such media"))?;
        let natural = mo - mi;
        let still = matches!(&pi.kind, ItemKind::Media(m) if matches!(m.info.kind, assembly_media::MediaKind::Still));
        let until = match (&it["until"], seconds(&it["until_seconds"])) {
            (Value::Object(_), _) => Some(resolve(&it["until"], Edge::End, &format!("Item {n} ({label}) end"))?.0),
            (_, Some(t)) => Some(t),
            _ => None,
        };
        let mut duration = match (until, it["duration"].as_f64()) {
            (Some(end), _) if end <= at => return Err(format!("Item {n} ({label}): ends before it starts")),
            (Some(end), _) => end - at,
            (None, Some(d)) => rate.snap(Tick::from_seconds_f64(d)),
            (None, None) => natural,
        };
        if !still {
            duration = duration.min(natural);
        }
        if duration < rate.frame_duration() {
            return Err(format!("Item {n} ({label}): shorter than one frame"));
        }
        let explicit = it["track"].as_str().map(str::trim).filter(|t| !t.is_empty());
        let track = match explicit {
            Some(t) => {
                Some(track_number(t, audio).ok_or_else(|| format!("Item {n}: track \"{t}\" is not an {} track", if audio { "A1-A99" } else { "V1-V99" }))?)
            }
            None => None,
        };
        let mut p = json!({"n":n,"name":label,"item":item,"start":at.0,"duration":duration.0,"track":track,
            "start_seconds":at.seconds(),"end_seconds":(at + duration).seconds(),"moment":moment});
        if let Some((t, _)) = existing(q, audio, item, at.0, duration.0) {
            p["track"] = json!(t);
            p["already"] = json!(true);
        }
        if audio {
            let role = it["role"].as_str().unwrap_or("music");
            if role != "music" && role != "sfx" {
                return Err(format!("Item {n}: role is music or sfx"));
            }
            let fade = |k: &str| it[k].as_f64().filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 30.0);
            p["role"] = json!(role);
            p["volume_db"] = json!(it["volume_db"].as_f64().filter(|v| v.is_finite()).unwrap_or(0.0).clamp(-96.0, 15.0));
            p["fade_in"] = json!(fade("fade_in"));
            p["fade_out"] = json!(fade("fade_out"));
        } else {
            p["fit"] = json!(it["fit"].as_str().unwrap_or("fill"));
            if p["fit"] == "framed" {
                let kit = super::show_library::style_kit(s).unwrap_or_default();
                let [r, g, b] = super::graphic_steps::byte(super::graphic_steps::kit_dark(&kit));
                p["backdrop_color"] = json!(format!("#{r:02X}{g:02X}{b:02X}"));
            }
            p["motion"] = json!(it["motion"].as_str().unwrap_or("none"));
            portrait(s, it, &mut p).map_err(|e| format!("Item {n} ({label}): {e}"))?;
            p["opacity"] = json!(it["opacity"].as_f64().filter(|v| v.is_finite()).unwrap_or(100.0).clamp(0.0, 100.0));
            p["position"] = json!(it["position"].as_str().unwrap_or("center"));
            p["size"] = json!(it["size"].as_f64().filter(|v| v.is_finite()).unwrap_or(15.0).clamp(1.0, 100.0));
            p["stays_over_visuals"] = json!(it["stays_over_visuals"] == true);
        }
        placements.push(p);
    }
    // Full-frame opaque stills of one step follow each other like cuts: one that is still up when the next starts
    // ends there, so the next takes the same track instead of stacking above.
    if !audio {
        // Placed by an earlier apply ("already") counts as a cut too, so a rerun plans the same.
        let cut = |p: &Value| (p["track"].is_null() || p["already"] == true) && p["fit"] == "fill" && p["opacity"].as_f64() == Some(100.0);
        for i in 0..placements.len() {
            let (a, d) = (placements[i]["start"].as_i64().unwrap_or(0), placements[i]["duration"].as_i64().unwrap_or(0));
            let next = placements.iter().filter(|p| cut(p)).filter_map(|p| p["start"].as_i64()).filter(|&b| a < b && b < a + d).min();
            if let Some(b) = next.filter(|_| cut(&placements[i]) && placements[i]["already"] != true) {
                let p = &mut placements[i];
                p["duration"] = json!(b - a);
                p["end_seconds"] = json!(Tick(b).seconds());
                if let Some((t, _)) = existing(q, audio, p["item"].as_u64().unwrap_or(0), a, b - a) {
                    p["track"] = json!(t);
                    p["already"] = json!(true);
                }
            }
        }
    }
    // Tracks for items without one, in item order. Audio: only tracks that held nothing before this step, so music
    // never lands in a gap of a dialogue track. Video: the screen-layout stacking order from each picture's role, a
    // new track inserted where none is free (`insert`, `insert_backdrop`: apply inserts it right before placing).
    let busy = |q: &Sequence, t: usize, a: i64, b: i64| clips(q, audio).any(|(n, it)| n == t && it.start.0 < b && a < it.start.0 + it.duration.0);
    let used = |q: &Sequence, t: usize| clips(q, audio).any(|(n, _)| n == t);
    let mut stack = screen_layout::Stack::of(s, q);
    for i in 0..placements.len() {
        let (a, d) = (placements[i]["start"].as_i64().unwrap_or(0), placements[i]["duration"].as_i64().unwrap_or(0));
        let b = a + d;
        let range = TimeRange::new(Tick(a), Tick(d));
        let (role, over) = media_role(&placements[i], q.duration());
        if !audio {
            placements[i]["screen_role"] = json!(role.name());
        }
        // A framed image takes its track and the one under it (its backdrop).
        let framed = placements[i]["fit"] == "framed" && placements[i]["already"] != true;
        if let Some(t) = placements[i]["track"].as_u64() {
            if framed {
                let below = t.saturating_sub(1) as usize;
                if below < 2 || busy(q, below, a, b) {
                    return Err(format!("Item {}: a framed image needs a free track under it for its backdrop (V2 or higher)", i + 1));
                }
                placements[i]["backdrop_track"] = json!(below);
            }
            // An explicit track: later pictures of this step see it there.
            if !audio && placements[i]["already"] != true {
                let r = Some(screen_layout::rank(role, over));
                let mut on = vec![t as usize];
                on.extend(framed.then(|| (t as usize).saturating_sub(1)));
                for k in on {
                    stack.layers.push(screen_layout::Layer { clip: None, track: k.saturating_sub(1), range, rank: r, role: Some(role) });
                }
            }
            continue;
        }
        if !audio {
            if framed {
                let (k, insert) = stack.place(Role::Popup, false, range, "Backdrop");
                placements[i]["backdrop_track"] = json!(k + 1);
                placements[i]["insert_backdrop"] = json!(insert);
            }
            let (k, insert) = stack.place(role, over, range, screen_layout::graphic_track_name(role));
            placements[i]["track"] = json!(k + 1);
            placements[i]["insert"] = json!(insert);
            continue;
        }
        let planned = |t: usize| {
            placements.iter().any(|p| {
                p["track"].as_u64() == Some(t as u64)
                    && p["start"].as_i64().unwrap_or(0) < b
                    && a < p["start"].as_i64().unwrap_or(0) + p["duration"].as_i64().unwrap_or(0)
            })
        };
        let t = (1..=99).find(|&t| !planned(t) && !used(q, t)).ok_or("No free track left")?;
        placements[i]["track"] = json!(t);
    }
    for p in &mut placements {
        let t = p["track"].as_u64().unwrap_or(1);
        p["track"] = json!(format!("{}{t}", if audio { "A" } else { "V" }));
        if let Some(b) = p["backdrop_track"].as_u64() {
            p["backdrop_track"] = json!(format!("V{b}"));
        }
    }
    let mut proposal = json!({"kind":kind_of(audio),"binding":binding,"placements":placements});
    if audio {
        let on = settings["duck_under_speech"].as_bool().unwrap_or(false);
        proposal["duck_under_speech"] = json!(on);
        proposal["duck_db"] = json!(settings["duck_amount_db"].as_f64().filter(|v| v.is_finite()).unwrap_or(15.0).clamp(1.0, 40.0));
    }
    // Preview on a scratch copy: the same commands apply will run; nothing reaches the editor.
    let mut work = crate::podcast_assistant::snapshot(s);
    apply(&mut work, &proposal).map_err(|e| format!("The placements cannot be applied: {e}"))?;
    let fresh = placements.iter().filter(|p| p["already"] != true).count();
    let what = if audio { "audio clip" } else { "media clip" };
    let lines: Vec<String> = placements
        .iter()
        .map(|p| {
            format!(
                "{} on {} at {:.2}-{:.2} s",
                p["name"].as_str().unwrap_or(""),
                p["track"].as_str().unwrap_or(""),
                p["start_seconds"].as_f64().unwrap_or(0.0),
                p["end_seconds"].as_f64().unwrap_or(0.0)
            )
        })
        .collect();
    let duck = if proposal["duck_under_speech"] == true {
        format!(", music ducked {:.0} dB under speech", proposal["duck_db"].as_f64().unwrap_or(15.0))
    } else {
        String::new()
    };
    proposal["summary"] = json!(format!(
        "Place {fresh} {what}(s){}{duck}",
        if fresh < placements.len() { format!(", {} already placed", placements.len() - fresh) } else { String::new() }
    ));
    proposal["before"] = json!("Not on the timeline");
    proposal["after"] = json!(lines.join("; "));
    Ok(proposal)
}

/// One audited action: it must be on this tool's list and an audited project edit.
fn run(work: &mut Session, emits: &[&str], id: &str, params: Value) -> crate::Result<Value> {
    if !emits.contains(&id) || !crate::podcast_assistant::project_edit(id) {
        return Err(bad("place", format!("`{id}` is not an allowed editor action")));
    }
    crate::assistant_parameters::validate_proposal(id, &params)?;
    work.execute(id, params)
}

/// `native.apply` arm for `media-place` / `audio-place`, in the candidate session (one Undo when published).
pub fn apply(work: &mut Session, proposal: &Value) -> crate::Result<Value> {
    let audio = proposal["kind"] == "audio-place";
    let emits = if audio { AUDIO_EMITS } else { MEDIA_EMITS };
    let list = proposal["placements"].as_array().filter(|l| !l.is_empty() && l.len() <= MAX_ITEMS).ok_or_else(|| bad("place", "no placements"))?;
    let mut placed = Vec::new();
    let mut music = Vec::new();
    let mut already = 0;
    for p in list {
        let (item, start, duration) = (p["item"].as_u64(), p["start"].as_i64(), p["duration"].as_i64());
        let (Some(item), Some(start), Some(duration), Some(track)) = (item, start, duration, p["track"].as_str()) else {
            return Err(bad("place", "malformed placement"));
        };
        let q = work.active_sequence().ok_or(crate::EngineError::NoSequence)?;
        if let Some((_, clip)) = existing(q, audio, item, start, duration) {
            already += 1;
            if p["role"] == "music" {
                music.push(clip.0);
            }
            continue;
        }
        // A track the stacking order asked for, inserted where it said (the ones above move up).
        let insert = |work: &mut Session, key: &str, track: &str, name: &str| -> crate::Result<()> {
            match track_number(track, false).filter(|_| p[key] == true) {
                Some(t) => run(work, emits, "sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":screen_layout::insert_at(t - 1),"name":name}))
                    .map(|_| ()),
                None => Ok(()),
            }
        };
        let mut place = json!({"item":item,"time":start,"duration":duration,"addTracks":true});
        // A new track is named for its role; an existing one keeps its name.
        if audio {
            place["audioTrack"] = json!(track);
            place["video"] = json!(false);
            place["trackName"] = json!(if p["role"] == "sfx" { "SFX" } else { "Music" });
        } else {
            place["track"] = json!(track);
            place["audio"] = json!(false);
            place["trackName"] = json!(screen_layout::graphic_track_name(p["screen_role"].as_str().and_then(Role::parse).unwrap_or(Role::Visual)));
            if p["fit"] == "framed" {
                let under = p["backdrop_track"].as_str().ok_or_else(|| bad("place", "a framed image has no backdrop track"))?;
                insert(work, "insert_backdrop", under, "Backdrop")?;
                let matte =
                    run(work, emits, "file.newColorMatte", json!({"color":p["backdrop_color"],"seconds":Tick(duration).seconds() + 1.0,"name":"Backdrop"}))?;
                let matte = matte["item"].as_u64().ok_or_else(|| bad("place", "no backdrop"))?;
                let backdrop = run(
                    work,
                    emits,
                    "timeline.place",
                    json!({"item":matte,"track":under,"time":start,"sourceIn":0,"duration":duration,"audio":false,"addTracks":true,"trackName":"Backdrop"}),
                )?;
                if let Some(c) = backdrop["clips"][0].as_u64() {
                    tag(work, c, p)?;
                }
            }
            insert(work, "insert", track, place["trackName"].as_str().unwrap_or("Graphics"))?;
        }
        let ids: Vec<u64> = run(work, emits, "timeline.place", place)?["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
        let first = *ids.first().ok_or_else(|| bad("place", "nothing was placed"))?;
        if audio {
            place_audio(work, emits, p, &ids)?;
            if p["role"] == "music" {
                music.extend(&ids);
            }
        } else {
            place_media(work, emits, p, first, item)?;
            tag(work, first, p)?;
        }
        placed.extend(ids);
    }
    if audio && proposal["duck_under_speech"] == true && !music.is_empty() {
        let reduce = -proposal["duck_db"].as_f64().unwrap_or(15.0).clamp(1.0, 40.0);
        // Ducked against dialogue clips and clips with no audio type (most recorded speech): never other music or sfx.
        run(work, emits, "soundCleanup.set", json!({"clips":music,"values":{"ducking.enabled":true,"ducking.reduceDb":reduce,"ducking.againstUntyped":true}}))?;
        run(work, emits, "soundCleanup.generateDucking", json!({"clips":music}))?;
    }
    Ok(json!({"sequence":proposal["binding"]["sequence"],"placed":list.len() - already,"already":already,"clips":placed}))
}

/// A picture's screen role: framed = popup; a corner logo = furniture when it stays for the episode, else popup;
/// anything else covers the frame = visual. Second: furniture that stays over visuals (the item's setting).
fn media_role(p: &Value, episode: Tick) -> (Role, bool) {
    let role = if p["fit"] == "framed" {
        Role::Popup
    } else if p["position"].as_str().is_some_and(|c| c != "center") {
        if screen_layout::episode_long(Tick(p["duration"].as_i64().unwrap_or(0)), episode) { Role::Furniture } else { Role::Popup }
    } else {
        Role::Visual
    };
    (role, role == Role::Furniture && p["stays_over_visuals"] == true)
}

/// Record a placed picture's role on its clip: a clip marker (`screen_layout::role_marker`), visible on the timeline.
fn tag(work: &mut Session, clip: u64, p: &Value) -> crate::Result<()> {
    let role = p["screen_role"].as_str().and_then(Role::parse).unwrap_or(Role::Visual);
    let (name, comment) = screen_layout::role_marker(role, p["stays_over_visuals"] == true);
    work.edit_sequence("Screen role", |q, ctx, _| {
        let id = assembly_project::MarkerId(ctx.alloc());
        let (_, it) = q.find_item_mut(ClipId(clip)).ok_or(crate::EngineError::NoSequence)?;
        let start = it.source_in;
        it.markers.push(assembly_project::Marker {
            id,
            start,
            duration: Tick::ZERO,
            name,
            comment,
            kind: assembly_project::MarkerKind::Comment,
            color: assembly_project::Label::Violet,
        });
        it.markers.sort_by_key(|m| m.start);
        Ok(())
    })
}

fn place_audio(work: &mut Session, emits: &[&str], p: &Value, ids: &[u64]) -> crate::Result<()> {
    run(work, emits, "soundCleanup.setType", json!({"clips":ids,"type":p["role"]}))?;
    let db = p["volume_db"].as_f64().unwrap_or(0.0);
    if db != 0.0 {
        run(work, emits, "clip.audioGain", json!({"clips":ids,"mode":"set","db":db}))?;
    }
    let rate = work.sequence_rate();
    for (key, edge) in [("fade_in", "in"), ("fade_out", "out")] {
        let frames = (p[key].as_f64().unwrap_or(0.0) * rate.as_f64()).round() as i64;
        if frames > 0 {
            for c in ids {
                run(work, emits, "sequence.applyAudioTransition", json!({"clip":c,"edge":edge,"frames":frames,"single":true}))?;
            }
        }
    }
    Ok(())
}

fn place_media(work: &mut Session, emits: &[&str], p: &Value, clip: u64, item: u64) -> crate::Result<()> {
    let fill = p["fit"] != "fit" && p["fit"] != "framed";
    let fitted = run(work, emits, if fill { "clip.fillFrame" } else { "clip.fitToFrame" }, json!({"clips":[clip]}))?;
    let q = work.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let (fw, fh) = (q.settings.width as f64, q.settings.height as f64);
    let mut scale = fitted["clips"][0]["scale"].as_f64().unwrap_or(100.0);
    let mut at = (fw / 2.0, fh / 2.0);
    let corner = p["position"].as_str().unwrap_or("center");
    if corner != "center" {
        // A logo: `size` percent of the frame width, tucked into the corner.
        let (sw, sh) = assembly_render::source_size(&work.project, ItemId(item)).map_or((fw, fh), |(w, h)| (w.max(1) as f64, h.max(1) as f64));
        let k = p["size"].as_f64().unwrap_or(15.0) / 100.0 * fw / sw;
        scale = k * 100.0;
        let (w, h, m) = (sw * k, sh * k, MARGIN * fh);
        at.0 = if corner.ends_with("left") { m + w / 2.0 } else { fw - m - w / 2.0 };
        at.1 = if corner.starts_with("top") { m + h / 2.0 } else { fh - m - h / 2.0 };
        run(work, emits, "effects.setParam", json!({"clip":clip,"effect":"motion","param":"scale","value":scale}))?;
        run(work, emits, "effects.setParam", json!({"clip":clip,"effect":"motion","param":"position","value":[at.0, at.1]}))?;
    }
    if p["fit"] == "framed" {
        let (sw, sh) = assembly_render::source_size(&work.project, ItemId(item)).map_or((fw, fh), |(w, h)| (w.max(1) as f64, h.max(1) as f64));
        let m = FRAMED_MARGIN * fw;
        let k = ((fw - 2.0 * m) / sw).min((fh - 2.0 * m) / sh).max(1e-6);
        scale = k * 100.0;
        run(work, emits, "effects.setParam", json!({"clip":clip,"effect":"motion","param":"scale","value":scale}))?;
        // An opacity mask (clip pixels) rounds the corners; it scales and moves with the image.
        run(work, emits, "masks.add", json!({"clip":clip,"effect":"opacity","shape":"bezier","path":rounded_rect(sw, sh, FRAMED_RADIUS * fw / k)}))?;
    }
    let q = work.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let it = q.find_item(ClipId(clip)).ok_or_else(|| bad("place", "the placed clip is missing"))?.1;
    let (m0, m1) = (it.source_time_at(it.start), it.source_time_at(it.end() - q.settings.frame_rate.frame_duration()));
    let fps = q.settings.frame_rate.as_f64();
    let key = |param: &str, mt: Tick, value: Value| json!({"clip":clip,"effect":"motion","param":param,"mediaTime":mt.0,"value":value});
    let keys = match p["motion"].as_str().unwrap_or("none") {
        "slow_zoom_in" => vec![key("scale", m0, json!(scale)), key("scale", m1, json!(scale * ZOOM))],
        "slow_zoom_out" => vec![key("scale", m0, json!(scale * ZOOM)), key("scale", m1, json!(scale))],
        pan @ ("pan_left" | "pan_right") => {
            let d = if pan == "pan_left" { -PAN * fw } else { PAN * fw };
            run(work, emits, "effects.setParam", json!({"clip":clip,"effect":"motion","param":"scale","value":scale * ZOOM}))?;
            vec![key("position", m0, json!([at.0 - d, at.1])), key("position", m1, json!([at.0 + d, at.1]))]
        }
        "portrait" => {
            let src = assembly_render::source_size(&work.project, ItemId(item)).map_or((fw, fh), |(w, h)| (w.max(1) as f64, h.max(1) as f64));
            let (a, b) = portrait_push(p, scale, at, src);
            let card = [at.0 - src.0 * scale / 200.0, at.1 - src.1 * scale / 200.0, src.0 * scale / 100.0, src.1 * scale / 100.0];
            portrait_label(work, emits, p, card, [fw, fh], fps)?;
            vec![key("scale", m0, json!(scale)), key("scale", m1, json!(scale * ZOOM)), key("position", m0, json!(a)), key("position", m1, json!(b))]
        }
        _ => vec![],
    };
    for k in keys {
        let mut add = k.clone();
        add.as_object_mut().map(|o| o.remove("value"));
        run(work, emits, "effects.addKeyframe", add)?;
        run(work, emits, "effects.setKeyframe", k)?;
    }
    let opacity = p["opacity"].as_f64().unwrap_or(100.0);
    if opacity < 100.0 {
        run(work, emits, "effects.setParam", json!({"clip":clip,"effect":"opacity","param":"opacity","value":opacity}))?;
    }
    Ok(())
}

/// `motion: portrait`: the picture is framed (its own proportions on the dark backdrop, rounded corners) and keeps the
/// item's optional `face` box (`[x, y, w, h]`, 0..1 of the image) and name `label` (text from the workflow's data,
/// at most 80 characters), drawn in the show kit's body font.
fn portrait(s: &Session, it: &Value, p: &mut Value) -> Result<()> {
    if p["motion"] != "portrait" {
        return Ok(());
    }
    if !it["fit"].is_null() && it["fit"] != "framed" {
        return Err("a portrait is framed; leave Fit empty or set it to framed".into());
    }
    p["fit"] = json!("framed");
    let kit = super::show_library::style_kit(s).unwrap_or_default();
    let [r, g, b] = super::graphic_steps::byte(super::graphic_steps::kit_dark(&kit));
    p["backdrop_color"] = json!(format!("#{r:02X}{g:02X}{b:02X}"));
    if !it["face"].is_null() {
        let f: Vec<f64> = it["face"].as_array().into_iter().flatten().filter_map(Value::as_f64).filter(|v| (0.0..=1.0).contains(v)).collect();
        if f.len() != 4 || it["face"].as_array().is_none_or(|a| a.len() != 4) {
            return Err("face is [x, y, w, h], each 0 to 1 of the image".into());
        }
        p["face"] = json!(f);
    }
    if let Some(label) = it["label"].as_str().map(str::trim).filter(|l| !l.is_empty()) {
        if label.chars().count() > 80 || label.contains('\n') {
            return Err("label is one line of at most 80 characters".into());
        }
        p["label"] = json!(label);
        p["label_font"] = json!(kit["fonts"]["body"].as_str().unwrap_or("DM Sans"));
    }
    Ok(())
}

/// The portrait's push: keys from (`scale`, the frame centre) to `ZOOM` times larger about the face (or
/// [`PORTRAIT_POINT`]), so the face holds its place while the picture grows around it.
fn portrait_push(p: &Value, scale: f64, at: (f64, f64), src: (f64, f64)) -> ([f64; 2], [f64; 2]) {
    let k = scale / 100.0;
    let f = &p["face"];
    let point = match (f[0].as_f64(), f[1].as_f64(), f[2].as_f64(), f[3].as_f64()) {
        (Some(x), Some(y), Some(w), Some(h)) => [x + w / 2.0, y + h / 2.0],
        _ => PORTRAIT_POINT,
    };
    let face = [at.0 + (point[0] - 0.5) * src.0 * k, at.1 + (point[1] - 0.5) * src.1 * k];
    ([at.0, at.1], [face[0] + (at.0 - face[0]) * ZOOM, face[1] + (at.1 - face[1]) * ZOOM])
}

/// The portrait's name label: a graphic (popup) over the bottom of the framed picture for its whole time, white text
/// in the kit's body font on a plate of the backdrop color, fading in and out.
fn portrait_label(work: &mut Session, emits: &[&str], p: &Value, card: [f64; 4], frame: [f64; 2], fps: f64) -> crate::Result<()> {
    let Some(text) = p["label"].as_str() else { return Ok(()) };
    let seconds = Tick(p["duration"].as_i64().unwrap_or(0)).seconds();
    let size = (frame[1] * 0.032).round();
    let (pad, w) = (size * 0.5, super::graphic_helpers::text_width(text, size));
    let (pw, ph) = ((w + 2.0 * pad).min(card[2]), size * 1.2 + pad);
    let cy = card[1] + card[3] - pad - ph / 2.0;
    let dark = p["backdrop_color"].as_str().and_then(super::graphic_helpers::rgba).unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let fade = (seconds / 4.0).min(0.4);
    let keys = json!([{"path":"transform/opacity","time":0.0,"value":0},{"path":"transform/opacity","time":fade,"value":100},
        {"path":"transform/opacity","time":seconds - fade,"value":100},{"path":"transform/opacity","time":seconds,"value":0}]);
    let scene = json!({"version":1,"width":frame[0] as u32,"height":frame[1] as u32,"fps":fps,"duration":seconds,
        "source":{"role":"popup","span":"moment","cover":"box"},"layers":[
        {"key":"portrait/plate","name":"Name plate","kind":"rect","rect":[pw, ph],"radius":ph * 0.2,"position":[card[0] + card[2] / 2.0, cy],
         "fill":[dark[0], dark[1], dark[2], 0.8],"keys":keys},
        {"key":"portrait/name","name":"Name","kind":"text","text":text,"font":p["label_font"],"style":"SemiBold","size":size,
         "position":[card[0] + (card[2] - w) / 2.0, cy + size * 0.35],"fill":[1.0, 1.0, 1.0, 1.0],"keys":keys}]});
    run(work, emits, "podcast.graphic.importScene", json!({"scene":scene,"name":format!("{text} (name)"),"time":p["start"]}))?;
    Ok(())
}

/// A `w` x `h` rectangle with corners of radius `r` as a mask path (eight vertices, the arcs as cubic Beziers).
fn rounded_rect(w: f64, h: f64, r: f64) -> Value {
    let r = r.clamp(0.0, w.min(h) / 2.0);
    let k = r * assembly_project::mask::KAPPA;
    let v = |x: f64, y: f64, i: [f64; 2], o: [f64; 2]| json!({"p":[x, y],"in":i,"out":o});
    json!([
        v(r, 0.0, [-k, 0.0], [0.0, 0.0]),
        v(w - r, 0.0, [0.0, 0.0], [k, 0.0]),
        v(w, r, [0.0, -k], [0.0, 0.0]),
        v(w, h - r, [0.0, 0.0], [0.0, k]),
        v(w - r, h, [k, 0.0], [0.0, 0.0]),
        v(r, h, [0.0, 0.0], [-k, 0.0]),
        v(0.0, h - r, [0.0, k], [0.0, 0.0]),
        v(0.0, r, [0.0, 0.0], [0.0, -k]),
    ])
}
