"""绩效指标与文本报告。

只有在这里才把 `Decimal` 转 `float`——指标本来就是统计量，
而钱不能有误差。反过来做（全程 float，最后四舍五入）就等着对不上账。
"""

from __future__ import annotations

from datetime import datetime
from decimal import Decimal
from math import expm1, isfinite, log1p, sqrt

ZERO = Decimal(0)


def _annualize(value: float, years: float) -> float | None:
    """把区间收益复合年化；与 `result_analysis` 的口径保持一致。"""
    if years <= 0 or value < -1.0:
        return None
    if value == -1.0:
        return -1.0
    try:
        out = expm1(log1p(value) / years)
    except (ValueError, OverflowError):
        return None
    return out if isfinite(out) else None


def _finite_or_none(value: float | None) -> float | None:
    if value is None or not isfinite(value):
        return None
    return value


def sortino_ratio(
    return_sum: float, downside_sum: float, count: int, annual_factor: float
) -> float | None:
    """目标收益为 0，全部有效逐根收益共同构成下行偏差的分母。

    SDK 与报告共用此口径；少于两个收益样本或无下行偏差时无定义。
    """
    if count < 2 or downside_sum <= 0 or annual_factor <= 0:
        return None
    return _finite_or_none(return_sum / count / sqrt(downside_sum / count) * sqrt(annual_factor))


