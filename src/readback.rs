//! `[Fixes] SDFReadback`: stops the render thread from waiting for the graphics card every frame.
//!
//! The game asks its cloud renderer questions ("how deep is the cloud here?") through `SDFQueryComponent`. The
//! questions go to the graphics card in one of three buffers, a different one each frame, and the answers are
//! read back three frames later, so that the card has long finished them. On Direct3D 11 that plan doesn't
//! work: the engine's `RHILockStructuredBuffer` reads a buffer by copying it into a new staging buffer *at the
//! moment of the read* and mapping that. The copy is queued behind everything the card still has to draw, so
//! the render thread sleeps until the card has finished the whole previous frame. Processor and graphics card
//! take turns, and a frame costs the sum of their times.
//!
//! The fix does what the game meant to do. After a query buffer has been written, its copy into a staging
//! buffer is issued a frame later, when the next query buffer is written. A frame after that the copy is
//! done, and the answers are taken out of it into memory without waiting (if the card isn't done, nothing
//! is taken). When the game reads the buffer in the third frame it gets that memory. The bytes are the same
//! ones the engine would have returned: the game writes a buffer once, reads it once and then destroys it.
//!
//! Two layers are hooked. `RHILockStructuredBuffer` is the Direct3D code; the engine only calls it when
//! everything queued for Direct3D has been run, so this is where the copies are issued and taken. The
//! engine's wrapper around it, `LockStructuredBuffer_RenderThread`, is what forces that queue to be run
//! first: with a separate RHI thread it makes the render thread wait for that thread. A read that is
//! answered from memory returns from the wrapper's hook and waits for nothing. If the memory isn't ready,
//! the read goes the engine's way and gets the copy mapped; it then waits for the card at most for work
//! issued two frames ago.
//!
//! Found without fixed addresses: the lock function is the only code that uses its own assertion text, its
//! vtable slot is the one that points at it, and the unlock slot is checked against the engine's wrapper that
//! calls it.

use std::{
    ffi::c_void,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use crate::{log, ue};

const LOCK_ASSERT: &str = "Direct3DDeviceIMContext->Map(StagingStructuredBuffer,0,D3D11_MAP_READ,0,&MappedSubresource)";
const LOCK_WRAPPER: &str = "LockStructuredBuffer_RenderThread";
const UNLOCK_WRAPPER: &str = "UnlockStructuredBuffer_BottomOfPipe";
/// The unlock function is this many vtable slots after the lock function.
const UNLOCK_AFTER_LOCK: usize = 3;
/// `FD3D11StructuredBuffer::Resource`.
const BUFFER_RESOURCE: usize = 0x40;
/// One query and its answer.
const QUERY_STRIDE: u32 = 0x60;
const READ_ONLY: u32 = 0;
const WRITE_ONLY: u32 = 1;
const MAX_ENTRIES: usize = 8;

const USAGE_STAGING: u32 = 3;
const CPU_ACCESS_READ: u32 = 0x20000;
const MAP_READ: u32 = 1;
const MAP_DO_NOT_WAIT: u32 = 0x10_0000;
/// How often a copy that the card hasn't finished is asked for again.
const MAX_TRIES: u8 = 6;

type Lock = unsafe extern "system" fn(*mut c_void, *mut c_void, usize, u32, u32, u32) -> *mut u8;
type Unlock = unsafe extern "system" fn(*mut c_void, *mut c_void, usize);

/// Off only while `[Bench] Compare` measures the game without the fix.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Release);
}

static ORIGINAL_LOCK: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_UNLOCK: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_LOCK_WRAPPER: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_UNLOCK_WRAPPER: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
#[derive(Default)]
struct BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
    structure_byte_stride: u32,
}

#[repr(C)]
struct Mapped {
    data: *mut u8,
    row_pitch: u32,
    depth_pitch: u32,
}

