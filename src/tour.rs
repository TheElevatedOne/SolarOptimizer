//! A flight along a fixed path, to measure what loading the world costs. The same path every lap means the same
//! loading every lap. Only for the test rig: off unless SOLAROPT_TOUR is set.
//!
//! SOLAROPT_TOUR = "start speed x,y,z x,y,z ...": seconds after the character is in the world, metres per second,
//! and points in metres from where the character stands at the start. It flies from the first point to the last,
//! back to the first, and again.
//! SOLAROPT_TOUR_SAMPLE = "800-900 60-140" has the profiler look only at those metres of each lap.
//! SOLAROPT_TOUR_AT = "20:obj gc" runs console commands at a metre of every lap.
//! Every frame goes to SolarOptimizer.frames.csv, every level that loads or appears to the log.
use std::{
    collections::HashMap,
    fmt::Write as _,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Sender, channel},
    },
    time::Instant,
};

use crate::{
    log,
    uobject::{self, Object},
    ue,
};

/// `UObject::ProcessEvent` in the vtable of this game's build.
const PROCESS_EVENT: usize = 66;
const FUNCTION_FLAGS: usize = 0xB0;
const FUNCTION_NATIVE: u32 = 0x400;
const FUNCTION_PARAMS_SIZE: usize = 0xB6;
const FUNCTION_RETURN_OFFSET: usize = 0xB8;
const WORLD_STREAMING_LEVELS: usize = 0x98;
const WORLD_COMPOSITION: usize = 0x5A8;
const STREAMING_LOADED_LEVEL: usize = 0x128;
/// The character's own idea of where it is and how fast it moves. It puts the actor there every frame, so moving
/// only the actor is undone. Checked against the actor's location before anything is written.
const PAWN_LOCATION: usize = 0xD80;
const PAWN_VELOCITY: usize = 0xDA0;
/// The object the character stands on (a weak pointer), which carries it along.
const PAWN_ANCHOR: usize = 0x1120;
const LEVEL_FLAGS: usize = 0x1F4;
const LEVEL_VISIBLE: u8 = 0x20;

/// Set when the flight starts; the profiler waits for it.
pub static STARTED: AtomicBool = AtomicBool::new(false);
/// Whether the profiler should look: false outside the stretches named in SOLAROPT_TOUR_SAMPLE.
pub static SAMPLING: AtomicBool = AtomicBool::new(true);
/// The lap it is on, counted from 1. `[Bench] Compare` then switches with the laps instead of by time.
pub static LAP: AtomicU64 = AtomicU64::new(0);

type ProcessEvent = unsafe extern "system" fn(usize, usize, *mut u8);

pub struct Tour {
    start_after: f64,
    /// Centimetres per second.
    speed: f64,
    points: Vec<[f64; 3]>,
    sample: Vec<(f64, f64)>,
    /// Console commands to run at a metre of every lap.
    commands: Vec<(f64, String)>,
    first: Instant,
    /// When the character was first seen, and when it was last looked for.
    seen: Option<Instant>,
    looked: Instant,
    flight: Option<Flight>,
    failed: bool,
    directory: PathBuf,
    lines: Sender<String>,
}

struct Flight {
    pawn: Object,
    set_location: Object,
    /// UKismetSystemLibrary::ExecuteConsoleCommand and the object to call it on.
    execute: Object,
    library: Object,
    world: usize,
    origin: [f64; 3],
    /// The path's length up to each point, in centimetres.
    lengths: Vec<f64>,
    since: Instant,
    lap: u64,
    /// Where on the lap the last frame was.
    before: f64,
    /// By streaming object: the level it has loaded, whether that is visible, and its name.
    levels: HashMap<usize, (usize, bool, String)>,
}

