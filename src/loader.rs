//! `[Fixes] LoadingWait`: lets the loading thread sleep while it waits for the disk.
//!
//! The engine loads the world on a thread of its own. When all that is left to do there needs data that is still
//! being read, the thread doesn't wait for it: it returns at once, "out of time", and is called again at once. Until
//! the data arrives it goes round like that as fast as it can, two thirds of a processor core for nothing, which
//! four cores don't have to spare while an area loads. The engine has a function that waits for the data, and here
//! it's used. It returns as soon as something arrives.
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::{log, ue};

/// The longest wait. After it the thread looks for other work: new requests, or a game thread that wants it to stop.
const LONGEST_SECONDS: f32 = 0.002;
/// EAsyncPackageState::TimeOut
const OUT_OF_TIME: i32 = 0;

/// FAsyncLoadingThread::Run where it calls TickAsyncThread(true, false, 0.033, did_something, nullptr).
#[rustfmt::skip]
const RUN: &[Option<u8>] = &[
    Some(0x48), Some(0x8D), Some(0x44), Some(0x24), Some(0x60),                  // lea rax, [rsp + 0x60]
    Some(0x48), Some(0x89), Some(0x74), Some(0x24), Some(0x28),                  // mov [rsp + 0x28], rsi
    Some(0x0F), Some(0x28), Some(0xDF),                                          // movaps xmm3, xmm7
    Some(0x48), Some(0x89), Some(0x44), Some(0x24), Some(0x20),                  // mov [rsp + 0x20], rax
    Some(0x45), Some(0x33), Some(0xC0),                                          // xor r8d, r8d
    Some(0x40), Some(0x88), Some(0x74), Some(0x24), Some(0x60),                  // mov [rsp + 0x60], sil
    Some(0xB2), Some(0x01),                                                      // mov dl, 1
    Some(0x48), Some(0x8B), Some(0xCB),                                          // mov rcx, rbx
    Some(0xE8), None, None, None, None,                                          // call TickAsyncThread
    Some(0xEB), None,                                                            // jmp next
];
const TICK_AT: usize = 31;

/// FAsyncLoadingThread::ProcessAsyncLoading where it waits for data itself: only the game thread gets there.
#[rustfmt::skip]
const WAIT: &[Option<u8>] = &[
    Some(0x49), Some(0x8B), Some(0x8E), None, None, None, None,                  // mov rcx, [r14 + the reader]
    Some(0x41), Some(0x0F), Some(0x28), Some(0xCC),                              // movaps xmm1, xmm12        10 seconds
    Some(0xE8), None, None, None, None,                                          // call WaitForIO
    Some(0x84), Some(0xC0),                                                      // test al, al
    Some(0x75), Some(0x0C),                                                      // jne go_on
    Some(0x48), Some(0x8D), Some(0x0D), None, None, None, None,                  // lea rcx, ["Waited for 10 seconds on IO...."]
];
const READER_AT: usize = 3;
const WAIT_FOR_IO_AT: usize = 11;

/// FAsyncLoadingThread::TickAsyncThread: the thread object, whether there is a time limit and whether to use all of it,
/// the limit in seconds, where to say whether anything was done, and nothing.
type Tick = unsafe extern "system" fn(usize, bool, bool, f32, *mut bool, usize) -> i32;
/// FPrecacheCallbackHandler::WaitForIO
type WaitForIo = unsafe extern "system" fn(usize, f32) -> bool;

static ENABLED: AtomicBool = AtomicBool::new(true);
static TICK: AtomicUsize = AtomicUsize::new(0);
static WAIT_FOR_IO: AtomicUsize = AtomicUsize::new(0);
/// Where in the thread object the pointer to its reader is.
static READER: AtomicUsize = AtomicUsize::new(0);
static ROUNDS: AtomicU64 = AtomicU64::new(0);
static WAITS: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn tick(thread: usize, limited: bool, use_all: bool, seconds: f32, did_something: *mut bool, tree: usize) -> i32 {
    // SAFETY: the engine's own call with its own arguments; the reader belongs to the same thread and is what the
    // engine passes to the same function.
    unsafe {
        let result = std::mem::transmute::<usize, Tick>(TICK.load(Ordering::Relaxed))(thread, limited, use_all, seconds, did_something, tree);
        ROUNDS.fetch_add(1, Ordering::Relaxed);
        if result == OUT_OF_TIME && !*did_something && ENABLED.load(Ordering::Relaxed) {
            let reader = *((thread + READER.load(Ordering::Relaxed)) as *const usize);
            if reader != 0 {
                WAITS.fetch_add(1, Ordering::Relaxed);
                std::mem::transmute::<usize, WaitForIo>(WAIT_FOR_IO.load(Ordering::Relaxed))(reader, LONGEST_SECONDS);
            }
        }
        result
    }
}

pub fn install() -> Result<(), String> {
    let run = ue::find_code(RUN).ok_or("the loop of the loading thread isn't in the exe")?;
    let wait = ue::find_code(WAIT).ok_or("the function that waits for data isn't in the exe")?;
    // SAFETY: the displacement in the instruction just found.
    READER.store(unsafe { ((wait + READER_AT) as *const u32).read_unaligned() } as usize, Ordering::Relaxed);
    WAIT_FOR_IO.store(ue::operand(wait + WAIT_FOR_IO_AT + 1), Ordering::Relaxed);
    TICK.store(ue::operand(run + TICK_AT + 1), Ordering::Relaxed);
    if !ue::redirect_call(run + TICK_AT, tick as *const () as usize) {
        return Err("couldn't write to the exe's code".into());
    }
    log!("loading thread: sleeps while it waits for data");
    Ok(())
}

/// Only `[Bench] Compare` switches it while the game runs.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// For the log: how often the thread went round, and how often it waited.
pub fn counts() -> (u64, u64) {
    (ROUNDS.load(Ordering::Relaxed), WAITS.load(Ordering::Relaxed))
}