/// A method of a COM object, by its slot in the interface.
///
/// # Safety
/// `object` must be a live COM object whose interface has the method `F` at `slot`.
unsafe fn method<F: Copy>(object: usize, slot: usize) -> F {
    unsafe { std::mem::transmute_copy(&*(*(object as *const *const usize)).add(slot)) }
}

unsafe fn release(object: usize) {
    if object != 0 {
        unsafe { method::<unsafe extern "system" fn(usize) -> u32>(object, 2)(object) };
    }
}

#[derive(PartialEq)]
enum Stage {
    /// The game wrote questions into it; the card answers them in the same frame.
    Written,
    /// The staging buffer holds the answers, or will before anybody maps it.
    Copied,
}

/// A query buffer between its write and its read. The game makes a new buffer for every round of questions and
/// destroys it once it has read the answers.
struct Entry {
    buffer: usize,
    /// The Direct3D buffer, with a reference held so that its address can't be reused while it is tracked.
    resource: usize,
    staging: usize,
    size: u32,
    stage: Stage,
    mapped: bool,
    /// The round of questions in which the copy was issued.
    copied_round: u64,
    tries: u8,
    /// The answers, taken out of the staging buffer.
    snapshot: Option<Vec<u8>>,
    /// The game is reading `snapshot` right now.
    serving: bool,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    /// Staging buffers not in use, with their sizes.
    pool: Vec<(u32, usize)>,
    /// The sizes of the buffers the game has read back: what a query buffer looks like.
    read_sizes: Vec<u32>,
    /// Memory of answers that have been read, for the next ones.
    spare: Vec<Vec<u8>>,
    /// Counts the rounds of questions.
    round: u64,
    context: usize,
    direct: u64,
    fast: u64,
    waited: u64,
    verify: bool,
    mismatches: u64,
    snapshot_mismatches: u64,
    /// Every kind of lock the engine asked for: mode, size, how often.
    kinds: Vec<(u32, u32, u64)>,
}

// The pointers are COM objects of the renderer, used only from the thread that renders.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// # Safety
/// `resource` must be a live `ID3D11Buffer`.
unsafe fn describe(resource: usize) -> BufferDesc {
    let mut desc = BufferDesc::default();
    unsafe { method::<unsafe extern "system" fn(usize, *mut BufferDesc)>(resource, 10)(resource, &mut desc) };
    desc
}

impl State {
    /// # Safety
    /// `resource` must be a live `ID3D11Buffer`.
    unsafe fn context(&mut self, resource: usize) -> usize {
        if self.context == 0 {
            unsafe {
                let mut device = 0usize;
                method::<unsafe extern "system" fn(usize, *mut usize)>(resource, 3)(resource, &mut device);
                if device != 0 {
                    method::<unsafe extern "system" fn(usize, *mut usize)>(device, 40)(device, &mut self.context);
                    release(device);
                }
            }
        }
        self.context
    }

    /// # Safety
    /// `resource` must be a live `ID3D11Buffer`.
    unsafe fn staging(&mut self, resource: usize, size: u32) -> usize {
        if let Some(i) = self.pool.iter().position(|p| p.0 == size) {
            return self.pool.swap_remove(i).1;
        }
        let desc = BufferDesc { byte_width: size, usage: USAGE_STAGING, cpu_access_flags: CPU_ACCESS_READ, ..Default::default() };
        let (mut device, mut staging) = (0usize, 0usize);
        unsafe {
            method::<unsafe extern "system" fn(usize, *mut usize)>(resource, 3)(resource, &mut device);
            if device != 0 {
                type CreateBuffer = unsafe extern "system" fn(usize, *const BufferDesc, *const c_void, *mut usize) -> i32;
                if method::<CreateBuffer>(device, 3)(device, &desc, std::ptr::null(), &mut staging) < 0 {
                    staging = 0;
                }
                release(device);
            }
        }
        staging
    }

