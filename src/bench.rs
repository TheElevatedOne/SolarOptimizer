//! `[Bench]`: frame-time statistics in the log, for test runs.

use std::time::Instant;

use crate::log;

/// Calls this close together are the same frame: while loading, the engine calls the hook more than once
/// on some frames.
const SAME_FRAME_MS: f64 = 0.3;

pub struct Bench {
    every: f64,
    last: Option<Instant>,
    window_start: Instant,
    first: Instant,
    ms: Vec<f64>,
}

impl Bench {
    pub fn new(stats_every_seconds: f64) -> Self {
        let now = Instant::now();
        Self { every: stats_every_seconds, last: None, window_start: now, first: now, ms: Vec::new() }
    }

    /// Called from the frame hook. Returns the frame's time in milliseconds, or `None` for the first
    /// call and for a repeated call within the same frame.
    pub fn frame(&mut self) -> Option<f64> {
        let now = Instant::now();
        let Some(last) = self.last.replace(now) else {
            self.window_start = now;
            self.first = now;
            return None;
        };
        let ms = now.duration_since(last).as_secs_f64() * 1000.0;
        if ms < SAME_FRAME_MS {
            self.last = Some(last);
            return None;
        }
        if self.every > 0.0 {
            self.ms.push(ms);
            if now.duration_since(self.window_start).as_secs_f64() >= self.every {
                self.report(now);
            }
        }
        Some(ms)
    }

    fn report(&mut self, now: Instant) {
        let mut ms = std::mem::take(&mut self.ms);
        self.window_start = now;
        let mean = ms.iter().sum::<f64>() / ms.len().max(1) as f64;
        ms.sort_by(f64::total_cmp);
        // The frame time 1% of the frames are slower than.
        let p99 = ms.get(ms.len() * 99 / 100).copied().unwrap_or(0.0);
        let worst = ms.last().copied().unwrap_or(0.0);
        log!(
            "stats @{:.0}s: {:.1} fps ({mean:.2} ms), 1% low {:.1} fps, worst {worst:.1} ms, {} frames",
            now.duration_since(self.first).as_secs_f64(),
            1000.0 / mean.max(0.001),
            1000.0 / p99.max(0.001),
            ms.len()
        );
    }
}
