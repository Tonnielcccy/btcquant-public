# 运行诊断、恢复与批量研究

## 运行配置

从项目根目录执行下列 PowerShell 命令。日常启动、采集、WSL 回测、数据库控制和备份共用
[`env/stack.ps1`](../env/stack.ps1)。命令行显式选项优先，其次是当前进程环境变量、
[`infra/.env` 中的白名单配置](../infra/.env.example)和脚本默认值。修改配置后要重启相应进程。

| 配置 | 含义 |
| --- | --- |
| `BTCQ_WSL_DISTRO`、`BTCQ_WSL_USER` | 已安装的 WSL 发行版和 Linux 用户，默认 `Ubuntu2404`、`btcq` |
| `BTCQ_WSL_TARGET`、`BTCQ_WSL_PYTHON` | Linux 端 Cargo 输出目录、回测用 Python 解释器。默认从上述用户的主目录推导 |
| `BTCQ_DATA_DIR` | Windows 本机目录，相对路径从项目根目录解析。默认使用与项目并列的 `BTCqdata` |
| `POSTGRES_DB`、`POSTGRES_USER`、`POSTGRES_PASSWORD`、`POSTGRES_PORT` | 数据库连接设置，脚本会对用户名、密码和库名做 URL 编码 |
| `BTCQ_PG_CONTAINER` | WSL 中的 PostgreSQL 容器，默认 `btcq-postgres`。改名不会创建独立的数据库卷 |
| `INSTRUMENTS`、`BACKFILL_DAYS`、`FUNDING_DAYS` | 采集品种、分钟回补天数、资金费历史天数。未设置回补天数时，桌面启动用 1 天，手动采集用 2 天 |
| `WS_PROXY`、`OKX_CLOCK_REST_BASE` | 进程的行情代理和公共校时地址。脚本不修改系统代理设置 |

```powershell
.\env\quant.ps1 server
.\env\quant.ps1 doctor
.\env\quant.ps1 app
```

`doctor` 检查桌面发布版、内置 Python、数据目录、配置、WSL 服务程序、数据库和本地 HTTP。
它只检测现状，未启动服务时最后一项会失败。检查通过不保证交易所连接可用。
若之前有旧版服务正在运行，先关闭桌面并正常停止服务，再更换程序。

在已有 Ubuntu 环境中启用 Docker Engine 和 Compose 后，请按[源码安装说明](../README.md)设置发行版和用户。


## 启动阶段

数据库初始化完成后即可访问 `/api/health`，产品目录、价格历史与衍生数据在后台同步。
桌面状态栏分别报告本地服务、实时连接和当前品种的历史状态。可用
`Invoke-RestMethod http://127.0.0.1:8788/api/status` 查看 `history`。

| 单个品种的状态 | 行为 |
| --- | --- |
| `preparing` | 可以看已加载的行情、编辑策略和查看已有报告，等待初始同步 |
| `degraded` | 本次同步未完成，后台重试。查看数据目录下的 `logs/system/server.log` 定位失败接口 |
| `ready` | 初始同步完成，桌面刷新当前图表。具体回测区间的缺口仍需按原有规则检查 |

前两种状态下，要求持续采集数据的 K 线请求会返回 HTTP 503。搜索得到的临时行情仍不能用于回测。
实时连接状态还应结合 `okx.last_tick_age_secs` 查看，未收到首条行情时不能推断报价新鲜。

## 模拟账本

每个本地模拟会话在 `paper/<会话号>/` 下保留按序追加的 `journal.jsonl`。
每条事件带 SHA-256、账户状态、订单变化、新成交和资金费记录。首次写入、每 32 条事件和停止时
更新完整快照。普通查询可比较 `archive.processed` 和 `archive.persisted`。前者表示已入队序号，
后者表示写入线程已确认的序号。若出现 `archive.error`，应检查磁盘空间和写入权限，再核对账本。

重启时从有效快照的偏移量继续回放。快照校验失败会从日志起点重新构建。
若遇到截断或校验失败的记录，只保留可验证的连续前缀，查看 `recovery_warning`。
旧版快照仍可读取。已恢复的历史会话不会自动续跑。异常退出前未确认的事件需要人工核对。

