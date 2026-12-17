"""账户/数据边界上的防篡改与输入校验。"""

from __future__ import annotations

import csv
import json
from dataclasses import FrozenInstanceError
from datetime import datetime, timedelta, timezone

import pytest
from conftest import D, swap_instrument

from btcquant.api import ApiClient
from btcquant.broker import BacktestBroker, Fees, Fill, OrderStatus, Request, Side
from btcquant.data import Bar, FundingRate, Instrument
from btcquant.report import list_reports
from btcquant.strategy import Context, Strategy, StrategyViolation, validate_strategy_source
from btcquant.sweep import write_results_csv

UTC = timezone.utc
T = datetime(2026, 1, 1, tzinfo=UTC)


def make_bar(offset: int = 0, *, vol: str = "10000") -> Bar:
    return Bar(
        ts=T + timedelta(minutes=offset),
        open=D("100"),
        high=D("101"),
        low=D("99"),
        close=D("100"),
        vol=D(vol),
        is_closed=True,
    )


def test_fees_reject_negative_or_nonfinite_rates():
    with pytest.raises(ValueError, match="非负"):
        Fees(spot_taker=D("-0.01"))
    with pytest.raises(ValueError, match="有限"):
        Fees(swap_maker=D("NaN"))


def test_bar_rejects_negative_or_nonfinite_values():
    with pytest.raises(ValueError, match="不能为负"):
        make_bar(vol="-1")
    with pytest.raises(ValueError, match="有限"):
        Bar(
            ts=T,
            open=D("NaN"),
            high=D("101"),
            low=D("99"),
            close=D("100"),
            vol=D("1"),
            is_closed=True,
        )


def test_funding_rate_rejects_nonfinite_rate():
    with pytest.raises(ValueError, match="有限"):
        FundingRate(T, D("NaN"))


def test_instrument_rejects_invalid_precision():
    with pytest.raises(ValueError, match="tick_sz"):
        Instrument(
            inst_id="BTC-USDT",
            inst_type="SPOT",
            ct_val=None,
            lot_sz=D("0.01"),
            min_sz=D("0.01"),
            tick_sz=D("0"),
            max_lever=None,
        )


def test_sweep_csv_neutralizes_formula_cells(tmp_path):
    target = write_results_csv(
        tmp_path / "sweep.csv",
        [{"ok": True, "params": {"expr": "=1+1"}, "error": "+cmd"}],
    )
    with target.open(encoding="utf-8-sig", newline="") as handle:
        row = list(csv.DictReader(handle))[0]
    assert row["param.expr"] == "'=1+1"
    assert row["error"] == "'+cmd"


def test_generated_coid_never_overwrites_user_order():
    inst = swap_instrument()
    broker = BacktestBroker({inst.inst_id: inst}, D("100000"))
    first = broker.submit(
        Request(inst.inst_id, Side.BUY, D("1"), coid="o000005"), T
    )
    assert first.coid == "o000005"
    for _ in range(4):
        broker.submit(Request(inst.inst_id, Side.BUY, D("1")), T)

    assert broker.orders["o000005"] is first
    assert "o000006" in broker.orders, "自动编号必须跳过已被用户占用的 coid"
    assert len(broker.orders) == 5


def test_context_order_and_position_are_snapshots():
    inst = swap_instrument()
    broker = BacktestBroker({inst.inst_id: inst}, D("1000"))
    ctx = Context(broker)
    ctx._set_now(T, D("1000"))

    submitted = ctx.submit(inst.inst_id, Side.BUY, D("1"))
    assert submitted.status is OrderStatus.PENDING
    submitted.sz = D("999")
    assert broker.orders[submitted.coid].sz == D("1")

    broker.process_bar(inst.inst_id, make_bar(1))
    pos = ctx.position(inst.inst_id)
    assert pos.sz == D("1")
    pos.sz = D("999")
    assert broker.position(inst.inst_id).sz == D("1")


def test_fill_is_immutable():
    fill = Fill(
        ts=T,
        inst="BTC-USDT",
        coid="o1",
        side=Side.BUY,
        sz=D("1"),
        px=D("100"),
        fee=D("0.1"),
        liquidity="taker",
        realized_pnl=D("0"),
    )
    with pytest.raises(FrozenInstanceError):
        fill.px = D("1")  # type: ignore[misc]


def test_api_client_rejects_non_http_base_url():
    with pytest.raises(ValueError, match="http"):
        ApiClient("file:///etc/passwd")


def test_broker_rejects_invalid_tiers():
    inst = swap_instrument()
    with pytest.raises(ValueError, match="mmr"):
        BacktestBroker(
            {inst.inst_id: inst},
            D("1000"),
            tiers={inst.inst_id: [(D("0"), None, D("NaN"))]},
        )


def test_maintenance_uses_okx_tier_discount():
    inst = swap_instrument()
    tiers = {
        inst.inst_id: [
            (D("0"), D("1000"), D("0.004")),
            (D("1000.01"), None, D("0.01")),
        ]
    }
    broker = BacktestBroker({inst.inst_id: inst}, D("1000"), tiers=tiers)
    # 名义价值 1500；按最高档 MMR 是 15，减去跨档累计折扣 6.00006。
    assert broker.maintenance_for(inst.inst_id, D("1500"), D("100")) == D("8.99994")
    assert broker.maintenance_for(inst.inst_id, D("500"), D("100")) == D("2.00000")


def test_list_reports_skips_malformed_index_fields(tmp_path):
    folder = tmp_path / "bad"
    folder.mkdir()
    (folder / "report.json").write_text(
        json.dumps(
            {
                "schema_version": 1,
                "config": {},
                "metrics": {},
                "data": {"bars": "not-an-int"},
                "warnings": [],
                "equity": [],
                "fills": [],
                "rejections": [],
            }
        ),
        encoding="utf-8",
    )
    assert list_reports(tmp_path) == []


class UsesUrllibSubmodule(Strategy):
    def on_bar(self, ctx, bar):
        import urllib.request

        urllib.request.urlopen("http://example.com")


class UsesRandomAlias(Strategy):
    def on_bar(self, ctx, bar):
        import random as r

        r.random()


def test_static_scan_catches_submodule_and_random_alias():
    with pytest.raises(StrategyViolation):
        validate_strategy_source(UsesUrllibSubmodule)
    with pytest.raises(StrategyViolation):
        validate_strategy_source(UsesRandomAlias)
