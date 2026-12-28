# btcquant API 参考

> 版本：`0.6.1`

> 范围：`python/btcquant` 的公开 Python API。
> 定位：**函数式 API 优先**，类式 `Strategy` 保留给需要完整生命周期的策略。
> 没有模块级 `initialize` / `g` / `run_daily` 兼容层。

## 0. 行情数据约定

SDK 从本地服务读取行情。编写策略前，请先确认以下约定。

- `ts` 是 K 线**开盘时间**还是收盘时间？是 UTC 还是本地时间？
- `closed=false` 的最后一根能不能进回测？
- 1m 聚合成 5m 时，中间缺一分钟怎么办？补零、前值填充，还是拒绝？
- 价格在 API 里是 JSON 字符串、`Decimal`，还是 pandas 的 `float`？
- 永续的 `size=1` 是 1 张还是 1 个币？`contract_size` 从哪里来？
- 资金费率正号是谁付给谁？保证金阶梯用哪一天的快照？
- 服务返回了 5000 根就够了吗？长区间分页有没有停下？

这些不是“数据内容”，而是**数据语义**。没有它们，调用会成功，结果却可能是未来函数、
错误的仓位或对不上的净值。所以本文把数据契约直接放在第 3 节，**不再单独维护一份
数据文档**；你有的数据仍然是唯一数据源，文档只规定怎么读、怎么解释、哪些情况必须拒绝。

---

## 1. 安装与导入

内置运行时已经把 `python/` 放进 `PYTHONPATH`，桌面端、Notebook 和回测脚本不需要安装：

```python
from btcquant import (
    BacktestConfig,
    BacktestEngine,
    BacktestResult,
    Bar,
    BarSeries,
    Context,
    Fees,
    Fill,
    HttpDataClient,
    Instrument,
    MemoryData,
    Order,
    OrderStatus,
    Position,
    Side,
    Strategy,
    backtest,
    buy_and_hold,
    fetch_bars,
    get_instrument,
    market_rules,
    render_text,
)
```

独立开发环境：

```powershell
pip install -e "python[research,dev]"
# 需要 DataClient 直连 PostgreSQL 时：
pip install -e "python[pg]"
```

版本：

```python
import btcquant
print(btcquant.__version__)   # 0.5.0
```

---

## 2. 函数式 API（推荐）

不写类、不拼 `BacktestConfig`，只写一个 `strategy(ctx, bar)` 函数：

```python
from datetime import datetime, timedelta, timezone
from btcquant import backtest


def strategy(ctx, bar):
    closes = ctx.state.setdefault("closes", [])
    closes.append(bar.close)
    if len(closes) < 20:
        return

    ma20 = sum(closes[-20:]) / 20
    if ma20 < bar.close and ctx.position == 0:
        ctx.buy(0.01)          # 现货=0.01 BTC；永续这里应填“张数”
    elif ma20 > bar.close and ctx.position > 0:
        ctx.close()


end = datetime(2026, 11, 12, tzinfo=timezone.utc)
result = backtest(
    "BTC-USDT",
    start=end - timedelta(days=7),
    end=end,
    strategy=strategy,
    timeframe="5m",
    cash="10000",
)
print(result.metrics["total_return"])
```

### 2.1 `ctx` 只暴露常用动作

| 属性/方法 | 说明 |
|---|---|
| `ctx.now` | 当前 K 线时间，不是墙钟 |
| `ctx.cash` / `ctx.equity` | 现金 / 权益 |
| `ctx.position` | 当前持仓数量，带方向；现货不能为负 |
| `ctx.avg_price` | 当前持仓均价 |
| `ctx.state` | 本次回测专属 dict，用来存 `closes` 等状态 |
| `ctx.buy(sz, ...)` | 买入；数量单位按品种（现货=币，永续=张） |
| `ctx.sell(sz, ...)` | 卖出/做空；现货卖出不能超过持仓 |
| `ctx.close()` | 平掉当前品种全部持仓 |
| `ctx.cancel(coid)` / `ctx.cancel_tag(tag)` | 撤单 |
| `ctx.account()` | `cash/equity/position_sz/position_avg_px` |

`buy/sell` 还支持 `type="limit"`、`px=...`、`stop`、`reduce_only`、`tag`。
所有订单仍然是 **next-bar fill**；在 `t` 收盘时下的单最早在 `t+1` 成交。

> `ctx.close()` 只是“平掉当前持仓”的快捷方式，**不返回订单对象**。如果策略需要
> 跟踪/撤销这张平仓单，改用 `ctx.sell(pos, reduce_only=True)`（多仓）或
> `ctx.buy(-pos, reduce_only=True)`（空仓），它们会返回 `Order`。

### 2.2 常用函数

```python
def backtest(
    inst: str,
    start: datetime,
    end: datetime,
    strategy: Callable[[SimpleContext, Bar], None],
    *,
    timeframe: str = "5m",
    cash: Decimal | str | int | float = "10000",
    leverage: Decimal | str | int | float = "1",
    fees: Fees | None = None,
    slippage_bps: Decimal | str | int | float = "1",
    participation_cap: Decimal | str | int | float = "0.1",
    include_funding: bool | None = None,
    allow_liquidation: bool | None = None,
    use_position_tiers: bool | None = None,
    maintenance_margin_ratio: Decimal | str | int | float = "0.005",
    data=None,
    on_start=None,
    on_fill=None,
    on_funding=None,
    on_data_gap=None,
    on_end=None,
) -> BacktestResult: ...
```

| 函数 | 用途 |
|---|---|
| `backtest(inst, start, end, strategy, ...)` | 一行跑完回测 |
| `buy_and_hold(inst, start, end, size, ...)` | 买入后持有到期 |
| `fetch_bars(inst, start, end, timeframe)` | 直接取 `BarSeries` |
| `get_instrument(inst)` | 取 `lot_sz/ct_val/max_lever` 等参数 |
| `market_rules(inst)` | 返回该品种的 OKX 规则快照 |

