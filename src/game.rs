//! The part that runs inside the game: start-up, the frame hook and the report.
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::{Mutex, atomic::Ordering},
};

use windows::Win32::{
    Foundation::HMODULE,
    System::{Environment::GetCommandLineW, LibraryLoader::GetModuleFileNameW},
};

use crate::{
    bench::Bench,
    budget::Budget,
    cloth,
    config::{self, Config},
    console,
    cvars::Pinned,
    drops, dump, files, loader, log, memory, messages, names, pad, profile, proxy, readback, rhithread, tour::Tour, ue,
};

const DLL_PROCESS_ATTACH: u32 = 1;
/// The report waits until the game has drawn this many frames: by then its own settings are applied.
const REPORT_AT_FRAME: u64 = 900;
/// When the RHI thread starts and the console commands run: the engine is up, the title screen shows.
const COMMANDS_AT_FRAME: u64 = 600;

/// What the report lists: the variables that decide how much the game renders.
const REPORTED: &[&str] = &[
    "r.ScreenPercentage",
    "r.TemporalAA.Upsampling",
    "r.DefaultFeature.AntiAliasing",
    "r.PostProcessAAQuality",
    "r.TemporalAASamples",
    "r.Tonemapper.Sharpen",
    "r.DynamicRes.OperationMode",
    "sg.ResolutionQuality",
    "t.MaxFPS",
    "r.VSync",
    "s.LevelStreamingComponentsRegistrationGranularity",
    "r.DistanceFieldAO",
    "r.VolumetricFog",
    "r.Shadow.MaxResolution",
    "r.Streaming.PoolSize",
];

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        // The loader lock is held here: only start a thread.
        profile::watch_thread_names();
        let dir = module_dir(module);
        std::thread::spawn(move || run(&dir));
    }
    1
}

