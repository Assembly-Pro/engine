//! How much memory the engine may use on this machine, and how much it uses now.
//!
//! Heavy jobs (export, stills) size how many frames they work on at once from the
//! [`budget`]: a share of the machine's RAM, so a 16 GB laptop that also runs a browser and an
//! editor does not swap or get the engine killed, while a big machine keeps its full speed.
//!
//! `ASSEMBLY_MEMORY_GB` sets the machine's RAM in GB (simulate a smaller laptop, or claim less of
//! this one); the budget is then the same share of that.

use std::sync::OnceLock;

/// Share of the machine's RAM the engine allows itself (the rest is the OS and other apps).
pub const SHARE: f64 = 0.4;
/// Never budget less than a normal footage export needs (median 2.4 GB, 90% under 4.1 GB).
pub const FLOOR: u64 = 3 << 30;

/// The budget for `ram` bytes of RAM: [`SHARE`] of it, at least [`FLOOR`] (or all of it, when
/// the machine has less than that).
pub fn budget_for(ram: u64) -> u64 {
    ((ram as f64 * SHARE) as u64).max(FLOOR.min(ram))
}

/// RAM in bytes from an `ASSEMBLY_MEMORY_GB` value (None: unset, unparsable or not positive).
pub fn parse_gb(v: Option<&str>) -> Option<u64> {
    let gb: f64 = v?.trim().parse().ok()?;
    (gb.is_finite() && gb > 0.0).then_some((gb * (1u64 << 30) as f64) as u64)
}

/// How the OS reports memory: the machine's RAM and this process's use, in bytes. macOS's is
/// registered by `assembly-platform` (FFI); Linux reads `/proc` here; elsewhere unknown.
#[derive(Clone, Copy)]
pub struct Probe {
    pub ram: fn() -> Option<u64>,
    pub used: fn() -> Option<u64>,
}

static PROBE: OnceLock<Probe> = OnceLock::new();

/// Install the OS's [`Probe`] (first call wins; call it before any job starts).
pub fn register(probe: Probe) {
    let _ = PROBE.set(probe);
}

fn probe() -> Probe {
    PROBE.get().copied().unwrap_or(Probe { ram: proc_ram, used: proc_used })
}

/// The machine's RAM in bytes (`ASSEMBLY_MEMORY_GB` when set); None when unknown.
pub fn ram() -> Option<u64> {
    static RAM: OnceLock<Option<u64>> = OnceLock::new();
    *RAM.get_or_init(|| parse_gb(std::env::var("ASSEMBLY_MEMORY_GB").ok().as_deref()).or_else(probe().ram))
}

/// Bytes the engine may use (None: RAM unknown, no limit).
pub fn budget() -> Option<u64> {
    ram().map(budget_for)
}

/// Memory this process uses now, in bytes (None: unknown).
pub fn used() -> Option<u64> {
    (probe().used)()
}

/// A `kB` field of a `/proc` file (`MemTotal`, `VmRSS`), in bytes.
fn proc_kb(path: &str, field: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().find(|l| l.starts_with(field))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kb.checked_mul(1024)
}

fn proc_ram() -> Option<u64> {
    proc_kb("/proc/meminfo", "MemTotal:")
}

fn proc_used() -> Option<u64> {
    proc_kb("/proc/self/status", "VmRSS:")
}

/// A cache's byte limit on this machine: `fixed` (its size on a big machine), or `share` of the
/// [`budget`] when that is less.
pub fn cache_bytes(fixed: usize, share: f64) -> usize {
    cache_bytes_for(fixed, share, budget())
}

/// [`cache_bytes`] for a given budget.
pub fn cache_bytes_for(fixed: usize, share: f64, budget: Option<u64>) -> usize {
    budget.map_or(fixed, |b| fixed.min((b as f64 * share) as usize))
}

/// How many frames a job may work on at once, adapted to the memory in use: it starts small,
/// grows while memory use stays well under the budget and shrinks when it nears it. With no
/// budget (or plenty of room) it reaches `max` within a few frames.
pub struct Window {
    max: usize,
    now: std::sync::atomic::AtomicUsize,
    budget: Option<u64>,
    /// Memory use went over the shrink mark (see [`Self::pressed`]).
    pressed: std::sync::atomic::AtomicBool,
    /// Over the mark at one frame at once, after a full round (see [`Self::stuck`]).
    stuck: std::sync::atomic::AtomicBool,
    /// Frames still to finish before the window may shrink again: the frames in flight when it
    /// last shrank hold their memory until they finish, so shrinking on each of them would
    /// collapse the window for one overshoot.
    cool: std::sync::atomic::AtomicUsize,
    told: std::sync::atomic::AtomicBool,
}

/// Over this share of the budget the window shrinks; under [`GROW`] it grows.
const SHRINK: f64 = 0.8;
const GROW: f64 = 0.6;

impl Window {
    pub fn new(max: usize) -> Self {
        Self::with_budget(max, budget())
    }

    pub fn with_budget(max: usize, budget: Option<u64>) -> Self {
        let max = max.max(1);
        let start = if budget.is_some() { max.min(2) } else { max };
        Self { max, now: start.into(), budget, pressed: false.into(), stuck: false.into(), cool: 0.into(), told: false.into() }
    }

