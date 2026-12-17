"""策略静态约束：时钟、联网、随机可复现性，以及 on_end 钩子。"""

import random
from datetime import timedelta

import pytest
from conftest import D, FakeData, swap_instrument, synthetic_bars

from btcquant import (
    BacktestConfig,
    BacktestEngine,
    Strategy,
    StrategyViolation,
    validate_strategy_source,
)


class SeededRandom(Strategy):
    inst = "BTC-USDT-SWAP"

    def on_bar(self, ctx, bar):
        rng = random.Random(42)
        if rng.random() < 0.5:
            return


class UnseededRandom(Strategy):
    def on_bar(self, ctx, bar):
        rng = random.Random()
        rng.random()


class ModuleRandom(Strategy):
    def on_bar(self, ctx, bar):
        random.random()


class SeedCall(Strategy):
    def on_bar(self, ctx, bar):
        random.seed(1)


class ImportedRandomFunc(Strategy):
    def on_bar(self, ctx, bar):
        from random import random as draw

        draw()


class Network(Strategy):
    def on_bar(self, ctx, bar):
        import requests

        requests.get("http://example.com")


class Clock(Strategy):
    def on_bar(self, ctx, bar):
        from datetime import datetime

        datetime.now()


class SystemRandomSource(Strategy):
    def on_bar(self, ctx, bar):
        random.SystemRandom().random()


class Secrets(Strategy):
    def on_bar(self, ctx, bar):
        import secrets

        secrets.token_hex(8)


class EndRecorder(Strategy):
    inst = "BTC-USDT-SWAP"

    def on_start(self, ctx):
        self.ends = []

    def on_bar(self, ctx, bar):
        self.last_ts = bar.ts

    def on_end(self, ctx):
        self.ends.append(ctx.now)


def test_seeded_random_is_allowed_and_reproducible():
    validate_strategy_source(SeededRandom)
    # 同一份数据跑两次，随机序列必须完全一致
    bars = synthetic_bars(60)
    data = FakeData(bars, swap_instrument(bars.inst))
    cfg = BacktestConfig(
        bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1), initial_cash=D("10000")
    )

    class Draw(Strategy):
        inst = "BTC-USDT-SWAP"

        def on_start(self, ctx):
            self.seen = []

        def on_bar(self, ctx, bar):
            rng = random.Random(7)
            self.seen.append(rng.randint(0, 1_000_000))

    first, second = Draw(), Draw()
    BacktestEngine(data, first, cfg).run()
    BacktestEngine(data, second, cfg).run()
    assert first.seen == second.seen


def test_unseeded_and_module_level_random_are_rejected():
    with pytest.raises(StrategyViolation, match="随机种子必须是字面量"):
        validate_strategy_source(UnseededRandom)
    with pytest.raises(StrategyViolation, match="模块级随机"):
        validate_strategy_source(ModuleRandom)
    with pytest.raises(StrategyViolation, match="模块级随机"):
        validate_strategy_source(SeedCall)
    with pytest.raises(StrategyViolation, match="模块级随机"):
        validate_strategy_source(ImportedRandomFunc)


def test_network_and_wall_clock_are_rejected():
    with pytest.raises(StrategyViolation, match="不允许联网"):
        validate_strategy_source(Network)
    with pytest.raises(StrategyViolation, match="读真实时间"):
        validate_strategy_source(Clock)


def test_system_entropy_sources_are_rejected():
    with pytest.raises(StrategyViolation, match="SystemRandom"):
        validate_strategy_source(SystemRandomSource)
    with pytest.raises(StrategyViolation, match="熵源"):
        validate_strategy_source(Secrets)


def test_plain_import_of_random_is_allowed():
    class UsesModule(Strategy):
        def on_bar(self, ctx, bar):
            import random

            random.Random(1)

    validate_strategy_source(UsesModule)


def test_on_end_runs_once_with_last_event_time():
    bars = synthetic_bars(12)
    strategy = EndRecorder()
    BacktestEngine(
        FakeData(bars, swap_instrument(bars.inst)),
        strategy,
        BacktestConfig(
            bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1), initial_cash=D("1000")
        ),
    ).run()
    assert strategy.ends == [bars[-1].ts]
    assert strategy.last_ts == bars[-1].ts
