#!/usr/bin/env python3
"""Regenerate kHs Tape Stop reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-tapestop/src/lib.rs`.

Measured reference behaviour (48 kHz, pedalboard host, raw parameters,
16-sample streaming with reset on the first block):
- Reported latency 7 samples; steady Play output = input delayed 7 samples
  (bit exact), steady Pause output = exact zeros (after a 5 ms fade-out),
  bypass outputs the delayed input.
- Transport position x in [0,1] (0 = Play, 1 = Pause) moves linearly at
  1/(T*SR) toward the current target (T = start_time for Play, stop_time for
  Pause). Speed v(x) = 1 - x^curve. The read pointer advances at v samples per
  output sample, so its lag behind the input grows by (1-v) per sample.
- Stop ramp: lag(x) = 7 + T*SR*x^(c+1)/(c+1); output darkens (kernel cutoff
  ~ v*Nyquist, width ~ 1/v); at x=1 a 5 ms fade to zero follows.
- Start ramp (Pause->Play): same curve traversed backwards; at x=0 a ~5 ms
  crossfade to the dry delayed input follows, then output = x[n-7] exactly.
- Reversal mid-ramp reverses x at the same rate; snap/crossfade happens
  when x reaches 0 (Play) or 1 (Pause).

Usage:
    python tools/analyzer/tapestop_refs.py [all|params|static|behavior]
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

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Tape Stop.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-tapestop"
SR = 48_000
LAT = 7
T_K = 3.0461


def raw_time(ms: float) -> str:
    return "@%.10f" % (math.log(1.0 + (ms / 2000.0) * (math.exp(T_K) - 1.0)) / T_K)


def cvr(c: float) -> str:
    return "@%.10f" % ((c - 0.25) / 3.75)


def params(T: float = 200.0, c: float = 1.0, **kw) -> dict:
    d = {
        "play": "Play",
        "start_time": raw_time(T),
        "stop_time": raw_time(T),
        "curve": cvr(c),
    }
    d.update(kw)
    return d


def stream(pr: dict, xl: np.ndarray, events=None, block: int = 16,
           xr: np.ndarray | None = None) -> np.ndarray:
    """Block-stream the reference (reset on first block). Returns (2, n)."""
    p = probe.load(PLUGIN, pr)
    n = len(xl)
    out = np.zeros((2, n), dtype=np.float64)
    ev = sorted(events or [])
    ei = 0
    pos = 0
    while pos < n:
        while ei < len(ev) and ev[ei][0] <= pos:
            for k, v in ev[ei][1].items():
                probe.set_param(p, k, v)
            ei += 1
        blk = min(block, n - pos)
        segl = np.ascontiguousarray(xl[pos:pos + blk])
        segr = segl if xr is None else np.ascontiguousarray(xr[pos:pos + blk])
        y = p.process(np.stack([segl, segr]).astype(np.float32), SR, reset=(pos == 0))
        out[:, pos:pos + blk] = np.asarray(y, dtype=np.float64)
        pos += blk
    return out


def analytic(y: np.ndarray) -> np.ndarray:
    n = len(y)
    Y = np.fft.fft(y)
    h = np.zeros(n)
    h[0] = 1.0
    h[1:n // 2] = 2.0
    if n % 2 == 0:
        h[n // 2] = 1.0
    return np.fft.ifft(Y * h)


def inst_speed(y: np.ndarray, f0: float, t: np.ndarray) -> np.ndarray:
    """Instantaneous playback speed v(t) = (d phase/dt)/(2*pi*f0)."""
    z = analytic(y)
    ph = np.unwrap(np.angle(z))
    d = np.gradient(ph) * SR / (2.0 * np.pi * f0)
    return d


def save(name: str, obj: dict) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text(json.dumps(obj, indent=1), encoding="utf-8", newline="\n")
    print(f"wrote {name} ({len(json.dumps(obj))} bytes)", flush=True)


def do_params() -> None:
    data = {
        "plugin": "kHs Tape Stop.vst3",
        "sample_rate": SR,
        "latency_samples": LAT,
        "parameters": {
            "bypass": {"default": False, "type": "bool", "note": "bypass outputs the delayed input"},
            "play": {"default": "Play", "values": ["Pause", "Play"],
                     "raw_mapping": "raw < 0.5 -> Pause, raw >= 0.5 -> Play"},
            "start_time": {"default": 200.0, "min": 0.0, "max": 2000.0, "unit": "ms",
                           "raw_mapping": "ms = 2000*(exp(3.0461*raw)-1)/(exp(3.0461)-1)"},
            "stop_time": {"default": 200.0, "min": 0.0, "max": 2000.0, "unit": "ms",
                          "raw_mapping": "ms = 2000*(exp(3.0461*raw)-1)/(exp(3.0461)-1)"},
            "curve": {"default": 1.0, "min": 0.25, "max": 4.0, "unit": "none",
                      "raw_mapping": "curve = 0.25 + 3.75*raw"},
            "midi": {"ignored": True},
        },
        "raw_display_check": {
            "start_time": {"0.0": 0.0, "0.25": 114.0, "0.5": 358.0, "0.75": 881.0, "1.0": 2000.0},
            "curve": {"0.0": 0.25, "0.25": 1.1875, "0.5": 2.125, "0.75": 3.0625, "1.0": 4.0},
        },
        "note": "ranges/display values read from the VST3 parameter strings; time mapping is "
                "the closed-form fit of the five probed display points.",
    }
    save("params.json", data)


def do_static() -> None:
    rng = np.random.default_rng(2024)
    n = int(1.2 * SR)
    t = np.arange(n) / SR
    wn = (0.05 * rng.standard_normal(n)).astype(np.float32)
    xd7 = np.concatenate([np.zeros(LAT), wn[:-LAT]])
    i0 = int(0.3 * SR)

    # 1) steady states
    y_play = stream(params(400, 1), wn)[0]
    y_pause = stream(params(400, 1, play="Pause"), wn)[0]
    y_byp = stream(params(400, 1, bypass="@1.0"), wn)[0]
    steady = {
        "play_max_abs_diff_vs_x_delay_7_after_400smp": float(np.max(np.abs(y_play[400:] - xd7[400:]))),
        "pause_rms": float(np.sqrt(np.mean(y_pause ** 2))),
        "pause_max_abs": float(np.max(np.abs(y_pause))),
        "bypass_max_abs_diff_vs_x_delay_7": float(np.max(np.abs(y_byp[400:] - xd7[400:]))),
    }
    # startup fade-in gain of steady Play: regression of y on x7 in 32-sample slices
    gains = []
    for k in (0, 16, 48, 96, 144, 192, 224, 240, 256, 300):
        a = y_play[k:k + 48]
        b = xd7[k:k + 48]
        gains.append([k, float(np.dot(a, b) / max(np.dot(b, b), 1e-12))])
    steady["startup_gain"] = gains

    # 2) stop ramp: speed v(x), pointer lag(x) for curves
    s = (0.25 * np.sin(2 * np.pi * 200 * t)).astype(np.float32)
    xd_imp = None
    ramps = {}
    for c in (0.25, 1.0, 2.0, 4.0):
        T = 400.0
        y = stream(params(T, c), s, [(i0, {"play": "Pause"})])[0]
        v = inst_speed(y, 200.0, t)
        # pointer lag from phase: p = phase*SR/(2pi f0), aligned in pre-ramp steady state
        z = analytic(y)
        ph = np.unwrap(np.angle(z))
        p = ph * SR / (2 * np.pi * 200.0)
        off = np.mean(p[2000:8000] - (np.arange(2000, 8000) - LAT))
        lag = np.arange(n) - (p - off)
        rows_v = []
        rows_l = []
        for xx in (0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9):
            k = int((0.3 + xx * T / 1000.0) * SR)
            win = slice(k - 480, k + 480)
            rows_v.append([xx, float(np.median(v[win]))])
            rows_l.append([xx, float(lag[int(0.3 * SR) + int(xx * T * 48)])])
        # end fade: rms envelope after T end
        kend = i0 + int(T * 48)
        env = [float(np.sqrt(np.mean(y[kend + int(ms * 48):kend + int(ms * 48) + 48] ** 2)))
               for ms in (0, 1, 2, 3, 4, 4.5, 5, 5.5, 6)]
        ramps[f"c{c}"] = {
            "T_ms": T,
            "speed_vs_x": rows_v,
            "lag_samples_vs_x": rows_l,
            "lag_pred_7_plus_T_SR_xpow_c1_over_c1": True,
            "fade_out_rms_after_end": env,
        }

    # 3) start ramp (init Pause, Play@300): speed v(x) and end lag
    starts = {}
    for c in (1.0, 2.0, 4.0):
        T = 400.0
        y = stream(params(T, c, play="Pause"), s, [(i0, {"play": "Play"})])[0]
        v = inst_speed(y, 200.0, t)
        rows_v = []
        for xx in (0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9):
            # x = 1 - elapsed/T during a Pause->Play ramp
            k = int((0.3 + (1.0 - xx) * T / 1000.0) * SR)
            win = slice(k - 480, k + 480)
            rows_v.append([xx, float(np.median(v[win]))])
        starts[f"c{c}"] = {"T_ms": T, "speed_vs_x": rows_v}

    # 4) reversal timings
    nd = int(1.4 * SR)
    wn2 = (0.05 * rng.standard_normal(nd)).astype(np.float32)
    xd7b = np.concatenate([np.zeros(LAT), wn2[:-LAT]])

    def last_diff_ms(y, xd, start, thr=1e-5):
        idx = np.where(np.abs(y[start:] - xd[start:]) > thr)[0]
        return (start + idx[-1]) / 48.0 if len(idx) else 0.0

    rev = {}
    for tp in (400, 450, 500):
        y = stream(params(400, 1), wn2, [(i0, {"play": "Pause"}), (int(tp * 48), {"play": "Play"})])[0]
        rev[f"play_at_{tp}"] = {
            "last_diff_ms": last_diff_ms(y, xd7b, int(tp * 48)),
            "snap_fade_ms": last_diff_ms(y, xd7b, int(tp * 48)) - tp,
        }
    # Play -> Pause mid-start (init Pause, Play@300 T=400, Pause@400)
    y = stream(params(400, 1, play="Pause"), wn2, [(i0, {"play": "Play"}), (int(0.4 * SR), {"play": "Pause"})])[0]
    nz = np.where(np.abs(y) > 1e-8)[0]
    rev["pause_at_400_mid_start"] = {
        "last_nonzero_ms": float(nz[-1] / 48.0),
        "fade_ms": float(nz[-1] / 48.0) - 400.0,
    }
    # start T=0 and stop T=0
    y = stream(params(0, 1), s, [(i0, {"play": "Pause"})])[0]
    nz = np.where(np.abs(y) > 1e-7)[0]
    rev["stop_time_0"] = {"last_nonzero_ms_from_toggle": float(nz[-1] / 48.0 - 300.0)}
    y = stream(params(0, 1, play="Pause"), s, [(i0, {"play": "Play"})])[0]
    rev["start_time_0"] = {"first_nonzero_ms_from_toggle": float(nz[0] / 48.0 if False else np.where(np.abs(y) > 1e-7)[0][0] / 48.0 - 300.0)}

    data = {
        "plugin": "kHs Tape Stop.vst3",
        "sample_rate": SR,
        "steady": steady,
        "stop_ramps": ramps,
        "start_ramps": starts,
        "reversal": rev,
        "model": {
            "speed": "v = 1 - x^curve",
            "lag_stop": "lag_samples = 7 + stop_ms*SR/1000 * x^(curve+1) / (curve+1)",
            "lag_start_increment": "start_ms*SR/1000 / (curve+1)",
            "fade_ms": 5.0,
            "snap_rule": "x moves toward target at 1/(T*SR); at x=0 crossfade 5 ms to dry x[n-7] and reset lag=7; at x=1 fade 5 ms to zero",
        },
    }
    save("static.json", data)


def do_behavior() -> None:
    rng = np.random.default_rng(99)
    n = int(1.0 * SR)
    t = np.arange(n) / SR
    wn = (0.05 * rng.standard_normal(n)).astype(np.float32)
    i0 = int(0.3 * SR)
    out = {"plugin": "kHs Tape Stop.vst3", "sample_rate": SR}

    # block size sensitivity of the reference (host block-rate dependent
    # parameter/startup processing; the replica is sample-exact across blocks)
    yref = stream(params(200, 1), wn, [(i0, {"play": "Pause"})], block=16)[0]
    blk = {}
    for bs in (1, 8, 16, 32, 64, 128):
        y = stream(params(200, 1), wn, [(i0, {"play": "Pause"})], block=bs)[0]
        blk[str(bs)] = float(np.max(np.abs(y - yref)))
    out["reference_block_size_max_diff_vs_16"] = blk
    out["reference_block_note"] = (
        "the reference VST3 output depends on the process block size (startup and "
        "automation are handled per host block); the replica is block-size independent "
        "and matches the 16-sample probe protocol."
    )

    # stereo independence
    xr = (0.2 * np.sin(2 * np.pi * 440 * t)).astype(np.float32)
    yl = stream(params(400, 1), wn, [(i0, {"play": "Pause"})])[0]
    yr = stream(params(400, 1), xr, [(i0, {"play": "Pause"})])[0]
    ylr = stream(params(400, 1), wn, [(i0, {"play": "Pause"})], xr=xr)
    out["stereo_independence"] = {
        "L": float(np.max(np.abs(ylr[0] - yl))),
        "R": float(np.max(np.abs(ylr[1] - yr))),
    }

    # gain accuracy through stop ramp: rms at several times (sine input)
    s = (0.25 * np.sin(2 * np.pi * 200 * t)).astype(np.float32)
    y = stream(params(400, 1), s, [(i0, {"play": "Pause"})])[0]
    out["stop_rms_200hz"] = [
        [ms, float(np.sqrt(np.mean(y[int(ms * 48):int(ms * 48) + 2400] ** 2)))]
        for ms in (300, 340, 380, 420, 460, 500, 540, 580, 620, 660, 700)
    ]

    # burst / DC through stop: ramp engages a ~9.5 Hz high-pass (~17 ms tau)
    dc = np.full(n, 0.3, dtype=np.float32)
    ydc = stream(params(400, 1), dc, [(i0, {"play": "Pause"})])[0]
    out["dc_stop_samples"] = [
        [ms, float(np.mean(ydc[int(ms * 48):int(ms * 48) + 48]))]
        for ms in (100, 301, 302, 304, 306, 308, 310, 315, 320, 330, 340, 360, 380, 400,
                   450, 500, 600, 699, 710)
    ]
    out["dc_hpf_note"] = "steady Play passes DC unchanged; a ramp engages a 1-pole HPF (fc ~9.5 Hz)"

    # impulse kernels at v = 0.8, 0.5, 0.2 in a T=2000 stop ramp
    nk = int((0.3 + 2.0 + 0.3) * SR)
    noise = (1e-4 * rng.standard_normal(nk)).astype(np.float32)
    base = stream(params(2000, 1), noise, [(i0, {"play": "Pause"})])[0]
    kernels = {}
    for vf in (0.8, 0.5, 0.2):
        xv = 1.0 - vf
        n0 = int(round((300.0 + 2000.0 * xv) * 48.0))
        L = 2000.0 * 48.0 * xv * xv / 2.0
        isrc = int(round(n0 - LAT - L))
        x1 = noise.copy()
        x1[isrc] += 1.0
        h = stream(params(2000, 1), x1, [(i0, {"play": "Pause"})])[0] - base
        dense = [float(h[n0 + k]) for k in range(-10, 25)]
        tail = [float(h[n0 + k]) for k in (50, 100, 200, 400, 800)]
        kernels[f"v{vf}"] = {"n0": n0, "dense_-10..24": dense, "tail_50_800": tail}
    out["impulse_kernels"] = kernels

    save("behavior.json", out)


def main() -> None:
    what = sys.argv[1] if len(sys.argv) > 1 else "all"
    if what in ("all", "params"):
        do_params()
    if what in ("all", "static"):
        do_static()
    if what in ("all", "behavior"):
        do_behavior()


if __name__ == "__main__":
    main()
