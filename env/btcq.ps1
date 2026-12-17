# BTCQuant 栈控制（WSL2 + Docker）
#
# 用法（普通 PowerShell 即可，不需要管理员）：
#   .\btcq.ps1 up        # 启动并等到 healthy
#   .\btcq.ps1 status    # 看容器 + 保活状态
#   .\btcq.ps1 psql      # 进 psql 交互
#   .\btcq.ps1 logs      # 跟 postgres 日志
#   .\btcq.ps1 shell     # 进 Ubuntu（用户 btcq）
#   .\btcq.ps1 stop      # 停服务（保留数据卷）
#   .\btcq.ps1 down      # 移除容器与网络 + 关闭 WSL 虚拟机
#   .\btcq.ps1 restart   # 重启 postgres
#   .\btcq.ps1 doctor    # 逐项核验运行条件
#
# -Stack local（默认）：仓库里这份开发用 compose（infra/docker-compose.yml，项目 btcquant）。
# -Stack deploy：容器化发行实例，全部动作交给 Linux 入口 deploy/btcq，
#                首次使用先 .\btcq.ps1 init -Stack deploy。

param(
    [Parameter(Position = 0)]
    [ValidateSet('up', 'status', 'psql', 'logs', 'shell', 'stop', 'down', 'restart', 'init', 'doctor', 'db-up')]
    [string]$Action = 'status',
    [ValidateSet('local', 'deploy')]
    [string]$Stack = 'local'
)

$ErrorActionPreference = 'Stop'
$env:WSL_UTF8 = '1'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
. (Join-Path $PSScriptRoot 'stack.ps1')
$Stack = Resolve-BtcqStackMode $PSBoundParameters['Stack']
$settings = Get-BtcqStack
$Distro = $settings.BTCQ_WSL_DISTRO

