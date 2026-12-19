//! Caption looks (spec 097 item 4): the recipe a caption track is drawn with, as plain data.
//!
//! A look is a [`CaptionStyle`] (the track style grew into the recipe; old projects load unchanged).
//! On top of the original fields (font, size, colour, box, outline, shadow, placement) it has:
//! type (weight, italic, case, letter spacing), fill (gradient, glow, soft/offset shadow), box modes
//! (line / word / block, padding, corner radius up to a pill), word states (`upcoming`, `active`,
//! `spoken`), key-word emphasis (`key`), page rules (`group`), a platform safe zone to fit into
//! (`platform`) and the animation slot (`animation`, evaluated by the renderer).
//!
//! Each word is drawn with its resolved look: track look, then the state it is in at time t, then
//! `key` if it is a key word, then the word's own [`CaptionWordStyle`] (`CaptionWord::style`).
//! See [`CaptionStyle::word_look`].
//!
//! [`merge_look`] applies a partial look given as JSON (the `captions.setLook` payload and preset
//! files): objects merge deeply, `null` resets a field, `"#rrggbb[aa]"` strings are colours and
//! camelCase keys are accepted. The exact format is documented in `docs/captions-lanes/look.md`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::CaptionStyle;

/// How the caption text is cased when drawn (the caption text itself is kept as written).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum CaptionCase {
    /// As written (or capitals when the older `uppercase` flag is set).
    #[default]
    None,
    Upper,
    Lower,
    /// First letter of every word in capitals.
    Title,
}

/// A two-colour linear gradient fill. The angle follows CSS: 0 = bottom to top, 90 = left to right,
/// 180 = top to bottom (default). It spans the box of what it fills (the caption block for the track
/// look, the word for a word look).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CaptionGradient {
    pub from: [u8; 4],
    pub to: [u8; 4],
    #[serde(default = "deg180")]
    pub angle: f32,
}

fn deg180() -> f32 {
    180.0
}

/// A soft glow around the text (blurred, under the outline).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CaptionGlow {
    /// Blur radius in pixels at 1080 lines.
    pub radius: f32,
    pub color: [u8; 4],
}

/// What the track background box covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum CaptionBoxMode {
    /// One box per line (the classic subtitle box).
    #[default]
    Line,
    /// One box per word.
    Word,
    /// One box around the whole caption.
    Block,
}

/// A box (or pill) behind one word.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CaptionWordBox {
    pub color: [u8; 4],
    /// Padding `[x, y]` around the word's letters, in em (fractions of the font size). Default [0.18, 0.08].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<[f32; 2]>,
    /// Corner radius as a fraction of the box height: 0 = square, 0.5 = pill.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub radius: f32,
}

/// A look for one word: a word state (`upcoming` / `active` / `spoken`), key words (`key`) or one
/// word's own overrides (`CaptionWord::style`). Unset fields follow the look below it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct CaptionWordStyle {
    /// Text colour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 4]>,
    /// Gradient fill (wins over `color`), spanning the word.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gradient: Option<CaptionGradient>,
    /// Size multiplier, drawn around the word's centre (neighbours do not move).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// 0..1, multiplies the word's text, outline, shadow and glow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// Font family.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Font weight 100..900.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// A box or pill behind the word.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<CaptionWordBox>,
    /// A glow around the word.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<CaptionGlow>,
}

impl CaptionWordStyle {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    /// `self` with every field `over` sets replaced by `over`'s.
    pub fn then(&self, over: &CaptionWordStyle) -> CaptionWordStyle {
        CaptionWordStyle {
            color: over.color.or(self.color),
            gradient: over.gradient.or(self.gradient),
            scale: over.scale.or(self.scale),
            opacity: over.opacity.or(self.opacity),
            font: over.font.clone().or_else(|| self.font.clone()),
            weight: over.weight.or(self.weight),
            italic: over.italic.or(self.italic),
            bg: over.bg.or(self.bg),
            glow: over.glow.or(self.glow),
        }
    }
}

/// Page rules a look wants when captions are made from the transcript (`transcript.createCaptions
/// {preset}`). Unset = the command's defaults (42 characters, 2 lines, no word limit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct CaptionGrouping {
    /// Most characters on one line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u32>,
    /// Most lines on one page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<u32>,
    /// Most words on one page (1 = one word at a time).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_words: Option<u32>,
}

