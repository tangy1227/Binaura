# hrtf.bin

Derived by `tools/build_hrtf_asset.py` from two published data sets. Keep this notice with the file and
with any plugin that contains it.

- **Neumann KU100 HRIRs** (`HRIR_FULL2DEG.sofa`): Benjamin Bernschütz, "A Spherical Far Field HRIR/HRTF
  Compilation of the Neumann KU 100", TH Köln. Licence: CC BY-SA 3.0.
  Changes: delays separated, equalised to a neutral diffuse field, left/right level balanced at low
  frequencies, resampled to a 4° grid.
- **HUTUBS HRTF database**: Fabian Brinkmann, Manoj Dinakaran, Robert Pelzer, Jan Joschka Wohlgemuth,
  Fabian Seipl and Stefan Weinzierl, TU Berlin, DOI 10.14279/depositonce-8487. Licence: CC BY 4.0.
  Changes: only the average magnitude spectrum of 93 people is used; no individual can be recovered.

Because the first licence is share-alike, `hrtf.bin` is available under
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). This applies to the data, not to the
code, which is under the [MIT licence](../../LICENSE).