`backtest` 的常用参数：`timeframe`、`cash`、`leverage`、`fees`、
`slippage_bps`、`participation_cap`、`include_funding`、`allow_liquidation`、
`use_position_tiers`、`maintenance_margin_ratio`。不传的项按品种自动取默认值。

### 2.3 OKX 现货 vs 永续

| 规则 | SPOT | SWAP |
|---|---|---|
| 数量单位 | base（如 BTC） | 张（`ct_val` 个 base/张） |
| 做空 | 不允许 | 允许 |
| 杠杆 | 不支持，`leverage` 必须为 1 | 支持，不能超过 `maxLever` |
| 资金费 | 无 | 有，按 `funding` 记录结算 |
| 强平 | 无 | 有，按维持保证金率/阶梯检查 |
| 保证金阶梯 | 无 | 有 |
| 手续费 | 现货 maker/taker | 永续 maker/taker |

函数式 API 会强制检查这些差异：

```python
from btcquant import market_rules

r = market_rules("BTC-USDT-SWAP")
print(r.size_unit, r.can_short, r.supports_funding, r.max_leverage)

# 现货传 leverage="2" 会直接报错；永续超过 maxLever 也会报错。
```

### 2.4 可选回调

`backtest` 还接受 `on_start`、`on_fill`、`on_funding`、`on_data_gap`、`on_end`，
签名分别对应 `(ctx)`、`(ctx, fill)`、`(ctx, rate, payment)`、
`(ctx, start, end, missing)`、`(ctx)`。不传就使用默认空实现。

函数式策略和类式策略一样会做静态确定性检查：`datetime.now()`、`time.time()`、
网络库、无种子随机都会被拒绝；状态请放在 `ctx.state`，不要用模块全局变量。

### 2.5 进阶：类式 API

需要管理状态或处理成交回调时，可以继承 `Strategy`。参见下文双均线脚本中的 `MaCrossStrategy`。回测品种由 `BacktestConfig.inst` 决定。

### 2.6 完整可运行示例：双均线趋势 + 固定止损

[双均线测试策略](../python/strategies/ma_cross.py) 可直接导入桌面。脚本的 `main()` 使用 BTC-USDT 分钟线，初始资金 10,000 USDT，每次下单 100 USDT。快线高于慢线且空仓时买入。快线低于慢线、收盘亏损达到 0.5% 或收盘盈利达到 1% 时发出全平意图。若只成交部分，后续继续退出。

脚本选择 `close_only=True`，历史回测和模拟都在收盘时计算信号。桌面参数表单直接调用同一策略类，保留原生数量和盘中 STOP、LIMIT 保护单的撮合方式。

在仓库根目录运行以下命令。修改 `main()` 中的 `fast`、`slow` 和 `size` 可以测试不同参数。

```powershell
$env:PYTHONPATH = (Resolve-Path .\python).Path
.\runtime\python312\python.exe -s -B .\python\strategies\ma_cross.py
```

---

## 3. 数据 API 与数据契约

### 3.1 三层数据接口

| 接口 | 用途 | 是否经过 Rust 服务 | 精度 |
|---|---|---|---|
| `ApiClient` | 原始 HTTP：健康检查、K 线、资金费、合约参数 | 是 | 字符串 / dict |
| `HttpDataClient` | 回测用数据源，和 `BacktestEngine` 对接 | 是 | `Decimal` |
| `DataClient` | 直连 PostgreSQL，批量研究/离线任务 | 否 | `Decimal` |

桌面端回测、Notebook、`--run-script` 默认用 `HttpDataClient`。
内置运行时没有 `psycopg`，**不要**在桌面脚本里用 `DataClient`；它需要额外安装 `[pg]`。

### 3.2 基础类型

#### `Instrument`

```python
@dataclass(frozen=True)
class Instrument:
    inst_id: str
    inst_type: str          # "SPOT" / "SWAP"
    ct_val: Decimal | None  # 合约面值；现货为 None
    lot_sz: Decimal         # 下单数量步长
    min_sz: Decimal         # 最小下单量
    tick_sz: Decimal        # 最小价格变动
    max_lever: Decimal | None

    @property
    def is_swap(self) -> bool: ...
    @property
    def contract_size(self) -> Decimal: ...
```

- 永续的 `size` 单位是**张**；1 张对应 `contract_size` 个 base。
- 现货的 `contract_size` 固定为 `1`，因此同一套金额公式可以复用。
- `lot_sz` / `min_sz` / `tick_sz` 都是交易所精度，不能自己猜。

#### `Bar`

```python
@dataclass(frozen=True)
class Bar:
    ts: datetime      # UTC aware，K 线开盘时间
    open: Decimal
    high: Decimal
    low: Decimal
    close: Decimal
    vol: Decimal
    is_closed: bool   # 这根 K 线是否已经完整收盘
```

- `ts` 是**开盘时间**。比如 5m 的 `00:05` K 线覆盖 `[00:05, 00:10)`。
- `ts` 必须是 UTC aware；本地时间会直接报错。
- `high >= max(open, close)`、`low <= min(open, close)`，脏 OHLC 会报错，不静默修复。
- 只有 `is_closed=True` 的 K 线才允许进入回测。

#### `FundingRate`

```python
@dataclass(frozen=True)
class FundingRate:
    ts: datetime
    rate: Decimal
```

`rate` 是单次结算费率。正费率时多头付、空头收；金额按持仓名义价值计算。

#### `BarSeries`

```python
class BarSeries(Sequence[Bar]):
    inst: str
    timeframe: str

    def __len__(self) -> int: ...
    def __getitem__(self, i) -> Bar: ...
    def step(self) -> timedelta: ...
    def slice(self, start=None, end=None) -> "BarSeries": ...
    def gaps(self) -> list[tuple[datetime, datetime, int, int]]: ...
    def to_pandas(self): ...
    def to_polars(self): ...
```

