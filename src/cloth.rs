//! `[Fixes] ClothCooking`: makes cloth cheap to create.
//!
//! When an area with cloth loads, the game has the cloth library prepare every one of them for the simulation, on
//! the game thread and in one frame. For one of the cloths near the first save point that takes 19 ms, every time.
//!
//! The library looks for the shortest way over the cloth from every point to where the cloth is fixed, from triangle
//! to triangle. Some of these walks go in circles, and it only gives up on them after 1000 steps. Here a walk ends when
//! it comes to a place where it has been, because from there everything repeats: the result is the same.
//!
//! The same cloth is also prepared from the same numbers each time its area loads, so the result is kept.
use std::{
    ffi::c_void,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

use windows::{
    Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress},
    core::s,
};

use crate::{log, ue};

/// Results take up to a few hundred kilobytes each. When there are more than this many, the one not used for the
/// longest time goes.
const KEEP: usize = 32;

/// nv::cloth::BoundedData
#[repr(C)]
struct Bounded {
    stride: u32,
    data: *const u8,
    count: u32,
}

/// nv::cloth::ClothMeshDesc: points, their stiffness, inverse masses, triangles and quads.
#[repr(C)]
struct Mesh {
    parts: [Bounded; 5],
    flags: u32,
}

/// nv::cloth::Range, which only ever holds four-byte numbers here.
#[repr(C)]
struct Range {
    begin: *const u32,
    end: *const u32,
}

/// nv::cloth::Vector<int32_t>
#[repr(C)]
struct Vector {
    data: *mut i32,
    size: u32,
    capacity: u32,
}

/// NvClothCookFabricFromMesh: factory, mesh, gravity, where to put the phase types, whether to measure along the cloth.
type Cook = unsafe extern "system" fn(*mut c_void, *const Mesh, *const [u32; 3], *mut Vector, bool) -> *mut c_void;
/// nv::cloth::Factory::createFabric: the number of points and eight ranges.
#[rustfmt::skip]
type Create = unsafe extern "system" fn(*mut c_void, u32, *const Range, *const Range, *const Range, *const Range, *const Range, *const Range, *const Range, *const Range) -> *mut c_void;
/// Its place in the factory's vtable.
const CREATE: usize = 2;
type Allocator = unsafe extern "system" fn() -> *mut *const [usize; 3];
/// PxAllocatorCallback::allocate, the second in its vtable.
type Allocate = unsafe extern "system" fn(*mut c_void, usize, *const u8, *const u8, i32) -> *mut c_void;

/// Everything a result depends on.
#[derive(PartialEq)]
struct Input {
    parts: [Vec<u8>; 5],
    strides: [u32; 5],
    flags: u32,
    gravity: [u32; 3],
    geodesic: bool,
}

/// What the library passes to the factory, and the phase types.
#[derive(Default, PartialEq)]
struct Output {
    points: u32,
    ranges: [Vec<u32>; 8],
    phases: Vec<i32>,
}

struct Kept {
    input: Input,
    output: Output,
    used: u64,
}

struct Library {
    cook: Cook,
    allocator: Allocator,
}

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Whether every new cloth is also prepared the library's way and compared. Only for the test rig.
static VERIFY: AtomicBool = AtomicBool::new(false);
/// What the import table held: code that loads the library and calls it.
static BEFORE: AtomicUsize = AtomicUsize::new(0);
static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
static RESULTS: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
static USED: AtomicU64 = AtomicU64::new(0);
static KNOWN: AtomicU64 = AtomicU64::new(0);

/// Where a walk is: at a corner of the cloth's triangles, or on one of their edges and how far along it.
/// `distance` is how long the last step was.
#[repr(C)]
struct Place {
    at_corner: u32,
    index: u32,
    along: f32,
    distance: f32,
}

impl Place {
    fn position(&self) -> (u32, u32, u32) {
        (self.at_corner, self.index, if self.at_corner == 0 { self.along.to_bits() } else { 0 })
    }
}

