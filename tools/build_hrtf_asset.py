#!/usr/bin/env python3
"""Build the compact HRTF asset that the spatializer engine embeds.

    python tools/build_hrtf_asset.py --sofa SOFA-data/HRIR_FULL2DEG.sofa \
        --hutubs DIR_WITH_pp*_HRIRs_measured.sofa --out engine/assets/hrtf.bin

Needs numpy, scipy, h5py. Only needed to REBUILD the asset; the plugin embeds the result.

What goes in, per direction of a 4 deg x 4 deg grid (see SPATIALIZER.md for the measurements behind it):
  * the KU100 impulse responses with a smooth propagation delay removed (measured phase kept, because
    minimum phase + delay costs 12-20 us of ITD error), diffuse-field equalised, low-frequency corrected;
  * the two propagation delays;
  * a "consensus" human magnitude: the mean log directional transfer function of 93 HUTUBS subjects.

Sources and licences: KU100 set by B. Bernschuetz, TH Koeln (CC BY-SA 3.0); HUTUBS by Brinkmann et al.,
TU Berlin (CC BY 4.0). The output is a derivative of both and is therefore CC BY-SA.
"""
import argparse, glob, os, struct
import numpy as np, h5py
from scipy.signal import resample_poly
from scipy.special import sph_harm_y

FS, NFFT, TAPS = 48000, 1024, 128
AZ_STEP, N_EL = 4, 45                       # 90 azimuths x 45 elevations, -88..88 deg in 4 deg steps
EXCLUDE = {"pp1", "pp96", "pp88"}           # FABIAN dummy head (twice) and the repeated subject
F = np.fft.rfftfreq(NFFT, 1 / FS)
ERB = lambda f: 21.4 * np.log10(1 + 0.00437 * f)
IERB = lambda e: (10 ** (e / 21.4) - 1) / 0.00437
BANDS = IERB(np.linspace(ERB(100.0), ERB(20000.0), 72))


def unit(az, el):
    a, e = np.radians(az), np.radians(el)
    return np.stack([np.cos(a) * np.cos(e), np.sin(a) * np.cos(e), np.sin(e)], -1)


