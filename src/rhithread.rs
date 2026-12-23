//! `[Experimental] RHIThread`: gives the renderer's Direct3D calls a thread of their own.
//!
//! Unreal's render thread only records what to draw; the calls into Direct3D happen when the record is played
//! back. The engine can play it back on a separate "RHI thread", and has a console command to turn that on,
//! `r.RHIThread.Enable`. This game's Direct3D 11 renderer never says it supports that, so the command does
//! nothing, and the playback runs on the render thread at the end of each frame: a quarter of that thread's
//! time in the profile.
//!
//! This sets the "supported" flag and then uses the engine's own command. The three flags are globals read by
//! the command's handler, which is found by its code; nothing is changed if that code isn't there exactly once.

use crate::{console, ue};

/// `HandleRHIThreadEnableChanged`, from the comparison of the argument with 2 and 1 to the check of
/// `GRHISupportsRHIThread`.
#[rustfmt::skip]
const HANDLER: &[Option<u8>] = &[
    Some(0x83), Some(0xF8), Some(0x02),                         // cmp eax, 2
    Some(0x0F), Some(0x94), Some(0xC3),                         // sete bl
    Some(0x83), Some(0xF8), Some(0x01),                         // cmp eax, 1
    Some(0x40), Some(0x0F), Some(0x94), Some(0xC7),             // sete dil
    Some(0x40), Some(0x3A), Some(0x3D), None, None, None, None, // cmp dil, [GUseRHIThread]
    Some(0x75), None,                                           // jne
    Some(0x3A), Some(0x1D), None, None, None, None,             // cmp bl, [GUseRHITaskThreads]
    Some(0x74), None,                                           // je
    Some(0x84), Some(0xDB), Some(0x75), None,                   // test bl, bl; jne
    Some(0x40), Some(0x84), Some(0xFF), Some(0x74), None,       // test dil, dil; je
    Some(0x80), Some(0x3D), None, None, None, None, Some(0x00), // cmp byte [GRHISupportsRHIThread], 0
];

/// Turns the RHI thread on. Game thread only: the engine stops and restarts its render thread for this.
pub fn enable() -> Result<String, String> {
    let at = ue::find_code(HANDLER).ok_or("the RHI thread command's code wasn't found")?;
    // SAFETY: the operands of the instructions matched above; they address bytes in the exe's data.
    unsafe {
        let operand = |disp_at: usize, next: usize| {
            let disp = ((at + disp_at) as *const i32).read_unaligned();
            (at + next).wrapping_add_signed(disp as isize) as *mut u8
        };
        let (running, supported) = (operand(16, 20), operand(41, 46));
        if running.read_volatile() != 0 {
            return Ok("already on".into());
        }
        let said = supported.read_volatile();
        supported.write_volatile(1);
        let output = console::exec("r.RHIThread.Enable 1")?;
        if running.read_volatile() == 0 {
            supported.write_volatile(said);
            return Err(format!("the engine didn't start it ({output})"));
        }
        Ok(format!("on (the renderer said it supports it: {})", said != 0))
    }
}
