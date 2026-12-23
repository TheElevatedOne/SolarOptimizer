//! `[Fixes] LoadingBudget`: bringing a loaded area into the world takes a share of each frame, not a fixed time.
//!
//! While an area arrives, the game thread spends up to 5 ms of every frame on finishing its objects and up to 5 ms on
//! placing them in the world. At 30 or 60 frames per second there is room for that. At 144 a whole frame has 7 ms, so
//! every area shows as a drop. Here both limits are a quarter of a usual frame, and never more than the engine's own:
//! a second of play then holds about as much of this work as it does at 60 frames per second with the engine's limits.
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use crate::{
    log,
    ue::{CVar, wide},
};

#[cfg(windows)]
const LIMITS: [&str; 2] = ["s.AsyncLoadingTimeLimit", "s.LevelStreamingActorsUpdateTimeLimit"];
/// Of a usual frame.
const SHARE: f64 = 0.25;
/// Below this the engine would hardly get anything done in a frame.
const LEAST_MS: f64 = 1.5;
/// How quickly the usual frame time follows: loading an area must not count as usual.
const FOLLOW_SECONDS: f64 = 5.0;
/// A longer frame counts as this long: it's a hitch, and from here on the engine's own limit holds anyway.
const LONGEST_MS: f64 = 33.0;
#[cfg(windows)]
const LOOK_EVERY_FRAMES: u64 = 30;

fn follow(usual: f64, ms: f64) -> f64 {
    let ms = ms.min(LONGEST_MS);
    usual + (ms - usual) * (ms / 1000.0 / FOLLOW_SECONDS)
}

/// The limit for frames of this length, where the engine's own limit is `own`.
fn limit(usual: f64, own: f64) -> f64 {
    (usual * SHARE).max(LEAST_MS).min(own)
}

#[cfg(windows)]
struct Limit {
    name: &'static str,
    cvar: CVar,
    /// The value the game has set.
    own: f64,
    /// The value set here last.
    set: f64,
    /// Whether the first change was logged.
    told: bool,
}

#[cfg(windows)]
pub struct Budget {
    usual: f64,
    limits: Vec<Limit>,
    wanted: Vec<&'static str>,
    priority: u32,
}

#[cfg(windows)]
static ENABLED: AtomicBool = AtomicBool::new(true);

#[cfg(windows)]
impl Budget {
    /// `taken`: names of console variables that are kept at a value of the user's.
    pub fn new(taken: &[String], priority: u32) -> Self {
        let wanted = LIMITS.into_iter().filter(|l| !taken.iter().any(|t| t.trim().eq_ignore_ascii_case(l))).collect();
        Self { usual: 1000.0 / 60.0, limits: Vec::new(), wanted, priority }
    }

    /// Every frame, on the game thread.
    pub fn frame(&mut self, frame: u64, ms: f64) {
        self.usual = follow(self.usual, ms);
        if frame % LOOK_EVERY_FRAMES != 0 {
            return;
        }
        self.wanted.retain(|&name| {
            let Some(cvar) = CVar::find(&wide(name)) else { return true };
            let own = cvar.get_float() as f64;
            self.limits.push(Limit { name, cvar, own, set: own, told: false });
            false
        });
        for l in &mut self.limits {
            let now = l.cvar.get_float() as f64;
            if (now - l.set).abs() > 0.01 {
                (l.own, l.set) = (now, now);
            }
            let want = if ENABLED.load(Ordering::Relaxed) { limit(self.usual, l.own) } else { l.own };
            // Small steps aren't worth a change, but back to the game's own value it goes exactly.
            if (want - l.set).abs() > if want == l.own { 0.01 } else { 0.25 } {
                l.cvar.set(&wide(&format!("{want:.2}")), self.priority);
                l.set = l.cvar.get_float() as f64;
                if !std::mem::replace(&mut l.told, true) {
                    log!("loading budget: {} is now {:.1} ms, for frames of {:.1} ms (the game's own: {})", l.name, l.set, self.usual, l.own);
                }
            }
        }
    }
}

/// Only `[Bench] Compare` switches it while the game runs.
#[cfg(windows)]
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarter_of_a_frame_and_never_more_than_the_engines_own() {
        assert!((limit(1000.0 / 144.0, 5.0) - 1.736).abs() < 0.001);
        assert!((limit(1000.0 / 60.0, 5.0) - 4.167).abs() < 0.001);
        assert_eq!(limit(1000.0 / 30.0, 5.0), 5.0);
        assert_eq!(limit(3.0, 5.0), LEAST_MS);
        assert_eq!(limit(3.0, 1.0), 1.0);
    }

    #[test]
    fn the_usual_frame_follows_within_seconds_not_frames() {
        let mut usual = 7.0;
        for _ in 0..30 {
            usual = follow(usual, 12.0);
        }
        assert!(usual < 7.5);
        for _ in 0..2000 {
            usual = follow(usual, 12.0);
        }
        assert!(usual > 11.9);
        assert!(follow(7.0, 2000.0) < 7.3);
    }
}
