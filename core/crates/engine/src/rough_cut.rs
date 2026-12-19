//! `footage.roughCut`: many takes (or many clips of one process) to one reviewable rough cut in one
//! call. For each line said, the best take stays (complete, no restart, fewest fillers, later take on
//! a tie), flubbed / repeated takes and cut-off fragments go, the lines follow the story (an opening
//! first, a closing last, else the order of first occurrence), pauses and fillers are cut, the frame
//! is filled for the aspect, and with `target` clips are shortened from their end, then the least
//! informative middle clips go, until it fits. The reply
//! is one line per kept segment and per dropped take, so the cut is reviewed without another read;
//! a take is swapped with one `sequence.applyEditList` row.

use std::collections::HashMap;

use assembly_media::MediaKind;
use assembly_project::ItemId;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, str_p};
use crate::footage_overview::{FILLERS, W, analysis_transcript, from_project, same_line, sentences, transcript_for, ts};
use crate::{Result, Session};

const CMD: &str = "footage.roughCut";
/// Words of no weight when comparing what two takes say.
const STOP: &[&str] = &[
    "a", "an", "the", "and", "but", "or", "so", "to", "of", "in", "on", "for", "is", "it", "it's", "that", "this", "these", "i", "i'm", "you", "we", "we're",
    "they", "be", "are", "was", "with", "just", "like", "yeah", "okay", "ok", "alright", "well", "know", "mean", "gonna", "really", "do", "my", "me", "your",
    "our", "their", "them", "there", "here", "what", "um", "uh", "oh", "all", "go", "let's", "actually", "honestly", "guys",
];
/// A clip whose first or last line has one of these closes the video; one whose first line has an
/// opening cue opens it (English).
const CLOSING: &[&str] = &[
    "wrap up",
    "wraps up",
    "wrapping up",
    "to wrap",
    "that's it",
    "that's all",
    "stay tuned",
    "let me know",
    "in the comments",
    "thanks for watching",
    "thank you for watching",
    "see you",
    "subscribe",
    "follow for",
    "until next time",
];
const OPENING: &[&str] = &["today", "in this video", "welcome", "hey guys", "hi guys", "what's up"];

/// A spoken line of one clip: words `a..b`, media seconds `s..e`.
#[derive(Clone, Debug)]
pub(crate) struct Line {
    pub a: usize,
    pub b: usize,
    pub s: f64,
    pub e: f64,
    /// normalised words without fillers
    pub norm: Vec<String>,
    pub fillers: usize,
    /// ends on . ? or ! (not cut off, not trailing off "...")
    pub complete: bool,
    pub text: String,
}

fn stem(w: &str) -> String {
    let w = w.trim_end_matches("'s");
    if w.len() > 4 && w.ends_with('s') { w[..w.len() - 1].to_string() } else { w.to_string() }
}

fn content(norm: &[String]) -> Vec<String> {
    norm.iter().filter(|w| !STOP.contains(&w.as_str())).map(|w| stem(w)).collect()
}

/// A clip's lines: sentences, with short lead-ins ("Alright. So") joined to the line they start and
/// short tails ("get to it.") to the line they end; lone fragments of under 3 words come back apart.
pub(crate) fn lines(w: &[W]) -> (Vec<Line>, Vec<Line>) {
    let mk = |a: usize, b: usize| {
        let all: Vec<String> = w[a..b].iter().map(|x| crate::footage_overview::norm(&x.text)).filter(|x| !x.is_empty()).collect();
        let fillers = all.iter().filter(|x| FILLERS.contains(&x.as_str())).count();
        let last = w[b - 1].text.trim_end_matches(['"', '\'', ')']);
        let complete = last.ends_with(['.', '?', '!']) && !last.ends_with("...") && !last.ends_with('…');
        let text = w[a..b].iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ");
        Line { a, b, s: w[a].s, e: w[b - 1].e, norm: all.into_iter().filter(|x| !FILLERS.contains(&x.as_str())).collect(), fillers, complete, text }
    };
    let sents = sentences(w);
    let mut out: Vec<Line> = Vec::new();
    let mut frags = Vec::new();
    let mut lead: Option<usize> = None;
    for (k, st) in sents.iter().enumerate() {
        let short = st.norm.len() < 3;
        let start = lead.take().unwrap_or(st.a);
        if short {
            let next_close = sents.get(k + 1).is_some_and(|n| n.s - st.e < 0.5);
            let prev_close = out.last().is_some_and(|p| p.b == start && st.s - p.e < 0.5);
            if next_close && !st.norm.is_empty() && !prev_close {
                lead = Some(start);
                continue;
            }
            if prev_close && let Some(p) = out.pop() {
                out.push(mk(p.a, st.b));
                continue;
            }
            if next_close {
                lead = Some(start);
                continue;
            }
            frags.push(mk(start, st.b));
            continue;
        }
        out.push(mk(start, st.b));
    }
    if let Some(a) = lead {
        frags.push(mk(a, w.len()));
    }
    (out, frags)
}

