"""Regenerate the desktop chart oracle using an upstream MyTT.py path.

Usage: python python/tests/generate_chart_mytt_fixture.py path/to/MyTT.py
MyTT is needed only for regeneration, not for BTCQuant or cargo test.
"""
import hashlib
import importlib.util
import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd

source = Path(sys.argv[1])
spec = importlib.util.spec_from_file_location("MyTT", source)
mytt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mytt)

bars = []
for i in range(160):
    close = 100 + i * 0.25 + ((i * 37) % 19 - 9) * 1.5
    high, low = close + 1 + (i % 3) * 0.25, close - 1 - (i % 5) * 0.25
    if i < 14:
        high = low = close = 100.0
    if 80 <= i < 115:
        high = low = close = 120.0
    bars.append([high, low, close])
high, low, close = np.array(bars).T
def outputs(p):
    with np.errstate(divide="ignore", invalid="ignore"):
        results = {f"MA{n}": mytt.MA(close, n) for n in p["ma"]}
        results.update({f"EMA{n}": mytt.EMA(close, n) for n in p["ema"]})
        results.update(zip(("BOLL上", "BOLL中", "BOLL下"), mytt.BOLL(close, p["boll_period"], p["boll_multiplier"])))
        results.update(zip(("DIF", "DEA", "histogram"), mytt.MACD(close, *p["macd"])))
        results.update(zip(("K", "D", "J"), mytt.KDJ(close, high, low, *p["kdj"])))
        results[f'RSI{p["rsi"]}'] = mytt.RSI(close, p["rsi"])
        results[f'ATR{p["atr"]}'] = mytt.ATR(close, high, low, p["atr"])
        results[f'CCI{p["cci"]}'] = mytt.CCI(close, high, low, p["cci"])
    return {key: [float(v) if np.isfinite(v) else None for v in values]
            for key, values in results.items()}

defaults = dict(ma=[5, 10, 20], ema=[12, 50], boll_period=20, boll_multiplier=2,
                macd=[12, 26, 9], kdj=[9, 3, 3], rsi=24, atr=20, cci=14)
custom_cases = [
    dict(ma=[3, 7, 30], ema=[6, 40], boll_period=15, boll_multiplier=2.5,
         macd=[8, 21, 5], kdj=[14, 4, 2], rsi=14, atr=10, cci=20),
    dict(ma=[1, 2, 2000], ema=[1, 2000], boll_period=1, boll_multiplier=0.1,
         macd=[1, 2, 1], kdj=[1, 1, 1], rsi=1, atr=1, cci=1),
]
fixture = {
    "source": "https://github.com/mpquant/MyTT/blob/main/MyTT.py",
    "sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
    "numpy": np.__version__, "pandas": pd.__version__,
    "bars": bars,
    "expected": outputs(defaults),
    "cases": [dict(params=p, expected=outputs(p)) for p in custom_cases],
}
target = Path(__file__).resolve().parents[2] / "crates/desktop/tests/fixtures/mytt.json"
target.parent.mkdir(parents=True, exist_ok=True)
target.write_text(json.dumps(fixture, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(f"Generated {target}: {len(bars)} bars, {len(fixture['expected'])} series, {1 + len(custom_cases)} parameter sets")
