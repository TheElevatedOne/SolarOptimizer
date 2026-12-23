//! The engine's console variables, reached through `IConsoleManager` (Unreal Engine 4.25, HeartMonster's
//! fork, Solar-Win64-Shipping.exe CL-59588). Nothing here uses fixed addresses: the singleton is
//! found by the code that every inlined `IConsoleManager::Get()` compiles to, and the vtable layout is
//! checked against the code of two of its functions before anything is hooked.
//!
//! Vtable slots, from the 4.25 headers and checked in this exe:
//! - IConsoleManager: 10 CallAllConsoleVariableSinks, 22 FindConsoleVariable(name, bTrackFrequentCalls).
//! - IConsoleVariable: 3 GetFlags, 16 Set(value, setBy), 19 GetFloat.
//!
//! All of these run on the game thread. Off it, the getters quietly read the render thread's copy. The hook on
//! CallAllConsoleVariableSinks is where this mod does its work, as `FEngineLoop::Tick` calls it on
//! the game thread once per frame.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
};

use windows::Win32::System::{
    LibraryLoader::GetModuleHandleW,
    Memory::{PAGE_PROTECTION_FLAGS, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualProtect},
};

const SLOT_CALL_ALL_SINKS: usize = 10;
const SLOT_FIND_CONSOLE_VARIABLE: usize = 22;
const SLOT_GET_FLAGS: usize = 3;
const SLOT_SET: usize = 16;
const SLOT_GET_FLOAT: usize = 19;

/// The first bytes of the two manager functions that prove the vtable layout. `None` is any byte.
const SINKS_PROLOGUE: &[Option<u8>] = &[
    Some(0x40), Some(0x56),                         // push rsi
    Some(0x48), Some(0x83), Some(0xEC), Some(0x20), // sub rsp, 20h
    Some(0x80), Some(0xB9), None, None, Some(0x00), Some(0x00), Some(0x00), // cmp byte [rcx+bCallAllConsoleVariableSinks], 0
];
const FIND_PROLOGUE: &[Option<u8>] = &[
    Some(0x40), Some(0x53),                         // push rbx
    Some(0x48), Some(0x83), Some(0xEC), Some(0x20), // sub rsp, 20h
    Some(0x48), Some(0x8B), Some(0x01),             // mov rax, [rcx]
    Some(0xFF), Some(0x90), Some(0xB8), Some(0x00), Some(0x00), Some(0x00), // call [rax+FindConsoleObject]
];

/// `EConsoleVariableFlags` priorities; a cvar refuses a Set with a lower one than it was last set with.
pub const SET_BY_MASK: u32 = 0xFF00_0000;
pub const SET_BY_SYSTEM_SETTINGS_INI: u32 = 0x0400_0000;
pub const SET_BY_CODE: u32 = 0x0800_0000;
pub const SET_BY_CONSOLE: u32 = 0x0900_0000;
const READ_ONLY: u32 = 0x4;

type SinksFn = unsafe extern "system" fn(*mut c_void);
type FindFn = unsafe extern "system" fn(*mut c_void, *const u16, bool) -> *mut c_void;
type GetFlagsFn = unsafe extern "system" fn(*mut c_void) -> u32;
type SetFn = unsafe extern "system" fn(*mut c_void, *const u16, u32);
type GetFloatFn = unsafe extern "system" fn(*mut c_void) -> f32;

static ORIGINAL_SINKS: AtomicUsize = AtomicUsize::new(0);
static MANAGER: AtomicUsize = AtomicUsize::new(0);

/// The exe's code section.
struct Text {
    start: usize,
    bytes: &'static [u8],
}