fn has_cue(text: &str, cues: &[&str]) -> bool {
    let t = text.to_lowercase();
    cues.iter().any(|c| t.contains(c))
}

fn jaccard(a: &[String], b: &[String]) -> f64 {
    let (x, y): (std::collections::HashSet<&String>, std::collections::HashSet<&String>) = (a.iter().collect(), b.iter().collect());
    let u = x.union(&y).count();
    if u == 0 { 0.0 } else { x.intersection(&y).count() as f64 / u as f64 }
}

/// Share of `a`'s content words that `b` also says.
fn covered(a: &[String], b: &[String]) -> f64 {
    let y: std::collections::HashSet<&String> = b.iter().collect();
    let x: std::collections::HashSet<&String> = a.iter().collect();
    if x.is_empty() { 1.0 } else { x.iter().filter(|w| y.contains(*w)).count() as f64 / x.len() as f64 }
}

fn root(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// Why a take or line was left out.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Why {
    /// an earlier / weaker take of the passage clip `0` holds
    Retake {
        of: usize,
        take: usize,
        takes: usize,
        cut_off: bool,
    },
    /// a line said again (better) in clip `0`
    Repeat {
        of: usize,
        cut_off: bool,
    },
    CutOff,
    Target,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    /// kept lines in cut order: (clip, line index)
    pub keep: Vec<(usize, usize)>,
    /// (clip, line) or whole clips (line = usize::MAX) with the reason
    pub dropped: Vec<(usize, usize, Why)>,
    /// clip -> (take number, takes) when it won over other takes
    pub takes: HashMap<usize, (usize, usize)>,
}

fn est(l: &Line, w: &[W]) -> f64 {
    // spoken time with pauses over 0.3 s cut back to 0.3 s (what pause removal leaves)
    let mut d = 0.0;
    for i in l.a..l.b {
        d += w[i].e - w[i].s;
        if i + 1 < l.b {
            d += (w[i + 1].s - w[i].e).clamp(0.0, 0.3);
        }
    }
    d + 0.2
}

