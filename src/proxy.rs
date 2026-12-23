//! The DXGI exports. The game loads this DLL as dxgi.dll; each call is passed on to the real one from the system
//! folder, which on Linux is DXVK's. Controllers are left alone: a proxy for xinput1_3.dll gets in the way of
//! Steam Input.
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

use std::{
    ffi::c_void,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use windows::{
    Win32::{
        Foundation::HMODULE,
        System::{
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            SystemInformation::GetSystemDirectoryW,
        },
    },
    core::{PCSTR, PCWSTR},
};

const DXGI_ERROR_UNSUPPORTED: usize = 0x887A_0004;
/// 0 = not tried yet, 1 = failed.
static MODULE: AtomicUsize = AtomicUsize::new(0);

/// Where the real DLL is.
pub fn real_path() -> PathBuf {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is valid for its length.
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buffer[..length.min(buffer.len())])).join("dxgi.dll")
}

fn module() -> Option<usize> {
    match MODULE.load(Ordering::Acquire) {
        0 => {}
        1 => return None,
        m => return Some(m),
    }
    let path: Vec<u16> = real_path().to_string_lossy().encode_utf16().chain([0]).collect();
    // SAFETY: the path is null-terminated.
    let loaded = unsafe { LoadLibraryW(PCWSTR(path.as_ptr())) }.map(|m| m.0 as usize).unwrap_or(1);
    MODULE.store(loaded, Ordering::Release);
    (loaded != 1).then_some(loaded)
}

/// Looks up an export of the real DLL once. `name` is null-terminated.
fn real(cache: &AtomicUsize, name: &str) -> Option<usize> {
    match cache.load(Ordering::Acquire) {
        0 => {}
        1 => return None,
        f => return Some(f),
    }
    // SAFETY: the module is loaded and the name is null-terminated.
    let found = module()
        .and_then(|m| unsafe { GetProcAddress(HMODULE(m as *mut c_void), PCSTR(name.as_ptr())) })
        .map(|f| f as usize);
    cache.store(found.unwrap_or(1), Ordering::Release);
    found
}

/// Each export passes on eight integer or pointer arguments, more than any of these functions takes. The ones a
/// function doesn't take are whatever the registers and the caller's stack hold, and the real one ignores them.
macro_rules! forward {
    ($($export:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $export(
            a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize,
        ) -> usize {
            type Export = unsafe extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
            static CACHE: AtomicUsize = AtomicUsize::new(0);
            match real(&CACHE, concat!(stringify!($export), "\0")) {
                // SAFETY: the real export, with the caller's own arguments.
                Some(function) => unsafe { std::mem::transmute::<usize, Export>(function)(a, b, c, d, e, f, g, h) },
                None => DXGI_ERROR_UNSUPPORTED,
            }
        }
    )*};
}

// The game imports the first two and DXVK's d3d11.dll the second. The rest is there for Windows, whose d3d11.dll
// imports several of the undocumented ones and gets this DLL for them, because it is already loaded.
forward! {
    CreateDXGIFactory
    CreateDXGIFactory1
    CreateDXGIFactory2
    DXGIGetDebugInterface1
    DXGIDeclareAdapterRemovalSupport
    DXGIDisableVBlankVirtualization
    DXGIDumpJournal
    DXGIReportAdapterConfiguration
    DXGID3D10CreateDevice
    DXGID3D10CreateLayeredDevice
    DXGID3D10GetLayeredDeviceSize
    DXGID3D10RegisterLayers
    ApplyCompatResolutionQuirking
    CompatString
    CompatValue
    SetAppCompatStringPointer
    UpdateHMDEmulationStatus
    PIXBeginCapture
    PIXEndCapture
    PIXGetCaptureState
}
