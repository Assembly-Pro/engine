//! Review checks: what the AI checks before the user watches (review-vision-20261120.md, "AI flags are already
//! marked"). `review.checks.run` looks at the sequence and stores what it finds as [`ReviewFlag`]s
//! (`review.flags.*` lists and marks them).
//!
//! Deterministic checks, from stored data only:
//! - **Name**: caption and graphic words close to a known name (the project's show, transcript speakers, the
//!   sequence name) but spelled differently ("Nortwind" vs "Northwind", "Riviera" vs "Rivera").
//! - **Image**: a picture (a still clip, or an image inside a graphic) whose source record says it came from a
//!   third party, with no credit on screen while it shows, or whose record limits its use ("internal test only").
//!   Source records are `sources.json` manifests next to the file (or up to two folders above it), the format the
//!   b-roll fetchers write: `{assets:[{path, provider, title, source_page, attribution, usage, license, author}]}`.
//!   Without a record, a still whose file name names a stock or wiki site counts as third party.
//! - **Number**: numbers on graphics (2,000,000+, $40, 23%) with no source line on screen and no `source` field
//!   on the graphic. A line that only credits the graphic's own picture ("Source: Esri, ...") is not a source.
//!
//! The optional AI pass (one request per run, only when an Anthropic API key is set) picks claims about named
//! people and companies, and cuts that may have removed meaning, from lists this module builds. It answers with
//! ids and verbatim quotes only; every word a flag shows is rendered here from stored facts (repo hard rule 3).
//! It runs on a worker thread; `review.checks.poll` adds its flags when it is back.
//!
//! Each finding has a stable `key`, so running again updates the flag instead of adding a second one. A flag the
//! user marked (fix / ok) is never changed; an open flag whose finding is gone is removed; hand-added flags (no
//! key) are left alone. The run is recorded on the sequence item (`appa.checks`), so Review runs the checks by
//! itself once per version.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use assembly_media::MediaKind;
use assembly_motion_engine as ec;
use assembly_project::{FlagState, ItemId, ItemKind, MediaRef, NoteTarget, ReviewFlag, Sequence};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, has_seq, u64_p};
use crate::{Result, Session};

/// Sequence item metadata holding the last run: `{"version","ranAt","found","ai","aiNote"}`.
pub const RUN_KEY: &str = "appa.checks";
const MAX_FINDINGS: usize = 400;
const MAX_MANIFEST: u64 = 8 * 1024 * 1024;
const MAX_AI_CAPTIONS: usize = 900;
const MAX_AI_CUTS: usize = 80;
const AI_PREFIX: &str = "ai:";

/// The AI pass behind a trait, so tests use a fake. `ask` gets `{system, prompt}` and returns the parsed JSON reply.
pub trait ReviewAi: Send {
    fn ask(&self, request: &Value) -> std::result::Result<Value, String>;
}

/// What one check found, before it becomes a flag.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub key: String,
    pub at: Tick,
    pub on: Option<NoteTarget>,
    pub kind: &'static str,
    pub check: String,
    pub facts: BTreeMap<String, String>,
}

fn facts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
}

/// The flag's `reason`, rendered from its facts by fixed templates. Nothing else writes reason text.
pub fn reason(f: &BTreeMap<String, String>) -> String {
    let g = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
    match g("rule") {
        "name" => format!("\u{201c}{}\u{201d} is close to \u{201c}{}\u{201d}, the {}. Check the spelling.", g("found"), g("expected"), g("source")),
        "image" => {
            let mut out = Vec::new();
            if g("credit") == "none" {
                out.push(format!("{} image with no credit on screen.", g("provider")));
                out.push(match g("license") {
                    "" => "No license is recorded for it, so it may need one.".to_string(),
                    l => format!("Its license ({l}) asks for one."),
                });
            }
            if !g("usage").is_empty() {
                out.push(format!("Its source record says \u{201c}{}\u{201d}.", g("usage")));
            }
            out.join(" ")
        }
        "number" => "No published source is attached to this number.".into(),
        "claim" => format!("This names {}. Check the claim against a source: \u{201c}{}\u{201d}", g("entity"), g("quote")),
        "cut" => format!("A cut here removed {}\u{2019}s words: \u{201c}{}\u{201d}", g("speaker"), g("removed")),
        _ => String::new(),
    }
}

// ------------------------------------------------------------------------------------------------ what is shown

/// One thing on the picture over a stretch of the sequence: a caption, a graphic or a picture clip.
struct Shown {
    start: Tick,
    end: Tick,
    on: NoteTarget,
    /// A caption (speech), not a graphic.
    caption: bool,
    /// Graphic (or still) name for the flag's check line.
    label: String,
    texts: Vec<(Tick, String)>,
    images: Vec<(Tick, String)>,
    /// The graphic's item carries a `source` field.
    has_source_field: bool,
}

fn clip_target(it: &assembly_project::TrackItem) -> NoteTarget {
    NoteTarget::Clip { id: it.id.0, name: it.name.clone() }
}

/// Sequence time of a layer starting at comp time `inp` inside clip `it`.
fn layer_at(it: &assembly_project::TrackItem, inp: i64) -> Tick {
    let speed = if it.speed > 0.0 { it.speed } else { 1.0 };
    let off = ((inp - it.source_in.0).max(0) as f64 / speed) as i64;
    Tick(it.start.0.saturating_add(off).min(it.end().0.saturating_sub(1)).max(it.start.0))
}

