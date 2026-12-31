# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**Binaura**, a real-time **binaural spatializer audio plugin** written in Rust using the [nice-plug](https://codeberg.org/RustAudio/nice-plug) framework (the community fork of nih-plug, which the plugin used until 2026-12). It places a mono or stereo input at a 3D position around the listener's head, inside a simulated room, for headphones. A stereo input becomes two sources, left at `azimuth + width/2` and right at `azimuth − width/2`. Builds as a **VST3 + CLAP** plugin with an egui window, on a Mac also as an **Audio Unit** (for Logic and GarageBand). Originally a Georgia Tech "Audio Software Engineering" (ASE) course group project.

`SPATIALIZER.md` explains the algorithm, the measurements behind it and its limits. `AUDIT.md` describes the original version, which no longer exists in the code.

## Repository

- **`origin`** is [Binaura](https://github.com/tangy1227/Binaura), with one branch, **`main`**. The project moved there with its full history on 2026-12-30.
- **`ase-project`**, if that remote is set up, is the [original course repository](https://github.com/tangy1227/ase-project). It is archived: nothing can be pushed to it. Its branch `GUI` is a *separate, heavily divergent* implementation: a standalone `eframe`/`egui` desktop app (`src/main.rs`) for offline file rendering, plus a vendored C `libmysofa-sys` binding and a forked copy of the sofar `reader.rs`/`render.rs`. Do not assume that code or commands are shared with it.

## Build / run / test

**Prerequisites:** a Rust toolchain (edition 2021, a recent stable: `sofar` 0.3 needs let-chains). On a Mac also Apple's command line tools (`xcode-select --install`), because `clap-wrapper`, which makes the Audio Unit, is C++. Windows needs nothing else. (If a CMake error ever appears, check that `sofar` hasn't been pinned back to 0.1.x, which wrapped the C `libmysofa`.)

```shell
# Bundle the VST3 + CLAP plugin (uses nice-plug's xtask; alias defined in .cargo/config.toml), on a Mac also the
# Audio Unit (xtask/src/audio_unit.rs)
cargo xtask bundle binaura --release          # Binaura.* under target/bundled/
# For Apple silicon and Intel Macs at once; needs `rustup target add x86_64-apple-darwin aarch64-apple-darwin`
cargo xtask bundle-universal binaura --release

cargo test -p spatializer-engine              # physics, cues, limiter, real-time safety (a few seconds)
cargo test --lib                              # parameters, old sessions, the whole window with a simulated mouse
cargo test -p spatializer-ui --lib            # what the scope measures, geometry of the pad
cargo test -p spatializer-engine rooms_decay  # a single test by name

# Render a file offline through the engine; all options are listed at the top of the example
cargo run --release -p spatializer-engine --example render -- audio/Melody_mono.wav out.wav az=0..360 room=studio

# Window smoke test (Windows only, opens a window for ~1 s): spawns the window in a parent
# window like a host would, clicks the pad, checks the begin/set/end gesture reaches the host.
cargo test --release -p binaura editor_smoke -- --ignored --nocapture
# EDITOR_SMOKE_SCREENSHOT=editor.bmp additionally saves what the window drew

# Standalone widget prototype (eframe), and the old rotating-source demo
cargo run -p spatializer-ui --release --example position_widget
cargo run --release --example renderer -- audio/Melody_mono.wav SOFA-data/HRIR_FULL2DEG.sofa
```

Note: `cargo run` without an example does **not** work on `main`: the crate is a `cdylib` without a binary. The first build compiles a few hundred crates, so it is slow. The engine is always compiled with optimisation, even in debug builds (see the profile overrides in `Cargo.toml`).

The `sofa_read.py` helper (`pip install sofar`) just inspects a SOFA file's IR/position array shapes; it is not part of the build.

**Installing for a DAW:** copy `target/bundled/Binaura.vst3` (a folder) to `C:\Program Files\Common Files\VST3\` and/or `Binaura.clap` to `...\Common Files\CLAP\`. Close the DAW first — a loaded plugin DLL is locked. On macOS the folders are `~/Library/Audio/Plug-Ins/VST3/`, `.../CLAP/` and, for `Binaura.component`, `.../Components/`. The bundles are only signed ad hoc: fine for copying with `scp`, but a downloaded copy is blocked by macOS until it is signed and notarized.

**Checking it for DAWs:** besides `cargo test`, the last full check (2026-12-28; Mac, and the Windows version for Intel/AMD and for ARM under Wine) used
- `auval -strict -v aufx Spat Gtas` for an installed Audio Unit. It must run in the logged-in desktop session, not over SSH. macOS remembers an Audio Unit's `Info.plist` by its version number.
- [pluginval](https://github.com/Tracktion/pluginval) with `--strictness-level 10`, for the VST3 and the Audio Unit. Faults between threads only show with many repetitions in several processes (`--repeat`, `--skip-gui-tests`). Under Wine its window test never ends: its own window code waits for a function that Wine lacks.
- Steinberg's `validator` (one failure is expected: 1 234 567.8 Hz is refused) and `clap-validator`.

## Architecture

Workspace members: the plugin (root), `engine/` (all signal processing, no plugin dependencies), `ui/` (egui widgets and design tokens for the window, see `UI.md`; talks to the outside only through the `PositionHost` trait) and `xtask/`.

**Plugin (`src/`)** is a thin wrapper. `params.rs` declares the parameters and converts them to engine settings. `lib.rs` feeds audio to the engine and gets new HRTF filters when *Ears*, *Cue Contrast* or *Ear Size* change (`filters.rs`, one thread per instance; the start and an export wait for them, playing does not), hands the signal to the window while that is open (`tap.rs`, lock-free), and translates sessions saved by versions 0.1 and 0.2 (`filter_state`). Parameter `#[id]` strings are stored in sessions: never change them.

**Formats.** The VST3 comes from nice-plug's macro. `clap_entry.rs` replaces its CLAP macro, because a host has to be able to ask for mono and has to hear the latency before the start. The Audio Unit is the CLAP behind `clap-wrapper`, in the same library; `audio_unit.rs` corrects three faults of that converter (tail, main thread, a deadlock) and explains them. Its type `aufx`, subtype `Spat` and manufacturer `Gtas` (`xtask/src/audio_unit.rs`) are stored in Logic's projects: never change them. Pro Tools (AAX) is not supported.

**Window (`src/editor.rs`)** is a `NiceEguiApp` hosted by **nice-plug-egui 0.5.1**, which uses the same egui 0.36 as the widget crate. 880×560 by default; the host can resize it, down to 700×460. The size is kept while the plugin is loaded but not saved with the session. All 20 parameters are in it: the `ui` crate's `PositionPad` (angle = azimuth, radius = distance, L/R markers = stereo width, walls and reflections from the engine's `RoomMap`) and `ElevationStrip`, the controls along the bottom (`controls.rs`), the ears and head behind the *Listener* button, and the A/B switch in the header (the parameter *Bypass*). The padlock next to *Distance* (`distance_lock`, saved with the session but no parameter) makes the pad leave the distance alone. On the right the scope, correlation, meters and the limiter's bar of `ui/src/scope.rs` show what is heard. All explanations are in `src/help.rs`: a short hint, or everything with *Help* on; a control without one fails `every_control_is_explained`. `Layout` decides where everything goes. Every change goes through `ParamSetter` begin/set/end. Key capture is off so host shortcuts (space bar) keep working. See section 4e of `UI.md`.

