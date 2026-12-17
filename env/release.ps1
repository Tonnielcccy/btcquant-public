# 发布打包：按一个 Git 提交构建一次后端镜像，产出可分发的后端包。
#
#   .\env\release.ps1                     构建并打包（镜像 + compose + btcq + 清单 + 校验）
#   .\env\release.ps1 -SkipBuild          复用已有镜像，只重新打包
#   .\env\release.ps1 -ServerOnly         不把 postgres 镜像打进 images.tar（首次安装需联网拉取）
#   .\env\release.ps1 -Windows            额外组装 Windows 桌面包及 BTCQuant-Setup.exe 安装向导
#   .\env\release.ps1 -Version 0.2.0      指定版本号（默认 Cargo 版本 + 提交短哈希）
#
# 产物（dist/）：
#   backend/                     后端包内容（导入镜像后可直接用同一份 compose 启动）
#     images.tar                 后端镜像（可选含 postgres）
#     compose.yaml / btcq        编排与 Linux 入口
#     config.env.example         配置模板
#     VERSION / manifest.json    版本与构建清单
#     SHA256SUMS                 包内每个文件的校验值
#   BTCQuant-backend-<ver>.tar   后端包归档（脱离源码目录可用）
#   BTCQuant-windows-<ver>.tar   Windows 桌面包（-Windows）
#
# 清单记录提交、平台、镜像 ID、数据库主版本与已验收的 Docker/Compose 版本，
# 验收时对比两台主机导入后的镜像 ID 即可确认发的是同一个制品。

param(
    [string]$Version = "",
    [string]$OutDir = "",
    [string]$Distro = "",
    [switch]$SkipBuild,
    [switch]$ServerOnly,
    [switch]$Windows,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
$env:WSL_UTF8 = '1'
. (Join-Path $PSScriptRoot 'stack.ps1')
$settings = Get-BtcqStack
$root = Split-Path -Parent $PSScriptRoot
if (!$Distro) { $Distro = $settings.BTCQ_WSL_DISTRO }
if (!$OutDir) { $OutDir = Join-Path $root 'dist' }

# ---- 版本与提交
$commit = (& git -C $root rev-parse HEAD 2>$null)
if ($LASTEXITCODE -ne 0) { throw 'git 不可用或当前目录不是仓库，发布必须能确定提交' }
$short = (& git -C $root rev-parse --short HEAD).Trim()
$dirty = @(& git -C $root status --porcelain).Count -gt 0
if ($dirty) { Write-Host '>> 警告：工作区有未提交改动，产物与提交不完全对应' -ForegroundColor DarkYellow }
if (!$Version) {
    $cargoVersion = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' |
        Select-Object -First 1).Matches[0].Groups[1].Value
    if (!$cargoVersion) { $cargoVersion = '0.1.0' }
    $Version = "$cargoVersion-$short"
}
if ($Version -notmatch '^[0-9A-Za-z._-]+$') { throw "版本号只能含字母、数字、点、下划线和连字符：$Version" }

# Windows PowerShell 5.1 在中文代码页下把无 BOM 的 UTF-8 当本地编码读，
# 中文字符串会截断语法，脚本直接解析失败。发布前把这条钉死。
$ps1Files = @(Get-ChildItem (Join-Path $root 'env') -Filter *.ps1) +
    @(Get-Item (Join-Path $root 'deploy\windows\install.ps1'))
foreach ($file in $ps1Files) {
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    $hasBom = $bytes.Length -ge 3 -and $bytes[0] -eq 239 -and $bytes[1] -eq 187 -and $bytes[2] -eq 191
    if (!$hasBom) { throw "$($file.Name) 缺少 UTF-8 BOM：Windows PowerShell 5.1 会解析失败" }
}

$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
if ($Force) { $OutDir = Join-Path $OutDir ("build-" + [guid]::NewGuid().ToString('N')) }
$backendDir = Join-Path $OutDir 'backend'
$tarPath = Join-Path $OutDir "BTCQuant-backend-$Version.tar"
foreach ($path in @($backendDir,$tarPath,"$tarPath.sha256",(Join-Path $OutDir 'windows'),
    (Join-Path $OutDir "BTCQuant-windows-$Version.tar"), (Join-Path $OutDir "BTCQuant-windows-$Version.tar.sha256"),
    (Join-Path $OutDir 'BTCQuant-Setup.exe'), (Join-Path $OutDir 'BTCQuant-Setup.exe.sha256'))) {
    if (Test-Path -LiteralPath $path) { throw "已存在 $path，请指定新 -OutDir 或用 -Force 另建子目录" }
}
$null = New-Item -ItemType Directory -Force -Path $OutDir

# ---- 交给 Linux 侧执行构建与打包（镜像、tar、校验和都在同一个文件系统上完成）
$linuxRoot = ConvertTo-BtcqLinuxPath $root
$linuxOut = ConvertTo-BtcqLinuxPath $OutDir
$linuxBackend = ConvertTo-BtcqLinuxPath $backendDir
$linuxTar = ConvertTo-BtcqLinuxPath $tarPath

$lines = @(
    "REPO=$linuxRoot"
    "OUT=$linuxOut"
    "BACKEND=$linuxBackend"
    "TAR=$linuxTar"
    "VERSION=$Version"
    "COMMIT=$($commit.Trim())"
    "COMMIT_SHORT=$short"
    "COMMIT_DIRTY=$($dirty.ToString().ToLowerInvariant())"
    "PLATFORM=linux/amd64"
    "SKIP_BUILD=$($SkipBuild.ToString().ToLowerInvariant())"
    "SERVER_ONLY=$($ServerOnly.ToString().ToLowerInvariant())"
    "BUILD_HTTP_PROXY=$($env:HTTPS_PROXY)"
)
& wsl.exe -d $Distro -u root --exec env @lines bash (ConvertTo-BtcqLinuxPath (Join-Path $PSScriptRoot 'release-backend.sh'))
if ($LASTEXITCODE -ne 0) { throw "后端打包失败，退出码 $LASTEXITCODE" }

if ($Windows) {
    # 重新构建并重映射诊断路径，避免复制到上次构建的程序。
    & (Join-Path $PSScriptRoot 'build-desktop.ps1') -Root $root -Version $Version
    $cargoDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    if (![IO.Path]::IsPathRooted($cargoDir)) { $cargoDir = Join-Path $root $cargoDir }
    $exe = Join-Path $cargoDir 'release\BTCQuant.exe'
    if (!(Test-Path $exe)) { throw '缺少 target\release\BTCQuant.exe' }
    & (Join-Path $PSScriptRoot 'assemble-windows.ps1') -OutDir $OutDir -Version $Version -Desktop $exe
}

Write-Host ''
Write-Host "版本 $Version  提交 $short$(if ($dirty) { '（有未提交改动）' })" -ForegroundColor Cyan
Write-Host "后端包 $backendDir" -ForegroundColor Green
Write-Host "归档   $tarPath" -ForegroundColor Green
Write-Host "校验   $tarPath.sha256" -ForegroundColor Green
Write-Host ''
Write-Host '验收：在干净主机导入 images.tar 后比对 manifest.json 里的镜像 ID。' -ForegroundColor Gray
