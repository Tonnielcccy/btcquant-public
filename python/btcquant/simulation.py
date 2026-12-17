"""脚本内模拟设置及运行模式。桌面只选择运行模式，不提供参数覆盖。"""

from __future__ import annotations

import contextvars
from dataclasses import dataclass
from math import isfinite


@dataclass(frozen=True)
class SimulationSettings:
    warmup: int = 200
    latency_ms: int = 50
    max_age_ms: int = 1000
    event_mode: str = "bar"
    duration: float | None = None

    def __post_init__(self):
        if not isinstance(self.warmup, int) or not 0 <= self.warmup <= 2000:
            raise ValueError("warmup 须为 0–2000 的整数")
        if not isinstance(self.latency_ms, int) or not 0 <= self.latency_ms <= 1000:
            raise ValueError("latency_ms 须为 0–1000 的整数")
        if not isinstance(self.max_age_ms, int) or not 200 <= self.max_age_ms <= 2000:
            raise ValueError("max_age_ms 须为 200–2000 的整数")
        if self.event_mode not in ("bar", "quote"):
            raise ValueError("event_mode 须为 bar 或 quote")
        if self.duration is not None and (
            not isinstance(self.duration, (int, float))
            or not isfinite(self.duration)
            or self.duration <= 0
        ):
            raise ValueError("duration 须为正数或 None")


ACTIVE_SIMULATION = contextvars.ContextVar("btcquant_script_simulation", default=None)


def settings(value=None):
    if value is None:
        return SimulationSettings()
    if isinstance(value, SimulationSettings):
        return value
    if isinstance(value, dict):
        return SimulationSettings(**value)
    raise TypeError("simulation 须为 SimulationSettings、字典或 None")
