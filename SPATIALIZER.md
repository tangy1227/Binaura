# How the spatializer works, and how well

Written 2026-12-25 for the engine in `engine/`. All figures were measured on the code's actual output
unless marked as a model prediction. **Nobody has done a listening test yet.** The files in `renders/`
are there for that.

## Compared with earlier versions

| | v0.1.0 (`7ffdfce`) | v0.2.0 (`fdcd331`) | Now |
|---|---|---|---|
| `clap-validator` crashes when the host changes block size, automates a parameter or moves the transport | 4 tests | none | none |
| Noise added while a source circles once per second, 2 kHz tone (mean / worst 5 ms) | −33 / −24 dB | −37 / −27 dB | −62 / −53 dB |
| Same, 6 kHz tone | −26 / −15 dB | −30 / −20 dB | −70 / −57 dB |
| Average spectral difference from a listener's own ears (30 ARI / 20 SS2 people) | 3.57 / 4.23 dB | 3.56 / 4.22 dB | 3.08 / 3.44 dB, closer for all 50 |
| Front/back and up/down confusions, *model prediction* (own ears: 11 %) | 34.9 / 35.7 % | 35.0 / 35.5 % | 31.4 / 30.0 % |
| Default direction | 44° left, 36° up | straight ahead | straight ahead |
| Stereo input | mixed to mono | two sources | two sources |
| Distance, near field, room | none | none | yes |
| Data loading | 19.7 MB file, read twice, about 640 ms each | the same file, read once | built in, about 0.1 s |
| CPU, share of one core | 0.06 % (mono, Apple M2) | 0.15 % (stereo, Apple M6) | 0.1 % without room, 2 % with, 4 % when everything moves (stereo, Apple M6) |
| Latency at 48 kHz | 0 reported | 64 samples | 92 samples (1.9 ms) |

For the noise figures the position changes once per block of 512 samples. When the host automates it every 64
samples, v0.2.0 reaches −51 / −38 dB at 2 kHz and −44 / −31 dB at 6 kHz.

## Can the HRTF quality be improved?

Yes. The KU100 set is measured well; its limit is that it is *one dummy head*, not yours. Swapping it for
another single head does not help reliably: judged against people from other laboratories it ranks in the
middle of the field. What does help is three steps together:

1. **Average many people.** The spectral shape comes from the mean of 93 people (HUTUBS). Random
   personal detail cancels and what everybody shares remains. Timing and phase still come from the KU100.
2. **Enhance the shared cues.** Averaging also flattens them, so the part of the spectrum that separates
   front from back and up from down is scaled by 1.3. Without this step the average ear is closer to
   people's own ears but not predicted to be easier to localise with. More than about 1.5 colours the sound.
3. **Equalise.** The set is neutral averaged over all directions; the raw data varies by 4.4 dB.

Two things would gain far more than any further work on a generic set: the listener's **own HRTF**, and
**head tracking**. The head rotation parameters exist, but nothing drives them yet.

## Signal path

| Stage | File | Notes |
|---|---|---|
| Filters | `engine/src/hrtf.rs` | 4° grid, delay removed before interpolating. 0.36 dB and 7–9 µs from the measured KU100 in directions that are not in the data. |
| Near field | `engine/src/nearfield.rs` | Exact rigid sphere, radius fitted to 10 cm. Error in level difference at 0.25 m: 0.7 dB below 1.5 kHz, 6.3 dB without it. |
| Room | `engine/src/room.rs` | 24 mirror images, each through its own HRTF; walls absorb, air only on the direct path; the source beams its treble forwards. |
| Late sound | `engine/src/late.rs` | 16-line feedback network heard from 16 directions. Level and decay follow from the room's size, not from a wet/dry knob. |
| Motion | `engine/src/engine.rs` | Every filter and delay glides. The direct sound is updated every 1.3 ms. |

The rooms were tuned against recordings made with the same dummy head in three real rooms:

| | Decay at 250 Hz / 1 kHz / 4 kHz | Ear-to-ear similarity of the tail at 500 Hz / 2 kHz | Dense after |
|---|---|---|---|
| Real control room 1 | 0.22 / 0.23 / 0.23 s | 0.28 / 0.24 | 15 ms |
| Real control room 7 | 0.21 / 0.23 / 0.31 s | 0.18 / 0.13 | 10 ms |
| **Studio** | 0.29 / 0.25 / 0.22 s | 0.23 / 0.15 | 15 ms |
| Real small broadcast studio | 0.96 / 0.99 / 0.89 s | 0.12 / 0.09 | 15 ms |
| **Chamber Hall** | 0.98 / 0.96 / 0.90 s | 0.18 / 0.08 | 20 ms |

## Mix mode (trial)

*Mix Mode* in the host's parameter list, off by default. The normal sound colours a source differently in every
direction, and parts of it cancel when left and right are added up. That is right for headphones and a problem
in a mix that also has to work on speakers and in mono. Mix mode gives up front/back and height and keeps the
tone instead (`HrtfSet::filter_mix`, only for the direct sound):

