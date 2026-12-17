# Windows 发行与签名维护手册

[Code signing policy](../CODE_SIGNING.md) · [隐私与卸载](../PRIVACY.md) · [SignPath 行为准则](https://signpath.org/terms)

## 未签名演练

在 [Windows distribution](https://github.com/Tonnielcccy/btcquant-public/actions/workflows/windows-distribution.yml) 选择主分支，保持 `request_signing` 关闭。所有作业均运行在 GitHub 托管环境中。演练使用含提交短哈希的独立版本名，不会调用签名服务或更新 Releases。

1. Ubuntu 作业编译后端镜像并导出带数据库的归档。Windows 作业编译桌面程序，检查 PE 资源。
2. 打包作业只读取同次运行的构建产物，核对提交、版本、归档和镜像摘要。按固定版本列表安装 Python 依赖，再生成 Windows 完整包和安装向导。
3. 检查向导内嵌包与独立归档是否逐字节一致。构建产物只作短期留存。正式发布仍需人工验收。

## 获批后的配置

1. 维护者为 GitHub 与 SignPath 启用多因素认证。在 SignPath 完成组织激活，按[官方 GitHub 集成文档](https://docs.signpath.io/trusted-build-systems/github)配置 GitHub App，仅授权本公开仓库。选用受信任的 GitHub.com 构建来源，限制仓库、工作流和允许的发行标签，不接受本地上传。
2. 将 [desktop.xml](../.github/signpath/desktop.xml) 和 [installer.xml](../.github/signpath/installer.xml) 分别导入名为 `desktop`、`installer` 的制品配置。两者都使用 ZIP 根节点，只签指定的一个 PE 文件，并约束原始文件名、产品名、版本和公司字段。保留必填的 `version` 参数。
3. 在 SignPath 将自动化账号限定为提交者，将仓库维护者指定为人工审批人。禁用自动审批。为两次请求分别核对来源提交、工作流、产品版本、文件摘要和审批历史。拒绝任何来源异常的请求。
4. 在 GitHub 配置变量 `SIGNPATH_ORGANIZATION_ID`、`SIGNPATH_PROJECT_SLUG` 和 `SIGNPATH_POLICY_SLUG`。将提交者令牌保存为 Actions Secret `SIGNPATH_API_TOKEN`，不要写入源码、参数、日志或工单。限制谁能推送标签及更改发布工作流。配置与权限复核完成后才将变量 `SIGNPATH_ENABLED` 设为 `true`。

## 正式签名

先核对工作区版本号、发行标签与 CI。选择包含本工作流的新标签，例如工作区版本为 `0.1.0-rc5` 时选择 `v0.1.0-rc5`，再勾选 `request_signing`。已发布的 RC4 保持原样。

- 第一次审批针对桌面程序。Windows 验证有效签名、时间戳及发布者后，才会将该文件放入 Windows 归档。
- 第二次审批针对包含上述归档的安装向导。收到结果后重新验证签名、时间戳和内嵌内容，并计算最终 SHA-256。拒绝、超时或校验失败都会终止流程。
- 发布时只使用该次运行的 `signed-<commit>` 包和 `backend` 包。不要选取中间的未签名文件。安装到干净环境，核对版本、桌面启动、行情、回测与恢复。人工上传六项附件，在下载页给出签名政策及实际签名状态，核对 GitHub 端摘要后再发布。

## 下载后核验

在 Windows 中打开文件属性的“数字签名”页。签名版应显示 SignPath Foundation 且链验证有效。也可以在安装目录和下载目录分别检查下列两个文件。

```powershell
Get-AuthenticodeSignature .\BTCQuant.exe | Format-List Status,SignerCertificate,TimeStamperCertificate
Get-AuthenticodeSignature .\BTCQuant-Setup.exe | Format-List Status,SignerCertificate,TimeStamperCertificate
Get-FileHash .\BTCQuant-Setup.exe -Algorithm SHA256
```

RC4 未签名，预期状态为 `NotSigned`。怀疑密钥或签名异常时立即关闭签名开关、撤销提交令牌、保留审核与构建记录并联系 SignPath。
