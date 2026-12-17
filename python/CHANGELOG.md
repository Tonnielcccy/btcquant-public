# btcquant 变更记录

## 服务端校时更新 — 2026-12-04

- 公共校时采样 RTT 上限为 1000ms、误差上限为 500ms；本地撮合用完整误差区间检查报价和信号，保持原有时限。
- 校时等待与行情延迟分开显示；时钟暂停不产生风险撮合，资金费截止时刻按误差区间保护。

## 0.6.1 — 2026-12-04

- 新增 OKX 模拟盘执行与本地策略信号推送：凭据在桌面配置并保存到 Windows 系统凭据库，实际成交、持仓、手续费与余额由 OKX 返回，本地账户独立记账。
- 盘口接收与后台账户查询独立运行，防止网络延迟堆积旧盘口；发送前复核数据，传输有效期从实际发送计时。推送异常时暂停新增仓位，保留尚未提交的全额只减仓退出意图，恢复后核对执行；未知结果按原标识查单。
- 模拟账户创建使用独立的初始化超时预算，行情目录加载不会占用短时下单预算；完整账本核对区分本地账本与交易所账户来源。
- 短暂校时或行情暂停时，在原有信号时限内等待账户恢复后再处理分钟，过期仍只更新指标，避免重复回调。
- 下单响应未知时保留委托标识和等待状态，核对前暂停当前 SDK 客户端的新开仓，不换键重发。
- 账户连接重建先读取完整账本，核对现金、成本、均价、手续费、实现盈亏、资金费和成交序号；实时传输窗口截断时补取完整账本，不遗漏或重复回调。
- 服务重启明确显示中断和未确认委托，保留最后归档资金、持仓及记录，不伪造撤单或平仓；时间接口失败给出具体异常原因。
- 新增只读独立账本核查脚本，不修改策略或设置固定亏损、回撤阈值。

## 0.6.0 — 2026-12-02

- 报告保存实际 K 线快照和校验信息，支持历史成交图形复盘。
- 新增只读复盘解释器，按 Decimal 账本和原始顺序区分加减仓、部分成交及反手，兼容旧报告缺失字段。

## 0.5.5 — 2026-12-01

- 通过通用构造参数捕获、显式 parameters 与 PARAMETER_SCHEMA 区分配置和状态；支持继承、kwargs、数据类、中文标签及明确显示格式，不按特定字段名猜测参数和单位。设置预览隔离同名本地依赖，防止多策略之间串用模块。
- save_backtest 统一保存完整脚本入口与依赖工作区，支持 strategy_entry / strategy_root 及文件指纹；旧的纯结果记录仍可查看，缺失源码不伪造可运行入口。
- 完善实际研究环境的基础依赖、锁定版本与严格功能自检；桌面变量、函数和类型区分配色，运行设置中文化。

- 新增四类完整 1m / USDT 测试策略：EMA 趋势、Wilder RSI 回归、布林带收缩突破、北京时间日内分钟近似 VWAP 回归。共用止损、持仓到期、日终退出、全平冷却与部分成交后的退出重试。
- 新增统一历史账本、确定性、截断检查及多账户模拟巡检脚本。VWAP 使用全天预热，真实缺口停用当日均价信号；模拟启动前检查四账户容量，支持分批测试并保留已有运行。

## 0.5.4 — 2026-12-01

- 修复固定 UTC 偏移无法跟踪宿主计时频率偏差的问题：以 OKX 时间与单调时钟的滚动样本估计偏移和速率，按预测不确定性选择近期锚点。低精度或过期估计暂停成交，保留原有未来时间及行情过期保护；快照增加可选 `clock_rate`。
- 新增只读自然开平仓观察工具，以独立 BTC 数量账本逐笔核对 USDT 成交、费用、已实现盈亏、持仓和回调账户，并检查执行等待和成交盘口归档；不提交诊断订单，也不修改策略信号参数。
- 修复 WebSocket 短时读取超时导致重连并丢失收盘分钟的问题。缺失不超过 64 分钟时从本地已采集的闭合 K 线补接指标，保留原始时间和信号过期校验；未采集、仍缺失或未闭合的数据继续走缺口处理，不产生历史补成交。

