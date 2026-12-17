# BTCQuant 一键启动
#
#   .\env\quant.ps1 start          启动数据库 + 行情服务 + 桌面程序
#   .\env\quant.ps1 start -Build   先编译桌面程序再启动
#   .\env\quant.ps1 server         只起行情服务（不开窗口）
#   .\env\quant.ps1 app            只开桌面程序（假定服务已在跑）
#   .\env\quant.ps1 status         看各组件状态
#   .\env\quant.ps1 stop           停服务（数据库保留）
#   .\env\quant.ps1 doctor         核验配置、运行文件、数据库和 HTTP 服务
#   备份、校验与恢复用法见 docs/operations-and-research.md
#
# -Stack local（默认）：行情服务作为 WSL 里的普通进程运行（当前日常用法）。
# -Stack deploy：同一套桌面端连容器化后端；服务与数据库由 deploy/btcq 管理。
#                首次使用： .\env\btcq.ps1 init -Stack deploy

param(
    [ValidateSet("start", "stop", "server", "app", "status", "doctor", "backup", "verify", "restore")]
    [string]$Action = "start",
    [ValidateSet("local", "deploy")]
    [string]$Stack = "local",
    [switch]$Build,
    [switch]$Release,
    [string]$Archive,
    [string]$RestoreData,
    [string]$RestoreDb,
    [switch]$ReplaceEmpty,
    [switch]$FilesOnly
)

