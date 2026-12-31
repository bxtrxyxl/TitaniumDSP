#!/usr/bin/env python3
"""Regenerate Fresh Air (Slate Digital) reference snapshots (black-box VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-air/src/lib.rs`.

Measured reference behaviour (pedalboard VST3 host, raw parameters, 12 kHz
sine whose sample pattern is exact 4 samples per cycle at 48 kHz):
- Controls: `mid_air` 0..1, `high_air` 0..1, `trim` 0..1, `bypass` bool,
  `midi` inert. Latency 0. Trim gain (dB) = 12.0 * raw - 11.979 (measured at
  knobs 0, so raw=1.0 is +0.021 dB and raw=0.0 is -11.979 dB). Bypass is a
  true bypass (output == input bit exact). With knobs 0 and trim=1.0 the
  output is 1.00237 * input.
- Static filter (48 kHz): each band is a single 64-tap FIR kernel
  k_b(0) = 1.00237 * delta and for knob > 0
  k_b(knob) = G0_b(knob) * delta + a_b(knob) * E1_b, where E1_mid/E1_high is
  a fixed zero-sum 64-tap shape (residual of the rank-1 fit < 2e-7 across a
  17-point knob grid). The untrimmed path (at trim=1.0) is
  y = (G0_m + G0_h - 1.00237) * x + g_m * a_m * E1_m(x) + g_h * a_h * E1_h(x),
  scaled by the relative trim 10^(12*(trim-1)/20). Below/above the dynamic
  thresholds g_m = g_h = 1 (THD ~ -130 dB, i.e. linear).
- Dynamics: sidechain filter per band W_b = E1_b / |H_E1_b(12 kHz)|;
  stereo link = per-sample MAX over channels. Mid: peak follower (attack
  5.6953125e-6 s, release 0.07 s) on |d|, calibrated by cn=0.9552331,
  threshold L = 20log10(env/cn) > -29.46 dB, ratio 0.752106, dB smoothing
  attack 5.6953125e-6 s / release 0.0468 s. High: one-pole lowpass on d^2
  (attack 0.008858 s, release 0.063 s), lev = sqrt(env), cn = 1/sqrt2,
  threshold T1 = -37.85 dB ratio 0.75 plus threshold T2(knob) ratio 0.188
  (T2 = -8.05, -13.75, -20.85, -27.25, -33.2, -38.75, -44.0 dB for knob
  0.125..1.0), dB smoothing attack 0.003277 s / release 0.118104 s.
  g = 10^(-rs/20). The model reproduces the measured step trajectories
  (rms ~0.01-0.03 in linear gain) and probe28 attack/release curves.
- Other sample rates: the reference keeps the sum G0 and the magnitude
  response of E1 essentially identical to 48 kHz up to 20 kHz (measured at
  44.1 kHz and 96 kHz). The replica re-designs the 64-tap E1 kernel at the
  host rate with a least-squares band fit to the 48 kHz DTFT.
- Silence: the reference FIR tail after a hard stop vanishes within 64 taps.

Usage:
    python tools/analyzer/freshair_refs.py [all|params|static|behavior]
"""
from __future__ import annotations

import json
import math
import sys
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe

PLUGIN = r"C:\Program Files\Common Files\VST3\Slate Digital\Fresh Air.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "fresh-air"
SR = 48_000
TAPS = 64
EPS = 1e-30
KNOBS17 = [i / 16.0 for i in range(17)]


# ---------------------------------------------------------------------------
# rendering helpers
# ---------------------------------------------------------------------------

def render(pr: dict, xl, sr: int = SR, xr=None) -> np.ndarray:
    """Render the reference in one process call (reset=True); returns (2, n)."""
    p = probe.load(PLUGIN, pr)
    if xr is None:
        xr = xl
    x = np.stack([np.asarray(xl, np.float32), np.asarray(xr, np.float32)])
    y = np.asarray(p.process(x, sr, reset=True), dtype=np.float64)
    if y.ndim == 1:
        y = y[None, :]
    return y


def filt(h, x) -> np.ndarray:
    return np.convolve(x, h)[:len(x)]


