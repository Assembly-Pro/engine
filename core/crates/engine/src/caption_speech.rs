//! Caption speaker colours and swear-word censoring commands (spec 097 items 20, 21). Short JSON in,
//! short JSON out; one undo step each, none when nothing changes. Display only: the transcript and
//! the audio are never touched (the audio beeper is the podcast censor edit in `podcast_decisions`).

use serde_json::{Value, json};

use assembly_edit::caption_speech::{self as speech, CensorList, CensorMode};
use assembly_project::CaptionTrack;

use crate::commands::{CommandSpec, bad, bool_p, has_seq, str_p};
use crate::{EngineError, Result, Session};

/// Most entries in a `palette` or a custom `words` list.
const MAX_LIST: usize = 500;

/// Run `f` on a copy of the caption track named by `track` (else the first) and, if it changed
/// anything, store it as one undo step labelled `label`.
fn on_track<R>(s: &mut Session, p: &Value, cmd: &str, label: &str, f: impl FnOnce(&mut CaptionTrack) -> R) -> Result<R> {
    let tid = crate::captions::track_param(s, p).ok_or_else(|| bad(cmd, "no such caption track"))?;
    let mut t = s.active_sequence().and_then(|q| q.caption_track(tid)).cloned().ok_or_else(|| bad(cmd, "no such caption track"))?;
    if t.locked {
        return Err(bad(cmd, "the caption track is locked"));
    }
    let before = t.clone();
    let r = f(&mut t);
    if t != before {
        s.edit_sequence(label, |q, _, _| {
            let slot = q.caption_track_mut(tid).ok_or_else(|| EngineError::Other("no such caption track".into()))?;
            *slot = t;
            Ok(())
        })?;
    }
    Ok(r)
}

/// The `palette` param: `["#rrggbb", ...]`.
fn palette_p(p: &Value, cmd: &str) -> Result<Option<Vec<[u8; 4]>>> {
    let Some(v) = p.get("palette").filter(|v| !v.is_null()) else { return Ok(None) };
    let a = v.as_array().filter(|a| !a.is_empty() && a.len() <= MAX_LIST).ok_or_else(|| bad(cmd, "`palette` is a list of colours like \"#ffd400\""))?;
    a.iter().map(|c| crate::captions::parse_color(c).ok_or_else(|| bad(cmd, format!("bad colour {c}")))).collect::<Result<Vec<_>>>().map(Some)
}

fn color_speakers(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.colorSpeakers";
    if bool_p(p, "off").unwrap_or(false) {
        let n = on_track(s, p, CMD, "Remove Speaker Colors", speech::uncolor_speakers)?;
        return Ok(json!({"captions": n}));
    }
    let palette = palette_p(p, CMD)?;
    let (n, k) = on_track(s, p, CMD, "Color Speakers", |t| speech::color_speakers(t, palette.as_deref()))?;
    Ok(json!({"captions": n, "speakers": k}))
}

/// The default censor list extended by the `words` param.
fn censor_list(p: &Value, cmd: &str) -> Result<CensorList> {
    let mut l = CensorList::default_words();
    if let Some(v) = p.get("words").filter(|v| !v.is_null()) {
        let a = v.as_array().filter(|a| a.len() <= MAX_LIST).ok_or_else(|| bad(cmd, "`words` is a list of words (`word`, `*word*`, `!word`)"))?;
        for w in a {
            l.add(w.as_str().ok_or_else(|| bad(cmd, "`words` entries are strings"))?).map_err(|e| bad(cmd, e))?;
        }
    }
    Ok(l)
}

fn censor(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.censor";
    if bool_p(p, "off").unwrap_or(false) {
        let (c, w) = on_track(s, p, CMD, "Uncensor Captions", speech::uncensor_track)?;
        return Ok(json!({"captions": c, "words": w}));
    }
    let mode = match str_p(p, "mode") {
        None => CensorMode::default(),
        Some(m) => CensorMode::from_name(m).ok_or_else(|| bad(CMD, "`mode` is stars, first or symbol"))?,
    };
    let list = censor_list(p, CMD)?;
    let (c, w) = on_track(s, p, CMD, "Censor Captions", |t| speech::censor_track(t, &list, mode))?;
    Ok(json!({"captions": c, "words": w}))
}

fn has_captions(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.active_sequence().is_some_and(|q| q.caption_tracks.iter().any(|t| !t.captions.is_empty())) { Ok(()) } else { Err("there are no captions".into()) }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "captions.colorSpeakers",
            label: "Color Speakers",
            menu: &[],
            shortcut: None,
            params: r##"{"track":id|"C1"?,"palette":["#rrggbb"]? (default: first speaker keeps the text colour),"off":bool?} -> {"captions":n,"speakers":n}"##,
            enabled: has_captions,
            run: color_speakers,
            journal: true,
        },
        CommandSpec {
            id: "captions.censor",
            label: "Censor Swear Words",
            menu: &[],
            shortcut: None,
            params: r#"{"track":id|"C1"?,"words":[str]? (added to the default list; "*w*" inside words, "!w" never),"mode":"first"|"stars"|"symbol"?,"off":bool?} -> {"captions":n,"words":n}"#,
            enabled: has_captions,
            run: censor,
            journal: true,
        },
    ]
}

#[cfg(test)]
#[path = "caption_speech_tests.rs"]
mod tests;
