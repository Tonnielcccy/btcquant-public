# BTCQuant Windows 安装入口（随桌面包分发）
#
# 作用：检查运行条件 → 导入后端镜像 → 生成实例配置 → 可选启动。
# 不覆盖已有实例配置，不删除任何数据，不静默启用系统功能。
#
#   .\install.ps1 -DryRun        只检查环境，不做任何改动
#   .\install.ps1                检查 + 导入镜像 + 生成配置
#   .\install.ps1 -Start         上面全部 + 启动后端
#   .\install.ps1 -Distro Ubuntu2404   指定目标发行版
#
# 需要普通用户权限即可；只有安装 WSL/发行版这类系统级操作才需要管理员，
# 本脚本不代做，只说明要做什么。

param(
    [ValidateSet('deploy')]
    [string]$Stack = 'deploy',
    [string]$Distro = '',
    [string]$User = '',
    [ValidatePattern('^[a-z0-9][a-z0-9_-]*$')][string]$Project,
    [ValidateRange(1,65535)][int]$ApiPort,
    [string]$DataDir,
    [string]$ConfigDir,
    [switch]$KeepConfig,
    [switch]$Start,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$env:WSL_UTF8 = '1'
$root = $PSScriptRoot
if (!(Test-Path -LiteralPath (Join-Path $root 'env\stack.ps1'))) {
    $root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
}
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$recordPath = Join-Path $root 'env\installation.json'
$record = $null
if (Test-Path -LiteralPath $recordPath) {
    $record = Get-Content -LiteralPath $recordPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if (!$Distro) { $Distro = $record.BTCQ_WSL_DISTRO }
    if (!$User) { $User = $record.BTCQ_WSL_USER }
    if (!$ConfigDir) { $ConfigDir = $record.BTCQ_DEPLOY_CONFIG_DIR }
    if (!$DataDir) { $DataDir = $record.BTCQ_DATA_DIR }
    if ($DataDir -ne $record.BTCQ_DATA_DIR) { throw '已安装目录的数据位置不一致，请先核对现有实例' }
    if ($Distro -ne $record.BTCQ_WSL_DISTRO -or $User -cne $record.BTCQ_WSL_USER -or
        $ConfigDir -cne $record.BTCQ_DEPLOY_CONFIG_DIR) { throw '此目录已绑定其他实例，请解包到独立目录' }
}
if (!$DataDir) { $DataDir = Join-Path (Split-Path -Parent $root) 'BTCqdata' }
$DataDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($DataDir)
if ($ConfigDir -and !$ConfigDir.StartsWith('/')) { throw '-ConfigDir 请使用 WSL 内绝对路径' }

function Step($message) { Write-Host "`n>> $message" -ForegroundColor Cyan }
function Ok($message) { Write-Host "   OK  $message" -ForegroundColor Green }
function Bad($message) { Write-Host "   --  $message" -ForegroundColor DarkYellow }
function Fatal($message) { Write-Host "`n错误: $message" -ForegroundColor Red; exit 1 }

$problems = New-Object System.Collections.Generic.List[string]
function Need([bool]$condition, [string]$message) {
    if ($condition) { Ok $message } else { Bad $message; $problems.Add($message) | Out-Null }
}

function Test-BtcqPackage([string]$Directory) {
    $seen = @{}
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        foreach ($line in [IO.File]::ReadLines((Join-Path $Directory 'SHA256SUMS'), [Text.Encoding]::UTF8)) {
            if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { throw 'SHA256SUMS 格式错误' }
            $expected, $name = $Matches[1], $Matches[2]
            if ($name -match '[:\\]|(^|/)(\.{1,2}|)(/|$)' -or $seen.ContainsKey($name)) {
                throw "校验清单有无效或重复的文件名 $name"
            }
            $stream = [IO.File]::OpenRead([IO.Path]::Combine($Directory, $name))
            try { $hash = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
            finally { $stream.Dispose() }
            if ($hash -ne $expected) { throw "发行文件校验失败 $name，请从原始归档重新解包" }
            $seen[$name] = $hash
        }
    } finally { $sha.Dispose() }
    foreach ($file in 'install.ps1','manifest.json','VERSION','images.tar','BTCQuant.exe',
        'deploy/btcq','deploy/bundle.py','deploy/compose.yaml','env/quant.ps1','env/btcq.ps1',
        'env/stack.ps1','env/backup.py','runtime/python312/python.exe','python/btcquant/__init__.py') {
        if (!$seen.ContainsKey($file)) { throw "校验清单缺少 $file" }
    }
    Ok "已核对 $($seen.Count) 个发行文件"
    return $seen['images.tar']
}

if (Test-Path -LiteralPath (Join-Path $root 'manifest.json')) {
    Step '核对发行文件完整性'
    $imagesHash = Test-BtcqPackage $root
} elseif (!$DryRun) {
    Fatal '请解压 Windows 发行包并在包内运行 install.ps1'
}

Step '检查 Windows 与虚拟化基线'
Need ([Environment]::Is64BitOperatingSystem) '64 位 Windows'
Need ([Environment]::OSVersion.Version.Build -ge 19041) "Windows build $([Environment]::OSVersion.Version.Build)（需 19041+）"
$cs = Get-CimInstance Win32_ComputerSystem
Need ($cs.HypervisorPresent -or $cs.Model -match 'Virtual') '硬件虚拟化可用于 WSL2'

Step '检查 WSL2 与发行版'
$wslVersion = & wsl.exe --version 2>&1
Need ($LASTEXITCODE -eq 0) 'wsl.exe 可用（未安装请先安装 WSL2，见包内 deploy\README.md）'
if ($LASTEXITCODE -eq 0) {
    $installed = @(& wsl.exe -l -q 2>$null | ForEach-Object { "$_".Trim() } | Where-Object { $_ })
    if (!$Distro) {
        if ($installed.Count -eq 0) {
            $problems.Add('没有任何 WSL 发行版') | Out-Null
            Bad '没有任何 WSL 发行版：先执行 wsl --install -d Ubuntu-24.04'
        } else {
            $Distro = $installed[0]
        }
    } elseif ($installed -notcontains $Distro) {
        $problems.Add("没有名为 $Distro 的发行版") | Out-Null
        Bad "没有名为 $Distro 的发行版"
    }
    if ($Distro) { Ok "目标发行版 $Distro" }
}

# 发行版与账户必须传给后续所有命令：否则初始化会落到默认的 Ubuntu2404/btcq 上，
# 镜像导进一个发行版、配置却指向另一个，正是新机器首次安装失败的典型形态。
if ($problems.Count) { Fatal 'WSL 环境检查失败' }
if (!$User -and $Distro) {
    # 只做一次不带 shell 的查询：`wsl ... -- id -un 1000`。
    # PS 5.1 下经 bash 的管道/重定向捕获不可靠（WSL_UTF8 时捕获变空、
    # `a | head || b > f` 的重定向只作用于 b），参数形式最稳。
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        # 先看 docker 组成员（有的话优先用它，否则以 root 跑 compose 会 permission denied），
        # 没有就退回 uid 1000 的账户名。
        $groupLine = (& wsl.exe -d $Distro -u root -- getent group docker 2>$null | Out-String).Trim()
        $detected = ''
        if ($groupLine -match '^docker:[^:]*:[^:]*:(.+)$') {
            # 只有一个成员时 -split 会展开成字符串，必须用 @() 保住数组语义
            $members = @($Matches[1] -split ',' | Where-Object { $_ -and $_ -ne 'root' })
            if ($members.Count -gt 0) { $detected = $members[0].Trim() }
        }
        if (!$detected) {
            $detected = (& wsl.exe -d $Distro -u root -- id -un 1000 2>$null | Out-String).Trim()
        }
    } finally { $ErrorActionPreference = $previous }
    if ($detected -and $detected -match '^[A-Za-z_][A-Za-z0-9_.-]*$') { $User = $detected }
}
if (!$User -or $User -eq 'root' -or $User -notmatch '^[A-Za-z_][A-Za-z0-9_.-]*$') {
    Fatal '请用 -User 指定普通 Docker 账户'
}
Ok "目标账户 $User"

