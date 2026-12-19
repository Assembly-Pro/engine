//! Bundled caption look presets (spec 097 items 4, 9-11): one JSON file per preset in
//! `crates/captions/presets/`, compiled in. The file name (without `.json`) is the preset id.
//!
//! A file is `{"name": str, "tags": [str], "look": {partial look}, "variants": {"<name>": {partial
//! look}}?}`. The look and each variant use the look format of [`assembly_project::merge_look`]
//! (exact fields: `docs/captions-lanes/look.md`). A preset's look starts from the default look; a
//! variant (`"karaoke:green"`) is merged over it.
//!
//! To add a preset: drop the file in the folder and add one line to [`FILES`] (a test checks the two
//! agree).

use std::sync::OnceLock;

use assembly_project::{CaptionStyle, merge_look};
use serde_json::Value;

/// `(id, file contents)` of every bundled preset, in listing order.
pub const FILES: &[(&str, &str)] = &[
    ("subtitle", include_str!("../presets/subtitle.json")),
    ("karaoke", include_str!("../presets/karaoke.json")),
    ("social", include_str!("../presets/social.json")),
    ("vertical", include_str!("../presets/vertical.json")),
    ("clean", include_str!("../presets/clean.json")),
    ("pill-pop", include_str!("../presets/pill-pop.json")),
    ("dim-karaoke", include_str!("../presets/dim-karaoke.json")),
    ("gradient-key", include_str!("../presets/gradient-key.json")),
    ("word-box", include_str!("../presets/word-box.json")),
    ("neon-glow", include_str!("../presets/neon-glow.json")),
    ("karaoke-classic", include_str!("../presets/karaoke-classic.json")),
    ("bold-business", include_str!("../presets/bold-business.json")),
    ("challenge", include_str!("../presets/challenge.json")),
    ("clean-podcast", include_str!("../presets/clean-podcast.json")),
    ("emoji-explainer", include_str!("../presets/emoji-explainer.json")),
    ("inspirational", include_str!("../presets/inspirational.json")),
    ("motivational-quote", include_str!("../presets/motivational-quote.json")),
    ("storytime", include_str!("../presets/storytime.json")),
    ("phone-native", include_str!("../presets/phone-native.json")),
    ("meme", include_str!("../presets/meme.json")),
    ("documentary", include_str!("../presets/documentary.json")),
    ("interview", include_str!("../presets/interview.json")),
    ("translated-interview", include_str!("../presets/translated-interview.json")),
    ("news", include_str!("../presets/news.json")),
    ("ticker", include_str!("../presets/ticker.json")),
    ("gaming", include_str!("../presets/gaming.json")),
    ("luxury", include_str!("../presets/luxury.json")),
    ("kids", include_str!("../presets/kids.json")),
    ("minimal-lowercase", include_str!("../presets/minimal-lowercase.json")),
    ("lyric", include_str!("../presets/lyric.json")),
    ("neon-nights", include_str!("../presets/neon-nights.json")),
    ("retro-80s", include_str!("../presets/retro-80s.json")),
    ("y2k", include_str!("../presets/y2k.json")),
    ("neo-brutal", include_str!("../presets/neo-brutal.json")),
    ("ransom-note", include_str!("../presets/ransom-note.json")),
    ("journal", include_str!("../presets/journal.json")),
    ("chalk-lesson", include_str!("../presets/chalk-lesson.json")),
    ("wedding", include_str!("../presets/wedding.json")),
    ("finance", include_str!("../presets/finance.json")),
    ("tech-review", include_str!("../presets/tech-review.json")),
    ("horror", include_str!("../presets/horror.json")),
    ("comedy", include_str!("../presets/comedy.json")),
    ("chat-story", include_str!("../presets/chat-story.json")),
    ("behind-me", include_str!("../presets/behind-me.json")),
    ("side-stack", include_str!("../presets/side-stack.json")),
    ("dynamic-minimal", include_str!("../presets/dynamic-minimal.json")),
    ("sliding-pill", include_str!("../presets/sliding-pill.json")),
    ("lime-block", include_str!("../presets/lime-block.json")),
    ("two-tone", include_str!("../presets/two-tone.json")),
    ("one-word-slam", include_str!("../presets/one-word-slam.json")),
    ("serif-italic-mix", include_str!("../presets/serif-italic-mix.json")),
    ("highlighter", include_str!("../presets/highlighter.json")),
    ("cinematic", include_str!("../presets/cinematic.json")),
    ("indie-title", include_str!("../presets/indie-title.json")),
    ("magazine-cover", include_str!("../presets/magazine-cover.json")),
    ("fashion-caps", include_str!("../presets/fashion-caps.json")),
    ("swiss-grid", include_str!("../presets/swiss-grid.json")),
    ("sports-broadcast", include_str!("../presets/sports-broadcast.json")),
    ("data-callout", include_str!("../presets/data-callout.json")),
    ("receipt", include_str!("../presets/receipt.json")),
    ("die-cut-sticker", include_str!("../presets/die-cut-sticker.json")),
    ("comic-sfx", include_str!("../presets/comic-sfx.json")),
    ("manga-impact", include_str!("../presets/manga-impact.json")),
    ("liquid-glass", include_str!("../presets/liquid-glass.json")),
    ("keynote-focus", include_str!("../presets/keynote-focus.json")),
    ("pixel-8bit", include_str!("../presets/pixel-8bit.json")),
    ("camcorder", include_str!("../presets/camcorder.json")),
    ("film-16mm", include_str!("../presets/film-16mm.json")),
    ("graffiti", include_str!("../presets/graffiti.json")),
    ("blackletter", include_str!("../presets/blackletter.json")),
    ("western", include_str!("../presets/western.json")),
    ("cottagecore", include_str!("../presets/cottagecore.json")),
    ("groovy-70s", include_str!("../presets/groovy-70s.json")),
    ("redacted", include_str!("../presets/redacted.json")),
    ("whisper", include_str!("../presets/whisper.json")),
    ("dialogue", include_str!("../presets/dialogue.json")),
    ("inner-voice", include_str!("../presets/inner-voice.json")),
    ("outline-fill", include_str!("../presets/outline-fill.json")),
    ("sdh-high-contrast", include_str!("../presets/sdh-high-contrast.json")),
    ("echo", include_str!("../presets/echo.json")),
    ("chaos-lite", include_str!("../presets/chaos-lite.json")),
    ("split-flap", include_str!("../presets/split-flap.json")),
    ("odometer", include_str!("../presets/odometer.json")),
    ("quiet-rise", include_str!("../presets/quiet-rise.json")),
    ("ticket-label", include_str!("../presets/ticket-label.json")),
    ("notes-card", include_str!("../presets/notes-card.json")),
    ("hand-lettered", include_str!("../presets/hand-lettered.json")),
    ("puffy", include_str!("../presets/puffy.json")),
];

