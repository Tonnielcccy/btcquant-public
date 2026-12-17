"""常用技术指标（纯 Python，无第三方依赖）。

设计取舍：
  * **返回与输入等长的列表**，warm-up 段是 `None`。这样可以直接按 K 线下标
    对齐，不会出现"指标比 K 线短一截"的错位。
  * 指标是统计量，内部用 float；回测记账仍然是 `Decimal`（见 `metrics.py`）。
    研究 Notebook 需要 pandas 时用 `BarSeries.to_pandas()`，不必经过这里。
  * 所有函数对输入做有限性检查：`NaN` / `inf` 直接报错，不让脏数据悄悄传播。

用法：
    closes = [b.close for b in bars]
    ma20 = sma(closes, 20)
    upper = bollinger(closes, 20)[1]
"""

from __future__ import annotations

import math
from decimal import Decimal
from typing import Sequence

Number = float | int | Decimal


def _floats(values: Sequence[Number], name: str = "values") -> list[float]:
    out: list[float] = []
    for index, value in enumerate(values):
        try:
            number = float(value)
        except (TypeError, ValueError) as exc:
            raise ValueError(f"{name}[{index}] 不是数字：{value!r}") from exc
        if not math.isfinite(number):
            raise ValueError(f"{name}[{index}] 不是有限数：{value!r}")
        out.append(number)
    return out


def _check_period(period: int) -> int:
    if not isinstance(period, int) or isinstance(period, bool) or period < 1:
        raise ValueError(f"period 必须是正整数，收到 {period!r}")
    return period


def sma(values: Sequence[Number], period: int) -> list[float | None]:
    """简单移动平均。"""
    period = _check_period(period)
    data = _floats(values)
    out: list[float | None] = [None] * len(data)
    if len(data) < period:
        return out
    window = sum(data[:period])
    out[period - 1] = window / period
    for i in range(period, len(data)):
        window += data[i] - data[i - period]
        out[i] = window / period
    return out


def ema(values: Sequence[Number], period: int) -> list[float | None]:
    """指数移动平均：用前 `period` 个值的 SMA 做种子，之后按 2/(period+1) 平滑。"""
    period = _check_period(period)
    data = _floats(values)
    out: list[float | None] = [None] * len(data)
    if len(data) < period:
        return out
    seed = sum(data[:period]) / period
    out[period - 1] = seed
    alpha = 2.0 / (period + 1)
    previous = seed
    for i in range(period, len(data)):
        previous = data[i] * alpha + previous * (1.0 - alpha)
        out[i] = previous
    return out


def stdev(
    values: Sequence[Number], period: int, *, ddof: int = 0
) -> list[float | None]:
    """滚动标准差。`ddof=0` 是总体标准差（与 `statistics.pstdev` 一致）。"""
    period = _check_period(period)
    if not isinstance(ddof, int) or isinstance(ddof, bool) or ddof < 0 or ddof >= period:
        raise ValueError("ddof 必须在 [0, period) 内")
    data = _floats(values)
    out: list[float | None] = [None] * len(data)
    for i in range(period - 1, len(data)):
        window = data[i - period + 1 : i + 1]
        mean = sum(window) / period
        variance = sum((v - mean) ** 2 for v in window) / (period - ddof)
        out[i] = math.sqrt(variance)
    return out


def returns(values: Sequence[Number], *, log: bool = False) -> list[float | None]:
    """逐点收益率；第一个点是 `None`。零价格直接报错。"""
    data = _floats(values)
    out: list[float | None] = [None] * len(data)
    for i in range(1, len(data)):
        previous = data[i - 1]
        if previous == 0:
            raise ValueError(f"values[{i - 1}] 为 0，无法计算收益率")
        ratio = data[i] / previous
        out[i] = math.log(ratio) if log else ratio - 1.0
    return out


