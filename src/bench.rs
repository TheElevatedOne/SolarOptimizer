//! `[Bench]`: frame-time statistics in the log, for test runs.

use std::time::Instant;

use crate::{
    log,
    ue::{CVar, wide},
};

/// Calls this close together are the same frame: while loading, the engine calls the hook more than once
/// on some frames.
const SAME_FRAME_MS: f64 = 0.3;

/// One thing switched on and off in turns, with the frame times of both.
struct Compare {
    what: Switch,
    seconds: f64,
    started: bool,
    on: bool,
    since: Instant,
    /// Frame time sums and frame counts, off and on.
    sums: [f64; 2],
    frames: [u64; 2],
    turns: u32,
    /// The test flight's lap it last switched on.
    lap: u64,
}

enum Switch {
    /// A console variable, the value to try and the game's own value.
    CVar { name: String, value: Vec<u16>, original: Option<Vec<u16>>, cvar: Option<CVar> },
    /// A fix of this mod, by its config key.
    Fix(String),
    /// A preset ("Preset=Performance"): its variables, with the game's own values once they are known.
    Preset { name: String, values: Vec<(CVar, Vec<u16>, Vec<u16>)>, found: bool },
}

/// The start of every turn is left out: the change needs a moment to arrive at the renderer.
const SETTLE_SECONDS: f64 = 0.5;

impl Compare {
    fn new(what: &str, seconds: f64) -> Option<Self> {
        let what = what.trim();
        if what.is_empty() {
            return None;
        }
        let what = match what.split_once('=') {
            Some((key, name)) if key.trim().eq_ignore_ascii_case("Preset") => {
                Switch::Preset { name: name.trim().into(), values: Vec::new(), found: false }
            }
            Some((name, value)) => Switch::CVar { name: name.trim().into(), value: wide(value.trim()), original: None, cvar: None },
            None => Switch::Fix(what.into()),
        };
        Some(Self { what, seconds: seconds.max(1.0), started: false, on: true, since: Instant::now(), sums: [0.0; 2], frames: [0; 2], turns: 0, lap: 0 })
    }

    fn name(&self) -> String {
        match &self.what {
            Switch::CVar { name, value, .. } => format!("{name}={}", String::from_utf16_lossy(&value[..value.len() - 1])),
            Switch::Fix(name) => name.clone(),
            Switch::Preset { name, .. } => format!("preset {name}"),
        }
    }

    fn set(&mut self, on: bool) {
        match &mut self.what {
            Switch::CVar { name, value, original, cvar } => {
                if cvar.is_none() {
                    *cvar = CVar::find(&wide(name));
                    *original = cvar.map(|c| wide(&format!("{}", c.get_float())));
                }
                if let (Some(cvar), Some(original)) = (cvar, original) {
                    cvar.set(if on { value } else { original }, crate::ue::SET_BY_CONSOLE);
                }
            }
            Switch::Preset { name, values, found } => {
                if !*found {
                    *found = true;
                    let preset = crate::config::Preset { name: name.clone() };
                    for (variable, kind, limit) in preset.limits().unwrap_or_default() {
                        let Some(cvar) = CVar::find(&wide(variable)) else { continue };
                        let now = cvar.get_float();
                        let within = match kind {
                            crate::config::Kind::AtLeast => now >= limit,
                            crate::config::Kind::AtMost => now <= limit,
                            crate::config::Kind::Exact => false,
                        };
                        if !within {
                            values.push((cvar, wide(&limit.to_string()), wide(&now.to_string())));
                        }
                    }
                }
                for (cvar, limit, original) in values.iter() {
                    cvar.set(if on { limit } else { original }, crate::ue::SET_BY_CONSOLE);
                }
            }
            Switch::Fix(name) => {
                if name.eq_ignore_ascii_case("Fixes") {
                    crate::readback::set_enabled(on);
                    crate::names::set_enabled(on);
                    crate::memory::set_enabled(on);
                    crate::messages::set_enabled(on);
                    crate::cloth::set_enabled(on);
                    crate::rhithread::request(on);
                } else if name.eq_ignore_ascii_case("SDFReadback") {
                    crate::readback::set_enabled(on);
                } else if name.eq_ignore_ascii_case("DebugNameLookups") {
                    crate::names::set_enabled(on);
                } else if name.eq_ignore_ascii_case("MemoryRelease") {
                    crate::memory::set_enabled(on);
                } else if name.eq_ignore_ascii_case("MessagePolling") {
                    crate::messages::set_enabled(on);
                } else if name.eq_ignore_ascii_case("ClothCooking") {
                    crate::cloth::set_enabled(on);
                } else if name.eq_ignore_ascii_case("RHIThread") {
                    crate::rhithread::request(on);
                }
            }
        }
        self.on = on;
    }

