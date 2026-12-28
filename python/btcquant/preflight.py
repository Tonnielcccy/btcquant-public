"""在调用策略之前校验本地历史输入。仅使用本次回测读到的数据。"""
from __future__ import annotations

from datetime import datetime, timezone
from .timeframes import period_start, shift_open

_ACTION = "请在「设置 → 数据管理 → 缺口补齐」检查该区间，或缩短回测范围。"


def timestamp(at):
    return at.astimezone(timezone.utc).strftime("%Y-%m-%d %H:%M UTC")


def check_listing(inst, start):
    if inst.listed_at is None:
        return
    listed = datetime.fromtimestamp(inst.listed_at // 60 * 60, timezone.utc)
    if start < listed:
        raise ValueError(f"{inst.inst_id} 回测开始时间早于上市，请从 {timestamp(listed)} 或之后开始。")


def check_prices(cfg, bars, timeframe, label="成交行情"):
    """只要求完整落入所选区间的周期，包含首尾和内部缺口。"""
    expected = period_start(cfg.start, timeframe)
    if expected < cfg.start:
        expected = shift_open(expected, timeframe)
    end = period_start(cfg.end, timeframe)
    if expected >= end:
        raise ValueError(f"{cfg.inst} 所选区间不包含完整的 {timeframe} 周期")
    for bar in bars:
        if not bar.is_closed or bar.ts < expected:
            continue
        if bar.ts != expected:
            break
        expected = shift_open(expected, timeframe)
        if expected >= end:
            return
    raise ValueError(f"{cfg.inst} {label}缺口，首次缺少 {timestamp(expected)} 的 {timeframe} K 线。{_ACTION}")


def check_funding(data, cfg, rates):
    """实际返回的结算点必须与已核验窗口吻合。没有跨过结算点的短区间也可以完整。"""
    if not cfg.include_funding or not cfg.inst.endswith("-SWAP"):
        return
    windows = data.funding_windows(cfg.inst, cfg.start, cfg.end)
    begin = round(cfg.start.timestamp() * 1000)
    end = round(cfg.end.timestamp() * 1000)
    actual = {round(rate.ts.timestamp() * 1000) for rate in rates}
    expected = set()
    through = begin
    for ts, until, present in windows:
        if ts <= through:
            through = max(through, until)
        if begin <= ts < end:
            expected.add(ts)
            if not present or ts not in actual:
                at = datetime.fromtimestamp(ts / 1000, timezone.utc)
                raise ValueError(f"{cfg.inst} 资金费率缺失，首次缺少 {timestamp(at)} 的结算记录。{_ACTION}")
    if through < end or actual != expected:
        raise ValueError(f"{cfg.inst} 资金费率覆盖尚未核实，无法确认该区间的结算记录是否完整。{_ACTION}")
