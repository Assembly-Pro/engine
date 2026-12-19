//! The shape of the talk under a cut, for the cutting commands: where sentences start, whether a line leans
//! on the one before it ("so ...", "he ..."), and talk that is not part of the conversation (an aside to
//! someone off the call, an answer started again after an interruption).
//! Pure functions over words in time order; each command maps its own word list onto [`Said`].
use assembly_time::Tick;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Said<'a> {
    pub text: &'a str,
    pub start: Tick,
    pub end: Tick,
    pub speaker: Option<&'a str>,
}

fn secs(x: f64) -> Tick {
    Tick::from_seconds_f64(x)
}

/// Lower case, letters, digits and apostrophes only (`"Okay,"` -> `okay`).
fn norm(t: &str) -> String {
    t.chars().filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '’').map(|c| if c == '’' { '\'' } else { c }).collect::<String>().to_lowercase()
}

fn ends_sentence(t: &str) -> bool {
    let t = t.trim_end_matches(['"', '\'', ')', '”', '’']);
    t.ends_with(['.', '?', '!', '…'])
}

/// Whether word `i` begins a sentence: the first word, or the word before it ends one, a new speaker
/// takes over, or a pause of a second comes before it.
pub(crate) fn starts_sentence(w: &[Said], i: usize) -> bool {
    let Some(cur) = w.get(i) else { return false };
    let Some(prev) = i.checked_sub(1).and_then(|j| w.get(j)) else { return true };
    ends_sentence(prev.text) || prev.speaker != cur.speaker || cur.start - prev.end >= secs(1.0)
}

/// Words that make a sentence lean on the one before it when they open it.
const LEAD: &[&str] = &[
    "so", "and", "but", "or", "because", "cause", "'cause", "then", "also", "plus", "which", "he", "she", "they", "it", "it's", "he's", "she's", "they're",
    "that", "that's", "him", "her", "them", "his", "their",
];
/// Pronouns that need a person or thing named earlier, anywhere in the first words.
const PRONOUN: &[&str] = &["he", "she", "they", "it", "him", "her", "them", "his", "their", "he's", "she's", "they're", "it's"];

/// Whether the sentence starting at word `i` depends on what was said before it: it opens on "so / and /
/// but / that ..." or a pronoun, or has a third-person pronoun in its first four words.
pub(crate) fn leans_on_before(w: &[Said], i: usize) -> bool {
    let first: Vec<String> = w.iter().skip(i).take(4).map(|x| norm(x.text)).collect();
    first.first().is_some_and(|f| LEAD.contains(&f.as_str())) || first.iter().any(|f| PRONOUN.contains(&f.as_str()))
}

/// Where a kept stretch that was asked to begin at word `i` should begin.
#[derive(Debug, PartialEq)]
pub(crate) struct Opening {
    /// The word to start on.
    pub index: usize,
    /// Word `i` was not the start of a sentence.
    pub was_mid: bool,
    /// The sentence before was added because the opening leans on it.
    pub setup: bool,
    /// The opening still leans on talk before it (nothing more could be added).
    pub leans: bool,
    /// The start moved forward to the next sentence (the asked words before it are dropped).
    pub forward: bool,
}

/// The longest line added in front of an opening as its setup: a longer one would blow the cut's length.
pub(crate) const SETUP_MAX: f64 = 4.0;
/// How far a short's start may move forward to the next sentence start (and at most a quarter of the short).
const FORWARD_MAX: f64 = 5.0;

fn sentence_start(w: &[Said], i: usize, floor: usize) -> usize {
    let mut j = i;
    while j > floor && !starts_sentence(w, j) {
        j -= 1;
    }
    j
}

