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
$scriptFile = Join-Path $OutDir '.release.sh'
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
$bash = @'
set -euo pipefail

cd "$REPO"
SERVER_REF="btcq-server:$VERSION"
PG_REF="postgres:17-alpine"

proxy_args=()
if [ -n "${BUILD_HTTP_PROXY:-}" ]; then
  proxy_args+=(--build-arg "HTTP_PROXY=$BUILD_HTTP_PROXY" --build-arg "HTTPS_PROXY=$BUILD_HTTP_PROXY")
  proxy_args+=(--build-arg "NO_PROXY=localhost,127.0.0.1,::1,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16")
fi

if [ "$SKIP_BUILD" != "true" ]; then
  echo ">> 构建 $SERVER_REF"
  docker build -f infra/Dockerfile.server \
    --network=host \
    "${proxy_args[@]}" \
    --build-arg "BTCQ_VERSION=$VERSION" \
    -t "$SERVER_REF" -t btcq-server:local .
else
  echo ">> 复用已构建的 $SERVER_REF，保留镜像原始身份"
  test "$(docker image inspect "$SERVER_REF" --format '{{index .Config.Labels "org.opencontainers.image.version"}}')" = "$VERSION" || {
    echo '已有镜像版本标签不符，拒绝以新版本发布' >&2; exit 1; }
fi
docker image inspect "$SERVER_REF" >/dev/null

# 版本与接口兼容号都从镜像里的程序本身读：源码文本里也有同样的字面量（含测试），扫文本会读错。
version_output="$(docker run --rm --entrypoint /usr/local/bin/btcq-server "$SERVER_REF" --version 2>/dev/null || true)"
api_version="$(printf '%s' "$version_output" | sed -n 's/.*(api \([0-9][0-9]*\).*/\1/p')"
if [ -z "$api_version" ]; then
  echo "!! 无法从 --version 输出里解析 api 兼容号：$version_output" >&2
  exit 1
fi
MIGRATION_MAX="$(printf '%s' "$version_output" | sed -n 's/.*migrations \([0-9][0-9]*\).*/\1/p')"
MIGRATION_MAX="${MIGRATION_MAX:-0}"

echo ">> 组装后端包 $BACKEND"
mkdir "$BACKEND"
if [ "$SERVER_ONLY" = "true" ]; then
  docker save "$SERVER_REF" -o "$BACKEND/images.tar"
else
  docker save "$SERVER_REF" "$PG_REF" -o "$BACKEND/images.tar"
fi

cp deploy/compose.yaml "$BACKEND/compose.yaml"
cp deploy/{btcq,bundle.py,README.md,verify-acceptance.sh} "$BACKEND/"
cp deploy/config.env.example "$BACKEND/config.env.example"
cp LICENSE THIRD_PARTY.md THIRD_PARTY_RUST.txt assets/fonts/OFL.txt "$BACKEND/"
chmod 0755 "$BACKEND/btcq" "$BACKEND/verify-acceptance.sh"
printf '%s\n' "$VERSION" > "$BACKEND/VERSION"

server_id="$(docker image inspect "$SERVER_REF" --format '{{.Id}}')"
server_digest="$(docker image inspect "$SERVER_REF" --format '{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}')"
pg_id="$(docker image inspect "$PG_REF" --format '{{.Id}}')"
pg_digest="$(docker image inspect "$PG_REF" --format '{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}')"
# 构建器镜像通常按 tag 拉取、没有 RepoDigest，退回镜像 ID 也比留空有用
builder_digest="$(docker image inspect rust:1-slim-bookworm --format '{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}' 2>/dev/null || true)"
if [ -z "$builder_digest" ]; then
  builder_digest="$(docker image inspect rust:1-slim-bookworm --format '{{.Id}}' 2>/dev/null || true)"
fi
docker_version="$(docker version --format '{{.Server.Version}}')"
compose_version="$(docker compose version --short 2>/dev/null || docker compose version | head -1)"
built_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
images_sha="$(sha256sum "$BACKEND/images.tar" | cut -d' ' -f1)"

