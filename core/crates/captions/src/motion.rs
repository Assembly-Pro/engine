//! Caption animation (spec 097 items 6 entrance/exit, 7 active word, 8 key words).
//!
//! The renderer ([`crate::draw`]) asks [`word_pose`] for every word of the caption at caption-relative
//! time `t` and draws the word moved, scaled, rotated, faded, blurred, wiped and split by the answer.
//! Letter-level entrances (`unit: "letter"`, and `type-on` in any unit) also ask [`letter_pose`] for
//! each letter. A pose is a pure function of (look, caption, word, t): no state, no randomness, so
//! scrubbing draws the same as playing. Noise (shake, glitch) is seeded from the word/letter index.
//!
//! Timing (`d` = the motion's duration, or the kind's default when 0):
//! - `in`, unit `word`: each word enters when it is spoken (its own start time); `caption`: all at
//!   once at the caption start; `line`: lines one after another (stagger `d * 0.4`); `letter`: letters
//!   one after another (stagger `d * 0.15`, squeezed so all letters start in the first 60 % of the
//!   caption). `type-on` reveals letters hard: unit `word` types each word as it is spoken (`d` per
//!   letter, squeezed to finish before the next word), other units type the whole caption at `d` per
//!   letter (squeezed to 60 % of the caption).
//! - `out`: ends at the caption end; unit `caption`/`line`: together; `word`/`letter`: word by word
//!   with a 0.04 s stagger. In and out are squeezed to at most half the caption each.
//! - `active`: while the word is the spoken word, with a short ease in and out (no snapping).
//! - `key`: key words, from when they appear to the caption end.
//! - `amount` (0..3, default 1) scales distances, sizes and angles.

use assembly_project::{Caption, CaptionMotion, CaptionMotionKind as K, CaptionMotionUnit as U, CaptionStyle, WordState};
use assembly_time::Tick;

/// What a pose scales and rotates around.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PoseOrigin {
    /// The word's own centre (a letter's centre for a letter pose).
    #[default]
    Word,
    /// The centre of the word's line (a whole line popping in as one).
    Line,
    /// The centre of the caption block.
    Caption,
}

/// How one word (or letter) is drawn at a time, over its laid-out place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WordPose {
    /// Offset in pixels at 1080 lines (scaled with the frame height), right and down.
    pub dx: f32,
    pub dy: f32,
    /// Size multiplier around `origin` (multiplies the look's word `scale`).
    pub scale: f32,
    /// Clockwise rotation in degrees around `origin`.
    pub rotate: f32,
    /// 0..1, multiplies the word's opacity (text, outline, shadow, glow, box).
    pub opacity: f32,
    pub origin: PoseOrigin,
    /// Blur of the word's letters (Gaussian sigma ~ blur / 2), px at 1080. Emoji are not blurred.
    pub blur: f32,
    /// 0..1, the share of the word shown left to right (a wipe; soft edge). 1 = all.
    pub reveal: f32,
    /// RGB-split distance, px at 1080: red and cyan copies of the letters drawn under them, left
    /// and right (glitch). Emoji are never split or tinted.
    pub split: f32,
}

impl WordPose {
    pub const IDENTITY: WordPose =
        WordPose { dx: 0.0, dy: 0.0, scale: 1.0, rotate: 0.0, opacity: 1.0, origin: PoseOrigin::Word, blur: 0.0, reveal: 1.0, split: 0.0 };
    pub fn is_identity(&self) -> bool {
        self.dx == 0.0
            && self.dy == 0.0
            && self.scale == 1.0
            && self.rotate == 0.0
            && self.opacity == 1.0
            && self.blur == 0.0
            && self.reveal >= 1.0
            && self.split == 0.0
    }
    /// Whether the pose moves the word (needs its own transform).
    pub fn moves(&self) -> bool {
        self.dx != 0.0 || self.dy != 0.0 || self.scale != 1.0 || self.rotate != 0.0
    }