/// The opening for a stretch asked to begin at word `i`: back to the start of its sentence, then one
/// sentence further back when that sentence leans on the one before it and that line is at most
/// [`SETUP_MAX`] long. Never before word `floor`, and never more than `reach` earlier than word `i` (a long
/// run without punctuation stays as asked).
pub(crate) fn opening(w: &[Said], i: usize, floor: usize, reach: Tick) -> Opening {
    let Some(asked) = w.get(i) else { return Opening { index: i, was_mid: false, setup: false, leans: false, forward: false } };
    let was_mid = !starts_sentence(w, i);
    let mut index = i;
    if was_mid {
        let j = sentence_start(w, i, floor);
        if !starts_sentence(w, j) || asked.start - w[j].start > reach {
            return Opening { index: i, was_mid, setup: false, leans: false, forward: false };
        }
        index = j;
    }
    let mut setup = false;
    let mut leans = leans_on_before(w, index);
    if leans && index > floor {
        let k = sentence_start(w, index - 1, floor);
        if starts_sentence(w, k) && asked.start - w[k].start <= reach && w[index].start - w[k].start <= secs(SETUP_MAX) {
            index = k;
            setup = true;
            leans = leans_on_before(w, k) && k > 0;
        }
    } else if leans && index == 0 {
        leans = false;
    }
    Opening { index, was_mid, setup, leans, forward: false }
}

/// A short's opening asked at word `i` (the short ends at `until`). A start inside a sentence moves forward to
/// the next sentence start when that one is near, stands on its own and is closer than going back (or going
/// back would still lean on earlier talk); otherwise it is [`opening`] (back, setup line capped).
pub(crate) fn short_opening(w: &[Said], i: usize, until: Tick, reach: Tick) -> Opening {
    let back = opening(w, i, 0, reach);
    let Some(asked) = w.get(i) else { return back };
    if !back.was_mid {
        return back;
    }
    let most = secs(FORWARD_MAX).min(Tick((until - asked.start).0 / 4));
    let next = (i + 1..w.len()).take_while(|&n| w[n].start - asked.start <= most).find(|&n| starts_sentence(w, n));
    let Some(n) = next.filter(|&n| !leans_on_before(w, n)) else { return back };
    let back_cost = asked.start - w.get(back.index).map_or(asked.start, |x| x.start);
    if back.index == i || back.leans || back_cost > w[n].start - asked.start {
        return Opening { index: n, was_mid: true, setup: false, leans: false, forward: true };
    }
    back
}

/// Where to cut in so word `k` starts clean: a breath before it, never into the word before.
pub(crate) fn lead_in(w: &[Said], k: usize) -> Tick {
    let Some(x) = w.get(k) else { return Tick::ZERO };
    let prev = k.checked_sub(1).and_then(|j| w.get(j)).map_or(Tick::ZERO, |p| p.end.min(x.start));
    (x.start - secs(0.1)).max(prev).max(Tick::ZERO)
}

/// Up to `n` words from word `i` on, as said.
pub(crate) fn quote(w: &[Said], i: usize, n: usize) -> String {
    let words: Vec<&str> = w.iter().skip(i).take(n).map(|x| x.text).collect();
    let more = w.len() > i + n;
    format!("{}{}", words.join(" "), if more { " ..." } else { "" })
}

// ---------------------------------------------------------------- off-air talk

/// A stretch of talk that is not part of the conversation: words `from..to` (`to` = the first word kept).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OffAir {
    pub kind: &'static str,
    pub from: usize,
    pub to: usize,
    pub why: String,
}

struct Sent<'a> {
    speaker: Option<&'a str>,
    words: Vec<usize>,
    start: Tick,
    end: Tick,
    /// The words normalised, stutters and fillers out.
    toks: Vec<String>,
    text: String,
}

impl Sent<'_> {
    fn has(&self, phrases: &[&str]) -> bool {
        let t = format!(" {} ", self.toks.join(" "));
        phrases.iter().any(|p| t.contains(&format!(" {p} ")))
    }
    fn n(&self) -> usize {
        self.words.len()
    }
}