## 0.5.3 — 2026-12-01

- 新增 1m / USDT 唐奇安日内示例：55/20、ATR20、2ATR 收盘止损、持仓 60 分钟后退出、北京时间 23:55 起平仓；同一完整脚本运行历史回测及实时盘口模拟。
- 模拟成交增加独立递增 `sequence`、已实现盈亏及 `account_after`；资金费也保存结算后账户。Python 合并成交/资金费事件，逐笔核对现金、成本、持仓、均价和权益，回调不再读取同批后续成交后的账户。序列缺失时停止策略，旧事件的账户近似次数明确记录，事件落入 `events.jsonl`。
- 修复预热期间恰好跨分钟的收盘事件丢失，重复事件仍只派发一次。回测和模拟的 `on_bar(ctx.now)` 均标识 K 线开盘，实际生效和信号时限使用收盘边界。
- 修复 Windows 状态文件被读取时原子替换偶发拒绝访问：短暂共享冲突重试，持续读锁延后 UI 快照刷新，不让诊断文件终止策略；其他 I/O 异常仍按原异常路径处理。
- 模拟服务通过 OKX 公共时间接口校准 UTC，采用五次采样中网络往返最短且不超过 400ms 的有效样本。每 10 秒重新校准，失败重试，旧校准最多保留 60 秒；无法校准则暂停成交。交易 UTC 与单调耗时计时分离，保留 250ms 未来时间保护及行情过期校验。
- Python 按服务端时间加本机接收后的单调耗时判断信号时效，避免 Windows/WSL 的系统时间差拒绝新鲜行情；模拟统计覆盖时间截止于真实末点。
- 新增独立历史账本、日终空仓、截断一致性与独立虚拟账户幂等/过期/反手/深度 IOC 验证脚本。分钟化参数用于检验系统，不代表适合盈利交易。

## 0.5.2 — 2026-12-01

- Rust 独立采集 OKX 历史标记分钟 OHLC，保存至 `market.mark_candle_1m`；支持断点续传、重试、逐分钟核验和自动补数。`run-collector.ps1 -RepairMarks` 可独立修复，HTTP 提供 `/api/mark-candles`；标记线没有成交量。
- `execution_mode="auto"` 优先使用 1m 执行，策略仍按原周期收盘派发；`minute` 要求完整分钟，`bar` 保留旧周期回放。`mark_price_mode="required"` 要求完整独立标记价格；`auto` 在完全无标记数据时明示回退，部分缺失直接报错；`trade` 显式使用成交代理。
- 资金费先于同刻开盘交易，使用标记分钟开盘价；权益使用标记收盘价。强平按标记路径触发，在成交价格路径上加一次不利滑点执行。
- 先匹配已知开盘成交，再处理盘中；开盘成交回调创建的保护单可以在本分钟生效，盘中未知时刻成交创建的子单下一分钟生效。信号时间标识和订单实际生效时钟分离。
- 分钟内采用“开盘→持仓不利极值→有利极值→收盘”，成交价与标记价按段进度对齐，比较条件与强平的路径触发顺序；同刻强平优先。这是明确的 OHLC 假设，不能还原逐笔先后或排队。
- STOP 支持 `trigger_source="last"/"mark"`。成交增加 `phase`，报告保存执行/权益周期、路径、歧义数和成交/标记行情 SHA-256；SDK 和报告的索提诺等统计统一采用权益采样周期。
- 已挂入的限价在后续分钟跳价或路径顶点维持 maker 属性及原限价，不凭空改善价格或重复转成 taker；强平终止基准使用当时已知成交价格，避免读取分钟未来收盘价。
- 新增真实 98 天趋势回放、盘中保护止损探针、原生/USDT 跨周期账本核对及分钟/标记风险回归。旧报告保留。

