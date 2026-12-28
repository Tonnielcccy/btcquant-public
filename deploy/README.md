# BTCQuant 后端容器化部署

[下载与签名说明](https://github.com/Tonnielcccy/btcquant-public/blob/main/CODE_SIGNING.md) · [隐私、系统更改和卸载](https://github.com/Tonnielcccy/btcquant-public/blob/main/PRIVACY.md)

一套 Linux 后端（`btcq-server` + PostgreSQL 17），同一份 Compose 配置在 WSL2 与原生 Ubuntu 上运行。
Windows 桌面端、内置 Python、策略与回测仍在 Windows 上，只把后端服务放进容器。

> 这套部署与仓库里原来的开发栈（`infra/docker-compose.yml`，项目名 `btcquant`，卷 `btcquant-pgdata`）
> **完全隔离**：项目名、卷名、容器名都不同。迁移旧数据是单独的一步，见 §7。

---

## 1. 目录与文件

| 文件 | 作用 |
|---|---|
| `deploy/compose.yaml` | 发行编排：`server` + `postgres`，项目级卷/网络，只向回环发布 API 端口 |
| `deploy/compose.dev.yaml` | 开发覆盖层：从源码构建、发布 5432、日志更详细 |
| `deploy/btcq` | 统一入口（Linux 直接调用）：`init`/`start`/`status`/`doctor`/`stop`/`backup`/`restore` |
| `deploy/config.env.example` | 配置模板（`init` 生成真实配置时用同一套键） |
| `infra/Dockerfile.server` | 应用镜像：多阶段构建，非 root 用户运行，自带健康检查 |
| `.dockerignore` | 构建上下文白名单：不带本机配置、凭据、数据、日志 |

配置与状态都在宿主机 WSL 用户目录：`~/.config/btcquant/stack.env`（权限 600，含随机数据库密码）。

---

## 2. 前置条件

- x86-64 Linux 或 WSL2，Docker Engine、Compose 插件、Bash、Python 3.9+、curl、sha256sum。使用能操作 Docker 的普通账户。
- 已导入后端和数据库镜像，或已按第 6 节从源码构建。发行包只使用本地镜像，`doctor`、`db-up` 和 `start` 会将两个镜像的 ID 与 `manifest.json` 逐项核对。使用 `-ServerOnly` 打包时，需提前准备清单中指定的 PostgreSQL 镜像。
- 一个可用目录给模拟账本（`BTCQ_PAPER_DIR`）

Windows 额外需要：WSL2 发行版、WebView2（桌面程序用），以及一个保活 WSL 的进程
（脚本会以 `BTCQ_KEEPER=<项目名>` 标记拉起，只关自己这一个）。

---

## 3. 首次安装

### Windows 安装向导

双击同版本的 `BTCQuant-Setup.exe`。程序自带压缩的 Windows 完整包，校验后自动解压并运行安装脚本。无需旁载 tar、安装 Windows 版 Python 或手动创建数据库。

1. **检查运行环境**。向导自动检测环境。出现多个 WSL2 发行版时，选择用于运行行情服务的环境。点开“运行环境已就绪”可查看各项结果并重新检测。缺少组件时可分别安装 [WebView2](https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/) 和 [WSL2 + Ubuntu 24.04](https://learn.microsoft.com/zh-cn/windows/wsl/install)。按系统提示重启，然后打开 Ubuntu 完成普通用户和密码设置。回到向导点击“重新检测”。
2. **配置依赖**。在全新 Ubuntu 24.04 中，向导可通过 apt 安装缺少的 `docker.io`、`docker-compose-v2`、Python 3 和 curl。此步骤需要联网及 systemd。向导在获得确认后才会用 root 配置依赖，必要时启用 Docker 服务并将界面所示账户加入 docker 组。该组拥有[相当于 root 的权限](https://docs.docker.com/engine/install/linux-postinstall/)，请核对账户。已使用 Docker Desktop、其他发行版或自定义引擎时，请先确认目标普通账户可以执行 `docker info` 和 `docker compose version`。
3. **选择安装位置**。选择两个独立的空目录。默认程序目录为 `%LOCALAPPDATA%\BTCQuant\app`，数据目录为 `%USERPROFILE%\BTCQuantData`。“高级选项”可修改本地端口和行情 HTTP 代理。默认端口 8788 已占用时，向导会展开选项，请换用空闲端口。首次安装会建立独立的项目、数据库卷与配置，不会自动挂接旧实例。
4. **开始安装**。依次完成文件校验、镜像导入、数据库初始化及服务启动。需要时展开“安装日志”。安装失败会自动显示日志，处理后可重试。已解压文件会保留，重新打开向导时请选择空目录。升级、恢复旧数据请先阅读第 7 节。
5. **检查行情**。本地服务正常后，向导检查数据库、实例身份、外部时间接口、实时行情和历史回补。首次回补可能需要数分钟。若需代理，在完成页展开“调整行情代理”，填入容器可访问的 HTTP 地址，点击“应用并重启服务”。此操作只重启本次安装的后端，请先停止模拟任务。若主机代理只监听回环地址，请先处理网络可达性。代理输入框不接受账户密码。
6. 点击“启动 BTCQuant”。之后可使用桌面快捷方式或安装目录中的 `BTCQuant.exe`。向导生成的 WSL 配置保存在 `~/.config/<项目名>/stack.env`，具体路径见完成页的“安装详情”和 `env\installation.json`。下文出现的默认配置路径适用于手动安装。

### 手动安装 Windows 包或 Linux 后端包

从 [GitHub Releases](https://github.com/Tonnielcccy/btcquant-public/releases) 下载一个与部署方式对应的归档，解压到新目录。保留旧安装和数据作为回退点。

- **Windows 完整包**　下载 `BTCQuant-windows-<版本>.tar`，按[手动安装步骤](https://github.com/Tonnielcccy/btcquant-public#2-解压完整包)解压并运行包内的 `install.ps1`。
- **Linux 后端包**　下载 `BTCQuant-backend-<版本>.tar`。在下载目录运行以下命令，将示例版本号替换为实际版本号。

```bash
mkdir btcquant-backend && tar -xf BTCQuant-backend-0.1.0-rc8.tar -C btcquant-backend
```

Linux 后端包解开后，`btcq`、`compose.yaml`、`images.tar`、`VERSION`、`manifest.json` 都在**同一个目录**里，
进入解压目录后依次执行以下命令。

```bash
# 1) 使用包内清单检查文件，通过后导入镜像
sha256sum -c SHA256SUMS && docker load -i images.tar

# 2) 生成实例配置：随机数据库密码、账本目录、容器用户与目录属主对齐
./btcq init --project btcquant-prod --paper-dir "$HOME/.local/share/btcquant/data/paper" --api-port 8788

# 3) 逐项核验（镜像、目录权限、端口、代理、磁盘）
./btcq doctor

# 4) 启动并等健康
./btcq start
```

镜像标签不用手填：包里有 `VERSION` 时 `init` 会自动写 `btcq-server:<VERSION>`（也就是
`images.tar` 里带的那个）。用 `./btcq init --image <标签>` 指定其他标签时，发行包仍要求镜像 ID 一致。
从**源码树**里操作时路径是 `deploy/btcq ...`，等价。

Windows 上（普通 PowerShell，不需要管理员）：

```powershell
.\install.ps1 -DryRun                    # 核对包内文件摘要，检查 WSL、Docker、WebView2 和磁盘
.\install.ps1 -Start                     # 导入镜像 + 生成配置 + 启动
# 或者已有配置、只想启停：
.\env\btcq.ps1 up     -Stack deploy      # 保活 WSL + 启动容器并等健康
.\env\quant.ps1 start -Stack deploy      # 桌面端也连容器化后端
.\env\quant.ps1 stop  -Stack deploy      # 停后端，数据库保留
```

源码树默认使用 `-Stack local`。Windows 发行包要先安装，再运行桌面程序或管理脚本。两者都以 `env\installation.json` 中的绑定为准，使用 `deploy` 模式。安装记录只保存实例、数据目录、端口与 WSL 选择，密码留在 WSL 的 `stack.env`。不要把安装后的目录再次分发。

多发行版或已有数据时，给新实例独立的目录、项目名和端口。先运行 `-DryRun`，用相同参数去掉 `-DryRun` 后再安装。请按实际环境替换示例值。

```powershell
.\install.ps1 -Distro Ubuntu-24.04 -User ubuntu -ConfigDir /home/ubuntu/.config/btcq-new -Project btcq-new -ApiPort 18788 -DataDir 'D:\BTCQuant\data' -DryRun
```

Windows 包含桌面运行所需的 SDK、回测入口和一个双均线测试策略。个人策略、研究脚本、笔记本和账本由使用者另行导入或恢复。

---

## 4. 日常命令

```bash
deploy/btcq status            # 容器状态 + /api/health + /api/status
deploy/btcq start             # 启动（幂等；端口被别的程序占用会说明是谁）
deploy/btcq stop              # 停 server，数据库保留
deploy/btcq stop all          # 停整个栈
deploy/btcq restart           # 重启 server
deploy/btcq logs postgres     # 跟日志（json-file 轮转 20m×3）
deploy/btcq psql              # 进 psql
deploy/btcq doctor            # 逐项诊断，失败项以非零退出码结束
deploy/btcq config            # 打印本实例配置（不含密码）
```

开发期（改 Rust，只重建后端容器）：

```bash
deploy/btcq start --dev --build
```

---

## 5. 数据归属

| 数据 | 位置 | 备注 |
|---|---|---|
| 历史行情 / 交易表 | 命名卷 `<项目名>_pgdata`（ext4） | 不放在 Windows 挂载盘；换机用备份恢复 |
| 模拟账本 | `BTCQ_PAPER_DIR`（绑定挂载到容器 `/data/paper`） | Windows 上是 `..\BTCqdata\paper` |
| 策略、Notebook、回测、设置 | Windows `BTCqdata`，由桌面端管理 | 不进镜像、不进容器 |
| 日志 | `docker logs` / json-file | 程序只写标准输出 |
| 数据库密码 | `~/.config/btcquant/stack.env`（600） | 不进镜像、不进镜像包 |

容器以非 root 运行，`BTCQ_UID/BTCQ_GID` 与账本目录属主一致（`init` 自动取），
`start` 会先以该用户真实写一次目录再启动，权限问题在启动前就暴露。

### 备份、校验与恢复

先停止策略和写入，保存文件，保留 PostgreSQL 运行。备份可能含个人研究和账户数据，未加密，单独保管。恢复只写新目录和新库，完成后不会自动切换实例。不要把备份放进正在备份的文件夹中。

在 Linux 后端包根目录执行以下命令。省略 `--with-files` 时只备份数据库。账本归档、清单和摘要需与 dump 一同保留。恢复含账本的备份必须带 `--paper-dir`，只恢复数据库时明确传 `--db-only`。

```bash
./btcq backup --with-files --out "$HOME/btcq-backups"
./btcq backup --verify --out "$HOME/btcq-backups"
# F 替换为生成的 .dump 文件绝对路径
./btcq backup --verify --file "$F"
./btcq restore --file "$F" --database recovered --paper-dir "$HOME/new-ledger"
```

在 Windows 包根目录可一次备份数据库、实际挂载的模拟账本、策略、回测、Notebook、研究、设置和模拟日志。ZIP 内含 `market.dump`、`data/` 文件和 `manifest.json`。省略 `-Archive` 使用数据目录下的 `backups`，也可以指定新 ZIP 或输出目录。目录模式每次另建文件，校验跟踪该实例最后一次尝试，失败时不会退回旧文件。

```powershell
.\env\quant.ps1 backup -Archive 'D:\备份 文件\new.zip'
.\env\quant.ps1 verify -Archive 'D:\备份 文件\new.zip'
.\env\quant.ps1 restore -Archive 'D:\备份 文件\new.zip' -RestoreDb recovered -RestoreData 'D:\恢复 文件\new'
```

仅恢复文件可使用 `-FilesOnly -RestoreData 新目录`。跨实例、旧版 ZIP 的内容校验可直接执行 `.\runtime\python312\python.exe -B .\env\backup.py verify --archive 文件.zip`。部署模式的 `verify` 另核对来源项目、实例和库名。旧 Linux `.dump` 交给 `./btcq restore`，不要把 ZIP 改名为 dump。

---

## 6. 从源码构建与发布

```powershell
# 本地构建镜像（WSL 里执行，构建期代理按需传入）
docker build --network=host -f infra/Dockerfile.server -t btcq-server:local .

# 正式发布包：镜像 + compose + btcq + 清单 + 校验
.\env\release.ps1                    # dist/backend/、dist/BTCQuant-backend-<版本>.tar
.\env\release.ps1 -Windows           # 另出 Windows 完整包和 BTCQuant-Setup.exe，校验文件留在本地
.\env\release.ps1 -Version 0.1.0-rc8 -SkipBuild -Windows -OutDir .\dist\repack  # 复用同版本后端镜像，重建桌面端和归档
```

从本地构建产物单独生成向导时，请保留构建脚本生成的 `.tar.sha256`。归档和校验文件放在同一目录后，在 Windows x64 上执行下方命令。构建脚本使用系统 .NET Framework 4.8 编译器和 WPF，已有输出会被保留。生成的 EXE 未自动签名，如需签名请在发布前完成并重新生成外部摘要。

```powershell
.\env\build-setup.ps1 -Archive .\dist\BTCQuant-windows-0.1.0-rc8.tar -OutDir .\dist\installer
```

构建要访问 crates.io 与 Debian 源，所以用 `--network=host`：BuildKit 默认给每个构建步骤
单独的 network namespace，里面的 `127.0.0.1` 指向构建容器自己，连不到宿主机回环上的代理
（只监听宿主机回环地址的代理会直接 Connection refused）。
`env/release.ps1` 已固定带上该参数，构建期代理从 `HTTPS_PROXY` 自动取。

`manifest.json` 记录提交、平台、镜像 ID、数据库主版本、迁移最高版本，以及构建/验收所用的
Docker 与 Compose 版本。两台主机导入后比对镜像 ID 即可确认是同一制品。

---

## 7. 从旧开发栈迁移（保留旧数据，可回退）

本次数据管理更新包含第 4、5 号数据库迁移。请先备份，再使用同一版本的服务端、桌面端和 Python SDK。旧库升级后若提示资金费率覆盖尚未核实，可在「设置 → 数据管理 → 缺口补齐」检查并补齐所选区间。

旧栈：项目 `btcquant`、容器 `btcq-postgres`、卷 `btcquant-pgdata`、服务以普通进程跑在 WSL 里。
新栈：项目 `btcquant-prod`（可改）、卷 `btcquant-prod_pgdata`。
只要项目、端口、配置和数据目录均独立，两个实例可并存。先停旧服务和写入，保留旧数据库运行，在旧源码树生成 ZIP 并校验。

```powershell
.\env\quant.ps1 backup -Stack local -Archive 'D:\backup\old.zip'
.\env\quant.ps1 verify -Stack local -Archive 'D:\backup\old.zip'
```

**迁移到 Windows 新包**。先按第 3 节用独立目录安装，暂时不要传 `-Start`。只启动数据库，将 ZIP 恢复到空库及另一处从未创建的新目录。

```powershell
.\env\btcq.ps1 db-up -Stack deploy
.\env\quant.ps1 restore -Stack deploy -Archive 'D:\backup\old.zip' -RestoreDb btcquant -RestoreData 'D:\backup\restored' -ReplaceEmpty
```

确认新实例的 `-DataDir` 里只有空的 `paper` 后，将 `restored` 目录的内容复制到这个新数据目录。请先核对实际的 `BTCQ_PAPER_DIR`，若单独挂载则将恢复的 `paper` 内容复制到对应的新账本目录。切勿覆盖旧目录。用 `.\env\btcq.ps1 up` 启动，运行 `.\env\quant.ps1 doctor`，再核对历史记录与账本。

**迁移到独立 Linux 后端**。先在 Windows 用上文的 ZIP 校验命令检查所有内容，另用 `-FilesOnly` 恢复文件。将已校验 ZIP 复制到 Linux，以下示例在后端包目录读取 `old.zip` 并验证清单内的数据库摘要。新实例先执行 `./btcq init`，使用独立项目和新账本目录。

```bash
python3 - <<'PY'
import hashlib, json, pathlib, shutil, zipfile
with zipfile.ZipFile("old.zip") as z:
    expected = json.loads(z.read("manifest.json"))["files"]["market.dump"]
    with z.open("market.dump") as src, open("old.dump", "xb") as dst:
        shutil.copyfileobj(src, dst)
h = hashlib.sha256()
with open("old.dump", "rb") as f:
    for chunk in iter(lambda: f.read(1048576), b""):
        h.update(chunk)
if h.hexdigest() != expected:
    raise SystemExit("摘要不符，请停止迁移")
with open("old.dump.sha256", "x") as f:
    f.write(expected + "  old.dump\n")
PY
./btcq db-up
./btcq restore --file old.dump --database btcquant --replace-empty
```

将已恢复的 `paper` 内容复制到新账本目录，其他文件留在桌面端。在服务停止且目标库没有业务表时才允许 `--replace-empty`。最后执行 `./btcq start` 和 `./btcq doctor`。切换前核对品种、K 线数量与时间范围、模拟账本和抽样回测。需要回退时停新实例，保留新卷和旧卷，旧程序继续使用旧库与原数据目录。

---

## 8. 故障诊断

| 现象 | 先看什么 |
|---|---|
| `start` 报「150 秒内未通过健康检查」 | `deploy/btcq logs postgres`；数据库不就绪时 server 不会启动 |
| server 容器反复退出 | `deploy/btcq logs server`：迁移校验失败、`DATABASE_URL` 不匹配、端口不对 |
| 日志出现 TLS reset、产品目录同步失败或历史回补超时 | 在实例的 `stack.env` 设置容器可达的 HTTP 代理 `BTCQ_CONTAINER_PROXY`，执行 `restart` 后再运行 `doctor`。WebSocket 和 HTTPS 共用此设置。宿主机代理若仅监听回环地址，单改成 `host.docker.internal` 仍无法连接。请使用仅允许该容器网络访问的地址。 |
| 账本不落盘 | `doctor` 的「容器用户可写账本目录」；`BTCQ_UID/BTCQ_GID` 与目录属主不一致是最常见原因 |
| 端口 8788 被占用 | `doctor` 会说明是「本实例」「其他实例」还是「别的程序」；改 `BTCQ_API_PORT` 后 `restart` |
| 桌面端报实例/版本不匹配 | `/api/health` 的 `service.instance`/`service.api` 与桌面端期望不一致；确认端口上是自己的实例 |
| 局域网访问到了 8788 | 端口只发布到 `127.0.0.1`；检查是否有别的进程监听 `0.0.0.0` |

`/api/health` 返回 `ok`、`db`，以及 `service`（`name`/`version`/`api`/`instance`）。
`/api/status` 单独报告行情链路，避免把「服务活着」当成「行情在同步」。
