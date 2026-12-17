"""指标：数值、warm-up 对齐与输入校验。"""

import math
from decimal import Decimal

import pytest

from btcquant.indicators import (
    atr,
    bollinger,
    ema,
    macd,
    returns,
    rsi,
    sma,
    stdev,
    true_range,
)


def test_sma_and_ema_warmup_is_none_aligned():
    assert sma([1, 2, 3, 4], 2) == [None, 1.5, 2.5, 3.5]
    assert ema([1, 2, 3, 4], 2) == [None, 1.5, 2.5, 3.5]
    assert sma([1, 2], 3) == [None, None]
    # Decimal 输入按 float 处理，不抛 TypeError
    assert sma([Decimal("1"), Decimal("2")], 2) == [None, 1.5]


def test_stdev_uses_population_by_default():
    assert stdev([1, 2, 3], 2) == [None, 0.5, 0.5]
    assert stdev([1, 2, 3], 2, ddof=1)[1] == pytest.approx(math.sqrt(0.5))
    with pytest.raises(ValueError, match="ddof"):
        stdev([1, 2, 3], 2, ddof=2)


def test_rsi_handles_up_down_and_flat_series():
    up = list(range(1, 40))
    down = list(range(40, 1, -1))
    flat = [5] * 40
    assert rsi(up, 14)[-1] == pytest.approx(100.0)
    assert rsi(down, 14)[-1] == pytest.approx(0.0)
    assert rsi(flat, 14)[-1] == pytest.approx(50.0)
    assert rsi(up, 14)[:14] == [None] * 14


def test_true_range_and_atr_with_gaps():
    highs = [2, 3, 5]
    lows = [0, 1, 4]
    closes = [1, 2, 4.5]
    assert true_range(highs, lows, closes) == [2, 2, 3]
    assert atr(highs, lows, closes, 2) == [None, 2, 2.5]


def test_bollinger_band_geometry():
    middle, upper, lower = bollinger([1, 2, 3], 3, 2.0)
    deviation = math.sqrt(2 / 3)
    assert middle == [None, None, 2.0]
    assert upper[2] == pytest.approx(2.0 + 2 * deviation)
    assert lower[2] == pytest.approx(2.0 - 2 * deviation)
    with pytest.raises(ValueError):
        bollinger([1, 2, 3], 3, 0)


def test_macd_alignment_and_relationship():
    values = [100 + i * 0.5 for i in range(80)]
    dif, dea, hist = macd(values, fast=12, slow=26, signal=9)
    assert len(dif) == len(dea) == len(hist) == len(values)
    assert dif[:25] == [None] * 25
    assert dif[25] is not None
    assert dea[33] is not None and dea[32] is None
    for d, e, h in zip(dif, dea, hist):
        if d is None or e is None:
            assert h is None
        else:
            assert h == pytest.approx((d - e) * 2)
    with pytest.raises(ValueError, match="fast"):
        macd(values, fast=30, slow=26)


def test_returns_simple_and_log():
    assert returns([1, 2, 4]) == [None, 1.0, 1.0]
    assert returns([1, 2], log=True)[1] == pytest.approx(math.log(2))
    with pytest.raises(ValueError, match="无法计算收益率"):
        returns([0, 1])


@pytest.mark.parametrize("bad", [float("nan"), float("inf")])
def test_non_finite_input_is_rejected(bad):
    with pytest.raises(ValueError, match="有限数"):
        sma([1, bad], 2)


def test_period_and_length_validation():
    with pytest.raises(ValueError, match="period"):
        sma([1, 2], 0)
    with pytest.raises(ValueError, match="长度必须一致"):
        true_range([1, 2], [1], [1, 2])
    with pytest.raises(ValueError, match="highs"):
        true_range([1], [2], [1])
