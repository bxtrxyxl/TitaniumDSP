#!/usr/bin/env python3
"""Extended black-box probes for reference VST3 plugins (StudioBundle).

Complements `analyzer.py` with parameter-sweep probes: frequency response,
harmonic distortion vs input level, impulse response summary, burst envelope
(attack/release), periodic-pulse delay tracking and modulation envelopes.

Examples:
    uv run --project tools/analyzer python tools/analyzer/probe.py freq PLUGIN --out x.json
    uv run --project tools/analyzer python tools/analyzer/probe.py harm PLUGIN --amps 0.01,0.1,0.5 --params ratio=10
"""

from __future__ import annotations

import argparse
import datetime as _dt
import json
import math
import sys
from pathlib import Path

import numpy as np

try:
    sys.stdout = __import__("io").TextIOWrapper(
        sys.stdout.buffer, encoding="utf-8", errors="replace"
    )
except Exception:
    pass

SR = 48_000
DEFAULT_FREQS = [
    20, 31.5, 50, 80, 125, 200, 315, 500, 800, 1250, 2000, 3150, 5000, 8000,
    10000, 12500, 16000, 20000,
]


def db(x: float | np.ndarray):
    return 20.0 * np.log10(np.maximum(np.abs(x), 1e-12))


def parse_params(pairs: list[str] | None) -> dict[str, object]:
    out: dict[str, object] = {}
    for item in pairs or []:
        if "=" not in item:
            raise SystemExit(f"--params expects name=value, got {item!r}")
        k, v = item.split("=", 1)
        k = k.strip().lower().replace(" ", "_")
        v = v.strip()
        low = v.lower()
        if low in ("true", "false"):
            out[k] = low == "true"
            continue
        try:
            f = float(v)
            out[k] = int(f) if f.is_integer() and "." not in v and "e" not in low else f
        except ValueError:
            out[k] = v
    return out


def _parse_num(s: str) -> float | None:
    s = s.replace("\u2212", "-").replace("\u202f", " ").replace("\u00a0", " ")
    import re

    m = re.search(r"[-+]?\d+(?:\.\d+)?", s)
    return float(m.group()) if m else None


def set_param(p, k, v) -> None:
    if isinstance(v, str) and v.startswith("@"):
        raw = float(v[1:])
        p.parameters[k].raw_value = raw
        return
    param = p.parameters[k]
    try:
        setattr(p, k, v)
        return
    except Exception:
        pass
    valid = None
    try:
        valid = list(param.valid_values)
    except Exception:
        valid = None
    if valid:
        if isinstance(v, str) and v in valid:
            setattr(p, k, v)
            return
        target = float(v)
        best = min(
            valid,
            key=lambda s: abs((_parse_num(str(s)) if _parse_num(str(s)) is not None else 1e9) - target),
        )
        setattr(p, k, best)
        return
    setattr(p, k, v)


def load(path: str, params: dict[str, object]):
    import pedalboard

    p = pedalboard.load_plugin(str(Path(path).resolve()))
    for k, v in params.items():
        if k not in p.parameters:
            raise SystemExit(f"unknown parameter {k!r}; available: {', '.join(p.parameters)}")
        set_param(p, k, v)
    return p


def render(path: str, params: dict[str, object], x: np.ndarray, sr: int = SR) -> np.ndarray:
    p = load(path, params)
    x = np.ascontiguousarray(x, dtype=np.float32)
    y = p(x, sr, reset=True)
    y = np.asarray(y, dtype=np.float32)
    if y.ndim == 1:
        y = y[None, :]
    return y


def steady_dft(x: np.ndarray, freq: float, sr: int = SR) -> complex:
    n = len(x)
    t = np.arange(n, dtype=np.float64) / sr
    w = np.hanning(n)
    xw = x.astype(np.float64) * w
    c = np.exp(-2j * np.pi * freq * t)
    return 2.0 * np.sum(xw * c) / np.sum(w)


