//! Long audio is transcribed in overlapping windows. Each window owns a "core" stretch; the
//! overlap on both sides gives the model context, and a word belongs to the window whose core
//! holds the word's midpoint, so every word lands exactly once.

/// Seconds each window owns.
pub const CORE_SECONDS: u32 = 90;
/// Context added on each side of the core. With a whole-second core of 90 s, 4 s keeps every window
/// start on the model's 80 ms frame grid, so times match a single pass over the file.
pub const OVERLAP_SECONDS: u32 = 4;

/// One window, in samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    /// What is decoded and passed to the model.
    pub start: u64,
    pub end: u64,
    /// What this window owns.
    pub core_start: u64,
    pub core_end: u64,
}

impl Chunk {
    /// Whether a word (seconds from the start of the whole audio) belongs to this window.
    pub fn owns(&self, start: f64, end: f64, rate: u32) -> bool {
        let mid = (start + end) * 0.5 * f64::from(rate);
        mid >= self.core_start as f64 && mid < self.core_end as f64
    }
}

/// The windows for `total` samples. Audio that fits in one core plus its overlap is one window.
pub fn plan(total: u64, rate: u32, core_seconds: u32, overlap_seconds: u32) -> Vec<Chunk> {
    let core = u64::from(core_seconds.max(1)) * u64::from(rate.max(1));
    let overlap = u64::from(overlap_seconds) * u64::from(rate.max(1));
    if total == 0 {
        return Vec::new();
    }
    if total <= core.saturating_add(overlap.saturating_mul(2)) {
        return vec![Chunk { start: 0, end: total, core_start: 0, core_end: total }];
    }
    let mut out = Vec::new();
    let mut core_start = 0u64;
    while core_start < total {
        let mut core_end = core_start.saturating_add(core).min(total);
        // a short tail joins the window before it instead of standing alone
        if total - core_end < core / 4 {
            core_end = total;
        }
        out.push(Chunk { start: core_start.saturating_sub(overlap), end: core_end.saturating_add(overlap).min(total), core_start, core_end });
        core_start = core_end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_audio_is_one_window() {
        assert_eq!(plan(0, 16_000, 90, 4), vec![]);
        let one = plan(98 * 16_000, 16_000, 90, 4);
        assert_eq!(one, vec![Chunk { start: 0, end: 1_568_000, core_start: 0, core_end: 1_568_000 }]);
    }

    #[test]
    fn long_audio_cores_tile_exactly_with_overlap() {
        let rate = 16_000;
        let total = 3_600 * rate as u64 + 1234; // an hour and a bit
        let c = plan(total, rate, 90, 4);
        assert_eq!(c.first().map(|c| c.core_start), Some(0));
        assert_eq!(c.last().map(|c| c.core_end), Some(total));
        for w in c.windows(2) {
            assert_eq!(w[0].core_end, w[1].core_start, "cores touch");
            assert_eq!(w[1].start, w[1].core_start - 4 * rate as u64, "context before");
        }
        assert!(c.iter().all(|c| c.end - c.start <= 98 * rate as u64), "bounded windows");
        assert!(c.iter().all(|c| c.core_end - c.core_start >= 90 * rate as u64 / 4), "no tiny tail");
    }

    #[test]
    fn a_word_on_the_seam_belongs_to_one_window() {
        let rate = 16_000;
        let c = plan(300 * rate as u64, rate, 90, 4);
        let seam = c[0].core_end as f64 / f64::from(rate);
        let owners = c.iter().filter(|c| c.owns(seam - 0.2, seam + 0.3, rate)).count();
        assert_eq!(owners, 1);
        assert!(c[1].owns(seam - 0.2, seam + 0.3, rate), "midpoint after the seam");
    }
}
