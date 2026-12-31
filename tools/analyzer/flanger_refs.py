#!/usr/bin/env python3
"""Regenerate kHs Flanger reference snapshots (black-box, pedalboard VST3).

Writes compact JSON tables used by the unit tests of
`plugins/bxtrxyxl/khs-flanger/src/lib.rs`.

Model (48 kHz, SR-scalable), recovered from impulse / tone probes:
- Delay in samples: D = delay_ms*SR/1000 - 1; 33-tap fractional kernel
  h(m; f) (m in -16..16) = cubic polynomial in f = D - round(D) over a
  Hann-windowed sinc table (f < 0 mirrored h(m; f) = h(-m; -f)).
- LFO (scroll = off): d = D + A*(1 + sin(w*(t + 16) + psi)), A = depth/2 * SR/1000,
  psi_L = -pi/2 * spread/100, psi_R = +pi/2 * spread/100; evaluated at the
  read (output) time (implicit echo arrival fixed point, standard varying
  delay read).
- Mix: dry = cos(pi/4*m), wet = sin(pi/4*m), m = mix/100 (equal-power).
- Feedback: g = feedback%/100 linear; buf[n] = x[n] + g*wet_raw[n].
- Bypass: exact passthrough; reported latency 16 samples.
- Scroll = on: Hilbert split A/B of the input, dry = cos(a)*A + sin(a)*B,
  wet = cos(b)*WA + sin(b)*WB with a_ch = (offset -/+ 90deg*spread/100)/2,
  b_ch = -a_ch - 8.657deg, WA/WB = modulated fractional delay of A/B with
  the same psi_ch; feedback echoes decay g^(k-1) and drift about -4 deg/pass.

The reference's cold-start ramp is not modelled; all probe impulses sit at
warm t0 >= 48000 with rate 0.3 Hz (period 160000).  Scroll probes use the
reference's own Hilbert pair (offset 0/180 dry responses) as fit basis.

Usage:
    python tools/analyzer/flanger_refs.py [all|params|static|lfo|behavior]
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

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Flanger.vst3"
OUT = ROOT / "tools" / "analyzer" / "references" / "khs-flanger"
SR = 48_000
WIN = 36
HALF = 18
T0 = 72_000
GLO = T0 - 4000
GHI = T0 + 15_000
PERIOD = 160_000
REF_LAT = 16


# --- parameter raw mapping ---------------------------------------------------

def raw(v: float) -> str:
    return f"@{v:.10f}"


def dly_raw(ms: float) -> float:
    return math.log(ms / 0.1) / math.log(100.0)


def dep_raw(ms: float) -> float:
    return math.log(1.0 + 10.0 * ms) / math.log(101.0)


def rate_raw(hz: float) -> float:
    return math.log(hz / 0.1) / math.log(100.0)


def off_raw(deg: float) -> float:
    return (deg + 360.0) / 720.0


def mo_raw(hz: float) -> float:
    if hz == 0.0:
        return 0.5
    return 0.5 + 0.5 * math.copysign((abs(hz) / 10.0) ** 0.4, hz)


def fb_raw(pct: float) -> float:
    if pct == 0.0:
        return 0.5
    return 0.5 + 0.5 * math.copysign((abs(pct) / 98.0) ** 2, pct)


def params(
    delay: float = 1.0,
    depth: float = 1.0,
    rate: float = 0.3,
    offset: float = 0.0,
    motion: float = 0.0,
    feedback: float = 0.0,
    spread: float = 0.0,
    mix: float = 100.0,
    scroll: bool = False,
    bypass: bool = False,
) -> dict:
    return {
        "delay": raw(dly_raw(delay)),
        "depth": raw(dep_raw(depth)),
        "rate": raw(rate_raw(rate)),
        "offset": raw(off_raw(offset)),
        "motion": raw(mo_raw(motion)),
        "feedback": raw(fb_raw(feedback)),
        "spread": raw(spread / 100.0),
        "mix": raw(mix / 100.0),
        "scroll": bool(scroll),
        "bypass": bool(bypass),
    }


# --- shared kernel / model ---------------------------------------------------

def kernel_coefs():
    ww = []
    for i in range(32):
        x = i - 15.5
        s = 1.0 if x == 0.0 else math.sin(math.pi * x) / (math.pi * x)
        ww.append(s * 0.5 * (1.0 + math.cos(math.pi * x / 16.5)))
    z = sum(ww)
    ww = [v / z for v in ww]

    def p0(m):
        return ww[m + 16] if -16 <= m <= 15 else 0.0

    def p2(m):
        return ww[m + 15] if -15 <= m <= 16 else 0.0

    k = [[], [], [], []]
    for m in range(-16, 17):
        q0 = p0(m)
        q2 = p2(m)
        q1 = 1.0 if m == 0 else 0.0
        q3 = 1.0 if m == 1 else 0.0
        k[0].append(q1)
        k[1].append(q2 - q0)
        k[2].append(4.0 * q0 - 10.0 * q1 + 8.0 * q2 - 2.0 * q3)
        k[3].append(-4.0 * q0 + 12.0 * q1 - 12.0 * q2 + 4.0 * q3)
    return k


K0, K1, K2, K3 = kernel_coefs()


def h_for(d: float):
    c = math.floor(d + 0.5)
    f = d - c
    sgn = 1.0 if f >= 0.0 else -1.0
    fa = abs(f)
    offs = []
    wts = []
    for j in range(33):
        m = j - 16
        wt = ((K3[j] * fa + K2[j]) * fa + K1[j]) * fa + K0[j]
        if wt != 0.0:
            offs.append(c + int(sgn * m))
            wts.append(wt)
    return offs, wts


def solve_arrival(t_prev: float, delay: float, depth: float, rate: float, psi: float) -> float:
    d = delay * SR / 1000.0 - 1.0
    a = depth * 0.5 * SR / 1000.0
    w = 2.0 * math.pi * rate / SR
    t = t_prev + d + a
    for _ in range(40):
        t = t_prev + d + a * (1.0 + math.sin(w * (t + REF_LAT) + psi))
    return t


def sim_out(t0: int, start: int, length: int, delay: float, depth: float, rate: float,
            feedback: float, mix: float, psi: float, amp_in: float = 1.0) -> np.ndarray:
    """Reference model output (dry + wet) for an impulse at `t0` over [start, start+length)."""
    d0 = delay * SR / 1000.0 - 1.0
    a = depth * 0.5 * SR / 1000.0
    w = 2.0 * math.pi * rate / SR
    g = feedback / 100.0
    m = mix / 100.0
    gd = math.cos(math.pi * 0.25 * m)
    gw = math.sin(math.pi * 0.25 * m)
    end = start + length
    k0 = min(t0, start)
    wet = {}
    buf = {}
    k0a, k1a, k2a, k3a = K0, K1, K2, K3
    for k in range(k0, end):
        d = d0 + a * (1.0 + math.sin(w * (k + REF_LAT) + psi))
        c = math.floor(d + 0.5)
        f = d - c
        sgn = 1.0 if f >= 0.0 else -1.0
        fa = abs(f)
        s = 0.0
        for j in range(33):
            wt = ((k3a[j] * fa + k2a[j]) * fa + k1a[j]) * fa + k0a[j]
            if wt != 0.0:
                s += wt * buf.get(k - (c + int(sgn * (j - 16))), 0.0)
        wet[k] = s
        buf[k] = (amp_in if k == t0 else 0.0) + g * s
    out = np.zeros(length)
    for i in range(length):
        k = start + i
        dry = amp_in if k == t0 else 0.0
        out[i] = gd * dry + gw * wet.get(k, 0.0)
    return out


def render_impulse(pr: dict, t0: int, n: int, amp: float = 1.0, xr_none: bool = False):
    x = np.zeros(n, dtype=np.float32)
    x[t0] = amp
    inp = np.stack([x, np.zeros(n, dtype=np.float32) if xr_none else x])
    y = np.asarray(probe.render(PLUGIN, pr, inp, SR), dtype=np.float64)
    return y


def make_row(
    tag: str,
    delay: float = 1.0,
    depth: float = 0.0,
    rate: float = 0.3,
    offset: float = 0.0,
    motion: float = 0.0,
    feedback: float = 0.0,
    spread: float = 0.0,
    mix: float = 100.0,
    scroll: bool = False,
    t0: int = T0,
    n_echoes: int = 1,
    amp_in: float = 1.0,
    include_dry: bool = False,
    do_model: bool = True,
):
    s = spread / 100.0
    psi_l = -math.pi * 0.5 * s
    psi_r = math.pi * 0.5 * s
    centers = []
    if include_dry:
        centers.append(("dry", t0 - HALF, t0 - HALF))
    prev_l = prev_r = float(t0)
    for k in range(n_echoes):
        prev_l = solve_arrival(prev_l, delay, depth, rate, psi_l)
        prev_r = solve_arrival(prev_r, delay, depth, rate, psi_r)
        centers.append((f"e{k + 1}", int(round(prev_l)) - HALF, int(round(prev_r)) - HALF))
    end = t0 + 1
    for _, lc, rc in centers:
        end = max(end, lc + WIN, rc + WIN)
    n = end + 8
    if n % 2:
        n += 1
    pr = params(
        delay=delay, depth=depth, rate=rate, offset=offset, motion=motion,
        feedback=feedback, spread=spread, mix=mix, scroll=scroll, bypass=False,
    )
    y = render_impulse(pr, t0, n, amp_in)
    echoes = []
    err = 0.0
    for voice, lc, rc in centers:
        lw = y[0, lc:lc + WIN]
        rw = y[1, rc:rc + WIN]
        echoes.append({
            "voice": voice,
            "l_center": lc,
            "r_center": rc,
            "l": [round(float(z), 7) for z in lw],
            "r": [round(float(z), 7) for z in rw],
        })
        if do_model and not scroll:
            ml = sim_out(t0, lc, WIN, delay, depth, rate, feedback, mix, psi_l, amp_in)
            mr = sim_out(t0, rc, WIN, delay, depth, rate, feedback, mix, psi_r, amp_in)
            err = max(err, float(np.abs(lw - ml).max()), float(np.abs(rw - mr).max()))
    return {
        "tag": tag,
        "delay": delay,
        "depth": depth,
        "rate": rate,
        "offset": offset,
        "motion": motion,
        "feedback": feedback,
        "spread": spread,
        "mix": mix,
        "scroll": bool(scroll),
        "t0": t0,
        "amp_in": amp_in,
        "y_t0_l": round(float(y[0, t0]), 7),
        "y_t0_r": round(float(y[1, t0]), 7),
        "echoes": echoes,
    }, err


def save(name: str, obj: dict) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text(json.dumps(obj, indent=1), encoding="utf-8", newline="\n")
    print(f"wrote {name} ({len(json.dumps(obj))} bytes)")


# --- params.json -------------------------------------------------------------

def do_params() -> None:
    data = {
        "plugin": "kHs Flanger.vst3",
        "sample_rate": SR,
        "latency_samples": REF_LAT,
        "parameters": {
            "bypass": {"default": False, "type": "bool"},
            "delay": {
                "default_ms": 1.0,
                "min_ms": 0.1,
                "max_ms": 10.0,
                "raw_default": 0.5,
                "raw_mapping": "ms = 0.1 * 100^raw (log)",
                "valid_count": 540,
            },
            "depth": {
                "default_ms": 1.0,
                "min_ms": 0.0,
                "max_ms": 10.0,
                "raw_default": 0.5195737481117249,
                "raw_mapping": "ms = 10 * (101^raw - 1) / 100",
                "valid_count": 541,
            },
            "rate": {
                "default_hz": 0.3,
                "min_hz": 0.1,
                "max_hz": 10.0,
                "raw_default": 0.23856063187122345,
                "raw_mapping": "hz = 0.1 * 100^raw (log)",
                "valid_count": 540,
            },
            "offset": {
                "default_deg": 0.0,
                "min_deg": -360.0,
                "max_deg": 360.0,
                "raw_default": 0.5,
                "raw_mapping": "deg = 720*raw - 360",
                "valid_count": 721,
            },
            "motion": {
                "default_hz": 0.5,
                "min_hz": -10.0,
                "max_hz": 10.0,
                "raw_default": 0.6508544087409973,
                "raw_mapping": "hz = 10*sign(x)*|x|^2.5, x = 2*raw - 1",
                "valid_count": 796,
            },
            "feedback": {
                "default_pct": 0.0,
                "min_pct": -98.0,
                "max_pct": 98.0,
                "raw_default": 0.5,
                "raw_mapping": "pct = 98*sign(x)*sqrt(|x|), x = 2*raw - 1",
                "valid_count": 187,
            },
            "spread": {
                "default_pct": 25.0,
                "min_pct": 0.0,
                "max_pct": 100.0,
                "raw_default": 0.25,
                "raw_mapping": "pct = 100*raw",
                "valid_count": 191,
            },
            "mix": {
                "default_pct": 100.0,
                "min_pct": 0.0,
                "max_pct": 100.0,
                "raw_default": 1.0,
                "raw_mapping": "pct = 100*raw",
                "valid_count": 191,
            },
            "scroll": {"default": False, "type": "bool"},
            "midi": {"ignored": True},
        },
    }
    save("params.json", data)


# --- static.json -------------------------------------------------------------

def do_static() -> None:
    rows = []
    extremes = []
    worst = 0.0

    def add(tag, bucket=None, **kw):
        nonlocal worst
        row, err = make_row(tag, **kw)
        (rows if bucket is None else bucket).append(row)
        print(f"  {tag}: model-vs-ref max |diff| = {err:.2e}")
        if bucket is None:
            worst = max(worst, err)
        return err

    # 1) delay sweep (depth 0, mix 100): fractional kernel across f values.
    #    Delays below 0.35 ms show reference pre-ringing not reproduced by the
    #    33-tap kernel -> kept separately as documented approximation.
    short_delay = []
    for d in (0.1, 0.2, 0.3):
        add(f"delay_{d:g}", delay=d, depth=0.0, mix=100.0, n_echoes=1, bucket=short_delay)
    for d in (0.35, 0.4, 0.5, 1.0, 2.35, 5.0, 10.0):
        add(f"delay_{d:g}", delay=d, depth=0.0, mix=100.0, n_echoes=1)
    # 2) mix sweep at delay 1 ms: dry + wet windows
    for m in (0.0, 25.0, 50.0, 75.0, 100.0):
        add(f"mix_{m:g}", delay=1.0, depth=0.0, mix=m, n_echoes=1, include_dry=True)
    # 3) feedback sweep at delay 2 ms (D = 95): 4 echoes
    for fb in (0.0, 30.0, -30.0, 50.0, -50.0, 98.0, -98.0):
        add(f"fb_{fb:g}", delay=2.0, depth=0.0, feedback=fb, n_echoes=4)
    # 4) offset / motion ignored when scroll = off
    add("offset180_ignored", delay=1.0, depth=2.0, offset=180.0)
    add("motion5_ignored", delay=1.0, depth=2.0, motion=5.0)
    # 5) extremes: the reference drops the wet echo for delay 10 / depth 10 at
    #    some LFO phases (silent echo windows) -> recorded as reference anomaly.
    anomalies = []
    add("ext_d10_D10_t72k", delay=10.0, depth=10.0, t0=72_000, bucket=anomalies)
    add("ext_d10_D10_t96k", delay=10.0, depth=10.0, t0=96_000, bucket=anomalies)
    add("ext_d0.1_D10", delay=0.1, depth=10.0, t0=72_000, bucket=extremes)
    add("ext_d10_D0.1", delay=10.0, depth=0.1, t0=72_000, bucket=extremes)

    save("static.json", {
        "sample_rate": SR, "window": WIN, "half": HALF, "rows": rows,
        "extremes": extremes, "short_delay": short_delay, "anomalies": anomalies,
    })
    print(f"static worst model-vs-ref (rows): {worst:.2e}")


# --- lfo.json ----------------------------------------------------------------

def do_lfo() -> None:
    eff_depth = {
        "0.5": 0.49882,
        "1": 0.99877,
        "2": 1.99367,
        "3": 2.99279,
        "4": 3.99263,
        "5": 4.99296,
        "6": 5.99375,
        "8": 7.99633,
        "10": 10.0,
    }

    def group(tag, n_phases, step, **kw):
        out = []
        worst = 0.0
        for i in range(n_phases):
            t0 = 48_000 + i * step
            row, err = make_row(f"{tag}_{i}", t0=t0, **kw)
            out.append(row)
            worst = max(worst, err)
        print(f"  group {tag}: {n_phases} rows, worst err {worst:.2e}")
        return out

    data = {
        "sample_rate": SR,
        "window": WIN,
        "half": HALF,
        "period": PERIOD,
        "ref_latency": REF_LAT,
        "eff_depth_ms": eff_depth,
    }
    data["depth0.5_delay1"] = group("d0.5", 4, 32_000, delay=1.0, depth=0.5)
    data["depth1_delay1"] = group("d1", 4, 32_000, delay=1.0, depth=1.0)
    data["depth2_delay1"] = group("d2", 4, 32_000, delay=1.0, depth=2.0)
    data["depth3_delay1"] = group("d3", 4, 32_000, delay=1.0, depth=3.0)
    data["depth4_delay1"] = group("d4", 4, 32_000, delay=1.0, depth=4.0)
    data["depth5_delay1"] = group("d5", 4, 32_000, delay=1.0, depth=5.0)
    data["depth6_delay1"] = group("d6", 4, 32_000, delay=1.0, depth=6.0)
    data["depth8_delay1"] = group("d8", 4, 32_000, delay=1.0, depth=8.0)
    data["depth10_delay1"] = group("d10", 8, 16_000, delay=1.0, depth=10.0)
    data["depth10_spread100_delay1"] = group(
        "d10_s100", 8, 16_000, delay=1.0, depth=10.0, spread=100.0)
    data["spread50_depth4_delay1"] = group(
        "d4_s50", 8, 16_000, delay=1.0, depth=4.0, spread=50.0)
    data["depth2_delay5"] = group("d5_D2", 8, 16_000, delay=5.0, depth=2.0)
    data["depth8_delay10"] = group("d10_D8", 8, 16_000, delay=10.0, depth=8.0)
    data["depth10_delay5"] = group("d5_D10", 8, 16_000, delay=5.0, depth=10.0)

    # Reference anomaly: for large depth * long delay the reference occasionally
    # emits an entirely silent wet window (see NOTES.md).  Move those rows out of
    # the asserted groups into `anomalies` (tagged with their group).
    anomalies = []
    for key in list(data):
        val = data[key]
        if not isinstance(val, list):
            continue
        keep = []
        for row in val:
            peak = max(max(abs(v) for v in e["l"]) for e in row["echoes"])
            if peak < 0.05:
                bad = dict(row)
                bad["group"] = key
                anomalies.append(bad)
            else:
                keep.append(row)
        data[key] = keep
    data["anomalies"] = anomalies
    save("lfo.json", data)


# --- behavior.json -----------------------------------------------------------

def _fit2(b0: np.ndarray, b1: np.ndarray, sig: np.ndarray, sl: slice):
    m = np.stack([b0[sl], b1[sl]], axis=1)
    c, *_ = np.linalg.lstsq(m, sig[sl], rcond=None)
    res = float(np.abs(m @ c - sig[sl]).max())
    return math.degrees(math.atan2(c[1], c[0])), math.hypot(c[0], c[1]), res


def _norm_deg(a: float) -> float:
    a = (a + 180.0) % 360.0 - 180.0
    return a


def _g(sig: np.ndarray, t: int) -> float:
    return float(sig[t]) if 0 <= t < len(sig) else 0.0


def _fmod(sig: np.ndarray, delay: float, depth: float, rate: float, psi: float,
          t_start: int, t_end: int) -> np.ndarray:
    """Ref-style modulated fractional delay applied to an absolute-time signal."""
    d0 = delay * SR / 1000.0 - 1.0
    a = depth * 0.5 * SR / 1000.0
    w = 2.0 * math.pi * rate / SR
    out = np.zeros(len(sig))
    for k in range(max(0, t_start), min(len(sig), t_end)):
        d = d0 + a * (1.0 + math.sin(w * (k + REF_LAT) + psi))
        offs, wts = h_for(d)
        v = 0.0
        for o, wt in zip(offs, wts):
            v += wt * _g(sig, k - o)
        out[k] = v
    return out


def _shift(sig: np.ndarray, off: int) -> np.ndarray:
    out = np.zeros(len(sig))
    if off == 0:
        return sig.copy()
    if off > 0:
        out[off:] = sig[:-off]
    else:
        out[:off] = sig[-off:]
    return out


def _tone_cplx(y: np.ndarray, c: int, half_w: int, f0: float) -> complex:
    i0 = c - half_w
    i1 = c + half_w
    n = np.arange(i0, i1, dtype=np.float64)
    win = np.hanning(i1 - i0)
    e = np.exp(-2j * math.pi * f0 * n / SR)
    return complex(np.sum(y[i0:i1] * win * e))


def do_behavior() -> None:
    t0 = T0
    n = t0 + 800
    if n % 2:
        n += 1
    x = np.zeros(n, dtype=np.float32)
    x[t0] = 1.0

    def run_pair(pr, xl, xr):
        return np.asarray(probe.render(PLUGIN, pr, np.stack([xl, xr]).astype(np.float32), SR),
                          dtype=np.float64)

    # bypass
    xb = np.zeros(n, dtype=np.float32)
    xb[t0] = 1.0
    yb = run_pair(params(bypass=True), xb, xb)
    bypass = {
        "y_l": [round(float(v), 7) for v in yb[0, t0:t0 + 8]],
        "y_r": [round(float(v), 7) for v in yb[1, t0:t0 + 8]],
        "max_non_delta": round(float(max(np.max(np.abs(yb[0, t0 + 1:])),
                                         np.max(np.abs(yb[1, t0 + 1:])))), 9),
        "delta_err": round(float(abs(yb[0, t0] - 1.0)), 9),
    }

    # silence
    zz = np.zeros((2, 8192), dtype=np.float32)
    ys = np.asarray(probe.render(PLUGIN, params(), zz, SR), dtype=np.float64)
    zs = np.asarray(probe.render(PLUGIN, params(scroll=True), zz, SR), dtype=np.float64)
    silence = {
        "max_abs": round(float(np.max(np.abs(ys))), 12),
        "scroll_max_abs": round(float(np.max(np.abs(zs))), 12),
    }

    # stereo behavior (non-scroll, depth 4, spread 100, t0 = 72k)
    pr_st = params(delay=1.0, depth=4.0, rate=0.3, spread=100.0, mix=100.0)
    row_st, _ = make_row("stereo_ref", delay=1.0, depth=4.0, rate=0.3, spread=100.0,
                         mix=100.0, t0=t0)
    e0 = row_st["echoes"][0]
    lc, rc = e0["l_center"], e0["r_center"]
    yl_only = run_pair(pr_st, x, np.zeros(n, dtype=np.float32))
    yboth = run_pair(pr_st, x, x)
    stereo = {
        "left_impulse_right_silence": {
            "t0": t0,
            "l_center": lc,
            "r_center": rc,
            "l_window": e0["l"],
            "r_center_max": round(float(np.max(np.abs(yl_only[1]))), 9),
        },
        "left_only_vs_both": {
            "l_max_diff": round(float(np.max(np.abs(yl_only[0] - yboth[0]))), 9),
        },
    }
    y0 = run_pair(params(delay=1.0, depth=4.0, rate=0.3, spread=0.0, mix=100.0), x, x)
    stereo["spread0_lr_max_diff"] = round(float(np.max(np.abs(y0[0] - y0[1]))), 9)
    # mono input (1 channel)
    ym = np.asarray(probe.render(PLUGIN, pr_st, x[None, :], SR), dtype=np.float64)
    stereo["mono"] = {
        "shape": list(ym.shape),
        "max_diff_to_default_l": round(float(np.max(np.abs(ym[0] - yboth[0]))), 7),
        "max_diff_to_default_r": round(float(np.max(np.abs(ym[0] - yboth[1]))), 7),
        "t0_val": round(float(ym[0, t0]), 7),
    }

    # linearity (scroll off, depth 0, delay 1 ms)
    lin = []
    for amp in (0.25, 0.5, 1.0, 2.0, 4.0):
        xa = np.zeros(n, dtype=np.float32)
        xa[t0] = amp
        ya = run_pair(params(delay=1.0, depth=0.0, rate=0.3, spread=0.0, mix=100.0), xa, xa)
        dimp = 1.0 * SR / 1000.0 - 1.0
        c = int(round(t0 + dimp)) - HALF
        win = ya[0, c:c + WIN]
        lin.append({
            "amp": amp,
            "center": c,
            "dry": round(float(ya[0, t0]), 7),
            "echo": [round(float(v), 7) for v in win],
            "peak": round(float(np.max(np.abs(win))), 7),
            "peak_per_amp": round(float(np.max(np.abs(win)) / amp), 7),
        })

    behavior = {
        "bypass": bypass,
        "silence": silence,
        "stereo": stereo,
        "linearity": lin,
    }
    behavior["scroll"] = scroll_block(t0)
    save("behavior.json", behavior)


def scroll_block(t0: int) -> dict:
    n = t0 + 20_000
    if n % 2:
        n += 1
    x = np.zeros(n, dtype=np.float32)
    x[t0] = 1.0

    def render(pr):
        return np.asarray(probe.render(PLUGIN, pr, np.stack([x, x]), SR), dtype=np.float64)

    # reference Hilbert pair A/B from the dry path (offset 0 -> A, offset 180 -> B)
    a_ref = render(params(scroll=True, mix=0.0, offset=0.0, spread=0.0))[0]
    b_ref = render(params(scroll=True, mix=0.0, offset=180.0, spread=0.0))[0]

    out = {"rotation_deg": 8.657}

    # dry independence of depth / rate / delay / feedback (spread 0, offset 0)
    sl_dry = slice(t0 - 3000, t0 + 6000)
    indep = {}
    for name, kw in (
        ("depth10", dict(depth=10.0)),
        ("rate1", dict(rate=1.0)),
        ("delay10", dict(delay=10.0)),
        ("feedback50", dict(feedback=50.0)),
    ):
        y = render(params(scroll=True, mix=0.0, offset=0.0, spread=0.0, **kw))[0]
        indep[name + "_maxdiff"] = round(float(np.max(np.abs(y[sl_dry] - a_ref[sl_dry]))), 9)
    out["dry_independence"] = indep

    # rotation grid
    grid_rows = []
    D1 = 1.0 * SR / 1000.0 - 1.0
    c1 = t0 + D1
    sl_wet = slice(int(c1) - 100, int(c1) + 2500)
    fa = _shift(a_ref, int(round(D1)))
    fb = _shift(b_ref, int(round(D1)))
    for off in (0.0, 90.0, 180.0, 270.0):
        for sp in (0.0, 50.0, 100.0):
            yd = render(params(scroll=True, mix=0.0, offset=off, spread=sp, delay=1.0, depth=0.0))
            yw = render(params(scroll=True, mix=100.0, offset=off, spread=sp, delay=1.0, depth=0.0))
            row = {"offset": off, "spread": sp}
            for ch in (0, 1):
                ang, mag, res = _fit2(a_ref, b_ref, yd[ch], sl_dry)
                row[f"dry_angle_{'l' if ch == 0 else 'r'}"] = round(_norm_deg(ang), 4)
                row[f"dry_mag_{'l' if ch == 0 else 'r'}"] = round(mag, 5)
                row[f"dry_res_{'l' if ch == 0 else 'r'}"] = round(res, 8)
            for ch in (0, 1):
                dry_ch = yd[ch]
                wet_ch = (yw[ch] - math.cos(math.pi / 4.0) * dry_ch) / math.sin(math.pi / 4.0)
                ang, mag, res = _fit2(fa, fb, wet_ch, sl_wet)
                row[f"wet_angle_{'l' if ch == 0 else 'r'}"] = round(_norm_deg(ang), 4)
                row[f"wet_mag_{'l' if ch == 0 else 'r'}"] = round(mag, 5)
                row[f"wet_res_{'l' if ch == 0 else 'r'}"] = round(res, 8)
            print(f"  scroll grid off {off:g} spread {sp:g}: dry "
                  f"{row['dry_angle_l']:+.3f}/{row['dry_angle_r']:+.3f} "
                  f"wet {row['wet_angle_l']:+.3f}/{row['wet_angle_r']:+.3f}")
            grid_rows.append(row)
    out["rotation_grid"] = grid_rows

    # scroll wet with LFO modulation (spread 100 -> psi_L = -90, psi_R = +90)
    pr_mod = params(scroll=True, mix=100.0, delay=10.0, depth=10.0, rate=0.3,
                    offset=0.0, spread=100.0)
    ym = render(pr_mod)
    ydrymod = render(params(scroll=True, mix=0.0, offset=0.0, spread=100.0))
    D10 = 10.0 * SR / 1000.0 - 1.0
    c10 = t0 + D10
    sl_mod = slice(int(c10) - 100, int(c10) + 1400)
    mod = {"delay": 10.0, "depth": 10.0, "rate": 0.3, "spread": 100.0, "offset": 0.0, "t0": t0}
    for ch, psi_deg, key in ((0, -90.0, "l"), (1, 90.0, "r")):
        psi = math.radians(psi_deg)
        fa_m = _fmod(a_ref, 10.0, 10.0, 0.3, psi, int(c10) - 400, int(c10) + 1600)
        fb_m = _fmod(b_ref, 10.0, 10.0, 0.3, psi, int(c10) - 400, int(c10) + 1600)
        wet_ch = (ym[ch] - math.cos(math.pi / 4.0) * ydrymod[ch]) / math.sin(math.pi / 4.0)
        ang, mag, res = _fit2(fa_m, fb_m, wet_ch, sl_mod)
        mod[key] = {
            "psi_deg": psi_deg,
            "angle": round(_norm_deg(ang), 4),
            "mag": round(mag, 5),
            "res": round(res, 8),
        }
        print(f"  scroll mod ch{ch}: psi {psi_deg:+.0f} angle {ang:+.3f} mag {mag:.4f} res {res:.2e}")
    out["modulation"] = mod

    # motion rates via a steady 1 kHz tone
    f0 = 1000.0
    nt = 150_000
    tt = np.arange(nt, dtype=np.float64)
    tone = (0.1 * np.sin(2.0 * math.pi * f0 * tt / SR)).astype(np.float32)
    motion_rows = []
    for mv in (1.0, -1.0):
        y_dry = np.asarray(probe.render(
            PLUGIN, params(scroll=True, mix=0.0, delay=1.0, depth=0.0, rate=0.3,
                           offset=0.0, spread=0.0, motion=mv),
            np.stack([tone, tone]), SR), dtype=np.float64)
        y_mix = np.asarray(probe.render(
            PLUGIN, params(scroll=True, mix=100.0, delay=1.0, depth=0.0, rate=0.3,
                           offset=0.0, spread=0.0, motion=mv),
            np.stack([tone, tone]), SR), dtype=np.float64)
        wet = (y_mix[0] - math.cos(math.pi / 4.0) * y_dry[0]) / math.sin(math.pi / 4.0)
        c_a, c_b = 72_000, 120_000
        za1 = _tone_cplx(y_dry[0], c_a, 4800, f0)
        zb1 = _tone_cplx(y_dry[0], c_b, 4800, f0)
        za2 = _tone_cplx(wet, c_a, 4800, f0)
        zb2 = _tone_cplx(wet, c_b, 4800, f0)
        dt = (c_b - c_a) / SR
        dry_hz = math.atan2((zb1 / za1).imag, (zb1 / za1).real) / (2.0 * math.pi * dt)
        wet_hz = math.atan2((zb2 / za2).imag, (zb2 / za2).real) / (2.0 * math.pi * dt)
        mag_ratio = abs(zb1) / abs(za1)
        motion_rows.append({
            "motion": mv,
            "dry_hz": round(dry_hz, 4),
            "wet_hz": round(wet_hz, 4),
            "dry_mag_ratio": round(mag_ratio, 5),
            "dry_mag_a": round(abs(za1), 6),
            "dry_mag_b": round(abs(zb1), 6),
        })
        print(f"  scroll motion {mv:+.0f}: dry {dry_hz:+.4f} Hz wet {wet_hz:+.4f} Hz "
              f"mag ratio {mag_ratio:.4f}")
    out["motion"] = motion_rows

    # feedback echoes (delay 10 ms, D = 479, g = 0.5, offset 0, spread 0)
    pr_fb = params(scroll=True, mix=100.0, delay=10.0, depth=0.0, rate=0.3,
                   offset=0.0, spread=0.0, feedback=50.0)
    y_fb = render(pr_fb)
    y_fb_dry = render(params(scroll=True, mix=0.0, delay=10.0, depth=0.0, rate=0.3,
                             offset=0.0, spread=0.0, feedback=50.0))
    wet_fb = (y_fb[0] - math.cos(math.pi / 4.0) * y_fb_dry[0]) / math.sin(math.pi / 4.0)
    Df = 479
    basis = []
    names = []
    for k in range(1, 5):
        basis.append(_shift(a_ref, k * Df))
        basis.append(_shift(b_ref, k * Df))
        names.append(k)
    sl_fb = slice(int(t0 + Df) - 200, int(t0 + 4 * Df) + 3300)
    m = np.stack([b_[sl_fb] for b_ in basis], axis=1)
    c, *_ = np.linalg.lstsq(m, wet_fb[sl_fb], rcond=None)
    res_fb = float(np.abs(m @ c - wet_fb[sl_fb]).max())
    echoes = []
    for i, k in enumerate(names):
        ca, cb = c[2 * i], c[2 * i + 1]
        ang = _norm_deg(math.degrees(math.atan2(cb, ca)))
        mag = math.hypot(ca, cb)
        echoes.append({"k": k, "center": t0 + k * Df, "angle": round(ang, 3),
                       "mag": round(mag, 5)})
        print(f"  scroll fb echo {k}: angle {ang:+.3f} mag {mag:.4f}")
    print(f"  scroll fb fit residual {res_fb:.2e}")
    out["feedback"] = {"delay": 10.0, "feedback": 50.0, "offset": 0.0, "spread": 0.0,
                       "fit_residual": round(res_fb, 8), "echoes": echoes}
    return out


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