struct State {
    frame: u64,
    pinned: Pinned,
    budget: Option<Budget>,
    report: bool,
    bench: Bench,
    tour: Option<Tour>,
    directory: PathBuf,
    rhi_thread: bool,
    commands: Vec<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn module_dir(module: HMODULE) -> PathBuf {
    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer is valid for its length.
    let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn command_line() -> String {
    // SAFETY: the process's command line, a NUL-terminated string that lives as long as the process.
    unsafe { GetCommandLineW().to_string().unwrap_or_default() }
}

fn run(dir: &Path) {
    log::init(&dir.join("SolarOptimizer.log"));
    std::panic::set_hook(Box::new(|info| log!("error: {info}")));
    log!("SolarOptimizer {}, in front of {}", env!("CARGO_PKG_VERSION"), proxy::real_path().display());
    match pad::install() {
        Ok(true) => log!("controller 1 is the script in SOLAROPT_FAKE_PAD"),
        Ok(false) => {}
        Err(e) => log!("scripted controller: {e}"),
    }

    let (config, problem) = Config::load(&dir.join("SolarOptimizer.toml"));
    if let Some(problem) = problem {
        log!("{problem}");
    }
    if !config.general.enabled {
        log!("disabled in the config");
        return;
    }
    if command_line().to_ascii_lowercase().contains("-dx12") {
        log!("warning: started with -dx12. The game's Direct3D 12 renderer crashes on Proton when a save loads; remove it.");
    }

    if config.fixes.sdf_readback {
        // The renderer's vtable is patched before the renderer exists, so the first frame already uses it.
        if let Err(e) = readback::install(std::env::var_os("SOLAROPT_VERIFY_READBACK").is_some()) {
            log!("SDF readback: not fixed: {e}");
        }
    }

    if config.fixes.memory_release {
        if let Err(e) = memory::install() {
            log!("memory release: left as it is: {e}");
        }
    }
    if config.fixes.message_polling {
        if let Err(e) = messages::install() {
            log!("message polling: left as it is: {e}");
        }
    }
    if config.fixes.cloth_cooking {
        if let Err(e) = cloth::install(std::env::var_os("SOLAROPT_VERIFY_CLOTH").is_some()) {
            log!("cloth cooking: left as it is: {e}");
        }
    }
    if config.fixes.file_reading {
        files::install();
    }
    if config.fixes.loading_wait {
        if let Err(e) = loader::install() {
            log!("loading thread: left as it is: {e}");
        }
    }
    if config.fixes.debug_name_lookups {
        if let Err(e) = names::install() {
            log!("debug name lookups: left in: {e}");
        }
    }
    if config.fixes.rhi_thread || config.bench.compare.iter().any(|c| c.trim().eq_ignore_ascii_case("RHIThread")) {
        if let Err(e) = rhithread::install() {
            log!("RHI thread: query results not hooked, the thread will gain little: {e}");
        }
    }

    let priority = match config.general.priority.to_ascii_lowercase().as_str() {
        "ini" => ue::SET_BY_SYSTEM_SETTINGS_INI,
        "code" => ue::SET_BY_CODE,
        "console" => ue::SET_BY_CONSOLE,
        other => {
            log!("unknown Priority \"{other}\", using Console");
            ue::SET_BY_CONSOLE
        }
    };

    let mut values = Vec::new();
    if config.fixes.streaming_time_slicing {
        values.push(("s.LevelStreamingComponentsRegistrationGranularity".to_string(), "10".to_string()));
    }
    let upscaler = config.upscaler.cvars();
    if !upscaler.is_empty() {
        log!("upscaler: the engine's temporal upsampling from {}% of the screen", upscaler[1].1);
    }
    values.extend(upscaler);
    values.extend(config.bench.cvars());
    // The user's own values come last, so they win over a fix or the upscaler for the same variable.
    for (name, value) in &config.cvars {
        values.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        values.push((name.clone(), config::value_text(value)));
    }
    let limits = config.preset.limits().unwrap_or_else(|| {
        log!("[Preset] Name = \"{}\": no such preset (Original, Balanced, Performance); nothing applied", config.preset.name);
        Vec::new()
    });
    if !limits.is_empty() {
        log!("preset {}", config.preset.name);
    }
    let count = values.len() + limits.len();

    let singleton = match ue::find_singleton() {
        Ok(s) => s,
        Err(e) => {
            log!("error: {e}. The mod does nothing.");
            return;
        }
    };
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(State {
        frame: 0,
        budget: config.fixes.loading_budget.then(|| Budget::new(&values.iter().map(|v| v.0.clone()).collect::<Vec<_>>(), priority)),
        pinned: Pinned::new(values, limits, priority),
        report: config.general.report,
        bench: Bench::new(&config.bench),
        tour: Tour::from_environment(dir),
        directory: dir.to_path_buf(),
        rhi_thread: config.fixes.rhi_thread,
        commands: config.console.commands.clone(),
    });
    match ue::hook(singleton, on_frame) {
        Ok(()) => log!("hooked the frame update; {count} console variables to keep"),
        Err(e) => {
            log!("error: {e}. The mod does nothing.");
            return;
        }
    }
    if config.general.drop_log {
        drops::start();
    }
    if config.profile.enabled {
        let (settings, dir) = (config.profile.clone(), dir.to_path_buf());
        std::thread::spawn(move || profile::run(settings, &dir));
    }
}

/// Runs on the game thread once per frame.
fn on_frame() {
    let mut guard = match STATE.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    let Some(state) = guard.as_mut() else { return };
    let ms = state.bench.frame();
    if ms.is_none() && state.frame > 0 {
        return;
    }
    if state.frame == 0 {
        // SAFETY: no arguments, no failure.
        profile::GAME_THREAD.store(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
    }
    profile::FRAMES.fetch_add(1, Ordering::Relaxed);
    if dump::REQUESTED.swap(false, Ordering::AcqRel) {
        // SAFETY: this is the game thread.
        unsafe { dump::write(&state.directory) };
    }
    state.frame += 1;
    state.pinned.tick(state.frame);
    if let Some(ms) = ms {
        drops::frame(ms);
        if let Some(budget) = &mut state.budget {
            budget.frame(state.frame, ms);
        }
    }
    if state.bench.enabled() && state.frame % 3000 == 0 {
        if let Some((direct, fast, waited)) = readback::counts() {
            log!("SDF readback: {direct} reads from memory, {fast} from a finished copy, {waited} the engine's way");
        }
        if std::env::var_os("SOLAROPT_LOCK_STATS").is_some() {
            log!("structured buffer locks after {} frames: {}", state.frame, readback::kinds());
        }
        let (asked, looked) = messages::counts();
        if asked > 0 {
            log!("message polling: asked {asked} times, looked {looked} times");
        }
        let (decrypted, unpacked, left) = files::counts();
        log!("files: {} MB decrypted, {} MB unpacked, {left} blocks left to zlib", decrypted >> 20, unpacked >> 20);
        let (rounds, waits) = loader::counts();
        log!("loading thread: {rounds} rounds, waited for data {waits} times");
        let (made, known) = cloth::counts();
        if made > 0 {
            log!("cloth cooking: {made} cloths, {known} of them known already");
        }
        if rhithread::asked() > 0 {
            log!("RHI thread: {} query results fetched without stopping it", rhithread::asked());
        }
    }
    rhithread::poll();
    if let (Some(tour), Some(ms)) = (&mut state.tour, ms) {
        tour.frame(ms, &state.bench.switched());
    }
    if state.frame == COMMANDS_AT_FRAME {
        if state.rhi_thread {
            rhithread::request(true);
        }
        for command in &state.commands {
            match console::exec(command) {
                Ok(output) => log!("> {command}{}{output}", if output.is_empty() { "" } else { ": " }),
                Err(e) => log!("> {command}: not run: {e}"),
            }
        }
    }
    if state.report && state.frame == REPORT_AT_FRAME {
        report();
    }
}

fn report() {
    log!("report after {REPORT_AT_FRAME} frames (value, and who set it last):");
    for name in REPORTED {
        match ue::CVar::find(&ue::wide(name)) {
            Some(cvar) => log!("  {name} = {} ({})", cvar.get_float(), set_by_name(cvar.set_by())),
            None => log!("  {name}: not in this game"),
        }
    }
}

/// `EConsoleVariableFlags::ECVF_SetBy*`, as the engine names them.
fn set_by_name(set_by: u32) -> &'static str {
    match set_by >> 24 {
        0x00 => "constructor",
        0x01 => "scalability",
        0x02 => "game setting",
        0x03 => "project setting",
        0x04 => "system settings ini",
        0x05 => "device profile",
        0x06 => "console variables ini",
        0x07 => "command line",
        0x08 => "code",
        0x09 => "console",
        _ => "unknown",
    }
}
