//! TDT (token-and-duration transducer) greedy search and token → word grouping.
//!
//! Parakeet's joint network answers, for one encoder frame and the last emitted token, two
//! things: which token comes next (or blank) and how many frames that token lasts (0–4). The
//! search walks the frames: a non-blank token is kept with its frame and duration, then the
//! search jumps ahead by the duration. Word starts come from the first token's frame; word ends
//! from the last spoken token's frame plus its duration (one frame at least), which is how NeMo
//! times TDT tokens.

use crate::Word;

/// Seconds per encoder frame: 10 ms feature hop × 8 subsampling.
pub const FRAME_SECONDS: f64 = 0.08;
/// At most this many tokens on one frame before the search moves on (NeMo's default).
pub const MAX_TOKENS_PER_STEP: usize = 10;

/// One emitted token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Token {
    pub id: usize,
    /// Encoder frame the token was emitted on.
    pub frame: usize,
    /// Frames the token lasts (the duration head's pick).
    pub duration: usize,
    /// The token's probability, 0..1.
    pub prob: f32,
}

/// The token list (`vocab.txt`: one `<token> <id>` per line, `▁` marks a word start).
#[derive(Clone, Debug)]
pub struct Vocab {
    tokens: Vec<String>,
    pub blank: usize,
}

impl Vocab {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut tokens: Vec<String> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let (tok, id) = line.rsplit_once(' ').ok_or_else(|| format!("vocab line {} has no id", n + 1))?;
            let id: usize = id.trim().parse().map_err(|_| format!("vocab line {} has a bad id", n + 1))?;
            if id > 1_000_000 {
                return Err(format!("vocab id {id} is too large"));
            }
            if tokens.len() <= id {
                tokens.resize(id + 1, String::new());
            }
            if let Some(slot) = tokens.get_mut(id) {
                *slot = tok.replace('\u{2581}', " ");
            }
        }
        let blank = tokens.iter().position(|t| t == "<blk>").ok_or("vocab has no <blk> token")?;
        Ok(Self { tokens, blank })
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn text(&self, id: usize) -> &str {
        self.tokens.get(id).map_or("", String::as_str)
    }
}

/// Index of the largest value (first on ties); 0 for an empty slice.
pub fn argmax(v: &[f32]) -> usize {
    let mut best = 0;
    for (i, x) in v.iter().enumerate() {
        if *x > v.get(best).copied().unwrap_or(f32::NEG_INFINITY) {
            best = i;
        }
    }
    best
}

/// Softmax probability of `v[i]`.
fn prob_of(v: &[f32], i: usize) -> f32 {
    let Some(&xi) = v.get(i) else { return 0.0 };
    let m = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = v.iter().map(|x| (x - m).exp()).sum();
    if sum > 0.0 { (xi - m).exp() / sum } else { 0.0 }
}

/// Greedy TDT search over `frames` encoder frames. `joint(frame, last_token, commit)` runs the
/// decoder+joint for that frame given the last emitted token (`blank` before any) and returns
/// the token logits (`vocab` long) followed by the duration logits. `commit` is true when the
/// previous call's token was emitted, i.e. the decoder state should advance to that call's state.
pub fn greedy(frames: usize, vocab: usize, blank: usize, joint: &mut dyn FnMut(usize, usize, bool) -> Result<Vec<f32>, String>) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut t = 0;
    let mut on_frame = 0;
    let mut last = blank;
    let mut commit = false;
    // A hostile joint that never advances still ends: every frame takes at most
    // MAX_TOKENS_PER_STEP + 1 calls.
    let mut budget = frames.saturating_mul(MAX_TOKENS_PER_STEP + 1).saturating_add(1);
    while t < frames {
        budget = budget.checked_sub(1).ok_or("decoder did not advance")?;
        let out_v = joint(t, last, commit)?;
        let (logits, durs) = out_v.split_at(vocab.min(out_v.len()));
        let token = argmax(logits);
        let step = argmax(durs);
        commit = token != blank;
        if commit {
            out.push(Token { id: token, frame: t, duration: step, prob: prob_of(logits, token) });
            last = token;
            on_frame += 1;
        }
        if step > 0 {
            t += step;
            on_frame = 0;
        } else if !commit || on_frame >= MAX_TOKENS_PER_STEP {
            t += 1;
            on_frame = 0;
        }
    }
    Ok(out)
}