    /// The budget this window keeps to (None: no limit).
    pub fn budget(&self) -> Option<u64> {
        self.budget
    }

    /// Memory use has neared the budget since the window was made or [`Self::restart`]ed.
    pub fn pressed(&self) -> bool {
        self.pressed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Even one frame at once stays over the shrink mark: doing less at once is not enough.
    pub fn stuck(&self) -> bool {
        self.stuck.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Start small again (after the job switched to a lighter way of working).
    pub fn restart(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.now.store(self.max.min(2), Relaxed);
        self.pressed.store(false, Relaxed);
        self.stuck.store(false, Relaxed);
        self.cool.store(0, Relaxed);
    }

    /// Print `what` (one plain line on stderr), once per window: the job is doing less at once
    /// to stay within the budget.
    pub fn tell(&self, what: &str) {
        if !self.told.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let gb = self.budget.unwrap_or(0) as f64 / (1u64 << 30) as f64;
            eprintln!("Memory: {what} to stay within {gb:.1} GB, this machine's share for the engine (ASSEMBLY_MEMORY_GB sets the machine's RAM).");
        }
    }

    /// Frames that may be in progress now.
    pub fn get(&self) -> usize {
        self.now.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A frame finished: look at the memory in use and grow or shrink.
    pub fn update(&self) {
        if let (Some(b), Some(u)) = (self.budget, used()) {
            self.update_with(b, u);
        }
    }

    /// [`Self::update`] with the budget and the memory in use given.
    pub fn update_with(&self, budget: u64, used: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        let now = self.get();
        let over = used as f64 > budget as f64 * SHRINK;
        let cooling = self.cool.load(Relaxed);
        if cooling > 0 {
            self.cool.store(cooling - 1, Relaxed);
        }
        // over the budget itself: shrink at once, round or not
        let next = if over && (cooling == 0 || used > budget) {
            if now == 1 {
                self.stuck.store(true, Relaxed);
            }
            self.cool.store(now, Relaxed);
            (now / 2).max(1)
        } else if !over && (used as f64) < budget as f64 * GROW {
            (now + 1).min(self.max)
        } else {
            now
        };
        self.now.store(next, Relaxed);
        if over {
            self.pressed.store(true, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn budget_is_a_share_of_ram_with_a_floor() {
        assert_eq!(budget_for(64 * GB), (64.0 * 0.4 * GB as f64) as u64);
        assert_eq!(budget_for(16 * GB), (16.0 * 0.4 * GB as f64) as u64);
        // 40% of 6 GB is under a footage job's need: the floor
        assert_eq!(budget_for(6 * GB), 3 * GB);
        // never more than the machine has
        assert_eq!(budget_for(2 * GB), 2 * GB);
    }

    #[test]
    fn caches_shrink_only_on_small_budgets() {
        let fixed = 1 << 30;
        assert_eq!(cache_bytes_for(fixed, 0.125, Some(budget_for(64 * GB))), fixed);
        assert_eq!(cache_bytes_for(fixed, 0.125, Some(budget_for(8 * GB))), (budget_for(8 * GB) as f64 * 0.125) as usize);
        assert_eq!(cache_bytes_for(fixed, 0.125, None), fixed);
    }

    #[test]
    fn env_value_parses_as_gb() {
        assert_eq!(parse_gb(Some("16")), Some(16 * GB));
        assert_eq!(parse_gb(Some(" 8.5 ")), Some(8 * GB + GB / 2));
        assert_eq!(parse_gb(Some("0")), None);
        assert_eq!(parse_gb(Some("-3")), None);
        assert_eq!(parse_gb(Some("lots")), None);
        assert_eq!(parse_gb(None), None);
    }

    #[test]
    fn window_grows_with_room_and_shrinks_near_the_budget() {
        let w = Window::with_budget(16, Some(10 * GB));
        assert_eq!(w.get(), 2);
        for _ in 0..30 {
            w.update_with(10 * GB, GB);
        }
        assert_eq!(w.get(), 16);
        assert!(!w.pressed());
        w.update_with(10 * GB, 9 * GB);
        assert_eq!(w.get(), 8);
        assert!(w.pressed());
        // the 16 frames in flight at the old width finish over the mark: one shrink, not five
        for _ in 0..15 {
            w.update_with(10 * GB, 9 * GB);
        }
        assert_eq!(w.get(), 8);
        // over the budget itself: shrinks even while cooling
        w.update_with(10 * GB, 11 * GB);
        assert_eq!(w.get(), 4);
        // between the marks: stays
        for _ in 0..8 {
            w.update_with(10 * GB, 7 * GB);
        }
        assert_eq!(w.get(), 4);
        assert!(!w.stuck());
        for _ in 0..100 {
            w.update_with(10 * GB, 11 * GB);
        }
        assert_eq!(w.get(), 1);
        assert!(w.stuck(), "over the mark even one frame at a time");
        w.restart();
        assert_eq!((w.get(), w.pressed(), w.stuck()), (2, false, false));
    }

    #[test]
    fn no_budget_means_full_width() {
        assert_eq!(Window::with_budget(12, None).get(), 12);
    }

    #[test]
    fn linux_proc_files_report_memory() {
        if cfg!(target_os = "linux") {
            assert!(proc_ram().is_some_and(|r| r > GB));
            assert!(proc_used().is_some_and(|u| u > 0));
        }
    }
}