const FILLERS: &[&str] = &["um", "uh", "umm", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm", "mhmm"];

/// Sentences per speaker (speakers talking over each other stay apart), in time order.
fn sentences<'a>(w: &[Said<'a>]) -> Vec<Sent<'a>> {
    let mut out: Vec<Sent<'a>> = Vec::new();
    let mut open: Vec<Sent<'a>> = Vec::new();
    let close = |s: Sent<'a>, out: &mut Vec<Sent<'a>>| {
        if !s.words.is_empty() {
            out.push(s);
        }
    };
    for (i, x) in w.iter().enumerate() {
        let pos = open.iter().position(|s| s.speaker == x.speaker);
        let pos = match pos {
            Some(p) if x.start - open[p].end >= secs(1.0) => {
                let s = open.swap_remove(p);
                close(s, &mut out);
                None
            }
            p => p,
        };
        let p = pos.unwrap_or_else(|| {
            open.push(Sent { speaker: x.speaker, words: vec![], start: x.start, end: x.end, toks: vec![], text: String::new() });
            open.len() - 1
        });
        let s = &mut open[p];
        s.words.push(i);
        s.end = s.end.max(x.end);
        let t = norm(x.text);
        if !t.is_empty() && !FILLERS.contains(&t.as_str()) && s.toks.last() != Some(&t) {
            s.toks.push(t);
        }
        if !s.text.is_empty() {
            s.text.push(' ');
        }
        s.text.push_str(x.text);
        if ends_sentence(x.text) {
            let s = open.swap_remove(p);
            close(s, &mut out);
        }
    }
    for s in open {
        close(s, &mut out);
    }
    out.sort_by_key(|s| s.start);
    out
}

/// Said when stepping away from the call.
const BREAK: &[&str] = &[
    "be right back",
    "one second",
    "one sec",
    "hold on",
    "hang on",
    "just a second",
    "just a sec",
    "just a minute",
    "just a moment",
    "give me a second",
    "give me a sec",
    "give me a minute",
    "give me one second",
    "bear with me",
];
/// An apology that starts a break only when the other person answers it ("no problem").
const SORRY: &[&str] = &["sorry", "excuse me", "pardon me", "apologize"];
/// The other person letting it happen.
const ALLOW: &[&str] = &["no problem", "no worries", "take your time", "no rush", "all good"];
/// Back on the call.
const RESUME: &[&str] = &[
    "sorry about that",
    "sorry for that",
    "sorry for the interruption",
    "where were we",
    "pick up where",
    "as i was saying",
    "you were saying",
    "come in",
    "carry on",
    "please continue",
    "go ahead",
    "apologize",
    "i'm back",
    "we're back",
    "anyway",
];
const ACK_WORDS: &[&str] = &[
    "yeah", "yes", "yep", "no", "problem", "worries", "okay", "ok", "k", "sure", "right", "alright", "of", "course", "go", "ahead", "take", "your", "time",
    "all", "good", "rush", "huh", "uh", "mhm", "mhmm", "mm", "hmm", "so",
];
const STOP: &[&str] = &[
    "the", "a", "an", "of", "to", "in", "on", "and", "or", "but", "so", "that", "this", "it", "is", "was", "i", "you", "we", "they", "he", "she", "be", "for",
    "with", "as", "at", "like", "just", "know", "yeah", "gonna", "kind", "sort", "really", "very", "there", "what", "about", "from", "have", "had", "has",
    "do", "did", "not", "are", "were", "if", "then", "my", "your", "our", "their", "his", "her", "it's", "that's", "i'm", "you're", "were",
];

/// A short "yeah / no problem / mhmm" that answers without taking the floor.
fn is_ack(s: &Sent) -> bool {
    s.n() <= 4 && s.toks.iter().all(|t| ACK_WORDS.contains(&t.as_str()))
}

/// Whether sentence `i` may step away from the call: a short line with "be right back / one second / hold
/// on ..." or a short apology.
fn may_break(s: &Sent) -> bool {
    s.n() <= 8 && (s.has(BREAK) || s.has(SORRY))
}

