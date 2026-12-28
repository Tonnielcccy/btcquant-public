"""策略启动前的数据核验。时间与结算间隔均为人为构造，测试不访问网络。"""
from datetime import timedelta
from decimal import Decimal

import pytest
from conftest import spot_instrument, swap_instrument, synthetic_bars

from btcquant import BacktestConfig, BacktestEngine, Strategy
from btcquant.data import BarSeries, FundingRate, MemoryData
from btcquant.experiment import FrozenData


class Probe(Strategy):
    started = False

    def on_start(self, ctx):
        self.started = True

    def on_bar(self, ctx, bar):
        pass


def source(*, spot=False, missing=None, mark_gap=None, unknown=False, lost=False):
    inst = spot_instrument() if spot else swap_instrument()
    bars = synthetic_bars(12, inst=inst.inst_id)
    start = bars[0].ts
    minute = timedelta(minutes=1)
    def at(i):
        return int((start + i * minute).timestamp()) * 1000
    # 实际结算间距不固定，最后一个时点恰好等于不包含的右边界。
    records = [FundingRate(start + i * minute, Decimal("0.0001"))
               for i in (2, 7, 9, 12) if not (lost and i == 7)]
    def series(gap):
        return BarSeries(inst.inst_id, "1m", [b for i, b in enumerate(bars) if i != gap])
    data = MemoryData(series(missing), inst, records, mark_bars=series(mark_gap))
    data.requires_preflight = True
    data._funding_windows = [(at(a), at(b), True) for a, b in [(-3, 2), (2, 7), (7, 9), (9, 12)]
                             if not (unknown and a == 2)]
    cfg = BacktestConfig(inst.inst_id, start, start + 12 * minute, use_position_tiers=False)
    return data, cfg


@pytest.mark.parametrize("options,label", [
    ({"missing": 0}, "成交行情缺口"),
    ({"missing": 5}, "成交行情缺口"),
    ({"missing": 11}, "成交行情缺口"),
    ({"mark_gap": 4}, "标记价格缺口"),
    ({"lost": True}, "资金费率缺失"),
    ({"unknown": True}, "资金费率覆盖尚未核实"),
])
def test_before_strategy_start(options, label):
    data, cfg = source(**options)
    strategy = Probe()
    with pytest.raises(ValueError, match=label):
        BacktestEngine(data, strategy, cfg).run()
    assert not strategy.started


def test_windows_and_snapshot_replay_are_self_contained():
    data, cfg = source()
    frozen = MemoryData.load(data, cfg.inst, cfg.start, cfg.end)
    result = BacktestEngine(frozen, Probe(), cfg).run()
    assert result.data_summary["funding_records"] == 3
    replay = BacktestEngine(FrozenData(result.input_snapshot), Probe(), cfg).run()
    assert replay.data_summary["funding_records"] == 3
    cfg.start += timedelta(minutes=3)
    cfg.end = cfg.start + timedelta(minutes=4)
    result = BacktestEngine(frozen, Probe(), cfg).run()
    assert result.data_summary["funding_records"] == 0
    assert result.data_summary["funding_verified"] is True


def test_spot_and_opt_out_do_not_require_funding_but_bar_mode_still_checks_it():
    data, cfg = source(spot=True, unknown=True, mark_gap=5)
    BacktestEngine(data, Probe(), cfg).run()
    data, cfg = source(unknown=True)
    cfg.execution_mode = "bar"
    with pytest.raises(ValueError, match="资金费率覆盖"):
        BacktestEngine(data, Probe(), cfg).run()
    cfg.include_funding = False
    BacktestEngine(data, Probe(), cfg).run()

def test_before_listing_is_not_a_repairable_minute():
    from dataclasses import replace

    data, cfg = source(spot=True)
    data._instrument = replace(data._instrument, listed_at=int(cfg.start.timestamp()) + 72)
    strategy = Probe()
    with pytest.raises(ValueError, match="早于上市.*00:01 UTC"):
        BacktestEngine(data, strategy, cfg).run()
    assert not strategy.started
    cfg.start += timedelta(minutes=1)
    BacktestEngine(data, strategy, cfg).run()
    assert strategy.started
