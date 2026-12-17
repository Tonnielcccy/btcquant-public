"""撮合规则测试（文档 §5）。这些是最容易写错、写错又最不容易发现的地方。"""

from dataclasses import replace
from datetime import datetime, timedelta, timezone

import pytest
from conftest import D, spot_instrument, swap_instrument

from btcquant.broker import (
    BacktestBroker,
    Liquidation,
    OrderStatus,
    OrderType,
    Request,
    Side,
)
from btcquant.data import Bar

UTC = timezone.utc
T = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)


def bar(ts_offset=0, o="100", h="101", l="99", c="100", vol="10000"):
    return Bar(
        ts=T + timedelta(minutes=ts_offset),
        open=D(o),
        high=D(h),
        low=D(l),
        close=D(c),
        vol=D(vol),
        is_closed=True,
    )


def make(inst=None, cash="10000", **kw):
    inst = inst or swap_instrument()
    b = BacktestBroker({inst.inst_id: inst}, D(cash), **kw)
    return b, inst


# --------------------------------------------------------------------- 时序


def test_market_order_fills_next_bar_not_same_bar():
    """核心：t 收盘下的单，只能在 t+1 成交。"""
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("1")), T)

    fills_now = b.process_bar(inst.inst_id, bar(0))
    assert fills_now == [], "不能在提交当根就成交"

    fills_next = b.process_bar(inst.inst_id, bar(1, o="100", h="102", l="98", c="101"))
    assert len(fills_next) == 1
    # 成交价是下一根的开盘价（含滑点），不是当前收盘价
    assert fills_next[0].px == pytest.approx(D("100") * D("1.0001"), abs=D("0.01"))


def test_fill_price_inside_bar_range():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    f = b.process_bar(inst.inst_id, bar(1, o="100", h="100.5", l="99.5", c="100"))[0]
    assert D("99.5") <= f.px <= D("100.5") + D("0.1")


# ------------------------------------------------------------------- 限价单


def test_limit_buy_fills_only_if_low_reaches():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("1"), OrderType.LIMIT, D("90")), T)
    # 价格没跌到 90
    assert b.process_bar(inst.inst_id, bar(1, o="100", h="101", l="95")) == []
    # 跌到 89
    fills = b.process_bar(inst.inst_id, bar(2, o="100", h="101", l="89"))
    assert len(fills) == 1
    assert fills[0].px == D("90")


def test_limit_buy_better_price_on_gap_down():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("1"), OrderType.LIMIT, D("95")), T)
    fills = b.process_bar(inst.inst_id, bar(1, o="90", h="91", l="89", c="90.5"))
    assert fills[0].px == D("90"), "跳空低开时按开盘价成交（对买方更有利）"


def test_limit_order_is_maker_when_not_marketable():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("1"), OrderType.LIMIT, D("90")), T)
    f = b.process_bar(inst.inst_id, bar(1, o="100", h="101", l="89"))[0]
    assert f.liquidity == "maker"


def test_marketable_limit_is_taker():
    b, inst = make()
    # 限价 105 买单，开盘 100 → 立即成交，等同吃单
    b.submit(Request(inst.inst_id, Side.BUY, D("1"), OrderType.LIMIT, D("105")), T)
    f = b.process_bar(inst.inst_id, bar(1, o="100", h="101", l="99"))[0]
    assert f.liquidity == "taker"
    assert f.px == D("100")


# --------------------------------------------------------------------- 手续费


def test_taker_fee_larger_than_maker():
    inst = swap_instrument()
    b1, _ = make(inst)
    b1.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    f1 = b1.process_bar(inst.inst_id, bar(1))[0]

    b2, _ = make(inst)
    b2.submit(Request(inst.inst_id, Side.BUY, D("1"), OrderType.LIMIT, D("90")), T)
    f2 = b2.process_bar(inst.inst_id, bar(1, o="100", h="101", l="85"))[0]

    assert f1.liquidity == "taker" and f2.liquidity == "maker"
    assert f1.fee > f2.fee
    # 合约手续费 = 名义价值 * 费率，名义价值含 ct_val
    notional = D("100") * D("1") * D("0.01")
    assert f1.fee == pytest.approx(notional * D("0.0005"), rel=D("0.01"))


# ----------------------------------------------------------------- 参与率上限


def test_participation_cap_limits_fill_size():
    b, inst = make(participation_cap=D("0.1"))
    b.submit(Request(inst.inst_id, Side.BUY, D("100")), T)
    f = b.process_bar(inst.inst_id, bar(1, vol="50"))[0]
    assert f.sz == D("5"), "成交量 50 张 * 10% = 5 张"
    assert b.orders[f.coid].status == OrderStatus.PARTIALLY_FILLED


