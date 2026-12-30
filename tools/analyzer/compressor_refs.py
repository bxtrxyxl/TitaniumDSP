#!/usr/bin/env python3
"""Regenerate kHs Compressor reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables (gain dB / effective level L) used by the unit tests
of `plugins/bxtrxyxl/khs-compressor/src/lib.rs`.
"""
from __future__ import annotations
import json, math, sys
from pathlib import Path
import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Compressor.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-compressor"
SR = 48_000
THR = -6.0
RATIO = 2.0

def params(mode="Peak", att=23.0, rel=23.0, ratio=RATIO, thr=THR, mk=0.0):
    return {"threshold": thr, "ratio": ratio, "attack": att, "release": rel,
            "makeup": mk, "mode": mode}

def stereo(x):
    x = np.asarray(x, dtype=np.float32)
    return np.stack([x, x])

def render(pr, x):
    return probe.render(PLUGIN, pr, stereo(x), SR)[0].astype(np.float64)

def ls_gain_db(x, y, i0=0, i1=None):
    x = np.asarray(x, dtype=np.float64)[i0:i1]
    y = np.asarray(y, dtype=np.float64)[i0:i1]
    g = np.dot(y, x) / np.dot(x, x)
    return 20.0 * math.log10(max(abs(g), 1e-12))

def eff_L(x, y, i0, i1, slope, thr):
    gdb = ls_gain_db(x, y, i0, i1)
    return 10.0 ** ((thr + gdb / slope) / 20.0)

def sine_wave(kind, n, sr=SR, f=1000.0):
    t = np.arange(n) / sr
    ph = 2.0 * np.pi * f * t
    if kind == "sine":
        return np.sin(ph)
    if kind == "tri":
        return (2.0 / np.pi) * np.arcsin(np.sin(ph))
    if kind == "saw":
        return 2.0 * ((f * t) % 1.0) - 1.0
    if kind == "square":
        return np.sign(np.sin(ph))
    if kind == "halfrect":
        return np.maximum(0.0, np.sin(ph))
    if kind == "unipulse10":
        return (((f * t) % 1.0) < 0.1).astype(float)
    if kind == "unipulse50":
        return (((f * t) % 1.0) < 0.5).astype(float)
    if kind == "sine_dc03":
        return 0.3 + 0.7 * np.sin(ph)
    if kind == "sine_dc05":
        return 0.5 + 0.5 * np.sin(ph)
    if kind == "twotone":
        return 0.5 * np.sin(ph) + 0.5 * np.sin(1.5 * ph)
    if kind == "2sine":
        return 0.5 * np.sin(ph) + 0.5 * np.sin(3.0 * ph)
    if kind == "1k1250":
        return 0.5 * np.sin(ph) + 0.5 * np.sin(1.25 * ph)
    raise ValueError(kind)

def steady_sine(pr, amp=1.0, f=1000.0, pre=0.8, meas=0.4):
    n = int(round((pre + meas) * SR))
    s = (amp * np.sin(2.0 * np.pi * f * np.arange(n) / SR)).astype(np.float32)
    y = render(pr, s)
    i0 = int(pre * SR)
    return ls_gain_db(s, y, i0, n)

def write(name, obj):
    OUT.mkdir(parents=True, exist_ok=True)
    path = OUT / name
    path.write_text(json.dumps(obj, indent=1) + "\n", encoding="utf-8")
    print("wrote", path)

def static():
    amps = [0.1, 0.2, 0.3, 0.5, 0.6, 0.7, 0.8, 1.0]
    out = {"amps": amps, "threshold": THR}
    for key, ratio in [("r1_5", 1.5), ("r2", 2.0), ("r4", 4.0), ("r10", 10.0), ("r_inf", "Inf:1")]:
        out[f"gain_{key}"] = [round(steady_sine(params(ratio=ratio), a), 4) for a in amps]
    ratios = [1.5, 2.0, 4.0, 10.0, 20.0, 29.9, 999.0]
    out["ratio_scan"] = ratios
    out["gain_ratio_scan"] = [round(steady_sine(params(ratio=("Inf:1" if r > 100 else r))), 4) for r in ratios]
    # makeup: above threshold (thr -6, ratio 4, amp 1.0) and below (thr +6, ratio 2, amp 0.1)
    out["makeup_steps"] = [0.0, 25.0, 50.0, 100.0]
    out["makeup_above"] = [round(steady_sine(params(ratio=4.0, mk=m)), 4) for m in out["makeup_steps"]]
    out["makeup_below"] = [round(steady_sine(params(ratio=2.0, thr=6.0, mk=m), amp=0.1), 4) for m in out["makeup_steps"]]
    out["makeup_ratio_scan"] = [2.0, 4.0, 10.0, 29.9]
    out["makeup_below_scan"] = [round(steady_sine(params(ratio=r, thr=6.0, mk=100.0), amp=0.1), 4) for r in out["makeup_ratio_scan"]]
    # threshold scan, ratio 4, amp 1.0
    thr_scan = [-20.0, -12.0, -6.0, -3.0, 0.0]
    out["threshold_scan"] = thr_scan
    out["gain_threshold_scan"] = [round(steady_sine(params(ratio=4.0, thr=t)), 4) for t in thr_scan]
    # stereo link: L=1.0, R=0.3, thr -6, ratio 4
    n = int(1.2 * SR); t = np.arange(n) / SR
    L = np.sin(2 * np.pi * 1000 * t).astype(np.float32)
    R = (0.3 * np.sin(2 * np.pi * 1000 * t)).astype(np.float32)
    y = probe.render(PLUGIN, params(ratio=4.0), np.stack([L, R]), SR).astype(np.float64)
    i0 = int(0.8 * SR)
    out["stereo_gain_l"] = round(ls_gain_db(L, y[0], i0, n), 4)
    out["stereo_gain_r"] = round(ls_gain_db(R, y[1], i0, n), 4)
    write("static.json", out)

