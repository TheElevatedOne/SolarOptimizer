//! Console commands. The shipped game has no console, but the engine's function that takes a console line is
//! still there: `IConsoleManager::ProcessUserConsoleInput`. It is the only code that prints
//! `%s = "%s"      LastSetBy: %s`, which is how it is found; its slot in the manager's vtable is looked up, not
//! assumed.

use std::{
    ffi::c_void,
    sync::{Mutex, OnceLock},
};

use crate::{ue, uobject};

const MARKER: &str = "%s = \"%s\"      LastSetBy: %s";

type ProcessInput = unsafe extern "system" fn(*mut c_void, *const u16, *mut Device, *mut c_void) -> bool;

/// An `FOutputDevice` that keeps what the engine prints to it.
#[repr(C)]
struct Device {
    vtable: *const [usize; 12],
    suppress_event_tag: bool,
    auto_emit_line_terminator: bool,
}

static OUTPUT: Mutex<String> = Mutex::new(String::new());

unsafe extern "system" fn nothing() -> usize {
    0
}

/// Both `Serialize` overloads take the text as their first argument.
unsafe extern "system" fn serialize(_this: *mut c_void, text: *const u16) {
    let mut line = Vec::new();
    // Read carefully: if the vtable is laid out differently, this is not a string.
    while line.len() < 1024 {
        match uobject::read::<2>(text as usize + line.len() * 2).map(u16::from_le_bytes) {
            Some(0) | None => break,
            Some(unit) => line.push(unit),
        }
    }
    let mut output = OUTPUT.lock().unwrap_or_else(|e| e.into_inner());
    if !output.is_empty() {
        output.push_str(" | ");
    }
    output.push_str(String::from_utf16_lossy(&line).trim());
}

fn process_input() -> Result<usize, String> {
    static FOUND: OnceLock<Result<usize, String>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let string = ue::find_wide_string(MARKER).ok_or("the console's text isn't in the exe")?;
            let references = ue::lea_references(string);
            let function = references
                .first()
                .and_then(|r| ue::function_start(*r))
                .ok_or("the console input function wasn't found")?;
            ue::manager_slot(function).ok_or_else(|| "the console input function isn't in the console manager's vtable".to_string())
        })
        .clone()
}

/// Runs one console line and returns what the engine printed. Game thread only.
pub fn exec(line: &str) -> Result<String, String> {
    let slot = process_input()?;
    let manager = ue::manager().ok_or("no console manager")?;
    static VTABLE: OnceLock<[usize; 12]> = OnceLock::new();
    let vtable = VTABLE.get_or_init(|| {
        let mut table = [nothing as *const () as usize; 12];
        table[1] = serialize as *const () as usize;
        table[2] = serialize as *const () as usize;
        table
    });
    let mut device = Device { vtable, suppress_event_tag: false, auto_emit_line_terminator: true };
    OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let input = ue::wide(line);
    // SAFETY: the function was identified by its text and found in the manager's own vtable.
    unsafe {
        let function: ProcessInput = std::mem::transmute(*(*(manager as *const *const usize)).add(slot));
        function(manager as *mut c_void, input.as_ptr(), &mut device, std::ptr::null_mut());
    }
    Ok(std::mem::take(&mut *OUTPUT.lock().unwrap_or_else(|e| e.into_inner())))
}