fn shown(s: &Session, q: &Sequence) -> Vec<Shown> {
    let mut out = Vec::new();
    for tr in q.caption_tracks.iter().filter(|t| t.enabled) {
        for c in &tr.captions {
            out.push(Shown {
                start: c.start,
                end: c.end(),
                on: NoteTarget::Caption { id: c.id.0, name: crate::revisions::caption_name(&c.text) },
                caption: true,
                label: String::new(),
                texts: vec![(c.start, c.text.clone())],
                images: Vec::new(),
                has_source_field: false,
            });
        }
    }
    for tr in q.video_tracks.iter().filter(|t| t.enabled) {
        for it in tr.items.iter().filter(|i| i.enabled) {
            let mut sh = Shown {
                start: it.start,
                end: it.end(),
                on: clip_target(it),
                caption: false,
                label: it.name.clone(),
                texts: Vec::new(),
                images: Vec::new(),
                has_source_field: s
                    .project
                    .item(it.item)
                    .is_some_and(|i| i.metadata.iter().any(|(k, v)| matches!(k.as_str(), "source" | "appa.source") && !v.trim().is_empty())),
            };
            if let Some(g) = s.project.podcast_graphics.get(&it.item) {
                let Ok(p) = crate::podcast_composition::decode(&g.project, g.comp) else { continue };
                for (cid, comp) in p.comps() {
                    let root = cid.0 == g.comp;
                    for l in comp.layers.iter().filter(|l| l.switches.video) {
                        let at = if root { layer_at(it, l.in_point.0) } else { it.start };
                        if let Some(t) = l.props.prop("text/sourceText").and_then(|p| p.value.as_text()) {
                            sh.texts.push((at, t.text.clone()));
                        }
                        if let ec::project::LayerSource::Footage { item } = &l.source
                            && let Some(ec::project::ItemKind::Footage(f)) = p.item(*item).map(|i| &i.kind)
                        {
                            sh.images.push((at, f.path.clone()));
                        }
                    }
                }
            } else {
                match s.project.item(it.item).map(|i| &i.kind) {
                    Some(ItemKind::Graphic { .. }) => {
                        for e in it.effects.iter().filter(|e| e.enabled) {
                            if e.effect == assembly_project::graphic::TEXT_LAYER
                                && let Some(assembly_project::ParamValue::Text(t)) = e.params.get("text").map(|p| p.value_at(Tick::ZERO))
                            {
                                sh.texts.push((it.start, t));
                            }
                        }
                        for m in assembly_project::graphic::media_items(&it.effects) {
                            if let Some(path) = file_of(s, m) {
                                sh.images.push((it.start, path));
                            }
                        }
                    }
                    Some(ItemKind::Media(m)) => {
                        if let MediaRef::File { path } = &m.media
                            && matches!(m.info.kind, MediaKind::Still | MediaKind::Movie | MediaKind::ImageSequence)
                        {
                            sh.images.push((it.start, path.clone()));
                        }
                    }
                    _ => {}
                }
            }
            if !sh.texts.is_empty() || !sh.images.is_empty() {
                out.push(sh);
            }
        }
    }
    out
}

fn file_of(s: &Session, item: ItemId) -> Option<String> {
    match &s.project.item(item)?.kind {
        ItemKind::Media(m) => match &m.media {
            MediaRef::File { path } => Some(path.clone()),
            MediaRef::Generator(_) => None,
        },
        _ => None,
    }
}

fn short(text: &str, n: usize) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > n { format!("{}\u{2026}", line.chars().take(n).collect::<String>()) } else { line }
}

fn check_line(sh: &Shown, text: &str) -> String {
    if sh.caption { format!("Caption: \u{201c}{}\u{201d}", short(text, 48)) } else { format!("{}: \u{201c}{}\u{201d}", sh.label, short(text, 48)) }
}

// ------------------------------------------------------------------------------------------------ names

/// A known spelling and where it came from (the flag says which).
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub name: String,
    pub source: String,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || c == '-'))
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .map(|w| w.strip_suffix("'s").or_else(|| w.strip_suffix("\u{2019}s")).unwrap_or(w))
        .filter(|w| !w.is_empty())
}

fn capitalized(w: &str) -> bool {
    w.chars().next().is_some_and(char::is_uppercase)
}

/// Words the transcripts and captions also use in lower case: ordinary words, not names.
fn vocabulary(s: &Session, q: &Sequence) -> HashSet<String> {
    let mut v = HashSet::new();
    let mut add = |w: &str| {
        if w.chars().next().is_some_and(char::is_lowercase) {
            v.insert(w.to_lowercase());
        }
    };
    for t in s.project.transcripts.values() {
        for w in &t.words {
            words(&w.text).for_each(&mut add);
        }
    }
    for tr in &q.caption_tracks {
        for c in &tr.captions {
            words(&c.text).for_each(&mut add);
        }
    }
    v
}

/// "northwind" / "open-road-pod" as a name: "Northwind" / "Open Road Pod".
fn show_display(key: &str) -> String {
    key.split('-')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The names the project knows, each word on its own: its show, the transcript speakers (and caption speakers),
/// and proper-looking words of the sequence name (capitalized, at least 4 letters, never used in lower case).
pub fn known_names(s: &Session, seq: ItemId, vocab: &HashSet<String>) -> Vec<Known> {
    let mut out: Vec<Known> = Vec::new();
    let mut add = |name: &str, source: &str| {
        for w in words(name) {
            if w.chars().count() >= 3 && !out.iter().any(|k| k.name.eq_ignore_ascii_case(w)) {
                out.push(Known { name: w.to_string(), source: source.to_string() });
            }
        }
    };
    if let Some(show) = crate::workflow::show_library::current_show(s) {
        add(&show_display(&show), "show name in the project\u{2019}s show setting");
    }
    for t in s.project.transcripts.values() {
        for sp in &t.speakers {
            add(&sp.name, "speaker name in the transcript");
        }
    }
    if let Some(q) = s.project.sequence(seq) {
        for tr in &q.caption_tracks {
            for c in &tr.captions {
                if let Some(sp) = &c.speaker {
                    add(sp, "speaker name in the captions");
                }
            }
        }
    }
    if let Some(it) = s.project.item(seq) {
        let mut names = vec![it.name.clone()];
        names.extend(it.metadata.get("appa.edit").cloned());
        for n in names {
            for w in words(&n) {
                if w.chars().count() >= 4 && capitalized(w) && !vocab.contains(&w.to_lowercase()) {
                    add(w, "sequence name");
                }
            }
        }
    }
    out
}

/// How a word sounds, roughly: lower case, "ph" as "f", "ck" as "k", "y" as "i", "z" as "s", doubled letters once.
fn sound(w: &str) -> String {
    let w = w.to_lowercase().replace("ph", "f").replace("ck", "k").replace('y', "i").replace('z', "s");
    let mut out = String::new();
    for c in w.chars() {
        if !out.ends_with(c) {
            out.push(c);
        }
    }
    out
}

/// Damerau-Levenshtein (optimal string alignment) distance.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[a.len()][b.len()]
}

