# Changelog

## 0.2.0 (unreleased)

Tools for finding out where the game's time goes. Nothing in the default config changes.

- `[Profile]`: a sampling profiler inside the mod. Call stacks of the busiest threads go to
  `SolarOptimizer.profile.txt`; every actor's and component's tick is timed by class into
  `SolarOptimizer.ticks.txt`; `Dump` writes the engine's classes and functions with their code addresses.
- `[Bench]`: frame-time statistics in the log, and `Uncap` for no frame limit and no vsync.
- `tools/run.sh`: a test rig that runs the game offscreen from a directory of links, in its own prefix with a
  copy of the save, driven by a scripted controller; `--slow` pins it to four cores.
- `tools/profile.py`, `mknames.py`, `func.py`, `perftop.py`, `summary.py`: reading the results.
- 0.1.0 ran in the game for the first time (2026-12-23): hook, streaming fix, `[CVars]` and the report work.

## 0.1.0 (unreleased)

The project was restarted from the beginning. This version is the first step: only what Direct3D 11 can do.

- Loads as `xinput1_3.dll`, finds the engine's console manager without fixed addresses.
- Fix: level streaming registers components over several frames (`StreamingTimeSlicing`).
- `[CVars]`: any console variable kept at a chosen value.
- `[Upscaler]`: lower render resolution with the engine's temporal upsampling and sharpening (new, untested).
- Report of the performance-relevant console variables in the log (new, untested).
- Removed from the earlier 0.2.0: FSR upscaling and frame generation (needed Direct3D 12, which crashes on
  Proton), the bench, the toggle hotkeys.