关闭写入后可独立重放日志并核算资金和持仓。输出中的 `unverified` 表示证据不足，需逐条排查。

```powershell
. .\env\stack.ps1
$data = (Get-BtcqStack).BTCQ_DATA_DIR
.\runtime\python312\python.exe -B python/scripts/audit_execution_recovery.py --archive-root "$data\paper" --output runtime/ledger-audit.json
```

## 备份与恢复演练

先停止策略、保存研究文档并关闭桌面，正常停止行情服务，保留 PostgreSQL 运行。
在数据目录外选择全新的 ZIP 路径。以下示例从当前项目目录执行。

```powershell
.\env\quant.ps1 stop
.\env\quant.ps1 backup -Archive ..\backup\btcq-01.zip
.\env\quant.ps1 verify -Archive ..\backup\btcq-01.zip
.\env\quant.ps1 restore -Archive ..\backup\btcq-01.zip -RestoreData ..\BTCqdata-check -RestoreDb btcq_check
```

- 默认包含 PostgreSQL 自定义格式转储，以及数据目录内的 `strategies`、`backtests`、`notebooks`、
  `paper`、`research`、`settings`、`logs/simulations`。自定义到目录外的文件请另外备份。
  缓存、系统日志、程序、Python 环境、系统凭据库和 `infra/.env` 均不在范围内。
- 文件备份和文件恢复可分别加 `-FilesOnly`，仅恢复文件时无需 `-RestoreDb`。
  备份会拒绝链接、重名目标和检测到的并发变更。ZIP 未加密，须妥善保管。
- `verify` 检查清单、文件名与各项 SHA-256。只恢复可信来源的包。恢复先在临时目录解包并校验，
  再创建新库并在单个事务内导入。已有目录和库均不会覆盖。如果建库成功后导入失败，
  新库可能仍然存在，检查失败日志后再选择新的演练目标。
- 切换前核对策略、报告、模拟账本和行情行数。可在单独的 PowerShell 窗口把
  `$env:BTCQ_DATA_DIR` 指向恢复目录，设置 `$env:POSTGRES_DB = 'btcq_check'`，然后运行
  `server` 和 `doctor`。确保旧服务已退出，避免复用 8788 端口上的旧进程。
  在该窗口正常停止演练服务，关闭窗口后原配置仍保留。

## 批量研究

`run_grid` 仍默认单线程。纯 Python 计算可用 `backend="process"`，把函数放在可导入的
Python 模块顶层，通过主入口启动进程。以下示例使用合成得分验证扫描和续跑流程。

```python
from btcquant import expand_grid, run_grid, stable_ranges


def evaluate(params):
    score = 10 - abs(params["period"] - 12) - params["fee_bps"]
    return {"metrics": {"score": score}}


if __name__ == "__main__":
    grid = expand_grid(period=[8, 10, 12, 14, 16], fee_bps=[1, 2])
    rows = run_grid(
        evaluate, grid, workers=2, backend="process",
        checkpoint="runtime/example-grid.sqlite", run_id="example-v1",
    )
    print(stable_ranges(rows, "period", metric="score", threshold=7))
```

- 用 `initializer` 和 `initargs` 在每个工作进程中加载一次只读数据。返回结果按参数网格顺序排列。
  可传入 `cancelled` 回调。取消会停止派发任务，等待已开始的计算结束，并抛出
  `concurrent.futures.CancelledError`。
- 断点只保存成功返回的组合。用相同网格、相同 `run_id` 和同一 SQLite 文件续跑。
  策略版本、行情快照或成本假设发生变化时，使用新的标识和文件。返回值应使用可序列化的字典、
  列表或标量，支持 `Decimal`、日期和元组。
- `walk_forward` 接收 `runner(params, *, start, end)`、网格、起止时间和两个 `timedelta`
  参数 `train`、`test`。只在训练窗选参，随后在不重叠的完整验证窗计算 `out_of_sample`。
  调用方必须把读取范围限制在左闭右开的指定时间窗内。
- `stable_ranges` 固定其余参数后找出达到阈值的相邻采样点，失败点会切断区间。
  未采样点的收益未知。`cost_sensitivity` 用 `scenarios` 中的字典覆盖费率和滑点等参数，
  需要评估函数实际使用这些参数。
