#!/usr/bin/env python3
"""Regenerate kHs Chorus reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-chorus/src/lib.rs`.

Model (48 kHz, SR-scalable), recovered from impulse probes:
- LFO phase theta(n) = 2*pi*rate*n/SR (starts at 0 at n = 0).
- Voice delay in samples: d(n) = base_ms*SR/1000 + 1 + A*(1+sin(theta+psi)),
  A = depth_ms/2 * SR/1000.
- taps = 2: dry (1 - m/2), one voice per channel, gain m/2, base_ms = delay,
  psi_L = 0, psi_R = pi * spread/100.
- taps = 3: dry (1 - m), three voices with gain g = 0.6*m:
  A: base 0 ms,         psi 0,       gains L=g R=g
  B: base 0.5*delay ms, psi +120deg, gains L=g R=(1-s)*g
  C: base 1.0*delay ms, psi -120deg, gains L=(1-s)*g R=g
- Fractional read: 4-tap Catmull-Rom interpolation.

Usage:
    python tools/analyzer/chorus_refs.py [all|params|static|lfo|behavior]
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

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Chorus.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-chorus"
SR = 48_000
PERIOD = 80_000  # LFO period for rate = 0.6 Hz at 48 kHz
WIN = 12
HALF = 5


def raw(v: float) -> str:
    return f"@{v:.10f}"


def rlog(v: float, lo: float, hi: float) -> str:
    return raw(math.log(v / lo) / math.log(hi / lo))


def params(
    delay: float = 4.0,
    rate: float = 0.6,
    depth: float = 4.0,
    spread: float = 100.0,
    mix: float = 100.0,
    taps: int = 2,
    bypass: bool = False,
) -> dict:
    return {
        "delay": rlog(delay, 0.5, 100.0),
        "rate": rlog(rate, 0.05, 10.0),
        "depth": rlog(depth, 0.5, 100.0),
        "spread": raw(spread / 100.0),
        "mix": raw(mix / 100.0),
        "taps": raw((taps - 2) / 1.0),
        "bypass": bool(bypass),
    }


def crw(f: float):
    return (
        -0.5 * f + f * f - 0.5 * f**3,
        1.0 - 2.5 * f * f + 1.5 * f**3,
        0.5 * f + 2.0 * f * f - 1.5 * f**3,
        -0.5 * f * f + 0.5 * f**3,
    )


def voice_delay(n: float, base: float, amp: float, rate: float, psi: float, amp_offset: float) -> float:
    return base + 1.0 + amp * (amp_offset + math.sin(2.0 * math.pi * rate * n / SR + psi))


def solve_echo(t0: int, base: float, amp: float, rate: float, psi: float, amp_offset: float) -> float:
    n = t0 + base + amp * (amp_offset + 1.0)
    for _ in range(8):
        n = t0 + voice_delay(n, base, amp, rate, psi, amp_offset)
    return n


def model_window(t0: int, start: int, base: float, amp: float, rate: float, psi: float,
                 gain: float, amp_offset: float):
    out = np.zeros(WIN)
    for k in range(WIN):
        n = start + k
        p = n - voice_delay(float(n), base, amp, rate, psi, amp_offset)
        i = math.floor(p)
        f = p - i
        j = t0 - (i - 1)
        if 0 <= j <= 3:
            out[k] = gain * crw(f)[j]
    return out


def voices_for(delay, depth, spread, mix, taps):
    """Return (amp, voices, dry). All voices delay = base + 1 + A*(1 + sin(theta+psi))."""
    m = mix / 100.0
    s = spread / 100.0
    amp = depth * 0.5 * SR / 1000.0
    if taps == 2:
        return amp, [
            dict(name="lr", base_ms=delay, psi_l=0.0, psi_r=math.pi * s, gain_l=0.5 * m, gain_r=0.5 * m,
                 amp_offset=1.0),
        ], 1.0 - 0.5 * m
    g = 0.6 * m
    return amp, [
        dict(name="a", base_ms=0.0, psi_l=0.0, psi_r=0.0, gain_l=g, gain_r=g, amp_offset=1.0),
        dict(name="b", base_ms=0.5 * delay, psi_l=2.0 * math.pi / 3.0, psi_r=2.0 * math.pi / 3.0,
             gain_l=g, gain_r=(1.0 - s) * g, amp_offset=1.0),
        dict(name="c", base_ms=1.0 * delay, psi_l=-2.0 * math.pi / 3.0, psi_r=-2.0 * math.pi / 3.0,
             gain_l=(1.0 - s) * g, gain_r=g, amp_offset=1.0),
    ], 1.0 - m


def render_mono_or_stereo(pr, x_stereo, stereo=True):
    inp = x_stereo if stereo else x_stereo[:1]
    y = np.asarray(probe.render(PLUGIN, pr, inp, SR), dtype=np.float64)
    return y


def make_row(tag, delay, rate, depth, spread, mix, taps, phase_deg, tail=0, amp_in=1.0, t0=None):
    if t0 is None:
        period = SR / rate
        t0 = int(round(80_000 + (phase_deg / 360.0) * period))
    amp, voices, dry = voices_for(delay, depth, spread, mix, taps)
    if tail <= 0:
        tail = max(int(round(v["base_ms"] * SR / 1000.0 + 1.0 + amp * (v["amp_offset"] + 1.0) + 4 * WIN))
                   for v in voices)
    n_total = t0 + tail
    if n_total % 2:
        n_total += 1
    x = np.zeros(n_total, dtype=np.float32)
    x[t0] = amp_in
    y = render_mono_or_stereo(params(delay, rate, depth, spread, mix, taps), np.stack([x, x]))
    echoes = []
    err = 0.0
    for v in voices:
        base = v["base_ms"] * SR / 1000.0
        lc = int(round(solve_echo(t0, base, amp, rate, v["psi_l"], v["amp_offset"]))) - HALF
        rc = int(round(solve_echo(t0, base, amp, rate, v["psi_r"], v["amp_offset"]))) - HALF
        lw = y[0, lc:lc + WIN]
        rw = y[1, rc:rc + WIN]
        ml = model_window(t0, lc, base, amp, rate, v["psi_l"], v["gain_l"] * amp_in, v["amp_offset"])
        mr = model_window(t0, rc, base, amp, rate, v["psi_r"], v["gain_r"] * amp_in, v["amp_offset"])
        err = max(err, float(np.max(np.abs(lw - ml))), float(np.max(np.abs(rw - mr))))
        echoes.append({
            "voice": v["name"],
            "l_center": lc,
            "r_center": rc,
            "l": [round(float(z), 7) for z in lw],
            "r": [round(float(z), 7) for z in rw],
        })
    return {
        "tag": tag,
        "delay": delay,
        "rate": rate,
        "depth": depth,
        "spread": spread,
        "mix": mix,
        "taps": taps,
        "t0": t0,
        "y_t0_l": round(float(y[0, t0]), 7),
        "y_t0_r": round(float(y[1, t0]), 7),
        "echoes": echoes,
    }, err


def save(name: str, obj: dict) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text(json.dumps(obj, indent=1), encoding="utf-8", newline="\n")
    print(f"wrote {name} ({len(json.dumps(obj))} bytes)")


def do_params() -> None:
    data = {
        "plugin": "kHs Chorus.vst3",
        "sample_rate": SR,
        "parameters": {
            "bypass": {"default": False, "type": "bool"},
            "delay": {
                "default_ms": 4.0,
                "min_ms": 0.5,
                "max_ms": 100.0,
                "raw_mapping": "ms = 0.5 * 200^raw (log)",
            },
            "rate": {
                "default_hz": 0.6,
                "min_hz": 0.05,
                "max_hz": 10.0,
                "raw_mapping": "hz = 0.05 * 200^raw (log)",
            },
            "depth": {
                "default_ms": 4.0,
                "min_ms": 0.5,
                "max_ms": 100.0,
                "raw_mapping": "ms = 0.5 * 200^raw (log)",
            },
            "spread": {"default": 100.0, "min": 0.0, "max": 100.0, "unit": "%"},
            "mix": {"default": 100.0, "min": 0.0, "max": 100.0, "unit": "%"},
            "taps": {"default": 2, "min": 2, "max": 3, "raw_mapping": "taps = 2 + raw (threshold 0.5)"},
        },
    }
    save("params.json", data)


def do_static() -> None:
    rows = []
    extremes = []

    def add(tag, delay, rate, depth, spread, mix, taps, phase, tail=0, amp_in=1.0, bucket=None):
        row, err = make_row(tag, delay, rate, depth, spread, mix, taps, phase, tail, amp_in)
        (rows if bucket is None else bucket).append(row)
        print(f"  {tag}: model-vs-ref max |diff| = {err:.2e}")
        return err

    worst = 0.0
    # mix sweep, taps=2 (phase 45 deg, spread 100)
    for mix in (0.0, 25.0, 50.0, 75.0, 100.0):
        worst = max(worst, add(f"t2_mix{mix:g}", 4.0, 0.6, 4.0, 100.0, mix, 2, 45.0))
    # spread sweep, taps=2 (phase 90 deg, gain fixed, R phase moves)
    for sp in (0.0, 25.0, 50.0, 75.0, 100.0):
        worst = max(worst, add(f"t2_spread{sp:g}", 4.0, 0.6, 4.0, sp, 100.0, 2, 90.0))
    # mix sweep, taps=3 (phase 45 deg)
    for mix in (0.0, 25.0, 50.0, 75.0, 100.0):
        worst = max(worst, add(f"t3_mix{mix:g}", 4.0, 0.6, 4.0, 100.0, mix, 3, 45.0))
    # spread sweep, taps=3 (gains only)
    for sp in (0.0, 50.0, 100.0):
        worst = max(worst, add(f"t3_spread{sp:g}", 4.0, 0.6, 4.0, sp, 100.0, 3, 45.0))
    # low-delay extremes
    worst = max(worst, add("t2_min_delay", 0.5, 0.6, 0.5, 100.0, 100.0, 2, 270.0))
    worst = max(worst, add("t3_min_delay", 0.5, 0.6, 0.5, 100.0, 100.0, 3, 270.0))
    # large base delay with small depth (buffer sizing)
    worst = max(worst, add("t2_delay100_depth4", 100.0, 0.6, 4.0, 100.0, 100.0, 2, 90.0))
    worst = max(worst, add("t3_delay20_depth4", 20.0, 0.6, 4.0, 100.0, 100.0, 3, 45.0))
    worst = max(worst, add("t3_delay100_depth4", 100.0, 0.6, 4.0, 100.0, 100.0, 3, 210.0))
    # max delay + max depth: reference LFO wanders by up to ~2 samples here,
    # so these are compared by centroid/area in the tests, not sample-by-sample.
    for tag, taps, phase in (("t2_max_delay", 2, 90.0), ("t3_max_delay", 3, 210.0)):
        add(tag, 100.0, 0.6, 100.0, 100.0, 100.0, taps, phase, bucket=extremes)
    save("static.json", {"sample_rate": SR, "window": WIN, "rows": rows, "extremes": extremes})
    print(f"static worst model-vs-ref (rows): {worst:.2e}")


def do_lfo() -> None:
    def cycle(tag, delay, depth, rate, spread, phases, taps=2):
        rows = []
        for ph in phases:
            row, err = make_row(f"{tag}_{ph:g}", delay, rate, depth, spread, 100.0, taps, ph,
                                tail=0)
            rows.append(row)
            print(f"  {tag} {ph:g} deg: err {err:.2e}")
        return rows

    data = {"sample_rate": SR, "window": WIN, "period": PERIOD}
    data["taps2_cycle"] = cycle("t2_cycle", 4.0, 4.0, 0.6, 100.0,
                                [k * 22.5 for k in range(16)])
    data["spread50_cycle"] = cycle("t2_spread50", 4.0, 4.0, 0.6, 50.0,
                                   [k * 45.0 for k in range(8)])
    data["delay20_depth4"] = cycle("t2_d20_D4", 20.0, 4.0, 0.6, 100.0,
                                   [k * 45.0 for k in range(8)])
    data["depth10"] = cycle("t2_d4_D10", 4.0, 10.0, 0.6, 100.0,
                            [k * 45.0 for k in range(8)])
    data["taps3_cycle"] = cycle("t3_cycle", 4.0, 4.0, 0.6, 100.0,
                                [k * 22.5 for k in range(16)], taps=3)
    data["taps3_delay20_depth4"] = cycle("t3_d20_D4", 20.0, 4.0, 0.6, 100.0,
                                         [k * 45.0 for k in range(8)], taps=3)
    save("lfo.json", data)


def do_behavior() -> None:
    period = PERIOD
    t0 = period + 10_000  # 45 deg
    n = t0 + 800
    if n % 2:
        n += 1

    def render_pair(pr, x):
        return render_mono_or_stereo(pr, x)

    # bypass
    xb = np.zeros(n, dtype=np.float32)
    xb[t0] = 1.0
    yb = render_pair(params(bypass=True), np.stack([xb, xb]))
    bypass = {
        "y_l": [round(float(v), 7) for v in yb[0, t0:t0 + 8]],
        "y_r": [round(float(v), 7) for v in yb[1, t0:t0 + 8]],
        "max_non_delta": round(float(max(np.max(np.abs(yb[0, t0 + 1:])),
                                         np.max(np.abs(yb[1, t0 + 1:])))), 9),
        "delta_err": round(float(abs(yb[0, t0] - 1.0)), 9),
    }

    # silence
    z = np.zeros((2, 8192), dtype=np.float32)
    ys = render_mono_or_stereo(params(), z)
    silence = {"max_abs": round(float(np.max(np.abs(ys))), 12)}

    # left impulse, right silence
    xl = np.zeros(n, dtype=np.float32)
    xl[t0] = 1.0
    xr = np.zeros(n, dtype=np.float32)
    yr = render_pair(params(), np.stack([xl, xr]))
    row, _ = make_row("both", 4.0, 0.6, 4.0, 100.0, 100.0, 2, 45.0)
    lc = row["echoes"][0]["l_center"]
    rc = row["echoes"][0]["r_center"]
    stereo = {
        "left_impulse_right_silence": {
            "t0": t0,
            "l_window": [round(float(v), 7) for v in yr[0, lc:lc + WIN]],
            "r_center_max": round(float(np.max(np.abs(yr[1]))), 9),
        },
        "left_only_vs_both": {
            "l_max_diff": round(float(np.max(np.abs(yr[0] - render_pair(
                params(), np.stack([xl, xl]))[0]))), 9),
        },
    }

    # spread 0 -> L == R
    y0 = render_pair(params(spread=0.0), np.stack([xb, xb]))
    stereo["spread0_lr_max_diff"] = round(float(np.max(np.abs(y0[0] - y0[1]))), 9)

    # mono input (1 channel): compare with stereo L / R
    ym = render_mono_or_stereo(params(), np.stack([xb, xb]), stereo=False)
    ydef = render_pair(params(), np.stack([xb, xb]))
    stereo["mono"] = {
        "shape": list(ym.shape),
        "max_diff_to_default_l": round(float(np.max(np.abs(ym[0] - ydef[0]))), 7),
        "max_diff_to_default_r": round(float(np.max(np.abs(ym[0] - ydef[1]))), 7),
        "t0_val": round(float(ym[0, t0]), 7),
    }

    # linearity / clipping: default taps=2 spread=0 at 45 deg, amplitudes 0.25..4
    lin = []
    lin_row, _ = make_row("lin", 4.0, 0.6, 4.0, 0.0, 100.0, 2, 45.0)
    lc = lin_row["echoes"][0]["l_center"]
    for amp in (0.25, 0.5, 1.0, 2.0, 4.0):
        x = np.zeros(n, dtype=np.float32)
        x[t0] = amp
        y = render_pair(params(spread=0.0), np.stack([x, x]))
        win = y[0, lc:lc + WIN]
        lin.append({
            "amp": amp,
            "dry": round(float(y[0, t0]), 7),
            "echo": [round(float(v), 7) for v in win],
            "peak": round(float(np.max(np.abs(win))), 7),
            "peak_per_amp": round(float(np.max(np.abs(win)) / amp), 7),
        })
    # taps=3 mix 100 amp 1 and 2
    lin3 = []
    for amp in (1.0, 2.0):
        x = np.zeros(n, dtype=np.float32)
        x[t0] = amp
        y = render_pair(params(taps=3), np.stack([x, x]))
        lin3.append({"amp": amp, "peak": round(float(np.max(np.abs(y[0, t0:]))), 7),
                     "head": [round(float(v), 7) for v in y[0, t0:t0 + 6]]})
    behavior = {
        "bypass": bypass,
        "silence": silence,
        "stereo": stereo,
        "linearity_taps2": lin,
        "linearity_taps3": lin3,
    }
    save("behavior.json", behavior)


def main() -> None:
    which = sys.argv[1] if len(sys.argv) > 1 else "all"
    t_start = time.time()
    if which in ("all", "params"):
        do_params()
    if which in ("all", "static"):
        do_static()
    if which in ("all", "lfo"):
        do_lfo()
    if which in ("all", "behavior"):
        do_behavior()
    print("done in %.1fs" % (time.time() - t_start))


if __name__ == "__main__":
    main()