def stereo_fit(n: int, mono: np.ndarray | None = None, left: np.ndarray | None = None,
               right: np.ndarray | None = None) -> np.ndarray:
    if left is None:
        left = mono
    if right is None:
        right = mono
    return np.stack([left, right]).astype(np.float32)


def base_result(args, extra: dict | None = None) -> dict:
    out = {
        "plugin_path": str(Path(args.plugin).resolve()),
        "measured_at": _dt.datetime.now().isoformat(timespec="seconds"),
        "params": parse_params(args.params),
        "sample_rate": SR,
    }
    if extra:
        out.update(extra)
    return out


def save(out_path: str | None, result: dict) -> None:
    if out_path:
        p = Path(out_path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"saved {p}")


def cmd_freq(args) -> None:
    freqs = [float(x) for x in args.freqs.split(",")] if args.freqs else DEFAULT_FREQS
    params = parse_params(args.params)
    secs = args.seconds
    n = int(SR * secs)
    t = np.arange(n, dtype=np.float64) / SR
    rows = []
    for f in freqs:
        if f >= SR / 2:
            continue
        s = (args.amp * np.sin(2 * np.pi * f * t)).astype(np.float32)
        y = render(args.plugin, params, np.stack([s, s]))
        skip = n // 2
        gl = steady_dft(y[0, skip:], f) / (args.amp * np.exp(0j))
        gr = steady_dft(y[1, skip:], f) / args.amp
        rows.append({
            "freq": f,
            "db_l": round(float(db(abs(gl))), 3),
            "deg_l": round(float(math.degrees(np.angle(gl))), 2),
            "db_r": round(float(db(abs(gr))), 3),
            "deg_r": round(float(math.degrees(np.angle(gr))), 2),
        })
    res = base_result(args, {"amp": args.amp, "response": rows})
    save(args.out, res)
    for r in rows:
        print(f"{r['freq']:8.1f} Hz  L {r['db_l']:+7.2f} dB {r['deg_l']:+8.2f}°   R {r['db_r']:+7.2f} dB {r['deg_r']:+8.2f}°")