/// The other person lets it happen ("no problem") within 20 s of sentence `i`.
fn allowed(ss: &[Sent], i: usize) -> bool {
    let s = &ss[i];
    ss[i + 1..].iter().take_while(|t| t.start - s.start <= secs(20.0)).any(|t| t.speaker != s.speaker && t.n() <= 6 && t.has(ALLOW))
}

/// Time windows `[start, end)` of asides: from the line that steps away (with a "K." / "Okay." just before
/// it) to the line that comes back: the same speaker's "sorry about that / if you can come in / anyway"
/// (a bare apology of up to 4 words goes too) or the other person taking the floor again. It counts only
/// when the other person let it happen ("no problem") or the speaker came back with such a line; a break
/// with no clear way back within 4 minutes is left alone.
/// Each is (start, end, the stepping-away sentence, the first sentence back).
fn asides(ss: &[Sent]) -> Vec<(Tick, Tick, usize, usize)> {
    let mut out = vec![];
    let mut i = 0;
    while i < ss.len() {
        if !may_break(&ss[i]) {
            i += 1;
            continue;
        }
        let s = &ss[i];
        let mut first = i;
        for k in (0..i).rev() {
            let t = &ss[k];
            if t.speaker != s.speaker {
                continue;
            }
            if t.n() <= 2 && ss[first].start - t.end <= secs(1.5) {
                first = k;
            } else {
                break;
            }
        }
        let mut back = None;
        let mut j = i + 1;
        while j < ss.len() && ss[j].start - s.start <= secs(240.0) {
            let t = &ss[j];
            if t.speaker == s.speaker && t.has(RESUME) {
                back = if t.n() <= 4 { Some((ss.get(j + 1).map_or(t.end, |n| n.start), j + 1, true)) } else { Some((t.start, j, true)) };
                break;
            }
            if t.speaker != s.speaker && t.n() >= 6 && !is_ack(t) {
                back = Some((t.start, j, false));
                break;
            }
            j += 1;
        }
        // a short apology on the call ("sorry, let me stop you", "no problem") is not an aside: without a
        // "be right back / one second" line it must last a while
        let long = |end: Tick| s.has(BREAK) || end - ss[first].start >= secs(6.0);
        match back.filter(|b| (b.2 || allowed(ss, i)) && long(b.0)) {
            Some((end, next, _)) => {
                out.push((ss[first].start, end, i, next));
                i = next.max(i + 1);
            }
            None => i += 1,
        }
    }
    out
}

fn ngrams(toks: &[String], n: usize) -> Vec<&[String]> {
    if toks.len() < n { vec![] } else { toks.windows(n).collect() }
}

/// A run of 4 words with at least 2 that carry meaning, found in both.
fn shared_phrase(early: &[String], late: &[String]) -> Option<String> {
    let head = &late[..late.len().min(10)];
    ngrams(head, 4)
        .into_iter()
        .filter(|g| g.iter().filter(|t| !STOP.contains(&t.as_str())).count() >= 2)
        .find(|g| ngrams(early, 4).contains(g))
        .map(|g| g.join(" "))
}

