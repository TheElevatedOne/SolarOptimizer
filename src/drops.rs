//! `[General] DropLog`: a line in the log each time the game slows down for a moment, and what was going on then: the
//! game loading an area, or another program that took the processor. So the reason can still be found afterwards.
//!
//! The game thread only counts its frames. A thread of its own looks at the count twice a second.
use std::collections::VecDeque;

/// Slower than this share of the usual frame rate is a drop, unless it's still faster than anyone can see...
const SLOW: f64 = 0.8;
const FAST_FPS: f64 = 200.0;
/// ...and so is a single frame longer than this.
const LONG_MS: f64 = 60.0;
/// The usual frame rate is the middle one of this many looks, about ten seconds.
const LOOKS: usize = 20;

/// What there is to see at one look. Everything counts up from the start.
#[derive(Clone, Copy, Default, Debug)]
pub struct Look {
    pub seconds: f64,
    pub frames: u64,
    /// The longest frame since the look before, in milliseconds.
    pub longest: f64,
    /// Processor time in seconds: this game's, and that of all programs together.
    pub own: f64,
    pub all: f64,
    /// Bytes of the game's files unpacked.
    pub unpacked: u64,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Drop {
    pub seconds: f64,
    pub fps: f64,
    pub lowest: f64,
    pub usual: f64,
    pub longest: f64,
    /// Processor cores in use, on average: by the game, and by everything else.
    pub game: f64,
    pub others: f64,
    pub unpacked: u64,
}

#[derive(Default)]
pub struct Watch {
    before: Option<Look>,
    rates: VecDeque<f64>,
    /// The drop it is in: the look before it began, the usual rate, the lowest one so far and the longest frame.
    drop: Option<(Look, f64, f64, f64)>,
}

impl Watch {
    /// Returns a drop once it is over.
    pub fn look(&mut self, now: Look) -> Option<Drop> {
        let before = self.before.replace(now)?;
        let seconds = (now.seconds - before.seconds).max(0.001);
        let rate = (now.frames - before.frames) as f64 / seconds;
        let mut sorted: Vec<f64> = self.rates.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        let known = sorted.len() == LOOKS;
        let usual = if known { sorted[LOOKS / 2] } else { 0.0 };
        // Slow looks count too: a rate that stays is the new usual one.
        self.rates.push_back(rate);
        if self.rates.len() > LOOKS {
            self.rates.pop_front();
        }
        if known && (rate < (usual * SLOW).min(FAST_FPS) || now.longest > LONG_MS) {
            let drop = self.drop.get_or_insert((before, usual, rate, now.longest));
            (drop.2, drop.3) = (drop.2.min(rate), drop.3.max(now.longest));
            return None;
        }
        let (start, usual, lowest, longest) = self.drop.take()?;
        let seconds = (before.seconds - start.seconds).max(0.001);
        let own = before.own - start.own;
        Some(Drop {
            seconds,
            fps: (before.frames - start.frames) as f64 / seconds,
            lowest,
            usual,
            longest,
            game: own / seconds,
            others: (before.all - start.all - own).max(0.0) / seconds,
            unpacked: before.unpacked - start.unpacked,
        })
    }
}

#[cfg(windows)]
mod watching {
    use std::{
        sync::atomic::{AtomicU32, AtomicU64, Ordering},
        time::{Duration, Instant},
    };

    use windows::Win32::{
        Foundation::FILETIME,
        System::{
            SystemInformation::GetLocalTime,
            Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes},
        },
    };

    use super::{Look, Watch};
    use crate::{files, log};

    const LOOK_EVERY: Duration = Duration::from_millis(500);
    /// A game that never runs evenly mustn't fill the disk.
    const MOST_LINES: u32 = 300;

    static FRAMES: AtomicU64 = AtomicU64::new(0);
    /// In microseconds, since the last look.
    static LONGEST: AtomicU32 = AtomicU32::new(0);

    /// Every frame, on the game thread.
    pub fn frame(ms: f64) {
        FRAMES.fetch_add(1, Ordering::Relaxed);
        LONGEST.fetch_max((ms * 1000.0) as u32, Ordering::Relaxed);
    }