/// The library's two ways to take one step towards a corner. Negative: no way, 0: arrived, 1: go on.
type FromCorner = unsafe extern "system" fn(*mut c_void, u32, u32, *mut Place) -> i32;
type FromEdge = unsafe extern "system" fn(*mut c_void, u32, u32, f32, *mut Place) -> i32;
static FROM_CORNER: AtomicUsize = AtomicUsize::new(0);
static FROM_EDGE: AtomicUsize = AtomicUsize::new(0);

/// The loop in the library's tether cooker that takes the steps, up to where it gives up on a walk.
#[rustfmt::skip]
const WALK: &[Option<u8>] = &[
    Some(0x85), Some(0xC0),                                                      // test eax, eax
    Some(0x78), Some(0x51),                                                      // js failed
    Some(0x33), Some(0xDB),                                                      // xor ebx, ebx
    Some(0x85), Some(0xC0),                                                      // test eax, eax
    Some(0x7E), Some(0x50),                                                      // jle arrived
    Some(0x90),                                                                  // nop
    Some(0x83), Some(0x7D), Some(0x20), Some(0x00),                              // next: cmp dword [rbp + 0x20], 0
    Some(0x8B), Some(0xD7),                                                      // mov edx, edi
    Some(0xF3), Some(0x0F), Some(0x58), Some(0x75), Some(0x2C),                  // addss xmm6, [rbp + 0x2C]
    Some(0x44), Some(0x8B), Some(0x45), Some(0x24),                              // mov r8d, [rbp + 0x24]
    Some(0x48), Some(0x8B), Some(0x8D), Some(0xC0), Some(0), Some(0), Some(0),   // mov rcx, [rbp + 0xC0]
    Some(0x74), Some(0x0B),                                                      // je on_edge
    Some(0x4C), Some(0x8D), Some(0x4D), Some(0x20),                              // lea r9, [rbp + 0x20]
    Some(0xE8), None, None, None, None,                                          // call from_corner
    Some(0xEB), Some(0x13),                                                      // jmp stepped
    Some(0xF3), Some(0x0F), Some(0x10), Some(0x5D), Some(0x28),                  // on_edge: movss xmm3, [rbp + 0x28]
    Some(0x48), Some(0x8D), Some(0x45), Some(0x20),                              // lea rax, [rbp + 0x20]
    Some(0x48), Some(0x89), Some(0x44), Some(0x24), Some(0x20),                  // mov [rsp + 0x20], rax
    Some(0xE8), None, None, None, None,                                          // call from_edge
    Some(0x85), Some(0xC0),                                                      // stepped: test eax, eax
    Some(0x78), Some(0x10),                                                      // js failed
    Some(0x81), Some(0xFB), Some(0xE8), Some(0x03), Some(0), Some(0),            // cmp ebx, 1000
    Some(0x7F), Some(0x08),                                                      // jg failed
    Some(0xFF), Some(0xC3),                                                      // inc ebx
    Some(0x85), Some(0xC0),                                                      // test eax, eax
    Some(0x7F), Some(0xB8),                                                      // jg next
    Some(0xEB), Some(0x05),                                                      // jmp arrived
    Some(0xF3), Some(0x0F), Some(0x10), Some(0x75), Some(0xF4),                  // failed: movss xmm6, [rbp - 0xC]
    Some(0xF3), Some(0x0F), Some(0x5F), Some(0xF7),                              // arrived: maxss xmm6, xmm7
];
/// Where in it the loop begins, the displacements of the two calls are, and the two ways out begin.
const LOOP_AT: usize = 10;
const FROM_CORNER_AT: usize = 40;
const FROM_EDGE_AT: usize = 61;
const FAILED_AT: usize = 85;
const ARRIVED_AT: usize = 90;

