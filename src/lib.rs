//! SolarOptimizer: a Solar Ash mod loaded as `dxgi.dll`.
//!
//! The game is Unreal Engine 4.25 on Direct3D 11. Everything this mod does goes through the engine's console
//! variables: it waits for the console manager, hooks the function the engine calls on the game thread once per
//! frame, and from there sets the fixes, the upscaler's variables and the user's [CVars], and keeps them set.
#![allow(non_snake_case)]

// The settings file has no Windows in it, so its tests run on the build machine (`make test`).
mod config;
// So does what they decide by.
#[cfg(any(windows, test))]
mod budget;
#[cfg(any(windows, test))]
mod drops;

#[cfg(windows)]
mod bench;
#[cfg(windows)]
mod cloth;
#[cfg(windows)]
mod console;
#[cfg(windows)]
mod cvars;
#[cfg(windows)]
mod dump;
#[cfg(windows)]
mod files;
#[cfg(windows)]
mod game;
#[cfg(windows)]
mod loader;
#[cfg(windows)]
mod log;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod messages;
#[cfg(windows)]
mod names;
#[cfg(windows)]
mod pad;
#[cfg(windows)]
mod profile;
#[cfg(windows)]
mod proxy;
#[cfg(windows)]
mod readback;
#[cfg(windows)]
mod rhithread;
#[cfg(windows)]
mod ticks;
#[cfg(windows)]
mod tour;
#[cfg(windows)]
mod ue;
#[cfg(windows)]
mod uobject;
