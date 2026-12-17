# Code signing policy

BTCQuant is an independently maintained Windows application. This policy covers [the public source repository](https://github.com/Tonnielcccy/btcquant-public) and [GitHub Releases](https://github.com/Tonnielcccy/btcquant-public/releases).

**Status** — The project is preparing to use the SignPath Foundation program. No approval or certificate is claimed. RC4 is unsigned. The attribution below applies only to future releases explicitly marked as signed and verifiable in Windows.

> Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## People and approvals

| Role | Member | Responsibility |
| --- | --- | --- |
| Author / committer | [Tonnielcccy](https://github.com/Tonnielcccy) | Maintain the public source, dependencies and build scripts |
| Reviewer | [Tonnielcccy](https://github.com/Tonnielcccy) | Review all outside contributions before merging, including changes to build and signing inputs |
| Signing approver | [Tonnielcccy](https://github.com/Tonnielcccy) | Verify the tag, commit, build log, tests and file metadata, then approve each signing request manually |

One maintainer holds all three roles. Every person with repository or signing access must use MFA. Production signing must remain disabled until GitHub and SignPath MFA, authorization, origin verification and manual approvals have been configured. Signing credentials must never be committed. An automated submitter cannot approve its own requests.

## Build and verification

- Only [GitHub-hosted builds of this repository](https://github.com/Tonnielcccy/btcquant-public/actions/workflows/windows-distribution.yml) may submit the project's own `BTCQuant.exe` and `BTCQuant-Setup.exe`. Both must identify the product as `BTCQuant` with the same release version. A signed desktop must be verified before it is bundled. A signed installer must be verified before publishing its checksum.
- Do not submit third-party executables, the Python runtime, Docker images, user strategies, locally supplied binaries or pull-request artifacts. See the [third-party notices](https://github.com/Tonnielcccy/btcquant-public/blob/main/THIRD_PARTY.md).
- Only an explicit signing request for a matching release tag can use the production path. Each request requires review in SignPath. Failure or refusal blocks the signed release. The workflow cannot publish a GitHub Release.
- For a signed release, verify both files in **Properties → Digital Signatures**. Require a valid timestamped Authenticode signature and the expected publisher **SignPath Foundation**. Compare the downloaded file with the release SHA-256 value. A checksum alone does not establish publisher identity.
- Report unexpected binaries or signature discrepancies privately through [GitHub security reporting](https://github.com/Tonnielcccy/btcquant-public/security/advisories/new) when available, or contact the maintainer through their [GitHub profile](https://github.com/Tonnielcccy). Include the version and digest. Never include keys, credentials or trading data. The maintainer will pause affected releases, investigate and cooperate with SignPath on remediation.

## Privacy policy

[Data flows, third-party privacy policies, system changes and uninstallation](https://github.com/Tonnielcccy/btcquant-public/blob/main/PRIVACY.md) are documented separately. Starting the market service automatically contacts OKX. Local data, imported code and optional exchange accounts need different protections.

## 中文说明

RC4 未签名。后续签名版本以发布说明和 Windows 实际签名验证结果为准。项目由 [Tonnielcccy](https://github.com/Tonnielcccy) 独立维护、审核外部贡献并人工审批签名。签名仅限本仓库从源码构建的桌面程序与安装向导。申请流程、配置和验证步骤见[维护手册](https://github.com/Tonnielcccy/btcquant-public/blob/main/docs/signing.md)。