- **Level:** the difference between the ears that all directions equally far to the side share. For a source at
  90° it is at least 15 dB above 1.2 kHz; this minimum shrinks to nothing at 100 Hz. The power of both ears
  together is flat.
- **Time:** the full delay in the bass, less and less above it, so that the ears never cancel much. Two
  all-pass filters do this without changing the level.
- **Room:** reflections and tail stay as they are but lose their bass below 300 Hz, where a few strong
  reflections colour the sound most.

At 1.5 m, third octaves from 100 Hz to 10 kHz, worst of eight directions at the side:

| | Panning | 3D | Mix mode |
|---|---|---|---|
| Tone of a source varies by, without room / in the Studio | 0 dB | 12.4 / 12.5 dB | 0.4 / 3.2 dB |
| Same after a mono sum | 0 dB | 14.8 / 15.5 dB | 3.3 / 4.7 dB |
| Largest loss in mono compared with a hard-panned source | 0 dB | 9.0 / 5.8 dB | 1.2 / 1.6 dB |
| Tone of what is in the middle of a stereo track, Stereo Width 60–180° | 0 dB | 13.1 / 14.3 dB | 3.3 / 4.7 dB |
| Seven equal parts spread out instead of all in the middle, *model*: easier to hear by, headphones / speakers | 3.2 / 2.8 dB | 3.1 / 2.8 dB | 3.3 / 2.8 dB |
| Same, only the part that stays in the middle | 0.6 / 0.8 dB | 1.4 / 1.8 dB | 1.0 / 1.1 dB |
| A source at 90° on headphones is heard at, by time / by level, *model* | one ear only | 90° / 47° | 44° / 75° |
| Difference from a listener's own ears, 30 ARI / 20 SS2 people, source at 3.25 m | 5.54 / 7.00 dB | 2.97 / 3.31 dB | 4.00 / 4.93 dB |
| Same people, front/back and up/down confusions, *model* | 37.8 / 39.9 % | 31.4 / 30.1 % | 37.8 / 39.9 % |

So mix mode fixes tone and mono, but parts are no less crowded than with panning. What it adds to panning is
that on headphones a source at the side reaches both ears, with time and level differences like those of a real
one, only weaker. The room costs separation (2.9 / 2.5 dB in the Studio), so turn it off to compare with a pan
pot. `renders/7_*` and `renders/8_*` play panning, 3D and mix mode at the same loudness, each followed by its
mono sum.

## Controls worth knowing

The plugin window sets direction, stereo width and gain. The other controls are in the host's parameter list for now.

- **Cue Contrast**: raise it if sources seem to come from behind or inside your head; lower it if the
  sound is coloured.
- **Ear Size**: the best value differs from person to person. Automate Elevation on something bright, such
  as noise or cymbals, and pick the setting that rises most convincingly.
- **Head Size**: raise it if sources at the side do not reach the side.
- **Stereo Width**: angle between the two input channels. Set it to 0 for a mono sound on a stereo track,
  otherwise it is heard as two sources.
- **Ears**: switches between the average human and the KU100.
- **Mix Mode**: even tone and a clean mono sum instead of front/back and height, see above. Elevation then only
  moves a source at the side towards the middle, and Cue Contrast and Ear Size only affect the room.

## Limits

- Localisation figures come from a published model (Baumgartner, Majdak & Laback 2014). They are good for
  comparing versions, not as absolute promises. Some of the 50 listeners also helped to choose the 1.3
  contrast, so that part of the gain may be slightly flattered.
- The KU100 has no torso, so the weak shoulder reflections that help with height are missing.
- Headphones are not corrected. Use diffuse-field-equalised ones or a correction plugin after this one.
- The hall was not checked against a real hall.
- `clap-validator` 0.4.1 still reports five failures that come from nih-plug: four about loading saved
  state, which the earlier versions have as well, and one because nih-plug declares mono-in/stereo-out ports
  as an in-place pair.

## Working on it

```shell
cargo test -p spatializer-engine     # physics, cues and real-time safety, a few seconds
cargo test --lib                     # parameters and sessions saved by earlier versions
cargo run --release -p spatializer-engine --example render -- audio/Melody_mono.wav out.wav az=0..360 room=studio
```

Rebuilding `engine/assets/hrtf.bin` needs the HUTUBS files, which are not in this repository:

```shell
python tools/build_hrtf_asset.py --sofa SOFA-data/HRIR_FULL2DEG.sofa --hutubs DIR --out engine/assets/hrtf.bin
```

The comparisons with real people and rooms used public data sets from sofacoustics.org (HUTUBS, ARI, Meta SS2,
TH Köln) and one-off scripts, neither of which is in this repository.

Sources and licence of the data: `engine/assets/README.md`.