/// Whether `found` reads like a misspelling of `known`: same first letter, and it sounds the same, or is the
/// first part of it by sound (4+ letters), or is one letter off (two for words longer than 6).
pub fn near_miss(found: &str, known: &str) -> bool {
    let (f, k) = (found.to_lowercase(), known.to_lowercase());
    if f == k || k.chars().count() < 4 || f.chars().next() != k.chars().next() {
        return false;
    }
    let (sf, sk) = (sound(&f), sound(&k));
    if sf == sk || (sf.chars().count() >= 4 && sk.len() > sf.len() && sk.starts_with(&sf)) {
        return true;
    }
    let limit = if f.chars().count().max(k.chars().count()) <= 6 { 1 } else { 2 };
    distance(&f, &k) <= limit
}

fn name_findings(shown: &[Shown], known: &[Known], vocab: &HashSet<String>) -> Vec<Finding> {
    let mut out = Vec::new();
    for sh in shown {
        let mut seen = HashSet::new();
        for (at, text) in &sh.texts {
            for w in words(text) {
                let lower = w.to_lowercase();
                if w.chars().count() < 4 || !capitalized(w) || vocab.contains(&lower) || known.iter().any(|k| k.name.eq_ignore_ascii_case(w)) {
                    continue;
                }
                let Some(k) = known.iter().find(|k| near_miss(w, &k.name)) else { continue };
                if !seen.insert(lower.clone()) {
                    continue;
                }
                out.push(Finding {
                    key: format!("name:{}:{lower}", target_key(&sh.on)),
                    at: *at,
                    on: Some(sh.on.clone()),
                    kind: "Name",
                    check: check_line(sh, text),
                    facts: facts(&[("rule", "name"), ("found", w), ("expected", &k.name), ("source", &k.source)]),
                });
            }
        }
    }
    out
}

fn target_key(t: &NoteTarget) -> String {
    match t {
        NoteTarget::Clip { id, .. } => format!("clip:{id}"),
        NoteTarget::Caption { id, .. } => format!("caption:{id}"),
    }
}

// ------------------------------------------------------------------------------------------------ images

/// What a source record says about a picture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Provenance {
    pub provider: String,
    pub title: String,
    pub page: String,
    pub attribution: String,
    pub author: String,
    pub license: String,
    pub usage: String,
}

/// Source records near a file, read once per run.
#[derive(Default)]
struct Records {
    manifests: HashMap<PathBuf, Option<Value>>,
}

impl Records {
    fn manifest(&mut self, dir: &Path) -> Option<&Value> {
        self.manifests
            .entry(dir.to_path_buf())
            .or_insert_with(|| {
                let file = dir.join("sources.json");
                let meta = std::fs::metadata(&file).ok()?;
                if !meta.is_file() || meta.len() > MAX_MANIFEST {
                    return None;
                }
                serde_json::from_slice(&std::fs::read(file).ok()?).ok()
            })
            .as_ref()
    }

    /// The record for `path`: a `sources.json` entry in its folder or up to two folders above.
    fn of(&mut self, path: &str) -> Option<Provenance> {
        let file = Path::new(path);
        let mut dir = file.parent();
        for _ in 0..3 {
            let d = dir?;
            if let Some(m) = self.manifest(d) {
                let list = m["assets"].as_array().or_else(|| m.as_array());
                if let Some(e) = list.into_iter().flatten().find(|e| e["path"].as_str().is_some_and(|p| d.join(p) == file)) {
                    let g = |k: &str| e[k].as_str().unwrap_or("").trim().to_string();
                    let page = [g("source_page"), g("sourceUrl"), g("source_url"), g("image_url")].into_iter().find(|v| !v.is_empty()).unwrap_or_default();
                    let mut p = Provenance {
                        provider: [g("provider"), g("source")].into_iter().find(|v| !v.is_empty()).unwrap_or_default(),
                        title: g("title"),
                        page,
                        attribution: g("attribution"),
                        author: g("author"),
                        license: g("license"),
                        usage: g("usage"),
                    };
                    if p.provider.is_empty() {
                        p.provider = site_of(&p.page).unwrap_or_default();
                    }
                    return Some(p);
                }
            }
            dir = d.parent();
        }
        None
    }
}

const SITES: &[(&str, &str)] = &[
    ("wikimedia", "Wikimedia Commons"),
    ("wikipedia", "Wikipedia"),
    ("unsplash", "Unsplash"),
    ("pexels", "Pexels"),
    ("gettyimages", "Getty Images"),
    ("shutterstock", "Shutterstock"),
    ("alamy", "Alamy"),
    ("istock", "iStock"),
    ("flickr", "Flickr"),
];

fn site_of(text: &str) -> Option<String> {
    let t = text.to_lowercase();
    SITES.iter().find(|(k, _)| t.contains(k)).map(|(_, n)| (*n).to_string())
}

/// The provider's own word ("Wikimedia", "Esri", "Bing"): what a credit line names.
fn provider_word(p: &Provenance) -> Option<String> {
    words(&p.provider).find(|w| w.chars().count() >= 4 || w.chars().all(char::is_uppercase)).map(str::to_lowercase).filter(|w| w.chars().count() >= 3)
}

fn is_credit(text: &str, p: &Provenance) -> bool {
    let t = text.to_lowercase();
    ["\u{a9}", "(c) ", "credit", "photo:", "photo by", "image:", "image by", "courtesy"].iter().any(|k| t.contains(k))
        || provider_word(p).is_some_and(|w| words(&t).any(|x| x == w))
        || (!p.author.is_empty() && t.contains(&p.author.to_lowercase()))
        || (!p.attribution.is_empty() && t.contains(&p.attribution.to_lowercase()))
}

