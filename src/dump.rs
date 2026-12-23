//! `[Profile] Dump`: writes what the engine's reflection knows that helps to put names on code, to
//! `SolarOptimizer.objects.txt`: every class with its parent and the vtable of its default object, and every
//! function with its native code address and the size of its Blueprint bytecode.
//!
//! Two offsets are measured in the running game and not assumed: where a class keeps its default object and
//! where a function keeps its native pointer. The rest is the 4.25 `UStruct` layout.

use std::{
    collections::HashMap,
    fmt::Write as _,
    path::Path,
    sync::atomic::AtomicBool,
};

use crate::{
    log, ue,
    uobject::{self, Object},
};

/// Set by the profiler; the frame hook then calls `write` on the game thread.
pub static REQUESTED: AtomicBool = AtomicBool::new(false);

const STRUCT_SIZE: usize = 0x58;
const STRUCT_SCRIPT_COUNT: usize = 0x68;
const FUNCTION_FLAGS: usize = 0xB0;

/// The offset most objects agree on.
fn vote(objects: &[Object], offsets: std::ops::Range<usize>, accept: impl Fn(Object, usize) -> bool) -> Option<usize> {
    let mut votes: HashMap<usize, usize> = HashMap::new();
    for &object in objects.iter().take(400) {
        for offset in offsets.clone().step_by(8) {
            if uobject::read_usize(object.0 + offset).is_some_and(|value| accept(object, value)) {
                *votes.entry(offset).or_default() += 1;
            }
        }
    }
    votes.into_iter().max_by_key(|v| v.1).filter(|v| v.1 * 2 > objects.len().min(400)).map(|v| v.0)
}

/// # Safety
/// Game thread only.
pub unsafe fn write(directory: &Path) {
    if let Err(e) = uobject::init() {
        log!("dump: {e}");
        return;
    }
    let base = ue::image_base();
    let Some((text_start, text_size)) = ue::section(b".text") else { return };
    let in_text = |p: usize| p >= text_start && p < text_start + text_size;
    let (mut classes, mut functions) = (Vec::new(), Vec::new());
    // SAFETY: the game thread is the one that creates and destroys objects.
    unsafe {
        uobject::for_each_object(|object| {
            let kind = object.class();
            if kind.is_null() {
                return;
            }
            match kind.name().as_str() {
                "Function" => functions.push(object),
                name if name == "Class" || name.ends_with("GeneratedClass") => classes.push(object),
                _ => {}
            }
        });
    }
    let default_object = vote(&classes, 0xB0..0x200, |class, value| {
        uobject::plausible_pointer(value)
            && uobject::read_usize(value + 0x10) == Some(class.0)
            // SAFETY: the value is an object of this class, read safely just above.
            && unsafe { Object(value).name() }.starts_with("Default__")
    });
    let native = vote(&functions, 0xB8..0x110, |_, value| in_text(value));
    let (Some(default_object), Some(native)) = (default_object, native) else {
        log!("dump: layout not recognised (default object at {default_object:x?}, native pointer at {native:x?})");
        return;
    };
    let mut text = String::new();
    let _ = writeln!(text, "# class <name> <parent> <vtable rva> <size>\n# function <class>:<name> <flags> <native rva> <bytecode bytes>");
    // SAFETY: live objects, on the game thread; offsets voted on above.
    unsafe {
        for &class in &classes {
            let parent = class.super_struct();
            let parent = if parent.is_null() { "-".into() } else { parent.name() };
            let object = uobject::read_usize(class.0 + default_object).unwrap_or(0);
            let vtable = if uobject::plausible_pointer(object) { uobject::read_usize(object).unwrap_or(0) } else { 0 };
            let size = uobject::read::<4>(class.0 + STRUCT_SIZE).map_or(0, i32::from_le_bytes);
            let _ = writeln!(text, "class {} {parent} {:x} {size}", class.name(), vtable.saturating_sub(base));
        }
        for &function in &functions {
            let owner = function.outer();
            let owner = if owner.is_null() { "-".into() } else { owner.name() };
            let flags = uobject::read::<4>(function.0 + FUNCTION_FLAGS).map_or(0, u32::from_le_bytes);
            let code = uobject::read_usize(function.0 + native).unwrap_or(0);
            let script = uobject::read::<4>(function.0 + STRUCT_SCRIPT_COUNT).map_or(0, i32::from_le_bytes);
            let _ = writeln!(text, "function {owner}:{} {flags:x} {:x} {script}", function.name(), code.saturating_sub(base));
        }
    }
    let path = directory.join("SolarOptimizer.objects.txt");
    match std::fs::write(&path, text) {
        Ok(()) => log!(
            "dump: {} classes and {} functions written to {} (default object at +{default_object:#x}, native pointer at +{native:#x})",
            classes.len(),
            functions.len(),
            path.display()
        ),
        Err(e) => log!("dump: couldn't write {}: {e}", path.display()),
    }
}