def test_zero_volume_bar_does_not_fill():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    assert b.process_bar(inst.inst_id, bar(1, vol="0")) == []


def test_partial_fill_respects_lot_size():
    """参与率上限切过之后，成交量必须还是 lot_sz 的整数倍。

    真实数据上踩过：现货 lot=1e-8，0.1 BTC 被切成 0.013599512（9 位小数），
    下一笔平仓直接因 lot 非法被拒——然后是两万笔连环拒单。
    """
    inst = swap_instrument()
    inst = replace(inst, lot_sz=D("0.01"), min_sz=D("0.01"))
    b = BacktestBroker({inst.inst_id: inst}, D("100000"))
    b.submit(Request(inst.inst_id, Side.BUY, D("100")), T)
    # 成交量 50.5678 * 10% = 5.05678 张 → 必须向下取整到 5.05
    f = b.process_bar(inst.inst_id, bar(1, vol="50.5678"))[0]
    assert f.sz == D("5.05"), f"成交量 {f.sz} 不是 lot_sz 的整数倍"
    assert f.sz % D("0.01") == 0


def test_cap_below_one_lot_does_not_fill():
    inst = swap_instrument()  # lot_sz = 0.01
    b = BacktestBroker({inst.inst_id: inst}, D("100000"))
    b.submit(Request(inst.inst_id, Side.BUY, D("100")), T)
    # 成交量 0.05 * 10% = 0.005 张 < 1 个 lot
    assert b.process_bar(inst.inst_id, bar(1, vol="0.05")) == []


def test_spot_buy_rejected_when_cash_insufficient():
    """现货不能透支：余额不够就拒单，绝不能把现金刷成负数。"""
    inst = spot_instrument()
    b = BacktestBroker({inst.inst_id: inst}, D("100"), slippage_bps=D("0"))
    o = b.submit(Request(inst.inst_id, Side.BUY, D("1")), T)  # 1 BTC @ 100 = 100 + fee
    b.process_bar(inst.inst_id, bar(1, o="100", h="100", l="100", c="100", vol="100000"))
    assert o.status == OrderStatus.REJECTED
    assert "余额不足" in o.reject_reason
    assert b.cash == D("100"), "被拒的单不能动现金"
    assert b.cash >= 0


# --------------------------------------------------------------- reduce_only


def test_reduce_only_without_position_is_rejected():
    b, inst = make()
    o = b.submit(Request(inst.inst_id, Side.SELL, D("1"), reduce_only=True), T)
    b.process_bar(inst.inst_id, bar(1))
    assert o.status == OrderStatus.REJECTED


def test_spot_cannot_short():
    inst = spot_instrument()
    b, _ = make(inst, cash="100000")
    o = b.submit(Request(inst.inst_id, Side.SELL, D("1")), T)
    b.process_bar(inst.inst_id, bar(1))
    assert o.status == OrderStatus.REJECTED


def test_invalid_lot_size_rejected():
    # 单纯测 lot_sz：把 min_sz 调到不会先触发的大小
    inst = swap_instrument()
    inst = replace(inst, min_sz=D("0.001"), lot_sz=D("0.05"))
    b = BacktestBroker({inst.inst_id: inst}, D("10000"))
    o = b.submit(Request(inst.inst_id, Side.BUY, D("0.03")), T)  # 不是 0.05 的整数倍
    assert o.status == OrderStatus.REJECTED
    assert "lot_sz" in o.reject_reason


# ------------------------------------------------------- 止损止盈同根保守处理


def test_stop_loss_wins_over_take_profit_same_bar():
    """同一根 K 线里 SL 与 TP 都触发 → 只认 SL（保守）。"""
    b, inst = make()
    # 先建仓
    b.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    b.process_bar(inst.inst_id, bar(1, o="100", h="101", l="99", c="100"))

    b.submit(Request(inst.inst_id, Side.SELL, D("1"), OrderType.STOP, D("95"), True, "sl"), T + timedelta(minutes=1))
    b.submit(Request(inst.inst_id, Side.SELL, D("1"), OrderType.LIMIT, D("105"), True, "tp"), T + timedelta(minutes=1))

    # 一根又上又下的大 K 线：同时触及 95 和 105
    fills = b.process_bar(inst.inst_id, bar(2, o="100", h="106", l="94", c="100"))
    assert len(fills) == 1
    assert fills[0].tag == "sl"
    assert fills[0].px == D("94.9905"), "止损市价单也需要计入配置的 1bp 不利滑点"
    pos = b.position(inst.inst_id)
    assert pos.sz == 0


# ----------------------------------------------------------------- 资金费率