def modes():
    kinds = ["sine1k", "sine100", "sine20", "tri1k", "tri100", "square1k", "saw1k",
             "halfrect1k", "unipulse10", "unipulse50", "sine_dc03", "twotone", "2sine", "1k1250"]
    n = int(1.0 * SR)
    x = {k: (sine_wave("sine", n, f=1000.0) if k == "sine1k" else
             sine_wave("sine", n, f=100.0) if k == "sine100" else
             sine_wave("sine", n, f=20.0) if k == "sine20" else
             sine_wave("tri", n, f=1000.0) if k == "tri1k" else
             sine_wave("tri", n, f=100.0) if k == "tri100" else
             sine_wave("square", n, f=1000.0) if k == "square1k" else
             sine_wave("saw", n, f=1000.0) if k == "saw1k" else
             sine_wave("halfrect", n, f=1000.0) if k == "halfrect1k" else
             sine_wave(k, n, f=1000.0)).astype(np.float32) for k in kinds}
    slope = 1.0 / RATIO - 1.0
    i0 = int(0.6 * SR); i1 = n
    out = {"waveforms": kinds}
    for mode, key in [("Peak", "peak_L"), ("Fast", "fast_L"), ("RMS", "rms_L")]:
        vals = []
        for k in kinds:
            y = render(params(mode=mode), x[k])
            vals.append(round(eff_L(x[k], y, i0, i1, slope, THR), 4))
        out[key] = vals
    write("modes.json", out)

def dynamics():
    t_ms = [5, 10, 20, 50, 100, 200, 400, 800]
    ratio = 29.9; thr = THR
    def dc_step(mode, att, rel, lv0, lv1, dur=1.4, pre=0.5):
        n = int(round((pre + dur) * SR)); x = np.full(n, lv0, dtype=np.float32)
        s = int(round(pre * SR)); x[s:] = lv1
        y = render(params(mode=mode, att=att, rel=rel, ratio=ratio, thr=thr), x)
        vals = []
        for t in t_ms:
            i = min(s + int(round(t * 0.001 * SR)), n - 1)
            if abs(x[i]) > 1e-9 and abs(y[i]) > 1e-12:
                vals.append(round(20.0 * math.log10(abs(y[i] / x[i])), 4))
            else:
                vals.append(-120.0)
        return vals
    out = {"t_ms": t_ms, "ratio": ratio, "threshold": thr}
    for a in (1.0, 5.0, 23.0, 100.0):
        out[f"peak_att_{int(a)}"] = dc_step("Peak", a, 23.0, 0.3, 1.0)
    for r in (1.0, 5.0, 23.0, 100.0):
        out[f"peak_rel_{int(r)}"] = dc_step("Peak", 23.0, r, 1.0, 0.3)
    for a in (1.0, 23.0, 100.0):
        out[f"rms_att_{int(a)}"] = dc_step("RMS", a, 23.0, 0.3, 1.0)
    for r in (1.0, 23.0, 100.0):
        out[f"rms_rel_{int(r)}"] = dc_step("RMS", 23.0, r, 1.0, 0.3)
    for a in (1.0, 5.0, 23.0, 50.0):
        out[f"fast_att_{int(a)}"] = dc_step("Fast", a, 23.0, 0.3, 1.0)
    out["fast_rel_23"] = dc_step("Fast", 23.0, 23.0, 1.0, 0.3)
    write("dynamics.json", out)

def bursts():
    ms_list = [5, 20, 50]
    out = {"burst_ms": ms_list}
    for mode, key in [("Peak", "peak_db"), ("Fast", "fast_db"), ("RMS", "rms_db")]:
        vals = []
        for d in ms_list:
            pre = 0.5; n = int((pre + 0.2) * SR)
            t = np.arange(n) / SR
            x = np.zeros(n, dtype=np.float32)
            nb = int(round(d * 0.001 * SR)); i0 = int(pre * SR)
            tt = np.arange(nb) / SR
            x[i0:i0 + nb] = np.sin(2 * np.pi * 1000.0 * tt).astype(np.float32)
            y = render(params(mode=mode), x)
            vals.append(round(ls_gain_db(x, y, i0, i0 + nb), 4))
        out[key] = vals
    write("bursts.json", out)

if __name__ == "__main__":
    which = sys.argv[1:] or ["static", "modes", "dynamics", "bursts"]
    if "static" in which: static()
    if "modes" in which: modes()
    if "dynamics" in which: dynamics()
    if "bursts" in which: bursts()