- 构造时按 `ts` 升序排序，并对同一个 `ts` 去重（后到的覆盖先到的）。
- `first_ts` / `last_ts` 为 `None` 表示空序列。
- `gaps()` 返回 `(缺口开始, 缺口结束, 缺失根数, 后一根下标)`，**不会补假数据**。
- `to_pandas()` / `to_polars()` 是研究层视图，价格会转成 `float`；回测记账仍用 `Decimal`。

### 3.3 `ApiClient`：原始 HTTP 数据

```python
from btcquant import ApiClient

api = ApiClient()                 # 默认 http://127.0.0.1:8788
api = ApiClient("http://127.0.0.1:8788", timeout=10.0, retries=2)
```

服务地址优先取构造参数，其次环境变量 `BTCQUANT_API`，最后默认值。
客户端只读，且会绕开系统代理（本机服务走代理通常会 502）。

| 方法 | 返回 | 说明 |
|---|---|---|
| `base_url` | `str` | 当前连接地址 |
| `health()` | `dict` | 服务、DB、实时连接状态 |
| `is_up()` | `bool` | 探活失败返回 `False`，不抛异常 |
| `server_time()` | `int \| None` | 服务端 Unix 秒 |
| `instruments()` | `list[dict]` | 全部品种与合约参数 |
| `ticker(inst)` | `dict` | 24h 最新价、涨跌幅、高低、成交量 |
| `status()` | `dict` | 采集链路、各品种 `bars/first_ts/last_ts/gaps_open` |
| `coverage(inst, tf="1m")` | `dict` | 根数、首尾时间、缺口列表 |
| `derivs(inst)` | `dict` | 资金费率、下次结算、持仓量快照 |
| `candles(inst, tf="1m", limit=500, end=None)` | `list[dict]` | 原始 K 线；价格是字符串 |
| `iter_candles(...)` | `Iterator[dict]` | 从新到旧分页；适合拼接长区间 |
| `bars(...)` | DataFrame 或 `list[dict]` | 研究用；有 pandas 时返回 DataFrame |
| `funding(inst, start=None, end=None)` | `list[dict]` | 资金费率历史，Unix 秒，`[start,end)` |
| `position_tiers(inst)` | `list[dict]` | 保证金阶梯 |

`candles()` 的关键限制：

- `limit` 会被截断到 `1..5000`。
- `end` 是 Unix 秒，语义是 `ts < end`；用于向左翻页。
- 每行字段为 `ts/o/h/l/c/v/closed`，价格和数量是字符串。
- `iter_candles()` 是**新 → 旧**产出；需要旧 → 新时自己反转或排序。

```python
rows = api.candles("BTC-USDT", tf="5m", limit=200)
rows = list(reversed(rows))       # 按时间升序
```

#### 3.3.1 搜索标的与「临时标的」

桌面端可以切到交易所上的任意产品，靠的是新加的一个只读接口：

```
GET /api/search?q=XAU&limit=20
→ [{"inst_id":"XAU-USDT-SWAP","inst_type":"SWAP","base_ccy":"XAU",
    "quote_ccy":"USDT","state":"live","tick_sz":"0.1","ct_val":"0.001","collected":false},
   {"inst_id":"XAUT-USDT","inst_type":"SPOT","base_ccy":"XAUT",
    "quote_ccy":"USDT","state":"live","tick_sz":"0.1","ct_val":null,"collected":false}, ...]
```

- `q` 可以只写币种（`BTC`）、写交易对（`BTC-USDT`）、写完整 instId，或者干脆
  不写分隔符（`XAUUSDT`）。空 `q` 返回热门列表。`limit` 截断到 `1..50`。
- 俗称也认：`gold` / `黄金` → `XAU`，`比特币` → `BTC`。
- **OKX 没有 `XAU-USDT` 现货，但有 `XAU-USDT-SWAP`（黄金永续）**；黄金的现货产品是
  `XAUT-USDT`（Tether Gold）和 `PAXG-USDT`。输入 `XAUUSDT` 时完全匹配的
  `XAU-USDT-SWAP` 排第一，`XAUT-USDT` 紧随其后。
- 排序规则在服务端（`server-core/src/symbols.rs`）：完全匹配 > 币种+计价货币 >
  币种前缀 > 子串；USDT 计价和状态为 live 的略微靠前。

同一品种可以临时查看行情，也可以单独下载历史数据。下载不会改变持续采集清单。

| 数据来源 | 行情和回测 |
| --- | --- |
| 持续采集 | 本机数据库保存分钟线，可用于回测。停止采集会保留历史数据。每次最多读取 5,000 根 K 线 |
| 主动下载 | 在「设置 → 数据管理」选品种和起止日期。未采集过的品种只用已下载且已收盘的分钟线回测 |
| 临时浏览 | 按需向交易所获取，每次最多 300 根 K 线。临时报价和零星实时记录不能用于回测 |

`HttpDataClient.bars()` 的分页请求带有 `require_collected=true`。如果品种既未采集过，也没有下载过历史分钟线，服务返回 HTTP 400。
`ApiClient.candles()` 和 `HttpDataClient.candles()` 仍可用于临时浏览。

**数据管理接口**

`POST /api/history/batch` 和 `POST /api/history/gaps` 都接受下列 JSON。时间为 UTC Unix 秒，按完整分钟对齐，起点包含，终点不包含。每批 1 到 50 个品种，重复项按第一次出现的顺序保留。

```json
{"insts":["BTC-USDT","ETH-USDT-SWAP"],"start":1711929600,"end":1712016000}
```

