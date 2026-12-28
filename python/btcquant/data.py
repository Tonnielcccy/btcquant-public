"""数据访问层：从 PostgreSQL 读行情，输出精确 `Decimal`。

**不用 polars/float 承载价格。** 回测的所有计算走 `Decimal`，
只有在最终算指标（夏普、回撤）时才转 float。

与 `docs/backtest_event_model.md` §7 的差异：那里写的返回类型是 polars DataFrame，
第一版先返回轻量的 `BarSeries`（保留 Decimal 精度、零额外依赖），
`to_polars()` 留给 M2 的研究层用。
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from typing import Iterable, Iterator, Sequence

UTC = timezone.utc
ZERO = Decimal(0)

from .timeframes import (
    TIMEFRAME_MINUTES as TIMEFRAME_MINUTES, timeframe_minutes, period_start, shift_open, period_steps, can_aggregate,
)


def validate_timeframe(timeframe: str) -> str:
    """校验周期名，原样返回，便于链式调用。"""
    timeframe_minutes(timeframe)
    return timeframe


def validate_time_range(start: datetime | None, end: datetime | None) -> None:
    for name, value in (("start", start), ("end", end)):
        if value is not None and (not isinstance(value, datetime) or value.tzinfo is None):
            raise ValueError(f"{name} 必须是带时区的 datetime")
    if start is not None and end is not None and start.astimezone(UTC) >= end.astimezone(UTC):
        raise ValueError("需要 start < end，区间为 [start, end)")


@dataclass(frozen=True, slots=True)
class Instrument:
    inst_id: str
    inst_type: str  # SPOT / SWAP
    ct_val: Decimal | None
    lot_sz: Decimal
    min_sz: Decimal
    tick_sz: Decimal
    max_lever: Decimal | None
    listed_at: int | None = None  # 上市时间，UTC 秒

    def __post_init__(self) -> None:
        if not isinstance(self.inst_id, str) or not self.inst_id:
            raise ValueError("Instrument.inst_id 必须是非空字符串")
        if self.inst_type not in ("SPOT", "SWAP"):
            raise ValueError(f"Instrument.inst_type 非法：{self.inst_type!r}")
        for name in ("lot_sz", "min_sz", "tick_sz"):
            value = getattr(self, name)
            if not isinstance(value, Decimal) or not value.is_finite() or value <= ZERO:
                raise ValueError(f"Instrument.{name} 必须是正的有限 Decimal")
        if self.ct_val is not None:
            if not isinstance(self.ct_val, Decimal) or not self.ct_val.is_finite() or self.ct_val <= ZERO:
                raise ValueError("Instrument.ct_val 必须是正的有限 Decimal 或 None")
        if self.inst_type == "SWAP" and self.ct_val is None:
            raise ValueError("永续 Instrument 必须提供 ct_val")
        if self.max_lever is not None:
            if (
                not isinstance(self.max_lever, Decimal)
                or not self.max_lever.is_finite()
                or self.max_lever < Decimal(1)
            ):
                raise ValueError("Instrument.max_lever 必须是 ≥ 1 的有限 Decimal 或 None")

    @property
    def is_swap(self) -> bool:
        return self.inst_type == "SWAP"

    @property
    def contract_size(self) -> Decimal:
        """1 张 = 多少 base。现货按 1 处理，使同一套公式通用。"""
        return self.ct_val if self.is_swap and self.ct_val else Decimal(1)


@dataclass(frozen=True, slots=True)
class Bar:
    ts: datetime
    open: Decimal
    high: Decimal
    low: Decimal
    close: Decimal
    vol: Decimal
    is_closed: bool

    def __post_init__(self) -> None:
        if not isinstance(self.ts, datetime):
            raise ValueError("Bar.ts 必须是 datetime")
        if self.ts.tzinfo is None:
            raise ValueError("Bar.ts 必须是 UTC aware")
        object.__setattr__(self, "ts", self.ts.astimezone(UTC))
        for name in ("open", "high", "low", "close", "vol"):
            value = getattr(self, name)
            if not isinstance(value, Decimal) or not value.is_finite():
                raise ValueError(f"Bar.{name} 必须是有限 Decimal")
        if min(self.open, self.high, self.low, self.close) <= ZERO:
            raise ValueError("Bar 价格必须为正")
        if self.vol < ZERO:
            raise ValueError("Bar.vol 不能为负")
        if self.high < self.low:
            raise ValueError(f"K 线 high<low: {self.ts} {self.high} {self.low}")
        if not (self.low <= self.open <= self.high) or not (self.low <= self.close <= self.high):
            # 交易所数据偶尔会有这种脏行，宁可炸掉也不要悄悄算错
            raise ValueError(
                f"K 线 OHLC 不自洽: {self.ts} o={self.open} h={self.high} l={self.low} c={self.close}"
            )


@dataclass(frozen=True, slots=True)
class FundingRate:
    ts: datetime
    rate: Decimal

    def __post_init__(self) -> None:
        if not isinstance(self.ts, datetime) or self.ts.tzinfo is None:
            raise ValueError("FundingRate.ts 必须是带时区的 datetime")
        object.__setattr__(self, "ts", self.ts.astimezone(UTC))
        if not isinstance(self.rate, Decimal) or not self.rate.is_finite():
            raise ValueError("FundingRate.rate 必须是有限 Decimal")


def normalize_funding(records: Iterable[FundingRate]) -> list[FundingRate]:
    """同一结算时刻只扣一次；矛盾费率必须由数据源明确解决。"""
    rates: dict[datetime, FundingRate] = {}
    for row in records:
        previous = rates.get(row.ts)
        if previous is not None and previous.rate != row.rate:
            raise ValueError(f"资金费率在 {row.ts} 存在冲突")
        rates[row.ts] = row
    return sorted(rates.values(), key=lambda row: row.ts)


class BarSeries(Sequence[Bar]):
    """下标可寻址的 K 线序列（按 ts 升序、无重复）。"""

    __slots__ = ("inst", "timeframe", "_bars", "_index")

    def __init__(self, inst: str, timeframe: str, bars: Iterable[Bar]):
        self.inst = inst
        self.timeframe = timeframe
        ordered = sorted(bars, key=lambda b: b.ts)
        # 去重：同一个 ts 只保留最后一根（后到的更完整）
        deduped: list[Bar] = []
        for b in ordered:
            if deduped and deduped[-1].ts == b.ts:
                if b.is_closed or not deduped[-1].is_closed:
                    deduped[-1] = b
            else:
                deduped.append(b)
        self._bars = deduped
        self._index = {b.ts: i for i, b in enumerate(deduped)}

    def __len__(self) -> int:
        return len(self._bars)

    def __getitem__(self, i):
        return self._bars[i]

    def __iter__(self) -> Iterator[Bar]:
        return iter(self._bars)

    @property
    def first_ts(self) -> datetime | None:
        return self._bars[0].ts if self._bars else None

    @property
    def last_ts(self) -> datetime | None:
        return self._bars[-1].ts if self._bars else None

    def step(self, at: datetime | None = None) -> timedelta:
        at = at or self.first_ts or datetime(2000, 1, 1, tzinfo=UTC)
        return shift_open(at, self.timeframe) - at

    def slice(
        self, start: datetime | None = None, end: datetime | None = None
    ) -> "BarSeries":
        """按 `[start, end)` 截取，保持品种/周期不变。"""
        validate_time_range(start, end)
        return BarSeries(
            self.inst,
            self.timeframe,
            (b for b in self._bars if (start is None or b.ts >= start) and (end is None or b.ts < end)),
        )

    def gaps(self) -> list[tuple[datetime, datetime, int, int]]:
        """返回 `(gap_start, gap_end, missing_bars, index)`。

        缺口不补假数据。回测启动时必须打印一次，让使用者知道结果建立在什么之上。
        """
        out = []
        for i in range(1, len(self._bars)):
            prev, cur = self._bars[i - 1], self._bars[i]
            expected = shift_open(prev.ts, self.timeframe)
            if cur.ts > expected:
                missing = period_steps(prev.ts, cur.ts, self.timeframe) - 1
                out.append((expected, cur.ts, max(0, missing), i))
        return out

    def to_pandas(self):
        """研究层用：转成带 UTC 索引的 DataFrame（价格转 float）。

        回测核心仍用 Decimal；只有在这里为了画图/rolling 才降精度。
        没装 pandas 时抛 ImportError，并保留 `BarSeries` 原生的 Decimal 接口。
        """
        import pandas as pd  # type: ignore

        index = pd.DatetimeIndex([b.ts for b in self._bars], name="ts")
        return pd.DataFrame(
            {
                "open": [float(b.open) for b in self._bars],
                "high": [float(b.high) for b in self._bars],
                "low": [float(b.low) for b in self._bars],
                "close": [float(b.close) for b in self._bars],
                "vol": [float(b.vol) for b in self._bars],
                "is_closed": [b.is_closed for b in self._bars],
            },
            index=index,
        )

    def to_polars(self):
        """M2 研究层用。这里延迟导入，避免核心引擎依赖 polars。"""
        import polars as pl

        return pl.DataFrame(
            {
                "ts": [b.ts for b in self._bars],
                "open": [b.open for b in self._bars],
                "high": [b.high for b in self._bars],
                "low": [b.low for b in self._bars],
                "close": [b.close for b in self._bars],
                "vol": [b.vol for b in self._bars],
                "is_closed": [b.is_closed for b in self._bars],
            }
        )


def aggregate(bars: BarSeries, timeframe: str) -> BarSeries:
    """把 1m 聚合成高周期，按 **UTC 整点** 对齐。

    这是最容易错的一处：`1D` 必须以 UTC 00:00 为界，不是本地时间；
    `4H` 必须是 00/04/08/12/16/20 UTC。用本地时区对齐会让你以为策略有效。
    """
    timeframe_minutes(timeframe)
    if bars.timeframe == timeframe:
        return bars
    if not can_aggregate(bars.timeframe, timeframe):
        raise ValueError(f"不能把 {bars.timeframe} 聚合成 {timeframe}")
    groups: dict[datetime, list[Bar]] = {}
    for b in bars:
        key = period_start(b.ts, timeframe)
        groups.setdefault(key, []).append(b)

    out: list[Bar] = []
    for key, group in groups.items():
        cursor = key
        closed = True
        for b in group:
            closed = closed and b.is_closed and b.ts == cursor
            cursor = shift_open(b.ts, bars.timeframe)
        closed = closed and cursor == shift_open(key, timeframe)
        out.append(Bar(
            key, group[0].open,
            max(b.high for b in group), min(b.low for b in group),
            group[-1].close, sum((b.vol for b in group), Decimal(0)), closed,
        ))
    return BarSeries(bars.inst, timeframe, out)


class DataClient:
    """从 PostgreSQL 读数据。

    连接串默认取 `DATABASE_URL`。只读，不写库。
    """

    requires_preflight = True

    def __init__(self, dsn: str | None = None):
        import os

        self.dsn = dsn or os.environ.get("DATABASE_URL")
        if not self.dsn:
            raise RuntimeError("缺少 DATABASE_URL")
        self._conn = None

    @property
    def conn(self):
        if self._conn is None:
            try:
                import psycopg
            except ImportError as exc:
                raise RuntimeError(
                    "DataClient 需要 psycopg：pip install 'btcquant[pg]'；"
                    "软件内置运行时没有数据库驱动，请改用 HttpDataClient"
                ) from exc
            self._conn = psycopg.connect(self.dsn, autocommit=True)
        return self._conn

    def close(self) -> None:
        if self._conn is not None:
            self._conn.close()
            self._conn = None

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    # ------------------------------------------------------------------ 产品

    def instruments(self, inst_ids: Sequence[str] | None = None) -> dict[str, Instrument]:
        sql = (
            "SELECT inst_id, inst_type, ct_val, lot_sz, min_sz, tick_sz, max_lever, "
            "floor(extract(epoch FROM listed_at))::bigint "
            "FROM market.instrument"
        )
        params: tuple = ()
        if inst_ids:
            sql += " WHERE inst_id = ANY(%s)"
            params = (list(inst_ids),)

        out: dict[str, Instrument] = {}
        with self.conn.cursor() as cur:
            cur.execute(sql, params)
            for row in cur.fetchall():
                i = Instrument(*row)
                out[i.inst_id] = i
        return out

    def instrument(self, inst_id: str) -> Instrument:
        got = self.instruments([inst_id])
        if inst_id not in got:
            raise KeyError(f"库里没有产品 {inst_id}，先跑采集同步")
        return got[inst_id]

    # ------------------------------------------------------------------ K 线

    def bars(
        self,
        inst_id: str,
        start: datetime | None = None,
        end: datetime | None = None,
        timeframe: str = "1m",
        base: str = "1m",
    ) -> BarSeries:
        """读 K 线。`start` 含、`end` 不含。"""
        validate_time_range(start, end)
        if base != "1m":
            raise ValueError("数据库基础表为 1m，不能将分钟行情标记为其他基础周期")
        timeframe_minutes(timeframe)
        sql = (
            "SELECT ts, open, high, low, close, vol, is_closed FROM market.backtest_candle_1m "
            "WHERE inst_id = %s"
        )
        params: list = [inst_id]
        if start is not None:
            sql += " AND ts >= %s"
            params.append(start)
        if end is not None:
            sql += " AND ts < %s"
            params.append(end)
        sql += " ORDER BY ts"

        rows = []
        with self.conn.cursor() as cur:
            cur.execute(sql, params)
            for ts, o, h, l, c, v, closed in cur.fetchall():
                rows.append(Bar(ts, o, h, l, c, v, closed))

        series = BarSeries(inst_id, base, rows)
        return aggregate(series, timeframe) if timeframe != base else series

    # -------------------------------------------------------------- 资金费率

    def execution_bars(self, inst_id, start, end):
        return self.bars(inst_id, start, end, "1m")

    def mark_bars(self, inst_id, start, end):
        validate_time_range(start, end)
        with self.conn.cursor() as cur:
            cur.execute("SELECT ts,open,high,low,close,is_closed FROM market.mark_candle_1m WHERE inst_id=%s AND ts >=%s AND ts <%s ORDER BY ts", (inst_id,start,end))
            return BarSeries(inst_id, "1m", [Bar(ts,o,h,l,c,Decimal(0),closed) for ts,o,h,l,c,closed in cur.fetchall()])

    def funding_price(self, inst_id: str, ts: datetime) -> Decimal | None:
        with self.conn.cursor() as cur:
            cur.execute("SELECT open FROM market.backtest_candle_1m WHERE inst_id=%s AND ts=%s",
                        (inst_id, ts))
            row = cur.fetchone()
            return Decimal(row[0]) if row else None

    def funding_windows(self, inst_id: str, start: datetime, end: datetime):
        validate_time_range(start, end)
        with self.conn.cursor() as cur:
            cur.execute(
                "SELECT (extract(epoch FROM w.funding_ts)*1000)::bigint, "
                "(extract(epoch FROM w.checked_until)*1000)::bigint, f.funding_ts IS NOT NULL "
                "FROM market.funding_window w LEFT JOIN market.funding_rate f USING(inst_id,funding_ts) "
                "WHERE w.inst_id=%s AND w.checked_until>%s AND w.funding_ts<%s ORDER BY w.funding_ts",
                (inst_id, start, end),
            )
            return list(cur.fetchall())

    def funding(self, inst_id: str, start: datetime, end: datetime) -> list[FundingRate]:
        validate_time_range(start, end)
        sql = (
            "SELECT funding_ts, funding_rate FROM market.funding_rate "
            "WHERE inst_id = %s AND funding_ts >= %s AND funding_ts < %s "
            "ORDER BY funding_ts"
        )
        out: list[FundingRate] = []
        with self.conn.cursor() as cur:
            cur.execute(sql, (inst_id, start, end))
            for ts, rate in cur.fetchall():
                out.append(FundingRate(ts, Decimal(rate)))
        return out

    # ------------------------------------------------------------------ 阶梯

    def position_tiers(
        self, inst_id: str
    ) -> list[tuple[Decimal, Decimal | None, Decimal]]:
        """取**最新一次**同步的保证金阶梯，返回 `[(min_sz, max_sz, mmr), ...]`。

        注意 `position_tier` 的主键含 `synced_at`（保留历史），所以这里只取
        `max(synced_at)` 那一批，否则会把历次快照混在一起。
        """
        sql = (
            "SELECT min_sz, max_sz, mmr FROM market.position_tier "
            "WHERE inst_id = %s AND synced_at = ("
            "  SELECT max(synced_at) FROM market.position_tier WHERE inst_id = %s) "
            "ORDER BY tier"
        )
        with self.conn.cursor() as cur:
            cur.execute(sql, (inst_id, inst_id))
            return [
                (Decimal(a), Decimal(b) if b is not None else None, Decimal(m))
                for a, b, m in cur.fetchall()
            ]

    # ------------------------------------------------------------------ 缺口

    def gaps(self, inst_id: str, start: datetime | None = None) -> list[tuple]:
        sql = (
            "SELECT gap_start, gap_end, missing_bars, kind, repaired_at "
            "FROM market.data_gap WHERE inst_id = %s"
        )
        params: list = [inst_id]
        if start is not None:
            sql += " AND gap_start >= %s"
            params.append(start)
        sql += " ORDER BY gap_start"
        with self.conn.cursor() as cur:
            cur.execute(sql, params)
            return list(cur.fetchall())


class MemoryData:
    """把已经取到的行情复用给多次回测/参数扫描。

    `BacktestEngine` 只要求数据源提供 `bars` / `instrument` / `funding` /
    `position_tiers` 四个方法；本类用一份内存快照实现它们，因此：

    * 参数扫描可以只取一次数（`MemoryData.load(...)`），之后每组参数复用；
    * 单元测试不必再写一个假数据源；
    * 数据是固定的，回测可复现（不会因为扫描过程中服务又写入新 K 线而变化）。

    单个实例只承载一个品种；跨品种请分别构造。
    """

    def __init__(
        self,
        bars: BarSeries,
        instrument: Instrument,
        fundings: Iterable[FundingRate] | None = None,
        position_tiers: Iterable[tuple] | None = None,
        *,
        execution_bars: BarSeries | None = None,
        mark_bars: BarSeries | None = None,
    ):
        if not isinstance(bars, BarSeries):
            raise TypeError("bars 必须是 BarSeries")
        if not isinstance(instrument, Instrument):
            raise TypeError("instrument 必须是 Instrument")
        if bars.inst != instrument.inst_id:
            raise ValueError("行情快照与产品参数的品种不一致")
        self._series = bars
        self._instrument = instrument
        self.requires_preflight = False
        self._funding_windows = ()
        self._fundings = normalize_funding(fundings or [])
        self._tiers = [tuple(row) for row in (position_tiers or [])]
        self._execution = execution_bars if execution_bars is not None else (bars if bars.timeframe == "1m" else None)
        self._mark_series = mark_bars
        for name, series in (("execution", self._execution), ("mark", mark_bars)):
            if series is not None and (series.inst != bars.inst or series.timeframe != "1m"):
                raise ValueError(f"{name} 快照必须为同品种的 1m 行情")

    @classmethod
    def load(
        cls,
        data,
        inst_id: str,
        start: datetime,
        end: datetime,
        timeframe: str = "1m",
    ) -> "MemoryData":
        """从任意数据源（通常是 `HttpDataClient`）一次性取好数据。"""
        fetch_execution = getattr(data, "execution_bars", None)
        execution = fetch_execution(inst_id, start, end) if fetch_execution else None
        bars = aggregate(execution, timeframe) if execution is not None else data.bars(inst_id, start, end, timeframe)
        fetch_marks = getattr(data, "mark_bars", None)
        marks = fetch_marks(inst_id, start, end) if fetch_marks and inst_id.endswith("-SWAP") else None
        instrument = data.instrument(inst_id)
        if instrument.is_swap:
            fundings = data.funding(inst_id, start, end)
            tiers = data.position_tiers(inst_id) if hasattr(data, "position_tiers") else []
        else:
            fundings, tiers = [], []
        snapshot = cls(bars, instrument, fundings, tiers, execution_bars=execution, mark_bars=marks)
        snapshot.requires_preflight = getattr(data, "requires_preflight", False)
        if instrument.is_swap and snapshot.requires_preflight:
            snapshot._funding_windows = tuple(data.funding_windows(inst_id, start, end))
        return snapshot

    def funding_windows(self, inst_id, start, end):
        self.instrument(inst_id)
        lo, hi = start.timestamp() * 1000, end.timestamp() * 1000
        return [w for w in self._funding_windows if w[1] > lo and w[0] < hi]

    def execution_bars(self, inst_id, start, end):
        self.instrument(inst_id)
        return self._execution.slice(start,end) if self._execution is not None else None

    def mark_bars(self, inst_id, start, end):
        self.instrument(inst_id)
        return self._mark_series.slice(start,end) if self._mark_series is not None else None

    @property
    def series(self) -> BarSeries:
        """构造时持有的 K 线快照。"""
        return self._series

    def bars(
        self,
        inst_id: str,
        start: datetime | None = None,
        end: datetime | None = None,
        timeframe: str = "1m",
    ) -> BarSeries:
        if inst_id != self._instrument.inst_id:
            raise KeyError(f"MemoryData 只承载 {self._instrument.inst_id}，收到 {inst_id}")
        validate_time_range(start, end)
        series = self._series
        if start is not None or end is not None:
            series = series.slice(start, end)
        if timeframe != series.timeframe:
            series = aggregate(series, timeframe)
        return series

    def instrument(self, inst_id: str) -> Instrument:
        if inst_id != self._instrument.inst_id:
            raise KeyError(f"MemoryData 只承载 {self._instrument.inst_id}，收到 {inst_id}")
        return self._instrument

    def funding(
        self, inst_id: str, start: datetime | None = None, end: datetime | None = None
    ) -> list[FundingRate]:
        if inst_id != self._instrument.inst_id:
            raise KeyError(f"MemoryData 只承载 {self._instrument.inst_id}，收到 {inst_id}")
        validate_time_range(start, end)
        return [
            f
            for f in self._fundings
            if (start is None or f.ts >= start) and (end is None or f.ts < end)
        ]

    def position_tiers(self, inst_id: str) -> list[tuple]:
        if inst_id != self._instrument.inst_id:
            raise KeyError(f"MemoryData 只承载 {self._instrument.inst_id}，收到 {inst_id}")
        return list(self._tiers)

    def funding_price(self, inst_id: str, ts: datetime) -> Decimal | None:
        if inst_id != self._instrument.inst_id:
            raise KeyError(f"MemoryData 只承载 {self._instrument.inst_id}")
        index = self._series._index.get(ts)
        if index is None:
            return None
        bar = self._series[index]
        return bar.open if bar.is_closed else None
