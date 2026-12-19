//! WebVTT (`.vtt`).
//!
//! ```text
//! WEBVTT
//!
//! STYLE
//! ::cue { color: yellow }
//!
//! intro
//! 00:00:01.000 --> 00:00:03.500 line:90% align:center
//! <v Ann>Hello there
//! ```
//!
//! Kept on read: cue identifiers, cue settings (verbatim), a leading `<v Speaker>` voice span (as
//! the speaker), inline markup in the text, and STYLE / REGION / NOTE blocks. A missing `WEBVTT`
//! signature is tolerated. Timestamps may omit hours.
//!
//! Word timing (karaoke): inline timestamps (`Hello <00:00:01.200>world`) become the cue's words
//! on read (each word starts at the last timestamp before it; the tags leave the text). On write
//! ([`write_with`]) a cue with real word timing gets a timestamp before every word that starts
//! after the cue does; its markup is written back as `<b>`/`<i>`/`<u>`.

use assembly_project::caption_words::word_spans;
use assembly_project::{CaptionWord, Markup, plain_text, styled_text};
use assembly_time::Tick;

use crate::srt::parse_timing_line;
use crate::{Cue, Document, Error, Result, format_clock, parse_clock};

/// Split a leading `<v Name>` / `<v.class Name>` voice span off cue text.
pub fn split_voice(text: &str) -> (Option<String>, String) {
    let t = text.trim_start();
    if let Some(rest) = t.strip_prefix("<v")
        && (rest.starts_with(' ') || rest.starts_with('.') || rest.starts_with('\t'))
        && let Some(close) = rest.find('>')
    {
        let inner = &rest[..close];
        // skip classes: `.loud.x Name`
        let name = match inner.find([' ', '\t']) {
            Some(sp) => inner[sp..].trim(),
            None => "",
        };
        let body = &rest[close + 1..];
        // a closing </v> at the very end goes too; one in the middle means several voices: keep all
        let body = match body.find("</v>") {
            Some(p) if p + 4 == body.trim_end().len() => body[..p].to_string(),
            Some(_) => return (None, text.to_string()),
            None => body.to_string(),
        };
        if body.contains("<v ") || body.contains("<v.") {
            return (None, text.to_string());
        }
        return ((!name.is_empty()).then(|| name.to_string()), body);
    }
    (None, text.to_string())
}

pub fn parse(text: &str) -> Result<Document> {
    let mut doc = Document::default();
    let mut lines = text.lines().peekable();
    // signature + header text
    let has_sig = lines.peek().is_some_and(|l| {
        let l = l.trim_start_matches('\u{feff}');
        l == "WEBVTT" || l.starts_with("WEBVTT ") || l.starts_with("WEBVTT\t")
    });
    if has_sig {
        for l in lines.by_ref() {
            if l.trim().is_empty() {
                break;
            }
        }
    }
    // blocks
    let mut block: Vec<&str> = Vec::new();
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    for l in lines {
        if l.trim().is_empty() {
            if !block.is_empty() {
                blocks.push(std::mem::take(&mut block));
            }
        } else {
            block.push(l);
        }
    }
    if !block.is_empty() {
        blocks.push(block);
    }
    let mut seen_cue = false;
    for b in blocks {
        let first = b[0].trim();
        if !first.contains("-->") && (first == "NOTE" || first.starts_with("NOTE ") || first.starts_with("NOTE\t")) {
            doc.blocks.push(b.join("\n"));
            continue;
        }
        if !seen_cue && !first.contains("-->") && (first == "STYLE" || first == "REGION") {
            doc.blocks.push(b.join("\n"));
            continue;
        }
        let (id, timing_idx) = if b[0].contains("-->") { (None, 0) } else { (Some(b[0].trim().to_string()), 1) };
        let Some(timing) = b.get(timing_idx) else {
            doc.warnings.push(format!("ignored block \"{first}\""));
            continue;
        };
        let Some((start, end, settings)) = parse_timing_line(timing) else {
            doc.warnings.push(format!("bad timing line \"{}\"", timing.trim()));
            continue;
        };
        seen_cue = true;
        if end <= start {
            doc.warnings.push(format!("cue at {} has end before start; skipped", format_clock(start, '.')));
            continue;
        }
        let raw = b[timing_idx + 1..].iter().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n");
        let (speaker, text) = split_voice(&raw);
        let (text, words) = split_timestamps(&text, start, end);
        doc.cues.push(Cue { start, end, text, speaker, id, settings: settings.to_string(), words, untimed: false });
    }
    if !has_sig && doc.cues.is_empty() && !text.trim().is_empty() {
        return Err(Error::NotFormat("WebVTT"));
    }
    Ok(doc)
}