## 0.5.1 — 2026-12-01

SDK 账户与事件语义审计；旧报告保留，新增报告的 schema_version 仍为 1。

- 原生数量订单的部分成交可继续撮合，均价按累计成交量加权；同品种同根 K 线的所有订单共享参与率预算，重复派发同根也不会重置容量。
- 止损市价成交计入不利滑点，触发后的余单保持市价执行；逐笔成交回调看到对应时刻的账户状态，可撤销尚未成交的后续订单。
- 资金费按实际结算时间排序、去重，冲突费率报错；完整处理最后一根 K 线内的结算。非开盘结算优先读取该时刻的分钟开盘价，缺失时采用最后已知价格并在报告中标注。
- 开盘跳空先检查强平；保证金和维持保证金按账户合计。强平写入成交、费用、已实现盈亏和成交额，终止曲线不重复时间戳，覆盖范围及年化截止到实际终止时刻。
- USDT 模式保留并使用保证金阶梯，按实际成交价换算原生容量，避免用未来收盘价决定开盘成交额；最低手续费计入可用资金，全平的 IOC 部分成交以撤销余单结束，不误报全部成交。
- `Fill.notional` 的原生合约金额包含面值；报告和 CSV 增加 `unit`、`notional`、`contract_size`，支持独立复核。拒绝将币本位合约套用 USDT 线性盈亏公式。
- 已收盘行情不会被过期未收盘更新降级；内存行情与产品参数必须匹配；SQL 分钟表禁止伪装成其他基础周期；非法分页、无时区及反向日期范围显式报错。
- SDK 和报告统一索提诺、精确年化频率及自然月/年覆盖时长。卡玛比率改为复合年化收益/最大回撤，零回撤时留空；两个有效收益已可计算样本波动率，短样本按完整覆盖时间判断。
- 指标的 `ddof` 校验拒绝 NaN、无穷、布尔值及非整数，防止静默输出 NaN。

新增账户、事件和统计跨层回归，以及现货/永续、原生/USDT 四组固定种子成交序列的逐笔资金守恒检查。
OHLC 仍无法还原盘中条件单的精确成交时刻和排队；历史标记价格及产品历史版本仍未接入，不能把回测近似解释为交易所逐笔复刻。

## 0.5.0 — 2026-11-22

补齐“结果可解释、可复核、可复用”的三块能力。

### 新增

- `metrics.compute()` 增加 `annual_return`，以及基准与相对指标：`benchmark_return`、
  `benchmark_volatility`、`excess_return`、`alpha`、`beta`、`tracking_error`、
  `information_ratio`。基准取同一时间戳的 `EquityPoint.price`；没有价格时
  这些键为 `None`，不影响其它指标。
- 报告新增可选 `metadata`：`sdk_version`、`python_version`、`platform`、
  `strategy_hash`、`strategy_source_bytes`、`parameters_hash` 与
  `data_fingerprint`（品种/周期/K 线数/首末时间/缺口/资金费/阶梯）。
  刻意不含墙钟时间，同一运行环境下同一数据、参数与源码重复运行可得到完全相同的报告。
- `save_backtest(..., strategy_source=..., metadata=...)`：可显式指定策略源码
  与附加元数据（写入 `metadata.extra`）。
- `BacktestResult.strategy_source`：引擎能取到策略类源码时自动记录，函数式 API
  记录用户函数源码；只用于哈希，报告不保存源码正文。
- `btcquant.MemoryData`：把已取到的 `BarSeries` / `Instrument` / 资金费 /
  保证金阶梯固定到内存，供多次回测或参数扫描复用。
- `render_text` 提升为包顶层导出。

### 行为变化

- `profit_factor` 在没有亏损成交时由 `0.0` 改为 `None`（数学上是 ∞）；
  完全没有成交时仍为 `0.0`。
