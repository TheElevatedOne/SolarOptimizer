//! `[Experimental] RHIThread`: gives the renderer's Direct3D calls a thread of their own.
//!
//! Unreal's render thread only records what to draw; the calls into Direct3D happen when the record is played
//! back. The engine can play it back on a separate "RHI thread", and has a console command to turn that on,
//! `r.RHIThread.Enable`. This game's Direct3D 11 renderer never says it supports that, so the command does
//! nothing, and the playback runs on the render thread at the end of each frame: a quarter of that thread's
//! time in the profile.
//!
//! This sets the "supported" flag and then uses the engine's own command. The three flags are globals read by
//! the command's handler, which is found by its code; nothing is changed if that code isn't there exactly once.
//!
//! The renderer was written with that thread in mind but never ran with it, and one place makes it useless:
//! reading the results of last frame's occlusion queries. The render thread asks Direct3D for each result,
//! and may only do that while the RHI thread stands still, so it stops that thread for every question, and
//! asks again and again until the graphics card has the answer. With the thread on, this file asks Direct3D
//! itself instead, with Direct3D's own lock switched on (`ID3D10Multithread`), which lets two threads use it;
//! the engine then finds the result already there and stops nothing.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use crate::{console, log, readback, ue};

/// `FD3D11RenderQuery`: the Direct3D query, its result, "the result is here" and the kind of query.
const QUERY_RESOURCE: usize = 0x18;
const QUERY_RESULT: usize = 0x20;
const QUERY_FLAGS: usize = 0x28;
const QUERY_TYPE: usize = 0x2C;
const OCCLUSION: i32 = 1;
/// The engine gives up on a result after this long as well.
const QUERY_TIMEOUT: Duration = Duration::from_millis(500);

/// `ID3D10Multithread`.
const MULTITHREAD: [u8; 16] = [0x00, 0x4E, 0x7E, 0x9B, 0x2C, 0x34, 0x06, 0x41, 0xA1, 0x9F, 0x4F, 0x27, 0x04, 0xF6, 0x89, 0xF0];

type QueryResult = unsafe extern "system" fn(*mut c_void, usize, *mut u64, u8, u32) -> u8;

static ORIGINAL_QUERY_RESULT: AtomicUsize = AtomicUsize::new(0);
/// The Direct3D context, once its lock is on.
static CONTEXT: AtomicUsize = AtomicUsize::new(0);
/// 0 not tried, 1 on, 2 Direct3D refused.
static PROTECTED: AtomicU8 = AtomicU8::new(0);
static WANTED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicU64 = AtomicU64::new(0);

/// `HandleRHIThreadEnableChanged`, from the comparison of the argument with 2 and 1 to the check of
/// `GRHISupportsRHIThread`.
#[rustfmt::skip]
const HANDLER: &[Option<u8>] = &[
    Some(0x83), Some(0xF8), Some(0x02),                         // cmp eax, 2
    Some(0x0F), Some(0x94), Some(0xC3),                         // sete bl
    Some(0x83), Some(0xF8), Some(0x01),                         // cmp eax, 1
    Some(0x40), Some(0x0F), Some(0x94), Some(0xC7),             // sete dil
    Some(0x40), Some(0x3A), Some(0x3D), None, None, None, None, // cmp dil, [GUseRHIThread]
    Some(0x75), None,                                           // jne
    Some(0x3A), Some(0x1D), None, None, None, None,             // cmp bl, [GUseRHITaskThreads]
    Some(0x74), None,                                           // je
    Some(0x84), Some(0xDB), Some(0x75), None,                   // test bl, bl; jne
    Some(0x40), Some(0x84), Some(0xFF), Some(0x74), None,       // test dil, dil; je
    Some(0x80), Some(0x3D), None, None, None, None, Some(0x00), // cmp byte [GRHISupportsRHIThread], 0
];