/// The tags a preset may carry (pick-by-vibe): tone, niche, then platform fit.
pub const TAGS: &[&str] = &[
    // tone
    "calm",
    "bold",
    "playful",
    "elegant",
    "dramatic",
    "retro",
    "techy",
    "cute",
    "serious",
    // niche
    "podcast",
    "business",
    "education",
    "gaming",
    "lifestyle",
    "music",
    "news",
    "kids",
    "luxury",
    "horror",
    "comedy",
    "documentary",
    "sports",
    "food",
    // platform fit
    "vertical",
    "landscape",
];

/// The animation kinds presets may use, per slot (the motion contract shared with the motion work,
/// `docs/captions-lanes/presets.md`); a kind outside this list is an error.
pub const MOTION_KINDS: &[(&str, &[&str])] = &[
    (
        "in",
        &[
            "none",
            "fade-in",
            "pop-in",
            "bounce-in",
            "scale-in",
            "drop-in",
            "slide-up",
            "slide-down",
            "slide-left",
            "slide-right",
            "blur-in",
            "type-on",
            "wipe-in",
            "glitch-in",
        ],
    ),
    ("out", &["none", "fade-out", "pop-out", "scale-out", "slide-down-out", "slide-up-out", "blur-out"]),
    ("active", &["none", "pop", "bounce", "lift", "wiggle", "shake", "pulse"]),
    ("key", &["none", "pop", "slam", "shake", "pulse", "wiggle"]),
];

/// `look`, with its animation checked against [`MOTION_KINDS`] (nothing is dropped: `merge_look` draws
/// every contract kind).
fn drawable(id: &str, look: &Value) -> Result<Value, String> {
    let Some(anim) = look.get("animation").and_then(Value::as_object) else {
        return Ok(look.clone());
    };
    for (slot, m) in anim {
        let kinds = MOTION_KINDS.iter().find(|(s, _)| s == slot).map(|(_, k)| *k).ok_or_else(|| format!("{id}: unknown animation slot `{slot}`"))?;
        let o = m.as_object().ok_or_else(|| format!("{id}: animation `{slot}` is an object"))?;
        if let Some(k) = o.keys().find(|k| !["kind", "duration", "unit", "amount"].contains(&k.as_str())) {
            return Err(format!("{id}: unknown animation field `{slot}.{k}`"));
        }
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("none");
        if !kinds.contains(&kind) {
            return Err(format!("{id}: `{kind}` is not an `{slot}` animation (kinds: {})", kinds.join(", ")));
        }
        if let Some(u) = o.get("unit").and_then(Value::as_str).filter(|u| !["caption", "line", "word", "letter"].contains(u)) {
            return Err(format!("{id}: unknown animation unit `{u}`"));
        }
    }
    Ok(look.clone())
}