/// Take inline timestamps (`<00:00:01.200>`, `<01.200>`) out of cue text: the text without them
/// and the words they time (absolute; each word starts at the last timestamp before its first
/// letter, the cue start before any, and ends where the next word starts). No timestamps: the
/// text unchanged and no words.
pub fn split_timestamps(text: &str, start: Tick, end: Tick) -> (String, Vec<CaptionWord>) {
    // segments of text between timestamps, each with its start time
    let mut segs: Vec<(String, Tick)> = vec![(String::new(), start)];
    let mut rest = text;
    let mut any = false;
    while let Some(i) = rest.find('<') {
        let tag = rest[i + 1..].find('>').map(|j| &rest[i + 1..i + 1 + j]);
        let time = tag.filter(|t| t.starts_with(|c: char| c.is_ascii_digit())).and_then(parse_clock);
        let Some(seg) = segs.last_mut() else { break };
        match (tag, time) {
            (Some(tag), Some(t)) => {
                seg.0.push_str(&rest[..i]);
                segs.push((String::new(), t.clamp(start, end)));
                rest = &rest[i + tag.len() + 2..];
                any = true;
            }
            _ => {
                seg.0.push_str(&rest[..=i]);
                rest = &rest[i + 1..];
            }
        }
    }
    if let Some(seg) = segs.last_mut() {
        seg.0.push_str(rest);
    }
    let clean: String = segs.iter().map(|s| s.0.as_str()).collect();
    if !any {
        return (text.to_string(), Vec::new());
    }
    // where each segment starts in the plain text
    let mut bounds = Vec::with_capacity(segs.len());
    let mut acc = String::new();
    let mut last = start;
    for (s, t) in &segs {
        last = (*t).max(last);
        bounds.push((plain_text(&acc).len(), last));
        acc.push_str(s);
    }
    let plain = plain_text(&clean);
    let spans = word_spans(&plain);
    let mut words: Vec<CaptionWord> = spans
        .iter()
        .map(|(r, br)| {
            let t = bounds.iter().take_while(|(at, _)| *at <= r.start).last().map_or(start, |b| b.1);
            CaptionWord { br: *br, ..CaptionWord::new(&plain[r.clone()], t, end) }
        })
        .collect();
    for k in 1..words.len() {
        let next = words[k].start;
        words[k - 1].end = next;
    }
    (clean, words)
}

/// Escape text for a cue payload.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The cue text with an inline timestamp before every word that starts after the cue does, when
/// the cue has real word timing that matches its text; None otherwise.
fn timed_text(c: &Cue) -> Option<String> {
    if c.untimed || c.words.is_empty() {
        return None;
    }
    let (plain, runs) = styled_text(&c.text);
    let spans = word_spans(&plain);
    if spans.len() != c.words.len() || spans.iter().zip(&c.words).any(|((r, _), w)| plain.get(r.clone()) != Some(w.text.as_str())) {
        return None;
    }
    let mut out = String::new();
    let mut last = c.start;
    let mut mk = Markup::default();
    let mut k = 0;
    for (i, ch) in plain.char_indices() {
        let want = runs.iter().find(|(r, _)| r.contains(&i)).map_or(Markup::default(), |r| r.1);
        // closing tags, the word's timestamp, then opening tags
        let closed = Markup { bold: mk.bold && want.bold, italic: mk.italic && want.italic, underline: mk.underline && want.underline };
        out.push_str(&markup_tags(mk, closed));
        if spans.get(k).is_some_and(|(r, _)| r.start == i) {
            let t = c.words[k].start;
            if t > last && t < c.end {
                out.push_str(&format!("<{}>", format_clock(t, '.')));
                last = t;
            }
            k += 1;
        }
        out.push_str(&markup_tags(closed, want));
        mk = want;
        out.push_str(&escape(ch.encode_utf8(&mut [0; 4])));
    }
    out.push_str(&markup_tags(mk, Markup::default()));
    Some(out)
}

/// Tags that close what `from` has and `to` drops, then open what `to` adds.
fn markup_tags(from: Markup, to: Markup) -> String {
    let mut s = String::new();
    for (on, off, tag) in [(from.underline, to.underline, "u"), (from.italic, to.italic, "i"), (from.bold, to.bold, "b")] {
        if on && !off {
            s.push_str(&format!("</{tag}>"));
        }
    }
    for (on, off, tag) in [(to.bold, from.bold, "b"), (to.italic, from.italic, "i"), (to.underline, from.underline, "u")] {
        if on && !off {
            s.push_str(&format!("<{tag}>"));
        }
    }
    s
}

/// Write WebVTT without word timing.
pub fn write(doc: &Document) -> String {
    write_with(doc, false)
}