def kernel_at(mid: float, high: float, sr: int = SR, length: int = TAPS) -> np.ndarray:
    """Impulse response of the static filter (trim raw = 1.0, tiny amplitude)."""
    off = int(0.5 * sr)
    n = off + length + 256
    x = np.zeros(n)
    x[off] = 0.0002
    pr = {"mid_air": "@%.6f" % mid, "high_air": "@%.6f" % high, "trim": "@1.0"}
    y = render(pr, x, sr=sr)[0]
    return y[off:off + length] / 0.0002


def steady_gain(h, x, y, sr: int, amp: float | None = None) -> float:
    """Projection gain g of the E-part: y - G0*x = g * (k*x - G0*x)."""
    g0 = h.sum()
    xx = x.astype(np.float64)
    e = filt(h, xx) - g0 * xx
    r = y - g0 * xx
    return float(np.dot(r, e) / np.dot(e, e))


def steady_window(n: int, sr: int = SR, a: float = 0.8, b: float = 1.25):
    k = np.arange(n) / sr
    t = np.arange(n) / sr
    sel = (t >= a) & (t <= b)
    return sel


# ---------------------------------------------------------------------------
# params
# ---------------------------------------------------------------------------

def build_params() -> dict:
    p = probe.load(PLUGIN, {})
    plist = []
    for key, prm in p.parameters.items():
        plist.append({
            "id": key,
            "name": str(prm.name),
            "kind": "bool" if key == "bypass" else ("int" if key == "midi" else "float"),
            "default_raw": float(prm.raw_value),
        })
    latency = int(p.reported_latency_samples)

    # trim: 1 kHz tone, knobs 0, steady amplitude ratio
    n = int(1.5 * SR)
    t = np.arange(n) / SR
    x = (0.1 * np.sin(2 * np.pi * 1000.0 * t)).astype(np.float32)
    xd = x.astype(np.float64)
    a0, a1 = int(0.8 * SR), int(1.4 * SR)

    def tone_db(y):
        cy = 2 * np.dot(y[a0:a1], np.exp(-2j * np.pi * 1000.0 * t[a0:a1])) / (a1 - a0)
        cx = 2 * np.dot(xd[a0:a1], np.exp(-2j * np.pi * 1000.0 * t[a0:a1])) / (a1 - a0)
        return float(20 * np.log10(abs(cy / cx)))

    trim_raw = [0.0, 0.125, 0.25, 0.5, 0.75, 0.875, 1.0]
    trim_tbl = []
    for r in trim_raw:
        y = render({"mid_air": "@0.0", "high_air": "@0.0", "trim": "@%.6f" % r}, x)[0]
        trim_tbl.append({"raw": r, "db": round(tone_db(y), 4)})
    xs = np.array([q["raw"] for q in trim_tbl])
    ys = np.array([q["db"] for q in trim_tbl])
    slope, intercept = np.polyfit(xs, ys, 1)

    # bypass: must be a true bypass (output == input)
    rng = np.random.default_rng(7)
    xn = (rng.standard_normal(SR) * 0.1).astype(np.float32)
    yb = render({"mid_air": "@1.0", "high_air": "@1.0", "bypass": True}, xn)[0]
    bypass_diff = float(np.max(np.abs(yb - xn.astype(np.float64))))
    ybyp_tone = render({"mid_air": "@1.0", "high_air": "@1.0", "trim": "@0.5",
                        "bypass": True}, xn)[0]
    bypass_trim_diff = float(np.max(np.abs(ybyp_tone - xn.astype(np.float64))))

    return {
        "plugin": "Fresh Air",
        "vst3": "Slate Digital/Fresh Air.vst3",
        "latency": latency,
        "parameters": plist,
        "trim": {
            "table": trim_tbl,
            "slope_db_per_raw": round(float(slope), 6),
            "intercept_db": round(float(intercept), 6),
            "formula": "db = slope * raw + intercept; abs gain = 10^(db/20)",
        },
        "bypass": {
            "true_bypass_max_abs_diff": bypass_diff,
            "true_bypass_with_trim_max_abs_diff": bypass_trim_diff,
        },
        "notes": {
            "raw_display": "mid_air/high_air/trim raw 0..1 display as percentage; default trim raw=1.0 shows 0.0 dB",
            "midi": "inert (no audio effect, no modulation)",
            "sr_test_hint": "kernels measured at trim raw=1.0; relative trim = 10^(12*(raw-1)/20)",
        },
    }