- `gaps` 返回成交价 `trades`，永续另有标记价格 `marks` 和资金费率 `funding`。分钟线的 `missing` 和 `count` 分别是缺失分钟数和缺口段数，`ranges` 列出前 20 段的起止秒数。若已知上市时间，跨上市日会返回 `listed_at` 并从上市分钟开始检查，整段早于上市只返回 `before_listing`。
- 资金费率的 `missing` 是已发现缺失的结算记录数。`ranges` 中一对相同的时间戳表示一个结算时点。`verified` 表示查询窗口是否连续覆盖请求区间，需同时满足 `verified=true` 和 `missing=0` 才算完整。没有核验依据时不会按固定间隔构造费率。
- `GET /api/funding/coverage` 接收 `inst`、`start`、`end`（Unix 秒），返回与请求区间相交的核验窗口。每条为 `[结算毫秒, 核验截止毫秒, 本地是否有此费率]`。一条早于起点的记录可证明起点至下一结算点之间没有结算。
- `batch` 按顺序执行下载。每个服务同时只运行一个任务。传入 `"repair":true` 时重新核对全部缺口，补齐缺失分钟并按需重新拉取资金费率。单品种下载仍可用 `POST /api/history/download`，请求示例为 `{"inst":"ETH-USDT","start":1711929600,"end":1712016000}`。
- `GET /api/status` 的 `download.items` 提供各品种状态、写入数和消息。单个品种失败后继续下一项。`POST /api/history/cancel` 接受 `{"id":123}`（将 123 替换为实际任务编号），停止当前项和剩余项，保留已写入的数据。重新提交未完成的品种会跳过已完整的分钟。
- `GET /api/history/ranges` 按结束时间倒序返回可回测的连续成交分钟区间，每项包含品种代码和起止秒数。`POST /api/collection` 接受 `{"inst":"ETH-USDT","enabled":true}`，传 `false` 停止持续采集并保留历史。返回值与 `GET /api/status` 的 `history` 相同。采集选择按数据库保存，覆盖对应品种的 `INSTRUMENTS` 初始配置。

`GET /api/candles` 在原有 `inst/tf/bars` 外增加来源与显示元数据：

| 字段 | 含义 |
|---|---|
| `collected` | 普通查询表示当前是否持续采集。要求回测数据时表示本地数据可用于回测，仍需核对日期覆盖 |
| `has_more` | 非空页允许继续向前翻页；为 `false` 时停止，不能按本次返回根数推断历史已到底 |
| `tick_sz` | 当前产品的价格步长字符串；不可用时为 `null` |
| `counterpart_available` | 交易所目录是否存在对应现货/永续；目录未加载时可为 `null` |

非原生周期仍最多返回 300 根，实际根数取决于可用的基础周期窗口；末尾刷新复用历史缓存，
不会将左端缺少开头分钟的聚合桶作为完整历史展示。6H / 12H / 日线使用
`6Hutc/12Hutc/1Dutc`，与本地 UTC 聚合保持一致，参数口径见
[OKX 官方说明](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-candlesticks)。

桌面周期选择弹窗提供 `1m/5m/10m/30m/1H/5H/1D/5D/1W/1M/1Y`。
`1M` 表示自然月，与 `1m` 分钟区分；`1W` 从 UTC 周一开始，`1Y` 从 UTC 1 月 1 日开始。
临时行情的 `10m/5H/5D/1Y` 分别由 `5m/1H/1Dutc/1Mutc` 聚合；不完整周期保持 `closed=false`。
已采集数据的五日、周、月、年线共用服务端日线缓存，日线由 PostgreSQL 聚合，
后续只更新最近两天，长周期在内存生成。相同品种的并发请求共用一份缓存，避免重复扫描历史。
临时行情按基础周期缓存，初次仅取一页，向左翻页时再取更早历史，不连续下载大量页面。

实时写入器可能保存临时品种的部分分钟线。这些记录不会自动变为已下载的历史数据。

### 3.4 `HttpDataClient`：回测数据源

```python
from btcquant import HttpDataClient

data = HttpDataClient(page_size=5000, timeout=30.0, retries=1)
```

| 方法 | 返回 | 说明 |
|---|---|---|
| `base_url()` | `str` | 当前服务地址 |
| `health()` | `dict` | 服务状态 |
| `check()` | `dict` | `health` + 可用品种数 |
| `ticker(inst)` | `dict` | 24h 行情 |
| `status()` | `dict` | 采集状态与缺口 |
| `coverage(inst, tf)` | `dict` | 数据覆盖 |
| `derivs(inst)` | `dict` | 衍生品快照 |
| `candles(inst, tf, limit, end)` | `list[dict]` | 原始 K 线 |
| `instruments()` | `dict[str, Instrument]` | 全部品种，有缓存 |
| `instrument(inst_id)` | `Instrument` | 单品种；不存在抛 `ApiError` |
| `refresh_instruments()` | `dict[str, Instrument]` | 清缓存重拉 |
| `bars(inst, start, end, timeframe="1m")` | `BarSeries` | 回测用 K 线 |
| `funding(inst, start, end)` | `list[FundingRate]` | 资金费 |
| `position_tiers(inst)` | `list[tuple]` | `(min_sz, max_sz, mmr)` |

`bars()` 的契约：

- `start` / `end` 必须带时区，且 `start < end`，区间为 **`[start, end)`**。
- 内部按 1m 分页读取，再用 UTC 对齐聚合到 `timeframe`；不会因为单页 5000 根截断长区间。
- 聚合周期只有在**每个基础分钟都存在、连续、且已收盘**时才是 `is_closed=True`。
- `HttpDataClient` 与 `DataClient` 分别通过本地服务和 PostgreSQL 的 `market.backtest_candle_1m` 读取已收盘且允许回测的分钟。`MemoryData.load` 会保留来自这些客户端的核验信息。预检在 `on_start` 前执行，历史不完整或请求从上市前开始时给出时间与操作建议。直接构造的自定义数据源和旧归档保留原有行为。
- 若永续合约开启 `include_funding`，预检会将费率记录与历史分页核验窗口逐一比对。已验证的无结算区间可以正常运行。缺失记录、覆盖无法核实均会停止回测。仅在有意忽略资金费率的实验中使用 `include_funding=False`。
- 价格、数量全程 `Decimal`。