- `avg_loss` 保持负数不变；新增 `avg_loss_abs` 表示平均亏损的绝对值。
- 报告 `metadata` 是可选的只增字段，`schema_version` 仍为 **1**；旧报告
  继续可读，旧读取端会忽略未知字段。

## 0.4.0 — 2026-11-13

新增函数式回测 API，并把 OKX 现货与永续的产品规则显式分开。

### 新增

- `btcquant.simple` / 顶层 `backtest(inst, start, end, strategy, ...)`：
  用户只写 `strategy(ctx, bar)` 函数，不需要定义 `Strategy` 子类，也不需要
  手动构造 `BacktestConfig`。
- `SimpleContext`：`ctx.buy/sell/close`、`ctx.position`、`ctx.avg_price`、
  `ctx.cash/equity`、`ctx.state`；`buy/sell` 支持限价、止损、`reduce_only`、`tag`。
- `buy_and_hold`、`fetch_bars`、`get_instrument`、`market_rules` 便捷函数。
- `btcquant.rules`：`MarketRules` / `rules_for` / `validate_options` /
  `validate_size`，区分 SPOT 与 SWAP 的数量单位、做空、杠杆、资金费、
  强平、保证金阶梯。
- `Context.state`：函数式策略用它保存跨 bar 状态，不再需要模块全局变量。
- `validate_callable_source`：函数式策略/回调也做确定性源码扫描。

### 规则修正

- 现货禁止杠杆、资金费、强平与保证金阶梯；`leverage` 必须为 1。
- 现货卖出数量不能超过当前持仓，也不能与其他未成交卖单重复占用同一份持仓；
  超出时在提交阶段拒单，不再静默截断。
- 永续杠杆不能超过该品种的 `maxLever`；缺少 `ct_val` 的永续直接拒绝。
- 限价/止损价格必须是正的有限数，且对齐 `tick_sz`。
- 现货资金费结算显式报错；永续仍按资金费记录结算。
- 永续维持保证金按 OKX 阶梯的“名义价值 × 当前档 MMR - 累计维持保证金额”
  计算，不再只乘当前档 MMR。

### 输入与账户边界

- `Bar` / `FundingRate` 拒绝非有限数、非正价格和负成交量；`Fees` 拒绝负费率。
- 保证金阶梯在 broker 构造时校验并排序，NaN/负 MMR 不会让强平检查失效。
- `ctx.position()`、`ctx.submit()` 返回快照，`Fill` 改为不可变对象；策略不能
  直接改 broker 的持仓/订单/成交来伪造账户。
- `ApiClient` 只接受 `http(s)`，拒绝 `file://` 等协议；报告目录列表跳过符号链接
  和字段损坏的报告。
- 静态确定性扫描识别 `urllib.request` 等子模块、`random as r` 别名和更多时钟函数。
- 自动生成的 `coid` 会跳过用户已占用的编号，避免覆盖已有订单；报告临时文件改为随机名，
  并对 CSV 文本单元格做公式注入转义。

### 文档

- `docs/api.md` 以函数式 API 为主入口，补充 OKX 现货/永续规则表。
- `docs/python-sdk.md`、`README.md`、`python/README.md` 更新示例。
- 新增 `python/scripts/function_backtest.py`，同一份函数策略分别跑现货与永续。

### 兼容性

- 类式 `Strategy` / `BacktestConfig` / `BacktestEngine` 保留。
- 报告 `schema_version` 仍为 1；新增能力不改变桌面端解析契约。
- 当前仍是单品种回测；多品种组合和原生组合目标是后续工作。

## 0.3.0 — 2026-11-13

回退聚宽兼容层，回到原生类式策略 API；保留与平台无关的撮合增强。

### 变更

- 移除 `btcquant.jq`、`jq_template.py`、`test_jq.py`、`docs/joinquant-style.md`；
  不再提供模块级 `initialize` / `handle_data` / `g` / `run_daily` / `order_*`
  兼容接口。