    /// `self` followed by `o`: offsets and angles add, scales and opacities multiply. The origin is
    /// `self`'s when it scales or turns, else `o`'s.
    fn then(self, o: WordPose) -> WordPose {
        let origin = if (self.scale != 1.0 || self.rotate != 0.0) && self.origin != PoseOrigin::Word { self.origin } else { o.origin };
        WordPose {
            dx: self.dx + o.dx,
            dy: self.dy + o.dy,
            scale: self.scale * o.scale,
            rotate: self.rotate + o.rotate,
            opacity: self.opacity * o.opacity,
            origin,
            blur: self.blur + o.blur,
            reveal: self.reveal.min(o.reveal),
            split: self.split.max(o.split),
        }
    }
}

// ---- default durations (seconds) ----

/// The kind's default duration: the entrance/exit length; for `active`/`key` the rise time (pop,
/// lift, slam), the hop length (bounce) or the period (wiggle, shake, pulse); for `type-on` the time
/// per letter.
pub fn default_duration(kind: K) -> f32 {
    match kind {
        K::None => 0.0,
        K::FadeIn | K::FadeOut => 0.25,
        K::PopIn => 0.3,
        K::BounceIn => 0.55,
        K::ScaleIn => 0.35,
        K::DropIn => 0.4,
        K::SlideUp | K::SlideDown | K::SlideLeft | K::SlideRight => 0.35,
        K::BlurIn | K::BlurOut => 0.4,
        K::TypeOn => 0.045,
        K::WipeIn => 0.35,
        K::GlitchIn => 0.3,
        K::PopOut => 0.25,
        K::ScaleOut | K::SlideDownOut | K::SlideUpOut => 0.3,
        K::Pop => 0.15,
        K::Bounce => 0.35,
        K::Lift => 0.12,
        K::Wiggle => 0.3,
        K::Shake => 0.08,
        K::Pulse => 0.6,
        K::Slam => 0.22,
    }
}

fn dur(m: &CaptionMotion) -> f32 {
    if m.duration.is_finite() && m.duration > 0.0 { m.duration.min(10.0) } else { default_duration(m.kind) }
}

fn amount(m: &CaptionMotion) -> f32 {
    if m.amount.is_finite() { m.amount.clamp(0.0, 3.0) } else { 1.0 }
}

fn secs(t: Tick) -> f32 {
    t.seconds() as f32
}

// ---- easing ----

fn clamp01(p: f32) -> f32 {
    if p.is_finite() { p.clamp(0.0, 1.0) } else { 1.0 }
}
fn smooth(p: f32) -> f32 {
    let p = clamp01(p);
    p * p * (3.0 - 2.0 * p)
}
fn out_cubic(p: f32) -> f32 {
    let q = 1.0 - clamp01(p);
    1.0 - q * q * q
}
fn in_cubic(p: f32) -> f32 {
    let p = clamp01(p);
    p * p * p
}
/// Ease out with an overshoot of strength `s` (1.7 ~ 10 %).
fn out_back(p: f32, s: f32) -> f32 {
    let q = clamp01(p) - 1.0;
    1.0 + (s + 1.0) * q * q * q + s * q * q
}
/// Ease in that first pulls back (strength `s`).
fn in_back(p: f32, s: f32) -> f32 {
    let p = clamp01(p);
    (s + 1.0) * p * p * p - s * p * p
}
/// A damped spring from 0 to exactly 1 at p = 1 (first overshoot ~26 %).
fn spring(p: f32) -> f32 {
    let p = clamp01(p);
    if p >= 1.0 {
        return 1.0;
    }
    1.0 - (-6.0 * p).exp() * (4.5 * std::f32::consts::PI * p).cos()
}