Step '检查 WebView2 运行时（桌面程序依赖）'
$webview = @(
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($webview) { Ok "WebView2 $((Get-ItemProperty $webview).pv)" }
else { Bad '未检测到 WebView2 运行时（Win11 通常自带；缺就装 Microsoft Edge WebView2 Runtime）'; $problems.Add('缺少 WebView2') | Out-Null }

Step '检查磁盘空间'
$drive = (Get-Item $root).PSDrive
$freeGb = [math]::Round($drive.Free / 1GB, 1)
Need ($freeGb -ge 10) "系统盘剩余 ${freeGb} GB（镜像 + 数据建议 10 GB 以上）"

if ($problems.Count -gt 0) {
    if ($DryRun) { Write-Host "`n环境检查未通过，共 $($problems.Count) 项。" -ForegroundColor Yellow; exit 1 }
    Fatal "环境检查未通过，共 $($problems.Count) 项（可用 -DryRun 只看检查结果）"
}

Step '检查目标发行版内的 Docker'
$previous = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    & wsl.exe -d $Distro -u $User --exec docker info *> $null
    Need ($LASTEXITCODE -eq 0) "账户 $User 可操作 Docker"
    & wsl.exe -d $Distro -u $User --exec docker compose version *> $null
    Need ($LASTEXITCODE -eq 0) 'Docker Compose 插件可用'
    & wsl.exe -d $Distro -u $User --exec python3 -c 'import sys;sys.exit(sys.version_info < (3,9))' *> $null
    Need ($LASTEXITCODE -eq 0) 'WSL 中 Python 3.9+ 可用'
} finally { $ErrorActionPreference = $previous }
if ($problems.Count) { Fatal "运行条件检查未通过，共 $($problems.Count) 项" }