def cmd_harm(args) -> None:
    params = parse_params(args.params)
    amps = [float(x) for x in args.amps.split(",")]
    freq = args.freq
    secs = args.seconds
    n = int(SR * secs)
    t = np.arange(n, dtype=np.float32) / SR
    rows = []
    for amp in amps:
        s = (amp * np.sin(2 * np.pi * freq * t)).astype(np.float32)
        y = render(args.plugin, params, np.stack([s, s]))
        out = y[0, n // 2:].astype(np.float64)
        fund = abs(steady_dft(out, freq))
        hs = []
        for h in range(2, 9):
            fh = freq * h
            if fh >= SR / 2:
                break
            hs.append({"h": h, "db": round(float(db(abs(steady_dft(out, fh)) / max(fund, 1e-12))), 2)})
        thd = math.sqrt(sum(10 ** (x["db"] / 10.0) for x in hs))
        rows.append({
            "amp": amp,
            "gain_db": round(float(db(fund / amp)), 3),
            "fund": round(float(fund), 6),
            "dc": round(float(np.mean(out)), 6),
            "thd_percent": round(thd * 100.0, 4),
            "harmonics": hs,
        })
        print(f"amp {amp:6.3f}: gain {rows[-1]['gain_db']:+7.2f} dB, THD {rows[-1]['thd_percent']:.3f}% dc {rows[-1]['dc']:+.5f}  "
              + " ".join(f"h{x['h']}:{x['db']}" for x in hs))
    save(args.out, base_result(args, {"freq": freq, "levels": rows}))


def cmd_ir(args) -> None:
    params = parse_params(args.params)
    n = int(SR * args.seconds)
    x = np.zeros((2, n), dtype=np.float32)
    x[:, args.offset] = args.amp
    y = render(args.plugin, params, x)
    out = y[0].astype(np.float64)
    peak_idx = int(np.argmax(np.abs(out)))
    peak = float(out[peak_idx])
    # 10 ms RMS envelope (first 1 s or whole)
    win = int(0.010 * SR)
    env = []
    for i in range(0, min(n, int(args.env_seconds * SR)), win):
        env.append(round(float(np.sqrt(np.mean(out[i:i + win] ** 2))), 6))
    # spectral magnitude at default freqs from full FFT
    spec = np.fft.rfft(out)
    ff = np.fft.rfftfreq(n, 1.0 / SR)
    mag = []
    for f in DEFAULT_FREQS:
        idx = int(np.argmin(np.abs(ff - f)))
        mag.append({"freq": f, "db": round(float(db(abs(spec[idx]) / max(abs(peak), 1e-12))), 2)})
    res = base_result(args, {
        "amp": args.amp,
        "peak_sample": peak_idx,
        "peak_sample_ms": round(peak_idx * 1000.0 / SR, 3),
        "peak": round(peak, 6),
        "rms": round(float(np.sqrt(np.mean(out ** 2))), 6),
        "env_10ms": env,
        "spectrum_vs_peak": mag,
    })
    save(args.out, res)
    print(f"peak sample {peak_idx} ({peak_idx * 1000.0 / SR:.2f} ms) = {peak:.6f}, rms {res['rms']}")
    print("env10ms:", env[:40])


def cmd_burst(args) -> None:
    params = parse_params(args.params)
    on = int(SR * args.on_ms / 1000.0)
    off = int(SR * args.off_ms / 1000.0)
    n = on + off
    t = np.arange(n, dtype=np.float32) / SR
    gate = np.zeros(n, dtype=np.float32)
    gate[:on] = 1.0
    s = (args.amp * gate * np.sin(2 * np.pi * args.freq * t)).astype(np.float32)
    y = render(args.plugin, params, np.stack([s, s]))
    out = y[0].astype(np.float64)
    win = int(args.win_ms / 1000.0 * SR)
    hop = int(args.hop_ms / 1000.0 * SR)
    env = []
    for i in range(0, n - win + 1, hop):
        env.append(round(float(np.sqrt(np.mean(out[i:i + win] ** 2))), 6))
    peak = max(env) if env else 0.0
    res = base_result(args, {
        "amp": args.amp, "freq": args.freq, "on_ms": args.on_ms, "off_ms": args.off_ms,
        "win_ms": args.win_ms, "hop_ms": args.hop_ms, "peak_env": round(peak, 6), "env": env,
    })
    save(args.out, res)
    print(f"peak {peak:.5f}; env(first 60): {env[:60]}")
    if len(env) > 60:
        print(f"env(60..120): {env[60:120]}")


def cmd_track(args) -> None:
    """Periodic impulses: track output echo positions & amplitudes per period."""
    params = parse_params(args.params)
    period = int(SR * args.period_ms / 1000.0)
    periods = args.periods
    n = period * (periods + 1)
    x = np.zeros((2, n), dtype=np.float32)
    for k in range(periods):
        x[:, k * period + args.offset] = 1.0
    y = render(args.plugin, params, x)
    out = y[0].astype(np.float64)
    rows = []
    for k in range(periods):
        seg = out[k * period:(k + 1) * period]
        # list peaks above -40 dB of max
        th = max(1e-5, float(np.max(np.abs(seg))) * 0.01)
        peaks = []
        i = 0
        while i < len(seg):
            if abs(seg[i]) > th and (i == 0 or abs(seg[i]) >= abs(seg[i - 1])) and (i == len(seg) - 1 or abs(seg[i]) >= abs(seg[i + 1])):
                peaks.append({"at": i, "ms": round(i * 1000.0 / SR, 2), "amp": round(float(seg[i]), 5)})
                i += int(0.002 * SR)
            else:
                i += 1
        rows.append({"period": k, "peaks": peaks[:8]})
    res = base_result(args, {"period_ms": args.period_ms, "rows": rows,
                             "out_r": [round(float(v), 5) for v in y[1, :min(n, period * 2)]] if args.dump_r else None})
    if not args.dump_r:
        res.pop("out_r", None)
    save(args.out, res)
    for r in rows[: args.show]:
        print(r["period"], [(p["ms"], p["amp"]) for p in r["peaks"]])


def cmd_mod(args) -> None:
    """Envelope (RMS 5 ms) over time for a steady tone — LFO/amplitude modulation."""
    params = parse_params(args.params)
    n = int(SR * args.seconds)
    t = np.arange(n, dtype=np.float32) / SR
    s = (args.amp * np.sin(2 * np.pi * args.freq * t)).astype(np.float32)
    y = render(args.plugin, params, np.stack([s, s]))
    win = int(args.win_ms / 1000.0 * SR)
    hop = int(args.hop_ms / 1000.0 * SR)
    out_l = y[0].astype(np.float64)
    out_r = y[1].astype(np.float64)
    env_l, env_r = [], []
    for i in range(0, n - win + 1, hop):
        env_l.append(round(float(np.sqrt(np.mean(out_l[i:i + win] ** 2))), 6))
        env_r.append(round(float(np.sqrt(np.mean(out_r[i:i + win] ** 2))), 6))
    res = base_result(args, {
        "amp": args.amp, "freq": args.freq, "win_ms": args.win_ms, "hop_ms": args.hop_ms,
        "env_l": env_l, "env_r": env_r,
    })
    save(args.out, res)
    print("env_l:", env_l[: min(120, len(env_l))])
    print("env_r:", env_r[: min(120, len(env_r))])


def add_common(p):
    p.add_argument("plugin")
    p.add_argument("--params", action="append", default=[])
    p.add_argument("--out", default=None)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("freq"); add_common(p)
    p.add_argument("--freqs", default=None)
    p.add_argument("--amp", type=float, default=0.01)
    p.add_argument("--seconds", type=float, default=0.5)
    p.set_defaults(func=cmd_freq)

    p = sub.add_parser("harm"); add_common(p)
    p.add_argument("--amps", default="0.01,0.05,0.1,0.25,0.5,0.9")
    p.add_argument("--freq", type=float, default=1000.0)
    p.add_argument("--seconds", type=float, default=0.5)
    p.set_defaults(func=cmd_harm)

    p = sub.add_parser("ir"); add_common(p)
    p.add_argument("--amp", type=float, default=1.0)
    p.add_argument("--seconds", type=float, default=1.0)
    p.add_argument("--offset", type=int, default=0)
    p.add_argument("--env-seconds", type=float, default=0.5)
    p.set_defaults(func=cmd_ir)

    p = sub.add_parser("burst"); add_common(p)
    p.add_argument("--amp", type=float, default=0.5)
    p.add_argument("--freq", type=float, default=1000.0)
    p.add_argument("--on-ms", dest="on_ms", type=float, default=250.0)
    p.add_argument("--off-ms", dest="off_ms", type=float, default=500.0)
    p.add_argument("--win-ms", dest="win_ms", type=float, default=5.0)
    p.add_argument("--hop-ms", dest="hop_ms", type=float, default=5.0)
    p.set_defaults(func=cmd_burst)

    p = sub.add_parser("track"); add_common(p)
    p.add_argument("--period-ms", dest="period_ms", type=float, default=20.0)
    p.add_argument("--periods", type=int, default=12)
    p.add_argument("--offset", type=int, default=0)
    p.add_argument("--show", type=int, default=6)
    p.add_argument("--dump-r", action="store_true")
    p.set_defaults(func=cmd_track)

    p = sub.add_parser("mod"); add_common(p)
    p.add_argument("--amp", type=float, default=0.25)
    p.add_argument("--freq", type=float, default=1000.0)
    p.add_argument("--seconds", type=float, default=4.0)
    p.add_argument("--win-ms", dest="win_ms", type=float, default=5.0)
    p.add_argument("--hop-ms", dest="hop_ms", type=float, default=10.0)
    p.set_defaults(func=cmd_mod)

    args = ap.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
