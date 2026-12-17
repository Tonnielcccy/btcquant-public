# 签名与下载校验 · Code signing policy

**BTCQuant 的 Windows 安装向导和桌面程序目前均未签名。** 我们不提供自签名证书，也不要求用户将证书加入 Windows 信任存储。此政策只涉及项目自己的 `BTCQuant-Setup.exe` 和 `BTCQuant.exe`。安装向导仍会验证从微软下载的 WebView2 安装程序的签名。

## 如何核对下载

1. 从 [BTCQuant 的 GitHub Releases](https://github.com/Tonnielcccy/btcquant-public/releases) 下载同一版本的安装包和同名 `.sha256` 文件。请保留原文件名。
2. 按 README 的[安装向导校验步骤](https://github.com/Tonnielcccy/btcquant-public#使用安装向导)或[完整包校验步骤](https://github.com/Tonnielcccy/btcquant-public#2-校验并解压)核对 SHA-256。也可以把计算结果与对应版本发布说明中的摘要逐位比较。
3. 如果校验不符、下载来源不明或 Windows 检测到威胁，请停止安装。不要为此导入根证书或关闭安全防护。

SHA-256 用于比对文件内容。同一来源的文件和摘要若同时被替换，校验仍可能通过。当前版本没有可供 Windows 验证的发布者签名，系统可能显示“未知发布者”或 SmartScreen 警告。参见[微软对 SmartScreen 和自签名证书的说明](https://learn.microsoft.com/zh-cn/windows/apps/package-and-deploy/smartscreen-reputation)。

## Current release policy

The Windows installer and desktop executable are unsigned. No certificate installation is required. Download packages and matching SHA-256 files from [GitHub Releases](https://github.com/Tonnielcccy/btcquant-public/releases). A matching digest establishes file integrity relative to the published value. It does not authenticate the publisher. Follow your device's security policies.

## People and approvals

| Role | Member | Responsibility |
| --- | --- | --- |
| Author / committer | [Tonnielcccy](https://github.com/Tonnielcccy) | Maintain the public source, dependencies and build scripts |
| Reviewer | [Tonnielcccy](https://github.com/Tonnielcccy) | Review all outside contributions before merging, including changes to build and signing inputs |
| Release approver | [Tonnielcccy](https://github.com/Tonnielcccy) | Verify the tag, commit, build log, tests and file metadata, then approve each release manually |

One maintainer holds all three roles. Repository access requires MFA under this policy. The maintainer checks the release commit, tests and SHA-256 values before publishing. Releases must disclose the actual signing status. The default Windows workflow uses `request_signing=false` and submits no signing requests.

Report unexpected files or mismatched digests through [GitHub security reporting](https://github.com/Tonnielcccy/btcquant-public/security/advisories/new) when available, or contact the maintainer through their [GitHub profile](https://github.com/Tonnielcccy). Include the version, filename and digest. Never include credentials or trading data.

[隐私与卸载 · Privacy policy](https://github.com/Tonnielcccy/btcquant-public/blob/main/PRIVACY.md) · [发行与验证手册](https://github.com/Tonnielcccy/btcquant-public/blob/main/docs/signing.md) · [第三方许可](https://github.com/Tonnielcccy/btcquant-public/blob/main/THIRD_PARTY.md)
