# Windows 发行与签名维护手册

[下载与签名说明](../CODE_SIGNING.md) · [隐私与卸载](../PRIVACY.md)

## 当前发行流程

Windows 公开版按未签名方式发布。保留文件元数据和内容检查，不生成或分发自签名证书。下方的签名配置仅作将来启用受信任签名时的参考。

1. 在干净的公开仓库中核对版本、提交、标签和 CI 结果。按[源码部署说明](../README.md#从源码部署)准备构建环境。使用 `env/release.ps1 -Windows -Version <版本号> -OutDir <新目录>` 从该提交重新构建。版本号不含标签前缀 `v`。不要复用其他提交的镜像。
2. 用 `env/test-windows-payload.ps1 -Directory <输出目录> -Version <版本号>` 验证安装向导、内嵌归档和独立 Windows 包。另核对后端 tar 与校验文件。用 `Get-AuthenticodeSignature` 检查输出目录的 `BTCQuant-Setup.exe` 和 `windows/BTCQuant.exe`，当前预期均为 `NotSigned`。若结果与发布说明不符，暂停发布。
3. 在隔离环境验收安装、启动、行情、回测与恢复。GitHub Releases 只上传 `BTCQuant-Setup.exe`、`BTCQuant-windows-<版本>.tar` 和 `BTCQuant-backend-<版本>.tar`。外部校验文件仅供构建和验收使用，不上传，也不在发布说明中列出摘要。注明实际签名状态和源码提交，发布前核对这三项附件的大小与摘要。
4. 已发布的版本保持原样。如果需要更改二进制文件，使用新版本和新标签。

## GitHub Actions 未签名演练

在 [Windows distribution](https://github.com/Tonnielcccy/btcquant-public/actions/workflows/windows-distribution.yml) 选择主分支，保持 `request_signing` 关闭。所有作业均运行在 GitHub 托管环境中。演练使用含提交短哈希的独立版本名，不会调用签名服务或更新 Releases。

1. Ubuntu 作业编译后端镜像并导出带数据库的归档，校验后通过作业输出将摘要传给 Windows 打包作业。Windows 作业编译桌面程序，检查 PE 资源。
2. 打包作业只读取同次运行的构建产物，核对提交、版本、归档和镜像摘要。按固定版本列表安装 Python 依赖，再生成 Windows 完整包和安装向导。
3. 检查向导内嵌包与独立归档是否逐字节一致。构建产物只作短期留存。正式发布仍需人工验收。

## 备用签名流程（未启用）

保持 `request_signing` 关闭，不配置生产凭据。只有在将来获批且满足 [SignPath 行为准则](https://signpath.org/terms)时，才执行以下配置。签名流程失败时必须停止，不能将中间产物当作签名版分发。

### 获批后的配置

1. 维护者为 GitHub 与 SignPath 启用多因素认证。在 SignPath 完成组织激活，按[官方 GitHub 集成文档](https://docs.signpath.io/trusted-build-systems/github)配置 GitHub App，仅授权本公开仓库。选用受信任的 GitHub.com 构建来源，限制仓库、工作流和允许的发行标签，不接受本地上传。
2. 将 [desktop.xml](../.github/signpath/desktop.xml) 和 [installer.xml](../.github/signpath/installer.xml) 分别导入名为 `desktop`、`installer` 的制品配置。两者都使用 ZIP 根节点，只签指定的一个 PE 文件，并约束原始文件名、产品名、版本和公司字段。保留必填的 `version` 参数。
3. 在 SignPath 将自动化账号限定为提交者，将仓库维护者指定为人工审批人。禁用自动审批。为两次请求分别核对来源提交、工作流、产品版本、文件摘要和审批历史。拒绝任何来源异常的请求。
4. 在 GitHub 配置变量 `SIGNPATH_ORGANIZATION_ID`、`SIGNPATH_PROJECT_SLUG` 和 `SIGNPATH_POLICY_SLUG`。将提交者令牌保存为 Actions Secret `SIGNPATH_API_TOKEN`，不要写入源码、参数、日志或工单。限制谁能推送标签及更改发布工作流。配置与权限复核完成后才将变量 `SIGNPATH_ENABLED` 设为 `true`。

### 正式签名

先核对工作区版本号、发行标签与 CI。选择包含本工作流的新标签，例如工作区版本为 `0.1.0-rc6` 时选择 `v0.1.0-rc6`，再勾选 `request_signing`。已发布的 RC4 和 RC5 保持原样。

- 第一次审批针对桌面程序。Windows 验证有效签名、时间戳及发布者后，才会将该文件放入 Windows 归档。
- 第二次审批针对包含上述归档的安装向导。收到结果后重新验证签名、时间戳和内嵌内容，并计算最终 SHA-256。拒绝、超时或校验失败都会终止流程。
- 发布时只使用该次运行的 `signed-<commit>` 包和 `backend` 包。不要选取中间的未签名文件。安装到干净环境，核对版本、桌面启动、行情、回测与恢复。仍只上传上文列出的三个安装包，在下载页注明实际签名状态，核对 GitHub 端摘要后再发布。

### 未来签名版的核验

在 Windows 中打开文件属性的“数字签名”页。签名版应显示 SignPath Foundation 且链验证有效。也可以在安装目录和下载目录分别检查下列两个文件。

```powershell
Get-AuthenticodeSignature .\BTCQuant.exe | Format-List Status,SignerCertificate,TimeStamperCertificate
Get-AuthenticodeSignature .\BTCQuant-Setup.exe | Format-List Status,SignerCertificate,TimeStamperCertificate
Get-FileHash .\BTCQuant-Setup.exe -Algorithm SHA256
```

启用生产签名后，若怀疑密钥或签名异常，请立即关闭签名开关、撤销提交令牌、保留审核与构建记录并联系 SignPath。