fn text_section() -> Option<Text> {
    // SAFETY: reads the headers of the exe, which stays loaded.
    unsafe {
        let base = GetModuleHandleW(None).ok()?.0 as *const u8;
        let read_u16 = |o: usize| base.add(o).cast::<u16>().read_unaligned() as usize;
        let read_u32 = |o: usize| base.add(o).cast::<u32>().read_unaligned() as usize;
        let nt = read_u32(0x3C);
        let sections = read_u16(nt + 6);
        let first = nt + 0x18 + read_u16(nt + 0x14);
        for i in 0..sections {
            let header = first + i * 40;
            let name = std::slice::from_raw_parts(base.add(header), 8);
            if name.starts_with(b".text\0") {
                let size = read_u32(header + 8);
                let start = base as usize + read_u32(header + 12);
                return Some(Text { start, bytes: std::slice::from_raw_parts(start as *const u8, size) });
            }
        }
        None
    }
}

/// The exe's base address.
pub fn image_base() -> usize {
    // SAFETY: the exe's own module handle.
    unsafe { GetModuleHandleW(None).map(|m| m.0 as usize).unwrap_or(0) }
}

/// Start and size of a section of the exe, by its name in the section table (`b".data"`).
pub fn section(name: &[u8]) -> Option<(usize, usize)> {
    section_of(image_base(), name)
}

/// The same for any loaded module.
fn section_of(module: usize, name: &[u8]) -> Option<(usize, usize)> {
    // SAFETY: reads the headers of a module that stays loaded.
    unsafe {
        let base = module as *const u8;
        if base.is_null() {
            return None;
        }
        let read_u16 = |o: usize| base.add(o).cast::<u16>().read_unaligned() as usize;
        let read_u32 = |o: usize| base.add(o).cast::<u32>().read_unaligned() as usize;
        let nt = read_u32(0x3C);
        let first = nt + 0x18 + read_u16(nt + 0x14);
        (0..read_u16(nt + 6)).map(|i| first + i * 40).find_map(|header| {
            let found = std::slice::from_raw_parts(base.add(header), 8);
            let matches = found.starts_with(name) && found.get(name.len()).is_none_or(|b| *b == 0);
            matches.then(|| (base as usize + read_u32(header + 12), read_u32(header + 8)))
        })
    }
}

/// The entry of the exe's import table that holds the address of `dll`'s export number `ordinal`.
pub fn import_slot(dll: &str, ordinal: u64) -> Option<*mut usize> {
    const BY_ORDINAL: u64 = 1 << 63;
    // SAFETY: reads the headers and the import directory of the exe, which stays loaded.
    unsafe {
        let base = image_base();
        let read_u32 = |o: usize| ((base + o) as *const u32).read_unaligned() as usize;
        let mut descriptor = read_u32(read_u32(0x3C) + 0x18 + 0x70 + 8);
        while read_u32(descriptor + 12) != 0 {
            let name = std::ffi::CStr::from_ptr((base + read_u32(descriptor + 12)) as *const _);
            if name.to_str().is_ok_and(|n| n.eq_ignore_ascii_case(dll)) {
                let (names, slots) = (base + read_u32(descriptor), base + read_u32(descriptor + 16));
                return (0..)
                    .map(|i| (((names + i * 8) as *const u64).read_unaligned(), slots + i * 8))
                    .take_while(|(entry, _)| *entry != 0)
                    .find(|(entry, _)| *entry == BY_ORDINAL | ordinal)
                    .map(|(_, slot)| slot as *mut usize);
            }
            descriptor += 20;
        }
        None
    }
}