def compute(
    equity_points: list,
    broker,
    initial_cash: Decimal,
    bars_per_year: float,
    *,
    coverage_end: datetime | None = None,
) -> dict:
    """把净值曲线与成交汇总成一组可直接 JSON 序列化的指标。

    金额在成交层面仍是 Decimal；只有统计量在这里转 float——指标本来就是
    统计量，而钱不能有误差。所有浮点值都保证有限（不会出现 NaN/Infinity），
    因为报告的 `json.dumps(..., allow_nan=False)` 不允许它们。

    相对指标（`benchmark_return` / `alpha` / `beta` / `tracking_error` 等）
    需要净值点带 `price`；缺少价格时这些键为 `None`，结构保持稳定。
    `profit_factor` 在没有亏损成交时为 `None`（数学上是 ∞）；`avg_loss`
    保留负号，正数幅度用 `avg_loss_abs`。
    """
    if not equity_points:
        return {"note": "没有净值点"}

    eq = [float(p.equity) for p in equity_points]
    initial = float(initial_cash)
    final = eq[-1]
    total_return = (final / initial - 1.0) if initial else 0.0

    # 逐根收益率
    rets = []
    for i in range(1, len(eq)):
        prev = eq[i - 1]
        if prev > 0:
            rets.append(eq[i] / prev - 1.0)

    # 基准（标的价格）与相对指标。没有 price 字段（或价格非正）时全部留空，
    # 这样自定义数据源/单元测试不需要伪造价格也能拿到一致的结构。
    prices = [
        float(p.price) if getattr(p, "price", None) is not None else None
        for p in equity_points
    ]
    benchmark_return = benchmark_volatility = excess_return = None
    alpha = beta = tracking_error = information_ratio = None
    if len(prices) == len(eq) and all(
        p is not None and p > 0.0 and isfinite(p) for p in prices
    ):
        benchmark_return = prices[-1] / prices[0] - 1.0
        excess_return = total_return - benchmark_return
        bench_rets = [prices[i] / prices[i - 1] - 1.0 for i in range(1, len(prices))]
        if len(bench_rets) > 1:
            bmean = sum(bench_rets) / len(bench_rets)
            bvar = sum((r - bmean) ** 2 for r in bench_rets) / (len(bench_rets) - 1)
            benchmark_volatility = sqrt(bvar) * sqrt(bars_per_year)

        pairs = []
        for i in range(1, len(eq)):
            prev = eq[i - 1]
            if prev != 0 and prices[i - 1]:
                pairs.append((eq[i] / prev - 1.0, prices[i] / prices[i - 1] - 1.0))
        if len(pairs) > 1:
            smean = sum(s for s, _ in pairs) / len(pairs)
            pmean = sum(b for _, b in pairs) / len(pairs)
            pvar = sum((b - pmean) ** 2 for _, b in pairs) / (len(pairs) - 1)
            cov = sum((s - smean) * (b - pmean) for s, b in pairs) / (len(pairs) - 1)
            if pvar > 1e-20:
                beta = cov / pvar
                alpha = _annualize(smean - beta * pmean, 1.0 / bars_per_year)
            active_var = (
                sum(((s - b) - (smean - pmean)) ** 2 for s, b in pairs)
                / (len(pairs) - 1)
            )
            tracking_error = sqrt(active_var) * sqrt(bars_per_year)
            if tracking_error > 1e-12:
                information_ratio = (smean - pmean) * bars_per_year / tracking_error

    benchmark_return = _finite_or_none(benchmark_return)
    benchmark_volatility = _finite_or_none(benchmark_volatility)
    excess_return = _finite_or_none(excess_return)
    alpha = _finite_or_none(alpha)
    beta = _finite_or_none(beta)
    tracking_error = _finite_or_none(tracking_error)
    information_ratio = _finite_or_none(information_ratio)

    # 最大回撤
    peak = initial
    mdd = 0.0
    mdd_start = mdd_end = 0
    peak_idx = 0
    for i, v in enumerate(eq):
        if v > peak:
            peak = v
            peak_idx = i
        dd = (peak - v) / peak if peak else 0.0
        if dd > mdd:
            mdd = dd
            mdd_start, mdd_end = peak_idx, i

    # 最长水下时间（从创新高到回到前高的最大 K 线根数）
    longest_dd = 0
    underwater_since: int | None = None
    running_peak = initial
    for i, v in enumerate(eq):
        if v >= running_peak:
            running_peak = v
            underwater_since = None
        else:
            if underwater_since is None:
                underwater_since = i
            longest_dd = max(longest_dd, i - underwater_since + 1)

    # 夏普 / 索提诺 / 年化波动
    sharpe = 0.0
    sortino = sortino_ratio(
        sum(rets), sum(min(r, 0.0) ** 2 for r in rets), len(rets), bars_per_year
    )
    volatility = 0.0
    if len(rets) >= 2:
        mean = sum(rets) / len(rets)
        var = sum((r - mean) ** 2 for r in rets) / (len(rets) - 1)
        std = sqrt(var)
        if std > 0:
            sharpe = mean / std * sqrt(bars_per_year)
            volatility = std * sqrt(bars_per_year)

    # 持仓占比
    exposed = sum(1 for p in equity_points if p.position != 0)
    exposure = exposed / len(equity_points) if equity_points else 0.0

    fills = broker.fills
    realized = [f.realized_pnl for f in fills]
    wins = [r for r in realized if r > 0]
    losses = [r for r in realized if r < 0]
    closed = len(wins) + len(losses)
    gross_profit = float(sum(wins, Decimal(0)))
    gross_loss = float(-sum(losses, Decimal(0)))
    if gross_loss > 0:
        profit_factor = gross_profit / gross_loss
    elif gross_profit > 0:
        # 没有亏损成交时盈利因子在数学上无定义（∞）；返回 None，避免被误读成 0。
        profit_factor = None
    else:
        profit_factor = 0.0
    avg_win = gross_profit / len(wins) if wins else 0.0
    # `avg_loss` 保留负号（与成交已实现盈亏同号）；需要正数幅度时用 `avg_loss_abs`。
    avg_loss = -gross_loss / len(losses) if losses else 0.0
    avg_loss_abs = gross_loss / len(losses) if losses else 0.0
    expectancy = (gross_profit - gross_loss) / closed if closed else 0.0

    streak = 0
    max_loss_streak = 0
    for r in realized:
        if r < 0:
            streak += 1
            max_loss_streak = max(max_loss_streak, streak)
        elif r > 0:
            streak = 0

    days = (equity_points[-1].ts - equity_points[0].ts).total_seconds() / 86400
    step_days = 365.0 / bars_per_year if bars_per_year > 0 else 0.0
    covered_days = ((coverage_end - equity_points[0].ts).total_seconds() / 86400
                    if coverage_end is not None else days + step_days)
    trades_per_day = closed / covered_days if covered_days > 0 else 0.0
    years = covered_days / 365.0
    annual_return = _annualize(total_return, years) if years > 0 else None
    annual_return = _finite_or_none(annual_return)
    calmar = _finite_or_none(annual_return / mdd) if mdd > 0 and annual_return is not None else None

    return {
        "initial_cash": initial,
        "final_equity": final,
        "total_return": total_return,
        "annual_return": annual_return,
        "max_drawdown": mdd,
        "mdd_start": equity_points[mdd_start].ts.isoformat() if mdd_start < len(equity_points) else "",
        "mdd_end": equity_points[mdd_end].ts.isoformat() if mdd_end < len(equity_points) else "",
        "sharpe": sharpe,
        "sortino": sortino,
        "volatility": volatility,
        "calmar": calmar,
        "longest_drawdown_bars": longest_dd,
        "bars": len(eq),
        "exposure": exposure,
        "fills": len(fills),
        "closed_trades": closed,
        "win_rate": (len(wins) / closed) if closed else 0.0,
        "profit_factor": profit_factor,
        "gross_profit": gross_profit,
        "gross_loss": gross_loss,
        "avg_win": avg_win,
        "avg_loss": avg_loss,
        "avg_loss_abs": avg_loss_abs,
        "expectancy": expectancy,
        "max_consecutive_losses": max_loss_streak,
        "trades_per_day": trades_per_day,
        "best_bar": max(rets) if rets else 0.0,
        "worst_bar": min(rets) if rets else 0.0,
        "benchmark_return": benchmark_return,
        "benchmark_volatility": benchmark_volatility,
        "excess_return": excess_return,
        "alpha": alpha,
        "beta": beta,
        "tracking_error": tracking_error,
        "information_ratio": information_ratio,
        "fees": float(broker.fees_paid),
        "funding": float(broker.funding_paid),
        "turnover": float(broker.turnover),
        "realized_pnl": float(broker.realized_pnl),
        "rejected": len(broker.rejected),
        "liquidated": bool(getattr(broker, "liquidated", False)),
        "short_sample": covered_days < 7,
        "return_on_turnover": (total_return / (float(broker.turnover) / initial))
        if broker.turnover > 0 and initial
        else 0.0,
    }