def test_funding_long_pays_positive_rate():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.BUY, D("10")), T)
    b.process_bar(inst.inst_id, bar(1))
    cash_before = b.cash

    paid = b.apply_funding(inst.inst_id, D("0.0001"), D("100"))
    # 10 张 * 0.01 * 100 = 10 USDT 名义；费率 0.01% → 0.001
    assert paid > 0 and b.cash < cash_before
    assert paid == pytest.approx(D("0.001"), rel=D("0.01"))


def test_funding_short_receives_positive_rate():
    b, inst = make()
    b.submit(Request(inst.inst_id, Side.SELL, D("10")), T)
    b.process_bar(inst.inst_id, bar(1))
    paid = b.apply_funding(inst.inst_id, D("0.0001"), D("100"))
    assert paid < 0, "空头在正费率下收钱"


# --------------------------------------------------------------------- 强平


def test_liquidation_triggered_when_equity_below_maintenance():
    b, inst = make(cash="100", leverage=D("100"))
    b.submit(Request(inst.inst_id, Side.BUY, D("1000")), T)  # 10 倍名义
    b.process_bar(inst.inst_id, bar(1, o="100", h="101", l="99"))

    with pytest.raises(Liquidation):
        b.check_liquidation({inst.inst_id: D("50")}, T + timedelta(minutes=2))
    assert b.liquidated


# ------------------------------------------------------- 保证金阶梯（真实数据）


def test_mmr_follows_position_tier():
    """张数落在哪一档，就用哪一档的 mmr——不是全局固定值。"""
    inst = swap_instrument()
    tiers = {
        inst.inst_id: [
            (D("0"), D("1000"), D("0.004")),
            (D("1000.01"), D("5000"), D("0.005")),
            (D("5000.01"), None, D("0.0075")),
        ]
    }
    b = BacktestBroker({inst.inst_id: inst}, D("10000"), tiers=tiers)
    assert b.mmr_for(inst.inst_id, D("10")) == D("0.004")
    assert b.mmr_for(inst.inst_id, D("1500")) == D("0.005")
    assert b.mmr_for(inst.inst_id, D("99999")) == D("0.0075")
    # 空头也要能查（取绝对值）
    assert b.mmr_for(inst.inst_id, D("-1500")) == D("0.005")


def test_mmr_falls_back_without_tiers():
    b, inst = make(maintenance_margin_ratio=D("0.006"))
    assert b.mmr_for(inst.inst_id, D("10")) == D("0.006")


def test_higher_tier_means_liquidation_further_away():
    """同样 20 倍杠杆，大仓位档位更高 → 维持保证金更高 → 更早被强平。"""
    inst = swap_instrument()

    def equity_at_which_liquidated(sz, tiers):
        b = BacktestBroker({inst.inst_id: inst}, D("1000"), leverage=D("20"), tiers=tiers)
        b.submit(Request(inst.inst_id, Side.BUY, sz), T)
        b.process_bar(inst.inst_id, bar(1, o="100", h="100", l="100", c="100", vol="1000000"))
        notional = sz * inst.contract_size * D("100")
        return notional * b.mmr_for(inst.inst_id, sz)

    small = equity_at_which_liquidated(
        D("500"), {inst.inst_id: [(D("0"), D("1000"), D("0.004")), (D("1000.01"), None, D("0.01"))]}
    )
    large = equity_at_which_liquidated(
        D("2000"), {inst.inst_id: [(D("0"), D("1000"), D("0.004")), (D("1000.01"), None, D("0.01"))]}
    )
    assert large / (D("2000") * inst.contract_size * D("100")) == D("0.01")
    assert small / (D("500") * inst.contract_size * D("100")) == D("0.004")


# ------------------------------------------------------------------ 现货现金


def test_spot_buy_then_sell_moves_cash_once():
    inst = spot_instrument()
    # 关掉滑点，专门验证"现金只动一次"
    b, _ = make(inst, cash="100000", slippage_bps=D("0"))
    b.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    b.process_bar(inst.inst_id, bar(1, o="100", h="100", l="100", c="100", vol="100000"))
    cash_after_buy = b.cash
    assert cash_after_buy == D("100000") - D("100") - b.fees_paid, "买入只扣成本+手续费"

    b.submit(Request(inst.inst_id, Side.SELL, D("1")), T + timedelta(minutes=1))
    b.process_bar(inst.inst_id, bar(2, o="120", h="120", l="120", c="120", vol="100000"))
    assert b.cash > cash_after_buy
    # 利润 = 20 * 1 - 两次手续费（不能把 realized 再加一遍）
    assert b.cash == pytest.approx(D("100000") + D("20") - b.fees_paid, abs=D("0.01"))
