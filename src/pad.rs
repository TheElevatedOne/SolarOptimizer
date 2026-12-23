//! A scripted controller for the test rig, so that a run needs no keyboard, mouse or real controller. Off unless
//! the variable SOLAROPT_FAKE_PAD names a file. The file holds "buttons lx ly rx ry lt rt", with the buttons in
//! hex as in XINPUT_GAMEPAD.wButtons.
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::ue;

type GetState = unsafe extern "system" fn(u32, *mut c_void) -> u32;
/// The game imports XInput by ordinal; 2 is XInputGetState.
const GET_STATE: u64 = 2;
static REAL: AtomicUsize = AtomicUsize::new(0);

/// Points the game's import of XInputGetState at the scripted pad. False if no script is asked for.
pub fn install() -> Result<bool, String> {
    if fake_pad().is_none() {
        return Ok(false);
    }
    let slot = ue::import_slot("xinput1_3.dll", GET_STATE).ok_or("the game doesn't import XInputGetState")?;
    // SAFETY: an aligned entry of the exe's import table, which stays loaded.
    REAL.store(unsafe { slot.read_volatile() }, Ordering::Release);
    ue::write_pointer(slot, get_state as GetState as usize).ok_or("the import table can't be written")?;
    Ok(true)
}

unsafe extern "system" fn get_state(user: u32, state: *mut c_void) -> u32 {
    if user == 0 {
        if let Some(pad) = fake_pad() {
            // SAFETY: XINPUT_STATE is 16 bytes: packet number, then the gamepad.
            unsafe { std::ptr::copy_nonoverlapping(pad.as_ptr(), state.cast::<u8>(), 16) };
            return 0;
        }
    }
    // SAFETY: the import's own function, stored before the import was changed.
    unsafe { std::mem::transmute::<usize, GetState>(REAL.load(Ordering::Acquire))(user, state) }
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