/// The whole loop. The length of the walk is left in `place.distance`.
unsafe extern "system" fn walk(cooker: *mut c_void, target: u32, place: *mut Place) -> i32 {
    // SAFETY: called from where the loop was, with its variables; the two functions are the ones it called.
    let (place, from_corner, from_edge) = unsafe {
        (
            &mut *place,
            std::mem::transmute::<usize, FromCorner>(FROM_CORNER.load(Ordering::Relaxed)),
            std::mem::transmute::<usize, FromEdge>(FROM_EDGE.load(Ordering::Relaxed)),
        )
    };
    let look = ENABLED.load(Ordering::Relaxed);
    let mut length = 0.0;
    // A place to compare with, moved up after 1, 2, 4, 8... steps: sooner or later it is on the circle.
    let mut been = place.position();
    let mut steps = 0;
    let mut move_up = 1;
    loop {
        length += place.distance;
        // SAFETY: as above.
        let result = unsafe {
            if place.at_corner != 0 {
                from_corner(cooker, target, place.index, place)
            } else {
                from_edge(cooker, target, place.index, place.along, place)
            }
        };
        if result < 0 || steps > 1000 {
            return -1;
        }
        if result == 0 {
            place.distance = length;
            return 0;
        }
        steps += 1;
        if look {
            let position = place.position();
            if position == been {
                return -1;
            }
            if steps == move_up {
                been = position;
                move_up *= 2;
            }
        }
    }
}

/// Puts a call of `walk` where the library's loop is.
fn replace_walk(library: usize) -> Result<(), String> {
    let (start, bytes) = ue::section_bytes_of(library, b".text").ok_or("the cloth library has no code")?;
    let at = start + ue::find(bytes, WALK).ok_or("the loop isn't in the cloth library")?;
    // SAFETY: the operands of the calls just found.
    let target = |o: usize| unsafe { (at + o + 4).wrapping_add_signed(((at + o) as *const i32).read_unaligned() as isize) };
    FROM_CORNER.store(target(FROM_CORNER_AT), Ordering::Relaxed);
    FROM_EDGE.store(target(FROM_EDGE_AT), Ordering::Relaxed);
    let mut code = vec![
        0x48, 0x8B, 0x8D, 0xC0, 0, 0, 0, // mov rcx, [rbp + 0xC0]
        0x8B, 0xD7, // mov edx, edi
        0x4C, 0x8D, 0x45, 0x20, // lea r8, [rbp + 0x20]
        0x48, 0xB8, // mov rax, walk
    ];
    code.extend((walk as *const () as usize).to_le_bytes());
    code.extend([
        0xFF, 0xD0, // call rax
        0xF3, 0x0F, 0x10, 0x75, 0x2C, // movss xmm6, [rbp + 0x2C]
        0x85, 0xC0, // test eax, eax
        0x78, 0, // js failed
        0xEB, 0, // jmp arrived
    ]);
    let end = LOOP_AT + code.len();
    let last = code.len() - 1;
    code[last - 2] = (FAILED_AT - (end - 2)) as u8;
    code[last] = (ARRIVED_AT - end) as u8;
    if !ue::write_code(at + LOOP_AT, &code) {
        return Err("couldn't write to the cloth library's code".into());
    }
    Ok(())
}

