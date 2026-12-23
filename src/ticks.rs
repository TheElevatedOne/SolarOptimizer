//! `[Profile] Ticks`: how long each kind of actor and component takes to tick.
//!
//! The engine ticks an actor through `FActorTickFunction::ExecuteTick` and a component through
//! `FActorComponentTickFunction::ExecuteTick`, both virtual. Their vtables are found through the functions next
//! to them: `DiagnosticMessage` is the only code that uses the text `[TickActor]` (or `[TickComponent]`), and
//! `ExecuteTick` is the slot before it. Both keep the ticked object at +0x28; the hook checks that the code
//! reads it from there before it trusts the layout.

use std::{
    collections::HashMap,
    ffi::c_void,
    fmt::Write as _,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};

use crate::{
    log,
    ue,
    uobject::{self, Object},
};

const TARGET: usize = 0x28;

type ExecuteTick = unsafe extern "system" fn(*mut c_void, f32, u32, u32, *const c_void);

static ORIGINAL_ACTOR: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_COMPONENT: AtomicUsize = AtomicUsize::new(0);
static RECORDING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Entry {
    calls: u64,
    nanos: u64,
    worst: u64,
}

#[derive(Default)]
struct Table {
    /// By class, and for a component also by the class of the actor it belongs to.
    entries: HashMap<(usize, usize), Entry>,
    /// Names are read when a class is first seen: by the time of the report it may be gone.
    names: HashMap<usize, String>,
}

static TABLE: Mutex<Option<Table>> = Mutex::new(None);

/// The vtable slot of `ExecuteTick` next to the `DiagnosticMessage` that uses `marker`.
fn execute_tick_slot(marker: &str) -> Result<*mut usize, String> {
    let string = ue::find_wide_string(marker).ok_or_else(|| format!("the text {marker} isn't in the exe"))?;
    let references = ue::lea_references(string);
    let [reference] = references.as_slice() else {
        return Err(format!("{} uses of {marker}, expected one", references.len()));
    };
    let (text_start, text) = ue::section_bytes(b".text").ok_or("no .text section")?;
    let (data_start, data) = ue::section_bytes(b".rdata").ok_or("no .rdata section")?;
    let in_text = |p: usize| p >= text_start && p < text_start + text.len();
    let function = ue::function_start(*reference).ok_or("the function that uses the text isn't in the function table")?;
    // The vtable entry that points at that function.
    for i in (16..data.len() - 8).step_by(8) {
        if usize::from_le_bytes(data[i..i + 8].try_into().unwrap()) != function {
            continue;
        }
        let before = |n: usize| usize::from_le_bytes(data[i - 8 * n..i - 8 * n + 8].try_into().unwrap());
        let (execute, destructor) = (before(1), before(2));
        if !in_text(execute) || !in_text(destructor) {
            continue;
        }
        // `mov reg, [rcx + 0x28]` among the first instructions: the target is read from where this file expects.
        let code = &text[execute - text_start..execute - text_start + 48];
        let reads_target =
            code.windows(4).any(|w| (w[0] == 0x48 || w[0] == 0x4C) && w[1] == 0x8B && w[2] & 0xC7 == 0x41 && w[3] == TARGET as u8);
        if !reads_target {
            return Err(format!("ExecuteTick for {marker} doesn't read its target at +{TARGET:#x}"));
        }
        return Ok((data_start + i - 8) as *mut usize);
    }
    Err(format!("no vtable found for {marker}"))
}

/// Hooks both functions. Nothing is recorded until `start`.
pub fn install() -> Result<(), String> {
    uobject::init()?;
    let actor = execute_tick_slot("[TickActor]")?;
    let component = execute_tick_slot("[TickComponent]")?;
    *TABLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Table::default());
    // SAFETY: both are vtable slots in the exe's read-only data, checked above.
    unsafe {
        ORIGINAL_ACTOR.store(*actor, Ordering::Release);
        ORIGINAL_COMPONENT.store(*component, Ordering::Release);
    }
    ue::write_pointer(actor, actor_tick as *const () as usize).ok_or("couldn't write the actor tick vtable")?;
    ue::write_pointer(component, component_tick as *const () as usize).ok_or("couldn't write the component tick vtable")?;
    let (names, objects) = uobject::found();
    log!("ticks: hooked actor and component ticks (name pool at exe+{names:#x}, object array at exe+{objects:#x})");
    Ok(())
}