```python
from datetime import datetime, timezone
from btcquant import HttpDataClient

start = datetime(2026, 11, 1, tzinfo=timezone.utc)
end = datetime(2026, 11, 8, tzinfo=timezone.utc)
bars = HttpDataClient().bars("BTC-USDT-SWAP", start, end, "5m")
print(len(bars), bars.timeframe, bars[0].ts, bars[0].is_closed)
print(bars.gaps())
```

### 3.5 `DataClient`：直连 PostgreSQL（可选）

```python
from btcquant import DataClient

with DataClient() as data:          # 需要 DATABASE_URL 和 psycopg
    inst = data.instrument("BTC-USDT")
    bars = data.bars("BTC-USDT", start, end, timeframe="5m")
    funding = data.funding("BTC-USDT-SWAP", start, end)
    tiers = data.position_tiers("BTC-USDT-SWAP")
```

它和 `HttpDataClient` 返回同样的 `Instrument` / `BarSeries` / `FundingRate`，
但绕过了 Rust 服务。**桌面端不要混用**：UI 和脚本必须看同一份数据，
否则你会在两个地方看到不同的缺口和净值。

### 3.6 `MemoryData`：复用已取到的数据

参数扫描或“同一段数据跑多组参数”时，重复调用 `bars()` 会重复 HTTP 分页与
聚合。`MemoryData` 把一份 `BarSeries` + `Instrument` + 资金费/保证金阶梯固定
在内存里，之后每次回测复用：

```python
from btcquant import HttpDataClient, MemoryData

client = HttpDataClient()
data = MemoryData.load(client, "BTC-USDT-SWAP", start, end, "5m")
# data 可以反复传给 BacktestEngine / backtest(..., data=data)
```

`MemoryData.load(data, inst, start, end, timeframe)` 只取一次数；也可以直接
`MemoryData(bars, instrument, fundings, tiers)` 构造。它只承载一个品种，传入
其它 `inst` 会抛 `KeyError`；`bars()` 仍按 `[start, end)` 过滤并按需聚合。

### 3.7 数据使用规则（必须遵守）

1. **时间**：全部用 UTC aware `datetime`；区间统一 `[start, end)`。
2. **未收盘**：引擎只吃 `is_closed=True`；不要自己把最后一根未收盘 K 线塞进去。
3. **聚合**：高周期必须是 1m 完整、连续、UTC 对齐聚合；缺一分钟就整根 `closed=False`。
4. **缺口**：缺口不补。报告会列出 `gaps`；数据可靠性看 `status()/coverage()` 的缺口，不要看 WebSocket 是否连着。
5. **精度**：价格、数量、手续费、净值用 `Decimal`；只有指标和研究 DataFrame 转 `float`。
6. **合约**：永续数量是张数，金额换算必须乘 `contract_size`；现货按 1 处理。
7. **资金费**：结算时先改现金，再回调 `on_funding`；`payment > 0` 表示策略付出。
8. **保证金阶梯**：`position_tiers()` 返回最新一次同步的快照，不是历史版本。

---

## 4. 回测配置 `BacktestConfig`

```python
BacktestConfig(
    inst="BTC-USDT-SWAP",
    start=datetime(...),        # UTC aware
    end=datetime(...),          # UTC aware，end 不包含
    initial_cash=Decimal("10000"),
    timeframe="5m",
    slippage_bps=Decimal("1"),
    participation_cap=Decimal("0.1"),
    leverage=Decimal("1"),
    allow_liquidation=True,
    include_funding=True,
    maintenance_margin_ratio=Decimal("0.005"),
    use_position_tiers=True,
    fees=Fees(...),
)
```

| 字段 | 默认 | 说明 |
|---|---|---|
| `inst` | 必填 | 品种，例如 `BTC-USDT` / `BTC-USDT-SWAP` |
| `start` / `end` | 必填 | UTC aware，`start < end`，`[start, end)` |
| `initial_cash` | `10000` | 初始现金，必须大于 0 |
| `timeframe` | `"1m"` | 1m~1440m、1h~24h、1D、5D、1W、1M、1Y |
| `slippage_bps` | `1` | 固定比例滑点，单位 bps |
| `participation_cap` | `0.1` | 单笔最多吃当根成交量的比例，`(0,1]` |
| `leverage` | `1` | 合约保证金杠杆，至少 1 |
| `allow_liquidation` | `True` | 是否执行强平检查 |
| `include_funding` | `True` | 永续是否结算资金费 |
| `maintenance_margin_ratio` | `0.005` | 无阶梯数据时的维持保证金率 |
| `use_position_tiers` | `True` | 是否使用服务端保证金阶梯 |
| `fees` | `None` | 为 `None` 时用 `Fees()` 默认费率 |

构造时就会校验时区、区间、数字有限性、周期、现金、杠杆、参与率等；
错误配置在取数和撮合前失败，不会跑出一个“看起来正常”的结果。

---

## 5. 策略 API

### 5.1 生命周期

```python
class Strategy:
    inst: str = ""

    def on_start(self, ctx: Context) -> None: ...
    def on_bar(self, ctx: Context, bar: Bar) -> None: ...
    def on_fill(self, ctx: Context, fill: Fill) -> None: ...
    def on_funding(self, ctx: Context, rate: Decimal, payment: Decimal) -> None: ...
    def on_data_gap(self, ctx: Context, start: datetime, end: datetime, missing: int) -> None: ...
    def on_end(self, ctx: Context) -> None: ...
```

调用顺序（每根 K 线）：

```text
资金费结算 → 上一根及更早的挂单成交 → 盯市 → 强平检查
→ 缺口回调 → on_bar（这里下的单最早下一根成交）
```

