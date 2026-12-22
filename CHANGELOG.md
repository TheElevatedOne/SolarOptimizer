# Changelog

## 0.1.0 (unreleased)

The project was restarted from the beginning. This version is the first step: only what Direct3D 11 can do.

- Loads as `xinput1_3.dll`, finds the engine's console manager without fixed addresses.
- Fix: level streaming registers components over several frames (`StreamingTimeSlicing`).
- `[CVars]`: any console variable kept at a chosen value.
- `[Upscaler]`: lower render resolution with the engine's temporal upsampling and sharpening (new, untested).
- Report of the performance-relevant console variables in the log (new, untested).
- Removed from the earlier 0.2.0: FSR upscaling and frame generation (needed Direct3D 12, which crashes on
  Proton), the bench, the toggle hotkeys.