def load(path):
    with h5py.File(path, "r") as f:
        ir, fs = np.asarray(f["Data.IR"][:], float), float(np.ravel(f["Data.SamplingRate"][:])[0])
        sp = np.asarray(f["SourcePosition"][:], float)
        if np.any(np.abs(f["Data.Delay"][:]) > 0):
            raise SystemExit(f"{path}: non-zero Data.Delay is not supported")
    if abs(fs - FS) > 1:
        g = np.gcd(int(fs), FS)
        ir = resample_poly(ir, FS // g, int(fs) // g, axis=-1)
    return ir, sp


def ring_weights(sp):
    """Solid-angle weights for grids made of elevation rings."""
    el = np.round(sp[:, 1], 3)
    ue = np.unique(el)
    b = np.sin(np.radians(np.r_[-90, (ue[1:] + ue[:-1]) / 2, 90]))
    w = np.zeros(len(sp))
    for e, a in zip(ue, np.diff(b)):
        w[el == e] = a / (el == e).sum()
    return w / w.sum()


def smoother(fc, frac=1.0):
    """Gammatone-shaped power smoothing evaluated at fc."""
    bw = 1.019 * frac * 24.7 * (4.37 * fc / 1000 + 1)
    W = (1 + ((F[None] - fc[:, None]) / bw[:, None]) ** 2) ** -4
    return W / W.sum(1, keepdims=True)


def minphase(mag, nfft=NFFT):
    c = np.fft.irfft(np.log(np.maximum(mag, 1e-9)), nfft, axis=-1)
    c[..., 1 : nfft // 2] *= 2
    c[..., nfft // 2 + 1 :] = 0
    return np.exp(np.fft.rfft(c, axis=-1))


def sh(az, el, order):
    th, ph, cols = np.radians(90 - np.asarray(el, float)), np.radians(np.asarray(az, float)), []
    for n in range(order + 1):
        for m in range(-n, n + 1):
            y = sph_harm_y(n, abs(m), th, ph)
            cols.append(y.real if m == 0 else np.sqrt(2) * (y.real if m > 0 else y.imag))
    return np.stack(cols, -1)


def sh_fit(sp, X, order, lam=1e-5):
    Y, w = sh(sp[:, 0], sp[:, 1], order), ring_weights(sp)
    d = np.concatenate([[n] * (2 * n + 1) for n in range(order + 1)]).astype(float)
    A = 4 * np.pi * (Y * w[:, None]).T @ Y + np.diag(lam * (d * (d + 1)) ** 2)
    return np.linalg.solve(A, 4 * np.pi * (Y * w[:, None]).T @ X.reshape(len(sp), -1)).reshape((-1,) + X.shape[1:])


def mirror_coeffs(c, order):
    s = np.concatenate([[(-1.0 if m < 0 else 1.0) for m in range(-n, n + 1)] for n in range(order + 1)])
    return c * s.reshape((-1,) + (1,) * (c.ndim - 1))


def diffuse_db(X_db, w):
    return 10 * np.log10(np.einsum("m,m...->...", w, 10 ** (X_db / 10)))


def ku100(path):
    ir, sp = load(path)
    w, H = ring_weights(sp), np.fft.rfft(ir, NFFT, axis=-1)
    # 1. arrival time per ear = lag against the ear's own minimum-phase version, smoothed over the sphere
    up = 16
    cc = np.fft.irfft(H * np.conj(minphase(np.abs(H))), NFFT * up, axis=-1)[..., : 60 * up]
    tau = cc.argmax(-1) / up
    c = sh_fit(sp, tau, 12, 0.0)
    c = (c + mirror_coeffs(c, 12)[:, ::-1]) / 2                      # left/right symmetric timing
    ts = sh(sp[:, 0], sp[:, 1], 12) @ ((sh_fit(sp, tau, 12, 0.0)))   # each ear's own delay is removed ...
    AL = H * np.exp(2j * np.pi * F / FS * ts[..., None])
    # 2. diffuse-field equalisation (minimum phase, ERB-smoothed, boost limited)
    ctf = np.einsum("m,mef->ef", w, np.abs(H) ** 2) @ smoother(np.maximum(F, 30.0)).T
    eq = np.clip(-10 * np.log10(ctf), -12, 9)
    AL = AL * minphase(10 ** (eq / 20))[None]
    # 3. low frequencies: both ears of a head converge to the free-field level; blend level to the L/R-symmetric
    #    set below 2.5 kHz and to 0 dB towards DC, leaving the natural high-frequency asymmetry alone
    key = {(round(a % 360, 2), round(e, 2)): i for i, (a, e) in enumerate(sp[:, :2])}
    mir = np.array([key[(round((360 - a) % 360, 2), round(e, 2))] for a, e in sp[:, :2]])
    lm = 20 * np.log10(np.abs(AL) + 1e-9)
    g1, g0 = 1 / (1 + (F / 2500) ** 6), 1 / (1 + (F / 120) ** 4)
    tgt = lm * (1 - g1) + (lm + lm[mir][:, ::-1]) / 2 * g1
    tgt = tgt * (1 - g0)
    AL = AL * 10 ** ((tgt - lm) / 20)
    return sp, w, AL, c


def consensus(folder):
    cs = []
    files = sorted(glob.glob(os.path.join(folder, "**", "pp*_HRIRs_measured.sofa"), recursive=True))
    files = [f for f in files if os.path.basename(f).split("_")[0] not in EXCLUDE]
    W = smoother(BANDS, 0.5)
    for p in files:
        ir, sp = load(p)
        X = 10 * np.log10((np.abs(np.fft.rfft(ir, NFFT, axis=-1)) ** 2) @ W.T + 1e-12)
        cs.append(sh_fit(sp, X - diffuse_db(X, ring_weights(sp))[None], 15))
    c = np.mean(cs, 0)
    return (c + mirror_coeffs(c, 15)[:, ::-1]) / 2, len(files)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sofa", required=True)
    ap.add_argument("--hutubs", required=True)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()

    az, el = np.arange(0, 360, AZ_STEP), np.linspace(-88, 88, N_EL)
    gaz, gel = np.tile(az, N_EL), np.repeat(el, len(az))
    gw = np.cos(np.radians(gel)); gw = gw / gw.sum()

    # KU100 at 4 deg: bilinear from the 2 deg set in the delay-aligned domain, magnitude-corrected
    sp, w, AL, ctau = ku100(a.sofa)
    els = np.unique(np.round(sp[:, 1], 4))
    key = {(int(round(x)) % 360, round(e, 4)): i for i, (x, e) in enumerate(sp[:, :2])}
    j = np.clip(np.searchsorted(els, gel) - 1, 0, len(els) - 2)
    t = np.clip((gel - els[j]) / (els[j + 1] - els[j]), 0, 1)
    i0 = np.array([key[(int(x), round(els[k], 4))] for x, k in zip(gaz, j)])
    i1 = np.array([key[(int(x), round(els[k + 1], 4))] for x, k in zip(gaz, j)])
    T = t[:, None, None]
    h = AL[i0] * (1 - T) + AL[i1] * T
    m = np.exp(np.log(np.abs(AL[i0]) + 1e-9) * (1 - T) + np.log(np.abs(AL[i1]) + 1e-9) * T)
    h = h / np.maximum(np.abs(h), 1e-9) * m
    PRE = 8                                                    # samples kept before the aligned onset
    ir = np.fft.irfft(h * np.exp(-2j * np.pi * F / FS * PRE), NFFT, axis=-1)[..., :TAPS]
    ir[..., -16:] *= np.cos(np.linspace(0, np.pi / 2, 16)) ** 2
    lost = 10 * np.log10(1 - (ir ** 2).sum() / (np.abs(np.fft.irfft(h, NFFT, axis=-1)) ** 2).sum())
    tau = sh(gaz, gel, 12) @ ctau
    tau = tau - tau.min()

    cc, n = consensus(a.hutubs)
    X = np.einsum("mk,keb->meb", sh(gaz, gel, 15), cc)[:, 0]    # left ear; the right ear is its mirror image
    X = X - diffuse_db(X, gw)[None]

    scale = np.abs(ir).max() / 32767
    with open(a.out, "wb") as f:
        f.write(b"HRTFv1\0\0")
        f.write(struct.pack("<6I2f", FS, len(az), N_EL, TAPS, PRE, len(BANDS), float(el[0]), float(el[1] - el[0])))
        f.write(struct.pack("<f", scale))
        f.write(BANDS.astype("<f4").tobytes())
        f.write((tau / FS).astype("<f4").tobytes())            # seconds, [dir][ear]
        f.write(np.round(X * 256).astype("<i2").tobytes())      # dB * 256, [dir][band]
        f.write(np.round(ir / scale).astype("<i2").tobytes())   # [dir][ear][tap]
    print(f"{n} consensus subjects; truncation loss {lost:.1f} dB; delay range {tau.max()/FS*1e6:.0f} us; "
          f"{os.path.getsize(a.out)/1e6:.2f} MB -> {a.out}")


if __name__ == "__main__":
    main()