impl CaptionGrouping {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Animation kinds (spec 097 items 6-8), evaluated from time alone by the renderer
/// (`assembly_captions::motion`). One list for every slot; [`CaptionMotionKind::fits`] says which
/// slot a kind belongs to (`in`: entrances, `out`: exits, `active`/`key`: emphasis).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum CaptionMotionKind {
    #[default]
    None,
    // entrances (`in`)
    FadeIn,
    PopIn,
    BounceIn,
    ScaleIn,
    DropIn,
    SlideUp,
    SlideDown,
    SlideLeft,
    SlideRight,
    BlurIn,
    TypeOn,
    WipeIn,
    GlitchIn,
    // exits (`out`)
    FadeOut,
    PopOut,
    ScaleOut,
    SlideDownOut,
    SlideUpOut,
    BlurOut,
    // emphasis (`active`, `key`)
    Pop,
    Bounce,
    Lift,
    Wiggle,
    Shake,
    Pulse,
    Slam,
}

/// The four animation slots of a look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionMotionSlot {
    In,
    Out,
    Active,
    Key,
}

impl CaptionMotionKind {
    /// Whether the kind belongs in `slot` (`none` fits every slot). Emphasis kinds fit both
    /// `active` and `key`.
    pub fn fits(self, slot: CaptionMotionSlot) -> bool {
        use CaptionMotionKind as K;
        match self {
            K::None => true,
            K::FadeIn
            | K::PopIn
            | K::BounceIn
            | K::ScaleIn
            | K::DropIn
            | K::SlideUp
            | K::SlideDown
            | K::SlideLeft
            | K::SlideRight
            | K::BlurIn
            | K::TypeOn
            | K::WipeIn
            | K::GlitchIn => slot == CaptionMotionSlot::In,
            K::FadeOut | K::PopOut | K::ScaleOut | K::SlideDownOut | K::SlideUpOut | K::BlurOut => slot == CaptionMotionSlot::Out,
            K::Pop | K::Bounce | K::Lift | K::Wiggle | K::Shake | K::Pulse | K::Slam => matches!(slot, CaptionMotionSlot::Active | CaptionMotionSlot::Key),
        }
    }
}

/// What one animation moves as a unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum CaptionMotionUnit {
    Caption,
    Line,
    #[default]
    Word,
    /// Letter by letter (entrances only; elsewhere it acts as `word`).
    Letter,
}

/// One animation of the look.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct CaptionMotion {
    pub kind: CaptionMotionKind,
    /// Seconds; 0 = the kind's own default.
    #[serde(skip_serializing_if = "is_zero")]
    pub duration: f32,
    #[serde(skip_serializing_if = "is_word")]
    pub unit: CaptionMotionUnit,
    /// Strength, 1 = the kind's default.
    #[serde(skip_serializing_if = "is_one")]
    pub amount: f32,
}

impl Default for CaptionMotion {
    fn default() -> Self {
        Self { kind: CaptionMotionKind::None, duration: 0.0, unit: CaptionMotionUnit::Word, amount: 1.0 }
    }
}

impl CaptionMotion {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

/// The look's animation slot: entrance, exit, the active (spoken) word and key words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct CaptionAnimation {
    #[serde(rename = "in", skip_serializing_if = "CaptionMotion::is_none")]
    pub enter: CaptionMotion,
    #[serde(rename = "out", skip_serializing_if = "CaptionMotion::is_none")]
    pub exit: CaptionMotion,
    #[serde(skip_serializing_if = "CaptionMotion::is_none")]
    pub active: CaptionMotion,
    #[serde(skip_serializing_if = "CaptionMotion::is_none")]
    pub key: CaptionMotion,
}

impl CaptionAnimation {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// Every slot holds a kind that belongs there (`animation.in: "pop"` is an error).
    pub fn check(&self) -> Result<(), String> {
        for (name, m, slot) in [
            ("in", &self.enter, CaptionMotionSlot::In),
            ("out", &self.exit, CaptionMotionSlot::Out),
            ("active", &self.active, CaptionMotionSlot::Active),
            ("key", &self.key, CaptionMotionSlot::Key),
        ] {
            if !m.kind.fits(slot) {
                let kind = serde_json::to_value(m.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                return Err(format!("animation.{name}: `{kind}` is not an `{name}` kind"));
            }
        }
        Ok(())
    }
}

/// Where a word is in the speech at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WordState {
    /// Not spoken yet.
    Upcoming,
    /// Being spoken.
    Active,
    /// Already spoken.
    Spoken,
}