- `on_fill` 发生在该根 K 线撮合之后、`on_bar` 之前。
- `on_funding` 中的 `ctx.equity` 已经反映本次资金费结算。
- `on_end` 只调用一次；期末持仓不强制平仓，净值按最后收盘价盯市。
- 策略状态放在 `self` 上；不要依赖模块全局变量，否则多实例/多进程会互相污染。

### 5.2 `Context`

```python
class Context:
    @property
    def now(self) -> datetime: ...      # 当前事件时间，不是墙钟
    @property
    def cash(self) -> Decimal: ...
    @property
    def equity(self) -> Decimal: ...
    @property
    def state(self) -> dict: ...          # 本次回测专属状态

    def position(self, inst: str) -> Position: ...
    def account(self, inst: str) -> AccountView: ...

    def submit(
        self,
        inst: str,
        side: Side | str,
        sz: Decimal | str | int,
        *,
        type: OrderType | str = OrderType.MARKET,
        px: Decimal | str | None = None,
        reduce_only: bool = False,
        tag: str = "",
        coid: str | None = None,
    ) -> Order: ...

    def cancel(self, coid: str) -> bool: ...
    def cancel_tag(self, inst: str, tag: str) -> int: ...
    def close_position(self, inst: str, tag: str = "exit") -> None: ...
```

`AccountView`：

```python
@dataclass
class AccountView:
    cash: Decimal
    equity: Decimal
    position_sz: Decimal
    position_avg_px: Decimal
```

下单规则：

- **next-bar fill**：在 `t` 收盘的 `on_bar` 里下的单，最早在下一根 K 线成交。
- 市价单按下一根开盘价加滑点成交；限价/止损按当根 OHLC 判断。
- `reduce_only=True` 只能减仓，不会反手；超出持仓的部分会被拒绝或截断。
- 无成交量不成交；单笔受 `participation_cap` 限制。
- 现货不能做空、不能透支；合约开仓校验初始保证金。
- `coid` 重复会被拒绝；不传则由引擎生成。
- `ctx.now` 在 `on_start` 之前不可用。

### 5.3 静态确定性检查

引擎启动时扫描策略类源码，命中以下内容直接拒绝：

| 禁止 | 原因 |
|---|---|
| `datetime.now/utcnow/today`、`time.time/monotonic/perf_counter` | 必须用 `ctx.now` |
| `requests` / `urllib` / `socket` / `aiohttp` / `httpx` | 策略不允许联网 |
| `random.random()` / `randint()` / `seed()` 等模块级随机 | 全局 RNG 状态不可复现 |
| `random.Random()` 无种子或种子不是字面量 | 回测必须逐位可复现 |

允许 `random.Random(42)`；会检查别名调用，例如 `import datetime as dt; dt.now()`。

这只是**防回测作弊**，不是安全沙箱；脚本仍以当前用户权限运行。

---

## 6. 引擎与结果

```python
engine = BacktestEngine(data, strategy, config)
result = engine.run()
```

`BacktestEngine` 要求 `data` 提供：

```python
data.bars(inst, start, end, timeframe) -> BarSeries
data.instrument(inst) -> Instrument
data.funding(inst, start, end) -> list[FundingRate]       # 永续
data.position_tiers(inst) -> list[tuple]                  # 可选
```

`BacktestResult`：

```python
@dataclass
class BacktestResult:
    config: BacktestConfig
    equity: list[EquityPoint]
    fills: list[Fill]
    rejected: list[Order]
    gaps: list[tuple]
    liquidated: bool
    metrics: dict
    data_summary: dict
    strategy_source: str | None      # 能取到策略类源码时的原文；取不到为 None

    @property
    def final_equity(self) -> Decimal: ...
```

`EquityPoint`：`ts / equity / cash / position / price`。`price` 用于计算基准指标；
自定义数据源可以留空，此时相对指标为 `None`。

`data_summary` 包含 `bars`、`first_ts`、`last_ts`、`skipped`、`funding_records`、
`tier_records` 等；报告会用它做覆盖与缺口提示。

`metrics` 由 `metrics.compute()` 生成，常用键：

```text
initial_cash / final_equity / total_return / annual_return / max_drawdown / mdd_start / mdd_end /
sharpe / sortino / volatility / calmar / longest_drawdown_bars / bars / exposure /
fills / closed_trades / win_rate / profit_factor / gross_profit / gross_loss /
avg_win / avg_loss / avg_loss_abs / expectancy / max_consecutive_losses /
trades_per_day / best_bar / worst_bar / fees / funding / turnover / realized_pnl /
rejected / liquidated / short_sample / return_on_turnover /
benchmark_return / benchmark_volatility / excess_return / alpha / beta /
tracking_error / information_ratio
```

相对指标（`benchmark_*` / `alpha` / `beta` / `tracking_error` /
`information_ratio`）以同一时间戳的 `EquityPoint.price` 为基准；没有价格时
这些键为 `None`，结构保持稳定。`profit_factor` 在没有亏损成交时为 `None`
（数学上是 ∞），完全没有成交时为 `0.0`；`avg_loss` 保留负号，正数幅度用
`avg_loss_abs`。所有浮点指标要么有限，要么为 `None`；`render_text(result)`
输出文本报告，也可以从包顶层直接导入。

引擎不会自动平仓，也不会把报告写成“策略一定赚钱”。回测结果只描述这段数据和
这组参数下的撮合结果。

---

## 7. 撮合层类型

```python
class Side(str, Enum):
    BUY = "buy"
    SELL = "sell"

class OrderType(str, Enum):
    MARKET = "market"
    LIMIT = "limit"
    STOP = "stop"

class OrderStatus(str, Enum):
    PENDING = "pending"
    FILLED = "filled"
    PARTIALLY_FILLED = "partially_filled"
    CANCELED = "canceled"
    REJECTED = "rejected"
```