/// Whether a token is a control token (`<unk>`, `<|nospeech|>`…), never written into words.
fn is_special(s: &str) -> bool {
    let s = s.trim();
    s.len() > 2 && s.starts_with('<') && s.ends_with('>')
}

/// Group tokens into words: a token starting with a space starts a new word, others attach to
/// the word before (sub-words, punctuation). `offset` (seconds) is added to every time.
pub fn words(tokens: &[Token], vocab: &Vocab, offset: f64) -> Vec<Word> {
    struct Acc {
        text: String,
        start: usize,
        /// End frame of the last token that holds a letter or digit (punctuation can come late).
        end: Option<usize>,
        last_end: usize,
        prob: f32,
    }
    let mut acc: Vec<Acc> = Vec::new();
    for tok in tokens {
        let piece = vocab.text(tok.id);
        if piece.is_empty() || is_special(piece) {
            continue;
        }
        let end = tok.frame.saturating_add(tok.duration.max(1));
        let spoken = piece.chars().any(char::is_alphanumeric);
        match acc.last_mut() {
            Some(w) if !piece.starts_with(' ') => {
                w.text.push_str(piece);
                if spoken {
                    w.end = Some(end);
                }
                w.last_end = end;
                w.prob = w.prob.min(tok.prob);
            }
            _ => acc.push(Acc { text: piece.trim().to_string(), start: tok.frame, end: spoken.then_some(end), last_end: end, prob: tok.prob }),
        }
    }
    let mut out: Vec<Word> = acc
        .into_iter()
        .filter(|w| !w.text.is_empty())
        .map(|w| Word {
            text: w.text,
            start: offset + w.start as f64 * FRAME_SECONDS,
            end: offset + w.end.unwrap_or(w.last_end) as f64 * FRAME_SECONDS,
            confidence: w.prob.clamp(0.0, 1.0),
        })
        .collect();
    // a word never runs into the next one
    for i in 1..out.len() {
        let next = out[i].start;
        if let Some(prev) = out.get_mut(i - 1)
            && prev.end > next
        {
            prev.end = next.max(prev.start);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vocab {
        // ids: 0 <unk>, 1 ▁he, 2 llo, 3 ,, 4 ▁um, 5 ▁world, 6 ., 7 <blk>
        Vocab::parse("<unk> 0\n\u{2581}he 1\nllo 2\n, 3\n\u{2581}um 4\n\u{2581}world 5\n. 6\n<blk> 7\n").unwrap()
    }

    #[test]
    fn vocab_parses_word_marks_and_blank() {
        let v = vocab();
        assert_eq!(v.len(), 8);
        assert_eq!(v.blank, 7);
        assert_eq!(v.text(1), " he");
        assert_eq!(v.text(2), "llo");
        assert_eq!(v.text(99), "");
        assert!(Vocab::parse("a 0\n").is_err(), "no blank");
        assert!(Vocab::parse("a x\n").is_err(), "bad id");
    }

    /// A scripted joint: per frame, a list of (token, duration) answers in call order.
    fn scripted(script: Vec<Vec<(usize, usize)>>, vocab: usize) -> impl FnMut(usize, usize, bool) -> Result<Vec<f32>, String> {
        let mut calls = vec![0usize; script.len()];
        move |t, _, _| {
            let i = calls[t];
            calls[t] += 1;
            let (tok, dur) = script[t].get(i).copied().unwrap_or((vocab - 1, 1));
            let mut v = vec![0.0f32; vocab + 5];
            v[tok] = 10.0;
            v[vocab + dur] = 10.0;
            Ok(v)
        }
    }

    #[test]
    fn greedy_follows_durations_and_blanks() {
        let blank = 7;
        // frame 0: "he" lasts 0 frames (stay), then "llo" lasts 2; frame 2: blank, 1; frame 3: "um" 1; frame 4: blank
        let mut j = scripted(vec![vec![(1, 0), (2, 2)], vec![], vec![(blank, 1)], vec![(4, 1)], vec![(blank, 0)]], 8);
        let toks = greedy(5, 8, blank, &mut j).unwrap();
        let got: Vec<(usize, usize, usize)> = toks.iter().map(|t| (t.id, t.frame, t.duration)).collect();
        assert_eq!(got, vec![(1, 0, 0), (2, 0, 2), (4, 3, 1)]);
        assert!(toks.iter().all(|t| t.prob > 0.9));
    }

    #[test]
    fn greedy_caps_tokens_per_frame_and_ends_on_a_stuck_joint() {
        // the joint always says "he" for 0 frames: capped at MAX_TOKENS_PER_STEP per frame
        let mut j = |_, _, _| {
            let mut v = vec![0.0f32; 13];
            v[1] = 9.0;
            v[8] = 9.0;
            Ok(v)
        };
        let toks = greedy(3, 8, 7, &mut j).unwrap();
        assert_eq!(toks.len(), 3 * MAX_TOKENS_PER_STEP);
        assert_eq!(greedy(0, 8, 7, &mut j).unwrap(), vec![]);
    }

    #[test]
    fn greedy_tells_the_joint_when_to_advance_state() {
        let mut seen = Vec::new();
        let mut j = |t: usize, last: usize, commit: bool| {
            seen.push((t, last, commit));
            let mut v = vec![0.0f32; 13];
            v[if t == 0 { 4 } else { 7 }] = 9.0;
            v[9] = 9.0; // duration 1
            Ok(v)
        };
        greedy(2, 8, 7, &mut j).unwrap();
        assert_eq!(seen, vec![(0, 7, false), (1, 4, true)]);
    }

    #[test]
    fn words_get_start_and_end_times_and_keep_fillers() {
        let v = vocab();
        let tok = |id, frame, duration| Token { id, frame, duration, prob: 0.9 };
        // "hello," at frames 10–13 (the comma arrives late, at 20), "um" 25–27, "world." 30–31
        let toks = [tok(1, 10, 1), tok(2, 11, 2), tok(3, 20, 1), tok(4, 25, 2), tok(5, 30, 0), tok(6, 30, 1), tok(0, 40, 1)];
        let w = words(&toks, &v, 100.0);
        let got: Vec<(&str, f64, f64)> = w.iter().map(|w| (w.text.as_str(), w.start, w.end)).collect();
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), ["hello,", "um", "world."]);
        assert!(near(got[0].1, 100.8) && near(got[0].2, 101.04), "end from the spoken token, not the late comma: {got:?}");
        assert!(near(got[1].1, 102.0) && near(got[1].2, 102.16), "{got:?}");
        assert!(near(got[2].1, 102.4) && near(got[2].2, 102.48), "zero-duration token still lasts a frame: {got:?}");
    }

    #[test]
    fn words_never_overlap_and_skip_leading_fragments() {
        let v = vocab();
        let tok = |id, frame, duration| Token { id, frame, duration, prob: 0.5 };
        // a fragment with no word start begins a word; "um" lasts 4 frames but "world" starts after 1
        let w = words(&[tok(2, 0, 1), tok(4, 5, 4), tok(5, 6, 1)], &v, 0.0);
        assert_eq!(w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["llo", "um", "world"]);
        assert!((w[1].end - w[2].start).abs() < 1e-9);
        assert!(w.windows(2).all(|p| p[0].end <= p[1].start));
        assert!((w[0].confidence - 0.5).abs() < 1e-6);
    }
}