/// Answers started again: a sentence that opens (first 10 words) with the same 4-word phrase as one the
/// same speaker said up to 75 s before, with an interruption in between (an aside, the other person
/// talking, or a pause of 2 s), the first attempt under 30 s long, and only short lines from anyone
/// between the interruption and the second attempt. The first attempt goes, through to the second one.
fn restarts(ss: &[Sent], asides: &[(Tick, Tick, usize, usize)]) -> Vec<(Tick, Tick, usize, usize, String)> {
    let mut out = vec![];
    for (li, l) in ss.iter().enumerate() {
        for (ei, e) in ss.iter().enumerate().take(li) {
            let in_aside = |t: Tick| asides.iter().any(|a| t >= a.0 && t < a.1);
            if e.speaker != l.speaker || l.start - e.start > secs(75.0) || e.end > l.start || in_aside(e.start) || in_aside(l.start) {
                continue;
            }
            let Some(phrase) = shared_phrase(&e.toks, &l.toks) else { continue };
            // the interruption: first aside, other person's line or 2 s pause after the first attempt began
            let mut cut_in = asides.iter().map(|a| a.0).filter(|t| *t > e.start && *t < l.start).min();
            let mut last_end = e.end;
            for t in &ss[ei + 1..li] {
                if in_aside(t.start) {
                    continue;
                }
                if t.speaker != e.speaker && !is_ack(t) {
                    cut_in = Some(cut_in.map_or(t.start, |c| c.min(t.start)));
                }
                if t.speaker == e.speaker {
                    if t.start - last_end >= secs(2.0) {
                        cut_in = Some(cut_in.map_or(last_end, |c| c.min(last_end)));
                    }
                    last_end = t.end;
                }
            }
            if l.start - last_end >= secs(2.0) {
                cut_in = Some(cut_in.map_or(last_end, |c| c.min(last_end)));
            }
            let Some(cut_in) = cut_in else { continue };
            if cut_in - e.start > secs(30.0) {
                continue;
            }
            // after the interruption, only short lines (a handoff, a "mhmm") until the second attempt
            let long_between = ss[ei + 1..li].iter().any(|t| t.start >= cut_in && !in_aside(t.start) && t.n() > 8);
            if long_between {
                continue;
            }
            out.push((e.start, l.start, ei, li, phrase));
            break;
        }
    }
    out
}

