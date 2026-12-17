"""报告生成阶段的一次性分析；不依赖 pandas，不在撮合循环或界面重绘时计算。"""

from __future__ import annotations

from math import expm1, isfinite, log1p, sqrt

from .metrics import sortino_ratio


def annualize(value, years):
    if value is None or years <= 0 or value < -1:
        return None
    if value == -1:
        return -1.0
    try:
        out = expm1(log1p(value) / years)
        return out if isfinite(out) else None
    except (ValueError, OverflowError):
        return None


def analyze(report):
    points, fills, metrics = report["equity"], report["fills"], report["metrics"]
    if not points:
        return {}
    from datetime import datetime, timezone

    from .timeframes import periods_per_year, shift_open

    timeframe = report.get("data", {}).get("equity_timeframe", report["config"]["timeframe"])
    last = datetime.fromtimestamp(points[-1]["ts"], timezone.utc)
    step = (shift_open(last, timeframe) - last).total_seconds()
    paper_interval = report.get("data", {}).get("equity_interval_seconds") if report.get("data", {}).get("mode") == "paper" else None
    if paper_interval is not None:
        step = 0  # 实时曲线到当前快照为止，不追加一根未来 K 线。
    initial = float(metrics["initial_cash"])
    years = (points[-1]["ts"] - points[0]["ts"] + step) / (365 * 86400)
    coverage_end = report.get("data", {}).get("coverage_end")
    if coverage_end is not None and paper_interval is None:
        years = (coverage_end - points[0]["ts"]) / (365 * 86400)
    prices = [float(p["price"]) if p.get("price") is not None else None for p in points]
    benchmark = bool(prices) and all(p is not None and p > 0 and isfinite(p) for p in prices)
    first_price = prices[0] if benchmark else None
    # 两个已支持的显示时区各做一次日结，切换时区不需要重新扫描逐分钟明细。
    daily_indices = {offset: {} for offset in (0, 28800)}
    prev_equity, prev_price = None, None
    count = 0
    downside_sum = return_sum = 0.0
    return_count = 0
    mean_s = mean_b = var_b = covariance = mean_active = var_active = 0.0
    for i, p in enumerate(points):
        equity = float(p["equity"])
        price = prices[i]
        if prev_equity is not None and prev_equity > 0:
            s = equity / prev_equity - 1
            return_count += 1
            return_sum += s
            downside_sum += min(s, 0.0) ** 2
        if prev_equity is not None and prev_equity > 0 and benchmark:
            b = price / prev_price - 1
            # Welford 协方差，避免先创建逐根收益矩阵。
            count += 1
            ds, db = s - mean_s, b - mean_b
            mean_s += ds / count
            mean_b += db / count
            covariance += ds * (b - mean_b)
            var_b += db * (b - mean_b)
            active = s - b
            da = active - mean_active
            mean_active += da / count
            var_active += da * (active - mean_active)
        prev_equity, prev_price = equity, price
        for offset, indices in daily_indices.items():
            day = (p["ts"] + offset) // 86400 * 86400 - offset
            indices[day] = i
    daily = {
        offset: [
            dict(
                ts=day,
                equity=float(points[i]["equity"]),
                cash=float(points[i]["cash"]),
                position=float(points[i]["position"]),
                price=prices[i],
                fills=0,
                fees=0.0,
                realized_pnl=0.0,
            )
            for day, i in indices.items()
        ]
        for offset, indices in daily_indices.items()
    }
    for offset, rows in daily.items():
        by_day = {row["ts"]: row for row in rows}
        for fill in fills:
            day = (fill["ts"] + offset) // 86400 * 86400 - offset
            if day in by_day:
                row = by_day[day]
                row["fills"] += 1
                row["fees"] += float(fill["fee"])
                row["realized_pnl"] += float(fill["realized_pnl"])
        previous, previous_price = initial, first_price
        for row in rows:
            row["pnl"] = row["equity"] - previous
            row["return"] = row["equity"] / previous - 1 if previous > 0 else None
            row["benchmark_return"] = (
                row["price"] / previous_price - 1 if benchmark and previous_price else None
            )
            previous, previous_price = row["equity"], row["price"]
    annual_factor = 365 * 86400 / paper_interval if paper_interval else periods_per_year(timeframe)
    beta = covariance / var_b if count >= 2 and var_b > 1e-20 else None
    alpha = annualize(mean_s - beta * mean_b, 1 / annual_factor) if beta is not None else None
    tracking_error = sqrt(max(var_active, 0) / (count - 1) * annual_factor) if count >= 2 else None
    information = (
        mean_active * annual_factor / tracking_error
        if tracking_error and tracking_error > 1e-12
        else None
    )
    realized = [float(f["realized_pnl"]) for f in fills]
    wins, losses = sum(v > 0 for v in realized), sum(v < 0 for v in realized)
    avg_win, avg_loss = metrics.get("avg_win"), metrics.get("avg_loss")
    extra = dict(
        annual_return=annualize(metrics["total_return"], years),
        benchmark_return=prices[-1] / first_price - 1 if benchmark else None,
        alpha=alpha,
        beta=beta,
        tracking_error=tracking_error,
        information_ratio=information,
        benchmark_volatility=sqrt(max(var_b, 0) / (count - 1) * annual_factor)
        if count >= 2
        else None,
        payoff_ratio=avg_win / abs(avg_loss) if avg_win is not None and avg_loss else None,
        profit_factor=metrics.get("profit_factor") if losses else None,
        winning_fills=wins,
        losing_fills=losses,
        daily_win_rate=sum((r.get("return") or 0) > 0 for r in daily[0]) / len(daily[0]),
        mean_daily_return=sum(r.get("return") or 0 for r in daily[0]) / len(daily[0]),
        fills=len(fills),
        rejections=len(report["rejections"]),
        sortino=sortino_ratio(return_sum, downside_sum, return_count, annual_factor),
    )
    extra["excess_return"] = (
        metrics["total_return"] - extra["benchmark_return"] if benchmark else None
    )
    return dict(
        metrics=extra,
        daily_utc=daily[0],
        daily_beijing=daily[28800],
        benchmark_start_price=first_price,
        benchmark_label="标的价格（无杠杆、不计费用）" if benchmark else None,
    )


def sample_equity(points, buckets=180):
    """保留净值、价格基准、超额和回撤的极值；概览最多 9 × buckets 个点。"""
    if len(points) <= buckets * 9:
        return points
    size = (len(points) + buckets - 1) // buckets
    result = []
    initial = float(points[0]["equity"])
    first_price = float(points[0]["price"]) if points[0].get("price") else None
    for start in range(0, len(points), size):
        group = points[start : start + size]
        keys = [0] * 9
        lo_eq = lo_price = lo_excess = float("inf")
        hi_eq = hi_price = hi_excess = float("-inf")
        hi_dd = -1.0
        for i, p in enumerate(group):
            value = float(p["equity"])
            price = float(p["price"]) if p.get("price") else 0
            excess = value / initial - price / first_price if initial and first_price else 0
            if value < lo_eq:
                lo_eq, keys[1] = value, i
            if value > hi_eq:
                hi_eq, keys[2] = value, i
            if p["drawdown"] > hi_dd:
                hi_dd, keys[3] = p["drawdown"], i
            if price < lo_price:
                lo_price, keys[4] = price, i
            if price > hi_price:
                hi_price, keys[5] = price, i
            if excess < lo_excess:
                lo_excess, keys[6] = excess, i
            if excess > hi_excess:
                hi_excess, keys[7] = excess, i
        keys[8] = len(group) - 1
        result.extend(group[i] for i in sorted(set(keys)))
    return result
