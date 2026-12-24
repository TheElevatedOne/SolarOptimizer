# SolarOptimizer

![Static Badge](https://img.shields.io/badge/CLAUDE-VIBECODED?style=for-the-badge&logo=claude&label=VIBECODED&labelColor=%23333333&color=%23de7356)

A Solar Ash DLL mod that removes waste from the game's renderer. The default settings change nothing you can
see; cuts that can be seen are presets you turn on.

> [!IMPORTANT]
> Version 0.2.0 is a test version, there is no release yet. **Neither the mod nor its installer has run on Windows
> so far**, and the mod hasn't run on a real 4 GB card. If something goes wrong, the uninstaller takes everything out
> again; please [open an issue](https://github.com/TheElevatedOne/SolarOptimizer/issues) with your
> `SolarOptimizer.log`.
>
> Everything below was measured on one machine: Linux, Proton, DXVK, Ryzen 7 5700X, RX 6750 XT. "4 cores" means the
> same processor with the game limited to 4 of its cores, to stand in for an older one; it is still faster than a
> real one from 2015.

## What the game is

Solar Ash is not Unity. It runs on HeartMonster's fork of **Unreal Engine 4.25**
(`++HeartMonster+jenkins-GamePackage-CL-59588`) on Direct3D 11, so on Linux everything goes through DXVK.
In the test the frame was limited by the processor, not by the graphics card: half the resolution gave 1 %.
That is why the game's graphics settings change so little.

## Features

All fixes together, flying back and forth over the border of an area with 4 cores, 1080p and the highest graphics
settings, switched every lap: **74 → 116 fps**, 1 % lows **31 → 53 fps**, the slowest half second, while the area
loads, **39 → 71 fps**.

- **Cloud readback fix** (`SDFReadback`, on). Every frame the game reads answers from its cloud renderer back
  from the graphics card. The engine's Direct3D 11 code does that in a way that makes the render thread wait
  until the card has finished the whole previous frame, so processor and card take turns. The mod reads the
  same bytes without the wait: **14.0 → 10.6 ms** per frame standing at the first save point of Broken Capital,
  **22.6 → 16.3 ms** while skating (4 cores, 1600x900).
- **Debug name fix** (`DebugNameLookups`, on). For every draw call the renderer looked up the name of each
  shader parameter table in the engine's table of all names, only to have it for an error message. Skipped:
  **10.1 → 9.6 ms**.
  Both fixes together on a roaming route: **13.4 → 9.6 ms** (75 → 104 fps, 4 cores).
- **RHI thread** (`RHIThread`, on). Gives the Direct3D calls a thread of their own, which the engine supports but
  this game never used: **119 → 167 fps** on 16 threads at 1080p Ultra. With 4 cores there is little room for one
  more thread: 112 → 116 fps on average, the slowest half second the same, 1 % lows a little lower (58 → 54).
- **Memory release fix** (`MemoryRelease`, on). While an area loads, the engine gave thousands of memory blocks per
  second back to the system, holding a lock every other thread was waiting for. They are now kept for the next
  request or given back on a separate thread. In the slowest half second of loading: **70 → 85 fps**, with the RHI
  thread **102 fps**.
- **Message polling fix** (`MessagePolling`, on). After an area was unloaded, the game looked for window messages
  once for every deleted object. Now once per millisecond.
- **Cloth fix** (`ClothCooking`, on). When an area with cloth loaded, the cloth library walked in circles over it
  a thousand steps at a time, always with the same result. One cloth near the first save point: **19 → 3 ms** the
  first time and nothing after that. The frame in which its area appears: 30 → 13 ms.
- **File reading fix** (`FileReading`, on). The game's files are encrypted and compressed. The engine decrypts them,
  adds up their checksums and unpacks them with old, slow code: a fifth of all processor time on 4 cores while an
  area loads. Now the processor's own instructions and libdeflate do it, with the same result.
- **Loading wait fix** (`LoadingWait`, on). While the thread that loads the world waited for the disk, it asked over
  and over whether something had arrived. Now it sleeps until something does. Together with the file reading fix, in
  the slowest half second of loading on 4 cores: 63 → 70 fps in one run, 68 → 70 in another, 1 % lows 47 → 55 fps,
  and an area is there half a second earlier. On 16 threads 110 → 117 fps.
- **Loading budget** (`LoadingBudget`, on). While an area arrives, the engine takes up to 5 ms of every frame for
  finishing its objects and up to 5 ms for placing them in the world. At 144 fps a whole frame has 7 ms. Now each is
  a quarter of a usual frame, and never more than the engine's own. In the slowest half second on 16 threads:
  **105 → 116 fps**, and an area is there a tenth of a second later. On 4 cores no difference.
- **Drop log** (`DropLog`, on). A line in the log each time the game slows down for a moment: when, how much, how
  many processor cores the game and other programs were using, and whether an area was loading.
- **Presets** (`[Preset]`, off). `Balanced` and `Performance` cut shadow work and ambient occlusion. They are
  limits, so they never give more than the game's own setting. Balanced: 9.6 → 8.9 ms, Performance another 5 %.
- **`[Upscaler]`** (off). Lowers `r.ScreenPercentage` and turns on temporal anti-aliasing with
  `r.TemporalAA.Upsampling`, so the engine also upsamples to the screen's resolution, then sharpens. For a slow
  graphics card: at 3840x2160, where the card was the limit, half the resolution took 31 % off the frame. The game
  itself uses FXAA. With the temporal kind the character's hair and cloak look rough while moving, and the dots of
  see-through objects get coarser.
- **`[CVars]`.** Any console variable, set as soon as it exists and set again when the game changes it back.
- **Measuring tools.** `[Bench]` switches one change on and off every few seconds and logs both frame times;
  `[Profile]` samples the game's threads and times every ticking class. See [How it was found](#how-it-was-found).

## Installation

### Windows

Windows 10 or later.

1. Download [SolarOptimizer-Install.exe][install] and run it. It finds the game in your Steam or Epic Games folders,
   or asks where it is. The file isn't signed, so Windows may say that it protected your PC: choose **More info →
   Run anyway**.
2. Start the game as always.

To remove the mod, run [SolarOptimizer-Uninstall.exe][uninstall].

### Linux and Steam Deck

1. Run this in a terminal. It finds the game in your Steam libraries:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/TheElevatedOne/SolarOptimizer/main/install.sh | bash
   ```

   For a game that is somewhere else, end the line with `| bash -s -- "/path/to/Solar Ash"`.
2. In Steam, open **Solar Ash → Properties → General** and enter these launch options, so that Proton loads the mod:

   ```text
   WINEDLLOVERRIDES="dxgi=n,b" %command%
   ```

To remove the mod, run the same line with `uninstall.sh` and clear the launch options.

### What the installers do

They copy `dxgi.dll` (the mod) and `SolarOptimizer.toml` (its settings) into `Solar Ash/Solar/Binaries/Win64/`.
Installing a newer version keeps your settings. The game can load only one `dxgi.dll`: if another mod's is there
(ReShade, an FSR mod), it is set aside as `dxgi.dll.before-SolarOptimizer`, and the uninstaller puts it back.

You can also do it by hand: copy [dxgi.dll][dll] and [SolarOptimizer.toml](SolarOptimizer.toml) into that folder. To
remove the mod, delete both and `SolarOptimizer.log`.

Once the game has started, `SolarOptimizer.log` is next to them and says what was changed. Controllers are not
touched, so Steam Input works as without the mod.

[install]: https://github.com/TheElevatedOne/SolarOptimizer/raw/main/download/SolarOptimizer-Install.exe
[uninstall]: https://github.com/TheElevatedOne/SolarOptimizer/raw/main/download/SolarOptimizer-Uninstall.exe
[dll]: https://github.com/TheElevatedOne/SolarOptimizer/raw/main/download/dxgi.dll

## Configuration

`SolarOptimizer.toml`, read when the game starts:

| Section | Key | Default | Description |
|---|---|---|---|
| `General` | `Enabled` | `true` | Turns the whole mod off |
| `General` | `Priority` | `"Console"` | `Console`, `Code` or `Ini`: how firmly values are set. Console beats everything the game sets itself |
| `General` | `Report` | `true` | Writes the report to the log after 900 frames |
| `General` | `DropLog` | `true` | The drop log |
| `Fixes` | `StreamingTimeSlicing` | `true` | Sets `s.LevelStreamingComponentsRegistrationGranularity` to the engine's default 10 (the game has 0). No gain measured |
| `Fixes` | `SDFReadback` | `true` | The cloud readback fix |
| `Fixes` | `DebugNameLookups` | `true` | The debug name fix |
| `Fixes` | `MemoryRelease` | `true` | The memory release fix |
| `Fixes` | `MessagePolling` | `true` | The message polling fix |
| `Fixes` | `ClothCooking` | `true` | The cloth fix |
| `Fixes` | `FileReading` | `true` | The file reading fix |
| `Fixes` | `LoadingWait` | `true` | The loading wait fix |
| `Fixes` | `LoadingBudget` | `true` | The loading budget |
| `Fixes` | `RHIThread` | `true` | The RHI thread. If the picture breaks or the game hangs, turn this one off first |
| `Preset` | `Name` | `"Original"` | `Original`, `Balanced` or `Performance` |
| `Upscaler` | `Enabled` | `false` | Render at a lower resolution and upsample |
| `Upscaler` | `ScreenPercentage` | `77` | Rendered share of the screen's width and height, 50 to 100 |
| `Upscaler` | `Sharpen` | `0.5` | Sharpening after upsampling, 0 to 2 |
| `Console` | `Commands` | `[]` | Console commands run once when the game is up; their output goes to the log |
| `CVars` | any name | | A console variable and the value to keep, for example `"r.VolumetricFog" = 0` |

`[Bench]` and `[Profile]` are for measuring and are explained in the file itself.

## Building

Requirements: Rust with the `x86_64-pc-windows-gnu` target and MinGW-w64. The `Makefile` takes both from a
shared toolchain directory (`TOOLCHAIN`).

```sh
make build      # target/x86_64-pc-windows-gnu/release/SolarOptimizer.dll
make test       # the settings file's tests, on this machine
make install    # copy it into the game as dxgi.dll, with the config if there is none; moves another dxgi.dll aside
make dist       # dist/SolarOptimizer-<version>.zip
make installer  # download/: the mod, and the Windows installer and uninstaller; commit it after a change
```

`tools/run.sh` starts the game for a test without touching your install: a copy of the prefix and save, an
offscreen gamescope, a scripted controller, no sound, and `--slow` for 4 cores and 4 GB of reported video
memory. `tools/profile.py` reads the profiler's output, `tools/decompile.sh` decompiles single functions with
Ghidra.

For hitches while the world loads, the environment variable `SOLAROPT_TOUR` lets the character fly the same path
over and over, so every lap loads the same areas (`tools/run.sh start --env "SOLAROPT_TOUR=5 40 0,0,100 0,130,100"`:
after 5 seconds, 40 m/s, between two points in metres from the start). `[Bench] Compare` then switches with every
lap, and `tools/drops.py` compares the slowest half second, the worst frame and the time lost. See `src/tour.rs`.

`tools/` also holds the scripts used to read the game: `pak.py` (lists and extracts the encrypted pak; the key is
not included, give your own in `SOLAR_PAK_KEY`), `disasm.py` and `xref.py` (disassembly helpers).

## How it works

The DLL is a proxy for `dxgi.dll`: it passes the game's calls on to the real one (DXVK's on Linux). It finds the
engine's console manager by the code its inlined getter compiles to, checks the manager's layout against two of
its functions, and hooks the function the engine calls on the game thread once per frame. No fixed addresses.

The fixes replace entries in the renderer's table of functions or a few bytes of its code. Each place is found
by its code or by a text it uses and checked first; if one isn't found, that fix stays off and the log says so.

## How it was found

The mod's profiler stops each thread 500 times a second and records where it is. In the first profile the
render thread spent 44 % of its time asleep in one place: the read of the cloud answers. With that gone it was
busy 99 % of the time, and the next profile showed the name lookups under the draw calls. `[Bench] Compare`
then measured each change inside one run, because two runs of the same route differ by more than most fixes.
What it found about settings, same spot: all shadows are 18 % of the frame, nearly all of it the sun's
cascades; small shadow casters alone are 7 to 10 %; view distance, fog and distance field AO cost the
processor nothing.

Not affiliated with Heart Machine or Annapurna Interactive.

## License

MIT, see [LICENSE](LICENSE).
