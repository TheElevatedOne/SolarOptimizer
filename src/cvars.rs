//! Console variables the mod keeps at a value: the fixes and the user's [CVars]. Set from the frame
//! hook, as soon as each one exists, and set again if the game changes it back.
//!
//! A preset's values are limits instead: the variable is only changed while the game's own value is on the
//! wrong side, so a preset never gives more than the quality chosen in the game's menu.

use std::time::Instant;

use crate::{
    config::Kind,
    log,
    ue::{CVar, wide},
};

const RETRY_EVERY_FRAMES: u64 = 30;
const CHECK_EVERY_FRAMES: u64 = 120;
/// Plugins register their cvars late; after this a missing name is reported as a typo.
const MISSING_AFTER_SECONDS: u64 = 90;

#[derive(PartialEq)]
enum State {
    Pending,
    Applied,
    Failed,
}

struct Entry {
    kind: Kind,
    name: String,
    value: String,
    wide_name: Vec<u16>,
    wide_value: Vec<u16>,
    number: Option<f32>,
    cvar: Option<CVar>,
    state: State,
    reapplied: u32,
}

pub struct Pinned {
    entries: Vec<Entry>,
    priority: u32,
    start: Instant,
    reported_missing: bool,
}

fn same(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
}

impl Entry {
    /// Whether the game's value is on the allowed side of a limit.
    fn within(&self, now: f32) -> bool {
        match (self.kind, self.number) {
            (Kind::AtLeast, Some(limit)) => now >= limit || same(now, limit),
            (Kind::AtMost, Some(limit)) => now <= limit || same(now, limit),
            _ => false,
        }
    }
}

impl Pinned {
    pub fn new(values: Vec<(String, String)>, limits: Vec<(&str, Kind, f32)>, priority: u32) -> Self {
        let values = values.into_iter().map(|(name, value)| (name, Kind::Exact, value));
        let limits = limits.into_iter().map(|(name, kind, value)| (name.to_string(), kind, value.to_string()));
        let entries = values
            .chain(limits)
            .map(|(name, kind, value)| Entry {
                kind,
                wide_name: wide(&name),
                wide_value: wide(&value),
                number: value.trim().parse::<f32>().ok(),
                name,
                value,
                cvar: None,
                state: State::Pending,
                reapplied: 0,
            })
            .collect();
        Self { entries, priority, start: Instant::now(), reported_missing: false }
    }

    pub fn tick(&mut self, frame: u64) {
        if frame % RETRY_EVERY_FRAMES == 0 && self.entries.iter().any(|e| e.state == State::Pending) {
            self.apply_pending();
        }
        if frame % CHECK_EVERY_FRAMES == 0 {
            self.reapply_changed();
        }
    }

    fn apply_pending(&mut self) {
        for entry in self.entries.iter_mut().filter(|e| e.state == State::Pending) {
            let Some(cvar) = CVar::find(&entry.wide_name) else { continue };
            entry.cvar = Some(cvar);
            if cvar.read_only() {
                log!("{}: read-only after startup, not changed", entry.name);
                entry.state = State::Failed;
                continue;
            }
            let before = cvar.get_float();
            if entry.kind != Kind::Exact {
                entry.state = State::Applied;
                if entry.within(before) {
                    log!("{}: {before}, the preset's limit of {} changes nothing", entry.name, entry.value);
                } else {
                    // With the priority it already has, so that the game's menu can still change it.
                    cvar.set(&entry.wide_value, cvar.set_by());
                    log!("{} = {} (preset; was {before})", entry.name, entry.value);
                }
                continue;
            }
            cvar.set(&entry.wide_value, self.priority);
            entry.state = State::Applied;
            match entry.number {
                Some(n) if !same(cvar.get_float(), n) => {
                    log!(
                        "{}: refused, the game set it with a higher priority ({:#x}); still {}",
                        entry.name,
                        cvar.set_by(),
                        cvar.get_float()
                    );
                    entry.state = State::Failed;
                }
                _ => log!("{} = {} (was {before})", entry.name, entry.value),
            }
        }
        let waited = self.start.elapsed().as_secs();
        if !self.reported_missing && waited > MISSING_AFTER_SECONDS {
            self.reported_missing = true;
            for entry in self.entries.iter_mut().filter(|e| e.state == State::Pending) {
                log!("{}: no such console variable in this game (after {waited}s), check the name", entry.name);
                entry.state = State::Failed;
            }
        }
    }

    fn reapply_changed(&mut self) {
        for entry in self.entries.iter_mut().filter(|e| e.state == State::Applied) {
            let (Some(cvar), Some(n)) = (entry.cvar, entry.number) else { continue };
            let now = cvar.get_float();
            if same(now, n) || entry.within(now) {
                continue;
            }
            cvar.set(&entry.wide_value, if entry.kind == Kind::Exact { self.priority } else { cvar.set_by() });
            entry.reapplied += 1;
            if entry.reapplied <= 3 {
                log!("{}: the game changed it to {now}, set back to {}", entry.name, entry.value);
            }
        }
    }
}