/// The entry that holds the address of `name` from `dll`, a library the exe loads at the first call into it.
/// Until then the entry leads to code that loads the library and puts the real address there.
pub fn delay_import_slot(dll: &str, name: &str) -> Option<*mut usize> {
    // SAFETY: reads the headers and the delay import directory of the exe, which stays loaded.
    unsafe {
        let base = image_base();
        let read_u32 = |o: usize| ((base + o) as *const u32).read_unaligned() as usize;
        let text = |o: usize| std::ffi::CStr::from_ptr((base + o) as *const _).to_str().unwrap_or_default();
        let mut descriptor = read_u32(read_u32(0x3C) + 0x18 + 0x70 + 13 * 8);
        while descriptor != 0 && read_u32(descriptor + 4) != 0 {
            if text(read_u32(descriptor + 4)).eq_ignore_ascii_case(dll) {
                let (slots, names) = (base + read_u32(descriptor + 12), base + read_u32(descriptor + 16));
                return (0..)
                    .map(|i| (((names + i * 8) as *const u64).read_unaligned(), slots + i * 8))
                    .take_while(|(entry, _)| *entry != 0)
                    // Bit 63: by number instead of by name. Two bytes of a hint come before the name.
                    .find(|(entry, _)| entry >> 63 == 0 && text(*entry as usize + 2) == name)
                    .map(|(_, slot)| slot as *mut usize);
            }
            descriptor += 32;
        }
        None
    }
}

/// The start of the function `address` is in, from the exe's table of functions (its exception directory).
/// The compiler splits a function into parts, each with its own entry chained to the first one.
pub fn function_start(address: usize) -> Option<usize> {
    // SAFETY: reads the headers, the exception directory and unwind data of the exe, which stays loaded.
    unsafe {
        let base = image_base();
        let read_u32 = |o: usize| ((base + o) as *const u32).read_unaligned() as usize;
        let directory = read_u32(0x3C) + 0x18 + 0x70 + 3 * 8;
        let (table, count) = (base + read_u32(directory), read_u32(directory + 4) / 12);
        let entries = std::slice::from_raw_parts(table as *const [u32; 3], count);
        let rva = u32::try_from(address.checked_sub(base)?).ok()?;
        let mut entry = *entries.get(entries.partition_point(|e| e[0] <= rva).checked_sub(1)?)?;
        if rva >= entry[1] {
            return None;
        }
        for _ in 0..8 {
            let info = (base + entry[2] as usize) as *const u8;
            // Bit 2 of the flags: this entry continues another one, which follows the unwind codes.
            if entry[2] & 1 != 0 || (*info >> 3) & 4 == 0 {
                break;
            }
            let codes = (*info.add(2) as usize + 1) & !1;
            entry = info.add(4 + codes * 2).cast::<[u32; 3]>().read_unaligned();
        }
        Some(base + entry[0] as usize)
    }
}

/// Where the function that starts at `start` ends: the end of the last part that follows it directly.
pub fn function_end(start: usize) -> Option<usize> {
    // SAFETY: as `function_start`.
    unsafe {
        let base = image_base();
        let read_u32 = |o: usize| ((base + o) as *const u32).read_unaligned() as usize;
        let directory = read_u32(0x3C) + 0x18 + 0x70 + 3 * 8;
        let (table, count) = (base + read_u32(directory), read_u32(directory + 4) / 12);
        let entries = std::slice::from_raw_parts(table as *const [u32; 3], count);
        let rva = u32::try_from(start.checked_sub(base)?).ok()?;
        let mut index = entries.binary_search_by_key(&rva, |e| e[0]).ok()?;
        // A part that continues another one has bit 2 set in the flags of its unwind data.
        let continues = |e: &[u32; 3]| e[2] & 1 == 0 && (*((base + e[2] as usize) as *const u8) >> 3) & 4 != 0;
        while let Some(next) = entries.get(index + 1) {
            if next[0] != entries[index][1] || !continues(next) {
                break;
            }
            index += 1;
        }
        Some(base + entries[index][1] as usize)
    }
}

/// Where a section of the exe is, and its bytes.
pub fn section_bytes(name: &[u8]) -> Option<(usize, &'static [u8])> {
    section_bytes_of(image_base(), name)
}

/// The same for any module that stays loaded.
pub fn section_bytes_of(module: usize, name: &[u8]) -> Option<(usize, &'static [u8])> {
    let (start, size) = section_of(module, name)?;
    // SAFETY: a mapped section of the module.
    Some((start, unsafe { std::slice::from_raw_parts(start as *const u8, size) }))
}

