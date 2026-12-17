# 下载与签名说明 · Code signing policy

**BTCQuant 的 Windows 安装向导和桌面程序目前均未签名。** 我们不提供自签名证书，也不要求用户将证书加入 Windows 信任存储。此政策只涉及项目自己的 `BTCQuant-Setup.exe` 和 `BTCQuant.exe`。安装向导仍会验证从微软下载的 WebView2 安装程序的签名。

## 选择下载文件

从 [BTCQuant 的 GitHub Releases](https://github.com/Tonnielcccy/btcquant-public/releases) 下载所选安装方式对应的一个文件。

| 安装方式 | 文件 |
| --- | --- |
| [Windows 安装向导](https://github.com/Tonnielcccy/btcquant-public#使用安装向导) | `BTCQuant-Setup.exe` |
| [Windows 手动安装](https://github.com/Tonnielcccy/btcquant-public#手动安装-windows-完整包) | `BTCQuant-windows-<版本>.tar` |
| [Linux 后端](https://github.com/Tonnielcccy/btcquant-public/blob/main/deploy/README.md#手动安装-windows-包或-linux-后端包) | `BTCQuant-backend-<版本>.tar` |

安装向导会自动检查内嵌归档。手动安装使用包内清单检查文件。完整性检查无法验证发布者身份。Windows 可能显示“未知发布者”或 SmartScreen 警告。来源不明、内容检查失败或系统报告威胁时，请停止安装。无需导入根证书或关闭安全防护。参见[微软对 SmartScreen 和自签名证书的说明](https://learn.microsoft.com/zh-cn/windows/apps/package-and-deploy/smartscreen-reputation)。

## Current release policy

The Windows installer and desktop executable are unsigned. Download one package from [GitHub Releases](https://github.com/Tonnielcccy/btcquant-public/releases). No certificate installation is required. The bundled integrity checks do not authenticate the publisher. Follow your device's security policies.

## People and approvals

| Role | Member | Responsibility |
| --- | --- | --- |
| Author / committer | [Tonnielcccy](https://github.com/Tonnielcccy) | Maintain the public source, dependencies and build scripts |
| Reviewer | [Tonnielcccy](https://github.com/Tonnielcccy) | Review all outside contributions before merging, including changes to build and signing inputs |
| Release approver | [Tonnielcccy](https://github.com/Tonnielcccy) | Verify the tag, commit, build log, tests and file metadata, then approve each release manually |

One maintainer holds all three roles. Repository access requires MFA under this policy. The maintainer checks the release commit, test results and package integrity before publishing. Releases must disclose the actual signing status. The default Windows workflow uses `request_signing=false` and submits no signing requests.

Report unexpected files or integrity check failures through [GitHub security reporting](https://github.com/Tonnielcccy/btcquant-public/security/advisories/new) when available, or contact the maintainer through their [GitHub profile](https://github.com/Tonnielcccy). Include the version, filename and error message. Never include credentials or trading data.

[隐私与卸载 · Privacy policy](https://github.com/Tonnielcccy/btcquant-public/blob/main/PRIVACY.md) · [发行与验证手册](https://github.com/Tonnielcccy/btcquant-public/blob/main/docs/signing.md) · [第三方许可](https://github.com/Tonnielcccy/btcquant-public/blob/main/THIRD_PARTY.md)