/// Stands in for the factory while the library prepares a cloth, to see what it passes on.
#[repr(C)]
struct Recorder {
    vtable: *const [usize; CREATE + 1],
    factory: *mut c_void,
    output: Output,
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn record(
    this: *mut c_void, points: u32, phase_indices: *const Range, sets: *const Range, lengths: *const Range, stiffness: *const Range,
    indices: *const Range, anchors: *const Range, tethers: *const Range, triangles: *const Range,
) -> *mut c_void {
    // SAFETY: `this` is the recorder that was given to the library; the ranges are valid during the call.
    unsafe {
        let recorder = &mut *(this as *mut Recorder);
        recorder.output.points = points;
        recorder.output.ranges = [phase_indices, sets, lengths, stiffness, indices, anchors, tethers, triangles].map(|r| {
            let Range { begin, end } = *r;
            if begin.is_null() { Vec::new() } else { std::slice::from_raw_parts(begin, end.offset_from(begin).max(0) as usize).to_vec() }
        });
        recorder.output.create(recorder.factory)
    }
}

impl Output {
    /// Has the factory make a cloth fabric of it.
    unsafe fn create(&self, factory: *mut c_void) -> *mut c_void {
        if factory.is_null() {
            return factory;
        }
        let ranges = self.ranges.each_ref().map(|r| Range { begin: r.as_ptr(), end: r.as_ptr_range().end });
        let [a, b, c, d, e, f, g, h] = &ranges;
        // SAFETY: the game's own factory; the numbers are what the library passed to it for this cloth.
        unsafe {
            let create: Create = std::mem::transmute((**(factory as *const *const [usize; CREATE + 1]))[CREATE]);
            create(factory, self.points, a, b, c, d, e, f, g, h)
        }
    }
}

impl Bounded {
    fn bytes(&self) -> &[u8] {
        if self.data.is_null() {
            return &[];
        }
        // SAFETY: the game passes tightly packed arrays.
        unsafe { std::slice::from_raw_parts(self.data, self.stride as usize * self.count as usize) }
    }
}

impl Input {
    fn new(mesh: &Mesh, gravity: [u32; 3], geodesic: bool) -> Self {
        let parts = mesh.parts.each_ref();
        Self { parts: parts.map(|p| p.bytes().to_vec()), strides: parts.map(|p| p.stride), flags: mesh.flags, gravity, geodesic }
    }

    fn is(&self, mesh: &Mesh, gravity: [u32; 3], geodesic: bool) -> bool {
        self.flags == mesh.flags
            && self.gravity == gravity
            && self.geodesic == geodesic
            && mesh.parts.iter().zip(&self.strides).all(|(p, s)| p.stride == *s)
            && mesh.parts.iter().zip(&self.parts).all(|(p, b)| p.bytes() == b)
    }
}

impl Library {
    /// The game has loaded it by the time it makes a cloth.
    fn open() -> Option<Self> {
        // SAFETY: looks up a loaded library and two of its functions, whose types are those of NvCloth 1.1.
        let (module, library) = unsafe {
            let module = GetModuleHandleA(s!("NvCloth_x64.dll")).ok()?;
            let cook = GetProcAddress(module, s!("NvClothCookFabricFromMesh"))?;
            let allocator = GetProcAddress(module, s!("GetNvClothAllocator"))?;
            (module, Self { cook: std::mem::transmute(cook), allocator: std::mem::transmute(allocator) })
        };
        if let Err(e) = replace_walk(module.0 as usize) {
            log!("cloth cooking: only repeated cloths are faster: {e}");
        }
        Some(library)
    }

    unsafe fn prepare(&self, factory: *mut c_void, mesh: *const Mesh, gravity: *const [u32; 3], phases: *mut Vector, geodesic: bool) -> (*mut c_void, Output) {
        let vtable = [0, 0, record as *const () as usize];
        let mut recorder = Recorder { vtable: &vtable, factory, output: Output::default() };
        // SAFETY: the game's own arguments. The library calls nothing but `record` on the factory.
        unsafe {
            let fabric = (self.cook)((&raw mut recorder).cast(), mesh, gravity, phases, geodesic);
            if let Some(phases) = phases.as_ref().filter(|p| !p.data.is_null()) {
                recorder.output.phases = std::slice::from_raw_parts(phases.data, phases.size as usize).to_vec();
            }
            (fabric, recorder.output)
        }
    }