if ($DryRun) {
    Write-Host "`n环境检查通过（-DryRun 未做任何改动）。" -ForegroundColor Green
    return
}

Step '核对后端镜像和目标实例'
. (Join-Path $root 'env\stack.ps1')
$settings = Get-BtcqStack
$settings.BTCQ_WSL_DISTRO = $Distro
$settings.BTCQ_WSL_USER = $User
$settings.BTCQ_DEPLOY_CONFIG_DIR = [string]$ConfigDir
$settings.BTCQ_DATA_DIR = $DataDir
$imageTar = Join-Path $root 'images.tar'
$manifest = Get-Content -LiteralPath (Join-Path $root 'manifest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
if ($imagesHash -ne $manifest.images_tar_sha256) {
    Fatal 'images.tar 摘要不一致，已停止'
}
$config = Get-BtcqDeployConfig $settings
if (!$config -and ($KeepConfig -or $record)) { Fatal '已绑定的实例配置不可用，拒绝创建替代实例' }
if ($config) {
    if (($Project -and $config.BTCQ_PROJECT -cne $Project) -or
        ($ApiPort -and $config.BTCQ_API_PORT -ne "$ApiPort") -or
        ($record -and $config.BTCQ_INSTANCE_ID -cne $record.BTCQ_INSTANCE_ID) -or
        ($config.BTCQ_SERVER_IMAGE -cne $manifest.server.image)) {
        Fatal '已有配置与选择的项目、端口、实例或镜像版本不一致。请核对配置或指定新的 -ConfigDir'
    }
}
$images = @($manifest.server)
if ($manifest.database.bundle_included) { $images += $manifest.database }
foreach ($image in $images) {
    $id = & wsl.exe -d $Distro -u $User --exec docker image ls --no-trunc --quiet $image.image
    if ($LASTEXITCODE -ne 0 -or ($id -and "$id".Trim() -cne $image.id)) {
        Fatal "同名镜像冲突或无法读取 $($image.image)，未执行导入"
    }
}
& wsl.exe -d $Distro -u $User --exec docker load -i (ConvertTo-BtcqLinuxPath $imageTar)
if ($LASTEXITCODE -ne 0) { Fatal '镜像导入失败' }
foreach ($image in $images) {
    $id = & wsl.exe -d $Distro -u $User --exec docker image inspect --format '{{.Id}}' $image.image
    if ($LASTEXITCODE -ne 0 -or "$id".Trim() -cne $image.id) { Fatal "镜像 ID 不一致 $($image.image)" }
}

Step '生成实例配置'
if (!$config) {
    $init = @('init','--paper-dir',(ConvertTo-BtcqLinuxPath (Join-Path $DataDir 'paper')),'--image',$manifest.server.image)
    if ($Project) { $init += @('--project',$Project) }
    if ($ApiPort) { $init += @('--api-port',"$ApiPort") }
    Invoke-BtcqDeploy $settings $init
    $config = Get-BtcqDeployConfig $settings
    if (!$config) { Fatal '无法读取新配置' }
}
$selection = [ordered]@{
    BTCQ_WSL_DISTRO = $Distro
    BTCQ_WSL_USER = $User
    BTCQ_DEPLOY_CONFIG_DIR = [string]$ConfigDir
    BTCQ_DATA_DIR = $DataDir
    BTCQ_PROJECT = $config.BTCQ_PROJECT
    BTCQ_INSTANCE_ID = $config.BTCQ_INSTANCE_ID
    BTCQ_API_PORT = [string]$config.BTCQ_API_PORT
}
$tmp = "$recordPath.$([guid]::NewGuid()).tmp"
[IO.File]::WriteAllText($tmp, ($selection | ConvertTo-Json), (New-Object System.Text.UTF8Encoding($false)))
if ($record) {
    [IO.File]::Replace($tmp, $recordPath, "$tmp.bak")
    Remove-Item -LiteralPath "$tmp.bak"
}
else { [IO.File]::Move($tmp, $recordPath) }
Ok "已保存实例 $($config.BTCQ_PROJECT)，端口 $($config.BTCQ_API_PORT)，账本 $($config.BTCQ_PAPER_DIR)"
if ($Start) {
    Step '启动后端'
    if (!(Start-BtcqKeeper $settings $config.BTCQ_PROJECT)) { Fatal 'WSL 保活进程未启动' }
    Invoke-BtcqDeploy $settings @('start')
}

Write-Host @'

安装完成。下一步：
  .\env\btcq.ps1 status -Stack deploy     # 看容器与 API 状态
  .\env\quant.ps1 start  -Stack deploy     # 启动后端并打开桌面程序
  .\env\quant.ps1 doctor -Stack deploy     # 逐项核验

数据位置见 .\env\installation.json 与实例配置中的 BTCQ_PAPER_DIR。
卸载默认保留数据；清数据必须显式删除卷。
'@ -ForegroundColor Gray
