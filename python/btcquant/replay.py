"""Minute execution clock, independent strategy bars and historical mark valuation."""

from __future__ import annotations

import hashlib
from time import perf_counter

from .broker import BacktestBroker, Liquidation
from .data import BarSeries, aggregate, normalize_funding
from .run_logging import record, record_fill, record_order
from .strategy import Context
from .timeframes import shift_open
from .preflight import check_funding, check_prices


def _validate(series, inst, label):
    if series.inst != inst or series.timeframe != "1m":
        raise ValueError(f"{label} 必须是同品种 1m 行情")
    for b in series:
        values = (b.open, b.high, b.low, b.close, b.vol)
        if (
            b.ts.second
            or b.ts.microsecond
            or any(not v.is_finite() for v in values)
            or min(values[:4]) <= 0
            or b.high < max(b.open, b.close)
            or b.low > min(b.open, b.close)
            or b.vol < 0
        ):
            raise ValueError(f"{label} 无效 OHLC/时间/成交量：{b.ts}")


def _fingerprint(series):
    digest = hashlib.sha256()
    for b in series:
        digest.update(
            f"{b.ts.isoformat()}|{b.open}|{b.high}|{b.low}|{b.close}|{b.vol}|{b.is_closed}\n".encode()
        )
    return digest.hexdigest()