- 原生入口仍是 `Strategy` + `Context` + `BacktestEngine` + `BacktestConfig`；
  策略状态在实例上，数据和事件时间通过 `ctx` 显式传入。
- 保留 `Fees.min_fee`、`FixedPriceSlippage` / `PriceRelatedSlippage` /
  `StepSlippage` 与 `BacktestBroker(slippage_model=...)`。这些是通用撮合能力，
  不依赖聚宽兼容层。
- 报告恢复为 schema v1 的原有字段：
  `config / metrics / data / warnings / equity / fills / rejections`。
  移除仅聚宽层使用的 `records` / `benchmark` / `logs`，以及
  `records.csv` / `benchmark.csv`。
- 移除 `validate_module_source`；只保留类式策略的
  `validate_strategy_source`。

### 兼容性

- 删除的是 0.3.0 开发期新增的兼容层，未发布的 0.2.0 公共 API 不变。
- 当前仍是单品种回测；多品种和原生组合 API 是后续工作。

## 0.2.0 — 2026-11-13

SDK 完整化：补齐服务端接口、报告工具、参数扫描、指标、CLI 与打包。

### 新增

- `btcquant.report`：`load_report` / `list_reports` / `latest_report` /
  `equity_curve` / `fills_rows` / `summary` / `compare_reports`，
  报告只读校验（`schema_version=1`），坏报告不影响其它报告。
- `btcquant.sweep`：`expand_grid` / `run_grid` / `best` / `write_results_csv`，
  结果与网格同序，单组失败不拖垮整批。
- `btcquant.indicators`：SMA / EMA / RSI / ATR / 真实波幅 / 滚动标准差 /
  布林带 / MACD / 收益率，warm-up 用 `None` 对齐 K 线。
- `btcquant.__main__`：`python -m btcquant health|status|bars|reports|version`。
- `ApiClient`：`status` / `coverage` / `derivs` / `funding` / `position_tiers` /
  `iter_candles` / `server_time` / `is_up`，连接失败可按 `retries` 重试
  （HTTP 错误不重试）。
- `HttpDataClient`：`health` / `check` / `ticker` / `candles` / `status` /
  `coverage` / `derivs` / `instruments`，品种参数缓存 + `refresh_instruments()`。
- `BarSeries`：`slice()` / `to_pandas()`；`timeframe_minutes()` /
  `validate_timeframe()` 统一周期校验。
- `Strategy.on_end()`：会话收尾钩子（期末不强平）。
- `py.typed`、`[project.scripts]`、`dev` extras、ruff/mypy 配置。

### 修正

- `reduce_only` 单不再能反向开仓：超出持仓的部分按平仓量成交，剩余撤销。
- `reduce_only` 平仓不再受"保证金不足"拦截：净值穿仓时也必须能止损出场。
- 重复 `coid` 会在下单时拒单，不再静默覆盖已有订单。
- `BacktestConfig` 在构造时校验时区、区间、现金、杠杆、参与率、周期等参数，
  数字字段接受字符串/整数并转成 `Decimal`。
- `ApiClient.candles` 把 `limit` 截断到服务端上限 5000，避免翻页提前结束。
- 资金费率结算后 `ctx.equity` 立即刷新，`on_funding` 看到的是结算后的权益。
- 清理了 4 处重复的成交阶段拒单代码，统一走 `_reject_order`。
- 绩效指标增加 `volatility` / `calmar` / `profit_factor` / `sortino` 等，
  并保证所有值有限（`NaN/Infinity` 会让报告写出失败）。
- 策略扫描允许 `random.Random(字面量种子)`，同时对无种子 `Random()` 和
  模块级随机函数给出明确报错——原实现的提示语与行为不一致。

### 保持兼容

- `report.json` 的 `schema_version` 仍为 1，字段只增不改；桌面端无需改动。
- 既有导入路径、`BacktestConfig`、`save_backtest`、`run_request` 行为不变。