/// Turns the RHI thread on. Game thread only: the engine stops and restarts its render thread for this.
fn enable() -> Result<String, String> {
    let at = ue::find_code(HANDLER).ok_or("the RHI thread command's code wasn't found")?;
    // SAFETY: the operands of the instructions matched above; they address bytes in the exe's data.
    unsafe {
        let operand = |disp_at: usize, next: usize| {
            let disp = ((at + disp_at) as *const i32).read_unaligned();
            (at + next).wrapping_add_signed(disp as isize) as *mut u8
        };
        let (running, supported) = (operand(16, 20), operand(41, 46));
        if running.read_volatile() != 0 {
            return Ok("already on".into());
        }
        let said = supported.read_volatile();
        supported.write_volatile(1);
        let output = console::exec("r.RHIThread.Enable 1")?;
        if running.read_volatile() == 0 {
            supported.write_volatile(said);
            return Err(format!("the engine didn't start it ({output})"));
        }
        Ok(format!("on (the renderer said it supports it: {})", said != 0))
    }
}

/// Asks for the thread to be on or off; `poll` does it.
pub fn request(on: bool) {
    WANTED.store(on, Ordering::Release);
}

/// Game thread, every frame: switches the thread when asked to, once Direct3D's lock is on.
pub fn poll() {
    let wanted = WANTED.load(Ordering::Acquire);
    if wanted == ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if !wanted {
        ACTIVE.store(false, Ordering::Release);
        let _ = console::exec("r.RHIThread.Enable 0");
        return;
    }
    match PROTECTED.load(Ordering::Acquire) {
        // The render thread switches the lock on at the first query it reads.
        0 if ORIGINAL_QUERY_RESULT.load(Ordering::Acquire) != 0 => return,
        2 => {
            WANTED.store(false, Ordering::Release);
            log!("RHI thread: not turned on: Direct3D doesn't offer its lock");
            return;
        }
        _ => {}
    }
    match enable() {
        Ok(result) => {
            ACTIVE.store(true, Ordering::Release);
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::AcqRel) {
                log!("RHI thread: {result}");
            }
        }
        Err(e) => {
            WANTED.store(false, Ordering::Release);
            log!("RHI thread: not turned on: {e}");
        }
    }
}

/// Whether other code of this mod may call Direct3D from the render thread without stopping the RHI thread.
pub fn direct() -> bool {
    ACTIVE.load(Ordering::Acquire) && PROTECTED.load(Ordering::Acquire) == 1
}

/// For the log: the query results this file fetched itself.
pub fn asked() -> u64 {
    ASKED.load(Ordering::Relaxed)
}

/// # Safety
/// `object` must be a live COM object with at least `slot + 1` methods of type `F`.
unsafe fn method<F: Copy>(object: usize, slot: usize) -> F {
    unsafe { std::mem::transmute_copy(&*(*(object as *const *const usize)).add(slot)) }
}

/// Switches on Direct3D's own lock. Render thread, before the RHI thread exists.
///
/// # Safety
/// `query` must be a live Direct3D 11 query.
unsafe fn protect(query: usize) {
    unsafe {
        let (mut device, mut context, mut lock) = (0usize, 0usize, 0usize);
        method::<unsafe extern "system" fn(usize, *mut usize)>(query, 3)(query, &mut device);
        if device != 0 {
            method::<unsafe extern "system" fn(usize, *mut usize)>(device, 40)(device, &mut context);
            method::<unsafe extern "system" fn(usize) -> u32>(device, 2)(device);
        }
        if context != 0 {
            method::<unsafe extern "system" fn(usize, *const u8, *mut usize) -> i32>(context, 0)(context, MULTITHREAD.as_ptr(), &mut lock);
        }
        if lock == 0 {
            PROTECTED.store(2, Ordering::Release);
            return;
        }
        method::<unsafe extern "system" fn(usize, i32) -> i32>(lock, 5)(lock, 1);
        method::<unsafe extern "system" fn(usize) -> u32>(lock, 2)(lock);
        // The context's reference is kept: it lives as long as the renderer.
        CONTEXT.store(context, Ordering::Release);
        PROTECTED.store(1, Ordering::Release);
    }
}