`Request`：策略意图（`inst/side/sz/type/px/reduce_only/tag/coid`）。
`Order`：已提交订单（含 `filled_sz/avg_px/status/reject_reason/created_ts`）。
`Fill`：成交（`ts/inst/coid/side/sz/px/fee/liquidity/realized_pnl/tag/unit/contract_size`）。
`notional` 为成交名义金额：原生合约 `px × sz × contract_size`，USDT 模式直接为 `sz`。JSON 报告保存数量单位、名义金额和原生合约面值；USDT 记录的面值为 null。交易事件保存为 trades.json，运行及错误保存为 runtime.txt，不再自动导出 CSV。
原生部分成交会继续撮合并累计加权均价；USDT 的 IOC 余单撤销。`on_fill` 在每笔记账后、下一候选单撮合前调用，可看到本笔对应的现金与持仓，并可撤销后续订单。
`Position`：`inst/sz/avg_px/opened_ts`，`sz` 带方向，0 表示空仓。

`Fees`：

```python
Fees(
    spot_maker=Decimal("0.0008"),
    spot_taker=Decimal("0.0010"),
    swap_maker=Decimal("0.0002"),
    swap_taker=Decimal("0.0005"),
    min_fee=Decimal("0"),
)
```

滑点模型（`btcquant.broker`）：

- `FixedBpsSlippage(bps)`
- `FixedPriceSlippage(amount)`
- `PriceRelatedSlippage(rate)`
- `StepSlippage(steps)`

`BacktestBroker(slippage_model=...)` 可以替换 `BacktestConfig.slippage_bps` 的固定比例滑点；
不为 `None` 时优先使用模型。

---

## 8. 报告 API

`save_backtest()` 写入一个独立目录：

```text
report.json
equity.csv
fills.csv
rejections.csv
```

`report.json` 的 `schema_version` 固定为 **1**，必填字段：

```text
schema_version, config, metrics, data, warnings, equity, fills, rejections
```

可选字段 `metadata`（0.5.0 新增）记录可复现信息：

```text
sdk_version, python_version, platform, strategy_hash, strategy_source_bytes,
parameters_hash, data_fingerprint
```

- `strategy_hash` 是策略源码的 SHA-256；`strategy_source_bytes` 是源码字节数。
  取不到源码（如交互式定义）时两者分别为 `None` / `0`。报告**不保存源码正文**。
- `parameters_hash` 对排序后的 `parameters` 取 SHA-256。
- `data_fingerprint` 含 `inst` / `timeframe` / `bars` / `first_ts` / `last_ts` /
  `skipped` / `gaps` / `missing_bars` / `funding_records` / `tier_records`。
- 元数据**刻意不含墙钟时间**：同一运行环境下，同一数据、参数与源码重复运行，
  `report.json` 逐字节一致；生成时间看文件系统 mtime。
- `save_backtest(..., metadata={...})` 会写入 `metadata.extra`，不影响上述字段。

`config` 包含 `inst/start/end/timeframe/initial_cash/...`，以及
`strategy`、`parameters`。`equity` / `fills` 的时间是 Unix 秒，金额是字符串，
读取时保持 `Decimal`。

```python
from btcquant import (
    save_backtest,
    list_reports,
    latest_report,
    load_report,
    equity_curve,
    fills_rows,
    summary,
    compare_reports,
)

folder = save_backtest(result, strategy_name="MyStrategy", parameters={"fast": 5})
info = latest_report()
report = load_report(folder)
curve = equity_curve(report)          # [(datetime, Decimal)]
rows = fills_rows(report)
brief = summary(report)
diff = compare_reports(report_a, report_b)
```

| 函数 | 说明 |
|---|---|
| `save_backtest(result, strategy_name=..., parameters=..., folder=..., strategy_source=..., metadata=...)` | 生成报告；不覆盖已有 `report.json`；`strategy_source` 缺省用引擎记录的源码 |
| `load_report(folder)` | 校验 schema 后返回 dict |
| `list_reports(root=None, limit=None)` | 按修改时间倒序；坏目录跳过 |
| `latest_report(root=None)` | 最新一份或 `None` |
| `equity_curve(report)` | `[(ts, Decimal)]` |
| `fills_rows(report)` | 成交 dict 列表 |
| `summary(report)` | 品种/周期/策略/核心指标 |
| `compare_reports(base, other, metrics=None)` | 指标差值（`other - base`）；默认比较核心指标 + `annual_return` / `avg_loss_abs` + 基准/相对指标 |

默认报告根目录：`BTCQUANT_REPORTS`，否则 `runtime/backtests`。

---

## 9. 参数扫描

```python
from btcquant import best, expand_grid, run_grid, write_results_csv

grid = expand_grid(fast=[5, 10, 20], slow=[40, 60])

def runner(params):
    result = BacktestEngine(data, MyStrategy(**params), config).run()
    return {"metrics": result.metrics}

rows = run_grid(runner, grid)              # 与网格同序
winner = best(rows, "total_return")
write_results_csv("runtime/sweeps/ma.csv", rows)
```

- `expand_grid` 的键按字典序排序，顺序稳定。
- 单组 `runner` 抛异常只影响该行，`ok=False`，不中断整批。
- `workers > 1` 使用线程池；纯 Python 回测受 GIL 限制。

---

## 10. 技术指标

`btcquant.indicators` 是纯 Python，返回与输入等长的列表，warm-up 为 `None`：

```python
from btcquant.indicators import (
    sma, ema, stdev, returns, rsi, true_range, atr, bollinger, macd,
)

closes = [bar.close for bar in bars]
ma20 = sma(closes, 20)
dif, dea, hist = macd(closes, 12, 26, 9)
middle, upper, lower = bollinger(closes, 20, 2.0)
```

输入接受 `float / int / Decimal`；`NaN`、`inf`、长度不一致会直接报错。
指标内部用 `float`，不要拿它做资金记账。

---

## 11. 命令行