    fn report(&self) {
        if self.frames[0] > 0 && self.frames[1] > 0 {
            let (off, on) = (self.sums[0] / self.frames[0] as f64, self.sums[1] / self.frames[1] as f64);
            log!("compare {}: off {off:.2} ms, on {on:.2} ms ({:+.1}%), {} turns", self.name(), (on / off - 1.0) * 100.0, self.turns);
        }
    }

    fn frame(&mut self, now: Instant, ms: f64) {
        if !self.started {
            // The first turn is "off": for a console variable that also reads the game's own value.
            self.started = true;
            self.set(false);
            self.since = now;
            self.lap = crate::tour::LAP.load(std::sync::atomic::Ordering::Relaxed);
            log!("compare {}: started", self.name());
            return;
        }
        let elapsed = now.duration_since(self.since).as_secs_f64();
        if elapsed >= SETTLE_SECONDS {
            self.sums[self.on as usize] += ms;
            self.frames[self.on as usize] += 1;
        }
        // On a test flight a turn is a lap, so both sides see the same loading.
        let lap = crate::tour::LAP.load(std::sync::atomic::Ordering::Relaxed);
        let over = if lap > 0 { lap != self.lap } else { elapsed >= self.seconds };
        if over {
            self.lap = lap;
            self.set(!self.on);
            self.since = now;
            self.turns += 1;
            if self.turns % 8 == 0 {
                self.report();
            }
        }
    }
}

pub struct Bench {
    compare: Option<Compare>,
    /// What is compared after that, last first, and for how many turns each.
    queue: Vec<String>,
    turns_each: u32,
    seconds: f64,
    /// Seconds before the comparison starts: the game has to be in a level first.
    compare_after: f64,
    every: f64,
    last: Option<Instant>,
    window_start: Instant,
    first: Instant,
    ms: Vec<f64>,
}

impl Bench {
    pub fn new(settings: &crate::config::Bench) -> Self {
        let now = Instant::now();
        Self {
            compare: settings.compare.first().and_then(|what| Compare::new(what, settings.compare_seconds)),
            queue: settings.compare.iter().skip(1).rev().cloned().collect(),
            turns_each: settings.compare_turns,
            seconds: settings.compare_seconds,
            compare_after: settings.compare_after_seconds,
            every: settings.stats_every_seconds,
            last: None,
            window_start: now,
            first: now,
            ms: Vec::new(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.every > 0.0
    }

    /// What is being compared at the moment and whether it is on, for the test flight's list of frames.
    pub fn switched(&self) -> String {
        match &self.compare {
            Some(c) if c.started => format!("{}:{}", c.name(), if c.on { "on" } else { "off" }),
            _ => "-".into(),
        }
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
        if let Some(compare) = &mut self.compare {
            let flying = crate::tour::LAP.load(std::sync::atomic::Ordering::Relaxed);
            if flying > 1 || flying == 0 && now.duration_since(self.first).as_secs_f64() >= self.compare_after {
                compare.frame(now, ms);
                if self.turns_each > 0 && compare.turns >= self.turns_each {
                    if compare.turns % 8 != 0 {
                        compare.report();
                    }
                    // Back to the default: fixes are on, everything else is off.
                    compare.set(matches!(compare.what, Switch::Fix(_)));
                    self.compare = self.queue.pop().and_then(|what| Compare::new(&what, self.seconds));
                    if self.compare.is_none() {
                        log!("compare: done");
                    }
                }
            }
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