# ---------------------------------------------------------------------------
# static
# ---------------------------------------------------------------------------

def build_static() -> dict:
    kgrid9 = {"mid": {}, "high": {}}
    kgrid17 = {"mid": {}, "high": {}}
    for k in KNOBS17:
        key = "%.3f" % k if abs(k * 8 - round(k * 8)) < 1e-9 else "%.4f" % k
        km = kernel_at(k, 0.0)
        kh = kernel_at(0.0, k)
        kgrid17["mid"][key] = km
        kgrid17["high"][key] = kh
        if abs(k * 8 - round(k * 8)) < 1e-9:
            kgrid9["mid"]["%.3f" % k] = km
            kgrid9["high"]["%.3f" % k] = kh

    # E1 = zero-sum part of the knob=1 kernel; rank-1 representation check
    e1 = {}
    for band in ("mid", "high"):
        h = np.array(kgrid17[band]["1.000"])
        e = h.copy()
        e[0] -= h.sum()
        e1[band] = e
    g0_17 = {"mid": [], "high": []}
    a_17 = {"mid": [], "high": []}
    resid_max = {"mid": 0.0, "high": 0.0}
    for band in ("mid", "high"):
        e1b = e1[band]
        denom = float(np.dot(e1b, e1b))
        for k in KNOBS17:
            key = "%.3f" % k if abs(k * 8 - round(k * 8)) < 1e-9 else "%.4f" % k
            h = np.array(kgrid17[band][key])
            g0 = float(h.sum())
            e = h.copy()
            e[0] -= g0
            a = 0.0 if k == 0.0 else float(np.dot(e, e1b) / denom)
            res = float(np.max(np.abs(e - a * e1b)))
            resid_max[band] = max(resid_max[band], res)
            g0_17[band].append(round(g0, 6))
            a_17[band].append(round(a, 6))

    # static THD at low level (below both thresholds, g = 1)
    thd = {}
    n = int(1.2 * SR)
    t = np.arange(n) / SR
    for band, pr, h in (
        ("mid", {"mid_air": "@1.0", "high_air": "@0.0"}, np.array(kgrid9["mid"]["1.000"])),
        ("high", {"mid_air": "@0.0", "high_air": "@1.0"}, np.array(kgrid9["high"]["1.000"])),
    ):
        rows = []
        for f0 in (1000.0, 3000.0, 6000.0):
            x = (0.003 * np.sin(2 * np.pi * f0 * t)).astype(np.float32)
            y = render(pr, x)[0]
            s = y[int(0.5 * SR):int(1.1 * SR)]
            tt = t[int(0.5 * SR):int(1.1 * SR)]
            w = np.hanning(len(s))

            def dft(f):
                return abs(2 * np.sum(s * w * np.exp(-2j * np.pi * f * tt)) / np.sum(w))

            h1 = dft(f0)
            hd = []
            for hn in (2, 3, 4):
                if f0 * hn < 23000:
                    hd.append(round(float(20 * np.log10(max(dft(f0 * hn), 1e-12) / h1)), 1))
            rows.append({"f0": f0, "harm_db": hd})
        thd[band] = rows

    # both bands independent and additive at low level
    hm = np.array(kgrid9["mid"]["1.000"])
    hh = np.array(kgrid9["high"]["1.000"])
    b0 = float(np.array(kgrid9["mid"]["0.000"]).sum())
    x = (0.01 * np.sin(2 * np.pi * 12000.0 * t)).astype(np.float32)
    xd = x.astype(np.float64)
    ym = render({"mid_air": "@1.0", "high_air": "@0.0"}, x)[0]
    yh = render({"mid_air": "@0.0", "high_air": "@1.0"}, x)[0]
    yb = render({"mid_air": "@1.0", "high_air": "@1.0"}, x)[0]
    a0, a1 = int(0.5 * SR), int(1.1 * SR)
    gm = steady_gain(hm, xd[a0:a1], ym[a0:a1], SR)
    gh = steady_gain(hh, xd[a0:a1], yh[a0:a1], SR)
    base = (hm.sum() + hh.sum() - b0) * xd
    pred = base + gm * (filt(hm, xd) - hm.sum() * xd) + gh * (filt(hh, xd) - hh.sum() * xd)
    cross = {
        "gm": round(gm, 5),
        "gh": round(gh, 5),
        "resid_rel": float(np.sqrt(np.mean((yb[a0:a1] - pred[a0:a1]) ** 2)) /
                           np.sqrt(np.mean(yb[a0:a1] ** 2))),
        "g0_zero": round(b0, 6),
    }

    # other sample rates: kernel at knob=1 -> magnitude response table
    fr = [1000.0, 3000.0, 5000.0, 8000.0, 12000.0, 16000.0, 20000.0]
    sr_out = {}
    for sr in (44100, 96000):
        row = {}
        for band, mid, high in (("mid", 1.0, 0.0), ("high", 0.0, 1.0)):
            h = kernel_at(mid, high, sr=sr, length=128)
            g0 = float(h.sum())
            e = h.copy()
            e[0] -= g0
            mags = []
            for f in fr:
                if f >= 0.5 * sr:
                    mags.append(0.0)
                    continue
                v = abs(np.sum(e * np.exp(-2j * np.pi * f * np.arange(len(e)) / sr)))
                mags.append(round(float(v), 4))
            row[band] = {
                "g0": round(g0, 6),
                "h0": round(float(h[0]), 5),
                "mag": mags,
            }
        sr_out[str(sr)] = row

    return {
        "sr": SR,
        "taps": TAPS,
        "knobs": KNOBS17,
        "e1": {b: [round(float(v), 9) for v in e1[b]] for b in ("mid", "high")},
        "g0": g0_17,
        "a": a_17,
        "e_repr_resid_max": resid_max,
        "kgrid9": {b: {k: [round(float(v), 7) for v in arr] for k, arr in kgrid9[b].items()}
                   for b in ("mid", "high")},
        "static_curves": {
            "s_mid": 0.752106,
            "t_mid_db": -29.46,
            "s_high1": 0.75,
            "t_high1_db": -37.85,
            "s_high2": 0.188,
            "t_high2_db": {"0.125": -8.05, "0.25": -8.05, "0.375": -13.75,
                           "0.5": -20.85, "0.625": -27.25, "0.75": -33.2,
                           "0.875": -38.75, "1.0": -44.0},
        },
        "thd_low_level": thd,
        "cross_band": cross,
        "sr_mag_freqs": fr,
        "sr_other": sr_out,
    }