    /// Copies every written buffer but `except` into a staging buffer. Called when another query buffer is
    /// touched, which the game does in a later frame than the one it wrote this buffer in.
    ///
    /// # Safety
    /// Render thread, with the engine's own commands flushed (the engine does that before it locks a buffer).
    unsafe fn copy_written(&mut self, except: usize) {
        for i in 0..self.entries.len() {
            if self.entries[i].buffer == except || self.entries[i].stage != Stage::Written {
                continue;
            }
            let (resource, size) = (self.entries[i].resource, self.entries[i].size);
            let (context, staging) = unsafe { (self.context(resource), self.staging(resource, size)) };
            if context == 0 || staging == 0 {
                continue;
            }
            // SAFETY: both are live buffers of the same size.
            unsafe { method::<unsafe extern "system" fn(usize, usize, usize)>(context, 47)(context, staging, resource) };
            self.entries[i].staging = staging;
            self.entries[i].stage = Stage::Copied;
            self.entries[i].copied_round = self.round;
        }
    }

    /// Takes the answers out of the copies the card has finished. Only copies from an earlier round are
    /// asked for: the card has had a frame for those.
    ///
    /// # Safety
    /// As `copy_written`.
    unsafe fn take_snapshots(&mut self) {
        for i in 0..self.entries.len() {
            let entry = &self.entries[i];
            if entry.copied_round < self.round && entry.tries < MAX_TRIES {
                // SAFETY: as this function.
                unsafe { self.take_snapshot(i, MAP_DO_NOT_WAIT) };
            }
        }
    }

