# btcquant SDK

仓库与 Windows 包共用一份[双均线测试策略](strategies/ma_cross.py)。桌面导入这一个文件即可回测或运行本地模拟。参数在脚本内设置，运行方式见[模拟交易说明](../docs/paper-trading.md)。

BTCQuant 的回测与研究核心。桌面端、研究 Notebook、回测中心里的 `.py`
脚本都直接从 `python/` 导入它，**不需要 pip install**（启动时把该目录放进
`PYTHONPATH`）。

完整文档见 [`docs/python-sdk.md`](../docs/python-sdk.md)，完整 API 参考（含数据契约）
见 [`docs/api.md`](../docs/api.md)。这里只放最短的上手路径。

## 三条边界

1. **数据同源**：Python 与 UI 都走本地 Rust 服务（`127.0.0.1:8788`），
   Python 不直连交易所。
2. **金额精确**：撮合与净值全程 `Decimal`，只有统计指标转 float。
3. **可复现**：策略不能读真实时钟、不能联网、随机必须用字面量种子；
   同一份数据重跑逐笔一致。

## 运行测试策略

启动本地行情服务，等 BTC-USDT 的分钟行情就绪后，从项目根目录执行以下命令。

```powershell
$env:PYTHONPATH = (Resolve-Path .\python).Path
.\runtime\python312\python.exe -s -B .\python\strategies\ma_cross.py
```

脚本用 5 根和 20 根分钟线计算均线，按 USDT 金额下单。运行结束后打印报告目录。可修改 `main()` 中的参数，或在桌面查看图形复盘。

## 安装（仅独立使用 / 开发）

```powershell
# 在你的 Python 环境里
pip install -e "python[research,dev]"
# 需要 DataClient 直连 PostgreSQL 时再加 pg
pip install -e "python[pg]"
```

内置运行时不需要这一步；它通过 `PYTHONPATH` 导入本目录，依赖固定在
`env/python-runtime-requirements.txt`。

## 测试

```powershell
runtime\test-env\Scripts\python.exe -m pytest python\tests
```