impl Tour {
    pub fn from_environment(directory: &Path) -> Option<Self> {
        let text = std::env::var("SOLAROPT_TOUR").ok()?;
        let mut parts = text.split_whitespace();
        let (start_after, speed) = (parts.next()?.parse().ok()?, parts.next()?.parse::<f64>().ok()? * 100.0);
        let mut points: Vec<[f64; 3]> = Vec::new();
        for part in parts {
            let mut numbers = part.split(',').filter_map(|n| n.trim().parse::<f64>().ok());
            points.push([numbers.next()? * 100.0, numbers.next()? * 100.0, numbers.next()? * 100.0]);
        }
        points.push(*points.first()?);
        let commands = std::env::var("SOLAROPT_TOUR_AT")
            .unwrap_or_default()
            .split(';')
            .filter_map(|c| c.split_once(':').and_then(|(at, command)| Some((at.trim().parse().ok()?, command.trim().to_owned()))))
            .collect();
        let sample: Vec<(f64, f64)> = std::env::var("SOLAROPT_TOUR_SAMPLE")
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|s| s.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
            .collect();
        SAMPLING.store(sample.is_empty(), Ordering::Relaxed);
        let (lines, received) = channel::<String>();
        let path = directory.join("SolarOptimizer.frames.csv");
        std::thread::spawn(move || {
            let Ok(file) = std::fs::File::create(&path) else { return };
            let mut file = std::io::BufWriter::new(file);
            let _ = file.write_all(b"seconds,ms,lap,metres,not_visible,switched\n");
            let mut flushed = Instant::now();
            for line in received {
                let _ = file.write_all(line.as_bytes());
                if flushed.elapsed().as_secs() >= 2 {
                    let _ = file.flush();
                    flushed = Instant::now();
                }
            }
        });
        Some(Self { start_after, speed, points, sample, commands, first: Instant::now(), seen: None, looked: Instant::now(), flight: None, failed: false, directory: directory.to_path_buf(), lines })
    }

    /// Once per frame, on the game thread. `switched`: what `[Bench] Compare` compares and whether it is on.
    pub fn frame(&mut self, ms: f64, switched: &str) {
        let seconds = self.first.elapsed().as_secs_f64();
        if self.failed {
            return;
        }
        if self.flight.is_none() {
            // Looking goes through every object, so not every frame.
            if self.looked.elapsed().as_secs_f64() < 1.0 {
                return;
            }
            self.looked = Instant::now();
            if self.seen.is_none() {
                // SAFETY: this is the game thread.
                if uobject::init().is_ok() && unsafe { !characters().is_empty() } {
                    log!("tour: the character is in the world at {seconds:.1} s");
                    self.seen = Some(Instant::now());
                }
                return;
            }
            if self.seen.is_some_and(|s| s.elapsed().as_secs_f64() < self.start_after) {
                return;
            }
            // SAFETY: this is the game thread.
            match unsafe { self.take_off() } {
                Ok(flight) => {
                    self.flight = Some(flight);
                    STARTED.store(true, Ordering::Release);
                }
                Err(e) => {
                    log!("tour: {e}");
                    self.failed = true;
                    return;
                }
            }
        }
        let Some(flight) = &mut self.flight else { return };
        let total = *flight.lengths.last().unwrap_or(&1.0);
        let way = flight.since.elapsed().as_secs_f64() * self.speed;
        let lap = (way / total) as u64;
        if lap != flight.lap {
            flight.lap = lap;
            log!("tour: lap {lap} at {seconds:.1} s");
        }
        LAP.store(lap + 1, Ordering::Relaxed);
        let way = way % total;
        for (at, command) in &self.commands {
            if flight.before / 100.0 < *at && way / 100.0 >= *at {
                log!("tour: {command}");
                // SAFETY: game thread, see `place`.
                unsafe { flight.execute(command) };
            }
        }
        flight.before = way;
        if !self.sample.is_empty() {
            SAMPLING.store(self.sample.iter().any(|(a, b)| (*a..*b).contains(&(way / 100.0))), Ordering::Relaxed);
        }
        let i = flight.lengths.partition_point(|l| *l <= way).clamp(1, flight.lengths.len() - 1);
        let (from, to) = (self.points[i - 1], self.points[i]);
        let step = (flight.lengths[i] - flight.lengths[i - 1]).max(1.0);
        let done = way - flight.lengths[i - 1];
        let direction = [0, 1, 2].map(|k| (to[k] - from[k]) / step);
        let at = [0, 1, 2].map(|k| (flight.origin[k] + from[k] + direction[k] * done) as f32);
        let velocity = direction.map(|d| (d * self.speed) as f32);
        // SAFETY: game thread; the pawn lives as long as the level it stands in, which the flight doesn't leave.
        let waiting = unsafe {
            place(flight.pawn, flight.set_location, at, velocity);
            flight.watch_levels(seconds, way / 100.0)
        };
        let _ = self.lines.send(format!("{seconds:.4},{ms:.3},{lap},{:.1},{waiting},{switched}\n", way / 100.0));
    }

