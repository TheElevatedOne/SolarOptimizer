//! `[Fixes] MessagePolling`: makes deleting objects cheaper.
//!
//! When the garbage collector deletes objects, the game thread asks for each one whether the render thread is done
//! with it, and every such question also looks for messages to the game's window. That is a trip to the system (on
//! Wine to another process) that takes longer than the deleting, thousands of times after an area is unloaded. The
//! look is only there so that the graphics driver can get an answer while the game thread waits for the render
//! thread; once a millisecond is enough for that.
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress},
    core::s,
};

use crate::{log, ue};

const EVERY: Duration = Duration::from_millis(1);
/// PM_NOREMOVE | PM_QS_SENDMESSAGE
const SENT_ONLY: u32 = 0x40_0000;

/// FPlatformMisc::PumpMessagesOutsideMainLoop.
#[rustfmt::skip]
const PUMP: &[Option<u8>] = &[
    Some(0x40), Some(0x53),                                                      // push rbx
    Some(0x48), Some(0x83), Some(0xEC), Some(0x60),                              // sub rsp, 0x60
    Some(0x0F), Some(0xB6), Some(0x1D), None, None, None, None,                  // movzx ebx, byte [pumping]
    Some(0x48), Some(0x8D), Some(0x4C), Some(0x24), Some(0x30),                  // lea rcx, [rsp + 0x30]
    Some(0x45), Some(0x33), Some(0xC9),                                          // xor r9d, r9d
    Some(0xC6), Some(0x05), None, None, None, None, Some(0x01),                  // mov byte [pumping], 1
    Some(0x45), Some(0x33), Some(0xC0),                                          // xor r8d, r8d
    Some(0xC7), Some(0x44), Some(0x24), Some(0x20), Some(0), Some(0), Some(0x40), Some(0), // mov [rsp + 0x20], 0x400000
    Some(0x33), Some(0xD2),                                                      // xor edx, edx
    Some(0xFF), Some(0x15), None, None, None, None,                              // call [PeekMessageW]
    Some(0x88), Some(0x1D), None, None, None, None,                              // mov byte [pumping], bl
];
/// Where in it the displacements of `pumping` and of the import are; both count from the next instruction.
const PUMPING_AT: usize = 9;
const IMPORT_AT: usize = 43;

static ENABLED: AtomicBool = AtomicBool::new(true);
/// The engine's "messages are being fetched outside the main loop".
static PUMPING: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
/// PeekMessageW
static PEEK: AtomicUsize = AtomicUsize::new(0);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);
static ASKED: AtomicU64 = AtomicU64::new(0);
static LOOKED: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn pump() {
    ASKED.fetch_add(1, Ordering::Relaxed);
    if ENABLED.load(Ordering::Relaxed) {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|l| l.elapsed() < EVERY) {
            return;
        }
        *last = Some(Instant::now());
    }
    LOOKED.fetch_add(1, Ordering::Relaxed);
    type PeekMessage = unsafe extern "system" fn(*mut [u64; 6], usize, u32, u32, u32) -> i32;
    let pumping = PUMPING.load(Ordering::Relaxed);
    let mut message = [0; 6];
    // SAFETY: what the function this replaces does; `pumping` and the import were read from its code.
    unsafe {
        let peek: PeekMessage = std::mem::transmute(PEEK.load(Ordering::Relaxed));
        let before = pumping.replace(1);
        peek(&mut message, 0, 0, 0, SENT_ONLY);
        pumping.write(before);
    }
}

pub fn install() -> Result<(), String> {
    let at = ue::find_code(PUMP).ok_or("the function that looks for messages isn't in the exe")?;
    // SAFETY: the operands of the instructions just found.
    unsafe {
        let operand = |o: usize| (at + o + 4).wrapping_add_signed(((at + o) as *const i32).read_unaligned() as isize);
        let user = GetModuleHandleA(s!("user32.dll")).map_err(|e| e.to_string())?;
        let peek = *(operand(IMPORT_AT) as *const usize);
        if Some(peek) != GetProcAddress(user, s!("PeekMessageW")).map(|f| f as usize) {
            return Err("the function doesn't call PeekMessageW".into());
        }
        PEEK.store(peek, Ordering::Relaxed);
        PUMPING.store(operand(PUMPING_AT) as *mut u8, Ordering::Relaxed);
    }
    if !ue::redirect(at, pump as *const () as usize) {
        return Err("couldn't write to the exe's code".into());
    }
    log!("message polling: at most once a millisecond");
    Ok(())
}

/// Only `[Bench] Compare` switches it while the game runs.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// For the log: how often the engine asked and how often the window was looked at.
pub fn counts() -> (u64, u64) {
    (ASKED.load(Ordering::Relaxed), LOOKED.load(Ordering::Relaxed))
}