$ErrorActionPreference = "Stop"
$env:WSL_UTF8 = '1'
$OutputEncoding = New-Object System.Text.UTF8Encoding($false)
[Console]::OutputEncoding = $OutputEncoding
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'stack.ps1')
$Stack = Resolve-BtcqStackMode $PSBoundParameters['Stack']
$settings = Get-BtcqStack
$distro = $settings.BTCQ_WSL_DISTRO
$wslUser = $settings.BTCQ_WSL_USER
$deployMode = $Stack -eq 'deploy'
$apiPort = 8788
$deployConfig = $null
if ($deployMode) {
    $deployConfig = Get-BtcqDeployConfig $settings
    if ($deployConfig) { $apiPort = [int]$deployConfig.BTCQ_API_PORT }
}
$logDir = Join-Path $settings.BTCQ_DATA_DIR 'logs\system'
if ($Action -in 'start','server','app') {
    $null = New-Item -ItemType Directory -Force -Path $logDir
}
if ($Action -in 'backup','verify','restore') {
    if ($deployMode) {
        if (!$deployConfig) { throw '容器配置不可用，请检查实例设置及数据库配置是否一致' }
        $python = Join-Path $root 'runtime\python312\python.exe'
        if (!(Test-Path -LiteralPath $python)) { throw '缺少内置 Python' }
        if ($ReplaceEmpty -and ($Action -ne 'restore' -or $FilesOnly -or $RestoreDb -cne $deployConfig.POSTGRES_DB)) {
            throw '-ReplaceEmpty 仅用于迁移到本实例已初始化的空库'
        }
        if (!$Archive) {
            if ($Action -eq 'restore') { throw '请指定 -Archive 备份文件' }
            $Archive = Join-Path $settings.BTCQ_DATA_DIR 'backups'
        }
        # 旧版独立 dump 由 Linux 入口恢复。Windows ZIP 的数据库和文件一起校验。
        if ($Archive -match '\.dump$') {
            $dump = if ($Archive.StartsWith('/')) { $Archive } else {
                ConvertTo-BtcqLinuxPath (ConvertFrom-BtcqLinuxPath $Archive $distro)
            }
            if ($Action -eq 'verify') {
                Invoke-BtcqDeploy $settings @('backup','--verify','--file',$dump)
            } elseif ($Action -eq 'restore' -and $RestoreDb -and !$FilesOnly) {
                $cmd = @('restore','--database',$RestoreDb,'--file',$dump)
                if ($RestoreData) {
                    $restorePath = if ($RestoreData.StartsWith('/')) { $RestoreData } else {
                        ConvertTo-BtcqLinuxPath (ConvertFrom-BtcqLinuxPath $RestoreData $distro)
                    }
                    $cmd += @('--paper-dir',$restorePath)
                }
                if ($ReplaceEmpty) { $cmd += '--replace-empty' }
                Invoke-BtcqDeploy $settings $cmd
            } else { throw '独立 dump 仅支持 verify 或 restore -RestoreDb，Windows 完整备份请指定 .zip' }
            return
        }
        $Archive = ConvertFrom-BtcqLinuxPath $Archive $distro
        $directory = $Archive -notmatch '\.zip$'
        if ($directory -and $Action -eq 'restore') { throw '恢复请指定具体的 .zip 文件' }
        $options = @($Action,'--archive',$Archive,'--project',$deployConfig.BTCQ_PROJECT,
            '--distro',$distro,'--wsl-user',$wslUser,'--db-user',$deployConfig.POSTGRES_USER)
        if ($directory) { $options += '--directory' }
        if ($Action -ne 'restore') {
            $options += @('--instance',$deployConfig.BTCQ_INSTANCE_ID,'--database',$deployConfig.POSTGRES_DB)
        }
        if ($FilesOnly) { $options += '--files-only' }
        if ($Action -eq 'backup') {
            if (!$FilesOnly) {
                $options += @('--deploy-entry',(Get-BtcqDeployEntry $root))
                $prefix = @(Get-BtcqDeployPrefix $settings)
                if ($prefix.Count) { $options += @('--config-env',$prefix[-1]) }
            }
            $ledger = ConvertFrom-BtcqLinuxPath $deployConfig.BTCQ_PAPER_DIR $distro
            $options += @('--data',$settings.BTCQ_DATA_DIR,'--paper',$ledger)
        } elseif ($Action -eq 'restore') {
            if (!$RestoreData -or (!$FilesOnly -and !$RestoreDb)) { throw '请指定新的 -RestoreData 和 -RestoreDb，或指定 -FilesOnly 和新目录' }
            $options += @('--data',(ConvertFrom-BtcqLinuxPath $RestoreData $distro))
            if (!$FilesOnly) { $options += @('--database',$RestoreDb) }
            if ($ReplaceEmpty) {
                Invoke-BtcqDeploy $settings @('check-empty')
                $options += '--replace-empty'
            }
        }
        & $python -X utf8 -B (Join-Path $PSScriptRoot 'backup.py') @options
        if ($LASTEXITCODE -ne 0) { throw '部署实例备份、校验或恢复失败' }
        return
    }
    if (!$Archive) { throw '请用 -Archive 指定备份 ZIP 的路径' }
    $python = Join-Path $root 'runtime\python312\python.exe'
    if (!(Test-Path -LiteralPath $python)) { $python = 'python.exe' }
    $options = @($Action,'--archive',$Archive)
    if ($Action -ne 'verify') {
        if ($Action -eq 'restore') {
            if (!$RestoreData -or (!$FilesOnly -and !$RestoreDb)) { throw '请指定 -RestoreData 新目录和 -RestoreDb 新库名，或用 -FilesOnly 仅恢复文件' }
            $options += @('--data',$RestoreData)
            if (!$FilesOnly) { $options += @('--database',$RestoreDb) }
        } else {
            $options += @('--data',$settings.BTCQ_DATA_DIR,'--database',$settings.POSTGRES_DB)
        }
        if ($FilesOnly) { $options += '--files-only' }
        $options += @('--container',$settings.BTCQ_PG_CONTAINER,'--distro',$distro,'--db-user',$settings.POSTGRES_USER)
    }
    & $python -X utf8 -B (Join-Path $PSScriptRoot 'backup.py') @options
    if ($LASTEXITCODE -ne 0) { throw '备份、校验或恢复失败，请检查上面的错误' }
    return
}

