//! `[Profile]`: a sampling profiler, for finding out where the game's threads spend their time.
//!
//! A thread of the mod stops each of the busiest threads a few hundred times per second, walks its stack with
//! the unwind tables every 64-bit Windows module carries, and lets it run again. The result is a file of
//! call stacks with counts, `SolarOptimizer.profile.txt`, which `tools/profile.py` turns into tables. Functions
//! are written as module + offset: the game has no symbols.
//!
//! The one rule of this file: between `SuspendThread` and `ResumeThread` nothing may allocate, log or take a
//! lock. The stopped thread may be inside the heap or holding any lock, and the sampler would wait for it
//! forever. So the walk only reads memory and writes into a buffer on its own stack.

use std::{
    collections::HashMap,
    ffi::c_void,
    fmt::Write as _,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{config, dump, log, ticks};

/// Frames the game has drawn, counted by the frame hook.
pub static FRAMES: AtomicU64 = AtomicU64::new(0);
/// The thread the frame hook runs on.
pub static GAME_THREAD: AtomicU32 = AtomicU32::new(0);
/// Thread names, as the engine announces them to a debugger.
static NAMES: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

const MAX_DEPTH: usize = 64;
const THREAD_ACCESS: u32 = 0x0002 | 0x0008 | 0x0040; // suspend/resume, get context, query information
const TH32CS_SNAPTHREAD: u32 = 0x4;
const TH32CS_SNAPMODULE: u32 = 0x8;
const CONTEXT_CONTROL_INTEGER: u32 = 0x0010_0003;
const CONTEXT_RSP: usize = 0x98;
const CONTEXT_RIP: usize = 0xF8;
const CONTEXT_FLAGS: usize = 0x30;
const MS_VC_EXCEPTION: u32 = 0x406D_1388;
const UNW_FLAG_CHAININFO: u8 = 4;

type Handle = isize;

/// `CONTEXT` for x64. Only three of its fields are used here, by offset.
#[repr(C, align(16))]
struct Context([u8; 1232]);

impl Context {
    fn get(&self, offset: usize) -> u64 {
        u64::from_le_bytes(self.0[offset..offset + 8].try_into().unwrap())
    }

    fn set(&mut self, offset: usize, value: u64) {
        self.0[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RuntimeFunction {
    begin: u32,
    end: u32,
    unwind: u32,
}

#[repr(C)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_process_id: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

#[repr(C)]
struct ModuleEntry {
    size: u32,
    module_id: u32,
    process_id: u32,
    global_usage: u32,
    process_usage: u32,
    base: *mut u8,
    base_size: u32,
    handle: isize,
    name: [u16; 256],
    path: [u16; 260],
}

#[repr(C)]
struct ThreadBasicInformation {
    exit_status: i32,
    teb: *const u64,
    process: usize,
    thread: usize,
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    record: *mut c_void,
    address: *mut c_void,
    parameters: u32,
    information: [usize; 15],
}

#[repr(C)]
struct ExceptionPointers {
    record: *const ExceptionRecord,
    context: *mut c_void,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn SuspendThread(thread: Handle) -> u32;
    fn ResumeThread(thread: Handle) -> u32;
    fn GetThreadContext(thread: Handle, context: *mut Context) -> i32;
    fn GetThreadTimes(thread: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThread() -> Handle;
    fn SetThreadPriority(thread: Handle, priority: i32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
    fn Thread32First(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    fn Module32FirstW(snapshot: Handle, entry: *mut ModuleEntry) -> i32;
    fn Module32NextW(snapshot: Handle, entry: *mut ModuleEntry) -> i32;
    fn AddVectoredExceptionHandler(first: u32, handler: unsafe extern "system" fn(*mut ExceptionPointers) -> i32) -> *mut c_void;
    fn RtlVirtualUnwind(
        handler_type: u32,
        image_base: u64,
        control_pc: u64,
        function: *const RuntimeFunction,
        context: *mut Context,
        handler_data: *mut *mut c_void,
        establisher_frame: *mut u64,
        context_pointers: *mut c_void,
    ) -> *mut c_void;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationThread(thread: Handle, class: u32, info: *mut c_void, length: u32, returned: *mut u32) -> i32;
}

/// Records the names the engine gives its threads. It does that the way Visual Studio documents: an exception
/// that only a debugger (and this) looks at. Called from `DllMain`, before the engine creates a thread.
pub fn watch_thread_names() {
    // SAFETY: the handler is a function of this DLL, which is never unloaded.
    unsafe { AddVectoredExceptionHandler(0, on_exception) };
}

unsafe extern "system" fn on_exception(pointers: *mut ExceptionPointers) -> i32 {
    // SAFETY: the system passes valid pointers; the name is a C string the raising code owns.
    unsafe {
        let record = &*(*pointers).record;
        if record.code == MS_VC_EXCEPTION && record.parameters >= 3 && record.information[0] == 0x1000 {
            let text = record.information[1] as *const u8;
            let mut id = record.information[2] as u32;
            if id == u32::MAX {
                id = GetCurrentThreadId();
            }
            if !text.is_null() {
                let length = (0..63).find(|&i| *text.add(i) == 0).unwrap_or(63);
                let name = String::from_utf8_lossy(std::slice::from_raw_parts(text, length)).into_owned();
                let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
                names.retain(|(other, _)| *other != id);
                names.push((id, name));
            }
        }
    }
    // SAFETY: as above.
    unsafe { report_fault(pointers) };
    0 // EXCEPTION_CONTINUE_SEARCH: the game's own handler ends it
}

/// Writes the first few faults to the log: the game's own crash handler leaves nothing behind in this build.
///
/// # Safety
/// `pointers` is what the system passed to the exception handler.
unsafe fn report_fault(pointers: *mut ExceptionPointers) {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    unsafe {
        let record = &*(*pointers).record;
        let what = match record.code {
            0xC000_0005 => "access violation",
            0xC000_001D => "illegal instruction",
            0xC000_0096 => "privileged instruction",
            0xC000_0094 => "division by zero",
            0xC000_0409 => "fail fast",
            0x8000_0003 => "breakpoint",
            _ => return,
        };
        if REPORTED.fetch_add(1, Ordering::Relaxed) >= 4 {
            return;
        }
        let exe = crate::ue::image_base();
        let (text, text_size) = crate::ue::section(b".text").unwrap_or((0, 0));
        let place = |address: usize| {
            if (exe..text + text_size).contains(&address) { format!("exe+{:#x}", address - exe) } else { format!("{address:#x}") }
        };
        let id = GetCurrentThreadId();
        let name = NAMES
            .try_lock()
            .ok()
            .and_then(|names| names.iter().find(|(other, _)| *other == id).map(|(_, name)| name.clone()))
            .unwrap_or_else(|| format!("thread {id}"));
        let context = (*pointers).context as *const u8;
        let rsp = context.add(CONTEXT_RSP).cast::<u64>().read_unaligned() as usize;
        // What looks like return addresses into the exe on the stack: not exact, but enough to see the way here.
        let mut stack = String::new();
        let mut found = 0;
        // The thread's stack ends at the address its TEB names.
        let stack_end: usize;
        std::arch::asm!("mov {}, gs:[8]", out(reg) stack_end, options(nostack, readonly, preserves_flags));
        for i in 0..512 {
            if rsp + i * 8 + 8 > stack_end {
                break;
            }
            let value = ((rsp + i * 8) as *const usize).read_volatile();
            if (text..text + text_size).contains(&value) {
                stack.push_str(&format!(" exe+{:#x}", value - exe));
                found += 1;
                if found == 14 {
                    break;
                }
            }
        }
        let detail = if record.code == 0xC000_0005 && record.parameters >= 2 {
            format!(" ({} {:#x})", ["reading", "writing"].get(record.information[0]).copied().unwrap_or("executing"), record.information[1])
        } else {
            String::new()
        };
        log!("fault: {what}{detail} at {} on {name}; stack:{stack}", place(record.address as usize));
    }
}

/// A loaded module and its table of functions.
struct Module {
    base: u64,
    size: u64,
    name: String,
    functions: &'static [RuntimeFunction],
    exports: Vec<(u32, String)>,
}

impl Module {
    /// # Safety
    /// `base` must be a module that stays loaded.
    unsafe fn read(base: *const u8, size: u32, name: String) -> Option<Module> {
        unsafe {
            let u32_at = |offset: usize| base.add(offset).cast::<u32>().read_unaligned();
            if base.cast::<u16>().read_unaligned() != 0x5A4D {
                return None;
            }
            let optional = u32_at(0x3C) as usize + 0x18;
            if base.add(optional).cast::<u16>().read_unaligned() != 0x20B {
                return None;
            }
            let directory = |index: usize| (u32_at(optional + 0x70 + index * 8), u32_at(optional + 0x74 + index * 8));
            let (exception_rva, exception_size) = directory(3);
            let functions: &[RuntimeFunction] = if exception_rva == 0 || exception_rva + exception_size > size {
                &[]
            } else {
                std::slice::from_raw_parts(base.add(exception_rva as usize).cast(), exception_size as usize / 12)
            };
            let mut exports = Vec::new();
            let (export_rva, export_size) = directory(0);
            if export_rva != 0 && export_rva + export_size <= size {
                let table = export_rva as usize;
                let names = u32_at(table + 0x18) as usize;
                let (address_of_functions, address_of_names, address_of_ordinals) =
                    (u32_at(table + 0x1C) as usize, u32_at(table + 0x20) as usize, u32_at(table + 0x24) as usize);
                for i in 0..names.min(20_000) {
                    let ordinal = base.add(address_of_ordinals + i * 2).cast::<u16>().read_unaligned() as usize;
                    let rva = u32_at(address_of_functions + ordinal * 4);
                    let text = base.add(u32_at(address_of_names + i * 4) as usize);
                    let length = (0..96).find(|&k| *text.add(k) == 0).unwrap_or(96);
                    exports.push((rva, String::from_utf8_lossy(std::slice::from_raw_parts(text, length)).into_owned()));
                }
                exports.sort();
            }
            Some(Module { base: base as u64, size: size as u64, name, functions, exports })
        }
    }

    fn function(&self, rva: u32) -> Option<&RuntimeFunction> {
        let i = self.functions.partition_point(|f| f.begin <= rva);
        let f = self.functions.get(i.checked_sub(1)?)?;
        (rva < f.end).then_some(f)
    }

    /// Where the function this entry belongs to starts. A function the compiler split into parts has an entry
    /// per part, chained to the first.
    fn start(&self, mut function: RuntimeFunction) -> u32 {
        for _ in 0..8 {
            if function.unwind & 1 != 0 || function.unwind as u64 + 4 > self.size {
                break;
            }
            // SAFETY: inside the module, checked above; unwind data is a few bytes.
            unsafe {
                let info = (self.base + function.unwind as u64) as *const u8;
                if (*info >> 3) & UNW_FLAG_CHAININFO == 0 {
                    break;
                }
                let codes = (*info.add(2) as usize + 1) & !1;
                function = info.add(4 + codes * 2).cast::<RuntimeFunction>().read_unaligned();
            }
        }
        function.begin
    }

    /// The export at this address, or the one just before it if it is close: system call stubs have no entry
    /// in the function table.
    fn export(&self, rva: u32) -> Option<&str> {
        let i = self.exports.partition_point(|e| e.0 <= rva);
        let (at, name) = self.exports.get(i.checked_sub(1)?)?;
        (rva - at < 0x40).then_some(name.as_str())
    }
}

fn modules() -> Vec<Module> {
    let mut out = Vec::new();
    // SAFETY: a snapshot of this process's modules; they are read while still loaded.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0);
        if snapshot == -1 {
            return out;
        }
        let mut entry: ModuleEntry = std::mem::zeroed();
        entry.size = size_of::<ModuleEntry>() as u32;
        let mut more = Module32FirstW(snapshot, &mut entry);
        while more != 0 {
            let length = entry.name.iter().position(|&c| c == 0).unwrap_or(entry.name.len());
            let name = String::from_utf16_lossy(&entry.name[..length]);
            if let Some(module) = Module::read(entry.base, entry.base_size, name) {
                out.push(module);
            }
            more = Module32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    out.sort_by_key(|m| m.base);
    out
}

fn thread_ids() -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: plain system calls with a correctly sized entry.
    unsafe {
        let process = GetCurrentProcessId();
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == -1 {
            return out;
        }
        let mut entry: ThreadEntry = std::mem::zeroed();
        entry.size = size_of::<ThreadEntry>() as u32;
        let mut more = Thread32First(snapshot, &mut entry);
        while more != 0 {
            if entry.owner_process_id == process {
                out.push(entry.thread_id);
            }
            more = Thread32Next(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    out
}

/// Processor time the thread has used, in milliseconds.
fn cpu_ms(thread: Handle) -> f64 {
    let (mut creation, mut exit, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: four FILETIMEs, which are 64-bit counts of 100 ns.
    unsafe { GetThreadTimes(thread, &mut creation, &mut exit, &mut kernel, &mut user) };
    (kernel + user) as f64 / 10_000.0
}

struct Target {
    id: u32,
    handle: Handle,
    teb: *const u64,
    cpu_last: f64,
    /// Usual and slow stretches.
    cpu: [f64; 2],
    samples: [u64; 2],
}

/// A frame that took this much longer than the median of the last `USUAL` frames belongs to a drop.
const DROP: f64 = 1.5;
const USUAL: usize = 400;
/// How often the files are written while sampling: a run that ends early still leaves its results.
const WRITE_EVERY: Duration = Duration::from_secs(10);

/// What the sampler has seen, split into usual frames (0) and drops (1).
#[derive(Default)]
struct Samples {
    /// Every stack once, and how often it was seen.
    stacks: HashMap<Vec<u64>, usize>,
    counts: Vec<[u32; 2]>,
    seconds: [f64; 2],
    frames: [u64; 2],
}

/// Walks the stack of a stopped thread, leaf first. Returns the number of frames written to `out`; a frame is
/// the module's index in the upper half and the function's start in the lower.
///
/// # Safety
/// The thread of `context` must be suspended, and `low..high` must be its stack.
unsafe fn walk(modules: &[Module], context: &mut Context, low: u64, high: u64, out: &mut [u64; MAX_DEPTH]) -> usize {
    let mut depth = 0;
    while depth < MAX_DEPTH {
        let rip = context.get(CONTEXT_RIP);
        let rsp = context.get(CONTEXT_RSP);
        let i = modules.partition_point(|m| m.base <= rip);
        let Some(module) = i.checked_sub(1).map(|i| &modules[i]).filter(|m| rip < m.base + m.size) else {
            // Code that is not a Windows module: the Unix side of Wine, the graphics driver.
            out[depth] = u64::MAX;
            return depth + 1;
        };
        let rva = (rip - module.base) as u32;
        let function = module.function(rva).copied();
        out[depth] = ((i as u64 - 1) << 32) | function.map_or(rva, |f| module.start(f)) as u64;
        depth += 1;
        if rsp < low || rsp + 8 > high || rsp % 8 != 0 {
            break;
        }
        match function {
            Some(function) => {
                let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
                // SAFETY: the entry belongs to the module the address is in; the context is this thread's.
                unsafe { RtlVirtualUnwind(0, module.base, rip, &function, context, &mut data, &mut frame, std::ptr::null_mut()) };
            }
            None => {
                // A function without an entry doesn't touch the stack: the return address is on top.
                // SAFETY: `rsp` is inside the stack, checked above.
                context.set(CONTEXT_RIP, unsafe { (rsp as *const u64).read() });
                context.set(CONTEXT_RSP, rsp + 8);
            }
        }
        if context.get(CONTEXT_RSP) <= rsp || context.get(CONTEXT_RIP) == 0 {
            break;
        }
    }
    depth
}

/// Writes the profile, and the one of the drops if they are kept apart.
fn write(directory: &Path, settings: &config::Profile, game: u32, targets: &[Target], modules: &[Module], samples: &Samples) {
    let names = NAMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let files = [(0, "SolarOptimizer.profile.txt"), (1, "SolarOptimizer.profile-drops.txt")];
    for (kind, file) in files.into_iter().take(1 + settings.drops as usize) {
        let mut text = String::new();
        let _ = writeln!(text, "SolarOptimizer profile 1\nseconds {:.2}\nframes {}\nhz {:.0}", samples.seconds[kind], samples.frames[kind], settings.samples_per_second);
        for (slot, target) in targets.iter().enumerate() {
            let name = if target.id == game {
                "GameThread"
            } else {
                names.iter().find(|n| n.0 == target.id).map_or("unnamed", |n| n.1.as_str())
            };
            let _ = writeln!(text, "thread {slot} {} {:.0} {} {name}", target.id, target.cpu[kind], target.samples[kind]);
        }
        for (i, module) in modules.iter().enumerate() {
            let _ = writeln!(text, "module {i} {:x} {}", module.size, module.name);
        }
        let mut ids: HashMap<u64, usize> = HashMap::new();
        let mut lines = String::new();
        for (stack, &id) in &samples.stacks {
            let count = samples.counts[id][kind];
            if count == 0 {
                continue;
            }
            let _ = write!(lines, "stack {} {count}", stack[0]);
            for &frame in &stack[1..] {
                let next_id = ids.len();
                let id = *ids.entry(frame).or_insert_with(|| {
                    if frame == u64::MAX {
                        let _ = writeln!(text, "frame {next_id} - 0 -");
                    } else {
                        let (module, rva) = ((frame >> 32) as usize, frame as u32);
                        let export = modules[module].export(rva).unwrap_or("-");
                        let _ = writeln!(text, "frame {next_id} {module} {rva:x} {export}");
                    }
                    next_id
                });
                let _ = write!(lines, " {id}");
            }
            lines.push('\n');
        }
        text.push_str(&lines);
        let path = directory.join(file);
        match std::fs::write(&path, text) {
            Ok(()) => log!("profile: {} frames in {:.1} s written to {}", samples.frames[kind], samples.seconds[kind], path.display()),
            Err(e) => log!("profile: couldn't write {}: {e}", path.display()),
        }
    }
}

/// The profiler's thread: waits, measures, writes the file.
pub fn run(settings: config::Profile, directory: &Path) {
    // In a test flight the time counts from its start.
    while std::env::var_os("SOLAROPT_TOUR").is_some() && !crate::tour::STARTED.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_secs_f64(settings.start_after_seconds.max(0.0)));
    let hz = settings.samples_per_second.clamp(10.0, 2000.0);
    let seconds = settings.seconds.clamp(1.0, 3600.0);
    // SAFETY: system calls on this process's own threads; the walk's rules are kept below.
    unsafe {
        let own = GetCurrentThreadId();
        let mut targets: Vec<Target> = thread_ids()
            .into_iter()
            .filter(|&id| id != own)
            .filter_map(|id| {
                let handle = OpenThread(THREAD_ACCESS, 0, id);
                let mut info: ThreadBasicInformation = std::mem::zeroed();
                let size = size_of::<ThreadBasicInformation>() as u32;
                if handle == 0 {
                    return None;
                }
                if NtQueryInformationThread(handle, 0, (&raw mut info).cast(), size, std::ptr::null_mut()) < 0 || info.teb.is_null() {
                    CloseHandle(handle);
                    return None;
                }
                Some(Target { id, handle, teb: info.teb, cpu_last: cpu_ms(handle), cpu: [0.0; 2], samples: [0; 2] })
            })
            .collect();

        // The busiest threads over two seconds, and always the game's own and the one that loads.
        std::thread::sleep(Duration::from_secs(2));
        let game = GAME_THREAD.load(Ordering::Relaxed);
        let names = NAMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let always = |id: u32| id == game || names.iter().any(|n| n.0 == id && n.1.contains("AsyncLoading"));
        let mut busy: Vec<(f64, usize)> =
            targets.iter().enumerate().map(|(i, t)| (cpu_ms(t.handle) - t.cpu_last + if always(t.id) { 1e9 } else { 0.0 }, i)).collect();
        busy.sort_by(|a, b| b.0.total_cmp(&a.0));
        let keep: Vec<usize> = busy.iter().take(settings.threads.clamp(1, 64)).map(|b| b.1).collect();
        let mut index = 0;
        targets.retain(|t| {
            let kept = keep.contains(&index);
            index += 1;
            if !kept {
                CloseHandle(t.handle);
            }
            kept
        });

        let modules = modules();
        let ticks = settings.ticks
            && match ticks::install() {
                Ok(()) => true,
                Err(e) => {
                    log!("ticks: {e}; ticks are not timed");
                    false
                }
            };
        if ticks {
            ticks::start();
        }
        log!("profile: sampling {} threads at {hz:.0} Hz for {seconds:.0} s", targets.len());
        SetThreadPriority(GetCurrentThread(), 2);
        for target in &mut targets {
            target.cpu_last = cpu_ms(target.handle);
        }
        let start = Instant::now();
        let period = Duration::from_secs_f64(1.0 / hz);
        let mut next = start + period;
        let mut samples = Samples::default();
        // The samples of the current frame. How long it took is only known when it ends.
        let mut seen: Vec<(usize, usize)> = Vec::new();
        let (mut frame, mut frame_start) = (FRAMES.load(Ordering::Relaxed), start);
        let mut history: std::collections::VecDeque<f64> = std::collections::VecDeque::new();
        let mut usual = f64::MAX;
        let mut written = start;
        let mut context = Context([0; 1232]);
        let mut frames = [0u64; MAX_DEPTH];
        let mut key = Vec::with_capacity(MAX_DEPTH + 1);
        while start.elapsed().as_secs_f64() < seconds {
            if !crate::tour::SAMPLING.load(Ordering::Relaxed) {
                if written.elapsed() >= WRITE_EVERY && samples.frames[0] > 0 {
                    write(directory, &settings, game, &targets, &modules, &samples);
                    written = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(5));
                (frame, frame_start) = (FRAMES.load(Ordering::Relaxed), Instant::now());
                seen.clear();
                for target in &mut targets {
                    target.cpu_last = cpu_ms(target.handle);
                }
                next = frame_start + period;
                continue;
            }
            for (slot, target) in targets.iter_mut().enumerate() {
                if SuspendThread(target.handle) == u32::MAX {
                    continue;
                }
                // Nothing here may allocate, log or lock: see the top of the file.
                context.set(CONTEXT_FLAGS, CONTEXT_CONTROL_INTEGER as u64);
                let depth = if GetThreadContext(target.handle, &mut context) != 0 {
                    let (high, low) = (target.teb.add(1).read_volatile(), target.teb.add(2).read_volatile());
                    walk(&modules, &mut context, low, high, &mut frames)
                } else {
                    0
                };
                ResumeThread(target.handle);
                if depth == 0 {
                    continue;
                }
                key.clear();
                key.push(slot as u64);
                key.extend(frames[..depth].iter().rev());
                let id = match samples.stacks.get(key.as_slice()) {
                    Some(id) => *id,
                    None => {
                        samples.stacks.insert(key.clone(), samples.counts.len());
                        samples.counts.push([0; 2]);
                        samples.counts.len() - 1
                    }
                };
                seen.push((slot, id));
            }
            let now = Instant::now();
            let current = FRAMES.load(Ordering::Relaxed);
            if current != frame {
                let ms = (now - frame_start).as_secs_f64() * 1000.0;
                let kind = (settings.drops && ms > usual * DROP) as usize;
                for (slot, id) in seen.drain(..) {
                    samples.counts[id][kind] += 1;
                    targets[slot].samples[kind] += 1;
                }
                for target in &mut targets {
                    let cpu = cpu_ms(target.handle);
                    target.cpu[kind] += cpu - target.cpu_last;
                    target.cpu_last = cpu;
                }
                samples.seconds[kind] += ms / 1000.0;
                samples.frames[kind] += current - frame;
                history.push_back(ms);
                if history.len() > USUAL {
                    history.pop_front();
                }
                if history.len() % 16 == 0 || usual == f64::MAX {
                    let mut sorted: Vec<f64> = history.iter().copied().collect();
                    sorted.sort_by(f64::total_cmp);
                    usual = if sorted.len() < 30 { f64::MAX } else { sorted[sorted.len() / 2] };
                }
                (frame, frame_start) = (current, now);
            }
            if next > now {
                std::thread::sleep(next - now);
            }
            next = next.max(now) + period;
        }
        if ticks {
            ticks::report(directory, samples.frames[0] + samples.frames[1], samples.seconds[0] + samples.seconds[1]);
        }
        if settings.dump {
            dump::REQUESTED.store(true, Ordering::Release);
        }

        write(directory, &settings, game, &targets, &modules, &samples);
        for target in &targets {
            CloseHandle(target.handle);
        }
    }
}