pub fn start() {
    if let Some(table) = TABLE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        table.entries.clear();
    }
    RECORDING.store(true, Ordering::Release);
}

unsafe extern "system" fn actor_tick(this: *mut c_void, delta: f32, kind: u32, thread: u32, event: *const c_void) {
    unsafe { timed(&ORIGINAL_ACTOR, false, this, delta, kind, thread, event) }
}

unsafe extern "system" fn component_tick(this: *mut c_void, delta: f32, kind: u32, thread: u32, event: *const c_void) {
    unsafe { timed(&ORIGINAL_COMPONENT, true, this, delta, kind, thread, event) }
}

#[allow(clippy::too_many_arguments)]
unsafe fn timed(original: &AtomicUsize, component: bool, this: *mut c_void, delta: f32, kind: u32, thread: u32, event: *const c_void) {
    // SAFETY: the original function of this slot, with its own arguments.
    let original: ExecuteTick = unsafe { std::mem::transmute(original.load(Ordering::Acquire)) };
    if !RECORDING.load(Ordering::Relaxed) {
        return unsafe { original(this, delta, kind, thread, event) };
    }
    // Read before the tick: the tick may destroy the object.
    // SAFETY: the tick function keeps its object at +0x28 (checked in `install`); a live object has a class.
    let key = unsafe {
        let target = Object(*(this as usize as *const usize).byte_add(TARGET));
        if target.is_null() {
            (0, 0)
        } else {
            let outer = if component { target.outer() } else { Object(0) };
            (target.class().0, if outer.is_null() { 0 } else { outer.class().0 })
        }
    };
    let start = Instant::now();
    unsafe { original(this, delta, kind, thread, event) };
    let nanos = start.elapsed().as_nanos() as u64;
    if key.0 == 0 {
        return;
    }
    let mut guard = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(table) = guard.as_mut() else { return };
    for class in [key.0, key.1] {
        if class != 0 && !table.names.contains_key(&class) {
            // SAFETY: the class was alive a moment ago and classes outlive a tick.
            let name = unsafe {
                let class = Object(class);
                let (name, native) = (class.name(), class.native_class_name());
                if name == native { name } else { format!("{name} : {native}") }
            };
            table.names.insert(class, name);
        }
    }
    let entry = table.entries.entry(key).or_default();
    entry.calls += 1;
    entry.nanos += nanos;
    entry.worst = entry.worst.max(nanos);
}

/// Stops recording and writes `SolarOptimizer.ticks.txt`.
pub fn report(directory: &Path, frames: u64, seconds: f64) {
    RECORDING.store(false, Ordering::Release);
    let guard = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(table) = guard.as_ref() else { return };
    let frames = frames.max(1) as f64;
    let mut rows: Vec<_> = table.entries.iter().collect();
    rows.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.nanos));
    let total: u64 = rows.iter().map(|(_, e)| e.nanos).sum();
    let mut text = String::new();
    let _ = writeln!(
        text,
        "Ticks over {seconds:.0} s, {frames:.0} frames. All ticks together: {:.3} ms per frame.\n\
         A component's row names its class and, in brackets, the class of the actor it belongs to.\n\n\
         {:>9} {:>11} {:>9} {:>9}  class",
        total as f64 / 1e6 / frames,
        "ms/frame",
        "calls/frame",
        "us/call",
        "worst ms"
    );
    let unknown = String::from("?");
    for ((class, outer), entry) in rows {
        let name = table.names.get(class).unwrap_or(&unknown);
        let owner = table.names.get(outer).map(|o| format!("  [{o}]")).unwrap_or_default();
        let _ = writeln!(
            text,
            "{:>9.4} {:>11.1} {:>9.1} {:>9.2}  {name}{owner}",
            entry.nanos as f64 / 1e6 / frames,
            entry.calls as f64 / frames,
            entry.nanos as f64 / 1e3 / entry.calls.max(1) as f64,
            entry.worst as f64 / 1e6
        );
    }
    let path = directory.join("SolarOptimizer.ticks.txt");
    match std::fs::write(&path, text) {
        Ok(()) => log!("ticks: {} kinds written to {}", table.entries.len(), path.display()),
        Err(e) => log!("ticks: couldn't write {}: {e}", path.display()),
    }
}
