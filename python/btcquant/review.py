"""Read-only report interpretation; derived UI files live outside the original report."""
from __future__ import annotations

import gzip
import hashlib
import json
from bisect import bisect_right
from datetime import datetime, timezone
from decimal import Decimal as D
from pathlib import Path

from .desktop_backtest import _write_json
from .http_data import HttpDataClient
from .timeframes import period_steps, shift_open
from .usdt import apply_trade


def _utc(value):
    at = datetime.fromisoformat(value)
    return at.replace(tzinfo=timezone.utc) if at.tzinfo is None else at.astimezone(timezone.utc)


def _candles(folder, report, data=None):
    replay = report.get("replay")
    config = report["config"]
    if replay:
        boundary = folder
        path = (folder / replay["snapshot"]).resolve()
        if not path.is_relative_to(boundary.resolve()):
            raise ValueError("行情快照引用超出任务目录")
        raw = path.read_bytes()
        if hashlib.sha256(raw).hexdigest() != replay.get("sha256"):
            raise ValueError("行情快照校验失败，不能作为原回测行情展示")
        payload = json.loads(gzip.decompress(raw))
        if payload.get("schema_version") != 1 or payload.get("inst") != config["inst"] or payload.get("timeframe") != config["timeframe"]:
            raise ValueError("行情快照版本、品种或周期不匹配")
        return payload["bars"], "当次回测快照（已校验）"
    start, end = (_utc(config[k]) for k in ("start", "end"))
    series = (data or HttpDataClient()).bars(config["inst"], start, end, config["timeframe"])
    return [dict(ts=int(b.ts.timestamp()), open=str(b.open), high=str(b.high),
                 low=str(b.low), close=str(b.close), vol=str(b.vol), is_closed=b.is_closed)
            for b in series], "本地行情服务补取（旧报告，无原始快照）"


def build_review(report, candles, source):
    config, summary = report["config"], report["data"]
    end = summary.get("coverage_end")
    if end is None:
        end = int(shift_open(datetime.fromtimestamp(summary["last_ts"], timezone.utc), config["timeframe"]).timestamp()) if "last_ts" in summary else int(_utc(config["end"]).timestamp())
    begin = summary["first_ts"]
    candles = sorted((b for b in candles if begin <= b["ts"] < end), key=lambda b: b["ts"])
    stamps = [b["ts"] for b in candles]
    bars = [dict(ts=b["ts"], o=b["open"], h=b["high"], l=b["low"],
                 c=b["close"], v=b["vol"], closed=b.get("is_closed", True)) for b in candles]
    slots = [period_steps(datetime.fromtimestamp(stamps[0], timezone.utc),
                          datetime.fromtimestamp(ts, timezone.utc), config["timeframe"])
             for ts in stamps] if stamps else []
    fills = report.get("fills", [])
    units = {f.get("unit", config.get("order_unit")) for f in fills}
    reliable = units <= {"USDT", "native"} and len(units) <= 1
    intervals, markers, warnings = [], [], []
    position, average, opened = D(0), D(0), None
    for index, fill in enumerate(fills):
        ts = fill.get("timestamp_ms", fill["ts"] * 1000) // 1000
        bar_index = bisect_right(stamps, ts) - 1
        if bar_index < 0 or ts >= int(shift_open(datetime.fromtimestamp(stamps[bar_index], timezone.utc), config["timeframe"]).timestamp()):
            bar_index = None
        price, amount = D(fill["price"]), D(fill["size"])
        side = fill["side"]
        sign = 1 if side == "buy" else -1
        action = "买入" if sign > 0 else "卖出"
        if reliable:
            previous = position
            unit = fill.get("unit", config.get("order_unit"))
            if unit == "USDT":
                position, average, _ = apply_trade(position, average, sign, amount, price)
            else:
                position += sign * amount
            old_sign = (previous > 0) - (previous < 0)
            new_sign = (position > 0) - (position < 0)
            if old_sign and new_sign != old_sign:
                intervals.append(dict(start=opened, end=ts, long=old_sign > 0, closed=True))
                opened = None
            if new_sign and new_sign != old_sign:
                opened = ts
            if old_sign and new_sign and old_sign != new_sign:
                action = "平多并开空" if old_sign > 0 else "平空并开多"
            elif old_sign and not new_sign:
                action = "平多" if old_sign > 0 else "平空"
            elif not old_sign:
                action = "开多" if new_sign > 0 else "开空"
            elif old_sign == sign:
                action = "加多" if old_sign > 0 else "加空"
            else:
                action = "减多" if old_sign > 0 else "减空"
        detail = f"{action} · 价格 {fill['price']} · {fill['size']} {fill.get('unit', config.get('order_unit', '原始单位'))} · 费用 {fill.get('fee', '未记录')} · 已实现盈亏 {fill.get('realized_pnl', '未记录')} · {fill.get('tag', '')} · 撮合阶段 {fill.get('phase', '未记录')}"
        markers.append(dict(index=index, ts=ts, bar_index=bar_index, price=float(price),
                            buy=sign > 0, action=action, detail=detail))
    if reliable and position and opened is not None:
        intervals.append(dict(start=opened, end=end, long=position > 0, closed=False))
    if not reliable:
        warnings.append("旧报告缺少明确的成交单位，仅显示买卖成交，不推断持仓区间。")
    if any(m["bar_index"] is None for m in markers):
        warnings.append("部分成交所在区间缺少 K 线，明细保留，图表不挪动标记到其他 K 线。")
    return dict(schema_version=1, source=source, inst=config["inst"], timeframe=config["timeframe"],
                bars=bars, slots=slots, markers=markers, intervals=intervals, warnings=warnings,
                precision="成交时间表示撮合分钟或 K 线，阶段不代表真实逐笔时间。")


def prepare_review(folder, output, data=None):
    folder = Path(folder).resolve()
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    if report.get("schema_version") != 1:
        raise ValueError("报告版本不兼容")
    source_error = None
    try:
        candles, source = _candles(folder, report, data)
    except Exception as error:
        # Corrupt snapshots are never replaced with newer market data.
        candles, source, source_error = [], "行情不可用", str(error)
    result = build_review(report, candles, source)
    if source_error:
        result["warnings"].append(source_error)
    Path(output).parent.mkdir(parents=True, exist_ok=True)
    _write_json(result, Path(output))
    return result


if __name__ == "__main__":
    import sys

    if len(sys.argv) != 3:
        raise SystemExit("usage: python -m btcquant.review REPORT_FOLDER OUTPUT_JSON")
    prepare_review(sys.argv[1], sys.argv[2])
