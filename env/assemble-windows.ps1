# 用同一次构建的桌面程序、后端和内置 Python 组装 Windows 包。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Desktop,
    [switch]$RequireSignature
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$OutDir = (Resolve-Path -LiteralPath $OutDir).ProviderPath
$backendDir = Join-Path $OutDir 'backend'
$exe = (Resolve-Path -LiteralPath $Desktop).ProviderPath
if ($Version -cnotmatch '^[0-9A-Za-z._-]+$') { throw '版本号无效' }
$manifest = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $backendDir 'manifest.json') | ConvertFrom-Json
$head = git -C $root rev-parse HEAD
if ($LASTEXITCODE -or $manifest.version -cne $Version -or $manifest.commit -cne $head -or
    $manifest.images_tar_sha256 -ne (Get-FileHash -LiteralPath (Join-Path $backendDir 'images.tar')).Hash) {
    throw '后端构建来源、版本或镜像摘要不符'
}
if ($RequireSignature -and ($manifest.commit_dirty -ne $false -or $manifest.server_image_reused -ne $false -or
    !$manifest.database.bundle_included -or $manifest.server.version_output -cnotlike "btcq-server $Version *")) {
    throw '签名构建需要与版本一致、来源干净并包含数据库的完整后端'
}
& (Join-Path $PSScriptRoot 'verify-windows-artifact.ps1') -Path $exe -Version $Version -RequireSignature:$RequireSignature
$winDir = Join-Path $OutDir 'windows'
$winTar = Join-Path $OutDir "BTCQuant-windows-$Version.tar"
$null = New-Item -ItemType Directory -Path $winDir

Copy-Item -LiteralPath (Join-Path $root 'PRIVACY.md') -Destination $winDir
Copy-Item -LiteralPath (Join-Path $root 'CODE_SIGNING.md') -Destination $winDir

# 显式清单：只拷这里列出的东西。工作区里有真实配置（infra/.env）、日志、
# 缓存和大堆测试数据，递归复制整个目录会把它们一起发出去。
# 只从后端包取镜像与清单：btcq/compose.yaml 在 deploy/ 下，根目录不留副本，
# 免得安装器与脚本各自认一个入口。
foreach ($file in 'images.tar', 'manifest.json', 'LICENSE', 'THIRD_PARTY.md', 'THIRD_PARTY_RUST.txt', 'OFL.txt') {
    $source = Join-Path $backendDir $file
    if (!(Test-Path $source)) { throw "后端包缺少 $file" }
    Copy-Item $source $winDir -Force
}

$null = New-Item -ItemType Directory -Force -Path (Join-Path $winDir 'deploy')
foreach ($file in 'btcq', 'bundle.py', 'compose.yaml', 'compose.dev.yaml', 'config.env.example', 'README.md', 'verify-acceptance.sh') {
    $source = Join-Path $root "deploy\$file"
    if (!(Test-Path $source)) { throw "缺少 deploy\$file，无法组装 Windows 包" }
    Copy-Item $source (Join-Path $winDir 'deploy') -Force
}
$null = New-Item -ItemType Directory -Force -Path (Join-Path $winDir 'deploy\windows')
Copy-Item (Join-Path $root 'deploy\windows\install.ps1') (Join-Path $winDir 'deploy\windows\install.ps1') -Force
Copy-Item (Join-Path $root 'deploy\windows\install.ps1') (Join-Path $winDir 'install.ps1') -Force

# 运行脚本：只带必需的那几个，不带备份工具之外的杂物
$null = New-Item -ItemType Directory -Force -Path (Join-Path $winDir 'env')
foreach ($name in 'btcq.ps1', 'quant.ps1', 'stack.ps1', 'backup.py') {
    $source = Join-Path $root "env\$name"
    if (!(Test-Path $source)) { throw "缺少 env\$name，无法组装 Windows 包" }
    Copy-Item $source (Join-Path $winDir 'env') -Force
}

$exeTime = (Get-Item $exe).LastWriteTime
Copy-Item $exe (Join-Path $winDir 'BTCQuant.exe') -Force
Write-Host "   桌面包 $(Split-Path $exe -Leaf)  $([math]::Round((Get-Item $exe).Length/1MB,1))MB  $($exeTime.ToString('yyyy-MM-dd HH:mm'))"

[IO.File]::WriteAllText((Join-Path $winDir 'VERSION'), "$Version`n", (New-Object System.Text.UTF8Encoding($false)))
& (Join-Path $root 'runtime\python312\python.exe') -I -B (Join-Path $PSScriptRoot 'release_windows.py') $winDir $winTar
if ($LASTEXITCODE -ne 0) { throw 'Windows 发行范围检查或归档失败' }
$winSha = (Get-FileHash $winTar -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$winTar.sha256", "$winSha  $(Split-Path $winTar -Leaf)`n", (New-Object System.Text.UTF8Encoding($false)))
Write-Host ">> Windows 包：$winTar" -ForegroundColor Green
Write-Host "   归档 $([math]::Round((Get-Item $winTar).Length/1MB,1))MB  sha256 $winSha" -ForegroundColor Gray
& (Join-Path $PSScriptRoot 'build-setup.ps1') -Archive $winTar
