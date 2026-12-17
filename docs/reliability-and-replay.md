# 退出落库、实验归档与数据库升级

## 服务退出和状态口径

采集服务接收 Ctrl+C、Linux SIGTERM 或本地停止请求文件后，停止 HTTP 接收新请求，
停止后台维护与 WS 生产者，等待生产者释放发送端，再排空行情队列并提交最后一批数据。
最终提交失败会重试三次，排空总等待上限为 45 秒。失败或超时以非零状态退出，
不会输出“最终落库已确认”。故障期间未确认的数据应通过历史回补核对。

`env/quant.ps1 stop` 向当前数据目录写入停止请求，等待最多 50 秒，不会超时后自动强杀。
服务也会等待本地模拟账本确认停止事件。确认最终写入时以服务退出码和日志为准。
分品种同步状态、账本核对和异机恢复步骤见[运行诊断、恢复与批量研究](operations-and-research.md)。
Windows 服务通过数据目录的 `logs/system/server.stop.request` 接收停止请求；
测试或其他部署可以用 `BTCQ_STOP_FILE` 指定独立位置。

`/api/status` 的 `okx` 对象区分：

| 字段 | 含义 |
|---|---|
| `bars_received` | 本进程收到的行情更新数量 |
| `bars_written` | 成功 upsert 的累计行数，包含同一 K 线的后续更新 |
| `pending_bars` | 尚待成功落库的不同品种/分钟数量 |
| `write_failures` | 累计失败的批次次数 |
| `last_write_age_secs` | 距最近成功提交的秒数，尚未提交时为 null |

原有行情广播保持即时，成功落库时间不再跟随行情接收时间更新。

## 完整回测输入与离线重跑

新保存的历史回测报告会增加以下内容，原有报告、列表和图形复盘格式保持兼容：

```text
report.json                    # experiment 引用及清单哈希
experiment.json                # 输入、SDK、策略文件哈希，运行环境及结果哈希
experiment/inputs.json.gz      # 实际引擎查询与返回值、完整配置、Decimal 上下文
experiment/sdk/btcquant/*.py   # 当次 SDK 源码
workspace/                     # 已有策略源码/依赖归档
```

输入包记录引擎实际使用的原始行情、执行分钟、标记价格、资金费率、结算价格查询、
产品精度和保证金阶梯，包括可选接口缺失、空值和被过滤的行情。
它不会为归档再次请求服务，不会在重跑时回退到当前数据库。
这固定的是当次使用的产品规则，不能补出交易所未提供的历史规则版本。

完整脚本的离线重跑：

```powershell
$env:PYTHONPATH = "$PWD\python"
.\runtime\python312\python.exe -s -m btcquant replay ..\BTCqdata\backtests\某次任务 --output ..\BTCqdata\backtests\独立重跑目录
```

该命令先验证清单与各文件，再用归档 SDK 在独立进程和新工作区中执行归档入口，
拒绝 Python 网络连接，最后逐项内容哈希核对成交、订单、拒单、权益、数据统计与指标。
`replay-check.json` 的 `matched` 为 true 才表示一致。原始归档不会被重写。
Python 精确版本及归档中列出的已安装依赖版本必须匹配，差异会明确报错。

Notebook 中定义的策略没有完整脚本入口时，可以显式提供一个全新策略实例：

```python
from btcquant import replay_backtest

result = replay_backtest(report_folder, MyStrategy(...))
# 仅 on_bar 的函数式策略也可以直接传入：replay_backtest(report_folder, strategy)
```

API 使用当前 SDK，要求源码与归档一致。完整脚本自动重跑支持单次回测且要求脚本生成
相同配置。对于滚动时间窗口，离线子进程提供原实验的 UTC 结束时间 `BTCQUANT_REPLAY_END`。
[双均线测试策略](../python/strategies/ma_cross.py)使用该值重建原区间。多次回测、动态驱动或 Notebook 请通过上述 API 指定目标策略。
策略在引擎之外读取的数据文件应通过 `save_backtest(..., strategy_root=...)` 纳入工作区；
额外的外部服务或绝对路径依赖需要先改成可归档输入。
旧报告继续可读，有复盘快照的仍可复盘；缺少完整输入时不会宣称能够离线重跑。

## 数据库迁移与验收

`server-core::db::ensure_ready` 在同一事务和 PostgreSQL advisory lock 下执行迁移，
以 `public.btcq_schema_migrations` 保存连续版本、名称、SQL 校验值和应用时间。
空数据库会初始化；已由 Docker 初始化的旧数据库会通过幂等 SQL 接管，保留原有数据。
并发启动会串行迁移；失败回滚 SQL 与版本记录；未知版本或校验不一致时拒绝启动。
SQL 校验统一换行符，支持 Windows/Linux 间迁移。

当前版本为 baseline、open_interest、mark_candles。已登记的 SQL 文件应保持不变，
后续修改追加新版本。数据库账号首次升级需要相应 DDL 权限。

真实数据库测试由以下命令显式执行：

```powershell
$env:BTCQ_TEST_DATABASE_URL = 'postgres://测试账号:密码@127.0.0.1:测试端口/postgres'
cargo test -p server-core -p market-svc --locked --features server-core/test-support database_integration -- --ignored --nocapture
```

测试账号需要 CREATEDB 权限。测试只创建和删除本次生成的 `btcq_test_*` 数据库，
不会清空连接串指定的库。覆盖空库、旧库、并发升级、失败回滚、校验拒绝、跨月分区、
18 位小数、真实 API 聚合、缺分钟标记、写入故障与退出排空。

`contracts/acceptance.json` 由 Rust 和 Python 同时消费，核对 UTC 周期边界以及
USDT 账本的成交金额、手续费、资金费、已实现盈亏和全平结果。
`.github/workflows/checks.yml` 配置 Windows/Python 3.12、Linux/Python 3.11 回归、
发布编译和独立 PostgreSQL 17 集成测试。工作流上传后才会在 GitHub 实际运行。

进程级验收脚本 `env/verify-reliability.py` 还会启动独立的行情服务和本地假交易所，
确认 10 根行情尚未落库时正常停止，核对最终写入，重启后通过 HTTP 运行回测，
停止服务后执行离线重跑。它需要开发环境安装 `python[pg]`，使用同一测试连接串：

```powershell
cargo build -p market-svc --locked --features server-core/test-support
python env/verify-reliability.py --server target/debug/btcq-server.exe --desktop target/release/BTCQuant.exe --python runtime/python312/python.exe --artifacts runtime/reliability-acceptance
```

省略 `--desktop` 时使用 Python 桌面任务入口，适用于 Linux CI。
本地假交易所使用测试构建中的 loopback WS 通道；普通发布构建保持强制 WSS，
测试构建也拒绝远程明文 WS。无需修改系统证书信任。

CI 通过 `BTCQ_PYTHON` 明确指定已安装的测试解释器；应用在该变量未设置时继续使用
内置 Python。工作目录定位支持构建产物位于仓库之外、当前目录位于仓库子目录的情况。
Windows 的嵌入式 WebView 仍按 Windows 平台验证。