/// `FD3D11DynamicRHI::RHIGetRenderQueryResult`.
unsafe extern "system" fn query_result(this: *mut c_void, query: usize, out: *mut u64, wait: u8, gpu: u32) -> u8 {
    // SAFETY: the original function of this slot.
    let original: QueryResult = unsafe { std::mem::transmute(ORIGINAL_QUERY_RESULT.load(Ordering::Acquire)) };
    // SAFETY: the fields of the engine's query object, checked against its code in `install`.
    unsafe {
        let resource = if query == 0 { 0 } else { *((query + QUERY_RESOURCE) as *const usize) };
        if resource != 0 {
            if PROTECTED.load(Ordering::Acquire) == 0 && !ACTIVE.load(Ordering::Acquire) {
                protect(resource);
            }
            let flags = (query + QUERY_FLAGS) as *mut u8;
            if wait != 0 && direct() && *flags & 1 == 0 && *((query + QUERY_TYPE) as *const i32) == OCCLUSION {
                type GetData = unsafe extern "system" fn(usize, usize, *mut u64, u32, u32) -> i32;
                let context = CONTEXT.load(Ordering::Acquire);
                let (mut value, mut tries, start) = (0u64, 0u32, Instant::now());
                loop {
                    let result = method::<GetData>(context, 29)(context, resource, &mut value, 8, 0);
                    if result == 0 {
                        *((query + QUERY_RESULT) as *mut u64) = value;
                        *flags |= 1;
                        ASKED.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    // An error is the engine's to report.
                    if result < 0 || start.elapsed() > QUERY_TIMEOUT {
                        break;
                    }
                    tries += 1;
                    if tries % 8 == 0 {
                        std::thread::yield_now();
                    } else {
                        std::hint::spin_loop();
                    }
                }
            }
        }
        original(this, query, out, wait, gpu)
    }
}

/// Whether a function of the renderer's vtable is `RHIGetRenderQueryResult`: it tests the kind of query for
/// 2, calls the fetch with the query's Direct3D object and result field, and stores "the result is here".
fn is_query_result(function: usize) -> bool {
    let Some(end) = ue::function_end(function) else { return false };
    // SAFETY: the function's own bytes.
    let code = unsafe { std::slice::from_raw_parts(function as *const u8, (end - function).min(0x200)) };
    let base = |modrm: u8| modrm & 0xC0 == 0x40 && modrm & 7 != 4;
    let has = |length: usize, test: &dyn Fn(&[u8]) -> bool| code.windows(length).any(test);
    has(4, &|w| w[0] == 0x83 && w[1] & 0x38 == 0x38 && base(w[1]) && w[2] == QUERY_TYPE as u8 && w[3] == 2)
        && has(4, &|w| w[0] == 0x80 && w[1] & 0x38 == 0x20 && base(w[1]) && w[2] == QUERY_FLAGS as u8 && w[3] == 0xFE)
        && has(3, &|w| w[0] == 0x08 && base(w[1]) && w[2] == QUERY_FLAGS as u8)
        && has(4, &|w| w[0] & 0xF8 == 0x48 && w[1] == 0x8D && base(w[2]) && w[3] == QUERY_RESULT as u8)
        && has(4, &|w| w[0] & 0xF8 == 0x48 && w[1] == 0x8B && base(w[2]) && w[3] == QUERY_RESOURCE as u8)
}

/// Hooks the query result function. Without it the thread still works, but gains nothing.
pub fn install() -> Result<(), String> {
    let vtable = readback::rhi_vtable()?.base;
    let (text, text_size) = ue::section(b".text").ok_or("no .text section")?;
    let mut slots = Vec::new();
    for i in 0..0x200 {
        // SAFETY: the vtable is in the exe's read-only data. Slots this mod has replaced point outside the
        // exe, and so may what follows the vtable.
        let function = unsafe { *((vtable + i * 8) as *const usize) };
        if (text..text + text_size).contains(&function) && is_query_result(function) {
            slots.push(vtable + i * 8);
        }
    }
    let [slot] = slots.as_slice() else {
        return Err(format!("{} functions of the renderer look like the query result function, expected one", slots.len()));
    };
    // SAFETY: the slot found above.
    ORIGINAL_QUERY_RESULT.store(unsafe { *(*slot as *const usize) }, Ordering::Release);
    ue::write_pointer(*slot as *mut usize, query_result as *const () as usize).ok_or("couldn't write the vtable")?;
    log!("RHI thread: query results hooked (vtable slot +{:#x})", slot - vtable);
    Ok(())
}
