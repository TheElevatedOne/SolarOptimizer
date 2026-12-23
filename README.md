# SolarOptimizer

![Static Badge](https://img.shields.io/badge/CLAUDE-VIBECODED?style=for-the-badge&logo=claude&label=VIBECODED&labelColor=%23333333&color=%23de7356)

A Solar Ash DLL mod. It fixes an engine setting the game ships wrong, keeps any console variable you choose at
your value, and can render the game at a lower resolution with the engine's own temporal upsampling.

> [!IMPORTANT]
> Version 0.1.0 is a restart of the project. The loader, the fix and `[CVars]` use the same code that ran in
> the game on 2026-11-08 (Proton, RX 6750 XT). `[Upscaler]` and the report are new and have not run in the game
> yet. The earlier FSR and frame generation work was dropped: it needed the game's Direct3D 12 renderer, which
> crashes on Proton when a save loads, with or without the mod.

## What the game is

Solar Ash is not Unity. It runs on HeartMonster's fork of **Unreal Engine 4.25**
(`++HeartMonster+jenkins-GamePackage-CL-59588`) on Direct3D 11, so on Linux everything goes through DXVK.
Unreal keeps almost every renderer setting in a console variable, and the shipped game has no console. This mod
is one: it sets variables from a file and keeps them set.

## Features

- **Streaming fix.** The game sets `s.LevelStreamingComponentsRegistrationGranularity=0`, so everything in a
  level that streams in registers within one frame, a hitch each time. The mod sets the engine's default, 10.
- **`[CVars]`.** Any console variable, set as soon as it exists and set again when the game changes it back.
  The log says when a name does not exist or the game refuses the value.
- **`[Upscaler]`** (off by default). Lowers `r.ScreenPercentage` and turns on `r.TemporalAA.Upsampling`, so the
  engine's temporal anti-aliasing also upsamples to the screen's resolution, then sharpens. Direct3D 11, no
  extra files. The game's anti-aliasing has to be on.
- **Report.** Once the game runs, the log lists the variables that decide how much is rendered (resolution
  scale, anti-aliasing, frame limit, shadows, fog) with their values and who set them.

## Installation

1. Copy `xinput1_3.dll` and `SolarOptimizer.toml` into `Solar Ash/Solar/Binaries/Win64/`.
2. On Linux, set the game's Steam launch options, so that Wine loads this file and not its own:

   ```text
   WINEDLLOVERRIDES="xinput1_3=n,b" %command%
   ```

3. Start the game. `SolarOptimizer.log` appears next to the DLL and says what was set.

To remove the mod, delete `xinput1_3.dll`, `SolarOptimizer.toml` and `SolarOptimizer.log`.

## Configuration

`SolarOptimizer.toml`, read when the game starts:

| Section | Key | Default | Description |
|---|---|---|---|
| `General` | `Enabled` | `true` | Turns the whole mod off |
| `General` | `Priority` | `"Console"` | `Console`, `Code` or `Ini`: how firmly values are set. Console beats everything the game sets itself |
| `General` | `Report` | `true` | Writes the report to the log after 900 frames |
| `Fixes` | `StreamingTimeSlicing` | `true` | The streaming fix |
| `Upscaler` | `Enabled` | `false` | Render at a lower resolution and upsample |
| `Upscaler` | `ScreenPercentage` | `77` | Rendered share of the screen's width and height, 50 to 100 |
| `Upscaler` | `Sharpen` | `0.5` | Sharpening after upsampling, 0 to 2 |
| `CVars` | any name | | A console variable and the value to keep, for example `"r.VolumetricFog" = 0` |

## Building

Requirements: Rust with the `x86_64-pc-windows-gnu` target and MinGW-w64. The `Makefile` takes both from a
shared toolchain directory (`TOOLCHAIN`).

```sh
make build      # target/x86_64-pc-windows-gnu/release/SolarOptimizer.dll
make test       # the settings file's tests, on this machine
make install    # copy it into the game as xinput1_3.dll, with the config if there is none
make dist       # dist/SolarOptimizer-<version>.zip
```

`tools/` holds the scripts used to read the game: `pak.py` (lists and extracts the encrypted pak; the key is
not included, give your own in `SOLAR_PAK_KEY`), `disasm.py` and `xref.py` (disassembly helpers).

## How it works

The DLL is a proxy for `xinput1_3.dll`: it passes the game's controller calls on to the real one. It finds the
engine's console manager by the code its inlined getter compiles to, checks the manager's layout against two of
its functions, and hooks the function the engine calls on the game thread once per frame. No fixed addresses.

Not affiliated with Heart Machine or Annapurna Interactive.
