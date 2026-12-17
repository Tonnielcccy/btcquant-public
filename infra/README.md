# 本地开发数据库

此目录提供 PostgreSQL 17 的 Docker Compose 开发配置。安装包用户请参阅[部署手册](../deploy/README.md)。

在 Windows 项目根目录执行以下命令。需要先在 WSL2 中配置 Docker Engine 和 Compose。

```powershell
.\env\init-local.ps1
notepad.exe .\infra\.env
.\env\btcq.ps1 up
.\env\btcq.ps1 status
```

按[源码安装说明](../README.md)设置发行版和用户。首次初始化会生成随机密码，重复运行会保留已有配置。开发实例默认使用本机端口 5432 和独立的 Docker 数据卷。

- 请妥善保管本地配置和备份。不要提交 .env 文件。
- 已有数据卷需要通过数据库角色管理命令更新口令，再同步客户端配置。仅修改环境变量无法更换已有角色口令。
- 使用不同目录测试时应选择独立的实例和数据目录，单独修改容器名不会隔离数据卷。