/// Write WebVTT; with `word_timing`, cues with real word timing get inline timestamps.
pub fn write_with(doc: &Document, word_timing: bool) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for b in &doc.blocks {
        let b = b.trim_end();
        if !b.is_empty() {
            out.push_str(b);
            out.push_str("\n\n");
        }
    }
    for c in &doc.cues {
        if let Some(id) = c.id.as_deref().map(str::trim).filter(|i| !i.is_empty() && !i.contains("-->")) {
            out.push_str(id);
            out.push('\n');
        }
        out.push_str(&format!("{} --> {}", format_clock(c.start, '.'), format_clock(c.end, '.')));
        if !c.settings.trim().is_empty() {
            out.push(' ');
            out.push_str(c.settings.trim());
        }
        out.push('\n');
        let mut text = String::new();
        if let Some(s) = c.speaker.as_deref().filter(|s| !s.is_empty()) {
            text.push_str(&format!("<v {s}>"));
        }
        match word_timing.then(|| timed_text(c)).flatten() {
            Some(t) => text.push_str(&t),
            None => text.push_str(&c.text),
        }
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            out.push_str(&l.replace("-->", "--&gt;"));
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TICKS_PER_MS;

    const SAMPLE: &str = "WEBVTT - with header\nKind: captions\n\nSTYLE\n::cue { color: yellow }\n\nNOTE a comment\nspanning lines\n\nintro\n00:01.000 --> 00:00:03.500 line:90% align:start\n<v.loud Ann Smith>Hello there\nsecond line\n\n00:00:04.000 --> 00:00:05.000\n<i>plain</i> &amp; tags\n";

    #[test]
    fn parse_sample() {
        let d = parse(SAMPLE).unwrap();
        assert_eq!(d.blocks, vec!["STYLE\n::cue { color: yellow }".to_string(), "NOTE a comment\nspanning lines".to_string()]);
        assert_eq!(d.cues.len(), 2);
        let c = &d.cues[0];
        assert_eq!(c.id.as_deref(), Some("intro"));
        assert_eq!(c.start.0, 1000 * TICKS_PER_MS);
        assert_eq!(c.end.0, 3500 * TICKS_PER_MS);
        assert_eq!(c.settings, "line:90% align:start");
        assert_eq!(c.speaker.as_deref(), Some("Ann Smith"));
        assert_eq!(c.text, "Hello there\nsecond line");
        assert_eq!(d.cues[1].text, "<i>plain</i> &amp; tags");
        let w = write(&d);
        assert!(w.starts_with("WEBVTT\n\nSTYLE\n::cue { color: yellow }\n\nNOTE a comment\nspanning lines\n\nintro\n00:00:01.000 --> 00:00:03.500 line:90% align:start\n<v Ann Smith>Hello there\n"));
        assert_eq!(parse(&w).unwrap().cues, d.cues);
    }

    #[test]
    fn voices() {
        assert_eq!(split_voice("<v Bob>hi</v>"), (Some("Bob".into()), "hi".into()));
        assert_eq!(split_voice("<v Bob>hi</v> <v Ann>yo</v>"), (None, "<v Bob>hi</v> <v Ann>yo</v>".into()));
        assert_eq!(split_voice("<vx>hi"), (None, "<vx>hi".into()));
    }

    #[test]
    fn without_signature() {
        let d = parse("00:00:01.000 --> 00:00:02.000\nx\n").unwrap();
        assert_eq!(d.cues.len(), 1);
        assert!(parse("just text").is_err());
    }

    #[test]
    fn inline_timestamps_are_word_timing() {
        let d =
            parse("WEBVTT\n\n00:00:01.000 --> 00:00:03.000\n<v Ann>Hello <00:00:01.400>wor<00:00:01.600>ld\n<00:02.000><i>again</i> &amp; <b>x</b>\n").unwrap();
        let c = &d.cues[0];
        assert_eq!(c.text, "Hello world\n<i>again</i> &amp; <b>x</b>");
        assert_eq!(c.speaker.as_deref(), Some("Ann"));
        let w: Vec<(&str, i64, i64, bool)> = c.words.iter().map(|w| (w.text.as_str(), w.start.0 / TICKS_PER_MS, w.end.0 / TICKS_PER_MS, w.br)).collect();
        assert_eq!(
            w,
            vec![("Hello", 1000, 1400, false), ("world", 1400, 2000, false), ("again", 2000, 2000, true), ("&", 2000, 2000, false), ("x", 2000, 3000, false)]
        );
        // no timestamps: no words, text untouched
        let d = parse("WEBVTT\n\n00:01.000 --> 00:02.000\na <c.x>b</c> 1 < 2\n").unwrap();
        assert!(d.cues[0].words.is_empty());
        assert_eq!(d.cues[0].text, "a <c.x>b</c> 1 < 2");
        // hostile timestamps clamp into the cue, never panic
        let d = parse("WEBVTT\n\n00:01.000 --> 00:02.000\n<99:00:00.000>a <00:00:00.000>b <\n").unwrap();
        assert!(d.cues[0].words.iter().all(|w| w.start >= d.cues[0].start && w.end <= d.cues[0].end));
    }

    #[test]
    fn karaoke_round_trip() {
        let src = "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello <00:00:01.400>big <00:00:02.100><b>world</b>\nagain\n\n";
        let d = parse(src).unwrap();
        let out = write_with(&d, true);
        assert_eq!(out, src);
        assert_eq!(parse(&out).unwrap(), d);
        // plain writer and untimed cues: no timestamps
        assert_eq!(write(&d), "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello big <b>world</b>\nagain\n\n");
        let mut u = d.clone();
        u.cues[0].untimed = true;
        assert!(!write_with(&u, true).contains("<00:"));
    }
}