    /// Finds the character and the engine function that moves it.
    ///
    /// # Safety
    /// Game thread only.
    unsafe fn take_off(&self) -> Result<Flight, String> {
        uobject::init()?;
        const WANTED: [(&str, &str); 4] = [
            ("Actor", "K2_SetActorLocation"),
            ("Actor", "K2_GetActorLocation"),
            ("KismetSystemLibrary", "ExecuteConsoleCommand"),
            ("/Script/Engine", "Default__KismetSystemLibrary"),
        ];
        let mut found = [None; 4];
        // SAFETY: live objects, on the game thread.
        unsafe {
            uobject::for_each_object(|object| {
                let name = object.name();
                if let Some(i) = WANTED.iter().position(|w| w.1 == name) {
                    if !object.outer().is_null() && object.outer().name() == WANTED[i].0 {
                        found[i] = Some(object);
                    }
                }
            });
            let [Some(set_location), Some(get_location), Some(execute), Some(library)] = found else {
                return Err("a function of the engine wasn't found".into());
            };
            for function in [set_location, get_location, execute] {
                let flags = ((function.0 + FUNCTION_FLAGS) as *const u32).read();
                if flags & FUNCTION_NATIVE == 0 {
                    return Err(format!("{} has unexpected flags {flags:#x}", function.name()));
                }
            }
            let pawns = characters();
            for pawn in &pawns {
                log!("tour: character {} ({}) in {}", pawn.name(), pawn.class().name(), pawn.outer().outer().name());
            }
            let pawn = *pawns.first().ok_or("no character in the world")?;
            let mut result = [0f32; 8];
            call(pawn, get_location, result.as_mut_ptr().cast());
            let origin = [result[0] as f64, result[1] as f64, result[2] as f64];
            let own = ((pawn.0 + PAWN_LOCATION) as *const [f32; 3]).read();
            if (0..3).any(|k| (own[k] as f64 - origin[k]).abs() > 500.0) {
                return Err(format!("the character's location isn't where it was expected ({own:?} against {origin:?})"));
            }
            let mut lengths = vec![0.0];
            for pair in self.points.windows(2) {
                let step = (0..3).map(|k| (pair[1][k] - pair[0][k]).powi(2)).sum::<f64>().sqrt();
                lengths.push(lengths[lengths.len() - 1] + step);
            }
            let total = lengths[lengths.len() - 1];
            log!(
                "tour: from {:.0}, {:.0}, {:.0} m; a lap is {:.0} m and {:.1} s",
                origin[0] / 100.0,
                origin[1] / 100.0,
                origin[2] / 100.0,
                total / 100.0,
                total / self.speed
            );
            let world = pawn.outer().outer().0;
            if let Err(e) = write_tiles(world, origin, &self.directory) {
                log!("tour: the list of tiles: {e}");
            }
            Ok(Flight { pawn, set_location, execute, library, world, origin, lengths, since: Instant::now(), lap: 0, before: 0.0, levels: HashMap::new() })
        }
    }
}