/// The cut: which lines of which clips, in what order. `words[c]` = clip c's transcript words.
pub(crate) fn plan(words: &[Vec<W>], best_takes: bool, story: bool, target: Option<f64>) -> (Plan, Vec<Vec<Line>>) {
    let mut pl = Plan::default();
    let mut ls: Vec<Vec<Line>> = Vec::new();
    for w in words {
        ls.push(lines(w).0);
    }
    let n = words.len();
    let mut gone = vec![false; n];
    let mut off: Vec<Vec<bool>> = ls.iter().map(|l| vec![false; l.len()]).collect();
    let speaks: Vec<bool> = ls.iter().map(|l| l.iter().map(|x| x.norm.len()).sum::<usize>() >= 3).collect();
    let cont: Vec<Vec<String>> = ls.iter().map(|l| content(&l.iter().flat_map(|x| x.norm.clone()).collect::<Vec<_>>())).collect();
    let first: Vec<Vec<String>> = ls.iter().map(|l| l.first().map(|x| content(&x.norm)).unwrap_or_default()).collect();
    // 0 opens the video, 2 closes it, 1 anything else (from the clip's first line)
    let role: Vec<u8> = ls
        .iter()
        .map(|l| {
            let t = l.first().map(|x| x.text.as_str()).unwrap_or("");
            if has_cue(t, OPENING) {
                0
            } else if has_cue(t, CLOSING) {
                2
            } else {
                1
            }
        })
        .collect();
    // line groups: the same line said more than once (any clip)
    let keys: Vec<(usize, usize)> = (0..n).flat_map(|c| (0..ls[c].len()).map(move |i| (c, i))).filter(|&(c, i)| ls[c][i].norm.len() >= 4).collect();
    let mut lp: Vec<usize> = (0..keys.len()).collect();
    for x in 0..keys.len() {
        for y in x + 1..keys.len() {
            let (a, b) = (&ls[keys[x].0][keys[x].1], &ls[keys[y].0][keys[y].1]);
            if same_line(&a.norm, &b.norm) {
                let (rx, ry) = (root(&mut lp, x), root(&mut lp, y));
                lp[ry] = rx;
            }
        }
    }
    let mut lgroup: HashMap<(usize, usize), usize> = HashMap::new();
    for k in 0..keys.len() {
        let r = root(&mut lp, k);
        lgroup.insert(keys[k], r);
    }
    let lsize = |g: usize, lgroup: &HashMap<(usize, usize), usize>| lgroup.values().filter(|x| **x == g).count();
    // clip anchors: where the passage a clip holds was first said
    let mut anchor: Vec<usize> = (0..n).collect();
    if best_takes {
        // passage takes: clips that open alike and say mostly the same things are takes of one passage
        let mut cp: Vec<usize> = (0..n).collect();
        for i in 0..n {
            for j in i + 1..n {
                if !speaks[i] || !speaks[j] || first[i].len() < 2 || first[j].len() < 2 {
                    continue;
                }
                let same_first = matches!((lgroup.get(&(i, 0)), lgroup.get(&(j, 0))), (Some(a), Some(b)) if a == b);
                let (small, big) = if cont[i].len() <= cont[j].len() { (i, j) } else { (j, i) };
                let cov = covered(&cont[small], &cont[big]);
                let jac = jaccard(&first[i], &first[j]);
                // an opening and a closing are never takes of each other; two openings (or two closings)
                // are when they share a little; other passages need to open alike and say the same
                let take = match (role[i], role[j]) {
                    (0, 2) | (2, 0) => false,
                    (a, b) if a == b && a != 1 => jac >= 0.3 || cov >= 0.5,
                    _ => (same_first && cov >= 0.5) || (jac >= 0.45 && cov >= 0.6),
                };
                if take {
                    let (ri, rj) = (root(&mut cp, i), root(&mut cp, j));
                    cp[rj] = ri;
                }
            }
        }
        let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for c in 0..n {
            if speaks[c] {
                let r = root(&mut cp, c);
                groups.entry(r).or_default().push(c);
            }
        }
        for g in groups.values().filter(|g| g.len() > 1) {
            let size = |c: usize| cont[c].len();
            let max = g.iter().map(|&c| size(c)).max().unwrap_or(0);
            let ends = |c: usize| ls[c].last().is_some_and(|l| l.complete);
            // flubs: lines cut off, and lines said again within the clip
            let flubs = |c: usize| {
                let mut seen = Vec::new();
                let mut f = 0;
                for (i, l) in ls[c].iter().enumerate() {
                    if !l.complete {
                        f += 1;
                    }
                    if let Some(gid) = lgroup.get(&(c, i)) {
                        if seen.contains(gid) {
                            f += 1;
                        }
                        seen.push(*gid);
                    }
                }
                f
            };
            let cands: Vec<usize> = g.iter().copied().filter(|&c| size(c) * 10 >= max * 7).collect();
            let pick = cands
                .iter()
                .copied()
                .filter(|&c| ends(c))
                .min_by_key(|&c| (flubs(c), std::cmp::Reverse(c)))
                .or_else(|| cands.iter().copied().max())
                .unwrap_or(g[0]);
            let k = g.iter().position(|&c| c == pick).unwrap_or(0);
            pl.takes.insert(pick, (k + 1, g.len()));
            anchor[pick] = g[0];
            for (t, &c) in g.iter().enumerate() {
                if c != pick {
                    gone[c] = true;
                    pl.dropped.push((c, usize::MAX, Why::Retake { of: pick, take: t + 1, takes: g.len(), cut_off: !ends(c) }));
                }
            }
        }
        // repeated lines among what is left: the best take of each line stays
        let mut by: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        for (&(c, i), &g) in &lgroup {
            if !gone[c] && lsize(g, &lgroup) > 1 {
                by.entry(g).or_default().push((c, i));
            }
        }
        for v in by.values_mut().filter(|v| v.len() > 1) {
            v.sort();
            let max = v.iter().map(|&(c, i)| ls[c][i].norm.len()).max().unwrap_or(0);
            let best = v
                .iter()
                .copied()
                .filter(|&(c, i)| ls[c][i].norm.len() * 10 >= max * 9)
                .min_by_key(|&(c, i)| (!ls[c][i].complete, ls[c][i].fillers, std::cmp::Reverse((c, i))))
                .unwrap_or(v[v.len() - 1]);
            for &(c, i) in v.iter() {
                if (c, i) != best {
                    off[c][i] = true;
                    pl.dropped.push((c, i, Why::Repeat { of: best.0, cut_off: !ls[c][i].complete }));
                }
            }
            // a clip that opens with a retaken line (6+ words) sits where that line was first said
            let opens = (0..ls[best.0].len()).find(|&i| !off[best.0][i]) == Some(best.1);
            if let (Some(&(c, _)), true) = (v.first(), opens && ls[best.0][best.1].norm.len() >= 6) {
                anchor[best.0] = anchor[best.0].min(c);
            }
        }
    }
    // a clip's last line, cut off mid-sentence, goes
    for c in 0..n {
        if gone[c] {
            continue;
        }
        if let Some(i) = (0..ls[c].len()).rev().find(|&i| !off[c][i]) {
            let l = &ls[c][i];
            let cut = !l.complete && !l.text.trim_end().ends_with(['.', '?', '!']);
            if cut && ls[c].iter().enumerate().any(|(k, _)| k != i && !off[c][k]) {
                off[c][i] = true;
                pl.dropped.push((c, i, Why::CutOff));
            }
        }
    }
    // order: an opening first, a closing last, else where the passage was first said
    let mut order: Vec<usize> = (0..n).filter(|&c| !gone[c] && speaks[c] && off[c].iter().any(|o| !o)).collect();
    if story {
        let kept_text = |c: usize, last: bool| {
            let mut it = (0..ls[c].len()).filter(|&i| !off[c][i]);
            let i = if last { it.next_back() } else { it.min() };
            i.map(|i| ls[c][i].text.clone()).unwrap_or_default()
        };
        let rank = |c: usize| {
            if has_cue(&kept_text(c, false), CLOSING) || has_cue(&kept_text(c, true), CLOSING) {
                2
            } else if has_cue(&kept_text(c, false), OPENING) && anchor[c] * 3 < n.max(1) {
                0
            } else {
                1
            }
        };
        order.sort_by_key(|&c| (rank(c), anchor[c], c));
    }
    let mut keep: Vec<(usize, usize)> = order.iter().flat_map(|&c| (0..ls[c].len()).filter(|&i| !off[c][i]).map(move |i| (c, i)).collect::<Vec<_>>()).collect();
    // the cut ends on a finished line
    while keep.len() > 1 && keep.last().is_some_and(|&(c, i)| !ls[c][i].complete) {
        let Some((c, i)) = keep.pop() else { break };
        pl.dropped.push((c, i, Why::CutOff));
    }
    if let Some(t) = target {
        // first each clip loses lines from its end (its first line, the topic, stays; the closing clip
        // keeps its last line too), the longest clip first; then whole middle clips go, the least
        // informative per second first (rarer words count more)
        let d = |k: &(usize, usize)| est(&ls[k.0][k.1], &words[k.0]);
        let mut total: f64 = keep.iter().map(d).sum();
        let last_clip = keep.last().map(|k| k.0);
        let first_clip = keep.first().map(|k| k.0);
        while total > t {
            let mut best: Option<(f64, usize)> = None;
            for c in order.iter().copied() {
                let idx: Vec<usize> = (0..keep.len()).filter(|&k| keep[k].0 == c).collect();
                // a clip's opening lines up to 6 words stay ("But let me know." alone says nothing)
                let mut words_in = 0;
                let lead = idx.iter().take_while(|&&k| {
                    let more = words_in < 6;
                    words_in += ls[keep[k].0][keep[k].1].norm.len();
                    more
                });
                let floor = lead.count().max(1) + usize::from(Some(c) == last_clip);
                if idx.len() <= floor {
                    continue;
                }
                let cand = if Some(c) == last_clip { idx[idx.len() - 2] } else { idx[idx.len() - 1] };
                let len: f64 = idx.iter().map(|&k| d(&keep[k])).sum();
                if best.is_none_or(|b| len > b.0) {
                    best = Some((len, cand));
                }
            }
            let Some((_, k)) = best else { break };
            total -= d(&keep[k]);
            let (c, i) = keep.remove(k);
            pl.dropped.push((c, i, Why::Target));
        }
        if total > t {
            let mut freq: HashMap<String, usize> = HashMap::new();
            for &(c, i) in &keep {
                for w in content(&ls[c][i].norm) {
                    *freq.entry(w).or_default() += 1;
                }
            }
            let value = |c: usize, i: usize| content(&ls[c][i].norm).iter().map(|w| 1.0 / freq[w] as f64).sum::<f64>();
            let mut mids: Vec<(f64, usize)> = order
                .iter()
                .copied()
                .filter(|&c| Some(c) != first_clip && Some(c) != last_clip)
                .filter_map(|c| {
                    let ks: Vec<&(usize, usize)> = keep.iter().filter(|k| k.0 == c).collect();
                    let len: f64 = ks.iter().map(|k| d(k)).sum();
                    (len > 0.0).then(|| (ks.iter().map(|k| value(k.0, k.1)).sum::<f64>() / len, c))
                })
                .collect();
            mids.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, c) in mids {
                if total <= t {
                    break;
                }
                let ks: Vec<usize> = (0..keep.len()).rev().filter(|&k| keep[k].0 == c).collect();
                for k in ks {
                    total -= d(&keep[k]);
                    let (c, i) = keep.remove(k);
                    pl.dropped.push((c, i, Why::Target));
                }
            }
        }
    }
    pl.keep = keep;
    pl.dropped.sort_by_key(|d| (d.0, d.1));
    (pl, ls)
}