    fn seconds(time: FILETIME) -> f64 {
        ((time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64) as f64 / 1e7
    }

    /// Processor time used so far: by this game, and by all programs.
    fn processor() -> (f64, f64) {
        let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
        let [mut idle, mut all_kernel, mut all_user] = [FILETIME::default(); 3];
        // SAFETY: every pointer is to a local variable. The kernel's time for all includes the idle time.
        unsafe {
            let _ = GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user);
            let _ = GetSystemTimes(Some(&mut idle), Some(&mut all_kernel), Some(&mut all_user));
        }
        (seconds(kernel) + seconds(user), seconds(all_kernel) + seconds(all_user) - seconds(idle))
    }

    pub fn start() {
        std::thread::spawn(|| {
            let (mut watch, start, mut lines) = (Watch::default(), Instant::now(), 0);
            while lines < MOST_LINES {
                std::thread::sleep(LOOK_EVERY);
                let (own, all) = processor();
                let look = Look {
                    seconds: start.elapsed().as_secs_f64(),
                    frames: FRAMES.load(Ordering::Relaxed),
                    longest: LONGEST.swap(0, Ordering::Relaxed) as f64 / 1000.0,
                    own,
                    all,
                    unpacked: files::counts().1,
                };
                let Some(d) = watch.look(look) else { continue };
                // SAFETY: no arguments.
                let now = unsafe { GetLocalTime() };
                lines += 1;
                log!(
                    "drop until {:02}:{:02}:{:02}, {:.1} s: {:.0} fps (lowest {:.0}, usual {:.0}), longest frame {:.0} ms; processor cores used by the game {:.1}, by other programs {:.1}; {} MB of game files unpacked",
                    now.wHour,
                    now.wMinute,
                    now.wSecond,
                    d.seconds,
                    d.fps,
                    d.lowest,
                    d.usual,
                    d.longest,
                    d.game,
                    d.others,
                    d.unpacked >> 20
                );
            }
        });
    }
}
#[cfg(windows)]
pub use watching::{frame, start};

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks every half second at these frame rates, with the longest frame of each.
    fn run(rates: &[(f64, f64)]) -> Vec<Drop> {
        let (mut watch, mut look) = (Watch::default(), Look::default());
        let mut drops = Vec::new();
        watch.look(look);
        for &(fps, longest) in rates {
            look.seconds += 0.5;
            look.frames += (fps * 0.5) as u64;
            look.longest = longest;
            look.own += 2.0;
            look.all += if fps < 100.0 { 7.0 } else { 2.5 };
            look.unpacked += if fps < 100.0 { 10 << 20 } else { 0 };
            drops.extend(watch.look(look));
        }
        drops
    }

    #[test]
    fn a_drop_is_reported_once_it_is_over() {
        let mut rates = vec![(144.0, 8.0); 25];
        rates.extend([(60.0, 20.0), (50.0, 45.0), (144.0, 8.0), (144.0, 8.0)]);
        let drops = run(&rates);
        assert_eq!(drops.len(), 1);
        let d = &drops[0];
        assert_eq!((d.seconds, d.fps, d.lowest, d.usual, d.longest), (1.0, 55.0, 50.0, 144.0, 45.0));
        assert_eq!((d.game, d.others, d.unpacked >> 20), (4.0, 10.0, 20));
    }

    #[test]
    fn small_changes_and_the_start_are_not_drops() {
        assert!(run(&[(20.0, 300.0); 10]).is_empty());
        assert!(run(&[(144.0, 8.0), (120.0, 12.0)].repeat(30)).is_empty());
        assert!(run(&[(1000.0, 2.0), (1000.0, 2.0), (1000.0, 2.0), (400.0, 4.0)].repeat(20)).is_empty());
    }

    #[test]
    fn a_lower_rate_that_stays_becomes_the_usual_one() {
        let mut rates = vec![(144.0, 8.0); 25];
        rates.extend([(80.0, 14.0); 60]);
        let drops = run(&rates);
        assert_eq!(drops.len(), 1);
        assert!(drops[0].seconds < 7.0);
    }

    #[test]
    fn one_long_frame_is_a_drop() {
        let mut rates = vec![(144.0, 8.0); 25];
        rates.extend([(130.0, 80.0), (144.0, 8.0)]);
        assert_eq!(run(&rates).len(), 1);
    }
}
