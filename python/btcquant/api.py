"""本地服务的数据接口（HTTP）。

`DataClient` 语义：Python 与 UI 必须拿**同一份**行情。
所以这里刻意只走 HTTP，不直连 OKX、不直连 Postgres——
直连数据库会让"同源"变成一句口号，也会让内置运行时必须装数据库驱动。

回测引擎内部仍然用 `btcquant.data.DataClient`（直连 PG，批量读更快），
两者是不同层次的工具，不要混用。
"""

from __future__ import annotations

import json
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Iterator

DEFAULT_BASE = "http://127.0.0.1:8788"

#: 服务端 `/api/candles` 的硬上限（`limit` 会被 clamp 到 1~5000）。
MAX_CANDLES_LIMIT = 5000


class ApiError(RuntimeError):
    """本地服务不可达或返回异常。"""


class ApiClient:
    """连本地 Rust 服务（默认 `127.0.0.1:8788`，可用 `BTCQUANT_API` 覆盖）。

    用法：
        api = ApiClient()
        api.health()
        api.candles("BTC-USDT", tf="1m", limit=10)
        api.bars("BTC-USDT-SWAP", tf="5m", limit=200)   # 需要 pandas
        api.funding("BTC-USDT-SWAP")
        api.position_tiers("BTC-USDT-SWAP")

    只读；所有请求都绕开系统代理——本机地址走代理会 502，这与 Rust 端
    `reqwest` 的 `no_proxy` 是同一个坑。连接被拒绝时按 `retries` 重试，
    HTTP 4xx/5xx 不重试（服务已经回答，重试只会掩盖错误）。
    """

    def __init__(
        self,
        base_url: str | None = None,
        timeout: float = 15.0,
        *,
        retries: int = 1,
        backoff: float = 0.2,
    ):
        if retries < 0:
            raise ValueError("retries 不能为负")
        if backoff < 0:
            raise ValueError("backoff 不能为负")
        if not isinstance(timeout, (int, float)) or timeout <= 0:
            raise ValueError("timeout 必须是正数")
        self.base = (
            base_url or os.environ.get("BTCQUANT_API") or DEFAULT_BASE
        ).rstrip("/")
        parsed = urllib.parse.urlparse(self.base)
        if parsed.scheme not in ("http", "https") or not parsed.netloc:
            raise ValueError("base_url 必须是 http(s)://host:port，拒绝 file/其它协议")
        self.timeout = timeout
        self.retries = retries
        self.backoff = backoff
        # 本机地址绝不能走系统代理：urllib 默认会读 HTTP_PROXY，然后 502。
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    @property
    def base_url(self) -> str:
        """当前连的服务地址。打印出来能确认脚本拿的是不是 UI 那个源。"""
        return self.base

    # ---------------------------------------------------------- 底层

    def _get(self, path: str, **params: Any) -> Any:
        query = {k: v for k, v in params.items() if v is not None}
        url = self.base + path
        if query:
            url += "?" + urllib.parse.urlencode(query)

        last: Exception | None = None
        for attempt in range(self.retries + 1):
            try:
                with self._opener.open(url, timeout=self.timeout) as resp:
                    return json.load(resp)
            except urllib.error.HTTPError as e:
                detail = e.read(2048).decode("utf-8", errors="replace")
                try:
                    payload = json.loads(detail)
                except json.JSONDecodeError:
                    pass
                else:
                    if isinstance(payload, dict) and isinstance(payload.get("error"), str):
                        detail = payload["error"]
                raise ApiError(f"服务请求失败 HTTP {e.code}（{path}）：{detail}") from e
            except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
                last = e
                if attempt < self.retries:
                    time.sleep(self.backoff * (2**attempt))
                    continue
                raise ApiError(
                    f"连不上本地服务 {self.base}：{e}\n"
                    f"请确认行情服务已启动（.\\env\\quant.ps1 start 会一并拉起）"
                ) from e
            except json.JSONDecodeError as e:
                raise ApiError(f"服务返回的不是 JSON：{e}") from e
        raise ApiError(f"连不上本地服务 {self.base}：{last}")  # pragma: no cover

    # ---------------------------------------------------------- 服务

    def health(self) -> dict:
        """服务与数据库状态（`ok` / `db` / `live_clients` / `now`）。"""
        return self._get("/api/health")

    def is_up(self) -> bool:
        """服务是否可用。探活失败返回 False，不抛异常。"""
        try:
            self.health()
        except ApiError:
            return False
        return True

    def server_time(self) -> int | None:
        """服务端 unix 秒；老版本服务没这个字段时返回 None。"""
        now = self.health().get("now")
        return int(now) if now is not None else None

    def instruments(self) -> list[dict]:
        """全部品种及其合约参数（ct_val / lot_sz / tick_sz / max_lever）。"""
        return self._get("/api/instruments")

    def ticker(self, inst: str) -> dict:
        """24 小时统计：最新价、涨跌幅、最高、最低、成交量。"""
        return self._get("/api/ticker", inst=inst)

    def status(self) -> dict:
        """采集链路全景：`server` / `db` / `okx` / `live_clients` / `instruments`。

        每个品种带 `bars`、`first_ts`、`last_ts` 和**未修复缺口数** `gaps_open`。
        判断"数据能不能用于回测"看缺口数，不要看 WebSocket 是否连着。
        """
        return self._get("/api/status")

    def coverage(self, inst: str, tf: str = "1m") -> dict:
        """某品种的数据覆盖：根数、首尾时间、缺失根数、缺口区间列表。"""
        return self._get("/api/coverage", inst=inst, tf=tf)

    def derivs(self, inst: str) -> dict:
        """衍生品快照：资金费率、下次结算倒计时、持仓量与 1h 变化。"""
        return self._get("/api/derivs", inst=inst)

    # ---------------------------------------------------------- K 线

    def mark_candles(self, inst: str, limit: int = 500, end: int | None = None) -> list[dict]:
        """独立历史标记分钟线；v 固定为 0，不得用作撮合容量。"""
        if limit < 1:
            raise ValueError("limit 必须 ≥ 1")
        return self._get("/api/mark-candles",inst=inst,tf="1m",limit=min(int(limit),MAX_CANDLES_LIMIT),end=end).get("bars",[])

    def candles(
        self,
        inst: str,
        tf: str = "1m",
        limit: int = 500,
        end: int | None = None,
        *,
        require_collected: bool = False,
    ) -> list[dict]:
        """K 线原始列表（价格是字符串，避免浮点误差）。

        `end` 传 unix 秒表示"只要这个时间之前的"，用于向左翻页。
        `require_collected=True` 用于回测，读取持续采集或主动下载的数据，排除临时浏览的行情。
        """
        if limit < 1:
            raise ValueError("limit 必须 ≥ 1")
        limit = min(int(limit), MAX_CANDLES_LIMIT)
        resp = self._get(
            "/api/candles", inst=inst, tf=tf, limit=limit, end=end,
            require_collected="true" if require_collected else None,
        )
        # 新服务会直接拒绝；同时兼容返回来源元数据的服务。
        if require_collected and resp.get("collected") is False:
            raise ApiError(f"{inst} 当前仅提供临时行情，暂不支持回测")
        return resp.get("bars", [])

    def iter_candles(
        self,
        inst: str,
        tf: str = "1m",
        limit: int = 500,
        end: int | None = None,
        max_bars: int | None = None,
    ) -> Iterator[dict]:
        """向左翻页产出 K 线（新 → 旧），自动处理分页与边界。

        服务端按 `ts < end` 返回；每页以本页最老一根为新游标。
        非法游标在交付下一页之前报错，避免重复数据或静默截断。
        """
        if max_bars is not None and max_bars <= 0:
            raise ValueError("max_bars 必须为正")
        if limit < 1:
            raise ValueError("limit 必须 ≥ 1")
        limit = min(int(limit), MAX_CANDLES_LIMIT)
        cursor = end
        seen = 0
        while True:
            rows = self.candles(inst, tf=tf, limit=limit, end=cursor)
            if not rows:
                return
            oldest = min(int(row["ts"]) for row in rows)
            if cursor is not None and (oldest >= cursor or any(int(row["ts"]) >= cursor for row in rows)):
                raise ApiError("K 线分页未严格向前推进")
            for row in rows:
                yield row
                seen += 1
                if max_bars is not None and seen >= max_bars:
                    return
            cursor = oldest

    def bars(
        self,
        inst: str,
        tf: str = "1m",
        limit: int = 500,
        end: int | None = None,
    ):
        """K 线转成 pandas DataFrame（ts/index + o/h/l/c/v）。

        没装 pandas 就返回 list[dict]——不强制依赖。
        """
        rows = self.candles(inst, tf=tf, limit=limit, end=end)
        try:
            import pandas as pd  # type: ignore
        except ImportError:
            return rows

        frame = pd.DataFrame(
            {
                "ts": [r["ts"] for r in rows],
                "open": [float(r["o"]) for r in rows],
                "high": [float(r["h"]) for r in rows],
                "low": [float(r["l"]) for r in rows],
                "close": [float(r["c"]) for r in rows],
                "vol": [float(r["v"]) for r in rows],
            }
        )
        if not frame.empty:
            frame["ts"] = pd.to_datetime(frame["ts"], unit="s", utc=True)
            frame = frame.set_index("ts").sort_index()
        return frame

    # ---------------------------------------------------------- 合约数据

    def funding(
        self, inst: str, start: int | None = None, end: int | None = None
    ) -> list[dict]:
        """资金费率历史（unix 秒，区间 `[start, end)`；不给就是全部）。"""
        rows = self._get("/api/funding", inst=inst, start=start, end=end)
        return list(rows)

    def funding_windows(self, inst: str, start: int, end: int):
        """返回已核验资金费率窗口，起止为毫秒，第三项表示本地结算记录是否存在。"""
        return self._get("/api/funding/coverage", inst=inst, start=start, end=end)

    def position_tiers(self, inst: str) -> list[dict]:
        """保证金阶梯（`min_sz` / `max_sz` / `mmr`），按档位升序。"""
        rows = self._get("/api/position-tiers", inst=inst)
        return list(rows)


__all__ = ["ApiClient", "ApiError", "DEFAULT_BASE"]
