# How the spatializer works, and how well

Written 2026-12-25 for the engine in `engine/`, last measured 2026-12-27. All figures were measured on the
code's actual output unless marked as a model prediction. **There has been no listening test yet**; the files in
`renders/` are there for that. A first try with a finished mix found heavy distortion at close range, which is
fixed, see [Level and headroom](#level-and-headroom).

## Compared with earlier versions

| | v0.1.0 (`7ffdfce`) | v0.2.0 (`fdcd331`) | Now |
|---|---|---|---|
| `clap-validator` crashes when the host changes block size, automates a parameter or moves the transport | 4 tests | none | none |
| Noise added while a source circles once per second, 2 kHz tone (mean / worst 5 ms) | −33 / −24 dB | −37 / −27 dB | −72 / −58 dB |
| Same, 6 kHz tone | −26 / −15 dB | −30 / −20 dB | −70 / −57 dB |
| Average spectral difference from a listener's own ears (30 ARI / 20 SS2 people) | 3.57 / 4.23 dB | 3.56 / 4.22 dB | 3.09 / 3.44 dB, closer for all 50 |
| Front/back and up/down confusions, *model prediction* (own ears: 11 %) | 34.9 / 35.7 % | 35.0 / 35.5 % | 31.4 / 30.0 % |
| Default direction | 44° left, 36° up | straight ahead | straight ahead |
| Stereo input | mixed to mono | two sources | two sources |
| Distance, near field, room | none | none | yes |
| Data loading | 19.7 MB file, read twice, about 640 ms each | the same file, read once | built in, about 0.1 s |
| CPU, share of one core | 0.06 % (mono, Apple M2) | 0.15 % (stereo, Apple M6) | 0.2 % without room, 2 % with, 4 % when everything moves (stereo, Apple M6) |
| Latency at 48 kHz | 0 reported | 64 samples | 179 samples (3.7 ms), 79 of them for the limiter |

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
| Near field | `engine/src/nearfield.rs` | Exact rigid sphere, radius fitted to 10 cm, as minimum-phase filters. Error in level difference at 0.25 m: 0.7 dB below 1.5 kHz, 6.3 dB without it. |
| Room | `engine/src/room.rs` | 24 mirror images, each through its own HRTF; walls absorb, air only on the direct path; the source beams its treble forwards. |
| Late sound | `engine/src/late.rs` | 16-line feedback network heard from 16 directions. Level and decay follow from the room's size, not from a wet/dry knob. |
| Motion | `engine/src/engine.rs` | Every filter and delay glides. The direct sound is updated every 1.3 ms. |
| Level | `engine/src/engine.rs` | One gain for direct sound and room, so that close sources stay below the input's level. |
| Limiter | `engine/src/limiter.rs` | After Gain. Catches what is left above −1 dBTP. Can be switched off. |
| Bypass | `engine/src/bypass.rs` | A/B in the window: the untouched input, delayed by the same 179 samples. |

The rooms were tuned against recordings made with the same dummy head in three real rooms:

| | Decay at 250 Hz / 1 kHz / 4 kHz | Ear-to-ear similarity of the tail at 500 Hz / 2 kHz | Dense after |
|---|---|---|---|
| Real control room 1 | 0.22 / 0.23 / 0.23 s | 0.28 / 0.24 | 15 ms |
| Real control room 7 | 0.21 / 0.23 / 0.31 s | 0.18 / 0.13 | 10 ms |
| **Studio** | 0.29 / 0.25 / 0.22 s | 0.23 / 0.15 | 15 ms |
| Real small broadcast studio | 0.96 / 0.99 / 0.89 s | 0.12 / 0.09 | 15 ms |
| **Chamber Hall** | 0.98 / 0.96 / 0.90 s | 0.18 / 0.08 | 20 ms |

## Level and headroom

The first try with a finished mix was badly distorted at close range. There were two causes:

- **Far too loud.** The level rose by 6 dB per halving of the distance down to 0.5 m, and the ear next to the
  source got even more. Finished music already reaches full scale, so the excess was cut off.
- **A filter that did not fit.** The level change at close range was applied without its phase. Half of such a
  filter's response lies before the sound arrives, wrapped around in the FFT and came back as a buzz 32 dB below
  a bass tone. The test for this only covered a distance of 1 m.

What happens now:

- **Level.** Far away it still falls by 6 dB per doubling of the distance. Close to the head it levels out, so that
  the loudest direction ends just below the input. The gain is the same for direct sound and room, and what tells
  the ear that a source is close stays physical: the difference between the ears, the ratio of direct sound to
  room, and the differences between directions.
- **Close-range filter.** It has the phase of the exact solution to within 4 µs. What is left beside a steady tone
  at 0.2 m, at the ear next to it, is 73 dB down at 48 kHz (60 Hz and 1 kHz) instead of 32 and 37 dB.
- **Limiter.** It sees peaks 1.6 ms ahead, also those between two samples, and turns both ears down together. It is
  on in new instances and in sessions of 0.3.0, and off in sessions of 0.1 and 0.2, which had none.

The mix in question (−11.7 LUFS, −0.7 dBTP) in the Studio, through the VST3:

| | Before: true peak / samples cut off / audibly distorted, *model* | Now: before the limiter / after it / audibly distorted, *model* | Limiter turns down by at most |
|---|---|---|---|
| In front, 1.5 m (default) | +1.8 dBTP / 0.01 % / 0.4 % of the time | −0.5 dBTP / −1.0 dBTP / 0.0 % | 0.5 dB |
| In front, 0.5 m | +10.0 dBTP / 8 % / 70 % | +1.5 dBTP / −1.0 dBTP / 0.0 % | 2.5 dB |
| In front, 0.2 m | +8.1 dBTP / 5 % / 62 % | +0.7 dBTP / −1.0 dBTP / 0.0 % | 1.6 dB |
| Beside the head, 0.2 m | +15.4 dBTP / 27 % / 90 % | +4.1 dBTP / −1.0 dBTP / 1.0 % | 5.1 dB |

The model compares the error with what the music masks in each critical band (noise-to-mask ratio). It counts only
what the clipping added before and what the limiter adds now, not the buzz.

The price: this mix is 2.3 dB quieter at the default distance than before, and coming closer adds little loudness.
From 1.5 m to 0.2 m in front it gains 2 dB (before: 7 dB), its direct sound alone 4 dB (in the open air: 17 dB). Use
Gain when there is headroom.

## Mix mode (trial)

*Mix Mode* in the window, off by default. The normal sound colours a source differently in every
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
| Tone of a source varies by, without room / in the Studio | 0 dB | 12.4 / 12.5 dB | 0.4 / 3.1 dB |
| Same after a mono sum | 0 dB | 14.5 / 15.4 dB | 3.3 / 4.7 dB |
| Largest loss in mono compared with a hard-panned source | 0 dB | 8.9 / 5.8 dB | 1.1 / 1.6 dB |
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

All of them are in the plugin window; *Help* at the top explains each one while the mouse is on it. *Ears*, *Cue Contrast*, *Head Size*, *Ear Size* and the head's position are behind the
*Listener* button at the top right.

- **A/B**: A is the raw input, B the processed sound. The louder one easily seems better, so set Gain until both are
  equally loud before judging. With a loud finished mix and default settings A was about 3 dB louder. The choice is
  saved with the session, so go back to B before exporting.
- **Cue Contrast**: raise it if sources seem to come from behind or inside your head; lower it if the
  sound is coloured.
- **Ear Size**: the best value differs from person to person. Automate Elevation on something bright, such
  as noise or cymbals, and pick the setting that rises most convincingly.
- **Head Size**: raise it if sources at the side do not reach the side.
- **Stereo Width**: angle between the two input channels. Set it to 0 for a mono sound on a stereo track,
  otherwise it is heard as two sources.
- **Ears**: switches between the average human and the KU100.
- **Distance lock** (the padlock next to *Distance*): moving the source on the pad then only changes its direction.
- **Limiter**: the bar *Lim* next to the meters shows by how much it turns the sound down. If it works all the time, lower Gain or move the source
  away. Switch it off if a limiter follows on the master anyway.
- **Mix Mode**: even tone and a clean mono sum instead of front/back and height, see above. Elevation then only
  moves a source at the side towards the middle, and Cue Contrast and Ear Size only affect the room.

## Limits

- Localisation figures come from a published model (Baumgartner, Majdak & Laback 2014). They are good for
  comparing versions, not as absolute promises. Some of the 50 listeners also helped to choose the 1.3
  contrast, so that part of the gain may be slightly flattered.
- The KU100 has no torso, so the weak shoulder reflections that help with height are missing.
- Headphones are not corrected. Use diffuse-field-equalised ones or a correction plugin after this one.
- The hall was not checked against a real hall.

## Working on it

```shell
cargo test -p spatializer-engine     # physics, cues and real-time safety, a few seconds
cargo test --lib                     # parameters, sessions saved by earlier versions, the window
cargo run --release -p spatializer-engine --example render -- audio/plucked_melody.wav out.wav az=0..360 room=studio
```

Rebuilding `engine/assets/hrtf.bin` needs the HUTUBS files, which are not in this repository:

```shell
python tools/build_hrtf_asset.py --sofa SOFA-data/HRIR_FULL2DEG.sofa --hutubs DIR --out engine/assets/hrtf.bin
```

The comparisons with real people and rooms used public data sets from sofacoustics.org (HUTUBS, ARI, Meta SS2,
TH Köln) and one-off scripts, neither of which is in this repository.

Sources and licence of the data: `engine/assets/README.md`.