function Say($m) { Write-Host "  $m" -ForegroundColor Gray }
function Ok($m)  { Write-Host "  OK  $m" -ForegroundColor Green }
function Warn($m) { Write-Host "  --  $m" -ForegroundColor DarkYellow }
function Bad($m) { Write-Host "  --  $m" -ForegroundColor DarkYellow }

# 注意：WSL 用镜像网络时，监听在 WSL 里，Windows 的 Get-NetTCPConnection 看不见。
# 所以只能靠真实 HTTP 探测判断服务是否活着。
function Test-Port([int]$port) {
    try {
        $health = Invoke-RestMethod "http://127.0.0.1:$port/api/health" -TimeoutSec 2
        $health.ok -eq $true -and $health.db -eq $true
    } catch { $false }
}

function Test-Pg {
    if ($deployMode) { return (Test-Port $apiPort) }
    # Windows PowerShell 5.1 会把原生命令 stderr 包装成错误；这里用退出码判断。
    $ErrorActionPreference = 'Continue'
    $r = & wsl -d $distro -u root -- docker exec $settings.BTCQ_PG_CONTAINER psql -X -qAt -w -U $settings.POSTGRES_USER -d $settings.POSTGRES_DB -c 'SELECT 1' 2>&1
    $LASTEXITCODE -eq 0
}

function Start-Pg {
    if ($deployMode) { return }
    # 即使数据库暂时活着，也要保留 WSL 客户端，避免检查后虚拟机退出。
    if (!(Start-BtcqKeeper $settings 'local:btcquant')) { throw 'WSL 保活进程未启动' }
    if (Test-Pg) { Ok "PostgreSQL 已在运行"; return }
    Say "启动 PostgreSQL…"
    & (Join-Path $PSScriptRoot "btcq.ps1") up -Stack local | Out-Null
    for ($i = 0; $i -lt 30; $i++) {
        Start-Sleep -Milliseconds 800
        if (Test-Pg) { Ok "PostgreSQL 就绪"; return }
    }
    throw "PostgreSQL 启动失败"
}

function Start-Server {
    if ($deployMode) { return }
    if (Test-Port $apiPort) { Ok "行情服务已在监听 :$apiPort"; return }

    Say "启动行情服务（btcq-server）…"
    $serverProcess = Invoke-BtcqLinux -Stack $settings -Variables (Get-BtcqServiceEnvironment $settings) -Background

    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 750
        if (Test-Port $apiPort) {
            Ok "行情服务就绪 http://127.0.0.1:$apiPort"
            return
        }
        if ($serverProcess.HasExited) { break }
    }
    throw "行情服务启动失败，请查看 $logDir\server.log"
}

