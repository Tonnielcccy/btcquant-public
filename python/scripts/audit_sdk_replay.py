"""用同一份真实分钟快照核对日线/分钟事件、两种数量单位和独立资金费账本。

运行：BTCQuant.exe --run-script python/scripts/audit_sdk_replay.py
这里只提交本地历史回测，不创建交易所订单或模拟账户。
"""

from __future__ import annotations

import hashlib
import json
import os
import sys
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from btcquant import (
    BacktestConfig,
    BacktestEngine,
    Fees,
    HttpDataClient,
    MemoryData,
    Strategy,
    __version__,
    save_backtest,
)
from btcquant.paths import data_root

D = Decimal
UTC = timezone.utc
START = datetime(2026, 11, 1, tzinfo=UTC)
END = datetime(2026, 11, 30, tzinfo=UTC)
INST = "BTC-USDT-SWAP"


class EnterAtSignal(Strategy):
    def __init__(self, signal, size):
        self.signal, self.size = signal, size

    def on_bar(self, ctx, bar):
        if bar.ts == self.signal:
            ctx.submit("BTC-USDT-SWAP", "buy", self.size, tag="audit_entry")


def dump(path, value):
    Path(path).write_text(
        json.dumps(value, indent=2, ensure_ascii=False, default=str), encoding="utf-8"
    )


def report_directory():
    explicit = os.environ.get("BTCQUANT_REPORT_DIR")
    if explicit:
        return Path(explicit)
    return data_root() / "backtests" / "sdk-audit-20261201"


def main():
    output = report_directory()
    output.mkdir(parents=True, exist_ok=True)
    client = HttpDataClient(timeout=60)
    print("读取真实基础分钟、资金费和合约阶梯……", flush=True)
    data = MemoryData.load(client, INST, START, END, "1m")
    series, product = data.series, data.instrument(INST)
    assert len(series) == 29 * 1440 and not series.gaps() and all(b.is_closed for b in series)
    assert series[0].ts == START and series[-1].ts + timedelta(minutes=1) == END
    rates = data.funding(INST, START, END)
    assert len(rates) == 29 * 3 and len({f.ts for f in rates}) == len(rates)
    marks = data.mark_bars(INST, START, END)
    assert marks is not None and len(marks) == len(series) and not marks.gaps()
    mark_at = {b.ts: b for b in marks}
    raw = {
        "instrument": {
            k: str(getattr(product, k)) for k in ("inst_id", "ct_val", "lot_sz", "tick_sz")
        },
        "bars": [
            {
                "ts": b.ts.isoformat(),
                "open": str(b.open),
                "high": str(b.high),
                "low": str(b.low),
                "close": str(b.close),
                "vol": str(b.vol),
            }
            for b in series
        ],
        "funding": [{"ts": f.ts.isoformat(), "rate": str(f.rate)} for f in rates],
        "marks": [{"ts":b.ts.isoformat(),"open":str(b.open),"high":str(b.high),"low":str(b.low),"close":str(b.close)} for b in marks],
    }
    dump(output / "audit_minute_snapshot.json", raw)
    checksum = hashlib.sha256(json.dumps(raw, sort_keys=True).encode()).hexdigest()
    comparisons = []
    primary = None
    for unit, size in (("native", D(1)), ("USDT", D(100))):
        results = {}
        for timeframe in ("1m", "1D"):
            # 两个周期都在 11-02 00:00 UTC 实际开仓，区别仅是信号事件的周期标签。
            signal = (
                START + timedelta(days=1) - timedelta(minutes=1) if timeframe == "1m" else START
            )
            config = BacktestConfig(
                INST,
                START,
                END,
                timeframe=timeframe,
                order_unit=unit,
                fees=Fees(),
                slippage_bps=D(2),
                leverage=D(1),
                execution_mode="minute",
                mark_price_mode="required",
            )
            result = BacktestEngine(data, EnterAtSignal(signal, size), config).run()
            assert len(result.fills) == 1 and not result.rejected and not result.liquidated
            fill = result.fills[0]
            assert fill.ts == START + timedelta(days=1)
            assert result.data_summary["funding_price_approximations"] == 0
            quantity = size * product.contract_size if unit == "native" else size / fill.px
            expected_funding = sum(
                (quantity * mark_at[f.ts].open * f.rate for f in rates if f.ts > fill.ts), D(0)
            )
            expected_fee = (
                size * fill.px * product.contract_size * D("0.0005")
                if unit == "native"
                else size * D("0.0005")
            )
            expected_final = (
                D(10000) - expected_fee - expected_funding + (marks[-1].close - fill.px) * quantity
            )
            assert abs(result.final_equity - expected_final) < D("1e-18")
            assert abs(sum(f.fee for f in result.fills) - expected_fee) < D("1e-18")
            assert abs(D(str(result.metrics["funding"])) - expected_funding) < D("1e-12")
            results[timeframe] = result
            print(
                f"{unit} {timeframe}: 净值 {result.final_equity}，资金费 {result.metrics['funding']}",
                flush=True,
            )
        minute, daily = results["1m"], results["1D"]
        assert minute.fills == daily.fills
        assert minute.equity == daily.equity
        assert abs(minute.final_equity - daily.final_equity) < D("1e-18")
        assert minute.metrics["funding"] == daily.metrics["funding"]
        assert minute.metrics["fees"] == daily.metrics["fees"]
        assert minute.equity[-1].position == daily.equity[-1].position
        comparisons.append(
            {
                "unit": unit,
                "minute_points": len(minute.equity),
                "daily_points": len(daily.equity),
                "final_equity": str(daily.final_equity),
                "funding": daily.metrics["funding"],
                "fees": daily.metrics["fees"],
                "funding_records": daily.data_summary["funding_records"],
                "independent_ledger_matches": True,
                "cross_timeframe_matches": True,
            }
        )
        if unit == "native":
            primary = daily
    audit = {
        "sdk_version": __version__,
        "snapshot_sha256": checksum,
        "inst": INST,
        "start": START.isoformat(),
        "end": END.isoformat(),
        "real_minute_bars": len(series),
        "real_mark_bars": len(marks),
        "funding_records": len(rates),
        "coverage": client.coverage(INST),
        "comparisons": comparisons,
    }
    dump(output / "sdk_audit.json", audit)
    save_backtest(
        primary,
        strategy_name="SDK审计 · 真实分钟/日线资金费一致性",
        folder=output,
        parameters={
            "purpose": "SDK correctness verification",
            "same_entry": "2026-11-02T00:00:00Z",
        },
        metadata={"sdk_audit": audit},
    )
    print(f"SDK 审计通过：{output}", flush=True)


if __name__ == "__main__":
    main()