fn free_license(l: &str) -> bool {
    let l = l.to_lowercase();
    l.contains("cc0") || l.contains("public domain")
}

fn restricted(usage: &str) -> bool {
    let u = usage.to_lowercase();
    ["internal", "not for publi", "do not publish", "never publish", "not cleared"].iter().any(|k| u.contains(k))
}

/// Texts on screen at some point of `[a, b)`, from any caption or graphic.
fn texts_during(shown: &[Shown], a: Tick, b: Tick) -> impl Iterator<Item = &str> {
    shown.iter().filter(move |sh| sh.start < b && sh.end > a).flat_map(move |sh| sh.texts.iter().filter(move |(at, _)| *at < b).map(|(_, t)| t.as_str()))
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

fn image_findings(shown: &[Shown], records: &mut Records) -> Vec<Finding> {
    let mut out = Vec::new();
    for sh in shown {
        for (at, path) in &sh.images {
            let p = match records.of(path) {
                Some(p) => p,
                // No record: only a still whose file name names a stock or wiki site.
                None => match site_of(&file_name(path)) {
                    Some(site) if is_still(path) => Provenance { provider: site, ..Default::default() },
                    _ => continue,
                },
            };
            if p.provider.is_empty() && p.page.is_empty() {
                continue;
            }
            let needs_credit = !free_license(&p.license);
            let credited = texts_during(shown, *at, sh.end).any(|t| is_credit(t, &p));
            let limited = restricted(&p.usage);
            if (!needs_credit || credited) && !limited {
                continue;
            }
            let name = file_name(path);
            let title = p.title.strip_prefix("File:").unwrap_or(&p.title).to_string();
            let what = if title.is_empty() { name.clone() } else { title };
            out.push(Finding {
                key: format!("image:{}:{}", target_key(&sh.on), name.to_lowercase()),
                at: *at,
                on: Some(sh.on.clone()),
                kind: "Image",
                check: if sh.label.is_empty() || sh.label == name { format!("Image: {what}") } else { format!("{}: {what}", sh.label) },
                facts: facts(&[
                    ("rule", "image"),
                    ("provider", if p.provider.is_empty() { "Third-party" } else { &p.provider }),
                    ("credit", if needs_credit && !credited { "none" } else { "shown" }),
                    ("license", &p.license),
                    ("usage", if limited { &p.usage } else { "" }),
                    ("file", &name),
                    ("page", &p.page),
                    // What a credit line can say (the plan adds it from these, review_plan.rs).
                    ("attribution", &p.attribution),
                    ("author", &p.author),
                ]),
            });
        }
    }
    out
}

fn is_still(path: &str) -> bool {
    let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "tif" | "tiff" | "gif" | "heic" | "bmp")
}

// ------------------------------------------------------------------------------------------------ numbers

/// Numbers in `text` that state a quantity: grouped thousands (2,000,000), money ($40), percent (23%), a scale
/// word (3 million) or 5+ digits. Years (1800-2199) and small bare numbers are left out.
pub fn quantities(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let money = matches!(chars[i], '$' | '\u{20ac}' | '\u{a3}');
        let start = i;
        let mut j = if money { i + 1 } else { i };
        if j >= chars.len() || !chars[j].is_ascii_digit() || (start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '.')) {
            i += 1;
            continue;
        }
        let mut grouped = false;
        let mut digits = 0;
        while j < chars.len() {
            let c = chars[j];
            if c.is_ascii_digit() {
                digits += 1;
                j += 1;
            } else if (c == ',' || c == '.') && chars.get(j + 1).is_some_and(char::is_ascii_digit) {
                grouped |= c == ','
                    && chars.get(j + 1..j + 4).is_some_and(|g| g.iter().all(char::is_ascii_digit))
                    && !chars.get(j + 4).is_some_and(char::is_ascii_digit);
                j += 1;
            } else {
                break;
            }
        }
        let mut end = j;
        let mut percent = false;
        if chars.get(end) == Some(&'+') {
            end += 1;
        }
        // What follows, by index (lowercasing the rest can change its length: Turkish "İ" becomes two characters).
        let mut k = end;
        while chars.get(k).is_some_and(|c| c.is_whitespace()) {
            k += 1;
        }
        let word = |w: &str| chars.get(k..k + w.len()).is_some_and(|got| got.iter().zip(w.chars()).all(|(a, b)| a.to_ascii_lowercase() == b));
        if chars.get(k) == Some(&'%') {
            percent = true;
            end = k + 1;
        } else if word("percent") {
            percent = true;
            end = k + "percent".len();
        }
        let scaled = ["million", "billion", "trillion", "thousand"].iter().any(|w| word(w));
        let num: String = chars.get(start..end).unwrap_or_default().iter().collect::<String>().trim().to_string();
        let bare: String = num.chars().filter(char::is_ascii_digit).collect();
        let year = !money && !grouped && !percent && bare.len() == 4 && bare.parse::<u32>().is_ok_and(|y| (1800..2200).contains(&y));
        if !year && (money || grouped || percent || scaled || digits >= 5) {
            out.push(num);
        }
        i = end.max(start + 1);
    }
    out
}

fn is_source_line(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    t.starts_with("source")
        || t.starts_with("data:")
        || t.starts_with("data from")
        || t.contains("source:")
        || t.contains("sources:")
        || t.contains("according to")
}

