"""Warm (pre-rolled) aligned measurements of kHs Limiter for Limiter.T.

The reference limiter reports round(2 ms * sr) - 1 samples of latency and
pedalboard compensates it, so ``probe.render`` output is time-aligned with the
input.  We recover the limiter's gain-reduction coefficient ``A = x / y`` on
signals whose first 0.5 s is a quiet/loud pre-roll (the plugin's threshold
parameter has a ~170 ms power-on ramp that otherwise contaminates the start).

Run:  tools/analyzer/.venv/Scripts/python.exe tools/analyzer/limiter_warm.py
"""

from __future__ import annotations

import json
import pathlib
import sys

import numpy as np

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import probe  # noqa: E402

PLUGIN = r"C:\Program Files\Common Files\VST3\kiloHearts\kHs Limiter.vst3"
SR = 48000
THR = -6.01
T = 10.0 ** (THR / 20.0)
OUT = pathlib.Path(__file__).resolve().parent / "references" / "khs-limiter" / "warm_aligned.json"


def aligned_a(x: np.ndarray, y: np.ndarray) -> np.ndarray:
    """Gain-reduction coefficient A = x / y on samples where both are meaningful."""
    y64 = y.astype(np.float64)
    out = np.full(len(x), np.nan)
    mask = (np.abs(x) > 1e-4) & (np.abs(y64) > 1e-9)
    out[mask] = x[mask] / y64[mask]
    return out


def main() -> None:
    data: dict[str, object] = {
        "plugin_path": PLUGIN,
        "measured_at": "2026-12-31T03:00:00",
        "sample_rate": SR,
        "threshold": THR,
        "note": "aligned A = x_in / y_out after 0.5 s pre-roll; pedalboard PDC compensated",
    }

    # 1) Step up 0.05 -> 2.0, release 500 ms: attack smoothstep ramp over 2 ms.
    n = int(0.8 * SR)
    s = int(0.5 * SR)
    x = np.empty(n, dtype=np.float64)
    x[:s] = 0.05
    x[s:] = 2.0
    y = probe.render(PLUGIN, {"threshold": THR, "release": 500}, np.stack([x, x]).astype(np.float32))[0]
    a = aligned_a(x, y)
    offs = list(range(-112, 49))
    data["step_up_offsets"] = offs
    data["step_up"] = [round(float(a[s + o]), 9) if not np.isnan(a[s + o]) else None for o in offs]

    # 2) Step down 2.0 -> 0.1, release 23 ms: exponential release of (A - 1).
    x = np.empty(n, dtype=np.float64)
    x[:s] = 2.0
    x[s:] = 0.1
    y = probe.render(PLUGIN, {"threshold": THR, "release": 23}, np.stack([x, x]).astype(np.float32))[0]
    a = aligned_a(x, y)
    offs = list(range(0, 241, 4))
    data["step_down_offsets"] = offs
    data["step_down"] = [round(float(a[s + o]), 9) if not np.isnan(a[s + o]) else None for o in offs]

    # 3) 100 Hz sine, amp 2.0, steady state: A over one period (aligned to a peak).
    n = int(1.2 * SR)
    t = np.arange(n) / SR
    xs = 2.0 * np.sin(2 * np.pi * 100.0 * t)
    pk = 120 + 480 * 100
    for rel in (1, 23, 500):
        y = probe.render(PLUGIN, {"threshold": THR, "release": rel}, np.stack([xs, xs]).astype(np.float32))[0]
        a = aligned_a(xs.astype(np.float64), y)
        offs = list(range(-240, 1, 12))
        data[f"sine100_r{rel}_offsets"] = offs
        data[f"sine100_r{rel}"] = [
            round(float(a[pk + o]), 9) if not np.isnan(a[pk + o]) else None for o in offs
        ]

    OUT.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