/// Deterministic noise in -1..1 for (seed, step).
fn hash(seed: u32, step: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ step.wrapping_mul(0x85EB_CA6B) ^ 0x27D4_EB2F;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

/// Smooth deterministic wobble in about -1..1 at time `t` (seconds), main period `period`.
fn wobble(seed: u32, t: f32, period: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let f = 1.0 / period.max(0.01);
    let (p1, p2) = (hash(seed, 1) * tau, hash(seed, 2) * tau);
    0.65 * (tau * f * t + p1).sin() + 0.35 * (tau * f * 1.73 * t + p2).sin()
}

// ---- entrance / exit shapes ----

/// The entrance pose at progress `p` (0 = start, 1 = done) for amount `a`, seeded by `seed`.
pub fn enter_pose(kind: K, p: f32, a: f32, seed: u32) -> WordPose {
    if p >= 1.0 {
        return WordPose::IDENTITY;
    }
    let p = clamp01(p);
    let fast = |k: f32| smooth(p * k);
    let mut w = WordPose::IDENTITY;
    match kind {
        K::FadeIn => w.opacity = smooth(p),
        K::PopIn => {
            let s0 = (1.0 - 0.6 * a).max(0.05);
            w.scale = s0 + (1.0 - s0) * out_back(p, 2.5);
            w.opacity = fast(4.0);
        }
        K::BounceIn => {
            let s0 = (1.0 - 0.8 * a).max(0.05);
            w.scale = s0 + (1.0 - s0) * spring(p);
            w.opacity = fast(5.0);
        }
        K::ScaleIn => {
            w.scale = 1.0 - 0.3 * a * (1.0 - out_cubic(p));
            w.opacity = out_cubic(p);
        }
        K::DropIn => {
            w.dy = -70.0 * a * (1.0 - out_back(p, 1.4));
            w.opacity = fast(3.0);
        }
        K::SlideUp => {
            w.dy = 45.0 * a * (1.0 - out_cubic(p));
            w.opacity = fast(2.0);
        }
        K::SlideDown => {
            w.dy = -45.0 * a * (1.0 - out_cubic(p));
            w.opacity = fast(2.0);
        }
        K::SlideLeft => {
            w.dx = 70.0 * a * (1.0 - out_cubic(p));
            w.opacity = fast(2.0);
        }
        K::SlideRight => {
            w.dx = -70.0 * a * (1.0 - out_cubic(p));
            w.opacity = fast(2.0);
        }
        K::BlurIn => {
            w.blur = 14.0 * a * (1.0 - out_cubic(p));
            w.opacity = fast(1.5);
        }
        K::WipeIn => w.reveal = smooth(p),
        K::GlitchIn => {
            let step = (p * 10.0) as u32;
            let left = 1.0 - p;
            w.dx = 14.0 * a * hash(seed, step) * left;
            w.dy = 3.0 * a * hash(seed.wrapping_add(77), step) * left;
            w.split = 8.0 * a * left;
            w.opacity = if p > 0.7 || hash(seed.wrapping_add(31), step) > -0.4 { fast(6.0) } else { 0.25 * fast(6.0) };
        }
        // type-on is letter-level (`letter_pose`); others are not entrances
        _ => {}
    }
    w
}

/// The exit pose at progress `q` (0 = still in place, 1 = gone) for amount `a`.
pub fn exit_pose(kind: K, q: f32, a: f32) -> WordPose {
    if q <= 0.0 {
        return WordPose::IDENTITY;
    }
    let q = clamp01(q);
    let mut w = WordPose::IDENTITY;
    match kind {
        K::FadeOut => w.opacity = 1.0 - smooth(q),
        K::PopOut => {
            let s1 = (1.0 - 0.7 * a).max(0.05);
            // swells a little, then shrinks away
            w.scale = 1.0 - (1.0 - s1) * in_back(q, 2.5);
            w.opacity = 1.0 - smooth((q - 0.4) / 0.6);
        }
        K::ScaleOut => {
            w.scale = 1.0 - 0.3 * a * in_cubic(q);
            w.opacity = 1.0 - smooth(q);
        }
        K::SlideDownOut => {
            w.dy = 45.0 * a * in_cubic(q);
            w.opacity = 1.0 - smooth(q);
        }
        K::SlideUpOut => {
            w.dy = -45.0 * a * in_cubic(q);
            w.opacity = 1.0 - smooth(q);
        }
        K::BlurOut => {
            w.blur = 14.0 * a * in_cubic(q);
            w.opacity = 1.0 - smooth(q);
        }
        _ => {}
    }
    w
}

/// An emphasis pose (`active` / `key` kinds) `u` seconds after it started, `d` its duration,
/// `env` 0..1 its envelope (eases it in and out), seeded by `seed`.
pub fn emphasis_pose(kind: K, u: f32, d: f32, a: f32, env: f32, seed: u32) -> WordPose {
    let mut w = WordPose::IDENTITY;
    if env <= 0.0 || u < 0.0 {
        return w;
    }
    let tau = std::f32::consts::TAU;
    let d = d.max(0.01);
    match kind {
        K::Pop => w.scale = 1.0 + 0.18 * a * out_back(u / d, 2.0) * env,
        K::Bounce => {
            let p = clamp01(u / d);
            // one hop with a small second hop, back on the line at the end
            let hop = (1.5 * std::f32::consts::PI * p).sin().abs() * (1.0 - p).sqrt();
            w.dy = -18.0 * a * hop * env;
            w.scale = 1.0 + 0.05 * a * env;
        }
        K::Lift => {
            let r = smooth(u / d) * env;
            w.dy = -10.0 * a * r;
            w.scale = 1.0 + 0.04 * a * r;
        }
        K::Wiggle => w.rotate = 7.0 * a * (tau * u / d + hash(seed, 9) * 0.5).sin() * env,
        K::Shake => {
            w.dx = 4.0 * a * wobble(seed, u, d) * env;
            w.dy = 3.0 * a * wobble(seed.wrapping_add(1000), u, d * 1.3) * env;
        }
        K::Pulse => w.scale = 1.0 + 0.1 * a * (0.5 - 0.5 * (tau * u / d).cos()) * env,
        K::Slam => {
            let p = clamp01(u / d);
            let q = 1.0 - p;
            // big to normal with a quick hit: a small dip under size right as it lands
            w.scale = 1.0 + (1.2 * a * q * q * q * q - 0.08 * a * (std::f32::consts::PI * p).sin() * p) * env;
            w.opacity = 1.0 - (1.0 - smooth(p * 4.0)) * env;
        }
        _ => {}
    }
    w
}

// ---- per-caption timing ----

/// Number of letters (chars) of word `k` and of all words before it.
fn letters(c: &Caption, k: usize) -> (usize, usize) {
    let before = c.words.iter().take(k).map(|w| w.text.chars().count()).sum();
    (c.words.get(k).map(|w| w.text.chars().count()).unwrap_or(0), before)
}

fn word_start(c: &Caption, k: usize) -> f32 {
    c.words.get(k).map(|w| secs(w.start)).unwrap_or(0.0).max(0.0)
}

/// When word `k` (on line `line`) starts entering, and the entrance length, for motion `m`.
fn enter_window(m: &CaptionMotion, c: &Caption, k: usize, line: usize, total: f32) -> (f32, f32) {
    let d = dur(m).min(total * 0.5).max(0.001);
    let start = match m.unit {
        U::Word => word_start(c, k),
        U::Caption | U::Letter => 0.0,
        U::Line => line as f32 * d * 0.4,
    };
    (start.min(total), d)
}

/// Whether the entrance is drawn letter by letter.
pub fn letter_level(look: &CaptionStyle) -> bool {
    let m = &look.animation.enter;
    m.kind == K::TypeOn || (m.unit == U::Letter && m.kind.fits(assembly_project::CaptionMotionSlot::In) && m.kind != K::None)
}

/// The entrance pose of letter `i` of word `k` at caption-relative `t`, for letter-level entrances
/// ([`letter_level`]); None when the letter is fully in (or the entrance is not letter-level).
pub fn letter_pose(look: &CaptionStyle, c: &Caption, k: usize, i: usize, t: Option<Tick>) -> Option<WordPose> {
    let t = secs(t?);
    if !letter_level(look) {
        return None;
    }
    let m = &look.animation.enter;
    let total = secs(c.duration).max(0.001);
    let n_all: usize = c.words.iter().map(|w| w.text.chars().count()).sum::<usize>().max(1);
    let (n_word, before) = letters(c, k);
    let a = amount(m);
    if m.kind == K::TypeOn {
        let shown_at = if m.unit == U::Word {
            let start = word_start(c, k);
            let next = c.words.get(k + 1).map(|w| secs(w.start)).unwrap_or(total).max(start + 0.001);
            let per = dur(m).min((next - start) / n_word.max(1) as f32);
            start + per * i as f32
        } else {
            let per = dur(m).min(total * 0.6 / n_all as f32);
            per * (before + i) as f32
        };
        return (t < shown_at).then_some(WordPose { opacity: 0.0, ..WordPose::IDENTITY });
    }
    let d = dur(m).min(total * 0.5).max(0.001);
    let stagger = (d * 0.15).min(total * 0.6 / n_all as f32);
    let start = stagger * (before + i) as f32;
    let p = (t - start) / d;
    let w = enter_pose(m.kind, p, a, (before + i) as u32);
    (!w.is_identity()).then_some(w)
}

/// The pose of word `k` of `c` (on wrapped line `line`; state `state` at `t`, caption-relative;
/// None = drawn without time, e.g. a thumbnail or a layout check) under `look`'s animation.
/// Letter-level entrances are left to [`letter_pose`].
pub fn word_pose(look: &CaptionStyle, c: &Caption, k: usize, line: usize, state: Option<WordState>, t: Option<Tick>) -> WordPose {
    let anim = &look.animation;
    if anim.is_none() {
        return WordPose::IDENTITY;
    }
    let Some(t) = t else { return WordPose::IDENTITY };
    let t = secs(t);
    let total = secs(c.duration).max(0.001);
    let n = c.words.len().max(1);
    let mut pose = WordPose::IDENTITY;

    // entrance (word / line / caption units)
    let m = &anim.enter;
    let mut shown_from = 0.0;
    if m.kind != K::None && m.kind.fits(assembly_project::CaptionMotionSlot::In) {
        let (start, d) = enter_window(m, c, k, line, total);
        shown_from = start;
        if !letter_level(look) {
            let mut w = enter_pose(m.kind, (t - start) / d, amount(m), k as u32);
            w.origin = match m.unit {
                U::Caption => PoseOrigin::Caption,
                U::Line => PoseOrigin::Line,
                U::Word | U::Letter => PoseOrigin::Word,
            };
            pose = w;
        }
    }

    // exit, ending at the caption end
    let m = &anim.exit;
    if m.kind != K::None && m.kind.fits(assembly_project::CaptionMotionSlot::Out) {
        let mut d = dur(m).max(0.001);
        let mut stagger = if matches!(m.unit, U::Word | U::Letter) { 0.04 } else { 0.0 };
        let span = d + stagger * (n - 1) as f32;
        let f = (total * 0.5 / span).min(1.0);
        d *= f;
        stagger *= f;
        let start = total - d - stagger * (n.saturating_sub(1 + k)) as f32;
        let mut w = exit_pose(m.kind, (t - start) / d, amount(m));
        w.origin = match m.unit {
            U::Caption => PoseOrigin::Caption,
            U::Line => PoseOrigin::Line,
            U::Word | U::Letter => PoseOrigin::Word,
        };
        pose = pose.then(w);
    }

    // the spoken word: from its start to the next word's start, eased in and out
    let m = &anim.active;
    if m.kind != K::None && state == Some(WordState::Active) && m.kind.fits(assembly_project::CaptionMotionSlot::Active) {
        let a0 = word_start(c, k);
        let a1 = c.words.get(k + 1).map(|w| secs(w.start)).unwrap_or(total).max(a0 + 0.001);
        let ease = (0.08f32).min((a1 - a0) / 2.0).max(0.001);
        let env = smooth((t - a0) / ease) * smooth((a1 - t) / ease);
        pose = pose.then(emphasis_pose(m.kind, t - a0, dur(m), amount(m), env, k as u32));
    }

    // key words: from when they appear to the caption end
    let m = &anim.key;
    if m.kind != K::None && c.words.get(k).is_some_and(|w| w.key) && m.kind.fits(assembly_project::CaptionMotionSlot::Key) {
        let k0 = shown_from;
        let env = if t >= k0 { 1.0 } else { 0.0 };
        pose = pose.then(emphasis_pose(m.kind, t - k0, dur(m), amount(m), env, k as u32 + 7919));
    }
    pose
}
