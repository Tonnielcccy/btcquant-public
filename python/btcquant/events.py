"""事件模型：类型、全序、同时间戳排序。

契约见 `docs/backtest_event_model.md` §3。核心不变量：

    策略只依赖事件的全序（total order），不依赖墙钟。

排序键 = (ts, 同类优先级, seq)。`seq` 单调递增，用于同 `ts` 同类事件的稳定排序。
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime
from enum import Enum
from typing import Any, Iterable


class Kind(str, Enum):
    FUNDING = "funding"
    TRADE = "trade"
    BBO = "bbo"
    BAR = "bar"
    ORDER_UPDATE = "order_update"
    FILL = "fill"
    POSITION = "position"
    TIMER = "timer"
    SESSION_OPEN = "session_open"
    SESSION_CLOSE = "session_close"
    DATA_GAP = "data_gap"


#: 同一 `ts` 下的事件派发顺序。
#:
#: FUNDING 最先：资金费率按结算时刻的持仓计，必须先扣费再让策略动作。
#: BAR 在 TRADE 之后：K 线是成交的聚合结果，先派发 BAR 等于让策略看见
#: "还没被这根 K 线包含的成交"，是最隐蔽的一类未来函数。
PRIORITY: dict[Kind, int] = {
    Kind.FUNDING: 0,
    Kind.TRADE: 1,
    Kind.BBO: 1,
    Kind.BAR: 2,
    Kind.ORDER_UPDATE: 3,
    Kind.FILL: 4,
    Kind.POSITION: 5,
    Kind.TIMER: 6,
    Kind.SESSION_OPEN: 7,
    Kind.SESSION_CLOSE: 7,
    Kind.DATA_GAP: 1,
}


@dataclass(frozen=True, slots=True)
class Event:
    """一条事件。

    `ts` 是**事件所描述的市场时间**（K 线开盘时间 / 成交时间），由数据源给出；
    `recv_ts` 是本地收到的时间，**只用于统计延迟，策略不得读取**。
    回测里恒有 `recv_ts == ts`——这正是策略不能依赖它的原因。
    """

    seq: int
    ts: datetime
    kind: Kind
    inst: str
    data: dict[str, Any] = field(default_factory=dict)
    recv_ts: datetime | None = None

    def __post_init__(self) -> None:
        if self.ts.tzinfo is None:
            raise ValueError(f"事件 ts 必须是带时区的 UTC 时间：{self.ts!r}")

    @property
    def sort_key(self) -> tuple[datetime, int, int]:
        return (self.ts, PRIORITY[self.kind], self.seq)

    def to_json(self) -> dict[str, Any]:
        """转成 JsonLines 用的扁平结构（价格数量保持字符串）。"""
        return {
            "seq": self.seq,
            "ts": self.ts.isoformat().replace("+00:00", "Z"),
            "kind": self.kind.value,
            "inst": self.inst,
            "data": self.data,
            "recv_ts": (self.recv_ts or self.ts).isoformat().replace("+00:00", "Z"),
        }


class EventStream:
    """按全序产出事件的流。

    第一版数据源是单品种 K 线，天然有序；这里仍然显式排序，
    因为将来接多品种时"每个品种各自有序"不等于"合起来有序"。
    """

    def __init__(self, events: Iterable[Event]):
        self._events = sorted(events, key=lambda e: e.sort_key)

    def __iter__(self):
        return iter(self._events)

    def __len__(self) -> int:
        return len(self._events)


class SeqGen:
    """单调递增序号发生器。"""

    def __init__(self, start: int = 0):
        self._n = start

    def next(self) -> int:
        self._n += 1
        return self._n
