//! `[Fixes] DebugNameLookups`: takes a text lookup out of every draw call.
//!
//! Before a draw the Direct3D 11 renderer binds the textures, samplers and buffers of each shader parameter
//! table. The functions that do it take the table's name along, to have it for the error message "Null SRV
//! (resource %d bind %d) on UB Layout %s". In this engine version the name is kept as text, and the code turns
//! it into an `FName` on every call: the text is measured, hashed and looked up in the engine's table of all
//! names, under a lock. That happens several times per draw call, thousands of times per frame, and was 7 %
//! of the render thread in the profile. The name is used for nothing but that message.
//!
//! Each of those calls is replaced by "the name is None", which fits in the five bytes of the call. The
//! places are found by their code: the name's text pointer is unpacked the same way in all of them, the call
//! goes to the same function, and one of them is in the function that holds the "Null UAV" message.

use std::sync::Mutex;

use crate::{log, ue};

const ANCHOR: &str = "Null UAV (resource %d bind %d) on UB Layout %s";
/// `sar rdx, 1; add rdx, rax; jmp +7; lea rdx, [rip + x]`: a frozen text pointer made usable, or the empty text.
const HEAD: [u8; 11] = [0x48, 0xD1, 0xFA, 0x48, 0x03, 0xD0, 0xEB, 0x07, 0x48, 0x8D, 0x15];
/// `mov r8d, 1`: "add the name if it isn't there".
const ADD: [u8; 6] = [0x41, 0xB8, 0x01, 0x00, 0x00, 0x00];
/// `and qword ptr [rcx], 0; nop`: the name the call would have written to `[rcx]` is None.
const PATCH: [u8; 5] = [0x48, 0x83, 0x21, 0x00, 0x90];

/// The calls and the bytes that were there.
static SITES: Mutex<Vec<(usize, [u8; 5])>> = Mutex::new(Vec::new());

/// The address of every such call, and the function they all call.
fn find() -> Result<Vec<usize>, String> {
    let (text, code) = ue::section_bytes(b".text").ok_or("no .text section")?;
    let mut sites = Vec::new();
    let mut targets = Vec::new();
    for i in 0..code.len().saturating_sub(48) {
        if code[i..i + HEAD.len()] != HEAD {
            continue;
        }
        let mut at = i + HEAD.len() + 4;
        if code[at..at + ADD.len()] == ADD {
            at += ADD.len();
        }
        // lea rcx, [rsp + x], with a short or a long x; after the call the name is read from the same place.
        let (slot, reload): (&[u8], [u8; 4]) = match code[at..at + 4] {
            [0x48, 0x8D, 0x4C, 0x24] => (&code[at + 4..at + 5], [0x48, 0x8B, 0x44, 0x24]),
            [0x48, 0x8D, 0x8C, 0x24] => (&code[at + 4..at + 8], [0x48, 0x8B, 0x84, 0x24]),
            _ => continue,
        };
        let call = at + 4 + slot.len();
        let after = call + 5;
        if code[call] != 0xE8 || code[after..after + 4] != reload || &code[after + 4..after + 4 + slot.len()] != slot {
            continue;
        }
        let displacement = i32::from_le_bytes(code[call + 1..call + 5].try_into().unwrap());
        sites.push(text + call);
        targets.push((text + after).wrapping_add_signed(displacement as isize));
    }
    if sites.len() < 3 || targets.iter().any(|t| *t != targets[0]) {
        return Err(format!("{} places found, or they don't call the same function", sites.len()));
    }
    // One of them has to be in the function with the message that uses the name.
    let message = ue::find_wide_string(ANCHOR).ok_or("the \"Null UAV\" message isn't in the exe")?;
    let in_anchor = ue::lea_references(message).into_iter().filter_map(ue::function_start).any(|start| {
        let end = ue::function_end(start).unwrap_or(start);
        sites.iter().any(|site| (start..end).contains(site))
    });
    if !in_anchor {
        return Err("none of the places is in the function with the \"Null UAV\" message".into());
    }
    Ok(sites)
}

pub fn install() -> Result<(), String> {
    let found = find()?;
    let mut sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
    for site in &found {
        // SAFETY: five bytes of a call instruction in the exe's code, checked in `find`.
        let original: [u8; 5] = unsafe { std::slice::from_raw_parts(*site as *const u8, 5) }.try_into().unwrap();
        sites.push((*site, original));
    }
    drop(sites);
    if !set_enabled(true) {
        return Err("couldn't write to the exe's code".into());
    }
    log!("debug name lookups: taken out of {} places", found.len());
    Ok(())
}

/// Puts the patch in or the game's own bytes back. Only `[Bench] Compare` switches it while the game renders.
pub fn set_enabled(enabled: bool) -> bool {
    let sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
    sites.iter().all(|(site, original)| ue::write_code(*site, if enabled { &PATCH } else { original }))
}