impl WordState {
    /// State of word `k` when word `active` is being spoken.
    pub fn of(k: usize, active: usize) -> WordState {
        match k.cmp(&active) {
            std::cmp::Ordering::Less => WordState::Spoken,
            std::cmp::Ordering::Equal => WordState::Active,
            std::cmp::Ordering::Greater => WordState::Upcoming,
        }
    }
}

pub(crate) fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}
fn is_word(u: &CaptionMotionUnit) -> bool {
    *u == CaptionMotionUnit::Word
}
pub(crate) fn is_600(v: &u16) -> bool {
    *v == 600
}

impl CaptionStyle {
    /// Every top-level field name of the look (the keys `merge_look` accepts).
    pub const FIELDS: &'static [&'static str] = &[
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
        "weight",
        "italic",
        "case",
        "letter_spacing",
        "gradient",
        "glow",
        "shadow_blur",
        "shadow_offset",
        "background_mode",
        "background_pad",
        "background_radius",
        "upcoming",
        "active",
        "spoken",
        "key",
        "group",
        "platform",
        "animation",
        "preset",
    ];

    /// The look's active-word style. The older `highlight` colour stands for "the spoken word in
    /// bold, in this colour" when `active` is not set.
    pub fn active_look(&self) -> CaptionWordStyle {
        match (self.active.is_empty(), self.highlight) {
            (true, Some(c)) => CaptionWordStyle { color: Some(c), weight: Some(700), ..Default::default() },
            _ => self.active.clone(),
        }
    }

    /// Whether the look draws words differently while they are spoken.
    pub fn lights_words(&self) -> bool {
        self.highlight.is_some() || !self.active.is_empty() || !self.upcoming.is_empty() || !self.spoken.is_empty()
    }

    /// The overrides a word gets over the track look: its state (None = no time, so no state),
    /// `key` for key words, then its own style.
    pub fn word_look(&self, state: Option<WordState>, key: bool, own: &CaptionWordStyle) -> CaptionWordStyle {
        let mut w = match state {
            None => CaptionWordStyle::default(),
            Some(WordState::Upcoming) => self.upcoming.clone(),
            Some(WordState::Active) => self.active_look(),
            Some(WordState::Spoken) => self.spoken.clone(),
        };
        if key {
            w = w.then(&self.key);
        }
        w.then(own)
    }

    /// The drawn case (`case`, or capitals for the older `uppercase` flag).
    pub fn text_case(&self) -> CaptionCase {
        match self.case {
            CaptionCase::None if self.uppercase => CaptionCase::Upper,
            c => c,
        }
    }
}

/// The look with `partial` (JSON) applied: objects merge into the look field by field, arrays and
/// values replace, `null` resets a field to its default, `"#rrggbb"` / `"#rrggbbaa"` strings are
/// colours, camelCase keys are read as snake_case. `"reset": true` starts from the default look
/// (keeping `reserve`, which belongs to the sequence, not the look). Unknown fields are an error.
pub fn merge_look(style: &CaptionStyle, partial: &Value) -> Result<CaptionStyle, String> {
    let mut partial = normalize(partial);
    let Some(obj) = partial.as_object_mut() else { return Err("a look is a JSON object".into()) };
    let reset = obj.remove("reset").and_then(|v| v.as_bool()).unwrap_or(false);
    if let Some(k) = obj.keys().find(|k| !CaptionStyle::FIELDS.contains(&k.as_str())) {
        return Err(format!("unknown look field `{k}`"));
    }
    let base = if reset { CaptionStyle { reserve: style.reserve, ..CaptionStyle::default() } } else { style.clone() };
    let mut v = serde_json::to_value(&base).map_err(|e| e.to_string())?;
    deep_merge(&mut v, &partial);
    let look: CaptionStyle = serde_json::from_value(v).map_err(|e| e.to_string())?;
    look.animation.check()?;
    Ok(look)
}

/// camelCase keys to snake_case, `"#hex"` strings to `[r, g, b, a]`.
fn normalize(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (snake(k), normalize(v))).collect::<Map<_, _>>()),
        Value::Array(a) => Value::Array(a.iter().map(normalize).collect()),
        Value::String(s) => hex_color(s).map(|c| Value::from(c.to_vec())).unwrap_or_else(|| v.clone()),
        _ => v.clone(),
    }
}