**Engine (`engine/src/`)**, in signal order:
1. `engine.rs`: smooths the controls, works out where each arrival comes from (direct sound, 24 reflections, 16 directions of reverberation; per input channel) and convolves them all in one overlap-save loop with a fixed hop (64 samples at 48 kHz) that is independent of the host's block size.
2. `delay.rs`: delay lines with fractional reads. `room.rs`: image sources, wall losses, source directivity. `late.rs`: feedback delay network.
3. `hrtf.rs`: builds the filter set from the embedded `assets/hrtf.bin` (about 0.1 s, never on the audio thread) and interpolates it per direction (allocation-free). `nearfield.rs`: level changes for close sources. `filter_mix` is the direct sound's filter in *Mix Mode* (trial, off by default): tone kept, mono-safe, no front/back or height; the room then gets a feed with less bass.
4. Back in `engine.rs`: one gain for direct sound and room (`CLOSEST`) keeps close sources below the input's level. It follows from distance and head only, never from how loud a direction is by itself.
5. `limiter.rs`: a true-peak limiter with look-ahead, at −1 dBTP. The plugin runs it after *Gain*, not the engine; `render` has it as `limit=1`. It delays the sound whether it is on or not.
6. `bypass.rs`: the raw input for A/B and for the host's bypass, delayed by the latency of engine and limiter, with a short fade. Also run by the plugin. The scope and meters come after it.

