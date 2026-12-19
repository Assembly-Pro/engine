//! Caption look commands (spec 097 item 4): change a track's look with a partial recipe, list the
//! bundled presets, apply one. Short JSON in, short JSON out. The look format is
//! `assembly_project::caption_look` (exact fields: `docs/captions-lanes/look.md`).

use serde_json::{Value, json};

use assembly_captions::presets;
use assembly_project::{CaptionStyle, TrackId, caption_look::look_json, merge_look};

use crate::commands::{CommandSpec, bad, has_seq, str_p};
use crate::{EngineError, Result, Session};

fn has_caption_track(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.active_sequence().is_some_and(|q| !q.caption_tracks.is_empty()) { Ok(()) } else { Err("the sequence has no caption track".into()) }
}

/// The caption track of `p` that may change look (styled captions keep their baked visuals).
fn look_track(s: &Session, p: &Value, cmd: &str) -> Result<TrackId> {
    let tid = crate::captions::track_param(s, p).ok_or_else(|| bad(cmd, "no such caption track"))?;
    if s.active_sequence().and_then(|q| q.caption_track(tid)).is_some_and(|t| t.captions.iter().any(|c| !c.media.is_empty())) {
        return Err(bad(cmd, "regenerate styled captions in Captions/Picture to change their look"));
    }
    Ok(tid)
}

/// Change the look of track `tid` (and, for a timeline's copy of its nested shorts' captions, of each short's
/// own track: the copy is made again). `f` gets each target's current look. Returns the key words picked.
fn set_track_looks(s: &mut Session, tid: TrackId, label: &str, f: impl Fn(&CaptionStyle) -> std::result::Result<CaptionStyle, String>) -> Result<usize> {
    let (keys, _) = crate::caption_edits::edit_targets(s, tid, label, |t, _| {
        t.style = f(&t.style)?;
        // a look that styles key words gets them picked when the track has none (as transcript.createCaptions does)
        if !t.style.key.is_empty() && !t.captions.iter().any(|c| c.words.iter().any(|w| w.key)) {
            return Ok(assembly_edit::captions::auto_key_words(t));
        }
        Ok(0usize)
    })?;
    Ok(keys)
}

fn set_look(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.setLook";
    let tid = look_track(s, p, CMD)?;
    let mut partial = p.clone();
    if let Some(o) = partial.as_object_mut() {
        o.remove("track");
    }
    let hand = p.get("preset").is_none();
    set_track_looks(s, tid, "Caption Look", |cur| {
        let mut look = merge_look(cur, &partial)?;
        // a hand-tuned look is no longer the preset as shipped (the name stays as where it came from)
        if !look.preset.is_empty() && !look.preset.ends_with('*') && hand {
            look.preset.push('*');
        }
        Ok(look)
    })
    .map_err(|e| match e {
        EngineError::Other(m) => bad(CMD, m),
        e => e,
    })?;
    Ok(Value::Null)
}

fn list_presets(_: &mut Session, p: &Value) -> Result<Value> {
    let tag = str_p(p, "tag");
    let rows: Vec<Value> = presets::presets()
        .iter()
        .filter(|x| tag.is_none_or(|t| x.tags.iter().any(|g| g == t)))
        .map(|x| json!([x.id, x.name, x.tags, x.variants.iter().map(|(n, _)| n).collect::<Vec<_>>()]))
        .collect();
    Ok(json!({"fields": ["id", "name", "tags", "variants"], "presets": rows}))
}

fn apply_preset(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.applyPreset";
    let tid = look_track(s, p, CMD)?;
    let spec = str_p(p, "preset").ok_or_else(|| bad(CMD, "need `preset` (see captions.presets)"))?;
    let look = presets::look(spec, str_p(p, "variant")).map_err(|e| bad(CMD, e))?;
    let name = look.preset.clone();
    let keys = set_track_looks(s, tid, "Apply Caption Preset", |old| {
        // the sequence's reserved edges and platform are not part of a preset
        let mut look = look.clone();
        look.reserve = old.reserve;
        look.platform = look.platform.or(old.platform);
        Ok(look)
    })?;
    let mut r = json!({"preset": name});
    if keys > 0 {
        r["keys"] = json!(keys);
    }
    Ok(r)
}

/// A track's look as compact JSON (non-default fields only, colours as `#hex`), for `captions.list`;
/// None when the look only uses the older `captions.setStyle` fields (already listed as `style`).
pub(crate) fn track_look_json(style: &CaptionStyle) -> Option<Value> {
    const OLDER: [&str; 17] = [
        "font",
        "size",
        "color",
        "background",
        "background_color",
        "align",
        "anchor",
        "margin",
        "line_spacing",
        "outline",
        "outline_color",
        "shadow",
        "shadow_color",
        "reserve",
        "y",
        "uppercase",
        "highlight",
    ];
    let v = look_json(style);
    v.as_object().is_some_and(|o| o.keys().any(|k| !OLDER.contains(&k.as_str()))).then_some(v)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "captions.setLook",
            label: "Caption Look",
            menu: &[],
            shortcut: None,
            params: r##"{"track":id|"C1"?,"reset":bool?, ...look fields (partial, deep-merged; null resets one; "#rrggbb[aa]" colours), e.g. {"active":{"color":"#ffd400","scale":1.1},"upcoming":{"opacity":0.5}}}"##,
            enabled: has_caption_track,
            run: set_look,
            journal: true,
        },
        CommandSpec {
            id: "captions.presets",
            label: "Caption Presets",
            menu: &[],
            shortcut: None,
            params: r#"{"tag":str? (tone or niche: "bold", "calm", "podcast"...)} -> {"fields":["id","name","tags","variants"],"presets":[[...]]}"#,
            enabled: |_| Ok(()),
            run: list_presets,
            journal: false,
        },
        CommandSpec {
            id: "captions.applyPreset",
            label: "Apply Caption Preset",
            menu: &[],
            shortcut: None,
            params: r#"{"track":id|"C1"?,"preset":"id"|"id:variant","variant":str?}"#,
            enabled: has_caption_track,
            run: apply_preset,
            journal: true,
        },
    ]
}

#[cfg(test)]
#[path = "caption_look_tests.rs"]
mod tests;