/// Where a UTF-16 string constant of the exe is, with its terminator.
pub fn find_wide_string(text: &str) -> Option<usize> {
    let needle: Vec<u8> = text.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
    let (start, bytes) = section_bytes(b".rdata")?;
    bytes.windows(needle.len()).step_by(2).position(|w| w == needle.as_slice()).map(|i| start + i * 2)
}

/// Where an ASCII string constant of the exe is, with its terminator.
pub fn find_ascii_string(text: &str) -> Option<usize> {
    let needle: Vec<u8> = text.bytes().chain(Some(0)).collect();
    let (start, bytes) = section_bytes(b".rdata")?;
    bytes.windows(needle.len()).position(|w| w == needle.as_slice()).map(|i| start + i)
}

/// Every `lea reg, [rip + x]` in the code that produces `target`: the places that use a constant.
pub fn lea_references(target: usize) -> Vec<usize> {
    let Some((start, bytes)) = section_bytes(b".text") else { return Vec::new() };
    let mut found = Vec::new();
    for i in 0..bytes.len().saturating_sub(7) {
        if (bytes[i] == 0x48 || bytes[i] == 0x4C) && bytes[i + 1] == 0x8D && bytes[i + 2] & 0xC7 == 0x05 {
            let disp = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap());
            if (start + i + 7).wrapping_add_signed(disp as isize) == target {
                found.push(start + i);
            }
        }
    }
    found
}

fn rel32(text: &Text, at: usize) -> usize {
    let disp = i32::from_le_bytes(text.bytes[at..at + 4].try_into().unwrap());
    (text.start as isize + at as isize + 4 + disp as isize) as usize
}

