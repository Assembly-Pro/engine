//! Word-level captions (spec 097 item 2).
//!
//! A [`Caption`] carries its words ([`CaptionWord`]): text, timing relative to the caption start, a
//! key-word flag and per-word look overrides. When a caption has words they are the source of
//! truth; `Caption::text` is kept in step with them for sidecar files, search and older code. The
//! k-th word is always the k-th whitespace-separated token of the caption's plain text
//! ([`crate::plain_text`]), so renderers can find a word's characters in the text.
//!
//! Captions without word timing (SRT/VTT import, typed captions) get words split from their text
//! with evenly spread times; `Caption::untimed` marks those estimated times.
//!
//! Edits keep words consistent: time edits crop words to the caption's new span ([`Caption::crop_words`]),
//! text edits re-split them ([`Caption::set_text`]). Captions with baked styled media (`Caption::media`)
//! are left without words.

use std::ops::Range;

use assembly_time::Tick;
use serde::{Deserialize, Serialize};

use crate::Caption;

/// One word of a caption.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CaptionWord {
    /// The word as shown: plain text, no markup, no whitespace.
    pub text: String,
    /// Start, relative to the caption start.
    pub start: Tick,
    /// End, relative to the caption start.
    pub end: Tick,
    /// A key word (emphasised by the caption look).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub key: bool,
    /// The word starts a new line (a `\n` before it in the caption text).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub br: bool,
    /// This word's own look over the caption's.
    #[serde(default, skip_serializing_if = "CaptionWordStyle::is_empty")]
    pub style: CaptionWordStyle,
    /// The word as spoken, when `captions.censor` masked `text` ("f***"); `captions.censor` with
    /// `off` puts it back. Cleared when the word's text is edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncensored: Option<String>,
}

pub use crate::caption_look::CaptionWordStyle;

impl CaptionWord {
    pub fn new(text: impl Into<String>, start: Tick, end: Tick) -> Self {
        Self { text: text.into(), start, end, key: false, br: false, style: CaptionWordStyle::default(), uncensored: None }
    }
}

/// Byte ranges of the words of a plain text (split on whitespace), each with whether a line
/// break comes before it (never for the first).
pub fn word_spans(plain: &str) -> Vec<(Range<usize>, bool)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut br = false;
    for (i, ch) in plain.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                out.push((s..i, br));
                br = false;
            }
            if ch == '\n' && !out.is_empty() {
                br = true;
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((s..plain.len(), br));
    }
    out
}

/// Words of `text` (markup removed) spread evenly over `duration`.
pub fn untimed_words(text: &str, duration: Tick) -> Vec<CaptionWord> {
    let plain = crate::plain_text(text);
    let spans = word_spans(&plain);
    let n = spans.len().max(1) as i128;
    let d = duration.0.max(0) as i128;
    let at = |k: usize| Tick((d * k as i128 / n) as i64);
    spans.into_iter().enumerate().map(|(k, (r, br))| CaptionWord { br, ..CaptionWord::new(plain.get(r).unwrap_or_default(), at(k), at(k + 1)) }).collect()
}

fn sub(a: Tick, b: Tick) -> Tick {
    Tick(a.0.saturating_sub(b.0))
}

impl Caption {
    /// Give a caption without words its words, evenly spread and marked untimed. Captions with baked
    /// styled media keep none.
    pub fn ensure_words(&mut self) {
        if self.words.is_empty() && self.media.is_empty() {
            self.words = untimed_words(&self.text, self.duration);
            self.untimed = !self.words.is_empty();
        }
    }

    /// Change the text; the words follow. With the same number of words, each keeps its timing,
    /// key flag and look (a word fix); otherwise the words are split again, evenly spread (untimed).
    pub fn set_text(&mut self, text: &str) {
        self.text = text.replace("\r\n", "\n");
        if !self.media.is_empty() {
            return;
        }
        let new = untimed_words(&self.text, self.duration);
        if !self.words.is_empty() && new.len() == self.words.len() {
            for (w, n) in self.words.iter_mut().zip(new) {
                if w.text != n.text {
                    w.uncensored = None; // an edited word is no longer the censored one
                }
                w.text = n.text;
                w.br = n.br;
            }
        } else {
            self.untimed = !new.is_empty();
            self.words = new;
        }
    }

    /// Rebuild `text` from the words (words joined by spaces, `\n` before `br` words). Markup in the
    /// old text is dropped.
    pub fn sync_text(&mut self) {
        let mut t = String::new();
        for (i, w) in self.words.iter().enumerate() {
            if i > 0 {
                t.push(if w.br { '\n' } else { ' ' });
            }
            t.push_str(&w.text);
        }
        self.text = t;
    }

    /// Replace the words. When the word list changes (not only the times) the text is rebuilt from
    /// it. An empty list keeps the text and spreads its words evenly (untimed) over `span`, the
    /// caption's new duration. Captions without words are left alone.
    pub fn set_words(&mut self, mut words: Vec<CaptionWord>, span: Tick) {
        if self.words.is_empty() {
            return;
        }
        if words.is_empty() {
            self.words = untimed_words(&self.text, span);
            self.untimed = !self.words.is_empty();
            return;
        }
        if let Some(w) = words.first_mut() {
            w.br = false;
        }
        let same = words.len() == self.words.len() && words.iter().zip(&self.words).all(|(a, b)| a.text == b.text && a.br == b.br);
        self.words = words;
        if !same {
            self.sync_text();
        }
    }

