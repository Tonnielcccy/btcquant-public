# <img src="assets/brand/btcquant.png" alt="" width="40" height="40" align="center"> BTCQuant

在 Windows 上查看 OKX 现货和永续合约行情，用 Python 编写策略，再回到 K 线上逐笔核对模拟成交。行情、Jupyter 笔记本和回测报告都保存在本机。

**当前源码仅限非商业使用。** 商业使用须另行取得授权。详见 [PolyForm Noncommercial 1.0.0](LICENSE)。

**[下载 Windows x64 预发布版 v0.1.0-rc7](https://github.com/Tonnielcccy/btcquant-public/releases/tag/v0.1.0-rc7)**　·　[安装步骤](#首次部署)　·　[第一次回测](#跑通第一次回测)　·　[Python SDK](docs/sdk-tutorial.md)　·　[常见问题](#常见问题)

**RC7 优化桌面操作。** 点击左上角 Logo 即可收起或展开侧栏，设置分类使用纯文字，Windows 桌面启动和内置 Python 运行时隐藏终端窗口。

**源码版新增数据管理。** 在「设置 → 数据管理」批量下载行情、检查并补齐缺口、管理持续采集。RC7 安装包仍在「设置 → 历史数据」下载单个品种。[查看使用说明](#查看行情和增加回测品种)

> **Windows 预发布版未签名。** Windows 可能提示“未知发布者”或显示 SmartScreen 警告。请从本仓库的 [Releases](https://github.com/Tonnielcccy/btcquant-public/releases) 下载。来源不明或系统报告威胁时，请停止安装。

![BTCQuant RC5 图形复盘，BTC-USDT 分钟 K 线上的买卖标记、持仓区间和第 13 笔模拟成交](docs/screenshots/rc5/replay.png)

**图形复盘**　图中选中了第 13 笔模拟成交，绿色阴影标出了这次买入后的持仓区间。点击 `B`（买入）或 `S`（卖出），可在图表下方核对成交时间、价格和手续费。[查看复盘操作](docs/backtest-review.md)

## 界面预览

以下是 BTCQuant RC5 的实际运行截图。点击图片可查看原图。

| [行情](#查看行情和增加回测品种) · 切换品种、周期和技术指标 | [研究](#在-notebook-中检查数据) · 用分钟行情绘制双均线 |
| --- | --- |
| [![BTC/USDT 永续合约的分钟 K 线、成交量和行情同步状态](docs/screenshots/rc5/market.png)](docs/screenshots/rc5/market.png) | [![内置 Jupyter Notebook 绘制 BTC 现货收盘价与 5、20 分钟均线](docs/screenshots/rc5/notebook.png)](docs/screenshots/rc5/notebook.png) |
| **[策略编辑](#跑通第一次回测)** · 对照 Python 源码与运行输出 | **[收益概览](docs/backtest-results.md)** · 对比策略、基准和回撤 |
| [![策略工作区左侧显示双均线策略代码，右侧显示本次回测输出](docs/screenshots/rc5/editor.png)](docs/screenshots/rc5/editor.png) | [![双均线测试的收益概览、基准曲线和回撤曲线](docs/screenshots/rc5/overview.png)](docs/screenshots/rc5/overview.png) |

行情图展示 BTC 永续合约。研究、策略编辑、收益概览和图形复盘使用同一次 **BTC 现货**回测。随附的[双均线测试策略](python/strategies/ma_cross.py)在这 240 根分钟线上产生了 21 笔模拟成交。四小时样本仅用于验证流程，年化指标不适合用于评价策略。

**查看行情、研究、回测和[本地模拟](#启动本地模拟)都无需 OKX API 密钥。** 行情服务启动后会自动连接 OKX 获取公开行情。连接交易所账户是可选功能，选择实盘账户并确认运行或推送信号后会使用真实资金下单。

[日常使用](#日常使用) · [数据与备份](#数据与备份) · [下载与签名说明](CODE_SIGNING.md) · [隐私与卸载](PRIVACY.md) · [发行构建](docs/signing.md)

## 首次部署

以下三种安装方式任选其一。点击安装方式查看具体步骤。

| 安装方式 | 需要的文件 |
| --- | --- |
| [使用安装向导](#使用安装向导) | `BTCQuant-Setup.exe` |
| [手动安装 Windows 完整包](#手动安装-windows-完整包) | `BTCQuant-windows-<版本>.tar` |
| [从源码部署](#从源码部署) | Git 仓库或源码压缩包 |

在发布页的 **Assets** 中选择对应文件即可。安装向导已包含 Windows 完整包，两者任选其一。`Source code` 是源码。仅部署 Linux 后端时，下载 `BTCQuant-backend-<版本>.tar`，按[部署手册](deploy/README.md#手动安装-windows-包或-linux-后端包)操作。

### 安装前准备

向导和 Windows 完整包都包含桌面程序、Windows 版 Python 3.12、SDK、行情服务和 PostgreSQL 镜像。**无需另装 Git、Rust、Conda 或 PostgreSQL，也不用手动建库。**

- **电脑**。Windows 11 x64 或 Windows 10 x64（系统内部版本 19041 及以上）。请开启硬件虚拟化，补装系统组件时可能需要管理员权限和重启。
- **磁盘**。程序和数据使用两个独立的本地目录。解压后，安装盘和数据盘都应保留至少 10 GB 可用空间，WSL 所在盘还需为镜像和历史行情留出空间。
- **网络**。首次补装系统组件和 Linux 依赖需要联网。实时行情和历史回补需要容器能访问 OKX。能直连就留空代理，默认本地端口为 `8788`。
- **运行环境**。桌面需要 WebView2，后端需要 WSL2、Linux 普通账户、Docker 和 Compose。向导可以检查并协助安装这些组件。使用手动包时请先自行配好。

已有安装请直接打开原目录下的 `BTCQuant.exe`。如需换机或迁移，先[备份数据](#数据与备份)，再看[迁移说明](deploy/README.md#7-从旧开发栈迁移保留旧数据可回退)。请勿覆盖旧安装。

### 使用安装向导

1. 双击 `BTCQuant-Setup.exe`。向导会自动检查内嵌安装包。若有多个 WSL2 环境，选择要运行行情服务的发行版。**看到“运行环境已就绪”可直接跳到第 3 步。**
2. 根据向导提示补齐缺少的组件，完成后点击“重新检测”。
   - 缺少 WebView2 时点“安装组件”。
   - 缺少 WSL2 时点“安装 Ubuntu”。若 Windows 要求重启，先重启。首次打开 Ubuntu 时设置 Linux 用户名和密码，再回到向导。
   - Ubuntu 24.04 用户可点“配置依赖”安装 Docker、Compose、Python 和 curl。确认前请核对 Linux 账户，[docker 组权限相当于 root](https://docs.docker.com/engine/install/linux-postinstall/)。
3. 确认安装目录和数据目录是两个独立的空目录，点击“开始安装”。需要改端口或填写代理时展开“高级选项”。出错时查看“安装日志”。
4. 在完成页检查行情。若需代理，展开“调整行情代理”，填入容器能访问的 HTTP 代理，点击“应用并重启服务”。点击“启动 BTCQuant”，接着[验证安装](#验证安装)。

### 手动安装 Windows 完整包

这条路线使用包内的 `install.ps1`。如果 WebView2、WSL2、Docker 和 Compose 等依赖已就绪，直接从[解压完整包](#2-解压完整包)开始。

#### 1. 准备 Windows 和 Ubuntu

Windows 缺少 [WebView2 运行时](https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/) 时先安装它。尚未安装 WSL2 时，在**管理员 PowerShell** 中执行 `wsl.exe --install -d Ubuntu-24.04`，按提示重启。打开 Ubuntu 创建普通用户和密码。[微软 WSL 安装说明](https://learn.microsoft.com/zh-cn/windows/wsl/install)

以下命令使用 [Ubuntu 24.04 软件源](https://packages.ubuntu.com/en/noble-updates/docker-compose-v2)安装 Docker 和 Compose。仅在**尚未安装 Docker 的 Ubuntu 24.04 终端**执行。已有 Docker 的用户请跳到下方检查。若 `systemctl` 不可用，先按[微软说明启用 systemd](https://learn.microsoft.com/zh-cn/windows/wsl/systemd)。[docker 组权限相当于 root](https://docs.docker.com/engine/install/linux-postinstall/)，请核对当前用户。

```bash
sudo apt-get update
sudo apt-get install --no-remove -y docker.io docker-compose-v2 python3 curl
sudo systemctl enable --now docker
sudo usermod -aG docker "$USER"
newgrp docker
```

用准备运行 BTCQuant 的 **Ubuntu 普通用户**检查环境。前两条应能直接成功，无需 `sudo`。还需要 Python 3.9 或更高版本、curl 和 sha256sum。

```bash
docker info
docker compose version
python3 --version
command -v curl sha256sum
```

#### 2. 解压完整包

下载 Windows 完整包后，在资源管理器中打开下载目录，在地址栏输入 `powershell` 并回车。下面以 `0.1.0-rc7` 为例，其他版本请把 `$file` 改为发布页上的文件名。默认解压到用户主目录下的 `BTCQuant\app`，需要换盘时修改 `$base`。请在同一窗口依次执行，遇到错误先停下处理。

```powershell
. {
    $ErrorActionPreference = 'Stop'
    $file = 'BTCQuant-windows-0.1.0-rc7.tar'
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw '未找到完整包，请核对下载目录和文件名' }
    $base = Join-Path $HOME 'BTCQuant'
    if (Test-Path -LiteralPath $base) { throw '目标目录已存在，请换一个新的目录' }
    $app = Join-Path $base 'app'
    $data = Join-Path $base 'data'
    New-Item -ItemType Directory -Path $app -Force | Out-Null
    tar.exe -xf $file -C $app
    if ($LASTEXITCODE -ne 0) { throw '解压失败，请检查文件和磁盘空间' }
    Set-Location -LiteralPath $app
    wsl.exe --list --verbose
}
```

#### 3. 预检、安装和启动

若已有 BTCQuant 实例，请先看[多实例安装参数](deploy/README.md#手动安装-windows-包或-linux-后端包)，为新实例指定独立的配置目录、项目名、端口和数据目录。

在上一步的输出中找到 `VERSION` 为 `2` 的发行版，把下面的 `Ubuntu-24.04` 换成它的实际名称。端口已占用时把 `8788` 改成空闲端口。多用户环境可在参数表中加上 `User = '你的 Linux 用户名'`。

```powershell
$install = @{
    Distro  = 'Ubuntu-24.04'
    DataDir = $data
    ApiPort = 8788
}
.\install.ps1 @install -DryRun
```

看到“环境检查通过”后再执行安装。`-Start` 会导入镜像、生成配置并启动数据库和行情服务。

```powershell
.\install.ps1 @install -Start
```

看到“安装完成”后，双击解压目录里的 `BTCQuant.exe`，或在当前窗口执行 `.\BTCQuant.exe`。

### 验证安装

打开桌面后查看 BTC 现货行情。也可以在浏览器里检查以下两个地址。使用自定义端口时，把 `8788` 换成实际端口。

| 检查项 | 如何判断 |
| --- | --- |
| [本地服务和数据库](http://127.0.0.1:8788/api/health) | `ok` 和 `db` 均为 `true` |
| [行情和历史数据](http://127.0.0.1:8788/api/status) | `okx.ws_connected` 为 `true` 表示实时行情已连接。`history` 中 `BTC-USDT` 变为 `ready` 后可[跑通第一次回测](#跑通第一次回测) |

首次启动默认回补最近一天的 BTC 现货和永续行情。`preparing` 表示正在同步。长时间没有进展时，在程序目录打开 PowerShell 运行 `.\env\quant.ps1 doctor`，再看[常见问题](#常见问题)。

### 从源码部署

源码版在 WSL2 中直接运行编译好的行情服务，由 Docker Compose 管理 PostgreSQL。

<details>
<summary>展开源码环境、编译和启动步骤</summary>

#### 1. 准备环境

| 环境 | 需要准备 |
| --- | --- |
| Windows x64 | [Git](https://gitforwindows.org/)、[PowerShell 7](https://learn.microsoft.com/zh-cn/powershell/scripting/install/install-powershell-on-windows)、[Visual Studio C++ 构建工具](https://learn.microsoft.com/zh-cn/cpp/build/vscpp-step-0-installation)及 Windows SDK、Rust 稳定版（MSVC）、[WebView2 运行时](https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/) |
| [WSL 2](https://learn.microsoft.com/zh-cn/windows/wsl/install) | Ubuntu（以下以 24.04 为例）、当前 Linux 用户的 Rust 稳定版、已启动的 [Docker Engine 和 Compose 插件](https://docs.docker.com/engine/install/ubuntu/) |
| 网络和端口 | WSL 能访问 OKX 公共接口。默认使用本机 `5432` 端口连接数据库，`8788` 端口访问行情服务 |

请分别在 Windows 和 WSL 中[安装 Rust](https://rust-lang.org/zh-CN/tools/install/)。项目脚本会安装独立的 Python 3.12 并创建 PostgreSQL 容器，无需手动建库或配置 Conda。

在 Windows 上打开 PowerShell 7，先运行第一条命令，确认目标发行版的 `VERSION` 为 `2`。把后续命令中的 `Ubuntu2404` 换成实际名称。记下 `whoami` 输出的用户名，并确认 `docker version` 能显示服务端版本。

```powershell
wsl.exe --list --verbose
wsl.exe -d Ubuntu2404 -- whoami
wsl.exe -d Ubuntu2404 -u root -- docker version
wsl.exe -d Ubuntu2404 -u root -- docker compose version
cargo --version
```

#### 2. 下载项目并配置

在 Windows 本地磁盘上选择一个目录。已经下载过项目的用户可以直接进入仓库根目录，从初始化配置这一步开始。

```powershell
git clone https://github.com/Tonnielcccy/btcquant-public.git BTCq
Set-Location .\BTCq
.\env\init-local.ps1
notepad.exe .\infra\.env
```

脚本根据[配置模板](infra/.env.example)生成随机密码，不覆盖已有配置。打开 `infra/.env`，按下表修改并保存。要启用可选项，请去掉该行开头的 `#`。

| 配置项 | 如何填写 |
| --- | --- |
| `POSTGRES_PASSWORD` | 脚本首次运行时生成。手工配置请使用独立随机值，不能留空。已有数据库换密时须同步更新角色口令和使用方 |
| `BTCQ_WSL_DISTRO`、`BTCQ_WSL_USER` | 填写上一步查到的发行版名和用户名，默认分别为 `Ubuntu2404`、`btcq` |
| `WS_PROXY` | 默认直连。使用代理时填 WSL 能访问的 HTTP 代理地址 |
| `INSTRUMENTS` | 初始持续采集清单，可在「设置 → 数据管理」调整，默认 `BTC-USDT,BTC-USDT-SWAP`。首次体验请保留 `BTC-USDT` |
| `BACKFILL_DAYS` | 启动时回补的分钟行情天数，桌面启动默认 `1` 天，足够运行下方示例 |

同名环境变量会覆盖文件配置。`infra/.env` 包含本机密码，请勿提交或分享。

#### 3. 编译行情服务

在仓库根目录执行以下 PowerShell 命令，进入刚配置的 WSL 发行版。

```powershell
.\env\btcq.ps1 shell
```

在打开的 **Linux 终端**中安装编译依赖，确认能找到 Cargo，再编译服务。最后一行返回 PowerShell。

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libssl-dev ca-certificates
cargo --version
cargo build --locked --release -p market-svc --target-dir "$HOME/target"
exit
```

编译成功后应有 `$HOME/target/release/btcq-server`。如果自定义了 `BTCQ_WSL_TARGET`，请将 `--target-dir` 改为相同的 Linux 路径。

#### 4. 安装研究环境并编译桌面程序

回到 **PowerShell**，在仓库根目录运行。第一条命令不指定下载代理，安装依赖后会执行自检。

```powershell
.\env\install-runtime.ps1 -Proxy ''
cargo build --locked --release -p desktop
```

若下载 Python 需要代理，将 `-Proxy ''` 换成相应地址，例如 `-Proxy 'http://127.0.0.1:7890'`。安装脚本的下载代理与行情服务的 `WS_PROXY` 分开配置。

#### 5. 启动并确认数据就绪

在同一个 PowerShell 窗口中依次运行以下命令。

```powershell
.\env\quant.ps1 start
.\env\quant.ps1 doctor
(Invoke-RestMethod 'http://127.0.0.1:8788/api/status').history
```

`start` 依次启动 PostgreSQL、行情服务和桌面程序。`doctor` 检查本机环境和服务连接。历史数据会在后台同步，桌面窗口打开后即可查看行情。

等 `BTC-USDT` 的历史状态变为 `ready` 再运行示例。`preparing` 表示正在同步，`degraded` 表示同步未完成，服务会重试。可以重复执行最后一条命令查看进度。

</details>

## 跑通第一次回测

源码和 RC7 的 Windows 包使用同一个[双均线测试策略](python/strategies/ma_cross.py)。它读取 BTC 现货最近四小时的分钟线，跳过最近两分钟。默认初始资金为 10,000 USDT，每次买入 100 USDT。

1. 在「回测」页导入安装目录或仓库下的 `python\strategies\ma_cross.py`。
2. 按 `F5` 运行，完成后打开「回测结果 → 图形复盘」。先核对行情覆盖、订单和费用。快线高于慢线才开仓，区间内可能没有成交。
3. 在编辑器中将 `main()` 的 `fast=5` 改为 `fast=10`，按 `Ctrl+S` 保存后重新运行。两次报告和源码快照分别保留。桌面编辑的是导入副本。

策略在 K 线收盘后发出订单，最早在下一根 K 线撮合。详见 [回测与撮合规则](docs/backtest_event_model.md) 和 [图形复盘](docs/backtest-review.md)。

## 日常使用

使用安装向导或 Windows 完整包安装后，双击安装目录中的 `BTCQuant.exe` 即可。程序会按需启动本地服务，关闭桌面后服务仍可继续采集。从源码部署后，在仓库根目录执行 `.\env\quant.ps1 start`。

执行下表及备份命令时，请在安装目录中打开 PowerShell。源码版使用仓库根目录。停止服务前先停止策略、保存文档并关闭桌面。

| PowerShell 命令 | 用途 |
| --- | --- |
| `.\env\quant.ps1 status` | 查看各组件状态 |
| `.\env\quant.ps1 doctor` | 检查运行环境、数据库和行情服务 |
| `.\env\quant.ps1 server` | 仅启动数据库和行情服务 |
| `.\env\quant.ps1 app` | 服务已运行时打开桌面程序 |
| `.\env\quant.ps1 stop` | 停止行情服务，保留 PostgreSQL 运行 |
| `.\env\btcq.ps1 down` | 停止并移除本项目容器，保留数据卷 |

### 查看行情和增加回测品种

在行情页按 `Ctrl+K` 搜索品种，用周期按钮切换时间跨度，点击「指标」调整参数。详见[技术指标](docs/market-indicators.md)。

使用 [RC7 安装包](https://github.com/Tonnielcccy/btcquant-public/tree/v0.1.0-rc7#查看行情和增加回测品种) 时，请在「设置 → 历史数据」下载单个品种。下列操作适用于当前 main 分支构建的桌面端和行情服务。

打开**设置 → 数据管理**，可搜索现货或永续合约。这里的选择不会切换行情图表。

- **历史下载**。默认带入当前品种和截至昨天的 7 天。点「多选」可以分多次搜索并选中最多 50 个品种。用日历选择开始和结束日期，点「开始下载」。首尾两天都包含在内，按界面时区计算，今天只取已收盘的分钟。
- **缺口补齐**。选择品种和日期后点「检查缺口」。系统按已知上市时间排除上市前的分钟。永续合约还会检查标记价格和资金费率。点「一键补齐」后会自动复查，交易所没有提供的数据会保持缺失或显示「覆盖尚未核实」。
- **持续采集**。点「添加品种」，搜索并选择交易中的品种。添加后会开始实时订阅和历史同步。点「停止采集」并确认后，已保存的数据仍可用于回测。清单保存在当前实例的数据库中，重启后继续生效。`INSTRUMENTS` 提供初始清单，界面中做过的增删优先。

批量任务按选择顺序执行，单个品种失败后会继续处理其余品种。展开「最近下载」可查看各品种的进度，单个品种下载完成后还可以复制 Python 代码。取消后可继续未完成的任务。服务重启后，重新提交同一区间会跳过已保存的完整分钟。「已保存区间」可回填品种和日期。

主动下载不改变持续采集清单。停止采集后可继续使用已保存的数据。临时报价和未收盘的分钟不能用于回测。桌面端与直连 PostgreSQL 的 Python 客户端共用相同的回测数据范围。永续合约的历史下载还会请求可用资金费率和当前保证金阶梯。

回测会在策略启动前检查所选区间。默认的永续分钟回测还需要独立标记价格和经过核验的资金费率。旧版数据首次使用时若提示费率覆盖尚未核实，请到「缺口补齐」重新核验。无法从交易所取得足够历史时，请缩短区间。短区间没有跨过结算点时，核验通过后可以正常回测。

### 在 Notebook 中检查数据

打开 **研究 → 新建研究**，将以下代码粘贴到单元格，按 `Shift+Enter` 运行。

```python
from btcquant import HttpDataClient

HttpDataClient().coverage("BTC-USDT")
```

返回结果中，`first_ts` 和 `last_ts` 是首尾分钟线的 Unix 时间戳（秒），`missing` 是缺失根数，`gaps` 列出已登记的缺口。更多示例见 [Python SDK 教程](docs/sdk-tutorial.md)。

<details>
<summary>在 Notebook 中复现截图里的双均线图</summary>

先按[第一次回测](#跑通第一次回测)运行一次示例，在默认研究目录中新建笔记本。下面的代码读取最近写入的回测行情快照，无需重新下载。若修改过目录，请将 `root` 指向实际的回测目录。不同时间运行，图形会随行情变化。

```python
import gzip
import json
from pathlib import Path

import matplotlib.pyplot as plt
import pandas as pd

root = Path("../backtests")
snapshot = max(root.glob("*/market.json.gz"), key=lambda p: p.stat().st_mtime, default=None)
if snapshot is None:
    raise FileNotFoundError("未找到回测快照，请先完成一次回测并检查目录")

with gzip.open(snapshot, "rt", encoding="utf-8") as f:
    market = json.load(f)
bars = pd.DataFrame(market["bars"])
time = pd.to_datetime(bars["ts"], unit="s", utc=True)
bars.index = time.dt.tz_convert("Asia/Shanghai").dt.strftime("%H:%M")

close = bars["close"].astype(float)
curves = pd.DataFrame({
    market["inst"]: close,
    "MA5": close.rolling(5).mean(),
    "MA20": close.rolling(20).mean(),
})
ax = curves.plot(figsize=(11, 2.55), color=["#198A82", "#EA9336", "#4168CD"], lw=1.6, grid=True)
ax.set(xlabel="Time (UTC+8)", ylabel="USDT")
plt.show()
```

`MA5` 和 `MA20` 分别使用最近 5 根和 20 根 K 线的收盘价。图中显示的是价格和均线，模拟买卖点请在「回测结果 → 图形复盘」中查看。

</details>

### 启动本地模拟

在「模拟」页找到策略，点击「开始」，将运行账户选为「本地模拟 · WSL」，点击「开始运行」。切换到交易所账户前请阅读[模拟交易与账户说明](docs/paper-trading.md)。停止策略后，交易所已有持仓仍需单独核对。

## 数据与备份

| 安装方式 | 程序目录 | 数据目录 | 行情配置文件 |
| --- | --- | --- | --- |
| 向导默认值 | `%LOCALAPPDATA%\BTCQuant\app` | `%USERPROFILE%\BTCQuantData` | Ubuntu 中的 `~/.config/<项目名>/stack.env` |
| 按上文手动安装 | `%USERPROFILE%\BTCQuant\app` | `%USERPROFILE%\BTCQuant\data` | Ubuntu 中的 `~/.config/btcquant/stack.env` |
| 源码默认值 | 仓库根目录 | 与仓库同级的 `BTCqdata` | 仓库中的 `infra/.env` |

发行版的实际数据目录、端口和 WSL 账户见程序目录下的 `env\installation.json`。在 PowerShell 中执行 `.\env\btcq.ps1 status` 可查看当前实例的配置文件路径。在对应的 Ubuntu 中编辑 `stack.env`，不要分享其中的数据库密码。源码版可通过 `BTCQ_DATA_DIR` 更改数据目录。

`strategies/` 保存可编辑的策略，`backtests/` 保存历次回测报告和快照，`notebooks/` 保存研究文档，`paper/` 保存模拟账本。历史行情保存在 PostgreSQL 数据卷中。

备份前先停止策略、保存文档并关闭桌面。保持 PostgreSQL 运行，在数据目录外选择一个尚不存在的 ZIP 文件名。

```powershell
.\env\quant.ps1 stop
.\env\quant.ps1 backup -Archive ..\backup\btcq-01.zip
.\env\quant.ps1 verify -Archive ..\backup\btcq-01.zip
```

备份包包含数据库和数据目录中的主要用户文件，未加密。`stack.env` 或 `infra/.env`、系统凭据和另存到数据目录之外的文件需单独保管。详见 [备份恢复与批量研究](docs/operations-and-research.md) 和 [离线重跑](docs/reliability-and-replay.md)。

## 常见问题

| 现象 | 排查方法 |
| --- | --- |
| Windows 显示“未知发布者”或 SmartScreen 警告 | 当前 Windows 版未签名。请确认文件来自[本仓库的发布页](https://github.com/Tonnielcccy/btcquant-public/releases)，无需导入证书或关闭安全防护。如果设备要求受信任的签名，请遵循管理员的安全策略 |
| PowerShell 提示禁止运行脚本 | 确认脚本来自可信的安装包后，个人电脑可在当前窗口执行 `Set-ExecutionPolicy -Scope Process -ExecutionPolicy RemoteSigned` 并重试。[该设置只影响当前会话](https://learn.microsoft.com/zh-cn/powershell/module/microsoft.powershell.security/set-executionpolicy)。受管理的设备请遵循管理员要求 |
| 本地检查通过，行情不更新 | 发行版请在 Ubuntu 的 `stack.env` 设置 `BTCQ_CONTAINER_PROXY`，填写容器可达的 HTTP 代理，直连时留空。容器中的 `127.0.0.1` 指向容器自身。停止模拟任务后在安装目录执行 `.\env\btcq.ps1 restart`，再检查行情。源码版请检查 `infra/.env` 中的 `WS_PROXY` |
| 源码版提示 `BTCQ_PG_CONTAINER 配置无效` | 检查同名环境变量和 `infra/.env` 中的容器名。若当前窗口运行过旧版启动脚本，请新开 PowerShell 窗口再试 |
| 源码版在 WSL 中找不到 `cargo` | 确认 `BTCQ_WSL_USER` 对应的用户已安装 Rust。若刚通过 rustup 安装，执行 `source "$HOME/.cargo/env"` 后重试 |
| 找不到 `btcq-server` 或 `BTCQuant.exe` | 发行版请确认下载的是 Windows 完整包并已完成安装。源码版请重新执行对应的编译步骤。`start -Build` 只编译桌面程序，启动时需要已有的 WSL 行情服务程序 |
| PostgreSQL 启动失败 | 检查 WSL 中的 Docker 是否运行，执行 `.\env\btcq.ps1 logs` 查看数据库日志。源码版还需检查本机 `5432` 端口是否被占用 |
| 回测提示数据不足或返回 HTTP 503 | 在「设置 → 数据管理」检查并补齐目标区间。RC7 用户可在「设置 → 历史数据」查看已保存区间。持续采集品种请等待历史同步完成 |

## 安全使用与许可

仅导入可信的 Python 脚本。脚本在当前用户权限下执行，能够读取本机文件和访问网络。请先用本地模拟账户测试，勿将密钥、配置文件、交易记录或未脱敏的日志上传到公开仓库。双均线示例只用于测试程序功能。

BTCQuant 自有代码采用 [PolyForm Noncommercial 1.0.0](LICENSE)。你可以按许可条款进行非商业使用、修改和分发。分发时须提供许可证全文或其网址，并保留所有 `Required Notice:` 声明。教育机构、公益组织等的许可范围以原文为准。

未经另行授权，请勿将本项目用于商业产品、收费托管或向客户提供付费量化分析服务。

本次变更不追溯到此前按 MIT 许可发布的版本，包括 [RC4](https://github.com/Tonnielcccy/btcquant-public/blob/v0.1.0-rc4/LICENSE) 和 [RC5](https://github.com/Tonnielcccy/btcquant-public/blob/v0.1.0-rc5/LICENSE)。字体、运行时、依赖和容器组件仍适用各自的许可条款，详见[第三方声明](THIRD_PARTY.md)。
