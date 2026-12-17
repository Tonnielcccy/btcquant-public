# btcquant Python SDK

> 版本 0.5.0。桌面端的「回测中心」、研究 Notebook、以及无窗口 `--run-script`
> 用的都是这一套代码。本文是给"要在软件里写策略/做研究"的人看的，
> 不涉及 Rust 服务内部实现。
>
> 完整 API 参考（含数据契约）见 [api.md](api.md)。

## 1. 定位与三条边界

`btcquant` 是**回测与研究核心**，不是交易执行库：

1. **数据同源**：Python 与 UI 都通过本地 Rust 服务（默认
   `http://127.0.0.1:8788`）取行情。Python 不直连 OKX，也不直连 PostgreSQL
   （`DataClient` 直连 PG 只用于命令行/离线研究）。
2. **金额精确**：撮合、持仓、净值全程 `Decimal`；只有绩效统计才转 `float`。
3. **可复现**：策略不能读真实时钟、不能联网；随机必须用字面量种子。
   同一份数据、同一组参数重跑，成交逐笔一致（有截断测试守着）。

## 2. 导入与运行环境

软件内置 CPython 3.12（`runtime\python312`），启动脚本时把仓库的 `python\`
放进 `PYTHONPATH`，所以**不需要 pip install**：

```python
from btcquant import (
    ApiClient, HttpDataClient,            # 数据
    MemoryData,                           # 复用已取数据
    BacktestConfig, BacktestEngine,       # 回测
    Strategy, Side, OrderType,            # 策略
    save_backtest, load_report,           # 报告
    render_text,                          # 文本报告
)
```

独立使用（自己的 venv）时：

```powershell
pip install -e "python[research]"   # pandas/polars/jupyter
pip install -e "python[pg]"         # DataClient 直连 PostgreSQL
pip install -e "python[dev]"        # pytest/ruff/mypy
```

内置运行时**没有安装 psycopg**。在软件里请用 `HttpDataClient`；`DataClient`
只用于终端里、装了 `[pg]` 的环境。

### 2.1 函数式 API：不写类

如果只是快速验证策略，不用定义 `Strategy` 子类，也不用拼 `BacktestConfig`：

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
        ctx.buy(0.01)       # 现货单位是 BTC；永续是张
    elif ma20 > bar.close and ctx.position > 0:
        ctx.close()


end = datetime(2026, 11, 12, tzinfo=timezone.utc)
result = backtest(
    "BTC-USDT",
    start=end - timedelta(days=7),
    end=end,
    strategy=strategy,
    timeframe="5m",
)
print(result.metrics["total_return"])
```

