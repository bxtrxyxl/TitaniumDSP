#!/usr/bin/env python3
"""Regenerate kHs Ensemble reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-ensemble/src/lib.rs`.

Measured reference behaviour (48 kHz, pedalboard host, raw parameters):
- Latency 722 samples (probe output shifted left by 722).
- Channels are independent: L input -> L output only, R input -> R output only.
- V voices (2..16), each a modulated delay line: raw delay
  D = 722 + d_ms*SR/1000 samples (reported latency 722; probe-domain peak is
  shifted by -722, so probe delay = d_ms*SR/1000 samples; d_ms in [-15, +15]).
  The raw output peak of a voice sits at t0 + D; the probe-domain peak sits at
  t0 - 722 + D.
- Per-voice pan: p_v in {+1: left, 0: centre, -1: right} with
  g_L = sqrt(2)*cos(pi/4*(1 - spread*p_v)), g_R = sqrt(2)*sin(...),
  wet = (1/sqrt(V)) * sum_v g_ch,v * t_v.
- Motion (Random/Symmetric/Sine) selects the per-voice modulation pattern
  and the cold (detune = 0, impulse in silence) delay table; measured cold
  delay tables and pan patterns are stored in static.json.
- Mix is the linear blend (1 - m)*dry + m*wet, bypass is a passthrough; both
  are identity in the probe domain (the plugin delays everything by 722).

The active-state modulation trajectories of the reference (including its
internal phase rotation / Hilbert behaviour) are only approximated by the
replica; lfo.json stores the measured rate, depth and harmonic residual of
the modulation of each Motion as observed on a 1 kHz sine carrier.

Usage:
    python tools/analyzer/ensemble_refs.py [all|params|static|lfo|behavior]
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

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Ensemble.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-ensemble"
SR = 48_000
LAT = 722
T0 = 32_000          # warm impulse position (multiple of 8000 -> cold phase 0)
COLD_N = T0 + 2400
MOTIONS = ("Sine", "Symmetric", "Random")
MOTION_RAW = {"Random": 0.0, "Symmetric": 0.5, "Sine": 1.0}


def raw(v: float) -> str:
    return f"@{v:.10f}"


def params(voices: int = 2, detune: float = 0.0, spread: float = 100.0,
           mix: float = 100.0, motion: str = "Sine", bypass: bool = False) -> dict:
    return {
        "voices": raw((voices - 2) / 14.0),
        "detune": raw(detune / 100.0),
        "spread": raw(spread / 100.0),
        "mix": raw(mix / 100.0),
        "motion": raw(MOTION_RAW[motion]),
        "bypass": bool(bypass),
    }


def render(pr: dict, xx: np.ndarray) -> np.ndarray:
    y = np.asarray(probe.render(PLUGIN, pr, xx, SR), dtype=np.float64)
    return y


def save(name: str, obj: dict) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text(json.dumps(obj, indent=1), encoding="utf-8", newline="\n")
    print(f"wrote {name} ({len(json.dumps(obj))} bytes)", flush=True)


def impulse(t0: int = T0, n: int = COLD_N) -> np.ndarray:
    x = np.zeros(n, dtype=np.float32)
    x[t0] = 1.0
    return np.stack([x, x])


def peak_index(seg: np.ndarray) -> int:
    return int(np.argmax(np.abs(seg)))


def do_params() -> None:
    data = {
        "plugin": "kHs Ensemble.vst3",
        "sample_rate": SR,
        "latency_samples": LAT,
        "parameters": {
            "bypass": {"default": False, "type": "bool"},
            "voices": {
                "default": 8, "min": 2, "max": 16, "discrete": True,
                "raw_mapping": "voices = round(2 + 14 * raw)",
            },
            "detune": {"default": 50.0, "min": 0.0, "max": 100.0, "unit": "%",
                       "raw_mapping": "detune = 100 * raw"},
            "spread": {"default": 100.0, "min": 0.0, "max": 100.0, "unit": "%",
                       "raw_mapping": "spread = 100 * raw"},
            "mix": {"default": 100.0, "min": 0.0, "max": 100.0, "unit": "%",
                    "raw_mapping": "mix = 100 * raw"},
            "motion": {"default": "Sine", "values": ["Random", "Symmetric", "Sine"],
                       "raw_mapping": "index = round(2 * raw) (0 Random, 1 Symmetric, 2 Sine)"},
        },
        "note": "defaults are the StudioBundle defaults (not probed); ranges, ids and "
                "raw mappings were recovered from parameter sweeps on the installed VST3.",
    }
    save("params.json", data)


def measure_cold() -> dict:
    """Per motion: cold delay table, peak amps/signs and pan pattern for V=2..16."""
    xx = impulse()
    result = {}
    for motion in MOTIONS:
        # spread = 0 -> both channels full weight, S_V = sqrt(V) * y_V = sum_{v<V} t_v
        S = {}
        for V in range(2, 17):
            y = render(params(voices=V, spread=0.0, motion=motion), xx)
            S[V] = math.sqrt(V) * y[0]
        # spread = 100 -> per-voice L/R via the same nesting
        U = {}
        for V in range(2, 17):
            U[V] = math.sqrt(V) * render(params(voices=V, spread=100.0, motion=motion), xx)
        delays = [0] * 16
        amps = [0.0] * 16
        signs = [0] * 16
        pan = ["0"] * 16
        # V = 2: voice 0 on L (p=+1), voice 1 on R (p=-1)
        base = T0 - LAT
        for v, ch in ((0, 0), (1, 1)):
            seg = U[2][ch]
            j = peak_index(seg[base:base + 1500])
            delays[v] = j
            amps[v] = round(float(abs(seg[base + j]) / math.sqrt(2.0)), 4)
            signs[v] = 1 if seg[base + j] >= 0 else -1
            pan[v] = "+" if ch == 0 else "-"
        for V in range(3, 17):
            v = V - 1
            d = S[V] - S[V - 1]
            j = peak_index(d[base:base + 1500])
            delays[v] = j
            amps[v] = round(float(abs(d[base + j])), 4)
            signs[v] = 1 if d[base + j] >= 0 else -1
            ul = U[V][0] - U[V - 1][0]
            ur = U[V][1] - U[V - 1][1]
            a_l = float(abs(ul[base + j]))
            a_r = float(abs(ur[base + j]))
            if a_l > 2.0 * a_r:
                pan[v] = "+"
            elif a_r > 2.0 * a_l:
                pan[v] = "-"
            else:
                pan[v] = "0"
        result[motion] = {
            "delays": delays,
            "delay_ms": [round((j - LAT) / (SR / 1000.0), 3) for j in delays],
            "peak_amp": amps,
            "peak_sign": signs,
            "pan": "".join(pan),
        }
        print(f"  cold {motion}: delays={delays}", flush=True)
        print(f"    amps={amps} pans={''.join(pan)}", flush=True)
    return result


def do_static() -> None:
    data: dict = {
        "plugin": "kHs Ensemble.vst3",
        "sample_rate": SR,
        "latency_samples": LAT,
        "cold_impulse_t0": T0,
        "cold": measure_cold(),
    }
    data["note"] = (
        "cold delay tables: raw delay in samples at sample t0 (output raw index = "
        "t0 + delay; probe-domain peak = t0 - 722 + delay). delay_ms is the deviation "
        "from the centre: (delay - 722) / 48. peak_amp/peak_sign are the peak sample "
        "and sign of the isolated voice kernel (interpolator-dependent). spread_rows "
        "give the raw output samples at the probe-domain voice peaks."
    )
    # spread sweep on V=2, Sine: values at voice 0 (j=19) and voice 1 (j=1140)
    xx = impulse()
    base = T0 - LAT
    d0 = data["cold"]["Sine"]["delays"][0]
    d1 = data["cold"]["Sine"]["delays"][1]
    rows = []
    for sp in (0.0, 25.0, 50.0, 75.0, 100.0):
        y = render(params(voices=2, spread=sp, motion="Sine"), xx)
        rows.append({
            "voices": 2, "motion": "Sine", "spread": sp,
            "v0_delay": d0, "v0_l": round(float(y[0, base + d0]), 5),
            "v0_r": round(float(y[1, base + d0]), 5),
            "v1_delay": d1, "v1_l": round(float(y[0, base + d1]), 5),
            "v1_r": round(float(y[1, base + d1]), 5),
        })
        print(f"  spread {sp:5.1f}: v0 L/R {y[0, base + d0]:+.4f}/{y[1, base + d0]:+.4f} "
              f"v1 L/R {y[0, base + d1]:+.4f}/{y[1, base + d1]:+.4f}", flush=True)
    data["spread_rows"] = rows
    # mix linearity + bypass identity in the probe domain (impulse probe)
    x = np.zeros(COLD_N, dtype=np.float32)
    x[T0] = 1.0
    xx = np.stack([x, x])
    y0 = render(params(voices=2, spread=100.0, motion="Sine", mix=0.0), xx)
    y50 = render(params(voices=2, spread=100.0, motion="Sine", mix=50.0), xx)
    y100 = render(params(voices=2, spread=100.0, motion="Sine", mix=100.0), xx)
    mid = y50 - 0.5 * (y0 + y100)
    data["mix"] = {
        "mix0_vs_input_max_abs": round(float(np.max(np.abs(y0 - xx))), 9),
        "mix50_linear_residual": round(float(np.max(np.abs(mid))), 9),
    }
    yb = render(params(voices=2, spread=100.0, motion="Sine", bypass=True), xx)
    data["bypass_max_abs_vs_input"] = round(float(np.max(np.abs(yb - xx))), 9)
    print(f"  mix residual {data['mix']['mix50_linear_residual']:.3e}, "
          f"bypass residual {data['bypass_max_abs_vs_input']:.3e}", flush=True)
    save("static.json", data)


def demod_tau(y: np.ndarray, f: float, win: int = 64, hop: int = 4):
    n = len(y)
    w = np.hanning(win)
    w = w / w.sum()
    idx = np.arange(n)
    e = np.exp(-2j * np.pi * f * idx / SR)
    starts = np.arange(win // 2, n - win // 2 - 1, hop)
    z = np.empty(len(starts), dtype=np.complex128)
    for i, s in enumerate(starts):
        a = s - win // 2
        z[i] = 2.0 * np.sum(y[a:a + win] * w * e[a:a + win])
    amp = np.abs(z)
    phi = np.unwrap(np.angle(z))
    tau = -phi / (2 * np.pi * f) * SR
    return starts.astype(np.float64), tau, amp


def measure_mod(motion: str, det: float) -> dict:
    n = 8 * SR
    t = np.arange(n) / SR
    F = 1000.0
    s = (0.25 * np.sin(2 * np.pi * F * t)).astype(np.float32)
    z = np.zeros(n, dtype=np.float32)
    y = render(params(voices=2, detune=det, spread=100.0, motion=motion), np.stack([s, z]))
    starts, tau, amp = demod_tau(y[0], F)
    m = starts > 0.2 * SR
    st = starts[m]
    tu = tau[m]
    A = np.vstack([st, np.ones_like(st)]).T
    cf, *_ = np.linalg.lstsq(A, tu, rcond=None)
    d = tu - A @ cf
    v = d - d.mean()
    p2p_s = float(v.max() - v.min())
    dt = (st[1] - st[0]) / SR
    w = np.hanning(len(v))
    N = 1 << 19
    Fv = np.abs(np.fft.rfft(v * w, N))
    fr = np.fft.rfftfreq(N, d=dt)
    hi = int(np.searchsorted(fr, 5.0))
    order = np.argsort(Fv[:hi])[::-1]
    peaks: list[tuple[float, float]] = []
    for k in order:
        if fr[k] < 0.05:
            continue
        if any(abs(fr[k] - f0) < 0.08 for f0, _ in peaks):
            continue
        peaks.append((float(fr[k]), float(Fv[k] / Fv[order[0]])))
        if len(peaks) >= 3:
            break
    row = {
        "motion": motion,
        "detune": det,
        "peaks_hz": [round(f, 4) for f, _ in peaks],
        "peaks_rel": [round(a, 2) for _, a in peaks],
        "p2p_samples": round(p2p_s, 1),
        "p2p_ms": round(p2p_s / (SR / 1000.0), 2),
        "rms_ms": round(float(np.sqrt(np.mean(v ** 2))) / (SR / 1000.0), 2),
        "rms_ratio": round(float(np.sqrt(np.mean(y[0, int(0.2 * SR):] ** 2)) /
                                 (0.25 / math.sqrt(2.0))), 4),
    }
    print(f"  {motion:9s} det={det:5.1f}: peaks {row['peaks_hz']} rel {row['peaks_rel']}, "
          f"p2p {row['p2p_ms']:5.2f} ms, rms {row['rms_ms']:5.2f} ms", flush=True)
    return row


def do_lfo() -> None:
    rows = [measure_mod(motion, det) for motion in MOTIONS for det in (0.0, 50.0, 75.0, 100.0)]
    data: dict = {
        "plugin": "kHs Ensemble.vst3",
        "sample_rate": SR,
        "note": "Modulation measured by quadrature demodulation of a 1 kHz sine, V=2, "
                "spread=100, mix=100, channel 0 (voice 0), 8 s render after a 0.2 s skip. "
                "p2p/rms in ms of delay deviation (linear trend removed); peaks_hz = top "
                "three spectral peaks of the delay trajectory (relative amplitude "
                "peaks_rel). Sine is a clean sinusoid; Symmetric and Random are irregular "
                "multi-component trajectories.",
        "rows": rows,
        "full_depth_envelope": {
            "picture": "at detune=100 and Motion=Sine the reference sweeps the full "
                       "[-15, +15] ms delay range at ~0.82 Hz; voice 0 and voice 1 are "
                       "antiphase for V=2 (cold delays 19 and 1140 samples).",
        },
    }
    save("lfo.json", data)


def do_behavior() -> None:
    data: dict = {"plugin": "kHs Ensemble.vst3", "sample_rate": SR}
    # channel isolation: noise on one channel only
    rng = np.random.default_rng(7)
    n = SR // 2
    xn = (0.08 * rng.standard_normal(n)).astype(np.float32)
    z = np.zeros(n, dtype=np.float32)
    yl = render(params(voices=2, detune=50.0, spread=100.0, motion="Sine"), np.stack([xn, z]))
    yr = render(params(voices=2, detune=50.0, spread=100.0, motion="Sine"), np.stack([z, xn]))
    data["channel_isolation"] = {
        "left_only": {"l_rms": round(float(np.sqrt(np.mean(yl[0] ** 2))), 5),
                      "r_max": round(float(np.max(np.abs(yl[1]))), 8)},
        "right_only": {"r_rms": round(float(np.sqrt(np.mean(yr[1] ** 2))), 5),
                       "l_max": round(float(np.max(np.abs(yr[0]))), 8)},
    }
    # idle gate: an impulse on R only, in silence
    x = np.zeros(COLD_N, dtype=np.float32)
    x[T0] = 1.0
    xr = np.stack([np.zeros(COLD_N, dtype=np.float32), x])
    yi = render(params(voices=2, spread=100.0, motion="Sine"), xr)
    data["idle_right_impulse"] = {
        "l_max": round(float(np.max(np.abs(yi[0]))), 8),
        "r_max": round(float(np.max(np.abs(yi[1]))), 8),
    }
    # rms conservation on a 1 kHz sine at detune 100
    n2 = SR // 2
    t = np.arange(n2) / SR
    s = (0.25 * np.sin(2 * np.pi * 1000.0 * t)).astype(np.float32)
    z2 = np.zeros(n2, dtype=np.float32)
    in_rms = 0.25 / math.sqrt(2.0)
    ys0 = render(params(voices=2, detune=100.0, spread=0.0, motion="Sine"), np.stack([s, z2]))
    ys1 = render(params(voices=2, detune=100.0, spread=100.0, motion="Sine"), np.stack([s, z2]))
    data["rms_ratio"] = {
        "spread0_l": round(float(np.sqrt(np.mean(ys0[0, 4000:] ** 2))) / in_rms, 4),
        "spread100_l": round(float(np.sqrt(np.mean(ys1[0, 4000:] ** 2))) / in_rms, 4),
        "spread100_r": round(float(np.sqrt(np.mean(ys1[1, 4000:] ** 2))) / in_rms, 4),
    }
    # voice-count energy: uncorrelated voices at spread=100 -> per channel RMS scaling
    data["voice_count_note"] = "wet = (1/sqrt(V)) * sum_v g_v * t_v; at spread=0 both " \
                               "channels receive sum_v t_v / sqrt(V), energy normalised by 1/V."
    print(f"  behavior: {json.dumps(data['channel_isolation'])} "
          f"idle {data['idle_right_impulse']} rms {data['rms_ratio']}", flush=True)
    save("behavior.json", data)


def main() -> None:
    what = sys.argv[1] if len(sys.argv) > 1 else "all"
    steps = {"params": do_params, "static": do_static, "lfo": do_lfo, "behavior": do_behavior}
    if what == "all":
        for fn in steps.values():
            fn()
    elif what in steps:
        steps[what]()
    else:
        raise SystemExit(f"usage: {sys.argv[0]} [all|params|static|lfo|behavior]")


if __name__ == "__main__":
    main()