/// One parsed preset.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub id: &'static str,
    pub name: String,
    /// Tone and niche tags ("bold", "calm", "podcast", "finance"...).
    pub tags: Vec<String>,
    /// The partial look (JSON, look format).
    pub look: Value,
    /// Named colourways: partial looks over `look`, in file order.
    pub variants: Vec<(String, Value)>,
}

/// Parse one preset file.
pub fn parse(id: &'static str, text: &str) -> Result<Preset, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{id}: {e}"))?;
    let o = v.as_object().ok_or_else(|| format!("{id}: a preset is a JSON object"))?;
    if let Some(k) = o.keys().find(|k| !["name", "tags", "look", "variants"].contains(&k.as_str())) {
        return Err(format!("{id}: unknown preset field `{k}`"));
    }
    let name = o.get("name").and_then(Value::as_str).ok_or_else(|| format!("{id}: need `name`"))?.to_string();
    let tags: Vec<String> =
        o.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let look = o.get("look").cloned().unwrap_or_else(|| Value::Object(Default::default()));
    let variants = match o.get("variants") {
        None => Vec::new(),
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(_) => return Err(format!("{id}: `variants` is an object of partial looks")),
    };
    if let Some(t) = tags.iter().find(|t| !TAGS.contains(&t.as_str())) {
        return Err(format!("{id}: tag `{t}` is not in the tag list (presets::TAGS)"));
    }
    let p = Preset { id, name, tags, look, variants };
    // every look must apply
    p.style(None)?;
    for (n, _) in &p.variants {
        p.style(Some(n))?;
    }
    Ok(p)
}

impl Preset {
    /// The full look of this preset (and variant).
    pub fn style(&self, variant: Option<&str>) -> Result<CaptionStyle, String> {
        let mut s = merge_look(&CaptionStyle::default(), &drawable(self.id, &self.look)?).map_err(|e| format!("{}: {e}", self.id))?;
        s.preset = self.id.to_string();
        if let Some(v) = variant {
            let over = self.variants.iter().find(|(n, _)| n == v).map(|(_, l)| l).ok_or_else(|| {
                let names: Vec<&str> = self.variants.iter().map(|(n, _)| n.as_str()).collect();
                format!("preset `{}` has no variant `{v}` (variants: {})", self.id, if names.is_empty() { "none".into() } else { names.join(", ") })
            })?;
            s = merge_look(&s, &drawable(self.id, over)?).map_err(|e| format!("{}:{v}: {e}", self.id))?;
            s.preset = format!("{}:{v}", self.id);
        }
        Ok(s)
    }
}

/// The bundled presets (files that fail to parse are left out; a test keeps them all valid).
pub fn presets() -> &'static [Preset] {
    static P: OnceLock<Vec<Preset>> = OnceLock::new();
    P.get_or_init(|| FILES.iter().filter_map(|(id, text)| parse(id, text).ok()).collect())
}

/// A preset by id; `"id:variant"` names a variant (an explicit `variant` wins).
pub fn find(spec: &str, variant: Option<&str>) -> Result<(&'static Preset, Option<String>), String> {
    let (id, v) = match spec.split_once(':') {
        Some((a, b)) => (a, Some(b)),
        None => (spec, None),
    };
    let v = variant.or(v).filter(|v| !v.is_empty()).map(str::to_string);
    let p = presets().iter().find(|p| p.id == id.trim()).ok_or_else(|| format!("unknown preset `{id}` (see captions.presets)"))?;
    Ok((p, v))
}

/// The look a new caption track starts with when no preset is named: `clean` (Clean Bold: bold white
/// Inter with a thin outline and soft shadow, no box) on landscape and square frames, `vertical` (big
/// bold outlined phrases with one key-word colour, clear of the apps' buttons) on vertical ones.
pub fn default_look(width: u32, height: u32) -> CaptionStyle {
    let id = if height > width { "vertical" } else { "clean" };
    look(id, None).unwrap_or_default()
}

