# Changelog

## 0.2.0 (unreleased)

The first fixes in the game's own code, and the tools that found them. All of them together on 4 cores, 1080p, highest
graphics settings, flying over the border of an area, switched every lap: 74 to 116 fps, 1 % lows 31 to 53 fps, the
slowest half second 39 to 71 fps.

- Installers and uninstallers: `SolarOptimizer-Install.exe` and `SolarOptimizer-Uninstall.exe` for Windows, `install.sh`
  and `uninstall.sh` for Linux and the Steam Deck. They find the game, keep your settings, and set another mod's
  `dxgi.dll` aside until this one is removed.
- Fix `SDFReadback` (on by default): every frame the game reads answers from its cloud renderer back from the
  graphics card, and on Direct3D 11 the engine made the render thread wait for the card to finish the whole
  previous frame to do it. The same bytes are now read without the wait. Measured by switching it on and off
  every 4 seconds in one run, 1600x900: 22.6 to 16.3 ms per frame while skating (4 cores), 14.0 to 10.6 ms
  standing (4 cores), 11.9 to 9.3 ms standing (16 threads). Checked against the engine's own read: 8400 reads,
  none differed.
- Fix `DebugNameLookups` (on by default): for every draw call the Direct3D 11 renderer turned the name of each
  shader parameter table from text into an engine name (measure, hash, search the table of all names under a
  lock), only to have it for an error message. Those seven calls are skipped. 10.1 to 9.6 ms per frame (-5 %)
  standing, 4 cores; same picture.
- The mod is now `dxgi.dll` instead of `xinput1_3.dll`, because an XInput proxy stops controllers from working
  through Steam Input. The launch option on Linux changes to `WINEDLLOVERRIDES="dxgi=n,b" %command%`.
  `make install` moves another mod's `dxgi.dll` and this mod's old files aside.
- `[Upscaler]` now really upsamples. It left the game's FXAA on, and the engine only upsamples with temporal
  anti-aliasing, so the smaller picture was just stretched.
- `[Preset] Name`: "Balanced" and "Performance", visible cuts as limits on top of the game's own setting
  (shadow casters by size, shadow distance, cascades, ambient occlusion). Measured standing, 4 cores:
  Balanced 9.6 to 8.9 ms, Performance another 5 %.
- Fix `RHIThread` (on by default): gives the renderer's Direct3D calls their own thread, which the engine can
  do but this game never switched on. Two things made it useless and are fixed with it: the cloud answers are
  read without waiting for that thread, and last frame's occlusion results are fetched without stopping it.
  Flying over the border of an area, 1080p Ultra, 16 threads, switched every lap: 119 to 167 fps, and 84 to
  102 fps in the slowest half second, while the area loads. On 4 cores 112 to 116 fps on average, the slowest half
  second unchanged, 1 % lows 58 to 54 fps.
- Fix `MemoryRelease` (on by default), against drops while an area loads: the engine's memory allocator gave
  every freed block back to the system while holding the one lock all threads need for memory, over ten thousand
  times a second during loading. Freed blocks are now kept for a second for the next request, and the rest is
  given back by a thread of its own. Same flight: 70 to 85 fps in the slowest half second, worst frame 41 to
  31 ms. On 4 cores 68 to 71 fps in the slowest half second, the average unchanged.
- Fix `MessagePolling` (on by default), against drops after an area was unloaded: for every object the garbage
  collector deletes, the game thread also looked for messages to its window. Now once per millisecond. The
  worst frame of an unload: 36 to 31 ms.
- Fix `ClothCooking` (on by default), against a stutter each time an area with cloth loads: the cloth library
  looks for the way over the cloth from every point to where it is fixed, and some of these searches went in
  circles until step 1000. They now end at the first repeat, and the result of a cloth is kept for the next time.
  One cloth near the first save point took 19 ms, now 3 ms and after that 0.04 ms; the frame in which its area
  appears 30 to 13 ms. Checked against the library's own result for 10 cloths: bit for bit the same.
- Fix `FileReading` (on by default): while an area loads, hundreds of megabytes of the game's files are decrypted,
  compared with their checksums and unpacked, a fifth of all processor time on 4 cores. The engine decrypts and adds
  up checksums with tables and unpacks with an old zlib. Now the processor's AES and checksum instructions and
  libdeflate do it. The game's own check of the checksums stays as it is.
- Fix `LoadingWait` (on by default): the thread that loads the world kept asking whether the disk had answered, two
  thirds of a processor core for nothing. Now it sleeps in the engine's own wait function. Both together on 4 cores:
  63 to 70 fps in the slowest half second in one run, 68 to 70 in another, 1 % lows 47 to 55 fps, and an area is
  there half a second earlier. On 16 threads 110 to 117 fps in the slowest half second.
- Fix `LoadingBudget` (on by default), against the drop of a second while an area arrives at high frame rates: the
  engine takes up to 5 ms of every frame for finishing its objects and up to 5 ms for placing them, however short the
  frame is. Now each is a quarter of a usual frame, at least 1.5 ms and never more than the engine's own.
  Slowest half second on 16 threads 105 to 116 fps, 1 % lows 81 to 90 fps, an area is there 0.1 s later; on 4 cores
  no difference.
- `[General] DropLog` (on by default): a line in the log for every drop, with the processor cores the game and other
  programs were using meanwhile and how much of the game's files was unpacked.
- `[Console] Commands`.
- `[Bench] Compare`: switches one fix or console variable on and off in turns and logs both frame times. Names
  joined with `+` are switched together.
- `[Profile]`: a sampling profiler inside the mod. Call stacks of the busiest threads go to
  `SolarOptimizer.profile.txt`; every actor's and component's tick is timed by class into
  `SolarOptimizer.ticks.txt`; `Dump` writes the engine's classes and functions with their code addresses.
- `[Bench]`: frame-time statistics in the log, and `Uncap` for no frame limit and no vsync.
- `tools/run.sh`: a test rig that runs the game offscreen from a directory of links, in its own prefix with a
  copy of the save, driven by a scripted controller; `--slow` pins it to four cores and shows the game only four.
  The first 4-core numbers in this list (cloud readback, debug names, presets) are from before the latter: the game
  still saw 16 and started a worker thread for each.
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
