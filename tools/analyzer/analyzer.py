#!/usr/bin/env python3
"""StudioBundle acoustic analyzer.

Black-box measurement of reference VST3 plugins (via pedalboard) and of our own
built plugins. Run with:

    uv run --project tools/analyzer python tools/analyzer/analyzer.py params <path.vst3>
    uv run --project tools/analyzer python tools/analyzer/analyzer.py measure <path.vst3> \
        --name khs-stereo --params width=0 --out tools/analyzer/references/khs-stereo.json
    uv run --project tools/analyzer python tools/analyzer/analyzer.py list

Measurements saved: impulse response (magnitude dB / phase), THD/IMD of a 1 kHz
tone, gain at 100 Hz / 1 kHz / 10 kHz, burst envelope, parameter metadata.
"""

from __future__ import annotations

import argparse
import datetime as _dt
import io
import json
import math
import sys
from pathlib import Path

import numpy as np

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
    sys.stderr = io.TextIOWrapper(sys.stderr.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

SR = 48_000

VST3_ROOTS = [
    Path(r"C:\Program Files\Common Files\VST3"),
    Path(r"C:\Program Files (x86)\Common Files\VST3"),
    Path.home() / "AppData/Local/Programs/Common/VST3",
]


def load_pedalboard():
    import pedalboard  # imported lazily so `list` works without the wheel

    return pedalboard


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


def apply_params(plug, params: dict[str, object]) -> dict[str, object]:
    applied: dict[str, object] = {}
    for k, v in params.items():
        if k not in plug.parameters:
            raise SystemExit(
                f"unknown parameter {k!r}; available: {', '.join(plug.parameters)}"
            )
        setattr(plug, k, v)
        applied[k] = v
    return applied


def param_value(plug, key: str):
    try:
        return getattr(plug, key)
    except Exception:
        return None


def describe_params(plug) -> list[dict]:
    out = []
    for key, p in plug.parameters.items():
        valid = None
        try:
            valid = p.valid_values
        except Exception:
            pass
        entry = {
            "key": key,
            "name": getattr(p, "name", key),
            "raw_value": float(p.raw_value),
            "display_value": (
                None if param_value(plug, key) is None else str(param_value(plug, key))
            ),
            "type": getattr(getattr(p, "type", None), "__name__", None),
            "range": None,
            "valid_count": None,
            "valid_sample": None,
            "units": getattr(p, "units", None),
        }
        try:
            rng = p.range
            if rng is not None:
                entry["range"] = [None if x is None else float(x) for x in rng]
        except Exception:
            pass
        if valid is not None:
            entry["valid_count"] = len(valid)
            if len(valid) <= 24:
                entry["valid_sample"] = [str(x) for x in valid]
            else:
                entry["valid_sample"] = (
                    [str(x) for x in valid[:3]] + ["..."] + [str(x) for x in valid[-2:]]
                )
        out.append(entry)
    return out


def render(plug, x: np.ndarray, sr: int = SR) -> np.ndarray:
    """x: (channels, samples) float32. Returns output (channels, samples)."""
    x = np.ascontiguousarray(x, dtype=np.float32)
    y = plug(x, sr, reset=True)
    y = np.asarray(y, dtype=np.float32)
    if y.ndim == 1:
        y = y[None, :]
    return y


def db(x: float) -> float:
    return 20.0 * math.log10(max(abs(float(x)), 1e-12))


def rms(x: np.ndarray) -> float:
    return float(np.sqrt(np.mean(np.square(x, dtype=np.float64))))


def dft_mag(x: np.ndarray, freq: float, sr: int = SR) -> float:
    n = len(x)
    t = np.arange(n, dtype=np.float64) / sr
    w = np.hanning(n)
    xw = x.astype(np.float64) * w
    c = np.exp(-2j * np.pi * freq * t)
    return float(2.0 * abs(np.dot(xw, c)) / (w.sum()))


def measure_impulse(plug, sr: int = SR) -> dict:
    n = sr
    x = np.zeros((2, n), dtype=np.float32)
    x[:, 0] = 0.5
    y = render(plug, x, sr)
    out = y[0].astype(np.float64)
    spec = np.fft.rfft(out)
    freqs = np.fft.rfftfreq(n, 1.0 / sr)
    pts = [
        20,
        31.5,
        50,
        80,
        125,
        200,
        315,
        500,
        800,
        1250,
        2000,
        3150,
        5000,
        8000,
        12500,
        16000,
        20000,
    ]
    mag = []
    phase = []
    for f in pts:
        if f >= sr / 2:
            continue
        idx = int(np.argmin(np.abs(freqs - f)))
        c = spec[idx]
        mag.append({"freq": f, "db": round(db(abs(c) / 0.5), 3)})
        phase.append(
            {"freq": f, "deg": round(math.degrees(math.atan2(c.imag, c.real)), 2)}
        )
    # Peak latency: find first sample above 1% of max |y|.
    peak = float(np.max(np.abs(out)))
    latency = int(np.argmax(np.abs(out) > max(1e-5, peak * 0.01))) if peak > 0 else 0
    return {
        "peak": round(peak, 6),
        "peak_db": round(db(peak / 0.5), 3),
        "first_peak_sample": latency,
        "magnitude": mag,
        "phase": phase,
        "rms_tail": round(rms(out[n // 4 :]), 6),
    }


def measure_tone(
    plug, sr: int = SR, freq: float = 1000.0, amp: float = 0.25, seconds: float = 1.0
) -> dict:
    n = int(sr * seconds)
    t = np.arange(n, dtype=np.float32) / sr
    s = (amp * np.sin(2 * np.pi * freq * t)).astype(np.float32)
    x = np.stack([s, s])
    y = render(plug, x, sr)
    out = y[0].astype(np.float64)
    steady = out[n // 2 :]
    fund = dft_mag(steady, freq, sr)
    harmonics = []
    for h in range(2, 9):
        f = freq * h
        if f >= sr / 2:
            break
        harmonics.append(
            {
                "h": h,
                "freq": f,
                "db": round(db(dft_mag(steady, f, sr) / max(fund, 1e-12)), 2),
            }
        )
    thd = math.sqrt(sum(10 ** (h["db"] / 10.0) for h in harmonics))
    # Non-harmonic residual energy (noise / aliasing).
    spec = np.abs(np.fft.rfft(steady * np.hanning(len(steady))))
    freqs = np.fft.rfftfreq(len(steady), 1.0 / sr)
    mask = freqs > 20
    for h in range(1, 9):
        mask &= np.abs(freqs - freq * h) > 30.0
    residual = float(np.sqrt(np.mean(spec[mask] ** 2)))
    return {
        "freq": freq,
        "amp": amp,
        "fundamental_db": round(db(fund), 3),
        "gain_db_vs_input": round(db(fund / amp), 3),
        "rms_out": round(rms(steady), 6),
        "thd_percent": round(thd * 100.0, 4),
        "harmonics_db": harmonics,
        "nonharmonic_residual": round(residual, 4),
    }


def measure_gain_at(plug, freqs: list[float], sr: int = SR) -> list[dict]:
    out = []
    for f in freqs:
        n = sr // 2
        t = np.arange(n, dtype=np.float32) / sr
        s = (0.1 * np.sin(2 * np.pi * f * t)).astype(np.float32)
        y = render(plug, np.stack([s, s]), sr)
        steady = y[0, n // 2 :].astype(np.float64)
        mag = dft_mag(steady, f, sr)
        out.append({"freq": f, "gain_db": round(db(mag / 0.1), 3)})
    return out


def measure_envelope(
    plug, sr: int = SR, freq: float = 1000.0, amp: float = 0.5
) -> dict:
    on = int(0.25 * sr)
    off = int(0.5 * sr)
    n = on + off
    t = np.arange(n, dtype=np.float32) / sr
    gate = np.zeros(n, dtype=np.float32)
    gate[:on] = 1.0
    s = (amp * gate * np.sin(2 * np.pi * freq * t)).astype(np.float32)
    y = render(plug, np.stack([s, s]), sr)
    out = y[0]
    win = int(0.005 * sr)
    hop = int(0.010 * sr)
    env = []
    for i in range(0, n - win, hop):
        env.append(round(rms(out[i : i + win]), 6))
    # Attack: time from 10% to 90% of peak envelope in the first 100 ms.
    peak = max(env) if env else 0.0
    return {
        "amp": amp,
        "freq": freq,
        "window_ms": 5,
        "hop_ms": 10,
        "peak_env": round(peak, 6),
        "env": env,
    }


def cmd_list(args) -> None:
    files: list[Path] = []
    for root in VST3_ROOTS:
        if root.exists():
            files += list(root.rglob("*.vst3"))
    files = sorted(set(files), key=lambda p: str(p).lower())
    for f in files:
        print(f"{f.relative_to(f.parents[2]) if len(f.parts) > 3 else f.name}")
    print(f"\n{len(files)} VST3 bundles", file=sys.stderr)


def cmd_params(args) -> None:
    pedalboard = load_pedalboard()
    plug = pedalboard.load_plugin(str(Path(args.plugin).resolve()))
    print(f"# {plug}")
    for p in describe_params(plug):
        rng = p["range"]
        extra = ""
        if rng:
            extra += f" range={rng[0]}..{rng[1]}"
        if p["valid_count"] is not None:
            extra += f" valid[{p['valid_count']}]={p['valid_sample']}"
        print(
            f"{p['key']:20s} display={p['display_value']!r:28s} raw={p['raw_value']:.4f} type={p['type']}{extra}"
        )


def cmd_measure(args) -> None:
    pedalboard = load_pedalboard()
    path = str(Path(args.plugin).resolve())
    params = parse_params(args.params)
    sr = args.sr

    def fresh():
        p = pedalboard.load_plugin(path)
        apply_params(p, params)
        return p

    result = {
        "name": args.name or Path(path).stem,
        "plugin_path": path,
        "measured_at": _dt.datetime.now().isoformat(timespec="seconds"),
        "sample_rate": sr,
        "params": params,
        "metadata": describe_params(fresh()),
    }
    if not args.no_impulse:
        result["impulse"] = measure_impulse(fresh(), sr)
    if not args.no_tone:
        result["tone_1k"] = measure_tone(fresh(), sr, 1000.0, args.amp)
    result["gains"] = measure_gain_at(
        fresh(), [50, 100, 440, 1000, 4000, 10000, 16000], sr
    )
    if not args.no_envelope:
        result["envelope"] = measure_envelope(fresh(), sr)

    if args.out:
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(
            json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8"
        )
        print(f"saved {out}")
    else:
        print(json.dumps(result, indent=2, ensure_ascii=False))

    tone = result.get("tone_1k")
    if tone:
        print(
            f"tone 1k: gain {tone['gain_db_vs_input']} dB, THD {tone['thd_percent']}%, rms {tone['rms_out']}"
        )
    gains = ", ".join(f"{g['freq']}Hz:{g['gain_db']}dB" for g in result["gains"])
    print(f"gains: {gains}")


def main() -> None:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_list = sub.add_parser("list", help="list VST3 bundles in standard folders")
    p_list.set_defaults(func=cmd_list)

    p_params = sub.add_parser("params", help="print parameters of a VST3 plugin")
    p_params.add_argument("plugin")
    p_params.set_defaults(func=cmd_params)

    p_m = sub.add_parser("measure", help="run the measurement suite on a VST3 plugin")
    p_m.add_argument("plugin")
    p_m.add_argument("--name", default=None)
    p_m.add_argument(
        "--params", action="append", default=[], help="name=value (repeatable)"
    )
    p_m.add_argument("--out", default=None, help="reference JSON path")
    p_m.add_argument("--sr", type=int, default=SR)
    p_m.add_argument("--amp", type=float, default=0.25)
    p_m.add_argument("--no-impulse", action="store_true")
    p_m.add_argument("--no-tone", action="store_true")
    p_m.add_argument("--no-envelope", action="store_true")
    p_m.set_defaults(func=cmd_measure)

    args = ap.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