fn number_findings(shown: &[Shown], records: &mut Records) -> Vec<Finding> {
    let mut out = Vec::new();
    for sh in shown.iter().filter(|sh| !sh.caption) {
        let pictures: Vec<Provenance> =
            shown.iter().filter(|o| o.start < sh.end && o.end > sh.start).flat_map(|o| o.images.iter()).filter_map(|(_, p)| records.of(p)).collect();
        // A source line counts unless all it does is credit a picture on screen (a map's tile credit).
        let sourced = |t: &str| is_source_line(t) && !pictures.iter().any(|p| is_credit(t, p));
        if sh.has_source_field || texts_during(shown, sh.start, sh.end).any(sourced) {
            continue;
        }
        let mut found: Vec<(Tick, &str, Vec<String>)> = Vec::new();
        for (at, text) in &sh.texts {
            if is_source_line(text) {
                continue;
            }
            let q = quantities(text);
            if !q.is_empty() {
                found.push((*at, text, q));
            }
        }
        // A chart without a source: one flag for the graphic, not one per axis label.
        if found.len() > 3 {
            let all: Vec<String> = found.iter().flat_map(|(_, _, q)| q.iter().cloned()).collect();
            let at = found.iter().map(|(at, ..)| *at).min().unwrap_or(sh.start);
            out.push(Finding {
                key: format!("number:{}", target_key(&sh.on)),
                at,
                on: Some(sh.on.clone()),
                kind: "Number",
                check: format!("{}: {} numbers ({}, ...)", sh.label, all.len(), all.iter().take(3).cloned().collect::<Vec<_>>().join(", ")),
                facts: facts(&[("rule", "number"), ("numbers", &all.join(", "))]),
            });
            continue;
        }
        for (at, text, q) in found {
            out.push(Finding {
                key: format!("number:{}:{}", target_key(&sh.on), q.join("|").to_lowercase()),
                at,
                on: Some(sh.on.clone()),
                kind: "Number",
                check: check_line(sh, text),
                facts: facts(&[("rule", "number"), ("numbers", &q.join(", ")), ("text", &short(text, 120))]),
            });
        }
    }
    out
}

// ------------------------------------------------------------------------------------------------ AI pass

const FILLERS: &[&str] = &["uh", "um", "uhm", "mhmm", "mm", "hmm", "ah", "er", "like", "yeah", "you", "know", "so", "okay", "ok", "right"];

/// A cut that removed spoken words: what the AI pass may pick from.
#[derive(Clone, Debug, PartialEq)]
pub struct CutCandidate {
    pub id: usize,
    pub at: Tick,
    /// (speaker, removed words) per speaker.
    pub removed: Vec<(String, String)>,
    pub before: String,
    pub after: String,
}

/// Cuts where the sequence skips words of a source transcript (3+ words that are not fillers).
pub fn cut_candidates(s: &Session, q: &Sequence) -> Vec<CutCandidate> {
    let seq_words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
    let mut by_item: BTreeMap<ItemId, Vec<usize>> = BTreeMap::new();
    for (i, w) in seq_words.iter().enumerate() {
        by_item.entry(w.item).or_default().push(i);
    }
    let mut raw: Vec<(Tick, String, String)> = Vec::new();
    for (item, idx) in &by_item {
        let Some(tr) = s.project.transcripts.get(item) else { continue };
        for pair in idx.windows(2) {
            let (a, b) = (&seq_words[pair[0]], &seq_words[pair[1]]);
            // Words skipped between two clips: the cut removed them (a speaker silent for a while still counts).
            if b.index <= a.index + 1 || a.clip == b.clip {
                continue;
            }
            let gone: Vec<&assembly_project::transcript::Word> = tr.words.get(a.index + 1..b.index).into_iter().flatten().collect();
            let content = gone.iter().filter(|w| !FILLERS.contains(&assembly_project::transcript::normalize_word(&w.text).as_str())).count();
            if content < 3 {
                continue;
            }
            let speaker = gone.first().and_then(|w| tr.speaker_name(w)).unwrap_or_default();
            let text = gone.iter().take(60).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            // The cut: the first clip of that track after the kept word whose source starts past the removed words.
            let gone_at = gone.first().map_or(Tick::ZERO, |w| w.start);
            let at = q
                .audio_tracks
                .get(b.track)
                .and_then(|t| t.items.iter().filter(|i| i.item == b.item && i.start > a.start && i.source_in >= gone_at).map(|i| i.start).min())
                .unwrap_or(b.start);
            raw.push((at, speaker, text));
        }
    }
    raw.sort_by_key(|r| r.0);
    let around = |t: Tick, before: bool| {
        let list: Vec<&str> = if before {
            seq_words.iter().filter(|w| w.end <= t).rev().take(10).map(|w| w.text.as_str()).collect::<Vec<_>>().into_iter().rev().collect()
        } else {
            seq_words.iter().filter(|w| w.start >= t).take(10).map(|w| w.text.as_str()).collect()
        };
        list.join(" ")
    };
    let mut out: Vec<CutCandidate> = Vec::new();
    for (at, speaker, text) in raw {
        match out.last_mut() {
            Some(c) if (at - c.at).0.abs() < TICKS_PER_SECOND / 2 => c.removed.push((speaker, text)),
            _ => out.push(CutCandidate { id: out.len() + 1, at, removed: vec![(speaker, text)], before: around(at, true), after: around(at, false) }),
        }
    }
    out
}

/// What the AI pass is sent with one run, kept to check its answer against.
#[derive(Clone, Debug, Default)]
pub struct AiInput {
    pub captions: Vec<(u64, Tick, String)>,
    pub cuts: Vec<CutCandidate>,
}

const AI_SYSTEM: &str = "You review a video edit before a person watches it. Answer with one JSON object and nothing else: \
{\"claims\":[{\"caption\":<caption id>,\"entity\":\"<company or person named, copied exactly from the caption>\",\"quote\":\"<the claim, copied exactly from the caption>\"}],\
\"cuts\":[{\"cut\":<cut id>}]}. claims: factual claims about a named company or person that a publisher should verify (numbers, \
accusations, records); skip opinions and small talk; at most 8. cuts: cuts whose removed words change the meaning of what stays \
(a removed answer, question, correction or interjection the rest depends on); skip removed false starts, repeats and fillers; at most 6. \
Copy text exactly; never paraphrase.";

pub fn ai_input(s: &Session, q: &Sequence) -> AiInput {
    let mut captions = Vec::new();
    for tr in q.caption_tracks.iter().filter(|t| t.enabled) {
        for c in tr.captions.iter().take(MAX_AI_CAPTIONS) {
            captions.push((c.id.0, c.start, c.text.clone()));
        }
    }
    let mut cuts = cut_candidates(s, q);
    cuts.truncate(MAX_AI_CUTS);
    AiInput { captions, cuts }
}

