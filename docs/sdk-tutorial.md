# btcquant SDK 使用教程

> 适用版本：`0.6.1`（`btcquant.__version__`）
> 面向读者：要在桌面端、研究 Notebook 或终端里写策略、做回测与数据研究的人。
> 配套文档：完整 API 与数据契约见 [api.md](api.md)；最短上手路径见 [python-sdk.md](python-sdk.md)。
> 本文按“从零到能跑”的顺序组织，示例都可以直接复制运行。

---

## 目录

1. [先认识 SDK](#1-先认识-sdk)
2. [准备运行环境](#2-准备运行环境)
3. [第一个回测：函数式 API](#3-第一个回测函数式-api)
4. [策略上下文与下单](#4-策略上下文与下单)
5. [数据接口](#5-数据接口)
6. [回测配置与撮合规则](#6-回测配置与撮合规则)
7. [类式策略：需要完整生命周期时](#7-类式策略需要完整生命周期时)
8. [结果与报告](#8-结果与报告)
9. [参数扫描](#9-参数扫描)
10. [技术指标](#10-技术指标)
11. [现货与永续](#11-现货与永续)
12. [命令行](#12-命令行)
13. [常见问题 FAQ](#13-常见问题-faq)
14. [已知限制](#14-已知限制)
15. [附录 A：公开 API 速查](#附录-a公开-api-速查)
16. [附录 B：metrics 全量字段](#附录-bmetrics-全量字段)
17. [附录 C：学习路径与自查清单](#附录-c学习路径与自查清单)

---

## 1. 先认识 SDK

### 1.1 它解决什么问题

`btcquant` 是 BTCQuant 平台的 **Python 回测与研究核心**。它负责：

- 通过本地服务读取行情（K 线、资金费率、保证金阶梯、合约参数）；
- 把行情按事件全序喂给策略，用统一的撮合规则成交；
- 计算绩效指标，生成可被桌面端读取的报告；
- 提供参数扫描、技术指标和历史报告检索。

一句话：**取数 → 写策略 → 撮合 → 看结果 → 保存/对比/扫描**。

策略运行支持在桌面选择本地模拟或已保存的 OKX 模拟盘、实盘账户；实盘须明确确认使用真实资金。模拟盘通过 `PaperBroker` 连接本地虚拟账户，实时盘口、延迟门限和策略用法见 [模拟交易说明](paper-trading.md)。

### 1.2 三条边界

| 边界 | 含义 | 对写策略的影响 |
|---|---|---|
| 数据同源 | Python 与 UI 都走本地 Rust 服务（默认 `http://127.0.0.1:8788`） | 不要直连 OKX；桌面脚本用 `HttpDataClient` |
| 金额精确 | 撮合、持仓、费用、净值全程 `Decimal` | 策略里不要用 `float` 记账；指标统计才转 float |
| 可复现 | 策略不能读墙钟、不能联网、随机必须用字面量种子 | 用 `ctx.now` 取时间；状态放 `ctx.state` |

第三条由静态检查强制执行：引擎启动时扫描策略源码，命中禁止项直接拒绝运行（见 §7.4）。

### 1.3 架构

```text
桌面端 / 研究 Notebook / 终端脚本
              │  import btcquant
              ▼
        btcquant（纯 Python，无第三方依赖）
        ├─ ApiClient ──────HTTP──────► Rust market-svc (127.0.0.1:8788) ──► PostgreSQL
        ├─ HttpDataClient ─HTTP──────► 同上（回测默认数据源）
        ├─ DataClient ────────────────────────────────► PostgreSQL（可选，需 psycopg）
        ├─ SimpleContext / Strategy ──► BacktestEngine ──► BacktestBroker
        │                                 （事件全序）      （撮合/费用/资金费/强平）
        └─ report / sweep / indicators / metrics
```

### 1.4 版本与兼容

当前 `0.5.0`：函数式 API 是推荐入口，类式 `Strategy` 保留。报告 `schema_version` 固定为 `1`，字段只增不改；旧报告只要满足 v1 仍可读取。

---

## 2. 准备运行环境

### 2.1 在软件里（推荐，零安装）

桌面程序内置 CPython 3.12（`runtime\python312`），启动脚本时会把仓库的 `python\` 放进 `PYTHONPATH`。因此：

- 研究 Notebook、回测中心导入的 `.py` 都直接 `import btcquant`；
- **不需要** `pip install`；
- 内置运行时**没有安装 psycopg**，所以不要用 `DataClient`。

在仓库根目录启动全栈：

```powershell
.\env\quant.ps1 start
```

它会拉起 PostgreSQL、行情服务（`127.0.0.1:8788`）和 `BTCQuant.exe`。

### 2.2 独立 Python 环境

在自己的虚拟环境里开发时：

```powershell
pip install -e "python[research]"   # pandas / polars / numpy / jupyter
pip install -e "python[pg]"         # DataClient 直连 PostgreSQL
pip install -e "python[dev]"        # pytest / ruff / mypy
```

核心包本身**零第三方依赖**，只要求 Python ≥ 3.11。

### 2.3 自检

```powershell
$env:PYTHONPATH = ".\python"
runtime\python312\python.exe -m btcquant version      # 0.5.0
runtime\python312\python.exe -m btcquant health       # 服务与数据库状态
runtime\python312\python.exe -m btcquant status       # 采集链路与各品种缺口
```

Python 里自检：

```python
from btcquant import HttpDataClient

data = HttpDataClient()
print(data.check())          # {'health': {...}, 'instruments': N}
print(data.instrument("BTC-USDT"))
```

### 2.4 服务没起来会怎样

`ApiClient` / `HttpDataClient` 会抛 `ApiError`，信息类似：

```text
连不上本地服务 http://127.0.0.1:8788：<urlopen error [WinError 10061] ...>
请确认行情服务已启动（.\env\quant.ps1 start 会一并拉起）
```

这是**预期行为**：服务故障不会被伪装成“空数据”，否则你会拿 0 根 K 线跑出一个 0 收益的“成功”回测。

---

## 3. 第一个回测：函数式 API

### 3.1 完整脚本

```python
from datetime import datetime, timedelta, timezone

from btcquant import backtest


def strategy(ctx, bar):
    # 用 ctx.state 存跨 K 线状态，不要用模块全局变量
    closes = ctx.state.setdefault("closes", [])
    closes.append(bar.close)
    if len(closes) < 20:
        return

    ma20 = sum(closes[-20:]) / 20
    if ctx.position == 0 and bar.close > ma20:
        ctx.buy(0.01)          # 现货：0.01 BTC；永续：这里填“张数”
    elif ctx.position > 0 and bar.close < ma20:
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
print(result.final_equity)
```

要点：

- `strategy(ctx, bar)` 每根**完整收盘** K 线调用一次；
- `bar.close` 是 `Decimal`，可以直接和 `int`/`Decimal` 比较；
- `ctx.position` 是带方向的持仓数量（现货 = 币，永续 = 张）；
- `ctx.buy/sell` 下的单**最早下一根 K 线成交**。

### 3.2 三种运行方式

| 方式 | 做法 | 适用 |
|---|---|---|
| 桌面「回测中心」 | 导入 `.py` → 运行 | 日常使用，自动保存报告、显示结果页 |
| 无窗口 | `.\target\release\BTCQuant.exe --run-script .\python\strategies\ma_cross.py` | 验证、批处理 |
| 终端 Python | `$env:PYTHONPATH="...\python"; runtime\python312\python.exe your.py` | 调试、独立环境 |

### 3.3 输出解读

`result.metrics` 是普通 dict，常见键：

```python
result.metrics["total_return"]      # 区间总收益（0.01 = 1%）
result.metrics["max_drawdown"]      # 最大回撤（正数）
result.metrics["sharpe"]            # 年化夏普
result.metrics["fills"]             # 成交笔数
result.final_equity                 # 期末权益（Decimal）
result.equity                       # [EquityPoint(ts, equity, cash, position, price)]
result.fills / result.rejected      # 成交 / 拒单
result.gaps                         # 数据缺口
result.liquidated                   # 是否触发强平
result.data_summary                 # bars/first_ts/last_ts/skipped/funding_records/tier_records
```

注意：`metrics` 里的数值是 `float`（`initial_cash`、`final_equity` 也是），时间字段是 ISO 字符串；`result.final_equity` 是 `Decimal`。记账用后者，统计用前者。

### 3.4 `backtest()` 参数

```python
backtest(
    inst, start, end, strategy,
    timeframe="5m",              # 注意：BacktestConfig 默认是 "1m"
    cash="10000",
    leverage="1",
    fees=None,                   # None 时用 Fees() 默认费率
    slippage_bps="1",            # 万分之一
    participation_cap="0.1",     # 单笔最多吃当根成交量的 10%
    include_funding=None,        # None = 按品种（现货 False / 永续 True）
    allow_liquidation=None,
    use_position_tiers=None,
    maintenance_margin_ratio="0.005",
    data=None,                   # 可注入自定义数据源（测试用）
    on_start=None, on_fill=None, on_funding=None, on_data_gap=None, on_end=None,
)
```

数字参数可以传字符串、整数或 `Decimal`，SDK 会转成 `Decimal`；传 `NaN`/`inf` 或非法数字会立即 `ValueError`。

### 3.5 可选回调

```python
def on_fill(ctx, fill):
    print("成交", fill.ts, fill.side, fill.sz, fill.px, fill.fee)

def on_end(ctx):
    print("结束权益", ctx.equity)

result = backtest(..., on_fill=on_fill, on_end=on_end)
```

签名：

| 回调 | 签名 |
|---|---|
| `on_start` | `(ctx)` |
| `on_fill` | `(ctx, fill)` |
| `on_funding` | `(ctx, rate, payment)` |
| `on_data_gap` | `(ctx, start, end, missing)` |
| `on_end` | `(ctx)` |

---

## 4. 策略上下文与下单

### 4.1 `SimpleContext` 一览

| 成员 | 类型 | 说明 |
|---|---|---|
| `ctx.now` | `datetime` | 当前 K 线时间（事件时间，不是墙钟） |
| `ctx.cash` | `Decimal` | 现金 |
| `ctx.equity` | `Decimal` | 权益（已按最新价盯市） |
| `ctx.position` | `Decimal` | 当前品种持仓，带方向 |
| `ctx.avg_price` | `Decimal` | 持仓均价 |
| `ctx.state` | `dict` | 本次回测专属状态 |
| `ctx.account()` | `AccountView` | `cash/equity/position_sz/position_avg_px` |
| `ctx.buy(sz, ...)` | `Order` | 买入 |
| `ctx.sell(sz, ...)` | `Order` | 卖出 / 做空（仅永续） |
| `ctx.close(tag="exit")` | `None` | 平掉全部持仓，**不返回订单** |
| `ctx.cancel(coid)` | `bool` | 按订单号撤单 |
| `ctx.cancel_tag(tag)` | `int` | 按标签撤单，返回撤单数量 |

### 4.2 `buy` / `sell` / `close` 的差异

```python
# 市价开多
order = ctx.buy(0.01, tag="entry")

# 限价单：需要同时给 px
order = ctx.buy(0.01, type="limit", px="65000")

# 止损单
order = ctx.sell(0.01, type="stop", px="60000")

# 只减仓（永续不会反手）
order = ctx.sell(0.01, reduce_only=True, tag="exit")

# 平掉全部（内部就是 reduce_only 的对手单，但不返回订单）
ctx.close()
```

`type` 支持 `"market"` / `"limit"` / `"stop"`，也可以传 `OrderType` 枚举。`coid` 不传由引擎生成；**重复的 `coid` 会被拒绝**。

### 4.3 next-bar fill：为什么成交价不是当前收盘价

每根 K 线的处理顺序（细节见 §6.2）：

```text
资金费结算 → 上一根及更早的挂单成交 → 盯市 → 强平检查
→ 缺口回调 → on_bar（这里下的单最早下一根成交）
```

因此：

- `on_bar` 里看到 `bar.close`，下的市价单按**下一根开盘价**加滑点成交；
- 这不是“延迟”，而是避免用当根收盘价成交造成未来函数；
- 限价/止损单在后续 K 线的 OHLC 范围内判断是否触发。

### 4.4 管理挂单：避免每根 K 线重复下单

函数式策略没有实例属性，用 `ctx.state` 保存待成交订单：

```python
from btcquant import OrderStatus


def remember(ctx, order):
    if order.status is not OrderStatus.REJECTED:
        ctx.state["pending"] = order.coid
        ctx.state["pending_age"] = 0


def strategy(ctx, bar):
    pending = ctx.state.get("pending")
    if pending:
        ctx.state["pending_age"] += 1
        if ctx.state["pending_age"] >= 2:   # 两根还没成交就撤掉
            ctx.cancel(pending)
            ctx.state.pop("pending", None)
        return

    # ... 计算信号 ...
    if signal:
        remember(ctx, ctx.buy(0.01, tag="entry"))


def on_fill(ctx, fill):
    if ctx.state.get("pending") == fill.coid:
        ctx.state.pop("pending", None)
        ctx.state.pop("pending_age", None)
```

`ctx.buy/sell` 返回的是 `Order` 的**快照**；真正的订单由 broker 持有，策略只能通过 `coid` 撤单。

### 4.5 止损 / 止盈

```python
from decimal import Decimal

def strategy(ctx, bar):
    pos = ctx.position
    if pos > 0:
        avg = ctx.avg_price
        if bar.close <= avg * Decimal("0.98"):
            ctx.close()                    # 或者 reduce_only 卖出，便于跟踪
        elif bar.close >= avg * Decimal("1.04"):
            ctx.close()
```

注意：

- 用**收盘价确认**信号，成交仍在下一根，不会偷看当根未来价格；
- 同根 K 线止损与止盈同时触发时，引擎只认**止损**；
- 平仓用 `reduce_only=True` 可以防止永续把平仓单反手成开仓。

### 4.6 现货与永续的数量单位

| 品种 | `sz` 单位 | 示例 |
|---|---|---|
| `BTC-USDT`（SPOT） | base（BTC） | `ctx.buy(0.01)` = 0.01 BTC |
| `BTC-USDT-SWAP` | 张 | `ctx.buy(1)` = 1 张，1 张 = `ct_val` 个 BTC |

永续的金额换算必须乘 `contract_size`；现货按 1 处理。用 `market_rules(inst)` 查具体参数（见 §11）。

---

## 5. 数据接口

### 5.1 三个客户端怎么选

| 接口 | 用途 | 经过 Rust 服务 | 精度 | 依赖 |
|---|---|---|---|---|
| `ApiClient` | 原始 HTTP：健康检查、K 线、资金费、合约参数 | 是 | 字符串/dict | 无 |
| `HttpDataClient` | **回测默认数据源**，输出 `BarSeries` | 是 | `Decimal` | 无 |
| `DataClient` | 直连 PostgreSQL，批量研究/离线任务 | 否 | `Decimal` | `psycopg` |

桌面端脚本、Notebook、`--run-script` 一律用 `HttpDataClient`。混用会导致 UI 和脚本看到不同的缺口与净值。

### 5.2 `ApiClient`

```python
from btcquant import ApiClient

api = ApiClient()                       # 默认 http://127.0.0.1:8788
api = ApiClient("http://127.0.0.1:8788", timeout=10.0, retries=2)
```

| 方法 | 返回 | 说明 |
|---|---|---|
| `base_url` | `str` | 当前服务地址 |
| `health()` | `dict` | 服务、DB、实时连接状态 |
| `is_up()` | `bool` | 探活，失败返回 `False`，不抛异常 |
| `server_time()` | `int \| None` | 服务端 Unix 秒 |
| `instruments()` | `list[dict]` | 全部品种参数 |
| `ticker(inst)` | `dict` | 24h 最新价、涨跌幅、高低、成交量 |
| `status()` | `dict` | 采集链路、各品种 `bars/first_ts/last_ts/gaps_open` |
| `coverage(inst, tf="1m")` | `dict` | 根数、首尾时间、缺口列表 |
| `derivs(inst)` | `dict` | 资金费率、下次结算、持仓量快照 |
| `candles(inst, tf="1m", limit=500, end=None)` | `list[dict]` | 原始 K 线，价格是字符串 |
| `iter_candles(...)` | `Iterator[dict]` | 向左翻页，新 → 旧 |
| `bars(...)` | DataFrame 或 `list[dict]` | 研究用；装了 pandas 返回 DataFrame |
| `funding(inst, start=None, end=None)` | `list[dict]` | 资金费率历史，Unix 秒，`[start,end)` |
| `position_tiers(inst)` | `list[dict]` | 保证金阶梯 |

`candles()` 的关键语义：

- 服务端按 `ts DESC` 返回，即**新 → 旧**；需要升序要自己 `list(reversed(rows))`；
- `limit` 被截断到 `1..5000`；
- `end` 是 Unix 秒，语义为 `ts < end`，用于向左翻页；
- 每行字段 `ts/o/h/l/c/v/closed`。

```python
rows = api.candles("BTC-USDT", tf="5m", limit=200)
rows = list(reversed(rows))            # 变成时间升序
```

### 5.3 `HttpDataClient`

```python
from datetime import datetime, timezone
from btcquant import HttpDataClient

data = HttpDataClient(page_size=5000, timeout=30.0, retries=1)
start = datetime(2026, 11, 1, tzinfo=timezone.utc)
end = datetime(2026, 11, 8, tzinfo=timezone.utc)

bars = data.bars("BTC-USDT-SWAP", start, end, "5m")
print(len(bars), bars.timeframe, bars[0].ts, bars[0].is_closed)
print(bars.gaps())
```

| 方法 | 返回 | 说明 |
|---|---|---|
| `base_url()` | `str` | 当前服务地址 |
| `health()` / `check()` | `dict` | 服务状态 / 状态 + 品种数 |
| `ticker(inst)` | `dict` | 24h 行情 |
| `status()` / `coverage(inst, tf)` | `dict` | 采集状态 / 数据覆盖 |
| `derivs(inst)` | `dict` | 衍生品快照 |
| `candles(inst, tf, limit, end)` | `list[dict]` | 原始 K 线 |
| `instruments()` | `dict[str, Instrument]` | 全部品种，带缓存 |
| `instrument(inst_id)` | `Instrument` | 单品种，不存在抛 `ApiError` |
| `refresh_instruments()` | `dict` | 清缓存重拉 |
| `bars(inst, start, end, timeframe="1m")` | `BarSeries` | 回测用 K 线 |
| `funding(inst, start, end)` | `list[FundingRate]` | 资金费 |
| `position_tiers(inst)` | `list[tuple]` | `(min_sz, max_sz, mmr)` |

`bars()` 的契约：

- `start/end` 必须带时区，`start < end`，区间 `[start, end)`；
- 内部按 1m 分页读取，再按 UTC 对齐聚合到目标周期，不会因单页 5000 根截断长区间；
- 只有**每个基础分钟都存在、连续、且已收盘**的聚合周期才是 `is_closed=True`；
- 缺口不填充；价格、数量全程 `Decimal`。

### 5.4 `DataClient`（直连 PostgreSQL）

```python
from btcquant import DataClient

with DataClient() as data:              # 需要 DATABASE_URL 和 psycopg
    inst = data.instrument("BTC-USDT")
    bars = data.bars("BTC-USDT", start, end, timeframe="5m")
    funding = data.funding("BTC-USDT-SWAP", start, end)
    tiers = data.position_tiers("BTC-USDT-SWAP")
```

返回同样的 `Instrument` / `BarSeries` / `FundingRate`，但绕过 Rust 服务。**桌面端不要用**：内置运行时没有 psycopg，且会与 UI 数据不同源。

### 5.5 数据类型

```python
Instrument(inst_id, inst_type, ct_val, lot_sz, min_sz, tick_sz, max_lever)
Bar(ts, open, high, low, close, vol, is_closed)
FundingRate(ts, rate)
BarSeries(inst, timeframe, bars)
```

| 类型 | 要点 |
|---|---|
| `Instrument` | `inst_type` 仅 `SPOT`/`SWAP`；永续必须有 `ct_val`；`contract_size` 现货为 1 |
| `Bar` | `ts` 是**开盘时间**，必须 UTC aware；OHLC 不自洽会直接报错 |
| `FundingRate` | `rate` 是单次结算费率；正费率多头付、空头收 |
| `BarSeries` | 按 `ts` 升序、同 `ts` 去重；`first_ts/last_ts` 空序列为 `None` |

`BarSeries` 方法：

```python
len(bars); bars[0]
bars.step()                    # timedelta
bars.slice(start, end)         # [start, end)
bars.gaps()                    # [(gap_start, gap_end, missing, index)]
bars.to_pandas() / bars.to_polars()
```

### 5.6 周期与聚合

- 支持 `1m`~`1440m`（任意整数分钟）、`1h`~`24h`、`1d`/`1D`，大小写兼容；
- 聚合严格按 **UTC** 对齐：`4H` 是 00/04/08/12/16/20 UTC，`1D` 是 UTC 00:00；
- `timeframe_minutes(tf)` / `validate_timeframe(tf)` 给出可读报错。

```python
from btcquant import aggregate, timeframe_minutes

print(timeframe_minutes("7m"))     # 7
bars_7m = aggregate(bars_1m, "7m")
```

### 5.7 缺口：不补假数据

```python
for gap_start, gap_end, missing, index in bars.gaps():
    print(gap_start, "→", gap_end, "缺", missing, "根")
```

报告里也会列出缺口，并在 `warnings` 中提示。**不要**用前值填充或补零——那会让回测结果建立在虚构数据上。

### 5.8 数据自查清单

跑回测前建议按顺序确认：

1. `data.health()` / `check()`：服务和数据库是否正常；
2. `data.status()`：采集链路是否在跑，各品种缺口数；
3. `data.coverage(inst, tf)`：目标品种/周期的覆盖范围；
4. `data.bars(...)` 的 `first_ts/last_ts` 是否覆盖你请求的区间；
5. `bars.gaps()` 是否在你关心的区间内有缺口；
6. 永续还要看 `funding(inst, start, end)` 是否有记录（没有记录意味着资金费成本为 0）。

### 5.9 复用数据：`MemoryData`

参数扫描时每次都新建 `HttpDataClient()` 会重复 HTTP 分页与聚合。先把数据取到
内存，再让每组参数复用：

```python
from btcquant import HttpDataClient, MemoryData, backtest

client = HttpDataClient()
shared = MemoryData.load(client, "BTC-USDT-SWAP", start, end, "5m")

def runner(p):
    return backtest("BTC-USDT-SWAP", start, end, make_strategy(**p),
                    timeframe="5m", data=shared)

rows = run_grid(runner, grid)
```

`MemoryData` 固定了 K 线、资金费和保证金阶梯，因此扫描过程中即使服务写入
新数据，各组参数看到的仍是同一份快照。它只承载一个品种，传入其它 `inst`
会抛 `KeyError`。

---

## 6. 回测配置与撮合规则

### 6.1 `BacktestConfig`

```python
from decimal import Decimal
from btcquant import BacktestConfig, Fees

cfg = BacktestConfig(
    inst="BTC-USDT-SWAP",
    start=start,
    end=end,
    initial_cash=Decimal("10000"),
    timeframe="5m",
    slippage_bps=Decimal("1"),
    participation_cap=Decimal("0.1"),
    leverage=Decimal("2"),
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
| `initial_cash` | `10000` | 必须大于 0 |
| `timeframe` | `"1m"` | 1m~1440m、1h~24h、1d |
| `slippage_bps` | `1` | 固定比例滑点，单位 bps |
| `participation_cap` | `0.1` | 单笔最多吃当根成交量的比例，`(0, 1]` |
| `leverage` | `1` | 合约保证金杠杆，至少 1 |
| `allow_liquidation` | `True` | 是否执行强平检查 |
| `include_funding` | `True` | 永续是否结算资金费 |
| `maintenance_margin_ratio` | `0.005` | 无阶梯数据时的维持保证金率 |
| `use_position_tiers` | `True` | 是否使用服务端保证金阶梯 |
| `fees` | `None` | `None` 时用 `Fees()` 默认费率 |

构造时就会校验时区、区间、数字有限性、周期、现金、杠杆、参与率；错误配置在取数和撮合前失败。

> 注意默认值差异：`backtest()` 的 `timeframe` 默认 `"5m"`，`BacktestConfig` 默认 `"1m"`。

### 6.2 每根 K 线的事件顺序

```text
(a) 资金费结算（该时刻之前的所有 funding 记录，按当根开盘价）
(b) 成交上一根及更早提交的挂单
(c) 盯市记净值（按当根收盘价）
(d) 强平检查（若触发：撤销挂单、记一条账户状态、结束回测）
(e) 缺口回调 on_data_gap
(f) 派发 on_bar（这里下的单最早下一根成交）
```

关键含义：

- `on_fill` 在该根撮合之后、`on_bar` 之前；
- `on_funding` 里的 `ctx.equity` 已反映本次结算；
- 强平发生在策略行动之前，策略无法“先跑”；
- `on_end` 只调用一次；期末持仓不强制平仓。

### 6.3 订单如何成交

- **市价单**：下一根开盘价 + 滑点；
- **限价单**：后续 K 线的 OHLC 判断是否能成交；
- **止损单**：同样按后续 OHLC 判断触发；
- **无成交量不成交**；单笔成交量受 `participation_cap` 限制，可能部分成交；
- `reduce_only=True` 只减仓，不会反手；超出持仓的部分会被拒绝或截断；
- 现货不能做空、不能透支；合约开仓校验初始保证金；
- 专业术语上，这是“K 线级近似撮合”，不是交易所队列模拟。

### 6.4 手续费与滑点

```python
from decimal import Decimal
from btcquant import Fees

fees = Fees(
    spot_maker=Decimal("0.0008"),   # 0.08%
    spot_taker=Decimal("0.0010"),   # 0.10%
    swap_maker=Decimal("0.0002"),   # 0.02%
    swap_taker=Decimal("0.0005"),   # 0.05%
    min_fee=Decimal("0"),
)
```

- 费率按成交金额计；`min_fee` 是按笔最低手续费，默认 0；
- 回测里 `Fees()` 的默认值就是 OKX 普通档；
- 常规路径用 `BacktestConfig.slippage_bps` 设置固定比例滑点；
- 需要更复杂的滑点模型时，可直接使用 `btcquant.broker` 的 `FixedBpsSlippage` / `FixedPriceSlippage` / `PriceRelatedSlippage` / `StepSlippage` 构造 `BacktestBroker`（自定义引擎场景）。

### 6.5 资金费与强平（仅永续）

- 资金费：按 `funding` 记录逐条结算，先改现金，再回调 `on_funding`；`payment > 0` 表示策略付出；
- 强平：按维持保证金率或保证金阶梯检查；用 K 线价格近似标记价格；
- 触发强平后：撤销所有挂单，`result.liquidated = True`，回测提前结束；
- 保证金阶梯取服务**当前快照**，不是历史版本。

### 6.6 期末持仓

期末持仓**不会**被强制平仓，净值按最后一根收盘价盯市。因此：

- `closed_trades` 可能小于 `fills`；
- `win_rate` 只统计已平仓交易；
- 报告会明确提示“期末持仓按市值计入净值，未强制平仓”。

---

## 7. 类式策略：需要完整生命周期时

### 7.1 生命周期

```python
from decimal import Decimal
from btcquant import Strategy, Side

class MyStrategy(Strategy):
    inst = "BTC-USDT"          # 仅策略自己引用；引擎读哪个品种由 config.inst 决定

    def on_start(self, ctx):
        self.ready = False

    def on_bar(self, ctx, bar):
        if not self.ready:
            ctx.submit(self.inst, Side.BUY, Decimal("0.001"))
            self.ready = True

    def on_fill(self, ctx, fill): ...
    def on_funding(self, ctx, rate, payment): ...
    def on_data_gap(self, ctx, start, end, missing): ...
    def on_end(self, ctx): ...
```

运行：

```python
from btcquant import BacktestConfig, BacktestEngine, HttpDataClient

cfg = BacktestConfig(inst="BTC-USDT", start=start, end=end,
                     timeframe="5m", initial_cash=Decimal("10000"))
result = BacktestEngine(HttpDataClient(), MyStrategy(), cfg).run()
```

### 7.2 `Context`

| 成员 | 说明 |
|---|---|
| `now` / `cash` / `equity` / `state` | 同函数式 |
| `position(inst)` | 返回 `Position` 快照（`sz/avg_px/opened_ts`） |
| `account(inst)` | `AccountView(cash, equity, position_sz, position_avg_px)` |
| `submit(inst, side, sz, *, type, px, reduce_only, tag, coid)` | 下单，返回 `Order` 快照 |
| `cancel(coid)` | 撤单 |
| `cancel_tag(inst, tag)` | 按标签撤单 |
| `close_position(inst, tag="exit")` | 平掉该品种全部持仓 |

`ctx.now` 在 `on_start` 之前不可用；`ctx.submit` 同理。策略不能直接改 broker 的持仓对象。

### 7.3 回调的典型用途

| 回调 | 用途 |
|---|---|
| `on_start` | 初始化状态、读取参数 |
| `on_bar` | 主逻辑：算信号、下单 |
| `on_fill` | 更新挂单状态、统计成交、记录自定义日志 |
| `on_funding` | 记录资金费成本、调整仓位 |
| `on_data_gap` | 记录缺口、降低仓位或暂停交易 |
| `on_end` | 汇总自定义统计、输出诊断信息 |

### 7.4 静态确定性检查

引擎启动时扫描策略类/函数源码，命中以下内容直接抛 `StrategyViolation`：

| 禁止 | 原因 / 替代 |
|---|---|
| `datetime.now/utcnow/today`、`time.time/monotonic/perf_counter` | 用 `ctx.now` |
| `requests` / `urllib` / `socket` / `aiohttp` / `httpx` / `http` | 策略不允许联网 |
| `random.random()` / `randint()` / `seed()` 等模块级随机 | 全局 RNG 不可复现 |
| `random.Random()` 无种子、或种子不是字面量 | 用 `random.Random(42)` |
| `secrets` / `os.urandom` / `uuid.uuid4` | 系统熵源不可复现 |

检查会识别别名（`import datetime as dt; dt.now()`），也会扫描函数式策略与所有回调。

允许：

```python
import random

def strategy(ctx, bar):
    rng = random.Random(42)     # 字面量种子，重跑逐位一致
    if rng.random() < 0.01:
        ctx.buy(0.01)
```

这只是**防回测作弊**，不是安全沙箱：脚本仍以当前用户权限运行。

### 7.5 函数式 vs 类式

| 需求 | 选择 |
|---|---|
| 快速验证想法、单文件脚本 | 函数式 `backtest()` |
| 需要 `on_fill` 精细跟踪订单 | 类式或函数式 + `on_fill` 回调 |
| 多阶段状态机、复用策略对象 | 类式 `Strategy` |
| 参数扫描 | 两种都可以，函数式更简洁 |

---

## 8. 结果与报告

### 8.1 `BacktestResult`

```python
@dataclass
class BacktestResult:
    config: BacktestConfig
    equity: list[EquityPoint]        # ts/equity/cash/position/price
    fills: list[Fill]                # ts/inst/coid/side/sz/px/fee/liquidity/realized_pnl/tag
    rejected: list[Order]            # 被拒订单（含 reject_reason）
    gaps: list[tuple]
    liquidated: bool
    metrics: dict
    data_summary: dict               # bars/first_ts/last_ts/skipped/funding_records/tier_records
    strategy_source: str | None      # 能取到策略类源码时的原文，用于报告哈希
    timings: dict                    # load_ms/simulation_ms/statistics_ms/engine_ms/bars_per_second
```

`result.final_equity` 是最后一个净值点的 `Decimal`；空结果时回退到初始现金。

### 8.2 `metrics`

按用途分五组（完整列表见附录 B）：

| 组 | 键 |
|---|---|
| 收益与风险 | `total_return` `annual_return` `max_drawdown` `mdd_start` `mdd_end` `sharpe` `sortino` `volatility` `calmar` `longest_drawdown_bars` `exposure` |
| 基准与相对 | `benchmark_return` `benchmark_volatility` `excess_return` `alpha` `beta` `tracking_error` `information_ratio` |
| 交易质量 | `fills` `closed_trades` `win_rate` `profit_factor` `gross_profit` `gross_loss` `avg_win` `avg_loss` `avg_loss_abs` `expectancy` `max_consecutive_losses` `trades_per_day` `best_bar` `worst_bar` |
| 成本 | `fees` `funding` `turnover` `realized_pnl` |
| 诊断 | `bars` `rejected` `liquidated` `short_sample` `return_on_turnover` `initial_cash` `final_equity` |

浮点指标要么有限，要么为 `None`（基准缺少价格时）。`profit_factor` 在没有亏损成交时为 `None`（数学上是 ∞），完全没有成交时为 `0.0`；`avg_loss` 是负数，正幅度用 `avg_loss_abs`。`short_sample=True` 表示样本不足 7 天，年化统计仅供参考。

基准指标取同一时间戳的 `EquityPoint.price`（标的价格），无杠杆、不计费用；`alpha`/`beta`/`information_ratio` 等按逐根收益计算，年化口径与桌面结果页一致。

文本报告：

```python
from btcquant.metrics import render_text
print(render_text(result))
```

### 8.3 报告目录

`save_backtest()` 写入一个独立目录：

```text
report.json        # schema_version=1，完成标记
trades.json        # 自动记录信号、订单、成交、持仓及资金费，包含事件时间
runtime.txt        # 运行、警告、报错堆栈，包含实际时间与出错事件时间
summary.json       # 桌面历史列表的轻量索引
overview.json      # 桌面图表的轻量概览
```

桌面端每次运行还会额外生成 `script.py`、`workspace/`、`run.json`、`execution.json`、统一的 `runtime.txt` 日志。

### 8.4 读写报告

```python
from btcquant import (
    save_backtest, list_reports, latest_report, load_report,
    equity_curve, fills_rows, summary, compare_reports,
)

folder = save_backtest(result, strategy_name="MyStrategy",
                       parameters={"fast": 5, "slow": 30})
info = latest_report()                    # ReportInfo 或 None
report = load_report(folder)              # 校验 schema 后返回 dict
curve = equity_curve(report)              # [(datetime, Decimal)]
rows = fills_rows(report)                 # 成交 dict 列表
brief = summary(report)                   # 品种/周期/策略/核心指标
diff = compare_reports(report_a, report_b)  # other - base
```

| 函数 | 说明 |
|---|---|
| `save_backtest(result, *, strategy_name, parameters, folder, strategy_source, metadata)` | 写报告，返回 `Path`；**不覆盖**已有 `report.json` |
| `load_report(folder)` | 接受目录或 `report.json` 路径 |
| `list_reports(root=None, limit=None)` | 按修改时间倒序；坏目录跳过 |
| `latest_report(root=None)` | 最新一份或 `None` |
| `equity_curve(report)` | `[(ts, Decimal)]` |
| `fills_rows(report)` | 成交明细浅拷贝 |
| `summary(report)` | 摘要 dict |
| `compare_reports(base, other, metrics=None)` | 指标差值 `other - base`；默认含收益/风险、交易质量与基准相对指标 |
| `default_reports_root()` | 默认根目录 |

`save_backtest` 的目录优先级：显式 `folder` → 环境变量 `BTCQUANT_REPORT_DIR` → `BTCQUANT_REPORTS/notebook-<hex>` → 仓库 `runtime/backtests/notebook-<hex>`。

`strategy_source` 缺省使用引擎记录的策略类/函数源码（取不到则为空），只影响报告哈希，不保存源码正文；`metadata={...}` 会写入 `report.json` 的 `metadata.extra`。

`list_reports` 的根目录：`BTCQUANT_REPORTS`，否则仓库 `runtime/backtests`。

### 8.5 报告 schema（v1）

必填字段：

```text
schema_version, config, metrics, data, warnings, equity, fills, rejections
```

- `config` 包含 `inst/start/end/timeframe/initial_cash/...`，以及 `strategy`、`parameters`；
- `equity` / `fills` 的时间是 Unix 秒，金额是字符串，读取时保持 `Decimal`；
- `metadata` 是可选字段：`sdk_version`、`python_version`、`platform`、`strategy_hash`、`strategy_source_bytes`、`parameters_hash`、`data_fingerprint`；**不含墙钟时间**，同一运行环境下同一数据/参数/源码重复运行会得到相同报告；
- 桌面端保存的报告还会带 `analysis`（结果页分析），读取端不强制要求。

`report.json` 是**完成标记**：写报告时先写 JSON 摘要及 TXT 运行数据，最后原子替换 `report.json`；中断的运行不会留下“看起来完整”的报告。

### 8.6 桌面端如何消费

- 回到「回测记录」点刷新即可看到新报告；
- 结果页分收益概览、交易明细、每日持仓、日志、运行分析；
- 内置 SDK 回测即使没调用 `save_backtest`，脚本成功后也会保存最后一次回测的摘要；显式保存的报告优先。

---

## 9. 参数扫描

### 9.1 最小例子

```python
from btcquant import expand_grid, run_grid, best, write_results_csv

grid = expand_grid(fast=[5, 10, 20], slow=[40, 60])

def runner(params):
    result = backtest(
        "BTC-USDT", start=start, end=end,
        strategy=make_strategy(**params),
        timeframe="5m", cash="10000",
    )
    return {"metrics": result.metrics}

rows = run_grid(runner, grid)          # 与网格同序
winner = best(rows, "total_return")
write_results_csv("runtime/sweeps/ma.csv", rows)
```

### 9.2 输出结构

`run_grid` 返回的行：

```python
{"params": {...}, "ok": True, "result": {...}, "error": None}
{"params": {...}, "ok": False, "result": None, "error": "ValueError: ..."}
```

`write_results_csv` 的列：

```text
ok, error, param.<参数名>..., metric.<指标名>...
```

### 9.3 注意事项

- `expand_grid` 的键按字典序排序，顺序稳定；
- 单组 `runner` 抛异常只影响该行（`ok=False`），不中断整批；
- `workers > 1` 用线程池：HTTP/IO 型任务有效；纯 Python 回测受 GIL 限制，默认 1 最稳；
- `best(rows, metric, reverse=True)` 默认取最大；失败行和非数值会被跳过；
- 扫描前用 `MemoryData.load(...)` 取一次数，`runner` 内复用，避免每组参数重复 HTTP 分页/聚合；
- 扫描会跑很多次回测，注意磁盘与报告目录增长——批量扫描不一定要逐次 `save_backtest`。

---

## 10. 技术指标

### 10.1 函数一览

```python
from btcquant.indicators import (
    sma, ema, stdev, returns, rsi, true_range, atr, bollinger, macd,
)

ma20 = sma(closes, 20)
vol20 = stdev(closes, 20)
rets = returns(closes)
rsi14 = rsi(closes, 14)
tr = true_range(highs, lows, closes)
atr14 = atr(highs, lows, closes, 14)
mid, upper, lower = bollinger(closes, 20, 2.0)
dif, dea, hist = macd(closes, 12, 26, 9)
```

### 10.2 对齐与安全

- 返回**与输入等长**的列表，warm-up 段是 `None`，可直接按 K 线下标对齐；
- 输入接受 `float/int/Decimal`；`NaN`、`inf`、长度不一致直接报错；
- 指标内部用 `float`，**不要**拿指标值做资金记账；
- `stdev(ddof=0)` 是总体标准差；`macd` 的柱 = `(DIF - DEA) * 2`（国内画图惯例）。

### 10.3 用指标写策略

```python
from btcquant.indicators import atr

def strategy(ctx, bar):
    closes = ctx.state.setdefault("closes", [])
    highs = ctx.state.setdefault("highs", [])
    lows = ctx.state.setdefault("lows", [])
    closes.append(bar.close)
    highs.append(bar.high)
    lows.append(bar.low)
    if len(closes) < 20:
        return

    atr_value = atr(highs, lows, closes, 14)[-1]
    if atr_value is None or ctx.position != 0:
        return

    # 指标是 float；只用于判断，不要和 Decimal 的订单价格混算
    stop = float(bar.close) - atr_value * 2
    ctx.buy(0.01, tag="atr-entry")
    ctx.state["stop"] = stop
```

注意：每次调用都重算整段指标是 O(n²)。样本大时自己维护增量状态，或在 `on_start` 里预计算（预计算只能用历史已发生的数据，不能引入未来函数）。

---

## 11. 现货与永续

### 11.1 差异表

| 规则 | SPOT（`BTC-USDT`） | SWAP（`BTC-USDT-SWAP`） |
|---|---|---|
| 数量单位 | base（BTC） | 张（`ct_val` 个 base/张） |
| 做空 | 不允许 | 允许 |
| 杠杆 | 必须为 1 | 支持，不超过 `maxLever` |
| 资金费 | 无 | 有，按 `funding` 结算 |
| 强平 | 无 | 有，按维持保证金率/阶梯 |
| 保证金阶梯 | 无 | 有 |
| 手续费 | 现货 maker/taker | 永续 maker/taker |

### 11.2 规则查询

```python
from btcquant import market_rules, get_instrument, validate_size

r = market_rules("BTC-USDT-SWAP")
print(r.size_unit, r.can_short, r.supports_funding, r.max_leverage)
print(r.describe())          # JSON 友好字典

inst = get_instrument("BTC-USDT")
validate_size(inst, Decimal("0.01"))   # 按 lot_sz/min_sz 校验
```

`MarketRules` 字段：`inst_id/inst_type/is_swap/size_unit/can_short/supports_leverage/supports_funding/supports_liquidation/supports_position_tiers/min_size/size_step/tick_size/contract_size/max_leverage`。

函数式 API 会强制检查差异：现货传 `leverage="2"`、资金费、强平或阶梯都会直接 `ValueError`；永续超过 `maxLever` 同样报错。

### 11.3 永续完整示例

```python
from datetime import datetime, timedelta, timezone
from decimal import Decimal

from btcquant import backtest

def strategy(ctx, bar):
    closes = ctx.state.setdefault("closes", [])
    closes.append(bar.close)
    if len(closes) < 30:
        return
    fast = sum(closes[-5:]) / 5
    slow = sum(closes[-30:]) / 30
    if fast > slow and ctx.position == 0:
        ctx.buy(1, tag="long")            # 1 张
    elif fast < slow and ctx.position > 0:
        ctx.sell(ctx.position, reduce_only=True, tag="exit")

end = datetime(2026, 11, 12, tzinfo=timezone.utc)
result = backtest(
    "BTC-USDT-SWAP",
    start=end - timedelta(days=7),
    end=end,
    strategy=strategy,
    timeframe="5m",
    cash="10000",
    leverage="3",
    include_funding=True,
)
print(result.metrics["funding"], result.metrics["liquidated"])
```

### 11.4 常见报错

| 报错 | 原因 |
|---|---|
| `BTC-USDT 是 OKX 现货，现货账户不支持杠杆` | 现货传了 `leverage > 1` |
| `BTC-USDT 是现货，没有资金费率` | 现货传了 `include_funding=True` |
| `BTC-USDT 是现货，不存在保证金强平` | 现货传了 `allow_liquidation=True` |
| `BTC-USDT 是现货，没有保证金阶梯` | 现货传了 `use_position_tiers=True` |
| `配置的 leverage=... 超过上限` | 永续杠杆超过 `maxLever` |
| `是永续但缺少有效的 ct_val` | 服务端产品参数不完整 |

---

## 12. 命令行

```powershell
python -m btcquant version
python -m btcquant health
python -m btcquant status
python -m btcquant bars BTC-USDT --tf 5m --limit 20
python -m btcquant bars BTC-USDT --tf 5m --limit 2000 --csv runtime\btc.csv
python -m btcquant bars BTC-USDT --tf 5m --limit 200 --end 1767225600
python -m btcquant reports list
python -m btcquant reports list --root runtime\backtests --limit 10
python -m btcquant reports show runtime\backtests\py-123
python -m btcquant reports show runtime\backtests\py-123 --json
python -m btcquant reports latest
```

| 子命令 | 作用 |
|---|---|
| `health` | 服务与数据库状态 |
| `status` | 采集链路与各品种缺口 |
| `bars` | 打印或导出 K 线（`--tf`、`--limit`、`--end`、`--csv`） |
| `reports list/show/latest` | 列出/查看/取最新报告（`--root`、`--limit`、`--json`） |
| `version` | SDK 版本 |

CLI 只读、只走本地 HTTP，不提供“运行任意脚本”的入口。运行脚本由桌面端负责，因为需要工作目录、内置 Python 和报告目录约定。

---

## 13. 常见问题 FAQ

**Q1：报 `ApiError: 连不上本地服务`。**

行情服务没启动。运行 `.\env\quant.ps1 start`，或先 `.\env\quant.ps1 status` 看状态。SDK 不会把服务故障当成空数据。

**Q2：报“没有完整收盘的 K 线”。**

三种常见原因：区间太短（不足一根目标周期）、区间内服务没有数据、所有 K 线都未收盘。先用 `coverage()` / `bars()` 检查覆盖范围，再确认 `is_closed=True` 的根数。

**Q3：报 `FileExistsError: 报告已存在`。**

`save_backtest` 不覆盖已有报告。换一个新目录，或让默认目录自动生成 `notebook-<hex>`。

**Q4：报 `StrategyViolation`。**

策略里出现了墙钟、网络库或不可复现随机。按报错行号改成 `ctx.now`、删除网络调用、用 `random.Random(42)`。

**Q5：Notebook 里的策略报“无法读取策略源码”。**

静态检查需要拿到源码。把策略保存成 `.py` 文件再导入；交互式临时定义可能拿不到源码。

**Q6：为什么成交价和信号价差很多？**

信号在 `t` 收盘确认，成交在 `t+1` 开盘，还要加滑点、手续费。这是 next-bar fill 的预期行为，不是 bug。

**Q7：为什么下单了却没成交？**

检查：当根 `vol` 是否为 0；`participation_cap` 是否把单笔压成 0；限价/止损是否被触发；`reduce_only` 时是否本来就没有对应持仓；订单是否已被撤单。

**Q8：为什么 `closed_trades` 比 `fills` 少？**

期末持仓没平仓，不计入已平仓交易；部分成交也会让笔数口径不同。

**Q9：为什么 `win_rate` 是 0？**

没有已平仓交易时按 0 处理。先确认 `closed_trades > 0`。

**Q10：为什么 `short_sample=True`？**

净值区间不足 7 天，年化夏普/索提诺/卡玛仅供参考。

**Q11：`metrics` 里的金额为什么是 float？**

绩效统计统一转 float 便于 JSON；记账精度看 `result.final_equity`、`result.fills`、`result.equity`，它们保持 `Decimal`。

**Q12：现货能不能做空 / 加杠杆？**

不能。需要做空或杠杆请用 `BTC-USDT-SWAP`，并确认 `leverage ≤ maxLever`。

**Q13：能不能在策略里联网或读当前时间？**

不能。静态检查会拒绝。策略只能依赖事件时间 `ctx.now` 和喂进来的数据。

**Q14：能不能一次回测多个品种？**

当前引擎是单品种：一个 `BacktestConfig` 只喂一条 `inst` 的 K 线。broker 已按多品种建模，但引擎还没有多品种事件时钟。

**Q15：数据缺口会自动补吗？**

不会。缺口通过 `bars.gaps()` / `result.gaps` 报告，报告里会写进 `warnings`。补假数据会让回测失真。

---

## 14. 已知限制

- **单品种**：一个配置只喂一条 `inst`；函数式 API 相同。
- **OKX 规则是回测近似，不是撮合所**：不模拟逐仓/组合保证金、借币、期权、post-only/IOC/FOK、交易所队列和真实盘口。
- **标记价格近似**：资金费与强平用 K 线价格近似标记价格。
- **阶梯是当前快照**：保证金阶梯取服务当前快照，不是历史版本；强平只记一次账户状态，不生成逐笔强平成交。
- **期末不强平**：净值按最后收盘价盯市。
- **静态检查不是沙箱**：脚本以当前用户权限运行。
- **统一账户执行**：`PaperBroker` 沿用同一策略接口，执行环境由启动时选择的账户绑定；实盘须明确确认，见 [模拟交易说明](paper-trading.md)。
- **报告 schema 为 1**：读取端按该版本解析，新增字段必须先升级契约。

---

## 附录 A：公开 API 速查

### 顶层导出（`from btcquant import ...`）

| 类别 | 名称 |
|---|---|
| 数据 | `ApiClient` `ApiError` `DEFAULT_BASE` `HttpDataClient` `DataClient` `MemoryData` |
| 类型 | `Instrument` `Bar` `BarSeries` `FundingRate` `Fill` `Order` `OrderStatus` `OrderType` `Position` `Request` `Side` `Fees` `Liquidation` `MarketRules` `EquityPoint` |
| 回测 | `BacktestConfig` `BacktestEngine` `BacktestResult` `backtest` `buy_and_hold` `fetch_bars` `get_instrument` `market_rules` |
| 策略 | `Strategy` `Context` `StrategyViolation` `validate_strategy_source` |
| 指标 | `render_text` |
| 报告 | `save_backtest` `load_report` `list_reports` `latest_report` `equity_curve` `fills_rows` `summary` `compare_reports` `ReportInfo` `ReportError` `default_reports_root` |
| 扫描 | `expand_grid` `run_grid` `best` `write_results_csv` |
| 规则 | `rules_for` `validate_options` `validate_size` |
| 数据工具 | `aggregate` `timeframe_minutes` `validate_timeframe` `TIMEFRAME_MINUTES` |
| 事件 | `Event` `EventStream` `Kind` `PRIORITY` |

### 常用模块

```python
from btcquant.indicators import sma, ema, stdev, returns, rsi, true_range, atr, bollinger, macd
from btcquant.metrics import compute, render_text
from btcquant.broker import BacktestBroker, FixedBpsSlippage, FixedPriceSlippage
from btcquant.report import SCHEMA_VERSION
```

`btcquant.__version__` 为当前版本（`0.5.0`）。

---

## 附录 B：metrics 全量字段

```text
initial_cash, final_equity, total_return, annual_return,
max_drawdown, mdd_start, mdd_end,
sharpe, sortino, volatility, calmar, longest_drawdown_bars,
bars, exposure,
fills, closed_trades, win_rate, profit_factor,
gross_profit, gross_loss, avg_win, avg_loss, avg_loss_abs, expectancy,
max_consecutive_losses, trades_per_day, best_bar, worst_bar,
benchmark_return, benchmark_volatility, excess_return,
alpha, beta, tracking_error, information_ratio,
fees, funding, turnover, realized_pnl,
rejected, liquidated, short_sample, return_on_turnover
```

| 字段 | 含义 |
|---|---|
| `total_return` | 期末/期初 - 1 |
| `annual_return` | 按实际覆盖时间复合年化；短样本只是外推 |
| `max_drawdown` | 最大回撤（正数） |
| `mdd_start` / `mdd_end` | 回撤起点/终点（ISO 时间字符串） |
| `sharpe` / `sortino` / `calmar` | 年化风险调整收益 |
| `volatility` | 年化波动率 |
| `exposure` | 有持仓的 K 线占比 |
| `win_rate` | 已平仓交易胜率 |
| `profit_factor` | 总盈利 / 总亏损；没有亏损成交时为 `None`（∞），完全没成交时为 `0.0` |
| `avg_loss` / `avg_loss_abs` | 平均亏损（负数）/ 平均亏损绝对值 |
| `benchmark_return` | 标的首末收盘价涨幅 |
| `benchmark_volatility` | 基准年化波动率 |
| `excess_return` | 策略收益 - 基准收益 |
| `alpha` / `beta` | 相对基准的年化 Alpha / Beta |
| `tracking_error` / `information_ratio` | 主动收益的跟踪误差 / 信息比率 |
| `expectancy` | 每笔期望收益 |
| `turnover` | 累计成交名义金额 |
| `realized_pnl` | 已实现盈亏 |
| `short_sample` | 区间不足 7 天 |

---

## 附录 C：学习路径与自查清单

### 建议顺序

1. 用 §3 的最小示例跑通一次现货回测；
2. 把策略改成自己的信号，观察 `result.fills` 与 `result.equity`；
3. 学会用 `ctx.state` 管状态、用 `reduce_only` 平仓；
4. 读 §5 的数据契约，确认缺口与覆盖；
5. 学会 `save_backtest` + 桌面结果页；
6. 需要调参时用 `sweep`；
7. 需要完整生命周期时再升级到类式 `Strategy`。

### 每次回测前检查

- [ ] 服务已启动，`health()` 正常；
- [ ] 品种/周期/区间与数据覆盖一致；
- [ ] 现货没有传杠杆/资金费/强平/阶梯；
- [ ] 永续杠杆不超过 `maxLever`；
- [ ] 策略没有墙钟、联网、无种子随机；
- [ ] 状态放在 `ctx.state` 或 `self`，没有用模块全局变量；
- [ ] 平仓用 `reduce_only`，避免反手；
- [ ] 接受 next-bar fill 的成交价偏差；
- [ ] 看过 `result.gaps` 与报告 `warnings`；
- [ ] 期末仍有持仓时，理解 `closed_trades` 与净值口径。

### 参考示例

导入[双均线测试策略](../python/strategies/ma_cross.py)即可检查参数预览、历史撮合、报告归档和本地模拟。运行步骤见[第一次回测](../README.md#跑通第一次回测)。

---

## 文档关系

| 文档 | 定位 |
|---|---|
| 本文 | 教程：按使用顺序讲“怎么做” |
| [api.md](api.md) | 参考：完整签名、数据契约、边界条件 |
| [python-sdk.md](python-sdk.md) | 速览：最短上手路径与设计取舍 |
| [backtest_event_model.md](backtest_event_model.md) | 回测事件模型与撮合语义 |
| [backtest-results.md](backtest-results.md) | 报告读取与结果页口径 |
