//! Caption word commands (spec 097 item 3): fix one word, mark key words. Short JSON in, short
//! JSON out. Word edits change the caption only; the transcript is not touched.

use serde_json::{Value, json};

use assembly_edit as edit;
use assembly_project::{Caption, ClipId};
use assembly_time::TICKS_PER_SECOND;

use crate::commands::{CommandSpec, bad, bool_p, has_seq};
use crate::{Result, Session};

/// Most key-word entries one `captions.setKeyWords` call takes.
const MAX_KEYS: usize = 10_000;

/// `words` (`[text, start, end]`, seconds from the caption start to the millisecond, with a
/// trailing `1` for a key word) and `untimed` added to a `captions.list` caption.
pub(crate) fn add_words_json(v: &mut Value, c: &Caption) {
    let sec = |t: assembly_time::Tick| (t.0 as f64 / TICKS_PER_SECOND as f64 * 1000.0).round() / 1000.0;
    let words: Vec<Value> =
        c.words.iter().map(|w| if w.key { json!([w.text, sec(w.start), sec(w.end), 1]) } else { json!([w.text, sec(w.start), sec(w.end)]) }).collect();
    v["words"] = Value::Array(words);
    if c.untimed {
        v["untimed"] = json!(true);
    }
}

fn caption_text(s: &Session, id: ClipId) -> Value {
    s.active_sequence().and_then(|q| q.find_caption(id)).map_or(Value::Null, |(_, c)| json!(c.text))
}

fn set_word(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.setWord";
    let id = crate::captions::caption_ids(s, p).first().copied().ok_or_else(|| bad(CMD, "no caption (pass `caption` or select one)"))?;
    let index = p.get("word").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "need `word`, a word index from 0"))?;
    let index = usize::try_from(index).map_err(|_| bad(CMD, "`word` out of range"))?;
    let text = match p.get("text") {
        None => None,
        Some(v) => Some(v.as_str().ok_or_else(|| bad(CMD, "`text` must be a string"))?.to_string()),
    };
    let key = bool_p(p, "key");
    if text.is_none() && key.is_none() {
        return Err(bad(CMD, "need `text` or `key`"));
    }
    if text.as_ref().is_some_and(|t| t.len() > 1000) {
        return Err(bad(CMD, "`text` is too long"));
    }
    s.edit_sequence("Edit Caption Word", |q, _, _| Ok(edit::captions::set_word(q, id, index, text.as_deref(), key)?))?;
    Ok(json!({"text": caption_text(s, id)}))
}

/// The `(caption, word indexes)` pairs of a `captions.setKeyWords` call.
fn key_entries(s: &Session, p: &Value) -> Result<Vec<(ClipId, Vec<usize>)>> {
    const CMD: &str = "captions.setKeyWords";
    let idx = |v: &Value| -> Result<Vec<usize>> {
        let a = v.as_array().ok_or_else(|| bad(CMD, "word lists are arrays of indexes"))?;
        if a.len() > MAX_KEYS {
            return Err(bad(CMD, "too many words"));
        }
        a.iter().map(|x| x.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(CMD, "word indexes are whole numbers from 0"))).collect()
    };
    if let Some(map) = p.get("keys") {
        let map = map.as_object().ok_or_else(|| bad(CMD, "`keys` is {\"<caption id>\": [word indexes]}"))?;
        if map.len() > MAX_KEYS {
            return Err(bad(CMD, "too many captions"));
        }
        return map.iter().map(|(k, v)| Ok((ClipId(k.parse().map_err(|_| bad(CMD, format!("`{k}` is not a caption id")))?), idx(v)?))).collect();
    }
    let words = p.get("words").ok_or_else(|| bad(CMD, "need `words` (with `caption`) or `keys`"))?;
    let id = crate::captions::caption_ids(s, p).first().copied().ok_or_else(|| bad(CMD, "no caption (pass `caption` or select one)"))?;
    Ok(vec![(id, idx(words)?)])
}

fn set_key_words(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("auto").and_then(Value::as_bool) == Some(true) {
        let tid = crate::captions::track_param(s, p).ok_or_else(|| bad("captions.setKeyWords", "no such caption track"))?;
        let keys = s.edit_sequence("Set Key Words", |q, _, _| {
            let t = q.caption_track_mut(tid).ok_or_else(|| assembly_edit::EditError::Other("no such caption track".into()))?;
            Ok(edit::captions::auto_key_words(t))
        })?;
        return Ok(json!({"keys": keys}));
    }
    let entries = key_entries(s, p)?;
    let n = entries.len();
    let keys = s.edit_sequence("Set Key Words", |q, _, _| {
        let mut total = 0;
        for (id, words) in &entries {
            total += edit::captions::set_key_words(q, *id, words)?;
        }
        Ok(total)
    })?;
    Ok(json!({"captions": n, "keys": keys}))
}

fn has_captions(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.active_sequence().is_some_and(|q| q.caption_tracks.iter().any(|t| !t.captions.is_empty())) { Ok(()) } else { Err("there are no captions".into()) }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "captions.setWord",
            label: "Edit Caption Word",
            menu: &[],
            shortcut: None,
            params: r#"{"caption":id?,"word":index,"text":str? (several words share its time; "" removes it),"key":bool?}"#,
            enabled: has_captions,
            run: set_word,
            journal: true,
        },
        CommandSpec {
            id: "captions.setKeyWords",
            label: "Set Key Words",
            menu: &[],
            shortcut: None,
            params: r#"{"caption":id?,"words":[index]} | {"keys":{"<caption id>":[index]}} (exactly these are key words; [] clears) | {"auto":true,"track":id|"C1"?} (one key word per caption, picked automatically)"#,
            enabled: has_captions,
            run: set_key_words,
            journal: true,
        },
    ]
}

#[cfg(test)]
#[path = "caption_words_tests.rs"]
mod tests;