fn snake(k: &str) -> String {
    let mut out = String::with_capacity(k.len() + 4);
    for ch in k.chars() {
        if ch.is_ascii_uppercase() {
            out.push('_');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// `#rrggbb` / `#rrggbbaa`.
pub fn hex_color(s: &str) -> Option<[u8; 4]> {
    let h = s.strip_prefix('#')?;
    let b = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => Some([b(0)?, b(2)?, b(4)?, 255]),
        8 => Some([b(0)?, b(2)?, b(4)?, b(6)?]),
        _ => None,
    }
}

fn deep_merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if v.is_null() {
                    b.remove(k);
                } else if let Some(slot) = b.get_mut(k).filter(|s| s.is_object() && v.is_object()) {
                    deep_merge(slot, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// The look as compact JSON: only fields that differ from the default look, colours as `#hex`.
pub fn look_json(style: &CaptionStyle) -> Value {
    let (Ok(Value::Object(mut v)), Ok(Value::Object(d))) = (serde_json::to_value(style), serde_json::to_value(CaptionStyle::default())) else {
        return Value::Null;
    };
    v.retain(|k, x| d.get(k) != Some(x));
    hexify(Value::Object(v))
}

fn hexify(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, hexify(v))).collect()),
        Value::Array(a) if a.len() == 4 && a.iter().all(|x| x.as_u64().is_some_and(|n| n <= 255)) => {
            let c: Vec<u64> = a.iter().filter_map(Value::as_u64).collect();
            // an [x, y] pair or a 4-float box stays numeric; 4 small integers are a colour
            let s = c.iter().map(|n| format!("{n:02x}")).collect::<String>();
            Value::String(if c.get(3) == Some(&255) { format!("#{}", s.get(..6).unwrap_or(&s)) } else { format!("#{s}") })
        }
        Value::Array(a) => Value::Array(a.into_iter().map(hexify).collect()),
        // f32 fields come out as 0.05000000074505806; 4 decimals is plenty for a look
        Value::Number(n) if !n.is_i64() && !n.is_u64() => {
            n.as_f64().and_then(|f| serde_json::Number::from_f64((f * 1e4).round() / 1e4)).map_or(Value::Number(n), Value::Number)
        }
        x => x,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn old_style_json_loads_and_saves_unchanged() {
        let old = json!({"font":"Inter","size":60.0,"color":[255,255,255,255],"background":false,"background_color":[0,0,0,191],
            "align":"Center","anchor":"Bottom","margin":0.25,"line_spacing":1.25,"outline":3.0,"outline_color":[0,0,0,255],
            "shadow":0.0,"shadow_color":[0,0,0,191],"highlight":[255,212,0,255]});
        let s: CaptionStyle = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&s).unwrap(), old, "no new keys written for an old look");
    }

    #[test]
    fn merge_is_deep_and_forgiving() {
        let s = CaptionStyle::default();
        let a = merge_look(&s, &json!({"activeWord": 1})).unwrap_err();
        assert!(a.contains("active_word"), "{a}");
        let s = merge_look(&s, &json!({"active": {"color": "#ffd400", "bg": {"color": "#000000aa", "radius": 0.5}}, "letterSpacing": 0.05})).unwrap();
        assert_eq!(s.active.color, Some([255, 212, 0, 255]));
        assert_eq!(s.active.bg.map(|b| b.color), Some([0, 0, 0, 170]));
        assert_eq!(s.letter_spacing, 0.05);
        // deep: setting the scale keeps the colour; null clears one field
        let s = merge_look(&s, &json!({"active": {"scale": 1.2, "bg": null}})).unwrap();
        assert_eq!((s.active.color, s.active.scale, s.active.bg), (Some([255, 212, 0, 255]), Some(1.2), None));
        // nested typos are errors too
        assert!(merge_look(&s, &json!({"active": {"colour": "#fff000"}})).is_err());
        assert!(merge_look(&s, &json!({"case": "shouty"})).is_err());
        // reset keeps the reserved edges
        let mut r = s.clone();
        r.reserve.right_px = 480.0;
        let r = merge_look(&r, &json!({"reset": true, "size": 70})).unwrap();
        assert_eq!((r.size, r.reserve.right_px, r.active.is_empty()), (70.0, 480.0, true));
        assert!(merge_look(&s, &json!([1])).is_err());
    }

    #[test]
    fn word_look_layers_state_key_and_own() {
        let s = merge_look(
            &CaptionStyle::default(),
            &json!({"upcoming": {"opacity": 0.4}, "active": {"color": "#ffff00", "scale": 1.1}, "key": {"color": "#ff0000", "weight": 900}}),
        )
        .unwrap();
        let own = CaptionWordStyle { scale: Some(2.0), ..Default::default() };
        assert_eq!(s.word_look(None, false, &Default::default()), CaptionWordStyle::default());
        assert_eq!(s.word_look(Some(WordState::Upcoming), false, &Default::default()).opacity, Some(0.4));
        let k = s.word_look(Some(WordState::Active), true, &own);
        assert_eq!((k.color, k.weight, k.scale), (Some([255, 0, 0, 255]), Some(900), Some(2.0)));
        assert_eq!(s.word_look(Some(WordState::Spoken), false, &Default::default()), CaptionWordStyle::default());
        // the older highlight colour means: spoken word bold in that colour
        let h = CaptionStyle { highlight: Some([1, 2, 3, 255]), ..Default::default() };
        assert_eq!(
            h.word_look(Some(WordState::Active), false, &Default::default()),
            CaptionWordStyle { color: Some([1, 2, 3, 255]), weight: Some(700), ..Default::default() }
        );
        assert!(h.lights_words() && !CaptionStyle::default().lights_words());
        assert_eq!(WordState::of(1, 2), WordState::Spoken);
    }

    #[test]
    fn look_json_is_compact() {
        assert_eq!(look_json(&CaptionStyle::default()), json!({}));
        let s = merge_look(&CaptionStyle::default(), &json!({"size": 80, "active": {"color": "#ffd400"}, "background_color": "#00000080"})).unwrap();
        assert_eq!(look_json(&s), json!({"size": 80.0, "active": {"color": "#ffd400"}, "background_color": "#00000080"}));
        // it reads back to the same look
        assert_eq!(merge_look(&CaptionStyle::default(), &look_json(&s)).unwrap(), s);
    }

    #[test]
    fn animation_kinds_merge_and_belong_to_their_slot() {
        let s = merge_look(
            &CaptionStyle::default(),
            &json!({"animation": {"in": {"kind": "type-on", "unit": "letter", "duration": 0.05}, "out": {"kind": "slide-down-out"}, "active": {"kind": "pop", "amount": 2}, "key": {"kind": "slam"}}}),
        )
        .unwrap();
        assert_eq!(s.animation.enter.kind, CaptionMotionKind::TypeOn);
        assert_eq!(s.animation.enter.unit, CaptionMotionUnit::Letter);
        assert_eq!(s.animation.exit.kind, CaptionMotionKind::SlideDownOut);
        assert_eq!(s.animation.active.amount, 2.0);
        assert_eq!(look_json(&s)["animation"]["in"], json!({"kind": "type-on", "duration": 0.05, "unit": "letter"}));
        assert_eq!(merge_look(&CaptionStyle::default(), &look_json(&s)).unwrap(), s);
        let e = merge_look(&CaptionStyle::default(), &json!({"animation": {"in": {"kind": "pop"}}})).unwrap_err();
        assert!(e.contains("animation.in") && e.contains("pop"), "{e}");
        assert!(merge_look(&CaptionStyle::default(), &json!({"animation": {"out": {"kind": "pop-in"}}})).is_err());
        assert!(merge_look(&CaptionStyle::default(), &json!({"animation": {"key": {"kind": "spin"}}})).is_err());
        // emphasis kinds fit both active and key
        assert!(merge_look(&CaptionStyle::default(), &json!({"animation": {"active": {"kind": "slam"}, "key": {"kind": "lift"}}})).is_ok());
    }

    #[test]
    fn every_serialized_field_is_listed() {
        let s = merge_look(
            &CaptionStyle::default(),
            &json!({"weight": 800, "italic": true, "case": "title", "letter_spacing": 0.1, "gradient": {"from": "#ffffff", "to": "#ff0000"},
                "glow": {"radius": 8, "color": "#00ffff"}, "shadow_blur": 4, "shadow_offset": [3, 3], "background_mode": "word", "background_pad": [0.2, 0.1],
                "background_radius": 0.5, "upcoming": {"opacity": 0.5}, "active": {"scale": 1.2}, "spoken": {"color": "#cccccc"}, "key": {"italic": true},
                "group": {"max_words": 3}, "platform": "tiktok", "preset": "x", "y": 0.6, "animation": {"in": {"kind": "pop-in", "unit": "letter"}}, "uppercase": true, "highlight": "#ff0000",
                "reserve": {"left_px": 1.0}}),
        )
        .unwrap();
        let v = serde_json::to_value(&s).unwrap();
        for k in v.as_object().unwrap().keys() {
            assert!(CaptionStyle::FIELDS.contains(&k.as_str()), "{k} missing from FIELDS");
        }
        assert_eq!(v.as_object().unwrap().len(), CaptionStyle::FIELDS.len());
    }
}