function Wait-Healthy {
    param([int]$TimeoutSec = 60)
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.Elapsed.TotalSeconds -lt $TimeoutSec) {
        $out = & wsl.exe -d $Distro -u root -- bash -lc `
            "docker inspect --format '{{.State.Health.Status}}' $($settings.BTCQ_PG_CONTAINER) 2>/dev/null || echo none" 2>&1
        if ($LASTEXITCODE -eq 0 -and "$out".Trim() -eq 'healthy') { return $true }
        Start-Sleep -Seconds 2
    }
    return $false
}

# WSL2 的虚拟机在最后一个 wsl.exe 客户端退出约 8 秒后会关机，
# 容器会被一起带走。所以需要一个常驻进程把 VM 按住。
function Get-Keeper { Find-BtcqKeeper 'local:btcquant' $Distro }
function Start-Keeper {
    if (!(Start-BtcqKeeper $settings 'local:btcquant')) { throw 'WSL 保活进程未启动' }
}

# ---------------------------------------------------------------- 容器化实例

function Invoke-DeployOrFail([string[]]$Arguments) {
    Invoke-BtcqDeploy $settings $Arguments -AllowFailure
    if ($global:BtcqDeployExitCode -ne 0) { throw "deploy/btcq $($Arguments -join ' ') 退出码 $($global:BtcqDeployExitCode)" }
}

function Get-DeployConfigOrInit {
    $config = Get-BtcqDeployConfig $settings
    if (!$config) { $config = Initialize-BtcqDeploy $settings }
    if (!$config) { throw '实例配置创建失败，检查 WSL 里 ~/.config/btcquant/stack.env' }
    return $config
}

if ($Stack -eq 'deploy') {
    switch ($Action) {
        'init' {
            $config = Get-DeployConfigOrInit
            Write-Host ">> 实例项目 $($config.BTCQ_PROJECT)，API 端口 $($config.BTCQ_API_PORT)，账本 $($config.BTCQ_PAPER_DIR)" -ForegroundColor Green
            Write-Host '   导入后端镜像后执行： .\env\btcq.ps1 up -Stack deploy' -ForegroundColor Gray
        }
        'db-up' {
            $config = Get-DeployConfigOrInit
            if (!(Start-BtcqKeeper $settings $config.BTCQ_PROJECT)) { throw 'WSL 保活进程未启动' }
            Invoke-DeployOrFail @('db-up')
        }
        'up' {
            $config = Get-DeployConfigOrInit
            Write-Host '>> 启动 WSL 保活进程...' -ForegroundColor Cyan
            if (!(Start-BtcqKeeper $settings $config.BTCQ_PROJECT)) {
                Write-Host '>> 警告：保活进程没起来，WSL 虚拟机可能在空闲后关机并带走容器' -ForegroundColor DarkYellow
            }
            Write-Host '>> 启动容器化后端...' -ForegroundColor Cyan
            Invoke-DeployOrFail @('start')
        }
        'status' {
            $config = Get-BtcqDeployConfig $settings
            if (!$config) { throw '尚未初始化，先执行 .\env\btcq.ps1 init -Stack deploy' }
            $keeper = if (Find-BtcqKeeper $config.BTCQ_PROJECT $Distro) { 'running' } else { 'NOT RUNNING (VM 会随时关机)' }
            Write-Host ">> 保活进程: $keeper"
            Invoke-DeployOrFail @('status')
        }
        'doctor' {
            Invoke-BtcqDeploy $settings @('doctor') -AllowFailure
            if ($global:BtcqDeployExitCode -ne 0) { throw '诊断未通过，按上面提示修正' }
        }
        'psql' { Invoke-DeployOrFail @('psql') }
        'logs' { Invoke-DeployOrFail @('logs', 'postgres') }
        'stop' {
            Invoke-DeployOrFail @('stop')
            Write-Host '>> 已停后端（数据库与数据卷保留）' -ForegroundColor Green
        }
        'down' {
            $config = Get-BtcqDeployConfig $settings
            Invoke-DeployOrFail @('down')
            if ($config) { Stop-BtcqKeeper $config.BTCQ_PROJECT $Distro }
            Write-Host '>> 容器与网络已移除，数据卷与账本目录保留' -ForegroundColor Green
        }
        'restart' { Invoke-DeployOrFail @('restart') }
        'shell' { & wsl.exe -d $Distro -u $settings.BTCQ_WSL_USER -- bash }
    }
    return
}

# ---------------------------------------------------------------- 本地开发栈（默认）

switch ($Action) {
    'up' {
        Write-Host '>> 启动 WSL 保活进程...' -ForegroundColor Cyan
        Start-Keeper
        Write-Host '>> 启动 compose 栈...' -ForegroundColor Cyan
        Invoke-BtcqCompose $settings @('up','-d')
        if (Wait-Healthy -TimeoutSec 90) {
            Write-Host '>> postgres 已就绪 (healthy)' -ForegroundColor Green
        } else {
            throw 'PostgreSQL 在 90s 内未就绪，请查看 .\btcq.ps1 logs'
        }
        Invoke-BtcqCompose $settings @('ps')
    }
    'init' { throw '本地开发栈不需要 init；容器化实例用 .\env\btcq.ps1 init -Stack deploy' }
    'status' {
        $keeper = if (Get-Keeper) { 'running' } else { 'NOT RUNNING (VM 会随时关机)' }
        Write-Host ">> 保活进程: $keeper"
        & wsl.exe -d $Distro -u root --exec docker ps --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}'
        if ($LASTEXITCODE -ne 0) { throw '无法读取容器状态' }
    }
    'psql' {
        & wsl.exe -d $Distro -u root -- docker exec -it $settings.BTCQ_PG_CONTAINER psql -U $settings.POSTGRES_USER -d $settings.POSTGRES_DB
    }
    'logs' {
        Invoke-BtcqCompose $settings @('logs','-f','postgres')
    }
    'shell' {
        & wsl.exe -d $Distro -u $settings.BTCQ_WSL_USER -- bash
    }
    'stop' {
        Invoke-BtcqCompose $settings @('stop')
    }
    'down' {
        Invoke-BtcqCompose $settings @('down')
        # 同一发行版中可能还有其他服务。只停本项目，不终止整个 WSL。
        Stop-BtcqKeeper 'local:btcquant' $Distro
        Write-Host '>> 已停止当前项目。'
    }
    'restart' {
        Invoke-BtcqCompose $settings @('restart','postgres')
        if (Wait-Healthy) { Write-Host '>> postgres 已就绪' -ForegroundColor Green }
    }
    'doctor' {
        $checks = [ordered]@{}
        $checks['WSL 可用'] = (& wsl.exe --version) -ne $null
        & wsl.exe -d $Distro -u root --exec test -d /var/lib/docker
        $checks['Docker 数据目录'] = $LASTEXITCODE -eq 0
        & wsl.exe -d $Distro -u root --exec docker info
        $checks['Docker 守护进程'] = $LASTEXITCODE -eq 0
        Invoke-BtcqCompose $settings @('config','--quiet')
        $checks['Compose 配置可解析'] = $LASTEXITCODE -eq 0
        foreach ($name in $checks.Keys) {
            if ($checks[$name]) { Write-Host "  OK  $name" -ForegroundColor Green }
            else { Write-Host "  --  $name 未就绪" -ForegroundColor DarkYellow }
        }
        if ($checks.Values -contains $false) { throw '部分运行条件未就绪' }
    }
}