    /// Takes the answers out of one entry's copy, if it has one. Without `MAP_DO_NOT_WAIT` in `flags` this
    /// waits for the card to finish the copy.
    ///
    /// # Safety
    /// Nothing else may use the Direct3D context at the same time, unless the context locks itself.
    unsafe fn take_snapshot(&mut self, i: usize, flags: u32) {
        let entry = &self.entries[i];
        if entry.stage != Stage::Copied || entry.snapshot.is_some() || entry.mapped || self.context == 0 {
            return;
        }
        let (context, staging, size) = (self.context, entry.staging, entry.size as usize);
        let mut mapped = Mapped { data: std::ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
        type Map = unsafe extern "system" fn(usize, usize, u32, u32, u32, *mut Mapped) -> i32;
        // SAFETY: this mod's staging buffer.
        let result = unsafe { method::<Map>(context, 14)(context, staging, 0, MAP_READ, flags, &mut mapped) };
        if result < 0 || mapped.data.is_null() {
            self.entries[i].tries += 1;
            return;
        }
        let mut memory = self.spare.pop().unwrap_or_default();
        memory.clear();
        // SAFETY: the mapped staging buffer is `size` bytes.
        unsafe {
            memory.extend_from_slice(std::slice::from_raw_parts(mapped.data, size));
            method::<unsafe extern "system" fn(usize, usize, u32)>(context, 15)(context, staging, 0);
        }
        self.entries[i].snapshot = Some(memory);
    }

    /// Stops tracking a buffer: its staging buffer goes back to the pool.
    fn forget(&mut self, index: usize) {
        let entry = self.entries.swap_remove(index);
        if entry.staging != 0 {
            self.pool.push((entry.size, entry.staging));
        }
        if let Some(memory) = entry.snapshot {
            self.spare.push(memory);
        }
        // SAFETY: the reference taken in `lock`.
        unsafe { release(entry.resource) };
    }
}

unsafe extern "system" fn lock(this: *mut c_void, list: *mut c_void, buffer: usize, offset: u32, size: u32, mode: u32) -> *mut u8 {
    // SAFETY: the original function of this slot.
    let original: Lock = unsafe { std::mem::transmute(ORIGINAL_LOCK.load(Ordering::Acquire)) };
    let call = || unsafe { original(this, list, buffer, offset, size, mode) };
    if buffer == 0 || (mode != READ_ONLY && mode != WRITE_ONLY) {
        return call();
    }
    // SAFETY: a structured buffer of this renderer keeps its Direct3D buffer at +0x40 (checked in `install`).
    let resource = unsafe { *((buffer + BUFFER_RESOURCE) as *const usize) };
    if resource == 0 {
        return call();
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else { return call() };
    let found = state.entries.iter().position(|e| e.buffer == buffer);
    if !ENABLED.load(Ordering::Acquire) {
        if let Some(i) = found {
            state.forget(i);
        }
        drop(guard);
        return call();
    }
    // SAFETY: render thread, commands flushed by the engine's wrapper.
    unsafe { state.take_snapshots() };
    if mode == WRITE_ONLY {
        // SAFETY: a live Direct3D buffer.
        let desc = unsafe { describe(resource) };
        if desc.structure_byte_stride == QUERY_STRIDE && state.read_sizes.contains(&desc.byte_width) {
            // New questions. Whatever was written before this is at least a frame old: copy it now, and
            // take what was copied a frame ago.
            state.round += 1;
            // SAFETY: render thread, commands flushed by the engine's wrapper.
            unsafe {
                state.copy_written(buffer);
                state.take_snapshots();
            }
            if let Some(i) = found {
                state.forget(i);
            }
            while state.entries.len() >= MAX_ENTRIES {
                state.forget(0);
            }
            // SAFETY: AddRef on a live COM object.
            unsafe { method::<unsafe extern "system" fn(usize) -> u32>(resource, 1)(resource) };
            state.entries.push(Entry {
                buffer,
                resource,
                staging: 0,
                size: desc.byte_width,
                stage: Stage::Written,
                mapped: false,
                copied_round: 0,
                tries: 0,
                snapshot: None,
                serving: false,
            });
        }
        drop(guard);
        return call();
    }
    // SAFETY: as above.
    unsafe { state.copy_written(buffer) };
    let Some(i) = found.filter(|&i| state.entries[i].resource == resource) else {
        // SAFETY: a live Direct3D buffer.
        if unsafe { describe(resource) }.structure_byte_stride == QUERY_STRIDE && !state.read_sizes.contains(&size) {
            state.read_sizes.push(size);
        }
        state.waited += 1;
        drop(guard);
        return call();
    };
    let (context, verify) = (state.context, state.verify);
    let entry = &state.entries[i];
    if entry.stage == Stage::Copied && entry.size == size && offset < size && context != 0 {
        let staging = entry.staging;
        let mut mapped = Mapped { data: std::ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
        type Map = unsafe extern "system" fn(usize, usize, u32, u32, u32, *mut Mapped) -> i32;
        // SAFETY: this mod's staging buffer; the copy into it was issued a frame or more ago.
        let result = unsafe { method::<Map>(context, 14)(context, staging, 0, MAP_READ, 0, &mut mapped) };
        if result >= 0 && !mapped.data.is_null() {
            state.fast += 1;
            if !verify {
                state.entries[i].mapped = true;
                if state.fast == 1 {
                    log!("SDF readback: answers are read without waiting for the graphics card");
                }
                // SAFETY: inside the mapped staging buffer.
                return unsafe { mapped.data.add(offset as usize) };
            }
            // Test mode: also read the engine's way and compare.
            state.forget(i);
            drop(guard);
            let theirs = call();
            // SAFETY: both are `size - offset` readable bytes.
            let same = unsafe {
                let length = (size - offset) as usize;
                std::slice::from_raw_parts(mapped.data.add(offset as usize), length) == std::slice::from_raw_parts(theirs, length)
            };
            unsafe { method::<unsafe extern "system" fn(usize, usize, u32)>(context, 15)(context, staging, 0) };
            let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(state) = guard.as_mut() {
                if !same {
                    state.mismatches += 1;
                }
                if state.fast % 600 == 0 || (!same && state.mismatches <= 5) {
                    log!("SDF readback check: {} reads compared, {} differ", state.fast, state.mismatches);
                }
            }
            return theirs;
        }
    }
    state.forget(i);
    state.waited += 1;
    drop(guard);
    call()
}

unsafe extern "system" fn unlock(this: *mut c_void, list: *mut c_void, buffer: usize) {
    {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut() {
            if let Some(i) = state.entries.iter().position(|e| e.buffer == buffer && e.mapped) {
                let (context, staging) = (state.context, state.entries[i].staging);
                // SAFETY: mapped by `lock` on this thread.
                unsafe { method::<unsafe extern "system" fn(usize, usize, u32)>(context, 15)(context, staging, 0) };
                // The game destroys the buffer after reading it.
                state.forget(i);
                return;
            }
        }
    }
    // SAFETY: the original function of this slot.
    unsafe { std::mem::transmute::<usize, Unlock>(ORIGINAL_UNLOCK.load(Ordering::Acquire))(this, list, buffer) }
}

/// The engine's `LockStructuredBuffer_RenderThread`. Answers that are in memory are returned from here, before
/// the engine makes the render thread wait for everything queued.
unsafe extern "system" fn lock_wrapper(this: *mut c_void, list: *mut c_void, buffer: usize, offset: u32, size: u32, mode: u32) -> *mut u8 {
    // SAFETY: the original function of this slot.
    let original: Lock = unsafe { std::mem::transmute(ORIGINAL_LOCK_WRAPPER.load(Ordering::Acquire)) };
    let call = || unsafe { original(this, list, buffer, offset, size, mode) };
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else { return call() };
    match state.kinds.iter().position(|k| k.0 == mode && k.1 == size) {
        Some(i) => state.kinds[i].2 += 1,
        None if state.kinds.len() < 24 => state.kinds.push((mode, size, 1)),
        None => {}
    }
    if buffer == 0 || mode != READ_ONLY || !ENABLED.load(Ordering::Acquire) {
        drop(guard);
        return call();
    }
    // SAFETY: a structured buffer of this renderer keeps its Direct3D buffer at +0x40.
    let resource = unsafe { *((buffer + BUFFER_RESOURCE) as *const usize) };
    let Some(i) = state.entries.iter().position(|e| e.buffer == buffer && e.resource == resource && e.size == size) else {
        drop(guard);
        return call();
    };
    if offset < size && state.entries[i].snapshot.is_none() && !state.verify && crate::rhithread::direct() {
        // With an RHI thread, going the engine's way means waiting for that thread. Direct3D is locked
        // against it, and the staging buffer is this mod's own: take the answers here.
        // SAFETY: the context takes its lock for every call; the copy was issued two frames ago.
        unsafe { state.take_snapshot(i, 0) };
    }
    if offset >= size || state.entries[i].snapshot.is_none() {
        drop(guard);
        return call();
    }
    if !state.verify {
        state.direct += 1;
        if state.direct == 1 {
            log!("SDF readback: answers are read from memory, nothing waits");
        }
        let entry = &mut state.entries[i];
        entry.serving = true;
        // SAFETY: inside the snapshot, which lives until the unlock.
        return unsafe { entry.snapshot.as_mut().unwrap().as_mut_ptr().add(offset as usize) };
    }
    // Test mode: the engine reads as well, and both are compared.
    let memory = state.entries[i].snapshot.take().unwrap();
    drop(guard);
    let theirs = call();
    // SAFETY: the engine's lock returned `size - offset` readable bytes.
    let same = unsafe { std::slice::from_raw_parts(theirs, (size - offset) as usize) } == &memory[offset as usize..];
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = guard.as_mut() {
        state.direct += 1;
        if !same {
            state.snapshot_mismatches += 1;
        }
        if state.direct % 600 == 0 || (!same && state.snapshot_mismatches <= 5) {
            log!("SDF readback check: {} reads from memory compared, {} differ", state.direct, state.snapshot_mismatches);
        }
        state.spare.push(memory);
    }
    theirs
}

unsafe extern "system" fn unlock_wrapper(this: *mut c_void, list: *mut c_void, buffer: usize) {
    {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut() {
            if let Some(i) = state.entries.iter().position(|e| e.buffer == buffer && e.serving) {
                // The game destroys the buffer after reading it.
                state.forget(i);
                return;
            }
        }
    }
    // SAFETY: the original function of this slot.
    unsafe { std::mem::transmute::<usize, Unlock>(ORIGINAL_UNLOCK_WRAPPER.load(Ordering::Acquire))(this, list, buffer) }
}

/// The displacements of the `call [reg + x]` instructions in the first kilobyte of a function.
fn virtual_calls(function: usize) -> Vec<usize> {
    // SAFETY: a function of the exe; a kilobyte past any function start is still inside the code section.
    let code = unsafe { std::slice::from_raw_parts(function as *const u8, 0x400) };
    code.windows(6)
        .filter(|w| w[0] == 0xFF && w[1] & 0xF8 == 0x90 && w[1] & 7 != 4)
        .map(|w| u32::from_le_bytes([w[2], w[3], w[4], w[5]]) as usize)
        .collect()
}

/// The functions that use a text constant of the exe.
fn functions_using(text: &str) -> Result<Vec<usize>, String> {
    let string = ue::find_ascii_string(text).ok_or_else(|| format!("the text \"{text}\" isn't in the exe"))?;
    let mut functions: Vec<usize> = ue::lea_references(string).into_iter().filter_map(ue::function_start).collect();
    functions.sort_unstable();
    functions.dedup();
    if functions.is_empty() {
        return Err(format!("nothing uses the text \"{text}\""));
    }
    Ok(functions)
}

/// Replaces the renderer's two functions in its vtable. `verify` is the test mode that compares every read
/// with the engine's own.
/// The Direct3D 11 renderer's table of functions, as far as this mod knows it.
pub struct RhiVtable {
    pub base: usize,
    lock_slot: usize,
    lock_function: usize,
    lock_offset: usize,
}

/// Finds the renderer's vtable through its lock function; the result is kept.
pub fn rhi_vtable() -> Result<&'static RhiVtable, String> {
    static VTABLE: OnceLock<Result<RhiVtable, String>> = OnceLock::new();
    VTABLE.get_or_init(find_vtable).as_ref().map_err(String::clone)
}

fn find_vtable() -> Result<RhiVtable, String> {
    let lock_function = match functions_using(LOCK_ASSERT)?.as_slice() {
        [function] => *function,
        other => return Err(format!("{} functions use the lock's assertion text, expected one", other.len())),
    };
    // SAFETY: the first bytes of a function of the exe.
    let start = unsafe { std::slice::from_raw_parts(lock_function as *const u8, 0x60) };
    if !start.windows(4).any(|w| w[0] & 0xF8 == 0x48 && w[1] == 0x8B && w[2] & 0xC0 == 0x40 && w[2] & 7 != 4 && w[3] == BUFFER_RESOURCE as u8) {
        return Err(format!("the lock function doesn't read the buffer at +{BUFFER_RESOURCE:#x}"));
    }
    let (data_start, data) = ue::section_bytes(b".rdata").ok_or("no .rdata section")?;
    let slots: Vec<usize> = (0..data.len() - 8)
        .step_by(8)
        .filter(|&i| usize::from_le_bytes(data[i..i + 8].try_into().unwrap()) == lock_function)
        .map(|i| data_start + i)
        .collect();
    let [lock_slot] = slots.as_slice() else {
        return Err(format!("the lock function is in {} vtables, expected one", slots.len()));
    };
    // The engine's wrappers say which slots they call; the unlock slot must be the one this file expects.
    let calls_of = |text: &str| -> Result<Vec<usize>, String> {
        Ok(functions_using(text)?.into_iter().flat_map(virtual_calls).collect())
    };
    let unlock_calls = calls_of(UNLOCK_WRAPPER)?;
    let lock_offset = calls_of(LOCK_WRAPPER)?
        .into_iter()
        .find(|offset| unlock_calls.contains(&(offset + UNLOCK_AFTER_LOCK * 8)))
        .ok_or("the engine's lock and unlock wrappers don't call the expected vtable slots")?;
    Ok(RhiVtable { base: lock_slot - lock_offset, lock_slot: *lock_slot, lock_function, lock_offset })
}

/// Replaces the renderer's lock and unlock functions. `verify` is the test mode.
pub fn install(verify: bool) -> Result<(), String> {
    let &RhiVtable { base, lock_slot, lock_function, lock_offset } = rhi_vtable()?;
    let unlock_slot = lock_slot + UNLOCK_AFTER_LOCK * 8;
    // SAFETY: a slot of the same vtable.
    let unlock_function = unsafe { *(unlock_slot as *const usize) };
    if ue::function_start(unlock_function) != Some(unlock_function) {
        return Err("the unlock slot doesn't hold a function".into());
    }
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State { verify, ..Default::default() });
    ORIGINAL_LOCK.store(lock_function, Ordering::Release);
    ORIGINAL_UNLOCK.store(unlock_function, Ordering::Release);
    ue::write_pointer(unlock_slot as *mut usize, unlock as *const () as usize).ok_or("couldn't write the vtable")?;
    ue::write_pointer(lock_slot as *mut usize, lock as *const () as usize).ok_or("couldn't write the vtable")?;
    log!(
        "SDF readback: hooked (lock exe+{:#x}, vtable slot +{lock_offset:#x}){}",
        lock_function - ue::image_base(),
        if verify { ", test mode: every read is compared with the engine's" } else { "" }
    );
    if let Err(e) = install_wrappers(base, lock_offset) {
        log!("SDF readback: reads still make the render thread run its queue first: {e}");
    }
    Ok(())
}

/// Hooks the engine's wrappers of the two functions, which are earlier slots of the same vtable.
fn install_wrappers(vtable: usize, lock_offset: usize) -> Result<(), String> {
    let slot_of = |text: &str| -> Result<usize, String> {
        let functions = functions_using(text)?;
        // SAFETY: the vtable up to the lock slot.
        let slots: Vec<usize> =
            (0..lock_offset / 8).map(|i| vtable + i * 8).filter(|&slot| functions.contains(&unsafe { *(slot as *const usize) })).collect();
        match slots.as_slice() {
            [slot] => Ok(*slot),
            other => Err(format!("{} vtable slots hold a function that uses \"{text}\", expected one", other.len())),
        }
    };
    let lock_slot = slot_of(LOCK_WRAPPER)?;
    let unlock_slot = lock_slot + 8;
    // SAFETY: slots of the vtable.
    let (lock_function, unlock_function) = unsafe { (*(lock_slot as *const usize), *(unlock_slot as *const usize)) };
    // The unlock wrapper is the next slot and calls the unlock function.
    if !virtual_calls(unlock_function).contains(&(lock_offset + UNLOCK_AFTER_LOCK * 8)) {
        return Err("the slot after the lock wrapper doesn't call the unlock function".into());
    }
    ORIGINAL_LOCK_WRAPPER.store(lock_function, Ordering::Release);
    ORIGINAL_UNLOCK_WRAPPER.store(unlock_function, Ordering::Release);
    ue::write_pointer(unlock_slot as *mut usize, unlock_wrapper as *const () as usize).ok_or("couldn't write the vtable")?;
    ue::write_pointer(lock_slot as *mut usize, lock_wrapper as *const () as usize).ok_or("couldn't write the vtable")?;
    log!("SDF readback: wrapper hooked (vtable slot +{:#x})", lock_slot - vtable);
    Ok(())
}

/// For the log: the locks the engine asked for, as "mode/size x count".
pub fn kinds() -> String {
    let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_ref() else { return String::new() };
    state.kinds.iter().map(|(mode, size, count)| format!("{mode}/{size} x{count}")).collect::<Vec<_>>().join(", ")
}

/// For the log: how many reads came from memory, from a finished copy, and the engine's way.
pub fn counts() -> Option<(u64, u64, u64)> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| (s.direct, s.fast, s.waited))
}