# ---------------------------------------------------------------------------
# behavior
# ---------------------------------------------------------------------------

def build_behavior() -> dict:
    # load static kernels from freshly measured knobs=1 for the projection
    hm = kernel_at(1.0, 0.0)
    hh = kernel_at(0.0, 1.0)
    e1m = hm.copy()
    e1m[0] -= hm.sum()
    e1h = hh.copy()
    e1h[0] -= hh.sum()
    g0m = float(hm.sum())
    g0h = float(hh.sum())
    PM = {"mid_air": "@1.0", "high_air": "@0.0"}
    PH = {"mid_air": "@0.0", "high_air": "@1.0"}

    # steady compression curves (mid/high, knob=1)
    amps = [float(v) for v in np.geomspace(0.012, 0.9, 16)]
    n = int(1.3 * SR)
    t = np.arange(n) / SR
    sel = (t >= 0.8) & (t <= 1.25)
    steady = {"amps": amps, "mid": [], "high": []}
    for amp in amps:
        x = (amp * np.sin(2 * np.pi * 12000.0 * t)).astype(np.float32)
        xd = x.astype(np.float64)
        for band, pr, h in (("mid", PM, hm), ("high", PH, hh)):
            y = render(pr, x)[0]
            steady[band].append(round(steady_gain(h, xd[sel], y[sel], SR), 5))

    # knob=0.5 curves (mid gain independent of knob; high T2 depends on knob)
    amps2 = [0.005, 0.02, 0.05, 0.1, 0.2, 0.4]
    h50m = kernel_at(0.5, 0.0)
    h50h = kernel_at(0.0, 0.5)
    knob_curves = {"amps": amps2, "mid_0.5": [], "high_0.5": []}
    n = int(1.3 * SR)
    t = np.arange(n) / SR
    sel = (t >= 0.8) & (t <= 1.25)
    for amp in amps2:
        x = (amp * np.sin(2 * np.pi * 12000.0 * t)).astype(np.float32)
        xd = x.astype(np.float64)
        y = render({"mid_air": "@0.5", "high_air": "@0.0"}, x)[0]
        knob_curves["mid_0.5"].append(round(steady_gain(h50m, xd[sel], y[sel], SR), 5))
        y = render({"mid_air": "@0.0", "high_air": "@0.5"}, x)[0]
        knob_curves["high_0.5"].append(round(steady_gain(h50h, xd[sel], y[sel], SR), 5))

    # step trajectories: 0.003 -> hi (0.4 s) -> 0.003 (1.0 s), window 64 hop 8/16
    n = int(1.6 * SR)
    t = np.arange(n) / SR
    steps = {}
    for band, pr, h in (("mid", PM, hm), ("high", PH, hh)):
        g0 = float(h.sum())
        for tag, hi in (("big", 0.3), ("small", 0.1)):
            amp = np.where(t < 0.4, 0.003, np.where(t < 1.0, hi, 0.003))
            x = (amp * np.sin(2 * np.pi * 12000.0 * t)).astype(np.float32)
            y = render(pr, x)[0]
            xd = x.astype(np.float64)
            e = filt(h, xd) - g0 * xd
            r = y - g0 * xd
            win = 64
            ks = list(range(int(0.398 * SR), int(0.44 * SR), 8))
            ks += list(range(int(0.995 * SR), int(1.36 * SR), 32))
            vals = []
            for k in ks:
                ee = e[k:k + win]
                rr = r[k:k + win]
                vals.append(float(np.dot(rr, ee) / np.dot(ee, ee)))
            steps[f"{band}_{tag}"] = {
                "ks": [int(k) for k in ks],
                "g": [round(v, 5) for v in vals],
            }

    # probe28: 0.003 (0.3 s) -> 0.3 (0.8 s) -> 0.003 (2.0 s), window 480
    n = int(2.0 * SR)
    t = np.arange(n) / SR
    amp = np.where(t < 0.3, 0.003, np.where(t < 0.8, 0.3, 0.003))
    x = (amp * np.sin(2 * np.pi * 12000.0 * t)).astype(np.float32)
    xd = x.astype(np.float64)
    probe28 = {"win": 480, "times": {}}
    times = [0.295 + 0.001 * i for i in range(21)]
    times += [0.795 + 0.01 * i for i in range(1, 21)]
    times += [1.0 + 0.02 * i for i in range(1, 46)]
    probe28["times"] = [round(v, 4) for v in times]
    for band, pr, h in (("mid", PM, hm), ("high", PH, hh)):
        y = render(pr, x)[0]
        g0 = float(h.sum())
        e = filt(h, xd) - g0 * xd
        r = y - g0 * xd
        vals = []
        for tc in times:
            k = int(tc * SR)
            ee = e[k:k + 480]
            rr = r[k:k + 480]
            vals.append(round(float(np.dot(rr, ee) / np.dot(ee, ee)), 5))
        probe28[band] = vals

    # stereo link: masker on one/both channels, probe 12k on R
    n = int(1.25 * SR)
    t = np.arange(n) / SR
    a0, a1 = int(0.7 * SR), int(1.2 * SR)
    xp = 0.0008 * np.sin(2 * np.pi * 12000.0 * t)
    ep = filt(hm, xp) - g0m * xp

    def probe_g(yL, yR):
        r = yR - g0m * xp
        return round(float(np.dot(r[a0:a1], ep[a0:a1]) / np.dot(ep[a0:a1], ep[a0:a1])), 5)

    stereo = {}
    # L-only masker 11.7k
    xL = (0.05 * np.sin(2 * np.pi * 11700.0 * t)).astype(np.float32)
    y = render(PM, xL, xr=xp.astype(np.float32))
    stereo["L_mask_0.05_11700"] = probe_g(y[0], y[1])
    # R-only masker 11.9k
    xR = (0.05 * np.sin(2 * np.pi * 11900.0 * t) + xp).astype(np.float32)
    y = render(PM, np.zeros(n, np.float32), xr=xR)
    stereo["R_mask_0.05_11900"] = probe_g(y[0], y[1])
    # both channels 0.05
    xLb = (0.05 * np.sin(2 * np.pi * 11700.0 * t)).astype(np.float32)
    xRb = (0.05 * np.sin(2 * np.pi * 11900.0 * t) + xp).astype(np.float32)
    y = render(PM, xLb, xr=xRb)
    stereo["both_mask_0.05"] = probe_g(y[0], y[1])
    # mono 12k masker 0.1 (reference gain for a single 0.1 masker)
    xm = (0.1 * np.sin(2 * np.pi * 12000.0 * t)).astype(np.float32)
    y = render(PM, xm)
    stereo["mono_mask_0.1_12000"] = round(
        steady_gain(hm, xm.astype(np.float64)[a0:a1], y[0][a0:a1], SR), 5)

    # sidechain W(f) sweep: masker 0.1 at f + probe 12k 0.0005
    fs = [200.0, 1000.0, 3000.0, 5000.0, 8000.0, 12000.0]
    w_sweep = {"freqs": fs, "mid": [], "high": []}
    n = int(1.25 * SR)
    t = np.arange(n) / SR
    a0, a1 = int(0.7 * SR), int(1.2 * SR)
    xp = 0.0005 * np.sin(2 * np.pi * 12000.0 * t)

    def g_probe(h, pr, x, y):
        g0 = float(h.sum())
        xd = x.astype(np.float64)
        e = filt(h, xd) - g0 * xd
        r = y - g0 * xd
        return round(float(np.dot(r[a0:a1], e[a0:a1]) / np.dot(e[a0:a1], e[a0:a1])), 5)

    for f in fs:
        x = (xp + 0.1 * np.sin(2 * np.pi * f * t)).astype(np.float32)
        w_sweep["mid"].append(g_probe(hm, PM, x, render(PM, x)[0]))
        w_sweep["high"].append(g_probe(hh, PH, x, render(PH, x)[0]))

    # silence tail after hard stop: 12k 0.3 for 0.5 s then exact zeros
    n = int(0.55 * SR)
    t = np.arange(n) / SR
    x = np.where(t < 0.5, 0.3 * np.sin(2 * np.pi * 12000.0 * t), 0.0).astype(np.float32)
    y = render(PM, x)[0]
    k0 = int(0.5 * SR)
    tail = np.abs(y[k0:])
    nz = np.where(tail > 1e-8)[0]
    silence = {
        "nonzero_tail_samples": int(nz[-1] + 1) if len(nz) else 0,
        "max_after_64": float(np.max(tail[64:])) if len(tail) > 64 else 0.0,
        "tail_peak": float(np.max(tail)) if len(tail) else 0.0,
    }

    return {
        "sr": SR,
        "steady": steady,
        "knob_curves": knob_curves,
        "steps": steps,
        "probe28": probe28,
        "stereo_link": stereo,
        "w_sweep": w_sweep,
        "silence": silence,
    }


# ---------------------------------------------------------------------------

def main(argv):
    what = argv[1] if len(argv) > 1 else "all"
    OUT.mkdir(parents=True, exist_ok=True)
    if what in ("all", "params"):
        d = build_params()
        (OUT / "params.json").write_text(json.dumps(d, indent=1), encoding="utf-8")
        print("params:", json.dumps(d["trim"]["table"])[:160])
    if what in ("all", "static"):
        d = build_static()
        (OUT / "static.json").write_text(json.dumps(d, indent=1), encoding="utf-8")
        print("static: e_resid", d["e_repr_resid_max"], "cross", d["cross_band"])
        for sr in d["sr_other"]:
            print("  sr", sr, {b: d["sr_other"][sr][b]["mag"] for b in ("mid", "high")})
    if what in ("all", "behavior"):
        d = build_behavior()
        (OUT / "behavior.json").write_text(json.dumps(d, indent=1), encoding="utf-8")
        print("behavior: stereo", d["stereo_link"], "silence", d["silence"])


if __name__ == "__main__":
    main(sys.argv)
