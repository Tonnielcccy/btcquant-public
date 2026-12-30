"""在调用策略之前校验本地历史输入。仅使用本次回测读到的数据。"""
from __future__ import annotations

from datetime import datetime, timezone

from .data import normalize_funding
from .run_logging import log_preflight_errors
from .timeframes import period_start, period_steps, shift_open

_ACTION = "请在「设置 → 数据管理 → 缺口补齐」检查该区间，或缩短回测范围。"


def timestamp(at):
    at = at.astimezone(timezone.utc)
    precision = "microseconds" if at.microsecond else "seconds" if at.second else "minutes"
    return at.replace(tzinfo=None).isoformat(" ", timespec=precision) + " UTC"


def check_listing(inst, start):
    if inst.listed_at is None:
        return
    listed = datetime.fromtimestamp(inst.listed_at // 60 * 60, timezone.utc)
    if start < listed:
        raise ValueError(f"{inst.inst_id} 回测开始时间早于上市，请从 {timestamp(listed)} 或之后开始。")


def _counts(total, missing, unit):
    present = total - missing
    percent = f"{present / total:.2%}"
    if missing and percent == "100.00%":
        percent = ">99.99%"
    elif present and percent == "0.00%":
        percent = "<0.01%"
    return f"应有 {total} {unit} · 实有 {present} {unit} · 缺失 {missing} {unit} · 完整率 {percent}"


def _price_issue(cfg, bars, timeframe, label, *, reason=None):
    """按周期边界扫描有序数据，连续缺失只记录一个区间，首尾时间均为缺失 K 线的开盘时间。"""
    start = period_start(cfg.start, timeframe)
    if start < cfg.start:
        start = shift_open(start, timeframe)
    end = period_start(cfg.end, timeframe)
    if start >= end:
        raise ValueError(f"{cfg.inst} 所选区间不包含完整的 {timeframe} 周期")
    cursor = start
    missing = 0
    details = []

    def gap(until):
        count = period_steps(cursor, until, timeframe)
        span = timestamp(cursor)
        if count > 1:
            span += f" 至 {timestamp(shift_open(until, timeframe, -1))}"
        details.append(f"  {span}  缺失 {count} 根")
        return count

    for bar in bars:
        if not bar.is_closed or bar.ts < cursor:
            continue
        if bar.ts >= end:
            break
        if bar.ts > cursor:
            if period_start(bar.ts, timeframe) != bar.ts:
                raise ValueError(f"{cfg.inst} {label}时间未对齐 {timeframe} 周期：{timestamp(bar.ts)}")
            missing += gap(bar.ts)
        cursor = shift_open(bar.ts, timeframe)
    if cursor < end:
        missing += gap(end)
    if missing:
        total = period_steps(start, end, timeframe)
        return reason or f"{label}缺口", [
            f"{label} · {timeframe} · {_counts(total, missing, '根')}",
            f"缺口明细（共 {len(details)} 段，含首尾）",
            *details,
        ]


def _funding_issue(data, cfg, rates):
    """实际返回的结算点必须与已核验窗口吻合。没有跨过结算点的短区间也可以完整。"""
    if not cfg.include_funding or not cfg.inst.endswith("-SWAP"):
        return
    windows = data.funding_windows(cfg.inst, cfg.start, cfg.end)
    begin = round(cfg.start.timestamp() * 1000)
    end = round(cfg.end.timestamp() * 1000)
    actual = {round(rate.ts.timestamp() * 1000) for rate in rates if cfg.start <= rate.ts < cfg.end}
    expected = set()
    missing = set()
    unknown = []
    through = begin
    for ts, until, present in sorted(windows):
        if ts >= end:
            break
        if ts > through:
            unknown.append((through, ts))
        through = max(through, until)
        if begin <= ts < end:
            expected.add(ts)
            if not present or ts not in actual:
                missing.add(ts)
    if through < end:
        unknown.append((through, end))
    extra = actual - expected
    if not (missing or unknown or extra):
        return

    def at(ms):
        return timestamp(datetime.fromtimestamp(ms / 1000, timezone.utc))

    details = []
    if unknown or extra:
        # 未核实的时段没有可靠的结算频次，不能按固定间隔推算分母。
        details.append(f"资金费率覆盖尚未核实 · 已知结算点 {len(expected)} 个 · "
                       f"已确认缺失 {len(missing)} 条 · 全区间完整率未知")
        details.extend(f"  未核实区间 [{at(a)}, {at(b)})" for a, b in unknown)
        details.extend(f"  {at(ts)}  结算记录未匹配核验窗口" for ts in sorted(extra))
    else:
        details.append(f"资金费率 · {_counts(len(expected), len(missing), '条')}")
    details.extend(f"  {at(ts)}  缺失 1 条结算记录" for ts in sorted(missing))
    return ("资金费率缺失" if missing else "资金费率覆盖尚未核实"), details


def _reject(cfg, *issues):
    problems = [issue for issue in issues if issue]
    if not problems:
        return
    labels = "、".join(label for label, _ in problems)
    lines = [f"{cfg.inst} 回测数据完整性检查未通过 · {labels}",
             f"回测区间 [{timestamp(cfg.start)}, {timestamp(cfg.end)})"]
    for _, details in problems:
        lines.extend(details)
    lines.append(f"已阻止回测启动。{_ACTION}")
    if log_preflight_errors(lines):
        # 桌面异常堆栈也会写入同一文件，避免再打印一遍全部区间。
        raise ValueError(f"{cfg.inst} {labels}，详见运行日志 runtime.txt。")
    raise ValueError("\n".join(lines))


def check_prices(cfg, bars, timeframe, label="成交行情"):
    _reject(cfg, _price_issue(cfg, bars, timeframe, label))


def check_funding(data, cfg, rates):
    _reject(cfg, _funding_issue(data, cfg, rates))


def prepare_history(data, cfg, inst, bars, *, minute_replay):
    """统一核验本次用到的序列，回放复用同一份标记价格与资金费率。"""
    use_marks = minute_replay and inst.is_swap and cfg.mark_price_mode != "trade"
    marks = None
    if use_marks:
        fetch = getattr(data, "mark_bars", None)
        marks = fetch(cfg.inst, cfg.start, cfg.end) if fetch else None
    rates = []
    if inst.is_swap and cfg.include_funding:
        rates = normalize_funding(
            f for f in data.funding(cfg.inst, cfg.start, cfg.end) if cfg.start <= f.ts < cfg.end
        )
    preflight = getattr(data, "requires_preflight", False)
    # 自建快照可跳过普通预检，但严格分钟回放原本就要求完整的成交分钟。
    # 没有独立标记价格的自建快照仍允许 auto 模式沿用成交价。
    if preflight or (minute_replay and cfg.execution_mode == "minute"):
        trades = _price_issue(
            cfg, bars, "1m" if minute_replay else cfg.timeframe, "成交行情",
            reason=None if preflight else "严格分钟回放缺少成交行情",
        )
        mark_gap = None
        if use_marks and (preflight or marks or cfg.mark_price_mode == "required"):
            mark_gap = _price_issue(
                cfg, marks or (), "1m", "标记价格",
                reason=None if preflight else "历史标记价格存在缺口",
            )
        _reject(
            cfg, trades, mark_gap, _funding_issue(data, cfg, rates) if preflight else None,
        )
    return marks, rates