def rsi(values: Sequence[Number], period: int = 14) -> list[float | None]:
    """Wilder RSI。序列全涨时返回 100，全平返回 50。"""
    period = _check_period(period)
    data = _floats(values)
    out: list[float | None] = [None] * len(data)
    if len(data) <= period:
        return out

    gains = 0.0
    losses = 0.0
    for i in range(1, period + 1):
        change = data[i] - data[i - 1]
        if change > 0:
            gains += change
        else:
            losses -= change
    avg_gain = gains / period
    avg_loss = losses / period

    def value(gain: float, loss: float) -> float:
        if loss == 0:
            return 100.0 if gain > 0 else 50.0
        rs = gain / loss
        return 100.0 - 100.0 / (1.0 + rs)

    out[period] = value(avg_gain, avg_loss)
    for i in range(period + 1, len(data)):
        change = data[i] - data[i - 1]
        gain = max(change, 0.0)
        loss = max(-change, 0.0)
        avg_gain = (avg_gain * (period - 1) + gain) / period
        avg_loss = (avg_loss * (period - 1) + loss) / period
        out[i] = value(avg_gain, avg_loss)
    return out


def true_range(
    highs: Sequence[Number], lows: Sequence[Number], closes: Sequence[Number]
) -> list[float]:
    """真实波幅：`max(h-l, |h-prev_c|, |l-prev_c|)`，第一根用 `h-l`。"""
    high = _floats(highs, "highs")
    low = _floats(lows, "lows")
    close = _floats(closes, "closes")
    if not (len(high) == len(low) == len(close)):
        raise ValueError("highs/lows/closes 长度必须一致")
    out: list[float] = []
    for i in range(len(high)):
        if high[i] < low[i]:
            raise ValueError(f"highs[{i}] < lows[{i}]")
        if i == 0:
            out.append(high[i] - low[i])
        else:
            out.append(
                max(
                    high[i] - low[i],
                    abs(high[i] - close[i - 1]),
                    abs(low[i] - close[i - 1]),
                )
            )
    return out


def atr(
    highs: Sequence[Number],
    lows: Sequence[Number],
    closes: Sequence[Number],
    period: int = 14,
) -> list[float | None]:
    """Wilder ATR。`period-1` 之前是 `None`。"""
    period = _check_period(period)
    ranges = true_range(highs, lows, closes)
    out: list[float | None] = [None] * len(ranges)
    if len(ranges) < period:
        return out
    previous = sum(ranges[:period]) / period
    out[period - 1] = previous
    for i in range(period, len(ranges)):
        previous = (previous * (period - 1) + ranges[i]) / period
        out[i] = previous
    return out


def bollinger(
    values: Sequence[Number], period: int = 20, k: float = 2.0
) -> tuple[list[float | None], list[float | None], list[float | None]]:
    """布林带：`(中轨, 上轨, 下轨)`，总体标准差。"""
    period = _check_period(period)
    if not math.isfinite(k) or k <= 0:
        raise ValueError("k 必须是正的有限数")
    middle = sma(values, period)
    deviation = stdev(values, period)
    upper: list[float | None] = []
    lower: list[float | None] = []
    for mid, dev in zip(middle, deviation):
        if mid is None or dev is None:
            upper.append(None)
            lower.append(None)
        else:
            upper.append(mid + k * dev)
            lower.append(mid - k * dev)
    return middle, upper, lower


def macd(
    values: Sequence[Number],
    fast: int = 12,
    slow: int = 26,
    signal: int = 9,
) -> tuple[list[float | None], list[float | None], list[float | None]]:
    """MACD：`(DIF, DEA, 柱)`；柱 = (DIF - DEA) * 2（国内画图惯例）。"""
    if fast >= slow:
        raise ValueError("fast 必须小于 slow")
    _check_period(fast)
    _check_period(slow)
    _check_period(signal)

    fast_line = ema(values, fast)
    slow_line = ema(values, slow)
    dif: list[float | None] = [
        None if f is None or s is None else f - s
        for f, s in zip(fast_line, slow_line)
    ]

    compact = [(i, value) for i, value in enumerate(dif) if value is not None]
    dea: list[float | None] = [None] * len(dif)
    if len(compact) >= signal:
        smoothed = ema([value for _, value in compact], signal)
        for (index, _), value in zip(compact, smoothed):
            dea[index] = value

    histogram: list[float | None] = [
        None if d is None or e is None else (d - e) * 2.0
        for d, e in zip(dif, dea)
    ]
    return dif, dea, histogram


__all__ = [
    "atr",
    "bollinger",
    "ema",
    "macd",
    "returns",
    "rsi",
    "sma",
    "stdev",
    "true_range",
]