```powershell
python -m btcquant health
python -m btcquant status
python -m btcquant bars BTC-USDT --tf 5m --limit 20
python -m btcquant bars BTC-USDT --tf 5m --limit 2000 --csv runtime\btc.csv
python -m btcquant reports list
python -m btcquant reports show runtime\backtests\py-123
python -m btcquant reports latest
python -m btcquant version
```

CLI 只读，只走本地 HTTP；不提供运行任意脚本的入口。运行脚本由桌面端负责，
因为需要工作目录、内置 Python 和报告目录约定。

---

## 12. 错误与限制

| 场景 | 行为 |
|---|---|
| 本地服务不可达 | `ApiError`，提示启动服务 |
| 产品不存在 | `ApiError`（HTTP 客户端）或 `KeyError`（DataClient） |
| 区间无时区 / `start >= end` | `ValueError`；带时区输入统一转换为 UTC |
| 无完整收盘 K 线 | `ValueError`，不会用空数据跑出 0 收益 |
| 配置非法 | `BacktestConfig` 构造时 `ValueError` |
| 现货传杠杆/资金费/强平/阶梯 | `ValueError`，现货账户没有这些 |
| 永续杠杆超过 `maxLever` | `ValueError` |
| 币本位等非 USDT 线性永续 | `ValueError`，禁止套用线性盈亏公式 |
| 策略读墙钟/联网/不可复现随机 | `StrategyViolation`，拒绝启动 |
| 报告不存在/损坏/版本不符 | `ReportError` |
| 下单精度/保证金/余额不合法 | 订单被拒，记入 `result.rejected` |

当前限制：

- **单品种**：一个 `BacktestConfig` 只喂一条 `inst` 的 K 线；broker 已按多品种建模，
  但引擎还没有多品种事件时钟。函数式 API 也一样。
- **OKX 规则是回测近似，不是撮合所**：永续按 USDT 本位、单向持仓（net）建模；
  不模拟逐仓/组合保证金、借币、期权、post-only/FOK、交易所队列和真实盘口。USDT 模式的历史容量采用 IOC，原生数量模式保留部分成交余单。
- 独立历史标记分钟用于资金费、权益和强平，成交分钟用于撮合。`mark_price_mode="required"` 禁止缺失和代理；默认 `auto` 在本地客户端的分钟回测中要求独立标记价格。仅在明确指定 `trade` 时使用成交价代理。旧归档和自定义数据源沿用原有回退规则。保证金阶梯和产品精度仍取服务当前快照。
- `execution_mode="auto"` 优先分钟回放；`minute` 要求请求区间分钟连续，`bar` 保留旧周期快照。分钟内用持仓不利方向优先的 OHLC 路径及成交/标记分段对齐假设，不能恢复真实逐笔时序、队列或所有路径最差收益。完整契约见 [事件模型 §5.8](backtest_event_model.md#58-分钟回放与历史标记价格sdk-052)。
- 现货手续费统一按计价币记账，未模拟交易所买入时从 base 币数量扣费的零钱及精度处理。
- 期末不强平，永续净值按标记收盘价盯市；显式代理或旧快照按成交收盘价。
- 静态扫描只防明显的非确定性调用，不是安全边界。
- `schema_version` 为 1；新增**必填**字段才需要升级契约，可选字段只增不改。

---

## 13. 版本与兼容性

### 0.5.2 分钟与标记接口

```python
config = BacktestConfig(
    inst="BTC-USDT-SWAP", start=start, end=end, timeframe="4H",
    execution_mode="minute", mark_price_mode="required",
)
# on_bar 仍每根 4H 收盘一次；订单最早从其真实收盘边界执行。
ctx.submit("BTC-USDT-SWAP", "sell", size, type="stop", px=trigger,
           reduce_only=True, trigger_source="mark")
```

`backtest(...)` 同样支持这两个配置；函数式 `ctx.buy/sell(...)` 支持 `trigger_source`。
STOP 默认 `last`，可选 `mark`；其他订单类型不能声明 mark 触发。盘中成交回调创建的子单下一分钟生效；开盘成交回调创建的保护单可参与本分钟后续。

`HttpDataClient.execution_bars(inst,start,end)` 返回基础成交 1m；`mark_bars(inst,start,end)` 返回独立标记 1m。
`ApiClient.mark_candles(inst,limit=500,end=None)` 对应 `GET /api/mark-candles`，仅支持 1m、单页上限 5000、`end` 为不含的 Unix 秒边界，升序返回，OHLC 为字符串、`v="0"`。
`DataClient` 提供相同两个高层方法。`MemoryData(...,execution_bars=minute_series,mark_bars=mark_series)` 固定两份快照；`MemoryData.load(...)` 会保留底层分钟及标记数据供多周期复用。

服务启动自动建立 `market.mark_candle_1m`（DDL 在 `infra/postgres/mark_candles.sql`）并每 5 分钟检查回补；可用 `env/run-collector.ps1 -Build -RepairMarks` 单独补齐与验证。Python 不直接访问交易所，标记数据始终经本地 Rust API 或 PG 读取。

`Fill.phase` 标记 `open/intrabar`，旧周期回放为 `bar`。报告 `data.execution_timeframe/equity_timeframe` 描述真实执行及统计周期，`trade_sha256/mark_sha256` 为行情内容指纹；策略周期继续保存在 `config.timeframe`。新增字段均可选，schema_version 仍为 1。

- 当前版本：`0.6.0`。
- 公共入口以 `btcquant` 包导出为准；`btcquant.broker`、`btcquant.data` 中的类型也可直接导入。
- 函数式 API 是 0.5.0 的推荐入口；类式 `Strategy` 保留，供需要完整生命周期时使用。
- 0.5.0 新增：基准/风险指标、报告 `metadata`（版本/源码哈希/数据指纹）、
  `MemoryData` 数据复用、`render_text` 顶层导出；报告 schema 仍为 1。
- 旧报告只要满足 schema v1，仍然可以读取；新报告只写本文列出的字段。