pub fn ai_request(input: &AiInput) -> Value {
    let caps: Vec<Value> = input.captions.iter().map(|(id, at, t)| json!({"id":id,"at":(at.seconds()*10.0).round()/10.0,"text":t})).collect();
    let cuts: Vec<Value> = input
        .cuts
        .iter()
        .map(|c| {
            json!({"id":c.id,"at":(c.at.seconds()*10.0).round()/10.0,"before":c.before,"after":c.after,
                "removed":c.removed.iter().map(|(sp, t)| json!({"speaker":sp,"words":t})).collect::<Vec<_>>()})
        })
        .collect();
    json!({"system":AI_SYSTEM,"prompt":json!({"captions":caps,"cuts":cuts}).to_string()})
}

fn normalize_spaces(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The AI's answer as findings. Only what checks out against `input` is kept: a caption id that exists with the
/// entity and quote found in its text, a cut id that exists. Every shown word comes from the project.
pub fn ai_findings(q: &Sequence, input: &AiInput, answer: &Value) -> Vec<Finding> {
    let mut out = Vec::new();
    for c in answer["claims"].as_array().into_iter().flatten().take(8) {
        let Some(id) = c["caption"].as_u64() else { continue };
        let Some((_, at, text)) = input.captions.iter().find(|(cid, ..)| *cid == id) else { continue };
        let flat = normalize_spaces(text);
        let (entity, quote) = (normalize_spaces(c["entity"].as_str().unwrap_or("")), normalize_spaces(c["quote"].as_str().unwrap_or("")));
        if entity.is_empty() || quote.is_empty() || !flat.contains(&entity) || !flat.contains(&quote) {
            continue;
        }
        let on = NoteTarget::Caption { id, name: crate::revisions::caption_name(text) };
        let _ = q;
        out.push(Finding {
            key: format!("{AI_PREFIX}claim:caption:{id}:{}", entity.to_lowercase()),
            at: *at,
            on: Some(on),
            kind: "Claim",
            check: format!("Caption: \u{201c}{}\u{201d}", short(&flat, 48)),
            facts: facts(&[("rule", "claim"), ("entity", &entity), ("quote", &short(&quote, 160))]),
        });
    }
    for c in answer["cuts"].as_array().into_iter().flatten().take(6) {
        let Some(cut) = c["cut"].as_u64().and_then(|id| input.cuts.iter().find(|k| k.id as u64 == id)) else { continue };
        let Some((speaker, words)) = cut.removed.iter().max_by_key(|(_, w)| w.len()) else { continue };
        out.push(Finding {
            key: format!("{AI_PREFIX}cut:{}", cut.at.0 / (TICKS_PER_SECOND / 10)),
            at: cut.at,
            on: None,
            kind: "Cut",
            check: format!("Cut at {}", clock(cut.at)),
            facts: facts(&[("rule", "cut"), ("speaker", if speaker.is_empty() { "a speaker" } else { speaker }), ("removed", &short(words, 140))]),
        });
    }
    out
}

fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The app's AI connection (the one the review plan uses: the signed-in Claude Code / Codex, or an API key), set by
/// the host on its session. `ready` says whether one is set up (no request is made without it); `ask` sends one prompt
/// and returns the reply text. Without it, an Anthropic API key is the only way.
#[derive(Clone, Copy)]
pub struct ChecksAi {
    pub ready: fn(&crate::autosave::Preferences) -> std::result::Result<(), String>,
    pub ask: fn(&crate::autosave::Preferences, &str) -> std::result::Result<String, String>,
}

/// The checks' one AI request through the app's connection ([`ChecksAi`]).
struct Connected {
    ai: ChecksAi,
    prefs: crate::autosave::Preferences,
}

impl ReviewAi for Connected {
    fn ask(&self, request: &Value) -> std::result::Result<Value, String> {
        let text = format!("{}\n\n{}", request["system"].as_str().unwrap_or_default(), request["prompt"].as_str().unwrap_or_default());
        parse_json_reply(&(self.ai.ask)(&self.prefs, &text)?)
    }
}

/// The configured Anthropic API key (`ANTHROPIC_API_KEY` wins over Settings > AI), only when Settings > AI says to
/// use the API key: with a signed-in provider chosen the key is never spent.
fn api_key(s: &Session) -> Option<String> {
    if matches!(s.prefs.ai.provider.as_str(), "claude" | "codex") {
        return None;
    }
    std::env::var("ANTHROPIC_API_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).or_else(|| {
        let k = s.prefs.ai.anthropic_api_key.trim();
        (!k.is_empty()).then(|| k.to_string())
    })
}

/// The real AI: one Messages API request. The key stays in the header; errors never carry it.
#[cfg(not(target_arch = "wasm32"))]
struct Anthropic {
    key: String,
    model: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReviewAi for Anthropic {
    fn ask(&self, request: &Value) -> std::result::Result<Value, String> {
        use std::time::Duration;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls_rustcrypto::provider()))
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(180)))
            .http_status_as_error(false)
            .build()
            .into();
        let body = json!({"model":self.model,"max_tokens":2000,"system":request["system"],
            "messages":[{"role":"user","content":request["prompt"]}]});
        let mut r = agent
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", &self.key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .send(body.to_string())
            .map_err(|e| format!("the AI request failed: {}", e.to_string().replace(&self.key, "<key>")))?;
        let status = r.status().as_u16();
        let reply: Value = r
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_vec()
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .ok_or_else(|| format!("the AI answered {status} with no JSON"))?;
        if status != 200 {
            return Err(format!("the AI answered {status}"));
        }
        let text = reply["content"].as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<String>();
        parse_json_reply(&text)
    }
}

/// The JSON object in a reply (a model may wrap it in a code fence).
pub fn parse_json_reply(text: &str) -> std::result::Result<Value, String> {
    let (a, b) = (text.find('{'), text.rfind('}'));
    match (a, b) {
        (Some(a), Some(b)) if b > a => serde_json::from_str(&text[a..=b]).map_err(|e| format!("the AI answer is not JSON: {e}")),
        _ => Err("the AI answer has no JSON object".into()),
    }
}