    /// The words overlapping the caption-relative window `[a, b)`, cropped to it and rebased to `a`.
    /// A word cut by an edge is kept (in both halves of a split).
    pub fn words_window(&self, a: Tick, b: Tick) -> Vec<CaptionWord> {
        self.words
            .iter()
            .filter(|w| w.start < b && (w.end > a || (w.end <= w.start && w.start >= a)))
            .map(|w| {
                let s = w.start.max(a);
                let e = w.end.max(w.start).min(b).max(s);
                CaptionWord { start: sub(s, a), end: sub(e, a), ..w.clone() }
            })
            .collect()
    }

    /// Crop the words to the caption-relative window `[a, b)`, rebased to `a` (splits, trims and
    /// timing edits; `a` may be negative when the caption grows at its start).
    pub fn crop_words(&mut self, a: Tick, b: Tick) {
        let w = self.words_window(a, b);
        self.set_words(w, sub(b, a));
    }

    /// Index of the word being spoken at caption-relative time `t`: the last word starting at or
    /// before `t` (it stays lit through the pause after it), or the first word before any starts.
    /// None without words or outside the caption.
    pub fn active_word(&self, t: Tick) -> Option<usize> {
        if self.words.is_empty() || t < Tick::ZERO || t >= self.duration {
            return None;
        }
        Some(self.words.partition_point(|w| w.start <= t).saturating_sub(1))
    }

    /// Byte ranges of the words in the caption's plain text, when the text and the words agree.
    pub fn word_ranges(&self, plain: &str) -> Option<Vec<Range<usize>>> {
        let spans = word_spans(plain);
        let ok = spans.len() == self.words.len() && spans.iter().zip(&self.words).all(|((r, _), w)| plain.get(r.clone()) == Some(w.text.as_str()));
        ok.then(|| spans.into_iter().map(|(r, _)| r).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClipId;

    fn cap(text: &str, dur: i64) -> Caption {
        Caption {
            id: ClipId(1),
            start: Tick(1000),
            duration: Tick(dur),
            text: text.into(),
            speaker: None,
            cue_id: None,
            settings: String::new(),
            media: Vec::new(),
            style: Default::default(),
            words: Vec::new(),
            untimed: false,
        }
    }

    fn texts(c: &Caption) -> Vec<(&str, i64, i64)> {
        c.words.iter().map(|w| (w.text.as_str(), w.start.0, w.end.0)).collect()
    }

    #[test]
    fn untimed_words_spread_evenly_and_keep_lines() {
        let mut c = cap("<i>Hello</i> big\nworld", 90);
        c.ensure_words();
        assert!(c.untimed);
        assert_eq!(texts(&c), [("Hello", 0, 30), ("big", 30, 60), ("world", 60, 90)]);
        assert_eq!(c.words.iter().map(|w| w.br).collect::<Vec<_>>(), [false, false, true]);
        let plain = crate::plain_text(&c.text);
        assert_eq!(c.word_ranges(&plain), Some(vec![0..5, 6..9, 10..15]));
        // an empty text has no words
        let mut e = cap("  ", 90);
        e.ensure_words();
        assert!(e.words.is_empty() && !e.untimed);
    }

    #[test]
    fn set_text_keeps_timing_for_a_word_fix() {
        let mut c = cap("one two", 100);
        c.words = vec![CaptionWord::new("one", Tick(0), Tick(20)), CaptionWord { key: true, ..CaptionWord::new("two", Tick(50), Tick(90)) }];
        c.set_text("one too");
        assert_eq!(texts(&c), [("one", 0, 20), ("too", 50, 90)]);
        assert!(c.words[1].key && !c.untimed);
        c.set_text("one two three");
        assert!(c.untimed);
        assert_eq!(c.words.len(), 3);
    }

    #[test]
    fn crop_rebases_and_rebuilds_text_only_when_words_change() {
        let mut c = cap("<b>a</b> b c", 90);
        c.words = vec![CaptionWord::new("a", Tick(0), Tick(30)), CaptionWord::new("b", Tick(30), Tick(60)), CaptionWord::new("c", Tick(60), Tick(90))];
        let mut d = c.clone();
        d.crop_words(Tick(-10), Tick(100));
        assert_eq!(texts(&d), [("a", 10, 40), ("b", 40, 70), ("c", 70, 100)]);
        assert_eq!(d.text, "<b>a</b> b c", "same words: the text and its markup stay");
        c.crop_words(Tick(40), Tick(90));
        assert_eq!(texts(&c), [("b", 0, 20), ("c", 20, 50)]);
        assert_eq!(c.text, "b c");
        // nothing left in the window: the text stays, spread evenly
        c.crop_words(Tick(100), Tick(110));
        assert_eq!(c.text, "b c");
        assert!(c.untimed);
    }

    #[test]
    fn active_word_lights_through_pauses() {
        let mut c = cap("a b", 100);
        c.words = vec![CaptionWord::new("a", Tick(10), Tick(20)), CaptionWord::new("b", Tick(50), Tick(60))];
        assert_eq!([0, 15, 30, 55, 99].map(|t| c.active_word(Tick(t))), [Some(0), Some(0), Some(0), Some(1), Some(1)]);
        assert_eq!(c.active_word(Tick(100)), None);
    }

    #[test]
    fn hostile_word_times_do_not_panic() {
        let mut c = cap("a b", 100);
        c.words = vec![CaptionWord::new("a", Tick(i64::MIN), Tick(i64::MAX)), CaptionWord::new("b", Tick(80), Tick(-5))];
        c.crop_words(Tick(i64::MIN / 2), Tick(i64::MAX / 2));
        c.crop_words(Tick(10), Tick(5));
        let _ = c.active_word(Tick(50));
        assert!(untimed_words("x y", Tick(-5)).iter().all(|w| w.start == Tick::ZERO));
    }
}