def run_minute(engine, raw, started, strategy_source, instrument=None):
    from .engine import BacktestResult, EquityPoint, _bars_per_year
    from .metrics import compute
    from .usdt import UsdtBacktestBroker

    cfg, data, strategy = engine.config, engine.data, engine.strategy
    _validate(raw, cfg.inst, "成交行情")
    minutes = BarSeries(
        cfg.inst,
        "1m",
        (b for b in raw if b.is_closed and cfg.start <= b.ts and shift_open(b.ts, "1m") <= cfg.end),
    )
    preflight = getattr(data, "requires_preflight", False)
    if preflight:
        check_prices(cfg, minutes, "1m")
    if not len(minutes):
        raise ValueError("没有完整的分钟成交行情")
    gaps = minutes.gaps()
    if cfg.execution_mode == "minute" and (
        gaps or minutes[0].ts != cfg.start or shift_open(minutes[-1].ts, "1m") != cfg.end
    ):
        raise ValueError("严格分钟回放缺少成交行情，必须先补齐区间及内部缺口")
    signal_raw = aggregate(minutes, cfg.timeframe)
    signals = {shift_open(b.ts, cfg.timeframe): b for b in signal_raw if b.is_closed}
    if not signals:
        raise ValueError("没有完整收盘的策略周期 K 线")
    inst = instrument or data.instrument(cfg.inst)
    mark_series = None
    if inst.is_swap and cfg.mark_price_mode != "trade":
        fetch = getattr(data, "mark_bars", None)
        mark_series = fetch(cfg.inst, cfg.start, cfg.end) if fetch else None
        if preflight:
            check_prices(cfg, mark_series or (), "1m", "标记价格")
    marks_by_ts = {}
    if mark_series is not None and len(mark_series):
        _validate(mark_series, cfg.inst, "标记价格")
        marks_by_ts = {b.ts: b for b in mark_series if b.is_closed}
        if any(b.ts not in marks_by_ts for b in minutes):
            raise ValueError("历史标记价格存在缺口；不允许把缺失标记价格替换成成交价")
    elif inst.is_swap and cfg.mark_price_mode == "required":
        raise ValueError("缺少独立的历史标记价格")
    tiers = (
        data.position_tiers(cfg.inst)
        if inst.is_swap and cfg.use_position_tiers and hasattr(data, "position_tiers")
        else []
    )
    broker = (UsdtBacktestBroker if cfg.order_unit == "USDT" else BacktestBroker)(
        {cfg.inst: inst},
        cfg.initial_cash,
        fees=cfg.fees,
        slippage_bps=cfg.slippage_bps,
        participation_cap=cfg.participation_cap,
        leverage=cfg.leverage,
        maintenance_margin_ratio=cfg.maintenance_margin_ratio,
        tiers={cfg.inst: tiers},
        allow_liquidation=cfg.allow_liquidation,
    )
    fundings = (
        normalize_funding(
            f for f in data.funding(cfg.inst, cfg.start, cfg.end) if cfg.start <= f.ts < cfg.end
        )
        if inst.is_swap and cfg.include_funding
        else []
    )
    if preflight:
        check_funding(data, cfg, fundings)
    if cfg.mark_price_mode == "required" and any(f.ts.second or f.ts.microsecond for f in fundings):
        raise ValueError("资金费结算时刻不在分钟边界，当前历史粒度无法严格定价")
    ctx = Context(broker)
    ctx._set_now(cfg.start, cfg.initial_cash)
    strategy.on_start(ctx)
    curve = []
    fidx = approximations = signal_count = 0
    coverage_end = cfg.start
    last_mark = (marks_by_ts.get(minutes[0].ts) or minutes[0]).open
    liquidated = False
    simulation_started = perf_counter()
    gap_at = {g[3]: g for g in gaps}
    for index, bar in enumerate(minutes):
        end = shift_open(bar.ts, "1m")
        mb = marks_by_ts.get(bar.ts)
        mark = mb.open if mb else bar.open
        broker._event_mark = mark
        broker._event_trade = bar.open
        broker._matching_phase = "open"
        coverage_end = bar.ts
        ctx._set_now(bar.ts, broker.equity({cfg.inst: mark}))

        def notify(fill):
            phase = getattr(broker, "_matching_phase", "open")
            activation = bar.ts if phase == "open" else end
            ctx._set_now(
                fill.ts, broker.equity({cfg.inst: broker._event_mark}), activate_at=activation
            )
            record_fill(ctx, fill)
            strategy.on_fill(ctx, fill)

        def settle(funding, price, approximate=False):
            nonlocal approximations
            approximations += int(approximate and bool(broker.position(cfg.inst).sz))
            broker._event_mark = price
            broker._event_trade = bar.open
            paid = broker.apply_funding(cfg.inst, funding.rate, price)
            # Funding callbacks cannot create a fill before settlement.
            ctx._set_now(
                funding.ts,
                broker.equity({cfg.inst: price}),
                activate_at=bar.ts if funding.ts == bar.ts else end,
            )
            if paid:
                record("funding", funding.ts, inst=cfg.inst, rate=funding.rate,
                       payment=paid, price=price, cash=broker.cash)
            strategy.on_funding(ctx, funding.rate, paid)
            broker.check_liquidation(
                {cfg.inst: price}, funding.ts, execution_prices={cfg.inst: bar.open}, on_fill=notify
            )

        try:
            while fidx < len(fundings) and fundings[fidx].ts <= bar.ts:
                f = fundings[fidx]
                fidx += 1
                if f.ts < bar.ts and cfg.mark_price_mode == "required":
                    raise ValueError("资金费时点缺少对应成交/标记分钟")
                settle(f, mark if f.ts == bar.ts else last_mark, f.ts != bar.ts)
            broker._event_mark = mark
            ctx._set_now(bar.ts, broker.equity({cfg.inst: mark}), activate_at=bar.ts)
            broker.check_liquidation(
                {cfg.inst: mark}, bar.ts, execution_prices={cfg.inst: bar.open}, on_fill=notify
            )
            broker.process_bar(cfg.inst, bar, mark_bar=mb, chronological=True, on_fill=notify)
            while fidx < len(fundings) and fundings[fidx].ts < end:
                f = fundings[fidx]
                fidx += 1
                settle(f, mark, True)
            last_mark = mb.close if mb else bar.close
            broker._event_mark = last_mark
            coverage_end = end
            broker.check_liquidation(
                {cfg.inst: last_mark},
                bar.ts,
                execution_prices={cfg.inst: bar.close},
                on_fill=notify,
            )
        except Liquidation:
            liquidated = True
            last_mark = broker._event_mark
            # Intraminute liquidation has minute precision; do not invent a tick time.
            coverage_end = end if broker._matching_phase == "intrabar" else bar.ts
        eq = broker.equity({cfg.inst: last_mark})
        curve.append(
            EquityPoint(
                bar.ts,
                eq,
                broker.cash,
                broker.position(cfg.inst).sz,
                broker._event_trade if liquidated else bar.close,
            )
        )
        if liquidated:
            break
        ctx._set_now(bar.ts, eq, activate_at=end)
        if index in gap_at:
            s, e, n, _ = gap_at[index]
            strategy.on_data_gap(ctx, s, e, n)
        signal = signals.get(end)
        if signal is not None:
            signal_count += 1
            # now remains the strategy bar identifier; activation uses its actual close.
            ctx._set_now(signal.ts, eq, activate_at=end)
            strategy.on_bar(ctx, signal)
    ctx._set_now(coverage_end, curve[-1].equity, activate_at=coverage_end)
    strategy.on_end(ctx)
    for order in [*broker.orders.values(), *broker.rejected]:
        record_order(order)
    result = BacktestResult(
        cfg,
        curve,
        broker.fills,
        broker.rejected,
        gaps,
        liquidated,
        data_summary={
            "bars": sum(b.ts <= curve[-1].ts for b in signals.values()),
            "signal_bars": signal_count,
            "available_bars": len(signals),
            "execution_bars": len(curve),
            "equity_points": len(curve),
            "first_ts": int(curve[0].ts.timestamp()),
            "last_ts": int(curve[-1].ts.timestamp()),
            "skipped": len(raw) - len(minutes),
            "funding_records": fidx,
            "available_funding_records": len(fundings),
            "tier_records": len(tiers),
            "funding_price_approximations": approximations,
            "coverage_end": int(coverage_end.timestamp()),
            "execution_timeframe": "1m",
            "equity_timeframe": "1m",
            "mark_price_source": "historical_mark" if marks_by_ts else "trade_proxy",
            "trade_sha256": _fingerprint(minutes),
            "mark_sha256": _fingerprint(marks_by_ts[b.ts] for b in minutes)
            if marks_by_ts
            else None,
            "mark_bars": len(marks_by_ts),
            "intrabar_path": "open-adverse-favorable-close; synchronized trade/mark segments",
            "intrabar_ambiguities": getattr(broker, "intrabar_ambiguities", 0),
            "fill_time_precision": "minute",
        },
        strategy_source=strategy_source,
        orders=list(broker.orders.values()),
        replay_bars=signal_raw,
    )
    statistics_started = perf_counter()
    result.metrics = compute(
        curve, broker, cfg.initial_cash, _bars_per_year("1m"), coverage_end=coverage_end
    )
    result.timings = {
        "load_ms": (simulation_started - started) * 1000,
        "simulation_ms": (statistics_started - simulation_started) * 1000,
        "statistics_ms": (perf_counter() - statistics_started) * 1000,
        "engine_ms": (perf_counter() - started) * 1000,
    }
    return result
