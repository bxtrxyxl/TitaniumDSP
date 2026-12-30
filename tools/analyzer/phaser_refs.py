#!/usr/bin/env python3
"""Regenerate kHs Phaser reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-phaser/src/lib.rs`.

Usage:
    python tools/analyzer/phaser_refs.py [all|params|static|lfo|behavior]
"""
from __future__ import annotations

import json
import math
import sys
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Phaser.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-phaser"
SR = 48_000


def raw(v: float) -> str:
    return f"@{v:.10f}"


def raw_cut(fc: float) -> str:
    return raw(math.log(fc / 40.0) / math.log(250.0))


def raw_rate(r: float) -> str:
    return raw(math.log(r / 0.05) / math.log(120.0))


def params(
    order: int = 1,
    cutoff: float = 500.0,
    depth: float = 0.0,
    rate: float = 0.6,
    spread: float = 0.0,
    mix: float = 100.0,
    bypass: bool = False,
    raw_vals: bool = True,
) -> dict:
    return {
        "order": raw((order - 1) / 6.0),
        "cutoff": raw_cut(cutoff),
        "depth": raw(depth / 100.0),
        "rate": raw_rate(rate),
        "spread": raw(spread / 100.0),
        "mix": raw(mix / 100.0),
        "bypass": bool(bypass),
    }


def impulse(params_: dict, at: int, tail: int, stereo_in: bool = True) -> np.ndarray:
    n = at + tail
    if n % 2:
        n += 1
    x = np.zeros(n, dtype=np.float32)
    x[at] = 1.0
    inp = np.stack([x, x]) if stereo_in else x[None, :]
    y = probe.render(PLUGIN, params_, inp, SR)
    y = np.asarray(y, dtype=np.float64)
    return y[:, at:at + tail]


def fc_from_impulse(h: np.ndarray) -> float:
    """Recover effective RBJ all-pass cutoff from first two impulse samples."""
    h0 = float(h[0])
    if h0 <= 0.0:
        return float("nan")
    alpha = 1.0 / h0 - 1.0
    if alpha <= 0.0:
        return float("nan")
    sw = math.sqrt(2.0) * alpha  # sin(w0) = 2 Q alpha, Q = 1/sqrt(2)
    if sw >= 1.0:
        return float("nan")
    w = math.asin(sw)
    cosw = -float(h[1]) * (1.0 + alpha) ** 2 / (2.0 * alpha)
    if cosw < 0.0:
        w = math.pi - w
    return w * SR / (2.0 * math.pi)


def fc_at(params_: dict, at: int, ch: int = 0, tail: int = 4) -> float:
    y = impulse(params_, at, tail)
    return fc_from_impulse(y[ch])


def tri_trough(deg):
    x = np.mod(deg, 360.0)
    return np.where(x < 180.0, -1.0 + 2.0 * x / 180.0, 1.0 - 2.0 * (x - 180.0) / 180.0)


def fit_cycle(times, fc, rate, cut):
    """Fit ln(fc/cut) = A * tri(rate*t*360 + d), return (max_resid, d_deg, A)."""
    t = np.asarray(times, dtype=np.float64) / SR
    y = np.log(np.asarray(fc, dtype=np.float64) / cut)
    ph = np.mod(rate * t * 360.0, 360.0)
    yc = np.asarray(y, dtype=np.float64)
    best = None
    for d in np.linspace(-180.0, 180.0, 1441):
        b = tri_trough(ph + d)
        bb = float(b @ b)
        a = float(b @ yc) / bb if bb > 0 else 0.0
        r = float(np.max(np.abs(yc - a * b)))
        if best is None or r < best[0]:
            best = (r, float(d), a)
    return best


def save(name: str, obj: dict) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text(json.dumps(obj, indent=1), encoding="utf-8", newline="\n")
    print(f"wrote {name} ({len(json.dumps(obj))} bytes)")