/// Finds `IConsoleManager::Singleton` by its inlined getter:
/// `mov rcx,[Singleton]; test rcx,rcx; jnz +x; call SetupSingleton; mov rcx,[Singleton]`.
/// Other singletons use the same shape, so the address used the most wins. In CL-59588 that is
/// 4372 sites against 379 for the next one.
pub fn find_singleton() -> Result<usize, String> {
    let text = text_section().ok_or("no .text section in the exe")?;
    let b = text.bytes;
    let mut counts: std::collections::HashMap<usize, usize> = Default::default();
    let mut i = 0;
    while i + 24 <= b.len() {
        if b[i] == 0x48 && b[i + 1] == 0x8B && b[i + 2] == 0x0D
            && b[i + 7] == 0x48 && b[i + 8] == 0x85 && b[i + 9] == 0xC9 && b[i + 10] == 0x75
            && b[i + 12] == 0xE8
            && b[i + 17] == 0x48 && b[i + 18] == 0x8B && b[i + 19] == 0x0D
        {
            let first = rel32(&text, i + 3);
            if first == rel32(&text, i + 20) {
                *counts.entry(first).or_default() += 1;
            }
            i += 24;
        } else {
            i += 1;
        }
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    match ranked.as_slice() {
        [(address, n), rest @ ..] if *n > 1000 && rest.first().is_none_or(|r| r.1 * 4 < *n) => Ok(*address),
        _ => Err(format!("console manager getter not found (best candidates: {:x?})", &ranked[..ranked.len().min(3)])),
    }
}

fn matches(code: usize, pattern: &[Option<u8>]) -> bool {
    // SAFETY: the caller checked that `code` is in the code section, which is longer than a prologue.
    let bytes = unsafe { std::slice::from_raw_parts(code as *const u8, pattern.len()) };
    pattern.iter().zip(bytes).all(|(p, b)| p.is_none_or(|p| p == *b))
}

/// Waits for the singleton to be created, checks the vtable and hooks CallAllConsoleVariableSinks.
pub fn hook(singleton: usize, on_frame: fn()) -> Result<(), String> {
    let text = text_section().ok_or("no .text section")?;
    let in_text = |p: usize| p >= text.start && p < text.start + text.bytes.len() - 64;
    let start = std::time::Instant::now();
    let manager = loop {
        // SAFETY: the singleton pointer is a global of the exe.
        let manager = unsafe { (singleton as *const usize).read_volatile() };
        if manager != 0 {
            break manager;
        }
        if start.elapsed().as_secs() > 120 {
            return Err("the console manager wasn't created within 2 minutes".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    };
    // SAFETY: the manager is a live C++ object; its first field is the vtable pointer.
    let vtable = unsafe { *(manager as *const *mut usize) };
    let slot = |i: usize| unsafe { vtable.add(i) };
    let sinks = unsafe { *slot(SLOT_CALL_ALL_SINKS) };
    let find = unsafe { *slot(SLOT_FIND_CONSOLE_VARIABLE) };
    if !in_text(sinks) || !in_text(find) || !matches(sinks, SINKS_PROLOGUE) || !matches(find, FIND_PROLOGUE) {
        return Err(format!(
            "the console manager vtable isn't laid out as expected (sinks {sinks:#x}, find {find:#x}); \
             this game version isn't supported"
        ));
    }
    MANAGER.store(manager, Ordering::Release);
    ORIGINAL_SINKS.store(sinks, Ordering::Release);
    HOOK_CALLBACK.store(on_frame as *const () as usize, Ordering::Release);
    write_pointer(slot(SLOT_CALL_ALL_SINKS), sinks_hook as *const () as usize)
        .ok_or_else(|| "couldn't unprotect the console manager vtable".to_string())?;
    Ok(())
}

static HOOK_CALLBACK: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn sinks_hook(this: *mut c_void) {
    let callback = HOOK_CALLBACK.load(Ordering::Acquire);
    if callback != 0 {
        // SAFETY: stored from a `fn()` in `hook`.
        let callback: fn() = unsafe { std::mem::transmute(callback) };
        // A panic must not unwind into the engine. It is logged by the panic hook.
        let _ = std::panic::catch_unwind(callback);
    }
    // SAFETY: the original function of this slot, with its own argument.
    unsafe { std::mem::transmute::<usize, SinksFn>(ORIGINAL_SINKS.load(Ordering::Acquire))(this) }
}

pub fn write_pointer(slot: *mut usize, value: usize) -> Option<usize> {
    // SAFETY: the slot is a pointer-sized, aligned entry of a vtable in the exe's read-only data.
    unsafe {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut old).ok()?;
        let previous = slot.read_volatile();
        slot.write_volatile(value);
        let mut unused = PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(slot.cast(), 8, old, &mut unused);
        Some(previous)
    }
}

/// Overwrites code of the exe.
pub fn write_code(address: usize, bytes: &[u8]) -> bool {
    // SAFETY: the caller has checked what is at `address`.
    unsafe {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        if VirtualProtect(address as *const _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old).is_err() {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len());
        let mut unused = PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(address as *const _, bytes.len(), old, &mut unused);
        true
    }
}

/// Makes the function at `address` (12 bytes or longer) jump to `hook`. Nothing may be running it.
pub fn redirect(address: usize, hook: usize) -> bool {
    // mov rax, hook; jmp rax
    let mut jump = [0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xE0];
    jump[2..10].copy_from_slice(&hook.to_le_bytes());
    write_code(address, &jump)
}

/// Leads the call at `call` to `hook` instead. A call only reaches two gigabytes far, so it goes through a jump in one
/// of the gaps between functions, which the compiler fills with `int3`. Nothing may be running the code.
pub fn redirect_call(call: usize, hook: usize) -> bool {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const GAP: [u8; 14] = [0xCC; 14];
    let Some((start, bytes)) = section_bytes(b".text") else { return false };
    let from = NEXT.load(Ordering::Relaxed);
    // One byte of the gap stays on either side.
    let Some(gap) = bytes[from..].windows(GAP.len()).position(|w| w == GAP).map(|at| start + from + at + 1) else { return false };
    NEXT.store(gap + GAP.len() - start, Ordering::Relaxed);
    let Ok(distance) = i32::try_from(gap as isize - (call + 5) as isize) else { return false };
    function_start(gap).is_none() && redirect(gap, hook) && write_code(call + 1, &distance.to_le_bytes())
}

/// What the operand of an instruction leads to: the four bytes at `at`, counted from the end of the instruction, if
/// the operand is the last part of it.
pub fn operand(at: usize) -> usize {
    // SAFETY: the caller has checked what is at `at`.
    (at + 4).wrapping_add_signed(unsafe { (at as *const i32).read_unaligned() } as isize)
}

/// The console manager, once `hook` has found it.
pub fn manager() -> Option<usize> {
    Some(MANAGER.load(Ordering::Acquire)).filter(|m| *m != 0)
}

/// The slot of the console manager's vtable that holds `function`. The hooked slot holds this mod's function,
/// which no caller asks for.
pub fn manager_slot(function: usize) -> Option<usize> {
    let manager = manager()?;
    // SAFETY: the manager's vtable has more than 40 entries in 4.25; reading stops at 64.
    unsafe {
        let vtable = *(manager as *const *const usize);
        (0..64).find(|&i| *vtable.add(i) == function)
    }
}

/// The one place in the exe's code that matches `pattern` (`None` is any byte), or nothing if there are several.
pub fn find_code(pattern: &[Option<u8>]) -> Option<usize> {
    let (start, bytes) = section_bytes(b".text")?;
    find(bytes, pattern).map(|at| start + at)
}

/// The one offset in `bytes` where `pattern` matches.
pub fn find(bytes: &[u8], pattern: &[Option<u8>]) -> Option<usize> {
    let first = pattern.first().copied().flatten()?;
    let mut found = None;
    for i in 0..(bytes.len() + 1).saturating_sub(pattern.len()) {
        if bytes[i] == first && pattern.iter().zip(&bytes[i..]).all(|(p, b)| p.is_none_or(|p| p == *b)) {
            if found.is_some() {
                return None;
            }
            found = Some(i);
        }
    }
    found
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// A console variable. Only valid on the game thread, inside the frame hook.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CVar(usize);

impl CVar {
    /// `name` must be null-terminated UTF-16.
    pub fn find(name: &[u16]) -> Option<CVar> {
        let manager = MANAGER.load(Ordering::Acquire);
        if manager == 0 {
            return None;
        }
        // SAFETY: game thread; the manager vtable was checked in `hook`.
        let found = unsafe {
            let vtable = *(manager as *const *const usize);
            let find: FindFn = std::mem::transmute(*vtable.add(SLOT_FIND_CONSOLE_VARIABLE));
            find(manager as *mut c_void, name.as_ptr(), false)
        };
        (!found.is_null()).then_some(CVar(found as usize))
    }

    fn method(self, slot: usize) -> usize {
        // SAFETY: a live console variable object.
        unsafe { *(*(self.0 as *const *const usize)).add(slot) }
    }

    pub fn flags(self) -> u32 {
        // SAFETY: game thread, slot from the 4.25 IConsoleObject layout.
        unsafe { std::mem::transmute::<usize, GetFlagsFn>(self.method(SLOT_GET_FLAGS))(self.0 as *mut c_void) }
    }

    pub fn read_only(self) -> bool {
        self.flags() & READ_ONLY != 0
    }

    /// The priority it was last set with.
    pub fn set_by(self) -> u32 {
        self.flags() & SET_BY_MASK
    }

    pub fn get_float(self) -> f32 {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, GetFloatFn>(self.method(SLOT_GET_FLOAT))(self.0 as *mut c_void) }
    }

    /// `value` must be null-terminated UTF-16. Ignored by the engine if `set_by` is lower than the
    /// priority of the last change.
    pub fn set(self, value: &[u16], set_by: u32) {
        // SAFETY: as above.
        unsafe {
            std::mem::transmute::<usize, SetFn>(self.method(SLOT_SET))(self.0 as *mut c_void, value.as_ptr(), set_by)
        }
    }
}
