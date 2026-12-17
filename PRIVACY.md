# Privacy policy · 隐私、安装与卸载

BTCQuant is a local Windows research and trading application. It connects automatically to OKX for public market data when its backend starts. Public quotes and local simulations require no exchange credentials. Exchange account access and order routing are optional. Imported Python code runs with the user's permissions and may contact other services. The third-party policies below apply to the corresponding services.

## 数据和联网行为

| 场景 | 数据去向 | 控制方式 |
| --- | --- | --- |
| 安装与启动行情服务 | 默认向 [OKX](https://www.okx.com/help/privacy-policy-statement) 请求公开行情、校时、品种和资金费等信息。服务方可见网络出口地址、请求时间及订阅品种。使用代理时代理方也可见连接信息 | 不希望联网时取消安装。已安装用户可停止后端。关闭桌面窗口不保证后端已停止 |
| 研究、回测和本地模拟 | 行情写入本地 PostgreSQL，策略、笔记本、报告、模拟账本、日志和设置保存在本地。项目没有为这些内容设置自动上报给维护者的流程 | 只运行可信脚本。Python 代码和笔记本可读取本地文件、启动程序并自行联网 |
| 可选交易所账户 | Windows 凭据管理器保存 API 凭据。连接、查询或推送时会向用户选择的 OKX 区域接口发送鉴权请求和相关账户、订单信息。区域条款以实际账户为准，例如 [OKX EEA](https://www.okx.com/help/privacy-policy-statement-eea) | 只用本地模拟时无需添加账户。停止推送后可移除保存的账户，必要时在交易所撤销密钥。停止程序不会撤销已提交的委托或平仓 |
| 安装依赖与分发 | 从 [GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) 下载时会产生下载请求。按需配置 Windows、WSL 或 WebView2 时涉及 [Microsoft](https://privacy.microsoft.com/privacystatement)，安装 Ubuntu 组件时涉及 [Canonical](https://canonical.com/legal/data-privacy)。拉取容器镜像时可能涉及 [Docker](https://www.docker.com/legal/privacy/) | 可预装所需组件并使用带镜像的完整包。系统组件和第三方软件有各自的更新、诊断和隐私设置 |

安装向导会在指定位置写入程序和数据，按选择创建桌面快捷方式，在选定的 WSL 发行版中创建实例配置、容器、网络和数据库卷，启动本机服务并绑定所选本地端口。自动安装系统依赖前会请求确认。将用户加入 Docker 组会授予相当于该 Linux 系统 root 的权限。无需额外系统更改时可跳过对应配置。

仓库与应用不要求上传个人策略或账户数据。若主动提交问题报告，请先移除凭据、网络配置、个人路径和交易记录。签名服务仅用于构建阶段，参见[签名政策](https://github.com/Tonnielcccy/btcquant-public/blob/main/CODE_SIGNING.md)和 [SignPath 隐私政策](https://signpath.io/privacy-policy)。

## 停止服务和卸载

1. 先停用策略和交易所推送，独立核实未完成的订单及持仓。需要移除凭据时先在设置的账户管理中删除对应账户。关闭桌面程序。
2. 在安装目录打开 PowerShell，运行下方命令核对目标实例。按[备份说明](https://github.com/Tonnielcccy/btcquant-public/blob/main/deploy/README.md)导出并验证要保留的数据。备份未加密，应妥善存放。
3. 执行下方停止或卸载命令。卸载会移除本实例的容器和网络，保留数据卷、账本、配置和用户数据。确认完成后删除本实例的程序目录和快捷方式。

```powershell
.\env\btcq.ps1 status -Stack deploy
# 仅停止行情后端，数据库保留
.\env\btcq.ps1 stop -Stack deploy
# 卸载本实例的容器与网络
.\env\btcq.ps1 down -Stack deploy
```

若还需彻底清除数据，先记录 `env/installation.json` 中的实例标识、数据目录和 WSL 配置目录，再分别核实并移除该实例的数据目录、数据库卷、配置、备份和已保存凭据。系统组件、共享镜像、WSL 发行版和其他项目的卷可能仍被使用，应单独核实。维护者不能远程删除用户设备上的数据。

独立 Linux 后端可在其部署目录和对应实例配置下执行 `bash ./btcq down`。源码开发环境请按[开发栈说明](https://github.com/Tonnielcccy/btcquant-public/blob/main/infra/README.md)管理。