def do_params() -> None:
    data = {
        "plugin": "kHs Phaser.vst3",
        "sample_rate": SR,
        "parameters": {
            "bypass": {"default": False, "type": "bool"},
            "order": {"default": 3, "min": 1, "max": 7, "step": 1, "raw_default": 1.0 / 3.0},
            "cutoff": {
                "default_hz": 500.0,
                "min_hz": 40.0,
                "max_hz": 10000.0,
                "raw_mapping": "hz = 40 * 250^raw (log)",
            },
            "depth": {"default": 50.0, "min": 0.0, "max": 100.0, "unit": "%"},
            "rate": {
                "default_hz": 0.6,
                "min_hz": 0.05,
                "max_hz": 6.0,
                "raw_mapping": "hz = 0.05 * 120^raw (log)",
            },
            "spread": {"default": 50.0, "min": 0.0, "max": 100.0, "unit": "%"},
            "mix": {"default": 100.0, "min": 0.0, "max": 100.0, "unit": "%"},
            "midi": {"default": "", "type": "string"},
        },
    }
    save("params.json", data)


FREQS = [
    10, 20, 50, 100, 200, 400, 500, 800, 1000, 1500, 2000, 3000, 5000,
    7000, 10000, 12000, 15000, 18000, 20000, 22000, 23000,
]
STATIC_TAIL = 8192


def static_row(tag: str, order: int, cutoff: float, mix: float, depth: float = 0.0,
               rate: float = 0.6, spread: float = 0.0) -> dict:
    pr = params(order=order, cutoff=cutoff, depth=depth, rate=rate, spread=spread, mix=mix)
    y = impulse(pr, 48_000, STATIC_TAIL)
    h = y[0]
    t = np.arange(STATIC_TAIL, dtype=np.float64) / SR
    gains = []
    phases = []
    for f in FREQS:
        c = np.exp(-2j * np.pi * f * t)
        H = np.sum(h * c)
        gains.append(round(20.0 * math.log10(max(abs(H), 1e-15)), 6))
        phases.append(round(math.degrees(math.atan2(H.imag, H.real)), 5))
    return {
        "tag": tag,
        "order": order,
        "cutoff": cutoff,
        "mix": mix,
        "depth": depth,
        "rate": rate,
        "spread": spread,
        "h": [round(float(v), 8) for v in h[:24]],
        "freqs": FREQS,
        "gain_db": gains,
        "phase_deg": phases,
    }


def do_static() -> None:
    rows = []
    for o in range(1, 8):
        rows.append(static_row(f"order{o}_cut500_d0", o, 500.0, 100.0))
    for c in [40.0, 100.0, 200.0, 1000.0, 2000.0, 5000.0, 10000.0]:
        rows.append(static_row(f"order1_cut{c:g}_d0", 1, c, 100.0))
    for m in [0.0, 25.0, 50.0, 75.0]:
        rows.append(static_row(f"order1_cut500_mix{m:g}", 1, 500.0, m))
    rows.append(static_row("order3_cut500_mix50", 3, 500.0, 50.0))
    rows.append(static_row("order7_cut2000_mix100", 7, 2000.0, 100.0))
    save("static.json", {"sample_rate": SR, "impulse_at": 48_000, "freqs": FREQS, "rows": rows})