常用入口：`backtest`、`buy_and_hold`、`fetch_bars`、`get_instrument`、
`market_rules`。现货和永续的规则差异由 SDK 自动处理，详见
[api.md §2.3](api.md#23-okx-现货-vs-永续)。

[双均线测试策略](../python/strategies/ma_cross.py) 可以直接导入桌面。计算规则和运行方法见 [API 示例](api.md#26-完整可运行示例双均线趋势--固定止损)。

## 3. 数据接口

### 3.1 `ApiClient` —— 原始 HTTP 接口

```python
api = ApiClient()                 # 默认读 BTCQUANT_API，否则 127.0.0.1:8788
api.health()                      # {'ok': True, 'db': True, ...}
api.is_up()                       # 探活，不抛异常
api.server_time()                 # 服务端 unix 秒
api.instruments()                 # 全部品种参数
api.candles("BTC-USDT", tf="5m", limit=100, end=None)
api.iter_candles("BTC-USDT", limit=500, max_bars=2000)   # 自动向左翻页
api.ticker("BTC-USDT")
api.status()                      # 采集链路 + 各品种缺口数
api.coverage("BTC-USDT", tf="5m") # 覆盖与缺口明细
api.derivs("BTC-USDT-SWAP")       # 资金费率 / 持仓量快照
api.funding("BTC-USDT-SWAP", start=..., end=...)
api.position_tiers("BTC-USDT-SWAP")
api.bars("BTC-USDT", tf="5m", limit=200)   # DataFrame；没装 pandas 返回 list
```

要点：

- 价格一律是字符串，SDK 再转 `Decimal`，避免浮点误差。
- `limit` 会被服务端限制在 1~5000；SDK 先做同样的截断，避免翻页逻辑误判。
- **本机请求绕过系统代理**。系统代理启用时 `urllib` 默认读
  `HTTP_PROXY`，本机地址会 502。
- 连接被拒绝时按 `retries` 重试（默认 1 次，指数退避）；HTTP 4xx/5xx 不重试，
  错误信息带服务端返回的正文。

### 3.2 `HttpDataClient` —— 回测数据源（推荐）

```python
data = HttpDataClient()                 # page_size 默认 5000
data.health()
data.check()                            # 服务 + 品种数，研究页开篇自查
data.instruments()                      # {inst_id: Instrument}，带缓存
data.instrument("BTC-USDT-SWAP")
data.bars("BTC-USDT", start, end, "5m") # BarSeries，[start, end)
data.funding(...) / data.position_tiers(...)
data.ticker(...) / data.candles(...)
data.status() / data.coverage(...) / data.derivs(...)
```

`bars()` 会按 `ts < end` 分页拉基础 1m，再统一聚合；单页上限不会截断长区间。
缺口不补假数据，`is_closed=False` 的 K 线保留标记，由引擎过滤。

### 3.3 周期与聚合

- 支持 `1m`~`1440m`（任意整数分钟）、`1h`~`24h`、`1D`、`5D`、`1W`、`1M`、`1Y`。
- `1m` 为一分钟、`1M` 为自然月；周线 UTC 周一开始，月线/年线按 UTC 自然月/自然年聚合，包含闰日。
- `aggregate(bars, "7m")` 严格按 **UTC** 对齐；一个桶里必须每个基础分钟都
  存在、都收盘，否则该桶 `is_closed=False`。
- `timeframe_minutes(tf)` / `validate_timeframe(tf)` 给出可读报错，
  不再抛裸 `KeyError`。

`BarSeries` 常用方法：`gaps()`（缺口）、`slice(start, end)`、`step()`、
`to_pandas()`、`to_polars()`。

## 4. 回测

```python
from datetime import datetime, timedelta, timezone
from decimal import Decimal

cfg = BacktestConfig(
    inst="BTC-USDT-SWAP",
    start=datetime(2026, 8, 1, tzinfo=timezone.utc),
    end=datetime(2026, 11, 1, tzinfo=timezone.utc),
    timeframe="5m",
    initial_cash=Decimal("10000"),
    fees=Fees(swap_maker=Decimal("0.0002"), swap_taker=Decimal("0.0005")),
    slippage_bps=Decimal("1"),
    participation_cap=Decimal("0.1"),
    leverage=Decimal("2"),
    include_funding=True,
    use_position_tiers=True,
)

result = BacktestEngine(HttpDataClient(), MyStrategy(), cfg).run()
result.final_equity
result.metrics          # 见 §6
result.fills / result.rejected / result.gaps / result.liquidated
```

每根 K 线内部顺序（也是"无未来函数"的关键）：

```
资金费结算 → 上一根及更早的挂单成交 → 盯市记净值 → 强平检查
→ 缺口回调 → on_bar（这里下的单最早下一根成交）
```

`BacktestConfig` 在构造时就校验：`start/end` 必须带时区且 `start < end`、
`initial_cash > 0`、`0 < participation_cap ≤ 1`、`leverage ≥ 1`、
`0 ≤ maintenance_margin_ratio < 1`、周期名合法；数字字段传字符串/整数会被
转成 `Decimal`。

硬规则：`next-bar fill`；同根 K 线止损与止盈同时触发只认止损；
无成交量不成交；单笔不超过当根成交量 10%（可配）；`leverage` 参与保证金校验；
现货不能做空、不能透支；`reduce_only` 只减仓、不会反手。

期末持仓不强制平仓，净值按最后一根收盘价盯市。

## 5. 策略 API

```python
class MyStrategy(Strategy):
    inst = "BTC-USDT"

    def on_start(self, ctx):
        self.ready = False

    def on_bar(self, ctx, bar):
        if not self.ready:
            ctx.submit(self.inst, Side.BUY, Decimal("0.001"))
            self.ready = True

    def on_fill(self, ctx, fill): ...
    def on_funding(self, ctx, rate, payment): ...
    def on_data_gap(self, ctx, start, end, missing): ...
    def on_end(self, ctx): ...        # 收尾钩子，只调用一次
```

`ctx` 只暴露这些能力：`now / cash / equity / position(inst) / account(inst)`、
`submit(...) / cancel(coid) / cancel_tag(inst, tag) / close_position(inst)`。

静态检查（`validate_strategy_source`，引擎启动时自动执行）：

| 禁止 | 说明 |
|---|---|
| `datetime.now/utcnow/today`、`time.time/monotonic` | 用 `ctx.now`，它是当前事件时间 |
| `requests` / `urllib` / `socket` / `aiohttp` / `httpx` | 策略不允许联网 |
| `random.random()` / `randint()` / `seed()` 等模块级随机 | 状态不可复现 |
| `random.Random()` 无种子、或种子不是字面量 | 回测必须逐位可复现 |

允许 `random.Random(42)`：种子是常量，重跑结果一致。

### 5.1 策略执行边界

`BacktestEngine` 只做三件事：按事件全序喂数据、把订单交给撮合器、记录净值和成交。
策略不能读真实时钟、不能联网、不能使用不可复现的随机数；这些约束由
`validate_strategy_source()` 在启动时静态扫描。

## 6. 绩效指标

`result.metrics` 包含：

`initial_cash / final_equity / total_return / annual_return / max_drawdown / mdd_start / mdd_end /
sharpe / sortino / volatility / calmar / longest_drawdown_bars / bars / exposure /
fills / closed_trades / win_rate / profit_factor / gross_profit / gross_loss /
avg_win / avg_loss / avg_loss_abs / expectancy / max_consecutive_losses /
trades_per_day / best_bar / worst_bar /
benchmark_return / benchmark_volatility / excess_return / alpha / beta /
tracking_error / information_ratio /
fees / funding / turnover / realized_pnl / rejected /
liquidated / short_sample / return_on_turnover`

浮点指标要么有限，要么为 `None`（净值点缺少 `price` 时基准指标为空）。
`profit_factor` 没有亏损成交时为 `None`（∞），完全没成交时为 `0.0`；
`avg_loss` 是负数，正幅度用 `avg_loss_abs`。
`render_text(result)` 输出纯文本报告（也可从 `btcquant` 顶层导入）。

## 7. 报告

每次运行写到 `runtime/backtests/<任务>/`：`report.json`、`equity.csv`、
`fills.csv`、`rejections.csv`，`schema_version=1`（桌面端按这个解析）。

```python
from btcquant import (
    save_backtest, list_reports, latest_report, load_report,
    equity_curve, fills_rows, summary, compare_reports,
)

folder = save_backtest(result, strategy_name="MyStrategy", parameters={"fast": 5})
info = latest_report()                    # ReportInfo（按修改时间倒序）
report = load_report(folder)              # 校验 schema 后返回 dict
curve = equity_curve(report)              # [(datetime, Decimal)]
rows = fills_rows(report)                 # 成交明细
diff = compare_reports(report_a, report_b)  # 指标差值
```

`list_reports(root)` 会跳过损坏/版本不符的目录，不影响其它报告；
根目录默认取 `BTCQUANT_REPORTS`，否则是仓库的 `runtime/backtests`。

报告的 `metadata` 记录 `sdk_version`、`strategy_hash`、`parameters_hash` 与
`data_fingerprint`，便于回答"这份结果是用哪版 SDK、哪份策略和哪段数据跑出来的"。
元数据不含墙钟时间，同一运行环境下重复运行保持逐字节一致；自定义附加信息用
`save_backtest(..., metadata={...})` 写入 `metadata.extra`。

## 8. 参数扫描

```python
from btcquant import expand_grid, run_grid, best, write_results_csv

grid = expand_grid(fast=[5, 10, 20], slow=[40, 60])

def runner(p):
    cfg = BacktestConfig(..., timeframe="5m")
    r = BacktestEngine(data, MaCross(**p), cfg).run()
    return {"metrics": r.metrics}

rows = run_grid(runner, grid)             # 与网格同序；单组失败不中断
winner = best(rows, "total_return")
write_results_csv("runtime/sweeps/ma.csv", rows)
```

输出列：`ok`、`error`、`param.<参数名>`、`metric.<指标名>`。
`workers > 1` 用线程池（IO 型任务有效；纯 Python 回测受 GIL 限制）。

扫描前先 `MemoryData.load(...)` 取一次数，`runner` 内复用同一份快照，可以省掉
每组参数重复的 HTTP 分页与聚合。

## 9. 技术指标

`btcquant.indicators`（纯 Python，warm-up 段返回 `None` 与 K 线对齐）：

```python
from btcquant.indicators import sma, ema, rsi, atr, bollinger, macd, stdev, returns

ma20 = sma(closes, 20)
dif, dea, hist = macd(closes, 12, 26, 9)
upper = bollinger(closes, 20, 2.0)[1]
```

输入接受 `float / int / Decimal`；`NaN`、`inf`、长度不一致直接报错。

## 10. 命令行

```powershell
python -m btcquant health
python -m btcquant status
python -m btcquant bars BTC-USDT --tf 5m --limit 20
python -m btcquant bars BTC-USDT --tf 5m --limit 2000 --csv runtime\btc.csv
python -m btcquant reports list
python -m btcquant reports show runtime\backtests\py-123
python -m btcquant reports latest
```

只读；不提供"运行任意脚本"的入口（那需要桌面端的工作目录与环境变量约定）。

## 11. 兼容性与限制

- `btcquant` 0.5.0 增加了基准/风险指标、报告 `metadata`、`MemoryData` 数据复用与
  `render_text` 顶层导出；报告 schema 仍为 1，字段只增不改。
- `btcquant` 0.4.0 增加了函数式 API（`backtest` / `ctx.buy` / `ctx.sell`），
  并强制区分 OKX 现货与永续规则；类式 `Strategy` 仍然保留。
  0.2.0 修改了策略随机规则与 `reduce_only` 语义。其余导入路径、
  `BacktestConfig`、`save_backtest`、`run_request` 行为不变；报告 schema
  仍为 1，字段只增不改。
- 引擎当前是**单品种**：一个 `BacktestConfig` 只喂一条 `inst` 的 K 线，
  broker 允许持仓但引擎不会派发第二个品种。
- 资金费与强平用 K 线价格近似标记价格；保证金阶梯取服务当前快照。
- 策略静态检查是"防回测作弊"，**不是安全沙箱**：脚本以当前用户权限运行。