/// Talk that is not part of the conversation, in time order, overlaps joined: asides to someone off the
/// call (be right back, a word with a child) and answers started again after an interruption (not
/// lines repeated inside an aside).
/// `w` is in time order (words of several speakers interleaved).
pub(crate) fn off_air(w: &[Said]) -> Vec<OffAir> {
    let ss = sentences(w);
    let a = asides(&ss);
    let r = restarts(&ss, &a);
    let mut spans: Vec<(Tick, Tick, &'static str, String)> = a
        .iter()
        .map(|(s, e, f, n)| {
            let last = n.saturating_sub(1).max(*f);
            let tail = ss.get(last).filter(|_| last > *f).map_or(String::new(), |t| format!(" ... \"{}\"", clip_text(&t.text)));
            (*s, *e, "aside", format!("off the call: \"{}\"{tail}", clip_text(&ss[*f].text)))
        })
        .chain(r.into_iter().map(|(s, e, ei, li, phrase)| {
            (s, e, "restart", format!("answer started again: \"{}\" then \"{}\" (both say \"{phrase}\")", clip_text(&ss[ei].text), clip_text(&ss[li].text)))
        }))
        .collect();
    spans.sort_by_key(|s| s.0);
    let mut merged: Vec<(Tick, Tick, &'static str, String)> = vec![];
    for s in spans {
        match merged.last_mut() {
            Some(m) if s.0 < m.1 => {
                if s.1 > m.1 {
                    m.1 = s.1;
                }
                if m.2 != s.2 {
                    m.2 = "aside+restart";
                }
                m.3 = format!("{}; {}", m.3, s.3);
            }
            _ => merged.push(s),
        }
    }
    merged
        .into_iter()
        .filter_map(|(s, e, kind, why)| {
            let from = w.iter().position(|x| x.start >= s)?;
            let to = w.iter().position(|x| x.start >= e).unwrap_or(w.len());
            (to > from).then_some(OffAir { kind, from, to, why })
        })
        .collect()
}

fn clip_text(t: &str) -> String {
    let w: Vec<&str> = t.split_whitespace().collect();
    if w.len() <= 10 { w.join(" ") } else { format!("{} ...", w[..10].join(" ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words of `(speaker, start s, line)`, 0.3 s per word; sorted by start like a transcript.
    fn words(script: &[(&'static str, f64, &'static str)]) -> Vec<Said<'static>> {
        let mut w: Vec<Said> = script
            .iter()
            .flat_map(|(sp, at, line)| {
                line.split_whitespace().enumerate().map(move |(i, t)| {
                    let a = at + i as f64 * 0.3;
                    Said { text: t, start: secs(a), end: secs(a + 0.25), speaker: Some(sp) }
                })
            })
            .collect();
        w.sort_by_key(|x| x.start);
        w
    }

    fn text(w: &[Said], from: usize, to: usize) -> String {
        w[from..to].iter().map(|x| x.text).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn an_aside_off_the_call_is_found_from_the_break_to_the_way_back() {
        let w = words(&[
            ("G", 0.0, "Prices rose fast in those years because demand kept growing."),
            ("H", 4.0, "K."),
            ("H", 4.5, "Sorry, one second."),
            ("G", 5.8, "No problem."),
            ("H", 7.0, "Hey buddy, what do you need?"),
            ("H", 10.0, "Go to your room please."),
            ("H", 40.0, "Okay. Sorry about that."),
            ("H", 41.5, "So where were we on the prices question?"),
            ("G", 45.0, "Right, prices rose because the export ban was lifted in that period."),
        ]);
        let o = off_air(&w);
        assert_eq!(o.len(), 1, "{o:?}");
        assert_eq!(o[0].kind, "aside");
        assert_eq!(
            text(&w, o[0].from, o[0].to),
            "K. Sorry, one second. No problem. Hey buddy, what do you need? Go to your room please. Okay. Sorry about that."
        );
        assert!(o[0].why.contains("one second"), "{}", o[0].why);
    }

    #[test]
    fn an_interruption_the_other_person_does_not_let_happen_stays() {
        // "hold on" to push back on the guest is part of the conversation
        let w = words(&[
            ("G", 0.0, "Refiners made record profits that whole decade."),
            ("H", 3.0, "Hold on."),
            ("H", 4.0, "Was that true for the small refiners as well?"),
            ("G", 8.0, "Mostly yes, the small ones did well because crude was cheap."),
        ]);
        assert!(off_air(&w).is_empty());
        // a short apology the other person does not answer
        let w = words(&[
            ("G", 0.0, "Refiners made record profits that whole decade."),
            ("H", 3.0, "Sorry, let me stop you there."),
            ("G", 5.0, "Sure, go ahead and ask what you wanted to ask."),
        ]);
        assert!(off_air(&w).is_empty());
        // an on-air interruption with an apology both ways is part of the conversation
        let w = words(&[
            ("G", 0.0, "Refiners made record profits that whole decade."),
            ("H", 3.0, "Sorry, let me stop you."),
            ("H", 4.6, "I apologize for interrupting, but what did that mean for small refiners?"),
            ("G", 5.0, "No problem."),
            ("G", 8.0, "The small ones did well because crude was cheap for them too."),
        ]);
        assert!(off_air(&w).is_empty(), "{:?}", off_air(&w));
    }

    #[test]
    fn an_answer_started_again_after_an_aside_drops_the_first_attempt() {
        let w = words(&[
            ("G", 0.0, "The ban stayed in place for crude oil."),
            ("G", 3.0, "So this was the golden age of refining from 2010 to 2015."),
            ("G", 7.0, "They could export"),
            ("H", 8.0, "Sorry,"),
            ("H", 8.4, "my kids. What do you need?"),
            ("G", 9.0, "No problem."),
            ("H", 16.0, "Okay, if you can come in."),
            ("G", 18.0, "That ushered in the golden age of refining, from about 2010 to 2015."),
        ]);
        let o = off_air(&w);
        assert_eq!(o.len(), 1, "{o:?}");
        assert_eq!(o[0].kind, "aside+restart");
        let kept: String = format!("{} | {}", text(&w, 0, o[0].from), text(&w, o[0].to, w.len()));
        assert_eq!(kept, "The ban stayed in place for crude oil. | That ushered in the golden age of refining, from about 2010 to 2015.");
        assert!(o[0].why.contains("golden age"), "{}", o[0].why);
    }

    #[test]
    fn a_phrase_said_again_later_in_the_answer_is_not_a_restart() {
        // the other person talks at length in between: two separate answers
        let w = words(&[
            ("G", 0.0, "This was the golden age of refining in America."),
            ("H", 3.0, "Mhmm."),
            ("G", 3.5, "Margins were wide and crude was cheap for everyone."),
            ("H", 7.0, "And what ended that period for the industry in the end?"),
            ("G", 11.0, "The golden age of refining ended when the export ban was lifted."),
        ]);
        assert!(off_air(&w).is_empty(), "{:?}", off_air(&w));
    }

    #[test]
    fn an_opening_moves_back_to_the_sentence_start_and_keeps_its_setup() {
        let w = words(&[
            ("A", 0.0, "The night before, my friend texts me crying."),
            ("A", 3.0, "Can you share it on your socials and all that stuff?"),
            ("A", 7.0, "And I made a video."),
        ]);
        let i = w.iter().position(|x| x.text == "stuff?").unwrap();
        let o = opening(&w, i, 0, secs(15.0));
        // back to "Can you share it ..." which leans on what came before ("it"): one more line
        assert_eq!(o, Opening { index: 0, was_mid: true, setup: true, leans: false, forward: false });
        let j = w.iter().position(|x| x.text == "Can").unwrap();
        assert_eq!(opening(&w, j + 2, j, secs(15.0)), Opening { index: j, was_mid: true, setup: false, leans: true, forward: false }, "never before the floor");
        assert_eq!(
            opening(&w, i, 0, secs(1.0)),
            Opening { index: i, was_mid: true, setup: false, leans: false, forward: false },
            "too far back: left as asked"
        );
        // a sentence start that stands on its own stays
        let k = w.iter().position(|x| x.text == "The").unwrap();
        assert_eq!(opening(&w, k, 0, secs(15.0)), Opening { index: k, was_mid: false, setup: false, leans: false, forward: false });
        // "And I made a video." leans on the line before it: that line comes along
        let a = w.iter().position(|x| x.text == "And").unwrap();
        assert_eq!(opening(&w, a, 0, secs(15.0)).index, j);
        assert!(starts_sentence(&w, a) && leans_on_before(&w, a) && !leans_on_before(&w, k));
    }

    #[test]
    fn a_short_opens_on_the_next_sentence_when_it_stands_alone_and_setup_stays_short() {
        let w = words(&[
            ("A", 0.0, "The worst part of it is the night before, even though he knows the bids, he texts me crying."),
            ("A", 6.0, "It's only at two thirty."),
            ("A", 7.5, "I'm gonna lose so am I."),
            ("A", 9.5, "Can you help me?"),
        ]);
        let at = |t: &str| w.iter().position(|x| x.text == t).unwrap();
        // asked on "thirty." (the end of a sentence): forward to "I'm gonna lose", not back 7.5 s to the setup
        let o = short_opening(&w, at("thirty."), secs(40.0), secs(15.0));
        assert_eq!(o, Opening { index: at("I'm"), was_mid: true, setup: false, leans: false, forward: true });
        // "It's only at" leans on the line before, but that line is longer than SETUP_MAX: not added
        let o = opening(&w, at("only"), 0, secs(15.0));
        assert_eq!(o, Opening { index: at("It's"), was_mid: true, setup: false, leans: true, forward: false });
        // one word into a sentence that stands alone: back (closer than the next sentence)
        let o = short_opening(&w, at("gonna"), secs(40.0), secs(15.0));
        assert_eq!((o.index, o.forward), (at("I'm"), false));
        // a short too short to give up the words: back as before
        assert!(!short_opening(&w, at("thirty."), secs(8.0), secs(15.0)).forward);
    }
}