def do_lfo() -> None:
    # 1) one full cycle at default rate 0.6 (cut 500, depth 50, spread 0, order1)
    cfg = params(order=1, cutoff=500.0, depth=50.0, rate=0.6, spread=0.0, mix=100.0)
    times = [48_000 + k * 2000 for k in range(40)]
    fc = [fc_at(cfg, at) for at in times]
    r, d, A = fit_cycle(times, fc, 0.6, 500.0)
    cycle = {"config": {"cutoff": 500.0, "depth": 50.0, "rate": 0.6, "spread": 0.0},
             "times": times, "fc": [round(v, 5) for v in fc],
             "fit": {"resid": r, "phase_deg": d, "amp_ln": A}}

    # 2) depth sweep at cutoff 1000, rate 0.6
    period = SR / 0.6
    ts12 = [48_000 + int(round((k + 0.5) * period / 12.0)) for k in range(12)]
    depth_rows = []
    for dep in [10.0, 25.0, 50.0, 75.0, 100.0]:
        c = params(order=1, cutoff=1000.0, depth=dep, rate=0.6, spread=0.0, mix=100.0)
        fcs = [fc_at(c, at) for at in ts12]
        r, d, A = fit_cycle(ts12, fcs, 0.6, 1000.0)
        depth_rows.append({"depth": dep, "cutoff": 1000.0, "times": ts12,
                           "fc": [round(v, 5) for v in fcs],
                           "fit": {"resid": r, "phase_deg": d, "amp_ln": A}})

    # 3) stereo spread sweep at cutoff 500, depth 50, rate 0.6
    spread_rows = []
    for sp in [0.0, 25.0, 50.0, 75.0, 100.0]:
        c = params(order=1, cutoff=500.0, depth=50.0, rate=0.6, spread=sp, mix=100.0)
        fl = []
        fr = []
        for at in ts12:
            y = impulse(c, at, 4)
            fl.append(fc_from_impulse(y[0]))
            fr.append(fc_from_impulse(y[1]))
        rl, dl, al = fit_cycle(ts12, fl, 0.6, 500.0)
        rr, dr, ar = fit_cycle(ts12, fr, 0.6, 500.0)
        # Normalize phases into positive-amplitude triangle convention.
        if dl > 90 or dl < -90:
            pass
        spread_rows.append({
            "spread": sp, "cutoff": 500.0, "depth": 50.0, "rate": 0.6, "times": ts12,
            "fc_l": [round(v, 5) for v in fl], "fc_r": [round(v, 5) for v in fr],
            "fit_l": {"resid": rl, "phase_deg": dl, "amp_ln": al},
            "fit_r": {"resid": rr, "phase_deg": dr, "amp_ln": ar},
        })

    # 4) rate sweep at cutoff 1000, depth 50, spread 0
    rate_rows = []
    for rate in [0.2, 1.0, 2.0, 6.0]:
        per = SR / rate
        ts8 = [int(round((1.05 + (k + 0.5) * per / SR / 8.0) * SR)) for k in range(8)]
        c = params(order=1, cutoff=1000.0, depth=50.0, rate=rate, spread=0.0, mix=100.0)
        fcs = [fc_at(c, at) for at in ts8]
        r, d, A = fit_cycle(ts8, fcs, rate, 1000.0)
        rate_rows.append({"rate": rate, "cutoff": 1000.0, "depth": 50.0,
                          "times": ts8, "fc": [round(v, 5) for v in fcs],
                          "fit": {"resid": r, "phase_deg": d, "amp_ln": A}})

    # 5) clamps: high cutoff/depth peak clamps at 0.49*sr, low cutoff/depth trough goes low
    ch = params(order=1, cutoff=10000.0, depth=100.0, rate=0.6, spread=0.0, mix=100.0)
    high_times = []
    for ph in [60, 90, 120, 135, 150, 165, 180, 195, 210, 225, 240, 270, 300]:
        at = int(round((ph / 360.0) / 0.6 * SR)) + int(round(2.0 / 0.6 * SR))
        high_times.append(at)
    high_fc = [fc_at(ch, at) for at in high_times]

    cl = params(order=1, cutoff=40.0, depth=100.0, rate=0.6, spread=0.0, mix=100.0)
    low_phases = [0, 18, 36, 54, 72, 90, 120, 150, 180]
    low_times = [int(round(1.6666666667 * SR + ph / 360.0 / 0.6 * SR)) for ph in low_phases]
    low_fc = [fc_at(cl, at) for at in low_times]

    clamps = {
        "high": {"cutoff": 10000.0, "depth": 100.0, "phases": [60, 90, 120, 135, 150, 165, 180, 195, 210, 225, 240, 270, 300],
                 "times": high_times, "fc": [round(v, 5) for v in high_fc], "fc_max": 23520.0},
        "low": {"cutoff": 40.0, "depth": 100.0, "phases": low_phases,
                "times": low_times, "fc": [round(v, 5) for v in low_fc]},
    }
    save("lfo.json", {"sample_rate": SR, "cycle": cycle, "depth_sweep": depth_rows,
                      "spread_sweep": spread_rows, "rate_sweep": rate_rows, "clamps": clamps})