/// AI passes under way: (sequence, what was sent, the answer when it is back).
type Pending = (ItemId, AiInput, std::sync::mpsc::Receiver<std::result::Result<Value, String>>);
static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

fn pending_for(seq: ItemId) -> bool {
    PENDING.lock().map(|p| p.iter().any(|(s, ..)| *s == seq)).unwrap_or(false)
}

// ------------------------------------------------------------------------------------------------ run + merge

/// Everything the deterministic checks find on `seq`.
pub fn deterministic(s: &Session, seq: ItemId) -> Vec<Finding> {
    let Some(q) = s.project.sequence(seq) else { return Vec::new() };
    let shown = shown(s, q);
    let vocab = vocabulary(s, q);
    let known = known_names(s, seq, &vocab);
    let mut records = Records::default();
    let mut out = name_findings(&shown, &known, &vocab);
    out.extend(image_findings(&shown, &mut records));
    out.extend(number_findings(&shown, &mut records));
    out.sort_by_key(|f| f.at);
    out.truncate(MAX_FINDINGS);
    out
}

#[derive(Debug, Default, PartialEq)]
pub struct Merge {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub kept: usize,
}

/// Fold findings into `flags`: same key and still open = refreshed; marked fix/ok by the user = untouched; open
/// keyed flags of the same family (`ai` or not) that were not found again = removed; hand-added flags stay.
pub fn merge(flags: &mut Vec<ReviewFlag>, found: Vec<Finding>, ai: bool, end: Tick) -> Merge {
    let mut m = Merge::default();
    let family = |k: &str| k.starts_with(AI_PREFIX) == ai;
    let keys: HashSet<String> = found.iter().map(|f| f.key.clone()).collect();
    let before = flags.len();
    flags.retain(|f| f.key.is_empty() || f.state != FlagState::Open || !family(&f.key) || keys.contains(&f.key));
    m.removed = before - flags.len();
    let mut next = flags.iter().map(|f| f.id).max().unwrap_or(0);
    for f in found {
        let reason = reason(&f.facts);
        match flags.iter_mut().find(|x| x.key == f.key) {
            Some(x) if x.state != FlagState::Open => m.kept += 1,
            Some(x) => {
                let fresh = ReviewFlag {
                    id: x.id,
                    at: f.at.min(end),
                    on: f.on,
                    kind: f.kind.into(),
                    check: f.check,
                    reason,
                    state: FlagState::Open,
                    key: f.key,
                    facts: f.facts,
                    fixed_in: None,
                };
                if *x != fresh {
                    *x = fresh;
                    m.updated += 1;
                }
            }
            None => {
                next += 1;
                flags.push(ReviewFlag {
                    id: next,
                    at: f.at.min(end),
                    on: f.on,
                    kind: f.kind.into(),
                    check: f.check,
                    reason,
                    state: FlagState::Open,
                    key: f.key,
                    facts: f.facts,
                    fixed_in: None,
                });
                m.added += 1;
            }
        }
    }
    flags.sort_by_key(|f| (f.at, f.id));
    m
}

fn version(s: &Session, seq: ItemId) -> u32 {
    crate::review::round_of(s, seq)
}

/// The last run on `seq` (`appa.checks`), if any.
pub fn last_run(s: &Session, seq: ItemId) -> Option<Value> {
    s.project.item(seq)?.metadata.get(RUN_KEY).and_then(|v| serde_json::from_str(v).ok())
}

/// Whether Review should run the checks by itself: never ran on this version yet.
pub fn needs_run(s: &Session, seq: ItemId) -> bool {
    last_run(s, seq).is_none_or(|r| r["version"].as_u64() != Some(u64::from(version(s, seq))))
}

/// Store findings and the run record in one undo step.
/// `found: None` only rewrites the record (flags stay as they are).
fn store(s: &mut Session, seq: ItemId, label: &str, found: Option<Vec<Finding>>, ai: bool, record: impl FnOnce(&mut Value)) -> Result<Merge> {
    s.edit(label, move |p, _| {
        let it = p.items.get_mut(&seq).ok_or(crate::EngineError::NoSequence)?;
        let mut run: Value = it.metadata.get(RUN_KEY).and_then(|v| serde_json::from_str(v).ok()).unwrap_or_else(|| json!({}));
        let ItemKind::Sequence(q) = &mut it.kind else { return Err(crate::EngineError::NoSequence) };
        let end = q.duration();
        let m = found.map(|f| merge(&mut q.flags, f, ai, end)).unwrap_or_default();
        let open = q.flags.iter().filter(|f| !f.key.is_empty() && f.state == FlagState::Open).count();
        record(&mut run);
        run["open"] = json!(open);
        it.metadata.insert(RUN_KEY.into(), run.to_string());
        Ok(m)
    })
}

fn merge_json(m: &Merge) -> Value {
    json!({"added":m.added,"updated":m.updated,"removed":m.removed,"keptUserMarked":m.kept})
}

/// Run the checks on `seq` with this AI (None: skip the AI pass). Synchronous; tests pass a fake.
pub fn run_with(s: &mut Session, seq: ItemId, ai: Option<&dyn ReviewAi>) -> Result<Value> {
    let found = deterministic(s, seq);
    let n = found.len();
    let v = version(s, seq);
    let now = crate::autosave::unix_now();
    let m = store(s, seq, "Run Checks", Some(found), false, |r| *r = json!({"version":v,"ranAt":now,"found":n,"ai":"skipped","aiNote":"no AI key"}))?;
    let mut out = json!({"found":n,"version":v,"deterministic":merge_json(&m),"ai":"skipped","aiNote":"no AI key"});
    if let Some(ai) = ai {
        let input = s.project.sequence(seq).map(|q| ai_input(s, q)).unwrap_or_default();
        let answer = ai.ask(&ai_request(&input));
        out["ai"] = json!(apply_ai(s, seq, &input, answer, &mut out)?);
    }
    Ok(out)
}

