//! Platform safe zones: where a social app's own interface (top bar, caption/handle/music lines,
//! like/comment/share button rail) covers the picture. Shared by the caption checks (`qc.captions`)
//! and the monitor's Platform Safe Zone guide.
//!
//! Values are fractions of the frame, in from each edge. The platforms' published guides and
//! third-party templates disagree by a few percent and change with app updates, so every number here
//! is the conservative (larger) end of what we found (2026-11), for a 1080x1920 frame:
//!
//! | platform | left | top | right (button rail) | bottom |
//! |---|---|---|---|---|
//! | TikTok | 108 px (10%) | 288 px (15%) | 162 px (15%) | 672 px (35%) |
//! | Instagram Reels | 65 px (6%) | 270 px (14%) | 130 px (12%) | 672 px (35%) (Meta's ad guide: 14% top, 35% bottom, 6% sides) |
//! | YouTube Shorts | 65 px (6%) | 288 px (15%) | 162 px (15%) | 480 px (25%) |
//! | All platforms | the largest of the three on every edge |
//!
//! Only tall frames (9:16 and anything narrower than 4:5) get the platform boxes. Square and 4:5 feed
//! posts keep 6% clear on every edge (an assumption: the apps draw little over feed video); landscape
//! frames use the HD title-safe box, 90% of the frame (SMPTE ST 2046-1, EBU R95): 5% on every edge.

use serde::{Deserialize, Serialize};

/// The platform whose safe zone to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum SafePlatform {
    TikTok,
    Reels,
    Shorts,
    /// The union of the three: safe everywhere.
    All,
}

/// Fractions of the frame kept clear, in from each edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SafeInsets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

const fn insets(left: f32, top: f32, right: f32, bottom: f32) -> SafeInsets {
    SafeInsets { left, top, right, bottom }
}

/// 9:16 boxes (see the table above).
const TIKTOK: SafeInsets = insets(0.10, 0.15, 0.15, 0.35);
const REELS: SafeInsets = insets(0.06, 0.14, 0.12, 0.35);
const SHORTS: SafeInsets = insets(0.06, 0.15, 0.15, 0.25);
const ALL: SafeInsets = insets(0.10, 0.15, 0.15, 0.35);
/// Square / 4:5 feed posts, and landscape (title safe).
const FEED: SafeInsets = insets(0.06, 0.06, 0.06, 0.06);
const LANDSCAPE: SafeInsets = insets(0.05, 0.05, 0.05, 0.05);

impl SafePlatform {
    pub const ALL: [SafePlatform; 4] = [SafePlatform::TikTok, SafePlatform::Reels, SafePlatform::Shorts, SafePlatform::All];

    /// Command / JSON name.
    pub fn id(self) -> &'static str {
        match self {
            SafePlatform::TikTok => "tiktok",
            SafePlatform::Reels => "reels",
            SafePlatform::Shorts => "shorts",
            SafePlatform::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SafePlatform::TikTok => "TikTok",
            SafePlatform::Reels => "Instagram Reels",
            SafePlatform::Shorts => "YouTube Shorts",
            SafePlatform::All => "All Platforms",
        }
    }

    pub fn from_id(id: &str) -> Option<SafePlatform> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// The clear margins for a `w`x`h` frame: the platform box for tall frames, else the feed or
    /// landscape box (the same for every platform).
    pub fn insets(self, w: u32, h: u32) -> SafeInsets {
        let (w, h) = (w.max(1) as f32, h.max(1) as f32);
        if w / h > 1.25 {
            LANDSCAPE
        } else if w / h >= 0.8 {
            FEED
        } else {
            match self {
                SafePlatform::TikTok => TIKTOK,
                SafePlatform::Reels => REELS,
                SafePlatform::Shorts => SHORTS,
                SafePlatform::All => ALL,
            }
        }
    }
}

impl SafeInsets {
    /// The safe area of a `w`x`h` frame in pixels: `[x0, y0, x1, y1]`.
    pub fn rect(&self, w: f32, h: f32) -> [f32; 4] {
        [self.left * w, self.top * h, w - self.right * w, h - self.bottom * h]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_platforms_is_the_union_of_the_three() {
        let [t, r, s] = [SafePlatform::TikTok, SafePlatform::Reels, SafePlatform::Shorts].map(|p| p.insets(1080, 1920));
        let a = SafePlatform::All.insets(1080, 1920);
        assert_eq!(a.left, t.left.max(r.left).max(s.left));
        assert_eq!(a.top, t.top.max(r.top).max(s.top));
        assert_eq!(a.right, t.right.max(r.right).max(s.right));
        assert_eq!(a.bottom, t.bottom.max(r.bottom).max(s.bottom));
    }

    #[test]
    fn tiktok_9x16_box_in_pixels() {
        let [x0, y0, x1, y1] = SafePlatform::TikTok.insets(1080, 1920).rect(1080.0, 1920.0);
        assert_eq!([x0.round(), y0.round(), x1.round(), y1.round()], [108.0, 288.0, 918.0, 1248.0]);
    }

    #[test]
    fn square_and_landscape_frames_use_the_shared_boxes() {
        assert_eq!(SafePlatform::TikTok.insets(1080, 1080), FEED);
        assert_eq!(SafePlatform::Reels.insets(1080, 1350), FEED, "4:5 feed post");
        assert_eq!(SafePlatform::Shorts.insets(1920, 1080), LANDSCAPE);
        assert_eq!(SafePlatform::All.insets(0, 0), FEED, "a zero size never divides by zero");
    }

    #[test]
    fn ids_round_trip() {
        for p in SafePlatform::ALL {
            assert_eq!(SafePlatform::from_id(p.id()), Some(p));
            assert_eq!(serde_json::to_value(p).ok(), Some(serde_json::json!(p.id())));
        }
        assert_eq!(SafePlatform::from_id("vine"), None);
    }
}
