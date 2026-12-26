# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

A real-time **binaural spatializer audio plugin** written in Rust using the [nih-plug](https://github.com/robbert-vdh/nih-plug) framework. It places a mono or stereo input at a 3D position around the listener's head, inside a simulated room, for headphones. A stereo input becomes two sources, left at `azimuth + width/2` and right at `azimuth − width/2`. Builds as a **VST3 + CLAP** plugin with an egui window. Originally a Georgia Tech "Audio Software Engineering" (ASE) course group project.

`SPATIALIZER.md` explains the algorithm, the measurements behind it and its limits. `AUDIT.md` describes the original version, which no longer exists in the code.

## Branches (important)

- **`main`** / **`retake_and_updates`** — the plugin (VST3/CLAP).
- **`origin/GUI`** — a *separate, heavily divergent* implementation: a standalone `eframe`/`egui` desktop app (`src/main.rs`) for offline file rendering, plus a vendored C `libmysofa-sys` binding and a forked copy of the sofar `reader.rs`/`render.rs`. It is effectively a different project (crate name `proj`, not `ase-project`). Do not assume code/commands are shared across the two branches. The README's `cargo run` instruction and the "GUI ver." demo refer to this branch.

## Build / run / test

**Prerequisites:** just a Rust toolchain (edition 2021, a recent stable: `sofar` 0.3 needs let-chains). **No C toolchain is needed.** (If a CMake error ever appears, check that `sofar` hasn't been pinned back to 0.1.x, which wrapped the C `libmysofa`.)

```shell
# Bundle the VST3 + CLAP plugin (uses nih-plug's xtask; alias defined in .cargo/config.toml)
cargo xtask bundle ase-project --release      # output under target/bundled/

cargo test -p spatializer-engine              # physics, cues, real-time safety (a few seconds)
cargo test --lib                              # plugin parameters and migration of old sessions
cargo test -p spatializer-engine rooms_decay  # a single test by name

# Render a file offline through the engine; all options are listed at the top of the example
cargo run --release -p spatializer-engine --example render -- audio/Melody_mono.wav out.wav az=0..360 room=studio

# Window smoke test (Windows only, opens a window for ~1 s): spawns the window in a parent
# window like a host would, clicks the pad, checks the begin/set/end gesture reaches the host.
cargo test --release -p ase-project editor_smoke -- --ignored --nocapture
# EDITOR_SMOKE_SCREENSHOT=editor.bmp additionally saves what the window drew

# Standalone widget prototype (eframe), and the old rotating-source demo
cargo run -p spatializer-ui --release --example position_widget
cargo run --release --example renderer -- audio/Melody_mono.wav SOFA-data/HRIR_FULL2DEG.sofa
```

Note: `cargo run` without an example does **not** work on `main`: the crate is a `cdylib` without a binary. The first build pulls `nih_plug` from git, so it is slow. The engine is always compiled with optimisation, even in debug builds (see the profile overrides in `Cargo.toml`).

The `sofa_read.py` helper (`pip install sofar`) just inspects a SOFA file's IR/position array shapes; it is not part of the build.

**Installing for a DAW:** copy `target/bundled/ase-project.vst3` (a folder) to `C:\Program Files\Common Files\VST3\` and/or `ase-project.clap` to `...\Common Files\CLAP\`. Close the DAW first — a loaded plugin DLL is locked. On macOS the folders are `~/Library/Audio/Plug-Ins/VST3/` and `~/Library/Audio/Plug-Ins/CLAP/`.

## Architecture

Workspace members: the plugin (root), `engine/` (all signal processing, no plugin dependencies), `ui/` (egui widgets and design tokens for the window, see `UI.md`; talks to the outside only through the `PositionHost` trait) and `xtask/`.

**Plugin (`src/`)** is a thin wrapper. `params.rs` declares the parameters and converts them to engine settings. `lib.rs` feeds audio to the engine, rebuilds the HRTF filters in a background task when *Ears*, *Cue Contrast* or *Ear Size* change, feeds the window's level meter, and translates sessions saved by versions 0.1 and 0.2 (`filter_state`). Parameter `#[id]` strings are stored in sessions: never change them.

**Window (`src/editor.rs`)** implements nih-plug's `Editor` trait directly on **egui-baseview 0.7** (egui 0.36), because `nih_plug_egui` at the pinned commit is on egui 0.31 and the widget crate is on 0.36. It draws the `ui` crate's `PositionPad` (azimuth; the L/R dots show where each channel lands) and `ElevationStrip`, Width and Gain sliders and a level meter. Every change goes through `ParamSetter` begin/set/end. Key capture is off so host shortcuts (space bar) keep working. It does not show the other parameters yet (distance, room, ears, mix mode, ...): those are only in the host's parameter list.

**Engine (`engine/src/`)**, in signal order:
1. `engine.rs`: smooths the controls, works out where each arrival comes from (direct sound, 24 reflections, 16 directions of reverberation; per input channel) and convolves them all in one overlap-save loop with a fixed hop (64 samples at 48 kHz) that is independent of the host's block size.
2. `delay.rs`: delay lines with fractional reads. `room.rs`: image sources, wall losses, source directivity. `late.rs`: feedback delay network.
3. `hrtf.rs`: builds the filter set from the embedded `assets/hrtf.bin` (about 0.1 s, never on the audio thread) and interpolates it per direction (allocation-free). `nearfield.rs`: level changes for close sources. `filter_mix` is the direct sound's filter in *Mix Mode* (trial, off by default): tone kept, mono-safe, no front/back or height; the room then gets a feed with less bass.

Conventions: azimuth is positive to the **left**, x front, y left, z up; angles in degrees at the interface.

**HRIR data:** `engine/assets/hrtf.bin` is generated by `tools/build_hrtf_asset.py` from the KU100 set in `SOFA-data/` and the HUTUBS database (not in the repository). Licences: `engine/assets/README.md`. `SOFA-data/` itself is only used by the tests, the tool and the old examples, not by the plugin.

Rules that the tests enforce: no allocation in `Engine::process`, output independent of block size, non-finite input treated as silence.

### Dead / experimental code (not compiled)

These files are **not** referenced by any `mod` declaration, so they are excluded from the build. They belong to version 0.1:
- `src/lib_ola.rs` — an alternative `process()` that does manual STFT overlap-add FFT convolution (`realfft` + nih-plug's `StftHelper`) instead of sofar's `Renderer`.
- `src/spatializer_efx.rs` — a `SpatializerEfx` helper struct plus a few old `#[test]`s (they render `audio/Melody_mono.wav` to an `output.wav`).

## Known issues / gotchas (read before changing DSP code)

- **Filters must stay short.** A filter's response, including anything before its onset, must fit in three quarters of the FFT. What does not fit wraps around and is heard as distortion that depends on the position within the hop. This is why room colour is a recursive `Shelf` and why the interpolation make-up gain is smoothed over frequency.
- **`clap-validator` reports five failures caused by nih-plug** (saved-state handling, and mono-in/stereo-out declared as an in-place pair). Anything beyond those is ours.
- **Editor scaling:** on Windows/Linux the window is `640×440 × host scale factor` physical px. Hosts that never call `setContentScaleFactor` get a 1.0 frame while baseview draws at the monitor DPI; the layout is responsive, so it just renders smaller. With OpenGL, baseview follows the *process* DPI awareness.
- **Placeholder metadata:** `URL` is a rickroll and `EMAIL`/`VENDOR` are stubs in the `Plugin` impl.
- Several entries in the root `Cargo.toml` (`hrtf`, `cpal`, `criterion`, `rand`, `ringbuf`, ...) are unused; `sofar` is only used by the examples.