def render_text(result, title: str = "回测报告") -> str:
    m = result.metrics
    cfg = result.config
    sortino_text = f"{m['sortino']:.3f}" if m.get("sortino") is not None else "—"
    lines = [
        "=" * 62,
        f"{title}",
        "=" * 62,
        f"品种        {cfg.inst}",
        f"区间        {cfg.start:%Y-%m-%d %H:%M} → {cfg.end:%Y-%m-%d %H:%M} UTC",
        f"周期        {cfg.timeframe}（{m.get('bars', 0)} 根）",
        f"初始资金    {m.get('initial_cash', 0):,.2f}",
        f"期末权益    {m.get('final_equity', 0):,.2f}",
        "-" * 62,
        f"总收益      {m.get('total_return', 0):+.4%}",
        f"最大回撤    {m.get('max_drawdown', 0):.4%}"
        f"   ({m.get('mdd_start', '')[:16]} → {m.get('mdd_end', '')[:16]})",
        f"夏普        {m.get('sharpe', 0):.3f}",
        f"索提诺      {sortino_text}",
        f"持仓占比    {m.get('exposure', 0):.2%}",
        "-" * 62,
        f"成交笔数    {m.get('fills', 0)}",
        f"平仓次数    {m.get('closed_trades', 0)}   胜率 {m.get('win_rate', 0):.2%}",
        f"手续费      {m.get('fees', 0):,.2f}",
        f"资金费率    {m.get('funding', 0):,.2f}   (正=付出)",
        f"成交额      {m.get('turnover', 0):,.2f}",
        f"拒单        {m.get('rejected', 0)}",
    ]
    if result.gaps:
        lines.append("-" * 62)
        lines.append(f"数据缺口    {len(result.gaps)} 处 —— 回测结果不可信，先补数据")
        for s, e, n, _ in result.gaps[:5]:
            lines.append(f"            {s:%m-%d %H:%M} → {e:%m-%d %H:%M}  缺 {n} 根")
    if m.get("short_sample"):
        lines.append("-" * 62)
        lines.append("样本不足 7 天，夏普/索提诺是年化外推，**不要当真**；")
        lines.append("            判断策略只看「扣费后是否还有边际」，见总收益与手续费对比。")
    if result.liquidated:
        lines.append("-" * 62)
        lines.append("** 触发强平，会话终止 **")
    lines.append("=" * 62)
    return "\n".join(lines)