/// The player characters that stand in a level.
///
/// # Safety
/// Game thread only, after `uobject::init`.
unsafe fn characters() -> Vec<Object> {
    let mut found = Vec::new();
    // SAFETY: live objects, on the game thread.
    unsafe {
        uobject::for_each_object(|object| {
            let class = object.class();
            if !class.is_null() && class.native_class_name() == "SolarPawn" && !object.name().starts_with("Default__") {
                let level = object.outer();
                if !level.is_null() && level.class().name() == "Level" {
                    found.push(object);
                }
            }
        });
    }
    found
}

impl Flight {
    /// Runs a console command.
    ///
    /// # Safety
    /// Game thread only, while the pawn lives.
    unsafe fn execute(&self, command: &str) {
        let text = ue::wide(command);
        // { UObject* anything in the world, FString { text, length, capacity }, APlayerController* }
        let mut params = [self.pawn.0 as u64, text.as_ptr() as u64, (text.len() as u64) << 32 | text.len() as u64, 0];
        // SAFETY: the parameters of UKismetSystemLibrary::ExecuteConsoleCommand; it copies the text.
        unsafe { call(self.library, self.execute, params.as_mut_ptr().cast()) };
    }

    /// Logs every streaming level that loaded, appeared or went. Returns how many are loaded but not visible.
    ///
    /// # Safety
    /// Game thread only.
    unsafe fn watch_levels(&mut self, seconds: f64, metres: f64) -> usize {
        // SAFETY: the world's own array of its streaming levels.
        unsafe {
            let array = ((self.world + WORLD_STREAMING_LEVELS) as *const usize).read();
            let count = ((self.world + WORLD_STREAMING_LEVELS + 8) as *const i32).read().max(0) as usize;
            let first = self.levels.is_empty();
            let mut waiting = 0;
            let mut changes = String::new();
            for i in 0..count {
                let streaming = (array as *const usize).add(i).read();
                if streaming == 0 {
                    continue;
                }
                let level = ((streaming + STREAMING_LOADED_LEVEL) as *const usize).read();
                let visible = level != 0 && ((level + LEVEL_FLAGS) as *const u8).read() & LEVEL_VISIBLE != 0;
                waiting += (level != 0 && !visible) as usize;
                let known = self.levels.entry(streaming).or_insert((0, false, String::new()));
                if known.0 != level {
                    if known.0 != 0 {
                        let _ = write!(changes, " {}:gone", known.2);
                    }
                    if level != 0 {
                        // The package shows which level of detail it is.
                        let name = Object(level).outer().outer().name();
                        known.2 = name.rsplit('/').next().unwrap_or("").to_owned();
                        let _ = write!(changes, " {}:loaded", known.2);
                    }
                    (known.0, known.1) = (level, false);
                }
                if known.1 != visible {
                    let _ = write!(changes, " {}:{}", known.2, if visible { "visible" } else { "hidden" });
                    known.1 = visible;
                }
            }
            if first {
                log!("tour: {count} streaming levels; now{changes}");
            } else if !changes.is_empty() {
                log!("tour: {seconds:.2} s, {metres:.0} m:{changes}");
            }
            waiting
        }
    }
}

