#!/usr/bin/env python3
"""Regenerate kHs Shaper reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-shaper/src/lib.rs`.

Usage:
    python tools/analyzer/shaper_refs.py [static|linear|nonlinear|filter|behavior|all]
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

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Shaper.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-shaper"
SR = 48_000


def params(mode="Hold", drive=0.0, mix=100.0, dc_filter=False, bypass=False):
    return {
        "drive": drive,
        "mix": mix,
        "dc_filter": dc_filter,
        "bypass": bypass,
        "loop_mode": mode,
    }


def stereo(x):
    x = np.asarray(x, dtype=np.float32)
    return np.stack([x, x])


def render(pr, x):
    return probe.render(PLUGIN, pr, stereo(x), SR)


def write(name, obj):
    OUT.mkdir(parents=True, exist_ok=True)
    path = OUT / name
    path.write_text(json.dumps(obj, indent=1) + "\n", encoding="utf-8")
    print("wrote", path)


# ---------------------------------------------------------------- static DC

DC_N = 16_000
DC_SEG = slice(10_000, 15_500)

HOLD_D0 = [0.05, 0.2, 0.5, 0.9, 0.99, 1.0, 1.001, 1.0011, 1.0012, 1.0014,
           1.01, 1.1, 2.0, 5.0]
HOLD_D12 = [0.05, 0.2, 0.4, 0.6, 0.8, 0.95, 1.0, 1.01, 1.1, 1.5, 2.0, 4.0, 8.0]
MIRROR_D0 = [0.05, 0.5, 0.9, 1.0, 1.0011, 1.0012, 1.0013, 1.0014, 1.2, 1.5,
             2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0]
MIRROR_D12 = [0.05, 0.2, 0.5, 0.9, 1.0, 1.01, 1.2, 1.5, 2.0, 2.5, 3.0, 3.5,
              4.0, 4.5, 5.0, 6.0, 8.0]
REPEAT_D0 = [0.05, 0.5, 0.9, 1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0]
REPEAT_D12 = MIRROR_D12


def dc_curve(mode, drive, us):
    g = 10.0 ** (drive / 20.0)
    rows = []
    for u in us:
        for sign in (1.0, -1.0):
            uu = sign * u
            xamp = uu / g
            x = np.full(DC_N, xamp, dtype=np.float32)
            y = render(params(mode=mode, drive=drive), x)[0].astype(np.float64)
            rows.append([float(uu), float(y[DC_SEG].mean())])
    rows.sort()
    return rows


def static():
    out = {
        "note": "DC steady-state curves; u = 10^(drive/20) * x (input amplitude after drive). "
                "drive uses the reference's stepped 0.02602 dB rows.",
        "drive": {"0": 1.0},
        "Hold_d0": dc_curve("Hold", 0.0, HOLD_D0),
        "Hold_d12": dc_curve("Hold", 12.0, HOLD_D12),
        "Mirror_d0": dc_curve("Mirror", 0.0, MIRROR_D0),
        "Mirror_d12": dc_curve("Mirror", 12.0, MIRROR_D12),
        "Repeat_d0": dc_curve("Repeat", 0.0, REPEAT_D0),
        "Repeat_d12": dc_curve("Repeat", 12.0, REPEAT_D12),
    }
    # Effective drive gain of the reference at nominal +12 dB, inferred from the
    # unclamped linear Hold points (u = 0.05, 0.2): y = G0 * g * x - B.
    # We store the raw x values alongside so the test can use the same calibration.
    out["drive"]["12_effective_ratio"] = None
    B = 2.0 ** -13
    G0 = 0.9987457424034307
    lut = {u: y for u, y in out["Hold_d12"]}
    x0 = 0.05 / (10.0 ** (12.0 / 20.0))
    g_eff = (lut[0.05] + B) / (G0 * x0)
    out["drive"]["12_effective_ratio"] = float(g_eff)
    out["drive"]["12_effective_db"] = float(20.0 * math.log10(g_eff))
    print("effective drive@12 dB:", out["drive"]["12_effective_db"], "ratio to nominal:",
          g_eff / 10.0 ** (12.0 / 20.0))
    write("static.json", out)


# -------------------------------------------------------------- linear sweep

LINEAR_FREQS = [10, 20, 30, 50, 80, 100, 150, 200, 300, 500, 700, 1000, 1500,
                2000, 3000, 4000, 5000, 6000, 7000, 8000, 9000, 10000, 11000,
                12000, 13000, 14000, 15000, 16000, 17000, 18000, 19000, 20000,
                21000, 22000, 23000]


def sine_complex(x, y, f, seg, sr=SR):
    n0, n1 = seg
    t = np.arange(n0, n1, dtype=np.float64) / sr
    w = np.exp(-2j * np.pi * f * t)
    c = np.sum(np.asarray(y, dtype=np.float64)[n0:n1] * w) * 2.0 / (n1 - n0)
    c0 = np.sum(np.asarray(x, dtype=np.float64)[n0:n1] * w) * 2.0 / (n1 - n0)
    ratio = c / c0
    return float(abs(ratio)), float(math.degrees(math.atan2(ratio.imag, ratio.real)))


def linear():
    n = SR
    t = np.arange(n, dtype=np.float64) / SR
    seg = (SR // 2, SR)
    rows = []
    for f in LINEAR_FREQS:
        x = 0.05 * np.sin(2 * np.pi * f * t)
        gw = render(params("Hold", 0.0, 100.0), x)[0]
        gd = render(params("Hold", 0.0, 0.0), x)[0]
        g_w, p_w = sine_complex(x, gw, f, seg)
        g_d, p_d = sine_complex(x, gd, f, seg)
        rows.append([f, round(g_w, 7), round(p_w, 4), round(g_d, 7), round(p_d, 4)])
        print(f"  {f:6d}: wet {g_w:.5f} {p_w:+8.2f}  dry {g_d:.5f} {p_d:+8.2f}")
    write("linear.json", {
        "note": "Steady sine response (amp 0.05, drive 0 dB, Hold, dc_filter off); "
                "[freq, wet_gain, wet_phase_deg, dry_gain, dry_phase_deg]. "
                "Phases are the plugin's rendered output (before any host latency compensation).",
        "rows": rows,
    })


# ------------------------------------------------------------- nonlinearity

NL_CASES = [
    # id, mode, freq, amp, drive, nharm
    ("hold_100_d12", "Hold", 100.0, 0.5, 12.0, 9),
    ("hold_1k_d12", "Hold", 1000.0, 0.5, 12.0, 9),
    ("mirror_100_d12", "Mirror", 100.0, 0.5, 12.0, 9),
    ("mirror_1k_d12", "Mirror", 1000.0, 0.5, 12.0, 9),
    ("repeat_100_d12", "Repeat", 100.0, 0.5, 12.0, 9),
    ("repeat_1k_d12", "Repeat", 1000.0, 0.5, 12.0, 9),
    ("hold_1k_d0_a05", "Hold", 1000.0, 0.5, 0.0, 3),
]


def nonlinear():
    n = SR
    seg = (SR // 2, SR)
    n0, n1 = seg
    t_seg = np.arange(n0, n1, dtype=np.float64) / SR
    out = {"note": "Steady-sine harmonic content (segment 0.5..1.0 s, integer cycles). "
                   "h_k complex amplitude from 2/N*sum(y*exp(-j2pi k f t)); "
                   "an input A*sin has fundamental amplitude A at -90 deg.", "cases": {}}
    for cid, mode, f, amp, drive, nh in NL_CASES:
        x = amp * np.sin(2 * np.pi * f * np.arange(n) / SR)
        y = render(params(mode, drive, 100.0), x)[0].astype(np.float64)
        ys = y[n0:n1]
        h = {}
        for k in range(1, nh + 1):
            c = np.sum(ys * np.exp(-2j * np.pi * k * f * t_seg)) * 2.0 / (n1 - n0)
            h[str(k)] = [float(c.real), float(c.imag)]
        rec = {
            "mode": mode, "f": f, "amp": amp, "drive": drive,
            "dc": float(ys.mean()),
            "peak": float(np.max(np.abs(ys))),
            "rms": float(np.sqrt(np.mean(ys ** 2))),
            "h": h,
        }
        out["cases"][cid] = rec
        print(f"  {cid}: dc {rec['dc']:+.6f} peak {rec['peak']:.5f} "
              f"|h1| {abs(complex(*h['1'])):.5f} |h3| {abs(complex(*h['3'])):.5f}")
    write("nonlinear.json", out)


# ----------------------------------------------------------------- dc filter

FILTER_FREQS = [10, 20, 30, 40, 50, 70, 100, 150, 200, 500, 1000]


def filter():
    n = SR
    t = np.arange(n, dtype=np.float64) / SR
    seg = (SR // 2, SR)
    rows = []
    for f in FILTER_FREQS:
        x = 0.05 * np.sin(2 * np.pi * f * t)
        off = render(params("Hold", 0.0, 0.0, dc_filter=False), x)[0]
        on = render(params("Hold", 0.0, 0.0, dc_filter=True), x)[0]
        g0, p0 = sine_complex(x, off, f, seg)
        g1, p1 = sine_complex(x, on, f, seg)
        rows.append([f, round(g0, 7), round(p0, 4), round(g1, 7), round(p1, 4)])
        print(f"  {f:5d}: off {g0:.5f} {p0:+8.2f}  on {g1:.5f} {p1:+8.2f}  ratio {g1/g0:.5f}")
    # mix=100 check at 20 Hz: dc_filter applies to the mixed output (post-mix).
    f = 20.0
    x = 0.05 * np.sin(2 * np.pi * f * t)
    y0 = render(params("Hold", 0.0, 100.0, dc_filter=True), x)[0]
    g_mix, p_mix = sine_complex(x, y0, f, seg)
    write("filter.json", {
        "note": "dc_filter=True vs False, dry path (mix 0, drive 0 dB, Hold); "
                "[freq, gain_off, phase_off, gain_on, phase_on]. "
                "mix100_20hz: [gain, phase] with dc_filter on (applies post-mix).",
        "rows": rows,
        "mix100_20hz": [round(g_mix, 7), round(p_mix, 4)],
    })


# ----------------------------------------------------------------- behavior

def behavior():
    out = {}
    n = 4800
    t = np.arange(n) / SR
    x = (0.31 * np.sin(2 * np.pi * 997 * t) + 0.12 * np.sin(2 * np.pi * 311 * t)).astype(np.float32)
    yb = render(params("Hold", 12.0, 100.0, dc_filter=True, bypass=True), x)[0].astype(np.float64)
    out["bypass_max_diff"] = float(np.max(np.abs(yb - x.astype(np.float64))))
    print("  bypass max diff:", out["bypass_max_diff"])
    out["silence"] = {}
    for mode in ("Hold", "Mirror", "Repeat"):
        yz = render(params(mode, 12.0, 100.0, dc_filter=False), np.zeros(n, dtype=np.float32))[0]
        out["silence"][mode] = float(np.max(np.abs(yz)))
    print("  silence:", out["silence"])

    # mix linearity on DC (drive 0 and 12, amp 0.5)
    for drive in (0.0, 12.0):
        vals = []
        for mix in (0.0, 25.0, 50.0, 75.0, 100.0):
            xx = np.full(DC_N, 0.5, dtype=np.float32)
            yy = render(params("Hold", drive, mix, dc_filter=False), xx)[0].astype(np.float64)
            vals.append(float(yy[DC_SEG].mean()))
        out[f"mix_dc_drive{int(drive)}"] = vals
        print(f"  mix DC drive {drive}:", [round(v, 9) for v in vals])

    # stereo independence: L = 1 kHz 0.3, R = 0
    n2 = 24000
    t2 = np.arange(n2) / SR
    L = 0.3 * np.sin(2 * np.pi * 1000 * t2)
    Z = np.zeros(n2)
    y_lr = probe.render(PLUGIN, params("Hold", 0.0, 100.0), np.stack([L, Z]).astype(np.float32), SR)
    y_mono = render(params("Hold", 0.0, 100.0), L)[0]
    out["stereo_right_silence_max"] = float(np.max(np.abs(y_lr[1])))
    out["stereo_left_equals_mono_max"] = float(np.max(np.abs(y_lr[0] - y_mono)))
    print("  stereo right silence max:", out["stereo_right_silence_max"],
          "left diff vs mono:", out["stereo_left_equals_mono_max"])

    # channel swap symmetry: [A, B] vs [B, A] should swap channels
    A = 0.4 * np.sin(2 * np.pi * 220 * t2)
    B = 0.25 * np.sin(2 * np.pi * 770 * t2 + 0.4)
    y_ab = probe.render(PLUGIN, params("Mirror", 12.0, 100.0), np.stack([A, B]).astype(np.float32), SR)
    y_ba = probe.render(PLUGIN, params("Mirror", 12.0, 100.0), np.stack([B, A]).astype(np.float32), SR)
    out["stereo_swap_max"] = float(max(np.max(np.abs(y_ab[0] - y_ba[1])), np.max(np.abs(y_ab[1] - y_ba[0]))))
    print("  stereo swap max:", out["stereo_swap_max"])
    write("behavior.json", out)


# ------------------------------------------------------------------- params

def params_meta():
    p = probe.load(PLUGIN, {})
    out = {}
    for k in p.parameters:
        pr = p.parameters[k]
        rec = {"type": type(pr).__name__}
        for attr in ("raw_value", "display_value"):
            try:
                rec[attr] = getattr(pr, attr)
            except Exception:
                pass
        try:
            rec["min"] = pr.min_value
            rec["max"] = pr.max_value
        except Exception:
            pass
        try:
            valid = list(pr.valid_values)
            rec["valid_count"] = len(valid)
            rec["valid_sample"] = valid[:6] + valid[-3:] if len(valid) > 9 else valid
        except Exception:
            pass
        out[k] = rec
    write("params.json", out)


def main():
    what = sys.argv[1] if len(sys.argv) > 1 else "all"
    if what in ("all", "static"):
        static()
    if what in ("all", "linear"):
        linear()
    if what in ("all", "nonlinear"):
        nonlinear()
    if what in ("all", "filter"):
        filter()
    if what in ("all", "behavior"):
        behavior()
    if what in ("all", "params"):
        params_meta()


if __name__ == "__main__":
    main()