    /// Puts the phase types where the game wants them. It frees the memory with the library's allocator.
    unsafe fn give(&self, values: &[i32], to: *mut Vector) -> bool {
        // SAFETY: the game's empty vector, and memory just allocated for it.
        unsafe {
            let Some(to) = to.as_mut() else { return true };
            if !to.data.is_null() || to.capacity != 0 {
                return false;
            }
            let allocator = (self.allocator)();
            let allocate: Allocate = std::mem::transmute((**allocator)[1]);
            let data = allocate(allocator.cast(), size_of_val(values), c"phases".as_ptr().cast(), c"cloth.rs".as_ptr().cast(), 0) as *mut i32;
            if data.is_null() {
                return false;
            }
            data.copy_from_nonoverlapping(values.as_ptr(), values.len());
            *to = Vector { data, size: values.len() as u32, capacity: values.len() as u32 };
            true
        }
    }
}

/// NvClothCookFabricFromMesh, as the game calls it.
unsafe extern "system" fn cook(factory: *mut c_void, mesh: *const Mesh, gravity: *const [u32; 3], phases: *mut Vector, geodesic: bool) -> *mut c_void {
    // SAFETY: the game's own arguments throughout.
    unsafe {
        let Some(library) = LIBRARY.get_or_init(Library::open) else {
            // This loads the library, and from then on the game calls it directly.
            return std::mem::transmute::<usize, Cook>(BEFORE.load(Ordering::Relaxed))(factory, mesh, gravity, phases, geodesic);
        };
        if !ENABLED.load(Ordering::Relaxed) {
            return (library.cook)(factory, mesh, gravity, phases, geodesic);
        }
        let used = USED.fetch_add(1, Ordering::Relaxed);
        let mut results = RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(kept) = results.iter_mut().find(|k| k.input.is(&*mesh, *gravity, geodesic)) {
            if library.give(&kept.output.phases, phases) {
                kept.used = used;
                KNOWN.fetch_add(1, Ordering::Relaxed);
                return kept.output.create(factory);
            }
        }
        let begin = Instant::now();
        let (fabric, output) = library.prepare(factory, mesh, gravity, phases, geodesic);
        if VERIFY.load(Ordering::Relaxed) {
            let took = begin.elapsed();
            log!("cloth of {} points: {:.2} ms, {}", output.points, took.as_secs_f64() * 1000.0, library.compare(&output, mesh, gravity, geodesic));
        }
        if !fabric.is_null() {
            if results.len() >= KEEP {
                let oldest = (0..results.len()).min_by_key(|i| results[*i].used).unwrap_or(0);
                results.swap_remove(oldest);
            }
            results.push(Kept { input: Input::new(&*mesh, *gravity, geodesic), output, used });
        }
        fabric
    }
}

impl Library {
    /// Prepares the same cloth the library's own way, and says how that compares.
    unsafe fn compare(&self, output: &Output, mesh: *const Mesh, gravity: *const [u32; 3], geodesic: bool) -> String {
        let mut phases = Vector { data: std::ptr::null_mut(), size: 0, capacity: 0 };
        let before = ENABLED.swap(false, Ordering::Relaxed);
        let begin = Instant::now();
        // SAFETY: the game's own arguments, but without a factory nothing is made.
        let (_, original) = unsafe { self.prepare(std::ptr::null_mut(), mesh, gravity, &mut phases, geodesic) };
        let took = begin.elapsed().as_secs_f64() * 1000.0;
        ENABLED.store(before, Ordering::Relaxed);
        if !phases.data.is_null() {
            // SAFETY: the library allocated it. PxAllocatorCallback::deallocate is the third in the vtable.
            unsafe {
                let allocator = (self.allocator)();
                std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void, *mut c_void)>((**allocator)[2])(allocator.cast(), phases.data.cast());
            }
        }
        format!("{took:.2} ms the library's way, {}", if original == *output { "same result" } else { "DIFFERENT RESULT" })
    }
}

pub fn install(verify: bool) -> Result<(), String> {
    let slot = ue::delay_import_slot("NvCloth_x64.dll", "NvClothCookFabricFromMesh").ok_or("the game doesn't import the function")?;
    VERIFY.store(verify, Ordering::Relaxed);
    // SAFETY: the entry of the import table just found.
    BEFORE.store(unsafe { slot.read() }, Ordering::Relaxed);
    ue::write_pointer(slot, cook as *const () as usize).ok_or("couldn't write to the exe's import table")?;
    log!("cloth cooking: no walks in circles, results kept");
    Ok(())
}

/// Only `[Bench] Compare` switches it while the game runs.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// For the log: how many cloths were made and how many of them were known already.
pub fn counts() -> (u64, u64) {
    (USED.load(Ordering::Relaxed), KNOWN.load(Ordering::Relaxed))
}