def do_behavior() -> None:
    # bypass impulse
    pb = params(order=1, cutoff=500.0, depth=50.0, rate=0.6, spread=0.0, mix=100.0, bypass=True)
    yb = impulse(pb, 48_000, 16)
    bypass = {"h_l": [round(float(v), 8) for v in yb[0]],
              "max_non_delta": float(max(np.max(np.abs(yb[0, 1:])), np.max(np.abs(yb[1, 1:])))),
              "delta_err": float(abs(yb[0, 0] - 1.0))}
    # silence output
    z = np.zeros((2, 4096), dtype=np.float32)
    ys = probe.render(PLUGIN, params(order=3, cutoff=500.0, depth=50.0, rate=0.6, spread=50.0, mix=100.0), z, SR)
    silence = {"max_abs": float(np.max(np.abs(ys)))}
    # stereo: left impulse, right silence -> right output should stay 0; left matches mono-left
    pr = params(order=3, cutoff=500.0, depth=50.0, rate=0.6, spread=50.0, mix=100.0)
    n = 48_000 + 32
    if n % 2:
        n += 1
    xl = np.zeros(n, dtype=np.float32)
    xl[48_000] = 1.0
    xr = np.zeros(n, dtype=np.float32)
    yr = np.asarray(probe.render(PLUGIN, pr, np.stack([xl, xr]), SR), dtype=np.float64)
    h_l = yr[0, 48_000:48_032]
    h_r = yr[1, 48_000:48_032]
    stereo = {"left_impulse_right_silence": {
        "h_l": [round(float(v), 8) for v in h_l],
        "h_r_max": float(np.max(np.abs(h_r))),
    }}
    # spread 0 -> L == R exactly
    p0 = params(order=3, cutoff=500.0, depth=50.0, rate=0.6, spread=0.0, mix=100.0)
    y0 = impulse(p0, 48_000, 64)
    stereo["spread0_lr_max_diff"] = float(np.max(np.abs(y0[0] - y0[1])))
    stereo["spread0_h_l"] = [round(float(v), 8) for v in y0[0, :24]]
    # mix 0 dry passthrough
    pm0 = params(order=3, cutoff=500.0, depth=50.0, rate=0.6, spread=0.0, mix=0.0)
    ym0 = impulse(pm0, 48_000, 16)
    # LFO free-runs through silence: impulse after N seconds of silence must see
    # the same LFO phase as an impulse at the same sample index from the start.
    psil = params(order=1, cutoff=500.0, depth=50.0, rate=0.6, spread=0.0, mix=100.0)
    sil_times = [48_000, 48_000 + 8_000, 48_000 + 20_000, 48_000 + 40_000,
                 48_000 + 53_333, 48_000 + 66_666]
    sil_fc = [fc_at(psil, at) for at in sil_times]
    behavior = {
        "bypass": bypass,
        "silence": silence,
        "stereo": stereo,
        "mix0": {"h_l": [round(float(v), 8) for v in ym0[0]],
                 "max_non_delta": float(max(np.max(np.abs(ym0[0, 1:])), np.max(np.abs(ym0[1, 1:])))),
                 "delta_err": float(abs(ym0[0, 0] - 1.0))},
        "silence_lfo": {"cutoff": 500.0, "depth": 50.0, "rate": 0.6,
                        "times": sil_times, "fc": [round(v, 5) for v in sil_fc]},
    }
    save("behavior.json", behavior)


def main() -> None:
    which = sys.argv[1] if len(sys.argv) > 1 else "all"
    t0 = time.time()
    if which in ("all", "params"):
        do_params()
    if which in ("all", "static"):
        do_static()
    if which in ("all", "lfo"):
        do_lfo()
    if which in ("all", "behavior"):
        do_behavior()
    print("done in %.1fs" % (time.time() - t0))


if __name__ == "__main__":
    main()