function Start-Stack {
    if ($deployMode) {
        # 容器化实例：保活 WSL 虚拟机 + 交给 deploy/btcq 启动并等健康。
        if (!$deployConfig) { $script:deployConfig = Initialize-BtcqDeploy $settings }
        if (!$deployConfig) { throw '实例配置创建失败，检查 WSL 里 ~/.config/btcquant/stack.env' }
        $script:apiPort = [int]$deployConfig.BTCQ_API_PORT
        if (!(Start-BtcqKeeper $settings $deployConfig.BTCQ_PROJECT)) {
            Warn '保活进程没起来，WSL 虚拟机可能在空闲后关机并带走容器'
        }
        Invoke-BtcqDeploy $settings @('start')
        Ok "容器化后端就绪 http://127.0.0.1:$($script:apiPort)"
        return
    }
    # 两个窗口同时打开时只启动一份服务，后一个窗口复用前一个的结果。
    $mutex = New-Object System.Threading.Mutex($false, 'Local\BTCQuant-local-server-8788')
    $locked = $false
    try {
        try { $locked = $mutex.WaitOne(120000) }
        catch [System.Threading.AbandonedMutexException] { $locked = $true }
        if (-not $locked) { throw '等待本地服务启动超时' }
        Start-Pg
        Start-Server
    } finally {
        if ($locked) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
}

function Find-DesktopExe {
    # 发行包里程序在包根（与 env/ 同级）；源码树里在 target\{release,debug}。
    foreach ($candidate in @(
            (Join-Path $root 'BTCQuant.exe'),
            (Join-Path $root 'target\release\BTCQuant.exe'),
            (Join-Path $root 'target\debug\BTCQuant.exe'))) {
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    }
    return $null
}

function Start-App {
    # 窗口尺寸由程序自己最大化决定，脚本不再猜屏幕分辨率。
    $exe = Find-DesktopExe
    if (-not $exe) {
        # 找不到就当失败：以前这里只打印一行提示就正常退出，调用方会以为启动成功
        throw '找不到 BTCQuant.exe（包根或 target\release 都没有）；源码树可用 .\env\quant.ps1 start -Build'
    }
    Say "启动 $exe"
    $originalData = $env:BTCQ_DATA_DIR
    $originalInstance = $env:BTCQ_INSTANCE_ID
    $originalPort = $env:BTCQ_API_PORT
    try {
        $env:BTCQ_DATA_DIR = $settings.BTCQ_DATA_DIR
        # 容器化实例把实例标识传给桌面程序，让它可以拒绝连到同机另一个实例上。
        if ($deployMode -and $deployConfig) {
            $env:BTCQ_INSTANCE_ID = $deployConfig.BTCQ_INSTANCE_ID
            # 端口同理：桌面端不再写死 8788，实例换了端口也要能连对
            $env:BTCQ_API_PORT = $deployConfig.BTCQ_API_PORT
        }
        Start-Process $exe -WorkingDirectory $root | Out-Null
    } finally {
        $env:BTCQ_DATA_DIR = $originalData
        $env:BTCQ_INSTANCE_ID = $originalInstance
        $env:BTCQ_API_PORT = $originalPort
    }
    Ok "桌面程序已启动"
}

function Write-DesktopStatus {
    $exe = Find-DesktopExe
    if ($exe) { Ok "桌面程序    $exe" } else { Bad "桌面程序    未找到" }
    $py = Join-Path $root "runtime\python312\python.exe"
    if (Test-Path $py) {
        $v = & $py -c "import sys; print(sys.version.split()[0])" 2>$null
        Ok "内置 Python $v"
    } else { Bad "内置 Python 未安装" }
}

switch ($Action) {
    "start" {
        Write-Host "`n=== BTCQuant 启动 ===" -ForegroundColor Cyan
        Start-Stack
        if ($Build) {
            Say "编译桌面程序（Windows MSVC）…"
            Push-Location $root
            try {
                cargo build -p desktop --release --locked
                if ($LASTEXITCODE -ne 0) { throw '桌面编译失败' }
            } finally { Pop-Location }
        }
        Start-App
        Write-Host "`n行情工作台应当已打开。停止服务用： .\env\quant.ps1 stop`n" -ForegroundColor Green
    }
    "server" {
        Start-Stack
    }
    "app" { Start-App }
    "stop" {
        if ($deployMode) {
            Say "停容器化后端…"
            Invoke-BtcqDeploy $settings @('stop')
            Ok "已停（数据库保留；数据在数据卷与账本目录）"
            return
        }
        Say "停行情服务…"
        $stopFile = Join-Path $logDir 'server.stop.request'
        # 仅请求使用当前数据目录的服务正常停止，不向其他工作区或独立修复进程发信号。
        $windowsServers = @(Get-Process btcq-server -ErrorAction SilentlyContinue)
        & wsl.exe -d $distro -u $wslUser --exec pgrep -x btcq-server *> $null
        if ($LASTEXITCODE -gt 1) { throw '无法检查 WSL 行情服务进程' }
        if ($windowsServers.Count -eq 0 -and $LASTEXITCODE -eq 1 -and !(Test-Port $apiPort)) {
            Ok "行情服务未运行"
            return
        }
        if (!(Test-Path -LiteralPath $logDir -PathType Container)) { throw "未找到当前数据目录的服务日志目录 $logDir" }
        [System.IO.File]::WriteAllText($stopFile, 'stop')
        $watch = [Diagnostics.Stopwatch]::StartNew()
        while ((Test-Path -LiteralPath $stopFile) -or (Test-Port $apiPort)) {
            if ($watch.Elapsed.TotalSeconds -ge 50) {
                throw "当前目录的服务未确认停止，请核对 BTCQ_DATA_DIR 和 $logDir\server.log，未强制终止进程。"
            }
            Start-Sleep -Milliseconds 250
        }
        Ok "已停，请在 server.log 核对「最终落库已确认」（PostgreSQL 仍在运行）"
    }
    "doctor" {
        $checks = [ordered]@{}
        if ($deployMode) {
            if (!$deployConfig) { $deployConfig = Get-BtcqDeployConfig $settings }
            Say "容器化实例诊断（项目 $($deployConfig.BTCQ_PROJECT)）"
            Invoke-BtcqDeploy $settings @('doctor') -AllowFailure
            $checks['容器化运行条件'] = $global:BtcqDeployExitCode -eq 0
        } else {
            $checks['PostgreSQL'] = Test-Pg
            $checks['本地 HTTP 和数据库连接'] = Test-Port $apiPort
            & wsl.exe -d $distro -u $wslUser --exec test -x "$($settings.BTCQ_WSL_TARGET)/release/btcq-server"
            $checks['WSL 行情服务程序'] = $LASTEXITCODE -eq 0
        }
        $checks['桌面发布版'] = [bool](Find-DesktopExe)
        $checks['内置 Python'] = Test-Path -LiteralPath (Join-Path $root 'runtime\python312\python.exe')
        $checks['数据目录'] = Test-Path -LiteralPath $settings.BTCQ_DATA_DIR -PathType Container
        if ($deployMode) {
            $checks['实例配置'] = [bool]$deployConfig
        } else {
            try { $null = Get-BtcqServiceEnvironment $settings
                  $checks['本地配置'] = $true } catch { $checks['本地配置'] = $false }
        }
        Say "WSL $distro / $wslUser    数据目录 $($settings.BTCQ_DATA_DIR)"
        foreach ($name in $checks.Keys) {
            if ($checks[$name]) { Ok $name } else { Bad "$name 未就绪" }
        }
        if ($checks.Values -contains $false) { throw '部分运行条件未就绪，详见上述检查' }
    }
    "status" {
        Write-Host "`n=== 状态 ===" -ForegroundColor Cyan
        if ($deployMode) {
            if (!$deployConfig) { $deployConfig = Get-BtcqDeployConfig $settings }
            if (!$deployConfig) { throw '尚未初始化：.\env\btcq.ps1 init -Stack deploy' }
            $keeper = if (Find-BtcqKeeper $deployConfig.BTCQ_PROJECT $distro) { 'running' } else { 'NOT RUNNING (VM 会随时关机)' }
            Say "项目 $($deployConfig.BTCQ_PROJECT)    保活进程 $keeper"
            Invoke-BtcqDeploy $settings @('status')
        } else {
            if (Test-Pg) { Ok "PostgreSQL  :$($settings.POSTGRES_PORT)" } else { Bad "PostgreSQL  未运行" }
            if (Test-Port $apiPort) {
                Ok "行情服务    :$apiPort"
                try {
                    $h = Invoke-RestMethod "http://127.0.0.1:$apiPort/api/health" -TimeoutSec 3
                    Say "数据库=$($h.db)  实时客户端=$($h.live_clients)"
                } catch { Bad "健康检查失败" }
            } else { Bad "行情服务    未运行" }
        }
        Write-DesktopStatus
        Write-Host ""
    }
}