cat > "$BACKEND/manifest.json" <<JSON
{
  "version": "$VERSION",
  "commit": "$COMMIT",
  "commit_short": "$COMMIT_SHORT",
  "commit_dirty": $COMMIT_DIRTY,
  "server_image_reused": $SKIP_BUILD,
  "built_at": "$built_at",
  "platform": "$PLATFORM",
  "server": {
    "image": "$SERVER_REF",
    "id": "$server_id",
    "digest": "$server_digest",
    "version_output": "$version_output",
    "api_compatibility": $api_version
  },
  "database": {
    "image": "$PG_REF",
    "id": "$pg_id",
    "digest": "$pg_digest",
    "major": 17,
    "bundle_included": $([ "$SERVER_ONLY" = "true" ] && echo false || echo true),
    "migration_max_version": $MIGRATION_MAX
  },
  "builder": {
    "image": "rust:1-slim-bookworm",
    "digest": $(if [ -n "$builder_digest" ]; then printf '"%s"' "$builder_digest"; else printf 'null'; fi),
    "digest_note": "BuildKit 可能只把基础镜像留在构建缓存里，导不出摘要时记为 null；用于核对制品的是 server 与 database 的 id/digest"
  },
  "verified_with": {
    "docker": "$docker_version",
    "compose": "$compose_version"
  },
  "images_tar_sha256": "$images_sha"
}
JSON

( cd "$BACKEND" && sha256sum images.tar compose.yaml btcq bundle.py verify-acceptance.sh README.md config.env.example VERSION manifest.json LICENSE THIRD_PARTY.md THIRD_PARTY_RUST.txt OFL.txt > SHA256SUMS )
rm -f "$BACKEND/images.tar.sha256"

echo ">> 打包归档 $TAR"
( cd "$BACKEND" && tar --blocking-factor=1024 -cf "$TAR" . )
(cd "$OUT" && sha256sum "$(basename "$TAR")") > "$TAR.sha256.tmp"
mv "$TAR.sha256.tmp" "$TAR.sha256"

echo ">> 结果"
echo "   server image id : $server_id"
echo "   postgres id     : $pg_id"
echo "   images.tar      : $images_sha"
echo "   api compat      : $api_version"
echo "   migrations max  : $MIGRATION_MAX"
'@

[IO.File]::WriteAllText($scriptFile, $bash.Replace("`r",""), (New-Object System.Text.UTF8Encoding($false)))
try {
    & wsl.exe -d $Distro -u root --exec env @lines bash (ConvertTo-BtcqLinuxPath $scriptFile)
    if ($LASTEXITCODE -ne 0) { throw "后端打包失败，退出码 $LASTEXITCODE" }
} finally {
    Remove-Item -LiteralPath $scriptFile -Force
}

if ($Windows) {
    $winDir = Join-Path $OutDir 'windows'
    $winTar = Join-Path $OutDir "BTCQuant-windows-$Version.tar"
    $null = New-Item -ItemType Directory -Force -Path $winDir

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

    # 重新构建并重映射诊断路径，避免复制到上次构建的程序。
    & (Join-Path $PSScriptRoot 'build-desktop.ps1') -Root $root
    $cargoDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    if (![IO.Path]::IsPathRooted($cargoDir)) { $cargoDir = Join-Path $root $cargoDir }
    $exe = Join-Path $cargoDir 'release\BTCQuant.exe'
    if (!(Test-Path $exe)) { throw '缺少 target\release\BTCQuant.exe' }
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
}

Write-Host ''
Write-Host "版本 $Version  提交 $short$(if ($dirty) { '（有未提交改动）' })" -ForegroundColor Cyan
Write-Host "后端包 $backendDir" -ForegroundColor Green
Write-Host "归档   $tarPath" -ForegroundColor Green
Write-Host "校验   $tarPath.sha256" -ForegroundColor Green
Write-Host ''
Write-Host '验收：在干净主机导入 images.tar 后比对 manifest.json 里的镜像 ID。' -ForegroundColor Gray
