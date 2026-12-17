"""事件模型测试：全序与同 ts 排序（文档 §3）。"""

from datetime import datetime, timedelta, timezone

import pytest

from btcquant.events import PRIORITY, Event, EventStream, Kind, SeqGen

UTC = timezone.utc
T = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)


def ev(seq, kind, ts=T, data=None):
    return Event(seq=seq, ts=ts, kind=kind, inst="X", data=data or {})


def test_funding_before_trade_before_bar():
    """同一 ts：FUNDING → TRADE → BAR。BAR 必须晚于 TRADE，否则策略会看见未来。"""
    assert PRIORITY[Kind.FUNDING] < PRIORITY[Kind.TRADE] < PRIORITY[Kind.BAR]


def test_stream_orders_by_ts_then_priority():
    stream = EventStream(
        [
            ev(3, Kind.BAR),
            ev(1, Kind.FUNDING),
            ev(2, Kind.TRADE),
            ev(0, Kind.BAR, ts=T - timedelta(minutes=1)),
        ]
    )
    kinds = [e.kind for e in stream]
    assert kinds == [Kind.BAR, Kind.FUNDING, Kind.TRADE, Kind.BAR]


def test_same_kind_same_ts_orders_by_seq():
    stream = EventStream([ev(5, Kind.TRADE), ev(2, Kind.TRADE), ev(9, Kind.TRADE)])
    assert [e.seq for e in stream] == [2, 5, 9]


def test_naive_datetime_rejected():
    with pytest.raises(ValueError):
        Event(seq=1, ts=datetime(2026, 1, 1), kind=Kind.BAR, inst="X")


def test_seq_monotonic():
    g = SeqGen()
    seqs = [g.next() for _ in range(5)]
    assert seqs == sorted(seqs) and len(set(seqs)) == 5


def test_json_shape_uses_strings_for_prices():
    e = ev(1, Kind.BAR, data={"open": "68000.0", "close": "68001.5"})
    j = e.to_json()
    assert j["kind"] == "bar"
    assert j["ts"].endswith("Z")
    assert isinstance(j["data"]["open"], str)