/// The look of a preset spec (`"id"` or `"id:variant"`).
pub fn look(spec: &str, variant: Option<&str>) -> Result<CaptionStyle, String> {
    let (p, v) = find(spec, variant)?;
    p.style(v.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tracks_start_from_a_finished_look() {
        let wide = default_look(1920, 1080);
        assert_eq!((wide.preset.as_str(), wide.weight, wide.background), ("clean", 700, false));
        assert!(wide.size > CaptionStyle::default().size && wide.outline > 0.0 && wide.shadow_blur > 0.0, "bold, outlined, soft shadow");
        assert_eq!(default_look(1080, 1080).preset, "clean");
        assert_eq!(default_look(1080, 1920).preset, "vertical");
    }

    #[test]
    fn every_file_in_the_folder_is_listed_and_parses() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("presets");
        let mut on_disk: Vec<String> =
            std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_string)).collect();
        on_disk.sort();
        let mut listed: Vec<String> = FILES.iter().map(|(id, _)| id.to_string()).collect();
        listed.sort();
        assert_eq!(on_disk, listed, "presets/*.json and FILES disagree");
        for (id, text) in FILES {
            parse(id, text).unwrap();
        }
        assert_eq!(presets().len(), FILES.len());
    }

    #[test]
    fn presets_round_trip_through_the_project_format() {
        for p in presets() {
            for v in std::iter::once(None).chain(p.variants.iter().map(|(n, _)| Some(n.as_str()))) {
                let s = p.style(v).unwrap();
                let json = serde_json::to_string(&s).unwrap();
                let back: CaptionStyle = serde_json::from_str(&json).unwrap();
                assert_eq!(back, s, "{} {v:?}", p.id);
                // the compact form reads back to the same look
                assert_eq!(merge_look(&CaptionStyle::default(), &assembly_project::caption_look::look_json(&s)).unwrap(), s, "{} {v:?}", p.id);
            }
        }
    }

    #[test]
    fn find_by_id_and_variant() {
        assert_eq!(look("karaoke:green", None).unwrap().highlight, Some([60, 255, 110, 255]));
        assert_eq!(look("karaoke", Some("pink")).unwrap().preset, "karaoke:pink");
        assert!(look("karaoke:blue", None).unwrap_err().contains("green, pink"));
        assert!(look("nope", None).is_err());
        assert!(parse("x", r#"{"name":"X","look":{"sise":3}}"#).is_err());
        assert!(parse("x", r#"{"name":"X","look":{},"colors":{}}"#).is_err());
        assert!(parse("x", r#"{"name":"X","tags":["loud"],"look":{}}"#).unwrap_err().contains("tag `loud`"));
    }

    #[test]
    fn animations_follow_the_motion_contract() {
        // a contract kind always parses
        assert!(parse("x", r#"{"name":"X","look":{"animation":{"in":{"kind":"pop-in","unit":"letter"},"key":{"kind":"slam"}}}}"#).is_ok());
        for bad in [
            r#"{"in":{"kind":"slam"}}"#,
            r#"{"key":{"kind":"zoom"}}"#,
            r#"{"enter":{"kind":"none"}}"#,
            r#"{"in":{"kind":"fade-in","speed":2}}"#,
            r#"{"in":{"kind":"fade-in","unit":"page"}}"#,
        ] {
            assert!(parse("x", &format!(r#"{{"name":"X","look":{{"animation":{bad}}}}}"#)).is_err(), "{bad}");
        }
        // every bundled preset's tags and kinds come from the lists
        for p in presets() {
            assert!(p.tags.iter().all(|t| TAGS.contains(&t.as_str())), "{}", p.id);
            assert!(!p.tags.is_empty(), "{} has tags", p.id);
        }
    }

    #[test]
    fn no_preset_animation_is_dropped() {
        // every slot a preset (or colourway) writes comes through to the applied look with the same kind
        let mut moving = 0;
        for p in presets() {
            for v in std::iter::once(None).chain(p.variants.iter().map(|(n, _)| Some(n.as_str()))) {
                let mut want = serde_json::Map::new();
                for l in std::iter::once(&p.look).chain(v.and_then(|v| p.variants.iter().find(|(n, _)| n == v).map(|(_, l)| l))) {
                    if let Some(a) = l.get("animation").and_then(Value::as_object) {
                        want.extend(a.iter().map(|(k, m)| (k.clone(), m.get("kind").cloned().unwrap_or(Value::Null))));
                    }
                }
                let got = serde_json::to_value(p.style(v).unwrap().animation).unwrap();
                for (slot, kind) in &want {
                    let have = got.get(slot).and_then(|m| m.get("kind")).cloned();
                    if kind == "none" {
                        assert!(have.is_none() || have == Some(Value::from("none")), "{} {v:?} {slot}", p.id);
                    } else {
                        assert_eq!(have.as_ref(), Some(kind), "{} {v:?}: animation `{slot}` dropped", p.id);
                        moving += 1;
                    }
                }
            }
        }
        assert!(moving > 80, "presets carry motion ({moving} slots)");
        // the presets' contract names are exactly the kinds the renderer reads, slot by slot
        for (slot, kinds) in MOTION_KINDS {
            for k in kinds.iter().filter(|k| **k != "none") {
                let s =
                    merge_look(&CaptionStyle::default(), &serde_json::json!({"animation": {*slot: {"kind": k}}})).unwrap_or_else(|e| panic!("{slot} {k}: {e}"));
                assert_eq!(serde_json::to_value(s.animation).unwrap()[slot]["kind"], *k, "{slot} {k}");
            }
        }
    }
}