/// The world's tiles (World Composition): where each streamed level is and from how far it loads. For choosing a
/// path. Read carefully, because the layout is only assumed.
fn write_tiles(world: usize, origin: [f64; 3], directory: &Path) -> Result<(), String> {
    const TILE: usize = 0xB0;
    let composition = uobject::read_usize(world + WORLD_COMPOSITION).filter(|p| *p != 0).ok_or("no world composition")?;
    let int = |at: usize| uobject::read::<4>(at).map_or(0, i32::from_le_bytes);
    let float = |at: usize| f32::from_bits(int(at) as u32) as f64 / 100.0;
    let name = |at: usize| {
        let index = int(at) as u32;
        // SAFETY: the block and the entry are checked by the caller's first look at the text.
        if index < 0x200_0000 { unsafe { uobject::name_text(index, int(at + 4) as u32) } } else { String::new() }
    };
    let tiles = (0x28..0x68)
        .step_by(8)
        .find_map(|o| {
            let (array, count) = (uobject::read_usize(composition + o)?, int(composition + o + 8));
            ((10..5000).contains(&count) && uobject::plausible_pointer(array) && name(array).starts_with("/Game/")).then_some((array, count as usize))
        })
        .ok_or("not found in the world composition")?;
    let mut text = format!("# character at {:.0} {:.0} {:.0} m\n# name; centre x y z; half size x y z; distance; enabled; levels of detail\n", origin[0] / 100.0, origin[1] / 100.0, origin[2] / 100.0);
    for i in 0..tiles.1 {
        let tile = tiles.0 + i * TILE;
        let (low, high) = ([0, 4, 8].map(|k| float(tile + 0x30 + k)), [0, 4, 8].map(|k| float(tile + 0x3C + k)));
        let _ = write!(text, "{}", name(tile).rsplit('/').next().unwrap_or(""));
        let _ = write!(text, "; {:.0} {:.0} {:.0}", (low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0, (low[2] + high[2]) / 2.0);
        let _ = write!(text, "; {:.0} {:.0} {:.0}", (high[0] - low[0]) / 2.0, (high[1] - low[1]) / 2.0, (high[2] - low[2]) / 2.0);
        let _ = write!(text, "; {}; {};", int(tile + 0x6C) / 100, int(tile + 0x70) & 0xFF);
        let (details, count) = (uobject::read_usize(tile + 0x90).unwrap_or(0), int(tile + 0x98));
        for k in 0..count.clamp(0, 8) as usize {
            let _ = write!(text, " +{}", int(details + k * 20) / 100);
        }
        text.push('\n');
    }
    std::fs::write(directory.join("SolarOptimizer.tiles.txt"), text).map_err(|e| e.to_string())
}

/// # Safety
/// Game thread; `function` is a function of the object's class and `params` holds its parameters.
unsafe fn call(object: Object, function: Object, params: *mut u8) {
    // SAFETY: see above.
    unsafe {
        let vtable = (object.0 as *const usize).read();
        let process_event = ((vtable + PROCESS_EVENT * 8) as *const usize).read();
        std::mem::transmute::<usize, ProcessEvent>(process_event)(object.0, function.0, params);
    }
}

/// Puts the character somewhere without sweeping or keeping its speed.
///
/// # Safety
/// Game thread; both objects alive.
unsafe fn place(pawn: Object, set_location: Object, at: [f32; 3], velocity: [f32; 3]) {
    // SAFETY: { FVector location, bool sweep, FHitResult, bool teleport, bool result }, sizes read from the function.
    unsafe {
        let size = ((set_location.0 + FUNCTION_PARAMS_SIZE) as *const u16).read() as usize;
        let result = ((set_location.0 + FUNCTION_RETURN_OFFSET) as *const u16).read() as usize;
        let mut params = [0u64; 64];
        if size > 512 || result == 0 || result >= size {
            return;
        }
        let bytes = params.as_mut_ptr().cast::<u8>();
        bytes.cast::<[f32; 3]>().write_unaligned(at);
        bytes.add(result - 1).write(1);
        ((pawn.0 + PAWN_ANCHOR) as *mut [i32; 2]).write([-1, 0]);
        ((pawn.0 + PAWN_LOCATION) as *mut [f32; 3]).write(at);
        ((pawn.0 + PAWN_VELOCITY) as *mut [f32; 3]).write(velocity);
        call(pawn, set_location, bytes);
    }
}