Conventions: azimuth is positive to the **left**, x front, y left, z up; angles in degrees at the interface.

**HRIR data:** `engine/assets/hrtf.bin` is generated by `tools/build_hrtf_asset.py` from the KU100 set in `SOFA-data/` and the HUTUBS database (not in the repository). Licences: `engine/assets/README.md`. `SOFA-data/` itself is only used by the tests, the tool and the old examples, not by the plugin.

Rules that the tests enforce: no allocation in `Engine::process`, output independent of block size, non-finite input treated as silence.

### Dead / experimental code (not compiled)

These files are **not** referenced by any `mod` declaration, so they are excluded from the build. They belong to version 0.1:
- `src/lib_ola.rs` — an alternative `process()` that does manual STFT overlap-add FFT convolution (`realfft` + nih-plug's `StftHelper`) instead of sofar's `Renderer`.
- `src/spatializer_efx.rs` — a `SpatializerEfx` helper struct plus a few old `#[test]`s (they render `audio/Melody_mono.wav` to an `output.wav`).

## Known issues / gotchas (read before changing DSP code)

- **Filters must stay short.** A filter's response, including anything before its onset, must fit in three quarters of the FFT. What does not fit wraps around and is heard as distortion that depends on the position within the hop. This is why room colour is a recursive `Shelf` and why the interpolation make-up gain is smoothed over frequency. **Never multiply a filter by a bare gain per frequency:** without phase, half of its response lies before the onset. That was audible as a buzz at close range until 2026-12-27. Give it minimum phase first (`MinPhase` and `Fitter` in `hrtf.rs`, as `nearfield.rs` does), and test it at every distance, not only at 1 m.
- **Test with finished music as well.** It has no headroom, unlike the clips in `audio/`. Anything that raises the level by a few dB clips it.
- **`clap-validator` 0.4.1 reports no failures** (35 passed, 9 skipped; on Windows 34 and 10). The five it reported until 2026-12 came from nih-plug.
- **Do not use nice-plug's background tasks** (`BackgroundTask`, `execute_background`). In 0.4.2 all instances share one thread, which ends for good if an instance is deleted while its work is in the queue; deleting the last one then aborts the host. Likewise do not trust `process_mode`: in VST3 it is the previous one. `Pace` in `filters.rs` recognises an export by its speed.
- **Presets in the window** (nice-plug's `set_state`) would need a change in `audio_unit.rs`: its `rescan` assumes that new values only come from a session the host loads.
- **Windows links the C runtime statically** (`.cargo/config.toml`). Without that the plugin does not load on computers without Microsoft's runtime.
- **nice-plug has no maintainer** (its README, 2026-12-18), so its versions are pinned exactly and fixes have to be made here. Open bugs that could matter: on Linux a VST3 window can kill the background thread while it opens (issue 110) or open blank in REAPER (issue 95, fixed in nice-plug-egui 0.6.0, which needs egui 0.37); in FL Studio a window can freeze (issue 109, `fix_frame` below is the reported cure).
- **`cargo update` can break `cargo xtask`** on Rust 1.96: `cargo-platform` 0.3.5 needs 1.97. Go back with `cargo update -p cargo-platform --precise 0.3.3`.
- **Editor size on Windows:** the host's frame starts at 100 %, and nice-plug 0.4.2 drops the window's request for the monitor's scale (its pull request 96, not merged), which would cut off part of the window. `SpatializerApp::fix_frame` asks again once the window is open. Checked under Wine at 100, 125, 150 and 200 % in six kinds of host (without it the window is cut off there), not yet on real Windows. With OpenGL, baseview follows the *process* DPI awareness.
- **The plugin was called "Spatializer" by "Group 1"** (`ase-project.vst3`) until 2026-12-30. Names are in `src/lib.rs` (`NAME`, `VENDOR`; the window's title follows), `xtask/src/audio_unit.rs` and `bundler.toml`. The CLAP id, the VST3 class id and the Audio Unit's codes are still the old ones: projects find the plugin by them, so never change them. With both files installed, a DAW may load either.
- Several entries in the root `Cargo.toml` (`hrtf`, `cpal`, `criterion`, `rand`, `ringbuf`, ...) are unused; `sofar` is only used by the examples.
