"""桌面回测数据源：只通过 Rust HTTP 服务读取，金额保持 Decimal 精度。"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from decimal import Decimal

from .api import ApiClient, ApiError
from .data import (
    Bar,
    BarSeries,
    FundingRate,
    Instrument,
    aggregate,
    timeframe_minutes,
    validate_time_range,
)

UTC = timezone.utc


class HttpDataClient:
    """与 `BacktestEngine` 兼容的 HTTP 数据源，不需要 DATABASE_URL 或 psycopg。

    分页读取基础 1m 数据后统一聚合，避免单页上限截断长区间或高周期边界。
    区间为 `[start, end)`，未收盘或不完整的聚合周期保留 `is_closed=False`。

    品种参数会缓存（一次回测里服务端产品表不会变）；需要重新同步时调用
    `refresh_instruments()`。附带 `health()` / `ticker()` / `candles()`，所以研究
    Notebook 只建一个客户端也能把"服务状态 → 品种 → 行情"查完。
    """

    requires_preflight = True

    def __init__(
        self,
        base_url: str | None = None,
        *,
        page_size: int = 5000,
        timeout: float = 30.0,
        retries: int = 1,
    ):
        if not 1 <= page_size <= 5000:
            raise ValueError("page_size 必须在 1~5000 之间")
        self.api = ApiClient(base_url, timeout=timeout, retries=retries)
        self.page_size = page_size
        self._instruments: dict[str, Instrument] | None = None

    # ------------------------------------------------------------ 服务

    def base_url(self) -> str:
        """当前连的服务地址（UI 与 Python 必须同源）。"""
        return self.api.base_url

    def health(self) -> dict:
        """服务与数据库状态。"""
        return self.api.health()

    def check(self) -> dict:
        """一次探活：服务状态 + 可用品种数。研究页开篇自查用。"""
        health = self.health()
        return {"health": health, "instruments": len(self.instruments())}

    def ticker(self, inst: str) -> dict:
        """24 小时统计。"""
        return self.api.ticker(inst)

    def status(self) -> dict:
        """采集链路状态，含每个品种的缺口数（数据可靠性看这个）。"""
        return self.api.status()

    def coverage(self, inst: str, tf: str = "1m") -> dict:
        """某品种在指定周期上的覆盖与缺口。"""
        return self.api.coverage(inst, tf=tf)

    def derivs(self, inst: str) -> dict:
        """资金费率 / 持仓量快照。"""
        return self.api.derivs(inst)

    def candles(
        self, inst: str, tf: str = "1m", limit: int = 500, end: int | None = None
    ) -> list[dict]:
        """原始 K 线（价格是字符串）。给需要自行处理的场景用。"""
        return self.api.candles(inst, tf=tf, limit=limit, end=end)

    # ------------------------------------------------------------ 品种

    def instruments(self) -> dict[str, Instrument]:
        """全部品种，按 `inst_id` 索引。"""
        if self._instruments is None:
            self._instruments = {
                row["inst_id"]: self._parse_instrument(row)
                for row in self.api.instruments()
            }
        return dict(self._instruments)

    def instrument(self, inst_id: str) -> Instrument:
        """单个品种；不存在时抛 `ApiError`（服务故障不能伪装成空数据）。"""
        instruments = self.instruments()
        if inst_id not in instruments:
            raise ApiError(f"服务没有产品 {inst_id}，请先同步产品信息")
        return instruments[inst_id]

    def refresh_instruments(self) -> dict[str, Instrument]:
        """丢掉品种缓存并重新拉取（采集端刚同步完新产品时用）。"""
        self._instruments = None
        return self.instruments()

    @staticmethod
    def _parse_instrument(row: dict) -> Instrument:
        inst_id = row.get("inst_id", "?")
        try:
            inst = Instrument(
                inst_id,
                row["inst_type"],
                Decimal(str(row["ct_val"])) if row.get("ct_val") is not None else None,
                Decimal(str(row["lot_sz"])),
                Decimal(str(row["min_sz"])),
                Decimal(str(row["tick_sz"])),
                Decimal(str(row["max_lever"])) if row.get("max_lever") is not None else None,
                int(row["listed_at"]) if row.get("listed_at") is not None else None,
            )
            required = [inst.lot_sz, inst.min_sz, inst.tick_sz]
            if inst.is_swap:
                required.append(inst.ct_val or Decimal(0))
            if any(not x.is_finite() or x <= 0 for x in required):
                raise ValueError("产品精度或合约面值无效")
            return inst
        except (KeyError, TypeError, ValueError, ArithmeticError) as exc:
            raise ApiError(f"{inst_id} 产品参数不完整或无效：{exc}") from exc

    # ------------------------------------------------------------ K 线

    def bars(
        self, inst_id: str, start: datetime, end: datetime, timeframe: str = "1m"
    ) -> BarSeries:
        if start is None or end is None:
            raise ValueError("需要带时区的 start < end，区间为 [start, end)")
        validate_time_range(start, end)
        timeframe_minutes(timeframe)
        cursor = int(end.timestamp())
        by_ts: dict[int, Bar] = {}
        while True:
            rows = self.api.candles(
                inst_id, tf="1m", limit=self.page_size, end=cursor, require_collected=True,
            )
            if not rows:
                break
            oldest = min(int(row["ts"]) for row in rows)
            if oldest >= cursor or any(int(row["ts"]) >= cursor for row in rows):
                raise ApiError("K 线分页未向前推进，服务可能忽略了 end 参数")
            for row in rows:
                ts = int(row["ts"])
                dt = datetime.fromtimestamp(ts, UTC)
                if not start <= dt < end:
                    continue
                parsed = Bar(
                    dt,
                    *(Decimal(row[k]) for k in ("o", "h", "l", "c", "v")),
                    is_closed=row["closed"] is True,
                )
                previous = by_ts.get(ts)
                if previous is None or parsed.is_closed or not previous.is_closed:
                    by_ts[ts] = parsed
            if oldest <= start.timestamp():
                break
            cursor = oldest
        series = BarSeries(inst_id, "1m", by_ts.values())
        return aggregate(series, timeframe)

    # ---------------------------------------------------------- 合约数据

    def execution_bars(self, inst_id, start, end):
        return self.bars(inst_id, start, end, "1m")

    def mark_bars(self, inst_id, start, end):
        validate_time_range(start,end)
        cursor = int(end.timestamp())
        bars = {}
        while True:
            rows = self.api.mark_candles(inst_id,limit=self.page_size,end=cursor)
            if not rows:
                break
            oldest = min(int(r["ts"]) for r in rows)
            if oldest >= cursor or any(int(r["ts"]) >= cursor for r in rows):
                raise ApiError("标记价格分页未向前推进")
            for r in rows:
                ts = datetime.fromtimestamp(int(r["ts"]), UTC)
                if start <= ts < end:
                    bars[ts] = Bar(ts, *(Decimal(r[k]) for k in ("o","h","l","c")), Decimal(0), r["closed"] is True)
            if oldest <= start.timestamp():
                break
            cursor = oldest
        return BarSeries(inst_id,"1m",bars.values())

    def funding_price(self, inst_id: str, ts: datetime) -> Decimal | None:
        if not isinstance(ts, datetime) or ts.tzinfo is None:
            raise ValueError("资金费时点需要带时区")
        ts = ts.astimezone(UTC)
        rows = self.api.candles(inst_id, tf="1m", limit=1,
                                end=int((ts + timedelta(minutes=1)).timestamp()), require_collected=True)
        if rows and int(rows[0]["ts"]) == int(ts.timestamp()) and rows[0]["closed"] is True:
            return Decimal(rows[0]["o"])
        return None

    def funding_windows(self, inst_id: str, start: datetime, end: datetime):
        validate_time_range(start, end)
        from math import ceil
        rows = self.api.funding_windows(inst_id, int(start.timestamp()), ceil(end.timestamp()))
        return [tuple(row) for row in rows]

    def funding(
        self, inst_id: str, start: datetime, end: datetime
    ) -> list[FundingRate]:
        if start is None or end is None:
            raise ValueError("需要带时区的 start < end")
        validate_time_range(start, end)
        rows = self.api.funding(
            inst_id, int(start.timestamp()), int(end.timestamp())
        )
        return [
            FundingRate(datetime.fromtimestamp(int(r["ts"]), UTC), Decimal(str(r["rate"])))
            for r in rows
        ]

    def position_tiers(
        self, inst_id: str
    ) -> list[tuple[Decimal, Decimal | None, Decimal]]:
        rows = self.api.position_tiers(inst_id)
        return [
            (
                Decimal(str(r["min_sz"])),
                Decimal(str(r["max_sz"])) if r.get("max_sz") is not None else None,
                Decimal(str(r["mmr"])),
            )
            for r in rows
        ]


__all__ = ["HttpDataClient"]
