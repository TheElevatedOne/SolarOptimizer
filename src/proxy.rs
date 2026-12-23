//! The XInput exports. The game loads this DLL as xinput1_3.dll; each call is passed on to the real
//! one from the system folder. If that can't be loaded, controllers read as unplugged and the game
//! still runs.
#![allow(clippy::missing_safety_doc)]

use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
};

use windows::{
    Win32::System::{
        LibraryLoader::{GetProcAddress, LoadLibraryW},
        SystemInformation::GetSystemDirectoryW,
    },
    core::{PCSTR, PCWSTR},
};

const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
/// 0 = not tried yet, 1 = failed.
static MODULE: AtomicUsize = AtomicUsize::new(0);

fn module() -> Option<usize> {
    match MODULE.load(Ordering::Acquire) {
        0 => {}
        1 => return None,
        m => return Some(m),
    }
    let mut dir = [0u16; 260];
    // SAFETY: the buffer is valid for its length.
    let len = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    let mut path: Vec<u16> = dir[..len].to_vec();
    path.extend("\\xinput1_3.dll\0".encode_utf16());
    // SAFETY: the path is null-terminated.
    let loaded = unsafe { LoadLibraryW(PCWSTR(path.as_ptr())) }.map(|m| m.0 as usize).unwrap_or(1);
    MODULE.store(loaded, Ordering::Release);
    (loaded != 1).then_some(loaded)
}

/// Looks up an export of the real DLL by name (a null-terminated string) or by ordinal, once.
fn real(cache: &AtomicUsize, name: Result<&[u8], u16>) -> Option<usize> {
    match cache.load(Ordering::Acquire) {
        0 => {}
        1 => return None,
        f => return Some(f),
    }
    let found = module().and_then(|m| {
        let name = match name {
            Ok(text) => PCSTR(text.as_ptr()),
            Err(ordinal) => PCSTR(ordinal as usize as *const u8),
        };
        // SAFETY: the module is loaded and the name is null-terminated or an ordinal.
        unsafe { GetProcAddress(windows::Win32::Foundation::HMODULE(m as *mut c_void), name) }
            .map(|f| f as usize)
    });
    cache.store(found.unwrap_or(1), Ordering::Release);
    found
}

macro_rules! forward {
    ($export:ident, $name:expr, ($($arg:ident: $ty:ty),*) -> $ret:ty, $fallback:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $export($($arg: $ty),*) -> $ret {
            static CACHE: AtomicUsize = AtomicUsize::new(0);
            match real(&CACHE, $name) {
                // SAFETY: the real export has this signature.
                Some(f) => unsafe {
                    std::mem::transmute::<usize, unsafe extern "system" fn($($ty),*) -> $ret>(f)($($arg),*)
                },
                None => $fallback,
            }
        }
    };
}

forward!(real_XInputGetState, Ok(b"XInputGetState\0"), (user: u32, state: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);

/// Controller 0 is replaced by a scripted pad when SOLAROPT_FAKE_PAD names a file. For testing
/// without touching the keyboard: the file holds "buttons lx ly rx ry lt rt" (buttons in hex, as
/// XINPUT_GAMEPAD.wButtons). Off unless the variable is set.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn proxy_XInputGetState(user: u32, state: *mut c_void) -> u32 {
    if user == 0 {
        if let Some(pad) = fake_pad() {
            // SAFETY: XINPUT_STATE is 16 bytes: packet number, then the gamepad.
            unsafe { std::ptr::copy_nonoverlapping(pad.as_ptr(), state.cast::<u8>(), 16) };
            return 0;
        }
    }
    unsafe { real_XInputGetState(user, state) }
}

fn fake_pad() -> Option<[u8; 16]> {
    use std::sync::{Mutex, OnceLock};
    // The state the game reads. A thread of its own reads the file, so that the game's polling costs the
    // game thread nothing that would show up in a profile.
    static STATE: Mutex<[u8; 16]> = Mutex::new([0; 16]);
    static ENABLED: OnceLock<bool> = OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        let Ok(path) = std::env::var("SOLAROPT_FAKE_PAD") else { return false };
        std::thread::spawn(move || {
            let (mut last, mut packet) = (String::new(), 0u32);
            loop {
                // A read that fails (the file is being replaced) keeps the last state.
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if text != last {
                        packet += 1;
                        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = parse_pad(&text, packet);
                        last = text;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        });
        true
    });
    enabled.then(|| *STATE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// `XINPUT_STATE` from "buttons lx ly rx ry lt rt".
fn parse_pad(text: &str, packet: u32) -> [u8; 16] {
    let f: Vec<&str> = text.split_whitespace().collect();
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
    let buttons = f.first().and_then(|v| u16::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0);
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&packet.to_le_bytes());
    out[4..6].copy_from_slice(&buttons.to_le_bytes());
    out[6] = n(5).clamp(0, 255) as u8;
    out[7] = n(6).clamp(0, 255) as u8;
    for (k, i) in (1..=4).enumerate() {
        out[8 + k * 2..10 + k * 2].copy_from_slice(&(n(i).clamp(-32768, 32767) as i16).to_le_bytes());
    }
    out
}
forward!(proxy_XInputSetState, Ok(b"XInputSetState\0"), (user: u32, vibration: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(real_XInputGetCapabilities, Ok(b"XInputGetCapabilities\0"), (user: u32, flags: u32, caps: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);

#[unsafe(no_mangle)]
pub unsafe extern "system" fn proxy_XInputGetCapabilities(user: u32, flags: u32, caps: *mut c_void) -> u32 {
    if user == 0 && fake_pad().is_some() {
        // XINPUT_CAPABILITIES: Type=gamepad, SubType=gamepad, all buttons and axes present.
        let mut c = [0u8; 20];
        c[0] = 1;
        c[1] = 1;
        c[4..6].copy_from_slice(&0xF3FFu16.to_le_bytes());
        c[6] = 255;
        c[7] = 255;
        for i in 0..4 { c[8 + i * 2..10 + i * 2].copy_from_slice(&0x7FC0u16.to_le_bytes()); }
        // SAFETY: the caller's struct is 20 bytes.
        unsafe { std::ptr::copy_nonoverlapping(c.as_ptr(), caps.cast::<u8>(), 20) };
        return 0;
    }
    unsafe { real_XInputGetCapabilities(user, flags, caps) }
}
forward!(proxy_XInputEnable, Ok(b"XInputEnable\0"), (enable: i32) -> (), ());
forward!(proxy_XInputGetDSoundAudioDeviceGuids, Ok(b"XInputGetDSoundAudioDeviceGuids\0"), (user: u32, render: *mut c_void, capture: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(proxy_XInputGetBatteryInformation, Ok(b"XInputGetBatteryInformation\0"), (user: u32, kind: u8, info: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(proxy_XInputGetKeystroke, Ok(b"XInputGetKeystroke\0"), (user: u32, reserved: u32, keystroke: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(proxy_XInputGetStateEx, Err(100), (user: u32, state: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(proxy_XInputWaitForGuideButton, Err(101), (user: u32, flags: u32, listen: *mut c_void) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(proxy_XInputCancelGuideButtonWait, Err(102), (user: u32) -> u32, ERROR_DEVICE_NOT_CONNECTED);
forward!(proxy_XInputPowerOffController, Err(103), (user: u32) -> u32, ERROR_DEVICE_NOT_CONNECTED);