fn apply_ai(s: &mut Session, seq: ItemId, input: &AiInput, answer: std::result::Result<Value, String>, out: &mut Value) -> Result<&'static str> {
    let Some(q) = s.project.sequence(seq) else { return Err(crate::EngineError::NoSequence) };
    let (status, note, found) = match answer {
        Ok(a) => ("done", String::new(), ai_findings(q, input, &a)),
        Err(e) => ("failed", e, Vec::new()),
    };
    let n = found.len();
    let ok = status == "done";
    // A failed pass leaves the earlier AI flags as they were.
    let m = store(s, seq, "AI Checks", ok.then_some(found), true, |r| {
        r["ai"] = json!(status);
        r["aiNote"] = json!(note);
        if ok {
            r["aiFound"] = json!(n);
        }
    })?;
    out["aiResult"] = merge_json(&m);
    Ok(status)
}

fn seq_p(s: &Session, p: &Value, cmd: &str) -> Result<ItemId> {
    match u64_p(p, "sequence") {
        Some(id) if s.project.sequence(ItemId(id)).is_some() => Ok(ItemId(id)),
        Some(id) => Err(bad(cmd, format!("there is no sequence {id}"))),
        None => s.state.active_sequence.ok_or(crate::EngineError::NoSequence),
    }
}

/// `review.checks.run {sequence?, ai?=true}`: deterministic checks now; the AI pass (when a key is set and `ai`
/// is not false) starts on a worker thread and lands with `review.checks.poll`.
fn run(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.checks.run";
    let seq = seq_p(s, p, CMD)?;
    let mut out = run_with(s, seq, None)?;
    if bool_p(p, "ai") == Some(false) {
        out["aiNote"] = json!("not asked");
        return Ok(out);
    }
    start_ai(s, seq, &mut out)?;
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn start_ai(s: &mut Session, seq: ItemId, out: &mut Value) -> Result<()> {
    // The app's connection first (the same one the plan uses), else an Anthropic API key, else no AI pass.
    let ai: Box<dyn ReviewAi> = match (s.checks_ai.filter(|c| (c.ready)(&s.prefs).is_ok()), api_key(s)) {
        (Some(c), _) => Box::new(Connected { ai: c, prefs: s.prefs.clone() }),
        (None, Some(key)) => Box::new(Anthropic { key, model: s.prefs.ai.model.clone() }),
        (None, None) => return Ok(()),
    };
    if pending_for(seq) {
        out["ai"] = json!("running");
        return Ok(());
    }
    let Some(q) = s.project.sequence(seq) else { return Ok(()) };
    let input = ai_input(s, q);
    let request = ai_request(&input);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(ai.ask(&request));
    });
    if let Ok(mut p) = PENDING.lock() {
        p.push((seq, input, rx));
    }
    // Only the record changes now; earlier AI flags stay until the answer replaces them.
    let _ = store(s, seq, "Run Checks", None, true, |r| {
        r["ai"] = json!("running");
        r["aiNote"] = json!("");
    })
    .map(|_| ());
    out["ai"] = json!("running");
    out["aiNote"] = json!("");
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn start_ai(_: &mut Session, _: ItemId, _: &mut Value) -> Result<()> {
    Ok(())
}

/// `review.checks.poll {}`: add the AI pass's flags when its answer is back.
fn poll(s: &mut Session, _: &Value) -> Result<Value> {
    let ready: Vec<(ItemId, AiInput, std::result::Result<Value, String>)> = match PENDING.lock() {
        Ok(mut p) => {
            let mut done = Vec::new();
            let mut i = 0;
            while i < p.len() {
                match p[i].2.try_recv() {
                    Ok(answer) => {
                        let (seq, input, _) = p.remove(i);
                        done.push((seq, input, answer));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        let (seq, input, _) = p.remove(i);
                        done.push((seq, input, Err("the AI pass stopped".into())));
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => i += 1,
                }
            }
            done
        }
        Err(_) => Vec::new(),
    };
    let mut applied = Vec::new();
    for (seq, input, answer) in ready {
        if s.project.sequence(seq).is_none() {
            continue;
        }
        let mut out = json!({"sequence":seq.0});
        let status = apply_ai(s, seq, &input, answer, &mut out)?;
        out["ai"] = json!(status);
        applied.push(out);
    }
    let pending = PENDING.lock().map(|p| p.len()).unwrap_or(0);
    Ok(json!({"applied":applied,"pending":pending}))
}

/// `review.checks.state {sequence?}`: the last run and whether an AI pass is under way.
fn state(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = seq_p(s, p, "review.checks.state")?;
    Ok(json!({"sequence":seq.0,"version":version(s, seq),"lastRun":last_run(s, seq),"needsRun":needs_run(s, seq),"aiPending":pending_for(seq)}))
}

/// Review start: run the checks once per version (the hook in `review.start`). Errors never block the review.
pub fn on_review_start(s: &mut Session, seq: ItemId) -> Value {
    if !needs_run(s, seq) {
        return json!({"ran":false});
    }
    let mut out = run_with(s, seq, None).unwrap_or_else(|e| json!({"error":e.to_string()}));
    let _ = start_ai(s, seq, &mut out);
    out["ran"] = json!(true);
    out
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "review.checks.run",
            label: "Run Checks Again",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?,"ai":bool?=true} -> {found,version,deterministic:{added,updated,removed,keptUserMarked},ai:"skipped|running|done|failed",aiNote}"#,
            enabled: has_seq,
            run,
            journal: true,
        },
        CommandSpec {
            id: "review.checks.poll",
            label: "Collect AI Checks",
            menu: &[],
            shortcut: None,
            params: "{} -> {applied:[{sequence,ai,aiResult}],pending}",
            enabled: always,
            run: poll,
            journal: true,
        },
        CommandSpec {
            id: "review.checks.state",
            label: "Checks State",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?} -> {version,lastRun,needsRun,aiPending}"#,
            enabled: has_seq,
            run: state,
            journal: false,
        },
    ]
}

#[cfg(test)]
#[path = "review_checks_tests.rs"]
mod tests;