fn short_text(text: &str) -> String {
    let w: Vec<&str> = text.split_whitespace().collect();
    if w.len() <= 9 { w.join(" ") } else { format!("{} ... {}", w[..5].join(" "), w[w.len() - 3..].join(" ")) }
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let t0 = web_time::Instant::now();
    if let Some(k) = p.as_object().into_iter().flat_map(|o| o.keys()).find(|k| {
        !matches!(k.as_str(), "items" | "paths" | "transcripts" | "target" | "aspect" | "keep" | "order" | "removePauses" | "removeFillers" | "name" | "finish")
    }) {
        return Err(bad(
            CMD,
            format!("unknown parameter `{k}` (items, paths, transcripts, target, aspect, keep, order, removePauses, removeFillers, name, finish)"),
        ));
    }
    let best_takes = match str_p(p, "keep") {
        None | Some("bestTakes") => true,
        Some("all") => false,
        Some(o) => return Err(bad(CMD, format!("keep `{o}`: bestTakes or all"))),
    };
    let story = match str_p(p, "order") {
        None | Some("story") => true,
        Some("source") => false,
        Some(o) => return Err(bad(CMD, format!("order `{o}`: story or source"))),
    };
    let size = match str_p(p, "aspect") {
        None => None,
        Some("9:16") => Some((1080, 1920)),
        Some("16:9") => Some((1920, 1080)),
        Some("1:1") => Some((1080, 1080)),
        Some("4:5") => Some((1080, 1350)),
        Some("4:3") => Some((1440, 1080)),
        Some(a) => return Err(bad(CMD, format!("aspect `{a}`: 9:16, 16:9, 1:1, 4:5 or 4:3"))),
    };
    let target = p.get("target").and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);
    let mut ids: Vec<ItemId> = p.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64).map(ItemId).collect();
    if let Some(paths) = p.get("paths").and_then(Value::as_array) {
        let abs: Vec<String> = paths
            .iter()
            .filter_map(Value::as_str)
            .map(|x| std::fs::canonicalize(x).map(|c| c.to_string_lossy().into_owned()).unwrap_or_else(|_| x.to_string()))
            .collect();
        if !abs.is_empty() {
            let r = s.execute("file.import", json!({"paths": abs}))?;
            ids.extend(r["items"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(ItemId));
            if let Some(e) = r["errors"].as_array().filter(|e| !e.is_empty()) {
                return Err(bad(CMD, format!("could not import: {}", Value::Array(e.clone()))));
            }
        }
    }
    if ids.is_empty() {
        return Err(bad(CMD, "give `items` (media item ids) or `paths` (files or folders)"));
    }
    // media in order; transcripts given as files are attached first (transcript.import)
    let spec = p.get("transcripts").cloned().unwrap_or(Value::Null);
    let mut media: Vec<(ItemId, String, f64, MediaKind)> = Vec::new();
    let mut files = Vec::new();
    for id in ids {
        let Some(item) = s.project.item(id) else { return Err(bad(CMD, format!("no item {}", id.0))) };
        let Some(m) = item.as_media() else { continue };
        let path = match &m.media {
            assembly_project::MediaRef::File { path } => path.clone(),
            _ => String::new(),
        };
        // none given and none attached: a transcript file next to the clip, else the app's footage analysis
        let analysed = || {
            (spec.is_null() && !s.project.transcripts.contains_key(&id))
                .then(|| crate::edit_list::sidecar_transcript(&path).or_else(|| analysis_transcript(&path, &item.name)))
                .flatten()
        };
        if let Some(f) = transcript_for(&spec, &item.name, &path).filter(|f| f.is_file()).or_else(analysed) {
            files.push(json!({"item": id.0, "path": f.to_string_lossy()}));
        }
        media.push((id, item.name.clone(), m.info.duration.seconds(), m.info.kind));
    }
    if !files.is_empty() {
        s.execute("transcript.import", json!({"files": files}))?;
    }
    let mut talk: Vec<usize> = Vec::new();
    let mut words: Vec<Vec<W>> = Vec::new();
    let mut broll = Vec::new();
    for (k, (id, name, dur, kind)) in media.iter().enumerate() {
        let w: Vec<W> = s.project.transcripts.get(id).map(|t| from_project(t).words.into_iter().filter(|w| w.s < dur + 0.5).collect()).unwrap_or_default();
        let still = *kind == MediaKind::Still;
        if still || w.len() < 3 {
            let hint = if still {
                "photo".to_string()
            } else if w.is_empty() {
                "no speech".to_string()
            } else {
                format!("{} word(s) only", w.len())
            };
            broll.push(json!({"item": id.0, "name": name, "duration": if still { Value::Null } else { json!(r2(*dur)) }, "hint": hint}));
            continue;
        }
        talk.push(k);
        words.push(w);
    }
    if words.is_empty() {
        return Err(bad(CMD, "no clip has a transcript: give `transcripts` (a folder of <clip name>.json, or {clip name: file}) or transcript.import first"));
    }
    let (pl, ls) = plan(&words, best_takes, story, target);
    if pl.keep.is_empty() {
        return Err(bad(CMD, "nothing left to keep (every line was a fragment or a retake)"));
    }
    // segments: runs of lines next to each other in one clip
    let mut segs: Vec<(usize, usize, usize)> = Vec::new(); // (clip, first line, last line)
    for &(c, i) in &pl.keep {
        match segs.last_mut() {
            Some(sg) if sg.0 == c && sg.2 + 1 == i => sg.2 = i,
            _ => segs.push((c, i, i)),
        }
    }
    let ranges: Vec<(ItemId, f64, f64)> = segs
        .iter()
        .map(|&(c, a, b)| {
            let w = &words[c];
            let (la, lb) = (&ls[c][a], &ls[c][b]);
            let prev = if la.a > 0 { w[la.a - 1].e } else { 0.0 };
            let next = w.get(lb.b).map_or(media[talk[c]].2, |x| x.s);
            ((media[talk[c]].0), (la.s - 0.12).max(prev).max(0.0), (lb.e + 0.2).min(next).min(media[talk[c]].2))
        })
        .collect();
    let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| "Rough Cut".into());
    let mut fp = json!({
        "keep": ranges.iter().map(|(i, a, b)| json!({"item": i.0, "start": a, "end": b})).collect::<Vec<_>>(),
        "name": name,
        "removePauses": p.get("removePauses").cloned().unwrap_or(json!(true)),
        "removeFillers": p.get("removeFillers").cloned().unwrap_or(json!(true)),
    });
    if let Some((w, h)) = size {
        fp["width"] = json!(w);
        fp["height"] = json!(h);
    }
    let r = s.execute("sequence.fromTranscript", fp)?;
    let seq = r["sequence"].clone();
    // fill the frame
    let v1: Vec<(u64, u64, f64, f64, f64)> = s
        .active_sequence()
        .and_then(|q| q.video_tracks.first())
        .map(|t| t.items.iter().map(|c| (c.id.0, c.item.0, c.start.seconds(), c.end().seconds(), c.source_in.seconds())).collect())
        .unwrap_or_default();
    if !v1.is_empty() {
        let _ = s.execute("clip.fillFrame", json!({"clips": v1.iter().map(|c| c.0).collect::<Vec<_>>()}));
    }
    // where each segment landed (pause cuts split it into several clips)
    let seg_lines: Vec<String> = segs
        .iter()
        .zip(&ranges)
        .enumerate()
        .map(|(k, (&(c, a, b), &(item, ra, rb)))| {
            let on: Vec<&(u64, u64, f64, f64, f64)> = v1.iter().filter(|x| x.1 == item.0 && x.4 < rb - 0.01 && x.4 + (x.3 - x.2) > ra + 0.01).collect();
            let (st, en) = (on.iter().map(|x| x.2).fold(f64::MAX, f64::min), on.iter().map(|x| x.3).fold(0.0, f64::max));
            let text: String = ls[c][a..=b].iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
            let take = pl.takes.get(&c).map(|(t, n)| format!(" take {t}/{n}")).unwrap_or_default();
            format!(
                "#{} {}-{} item {} {}@{:.1}-{:.1} \"{}\"{}",
                k + 1,
                ts(if on.is_empty() { 0.0 } else { st }),
                ts(en),
                item.0,
                media[talk[c]].1,
                ra,
                rb,
                short_text(&text),
                take
            )
        })
        .collect();
    let seg_of = |c: usize| segs.iter().position(|sg| sg.0 == c).map(|k| format!("#{}", k + 1)).unwrap_or_else(|| media[talk[c]].1.clone());
    let mut dropped: Vec<String> = Vec::new();
    for (c, i, why) in &pl.dropped {
        let (id, name, ..) = &media[talk[*c]];
        let (span, text) = if *i == usize::MAX {
            let w = &words[*c];
            (format!("{:.1}-{:.1}", w[0].s, w[w.len() - 1].e), w.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" "))
        } else {
            let l = &ls[*c][*i];
            (format!("{:.1}-{:.1}", l.s, l.e), l.text.clone())
        };
        let reason = match why {
            Why::Retake { of, take, takes, cut_off } => format!("take {take}/{takes} of {}{}", seg_of(*of), if *cut_off { ", cut off" } else { "" }),
            Why::Repeat { of, cut_off } => format!("said again in {}{}", seg_of(*of), if *cut_off { ", cut off" } else { "" }),
            Why::CutOff => "cut off".into(),
            Why::Target => "over target".into(),
        };
        dropped.push(format!("item {} {name}@{span} \"{}\": {reason}", id.0, short_text(&text)));
    }
    let nd = dropped.len();
    dropped.truncate(40);
    if nd > 40 {
        dropped.push(format!("+{} more", nd - 40));
    }
    let mut out = json!({
        "sequence": seq,
        "duration": r["duration"],
        "segments": seg_lines,
        "dropped": dropped,
    });
    if !broll.is_empty() {
        out["broll"] = json!(broll);
    }
    if let Some(t) = target {
        out["target"] = json!(t);
    }
    let mut findings: Vec<Value> = Vec::new();
    if p.get("finish").and_then(Value::as_bool) == Some(true) {
        let preset = if size.is_some_and(|(w, h)| h > w) { "vertical" } else { "subtitle" };
        match s.execute("transcript.createCaptions", json!({"preset": preset})) {
            Ok(c) => out["captions"] = c["captions"].clone(),
            Err(e) => findings.push(json!(format!("Captions: not made ({e})"))),
        }
    }
    if let Ok(qc) = s.execute("qc.sequence", json!({})) {
        findings.extend(qc["findings"].as_array().into_iter().flatten().take(10).cloned());
    }
    out["findings"] = json!(findings);
    let steps = ls.iter().filter(|l| !l.is_empty()).count() >= 6 && pl.takes.is_empty();
    out["next"] = json!(format!(
        "review the lines above; swap a take: sequence.editList, then sequence.applyEditList with that row's item and in changed (keep its clip id){}; finish in one call each: {}a hook/title in the first 2 s, {}an end card on the last line{}",
        if out.get("broll").is_some() { "; b-roll on V2: timeline.placeMany [{item, track: \"V2\", seconds, durationSeconds, fit: \"fill\"}]" } else { "" },
        if out.get("captions").is_some() { "" } else { "captions (transcript.createCaptions), " },
        if steps { "a label card per step / ingredient as it appears, " } else { "" },
        if target.is_none() { "; `target` seconds tightens the cut" } else { "" }
    ));
    out["seconds"] = json!((t0.elapsed().as_secs_f64() * 10.0).round() / 10.0);
    Ok(out)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Rough Cut From Takes",
        menu: &[],
        shortcut: None,
        params: r##"{"items":[itemId]?,"paths":[str]? (files or folders; imported first),"transcripts":str (a folder of <clip name>.json, or one file)|{"<clip file name or stem>":"t.json"}? (else each item's attached transcript, else the transcript from the app's footage analysis of its folder),"target":seconds?,"aspect":"9:16"|"16:9"|"1:1"|"4:5"|"4:3"? (default: the first clip's),"keep":"bestTakes"|"all"?,"order":"story"|"source"?,"removePauses":seconds|false? (default: the pause rules by class, see sequence.fromTranscript),"removeFillers":bool|[str]? (default true),"name":str?,"finish":bool? (also captions)} -> {sequence, duration, segments:["#n start-end item id name@in-out \"first words ... last words\" take k/n"], dropped:["item id name@in-out \"...\": reason"], broll?:[{item,name,duration,hint}] (clips with no speech, photos: not placed), captions?, findings, next}; best take per line (complete, no restart, fewest fillers, later wins ties), repeats and cut-off lines dropped, an opening line first and a closing line last, pauses/fillers cut, frame filled; with target each clip loses lines from its end first (its opening line stays; the closing keeps its last line), then whole middle clips go, the least informative first; a new sequence opens"##,
        enabled: always,
        run,
        journal: true,
    }]
}

#[cfg(test)]
#[path = "rough_cut_tests.rs"]
mod tests;
