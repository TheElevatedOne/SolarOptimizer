//! `[Fixes] MemoryRelease`: keeps the engine's memory allocator from blocking the game while an area loads.
//!
//! The allocator holds on to 64 free blocks (64 MB). When it frees another one it gives the oldest back to the
//! system, and it does that inside its one lock, like asking the system for a new block. While an area of the world
//! loads that happens over ten thousand times a second, the lock is taken 40% of the time, and every thread that
//! needs memory waits for it: about 2 ms of each frame on the render thread.
//!
//! Here a freed block goes on a list, which takes no time. A later request for about that size gets it, more than
//! half of them do; what nobody wants for a second is given back to the system by a thread of its own, outside the lock.
use std::{
    collections::VecDeque,
    ffi::c_void,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::System::{
        LibraryLoader::{GetModuleHandleA, GetProcAddress},
        Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree},
    },
    core::{PCSTR, s},
};

use crate::{log, ue};

/// How long a free block waits for a request, and how many bytes may wait at a time.
const KEEP: Duration = Duration::from_secs(1);
const KEEP_BYTES: usize = 64 << 20;
/// A block bigger than this goes first, instead of pushing out all the small ones.
const KEEP_BLOCK: usize = KEEP_BYTES / 4;

struct Block {
    address: usize,
    size: usize,
    freed: Instant,
}

/// The free blocks, the ones to give back first in front.
struct Waiting {
    blocks: VecDeque<Block>,
    bytes: usize,
}

static ENABLED: AtomicBool = AtomicBool::new(true);
static WAITING: Mutex<Waiting> = Mutex::new(Waiting { blocks: VecDeque::new(), bytes: 0 });

fn waiting() -> MutexGuard<'static, Waiting> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

fn release(address: usize) {
    // SAFETY: a whole block from VirtualAlloc that the allocator has freed.
    let _ = unsafe { VirtualFree(address as *mut c_void, 0, MEM_RELEASE) };
}

/// FPlatformMemory::BinnedFreeToOS.
unsafe extern "system" fn free_to_system(address: *mut c_void, size: usize) {
    if !ENABLED.load(Ordering::Relaxed) {
        return release(address as usize);
    }
    let mut waiting = waiting();
    waiting.bytes += size;
    let block = Block { address: address as usize, size, freed: Instant::now() };
    if size > KEEP_BLOCK {
        waiting.blocks.push_front(block);
    } else {
        waiting.blocks.push_back(block);
    }
}

/// FPlatformMemory::BinnedAllocFromOS. The allocator does not expect zeroed memory: it reuses its own free blocks too.
unsafe extern "system" fn allocate_from_system(size: usize) -> *mut c_void {
    if size <= KEEP_BLOCK {
        // Up to an eighth bigger is fine. The newest, because the processor may still have it in its cache.
        let fits = size..=size + size / 8;
        let mut waiting = waiting();
        let found = waiting.blocks.iter().rposition(|b| fits.contains(&b.size)).and_then(|i| waiting.blocks.remove(i));
        if let Some(block) = found {
            waiting.bytes -= block.size;
            return block.address as *mut c_void;
        }
    }
    // SAFETY: asks for new memory.
    let allocate = || unsafe { VirtualAlloc(None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    let address = allocate();
    if !address.is_null() {
        return address;
    }
    // Out of memory: what is waiting may be enough.
    release_old(Duration::ZERO, 0);
    allocate()
}

/// Gives blocks back that have waited for `keep`, and the oldest until no more than `bytes` wait.
fn release_old(keep: Duration, bytes: usize) {
    loop {
        // Outside the lock, a few at a time.
        let mut batch = [0; 32];
        let mut waiting = waiting();
        for slot in &mut batch {
            let over = waiting.bytes > bytes;
            let Some(oldest) = waiting.blocks.pop_front_if(|b| over || b.size > KEEP_BLOCK || b.freed.elapsed() >= keep) else { break };
            waiting.bytes -= oldest.size;
            *slot = oldest.address;
        }
        drop(waiting);
        batch.iter().filter(|a| **a != 0).for_each(|a| release(*a));
        if batch[batch.len() - 1] == 0 {
            return;
        }
    }
}

/// Finds the function whose code ends with a jump to `import` and begins with `code`, and leads it to `hook`.
fn redirect(code: &[u8], import: PCSTR, hook: usize) -> Result<(), String> {
    // jmp qword ptr [rip + ...]
    let pattern: Vec<_> = code.iter().chain(&[0x48, 0xFF, 0x25]).map(|b| Some(*b)).collect();
    let at = ue::find_code(&pattern).ok_or("a function of the allocator isn't in the exe")?;
    let end = at + pattern.len();
    // SAFETY: the jump just found and the entry of the import table it goes through.
    let (target, expected) = unsafe {
        let slot = (end + 4).wrapping_add_signed((end as *const i32).read_unaligned() as isize);
        let kernel = GetModuleHandleA(s!("kernel32.dll")).map_err(|e| e.to_string())?;
        (*(slot as *const usize), GetProcAddress(kernel, import).map(|f| f as usize))
    };
    if Some(target) != expected {
        return Err("a function of the allocator doesn't call what it should".into());
    }
    if !ue::redirect(at, hook) {
        return Err("couldn't write to the exe's code".into());
    }
    Ok(())
}

/// Before the game has started: every block has to come from here, and nothing may run the code while it changes.
pub fn install() -> Result<(), String> {
    // mov rdx, rcx; mov r9d, PAGE_READWRITE; xor ecx, ecx; mov r8d, MEM_COMMIT | MEM_RESERVE
    let allocate = [0x48, 0x8B, 0xD1, 0x41, 0xB9, 4, 0, 0, 0, 0x33, 0xC9, 0x41, 0xB8, 0, 0x30, 0, 0];
    // xor edx, edx; mov r8d, MEM_RELEASE
    let free = [0x33, 0xD2, 0x41, 0xB8, 0, 0x80, 0, 0];
    redirect(&allocate, s!("VirtualAlloc"), allocate_from_system as *const () as usize)?;
    redirect(&free, s!("VirtualFree"), free_to_system as *const () as usize)?;
    std::thread::Builder::new()
        .name("SolarOptimizer memory".into())
        .spawn(|| {
            loop {
                std::thread::sleep(Duration::from_millis(10));
                release_old(KEEP, KEEP_BYTES);
            }
        })
        .map_err(|e| e.to_string())?;
    log!("memory release: on a thread of its own");
    Ok(())
}

/// Only `[Bench] Compare` switches it while the game runs.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}
