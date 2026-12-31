# Binaura

An audio plugin that places a sound anywhere around your head, for headphones. It works out what each of your ears would
hear from that direction and distance, inside a simulated room. VST3 and CLAP, on a Mac also Audio Unit. Written in Rust.

![The plugin window: the source around the head on the left, what each ear gets on the right](fig/window.png)

## What it does

- **Position:** drag the sound around the head, or above and below it, from 20 cm to 20 m away. Movement can be automated.
- **Stereo:** the left and right channel are two sources, up to 180° apart. Mono tracks work too.
- **Rooms:** studio, living room, chamber hall, concert hall or none. 24 reflections come from their own directions,
  followed by reverberation from all around.
- **Listener:** ears averaged over 93 people, or those of a dummy head. Head and ear size can be adjusted.
- **Seeing and comparing:** stereo scope, correlation, level meters, an A/B switch between the raw and the processed
  sound, and a help text for every control.
- **Limiter:** keeps true peaks below −1 dBTP.
- **Mix Mode (trial):** gives up front, back and height in exchange for an even tone and a clean mono sum.

## Status

In development. On a Mac it has been checked with Apple's `auval`, pluginval, Steinberg's `validator` and clap-validator,
the Windows version only under Wine. It has hardly been used in real DAWs yet, and there has been no listening test: the
figures in [SPATIALIZER.md](SPATIALIZER.md) are measurements and model predictions. Linux is untested.

## Build and install

There are no ready-made downloads yet. You need [Rust](https://rustup.rs), on a Mac also Apple's command line tools
(`xcode-select --install`).

```shell
git clone https://github.com/tangy1227/Binaura.git
cd Binaura
cargo xtask bundle binaura --release
```

Quit your DAW, copy the format it uses from `target/bundled/` to the right folder, and let it scan for new plugins:

| | For | Mac | Windows |
|---|---|---|---|
| `Binaura.vst3` | Ableton Live, FL Studio, Cubase, Studio One, REAPER, Bitwig | `~/Library/Audio/Plug-Ins/VST3/` | `C:\Program Files\Common Files\VST3\` |
| `Binaura.component` | Logic, GarageBand | `~/Library/Audio/Plug-Ins/Components/` | – |
| `Binaura.clap` | Bitwig, REAPER, FL Studio, Studio One | `~/Library/Audio/Plug-Ins/CLAP/` | `C:\Program Files\Common Files\CLAP\` |

If you still have the plugin under its old name, Spatializer (`ase-project.vst3`), delete it first: a DAW takes the two
for the same plugin. Binaura has kept the internal ids, so that projects saved with Spatializer find it.

Pro Tools is not supported. In Logic, choose *Mono → Stereo* on mono tracks. Listen on headphones: on speakers the effect
is lost.

To hear it without a DAW, let the melody in `audio/` circle around your head and open `out.wav`:

```shell
cargo run --release -p spatializer-engine --example render -- audio/plucked_melody.wav out.wav az=0..360 room=studio
```

## Documents

- [SPATIALIZER.md](SPATIALIZER.md): how it works, how well, and its limits
- [UI.md](UI.md): the window
- [CLAUDE.md](CLAUDE.md): the code, how to test it, and known pitfalls
- [ROADMAP.md](ROADMAP.md), [RESEARCH.md](RESEARCH.md), [AUDIT.md](AUDIT.md): written in September 2026, before the
  engine was rebuilt

## Where it comes from

Binaura grew out of [ase-project](https://github.com/tangy1227/ase-project), a group project by Yilong, Hyunkyung (Luhee)
and Jingyan for the Audio Software Engineering course at Georgia Tech. Its full history is in this repository. The course
version, with its documentation and demo videos, stays there.

The built-in head data comes from two published measurements: the Neumann KU100 by Benjamin Bernschütz (TH Köln) and the
HUTUBS database (TU Berlin).

## Licence

Binaura is open source under the [MIT licence](LICENSE): you may use, change, share and sell it, as long as you keep the
copyright notice. That covers the code, the documents and the melody in `audio/`, which was computed for this project.

The head data has its own licences, which ask you to name the sources and to share changed data under the same terms:

- `engine/assets/hrtf.bin`, which is also inside the finished plugin: CC BY-SA 4.0,
  [sources and changes](engine/assets/README.md)
- `SOFA-data/HRIR_FULL2DEG.sofa`, the original KU100 measurement: CC BY-SA 3.0, [source](SOFA-data/README.md)
