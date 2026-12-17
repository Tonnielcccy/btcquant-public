# 启动、采集、回测和备份共用同一个配置入口。仅解析白名单键，不执行 .env。
function Get-BtcqStack([int]$DefaultBackfillDays = 1) {
    $workspace = Split-Path -Parent $PSScriptRoot
    $settings = @{
        BTCQ_WSL_DISTRO = 'Ubuntu2404'
        BTCQ_WSL_USER = 'btcq'
        BTCQ_WSL_TARGET = ''
        BTCQ_DEPLOY_CONFIG_DIR = ''
        BTCQ_WSL_PYTHON = ''
        BTCQ_DATA_DIR = (Join-Path (Split-Path -Parent $workspace) 'BTCqdata')
        BTCQ_PG_CONTAINER = 'btcq-postgres'
        POSTGRES_DB = 'btcquant'
        POSTGRES_USER = 'btcquant'
        POSTGRES_PASSWORD = ''
        POSTGRES_PORT = '5432'
        OKX_CLOCK_REST_BASE = 'https://openapi.okx.com'
        WS_PROXY = ''
        INSTRUMENTS = 'BTC-USDT,BTC-USDT-SWAP'
        BACKFILL_DAYS = [string]$DefaultBackfillDays
        FUNDING_DAYS = '90'
    }
    $configPath = Join-Path $workspace 'infra\.env'
    if (Test-Path -LiteralPath $configPath) {
        foreach ($line in Get-Content -LiteralPath $configPath -Encoding UTF8) {
            if ($line -match '^\s*([A-Z_]+)\s*=\s*(.*?)\s*$' -and $settings.ContainsKey($Matches[1])) {
                $settings[$Matches[1]] = $Matches[2].Trim([char[]]@([char]34, [char]39))
            }
        }
    }
    foreach ($key in @($settings.Keys)) {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($null -ne $value) { $settings[$key] = $value }
    }
    # 已安装的桌面包和直接启动的 exe 必须使用相同的实例，避免误备份另一个目录。
    $installed = Join-Path $workspace 'env\installation.json'
    if (Test-Path -LiteralPath $installed) {
        $record = Get-Content -LiteralPath $installed -Raw -Encoding UTF8 | ConvertFrom-Json
        foreach ($key in 'BTCQ_PROJECT','BTCQ_INSTANCE_ID','BTCQ_API_PORT','BTCQ_WSL_DISTRO','BTCQ_WSL_USER','BTCQ_DATA_DIR') {
            if (!$record.$key) { throw "安装记录缺少 $key，请核对 env\installation.json" }
        }
        $settings.BTCQ_EXPECTED_PROJECT = $record.BTCQ_PROJECT
        $settings.BTCQ_EXPECTED_INSTANCE = $record.BTCQ_INSTANCE_ID
        $settings.BTCQ_EXPECTED_PORT = $record.BTCQ_API_PORT
        foreach ($key in 'BTCQ_WSL_DISTRO','BTCQ_WSL_USER','BTCQ_DATA_DIR','BTCQ_DEPLOY_CONFIG_DIR') {
            $settings[$key] = [string]$record.$key
        }
    }
    foreach ($key in 'BTCQ_WSL_DISTRO','BTCQ_WSL_USER','BTCQ_PG_CONTAINER') {
        if ($settings[$key] -notmatch '^[a-zA-Z0-9_][a-zA-Z0-9_.-]*$') { throw "$key 配置无效" }
    }
    if ($settings.POSTGRES_PORT -notmatch '^\d{1,5}$' -or [int]$settings.POSTGRES_PORT -lt 1 -or [int]$settings.POSTGRES_PORT -gt 65535) {
        throw 'POSTGRES_PORT 配置无效'
    }
    $linuxBase = if ($settings.BTCQ_WSL_USER -eq 'root') { '/root' } else { '/home/' + $settings.BTCQ_WSL_USER }
    if (!$settings.BTCQ_WSL_TARGET) { $settings.BTCQ_WSL_TARGET = "$linuxBase/target" }
    if (!$settings.BTCQ_WSL_PYTHON) { $settings.BTCQ_WSL_PYTHON = "$linuxBase/venvs/btcq/bin/python" }
    if (![IO.Path]::IsPathRooted($settings.BTCQ_DATA_DIR)) {
        $settings.BTCQ_DATA_DIR = Join-Path $workspace $settings.BTCQ_DATA_DIR
    }
    $settings.BTCQ_DATA_DIR = [IO.Path]::GetFullPath($settings.BTCQ_DATA_DIR)
    return $settings
}

function ConvertTo-BtcqLinuxPath([string]$Path) {
    $absolute = [IO.Path]::GetFullPath($Path)
    if ($absolute -notmatch '^([a-zA-Z]):\\(.*)$') { throw "WSL 需要本机盘符路径 $absolute" }
    return '/mnt/' + $Matches[1].ToLowerInvariant() + '/' + $Matches[2].Replace('\','/')
}

function Get-BtcqServiceEnvironment($Stack) {
    if (!$Stack.POSTGRES_PASSWORD) { throw 'infra\.env 缺少 POSTGRES_PASSWORD' }
    $clock = [Uri]$Stack.OKX_CLOCK_REST_BASE
    if ($clock.Scheme -ne 'https' -or $clock.DnsSafeHost -notin @('openapi.okx.com','www.okx.com','us.okx.com','eea.okx.com') -or $clock.AbsolutePath -ne '/' -or $clock.Query -or $clock.Fragment -or $clock.UserInfo -or $clock.Port -ne 443) {
        throw 'OKX_CLOCK_REST_BASE 须为受支持的 OKX HTTPS 根地址'
    }
    $userPart = [Uri]::EscapeDataString($Stack.POSTGRES_USER)
    $passPart = [Uri]::EscapeDataString($Stack.POSTGRES_PASSWORD)
    $dbPart = [Uri]::EscapeDataString($Stack.POSTGRES_DB)
    return @{
        DATABASE_URL = ('postgres://{0}:{1}@127.0.0.1:{2}/{3}?sslmode=disable' -f $userPart,$passPart,$Stack.POSTGRES_PORT,$dbPart)
        BTCQ_DATA_DIR = (ConvertTo-BtcqLinuxPath $Stack.BTCQ_DATA_DIR)
        CARGO_TARGET_DIR = $Stack.BTCQ_WSL_TARGET
        WS_PROXY = $Stack.WS_PROXY
        OKX_CLOCK_REST_BASE = 'https://' + $clock.DnsSafeHost
        INSTRUMENTS = $Stack.INSTRUMENTS
        BACKFILL_DAYS = $Stack.BACKFILL_DAYS
        FUNDING_DAYS = $Stack.FUNDING_DAYS
        API_BIND = '127.0.0.1:8788'
        RUST_LOG = 'btcq_server=info,server_core=info,sqlx=warn'
    }
}

function Invoke-BtcqLinux($Stack, [hashtable]$Variables, [string[]]$Arguments, [switch]$Background, [switch]$AsRoot) {
    # 通过环境传递连接串，退出时恢复调用者环境。路径和 CLI 参数保留大小写。
    $saved = @{ WSLENV = $env:WSLENV }
    $workspace = Split-Path -Parent $PSScriptRoot
    try {
        $inherited = @($env:WSLENV -split ':' | Where-Object { $_ -and !$Variables.ContainsKey(($_ -split '/')[0]) })
        foreach ($name in $Variables.Keys) {
            $saved[$name] = [Environment]::GetEnvironmentVariable($name)
            [Environment]::SetEnvironmentVariable($name, $Variables[$name])
        }
        $env:WSLENV = (@($Variables.Keys) + $inherited) -join ':'
        $linuxUser = if ($AsRoot) { 'root' } else { $Stack.BTCQ_WSL_USER }
        $prefix = @('-d', $Stack.BTCQ_WSL_DISTRO, '-u', $linuxUser, '--exec')
        if ($Background) {
            # 后台入口固定为相对脚本路径，不把密码或用户路径拼入命令行。
            return Start-Process wsl.exe -WorkingDirectory $workspace -ArgumentList ($prefix + @('bash','env/start-service.sh')) -WindowStyle Hidden -PassThru
        }
        Push-Location -LiteralPath $workspace
        try {
            & wsl.exe @prefix @Arguments
            if ($LASTEXITCODE -ne 0) { throw "WSL 任务失败，退出码 $LASTEXITCODE" }
        } finally { Pop-Location }
    } finally {
        foreach ($name in $saved.Keys) {
            # PowerShell 调用 .NET 字符串参数时会把 $null 转成空串。仅删除原先不存在的变量。
            $original = $saved[$name]
            if ($null -eq $original) { $original = [NullString]::Value }
            [Environment]::SetEnvironmentVariable($name, $original)
        }
    }
}


function Invoke-BtcqCompose($Stack, [string[]]$Arguments) {
    # PowerShell 覆盖值和 .env 来自同一份解析结果，密码只进入子进程环境。
    $variables = @{}
    foreach ($key in 'POSTGRES_DB','POSTGRES_USER','POSTGRES_PASSWORD','POSTGRES_PORT','BTCQ_PG_CONTAINER') {
        $variables[$key] = $Stack[$key]
    }
    $command = @('docker','compose','--project-directory','infra','-f','infra/docker-compose.yml') + $Arguments
    $ErrorActionPreference = 'Continue'
    Invoke-BtcqLinux -Stack $Stack -Variables $variables -Arguments $command -AsRoot
}

# ---------------------------------------------------------------- 容器化实例（-Stack deploy）
#
# 统一入口是 deploy/btcq（Linux 侧）。Windows 只负责发行版选择、路径转换和本项目保活，
# 这样两种宿主跑的是同一份编排与同一套检查。

function Get-BtcqRepoRoot {
    return (Split-Path -Parent $PSScriptRoot)
}

function Resolve-BtcqStackMode([string]$Requested) {
    $root = Get-BtcqRepoRoot
    $installed = Test-Path -LiteralPath (Join-Path $PSScriptRoot 'installation.json')
    if ((Test-Path -LiteralPath (Join-Path $root 'manifest.json')) -and
        (Test-Path -LiteralPath (Join-Path $root 'install.ps1'))) {
        if (!$installed) { throw '缺少实例记录，请先运行安装目录下的 install.ps1' }
        if ($Requested -eq 'local') { throw '发行包仅支持 deploy，操作旧栈请在源码目录执行' }
    }
    if ($Requested) { return $Requested }
    if ($installed) { return 'deploy' }
    return 'local'
}

function Get-BtcqDeployEntry([string]$RepoRoot) {
    return (ConvertTo-BtcqLinuxPath $RepoRoot) + '/deploy/btcq'
}

function ConvertFrom-BtcqLinuxPath([string]$Path, [string]$Distro) {
    if ($Path -match '^/mnt/([A-Za-z])/(.*)$') {
        return "$($Matches[1]):\" + $Matches[2].Replace('/', '\')
    }
    if ($Path.StartsWith('/')) { return "\\wsl.localhost\$Distro" + $Path.Replace('/', '\') }
    return $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Get-BtcqDeployPrefix($Stack) {
    # 允许把实例配置指到别处（验收/并行实例用）；默认仍是 WSL 用户的 ~/.config/btcquant。
    # 已经是 Linux 路径就原样传，Windows 路径才转换。
    $configDir = $Stack.BTCQ_DEPLOY_CONFIG_DIR
    if (!$configDir) { return @() }
    if ($configDir -match '^/') { $linux = $configDir }
    else { $linux = ConvertTo-BtcqLinuxPath $configDir }
    return @('env', "BTCQ_CONFIG_DIR=$linux")
}

function Get-BtcqDeployConfig($Stack) {
    # 读取实例配置里的安全字段（不含密码）。未 init 时返回 $null。
    $entry = Get-BtcqDeployEntry (Get-BtcqRepoRoot)
    $prefix = Get-BtcqDeployPrefix $Stack
    $ErrorActionPreference = 'Continue'
    $output = & wsl.exe -d $Stack.BTCQ_WSL_DISTRO -u $Stack.BTCQ_WSL_USER --exec @prefix bash $entry config --kv 2>&1
    if ($LASTEXITCODE -ne 0) { return $null }
    $settings = @{}
    foreach ($line in @($output)) {
        if ("$line" -match '^([A-Z_]+)=(.*)$') { $settings[$Matches[1]] = $Matches[2] }
    }
    if (!$settings.ContainsKey('BTCQ_PROJECT')) { return $null }
    if ($Stack.BTCQ_EXPECTED_INSTANCE -and ($Stack.BTCQ_EXPECTED_PROJECT -cne $settings.BTCQ_PROJECT -or
        $Stack.BTCQ_EXPECTED_INSTANCE -cne $settings.BTCQ_INSTANCE_ID -or
        $Stack.BTCQ_EXPECTED_PORT -ne $settings.BTCQ_API_PORT)) {
        throw '安装记录与 WSL 项目、实例或端口不一致，已停止操作'
    }
    return $settings
}

function Invoke-BtcqDeploy($Stack, [string[]]$Arguments, [switch]$AllowFailure) {
    if ($Stack.BTCQ_EXPECTED_INSTANCE -and !(Get-BtcqDeployConfig $Stack)) {
        throw '已安装的实例配置不可用，拒绝操作其他实例'
    }
    $repo = Get-BtcqRepoRoot
    $entry = Get-BtcqDeployEntry $repo
    $prefix = Get-BtcqDeployPrefix $Stack
    Push-Location -LiteralPath $repo
    try {
        & wsl.exe -d $Stack.BTCQ_WSL_DISTRO -u $Stack.BTCQ_WSL_USER --exec @prefix bash $entry @Arguments
        $global:BtcqDeployExitCode = $LASTEXITCODE
        if ($LASTEXITCODE -ne 0 -and !$AllowFailure) {
            throw "deploy/btcq $($Arguments -join ' ') 失败，退出码 $LASTEXITCODE"
        }
    } finally { Pop-Location }
}

function Initialize-BtcqDeploy($Stack) {
    # 首次使用：按现有账本目录生成实例配置（随机数据库密码，权限 600）。
    $paperDir = ConvertTo-BtcqLinuxPath (Join-Path $Stack.BTCQ_DATA_DIR 'paper')
    $existing = Get-BtcqDeployConfig $Stack
    if ($existing) {
        Write-Host ">> 实例配置已存在：项目 $($existing.BTCQ_PROJECT)，API 端口 $($existing.BTCQ_API_PORT)" -ForegroundColor Gray
        Write-Host "   要重建请先备份并删除 WSL 内 ~/.config/btcquant/stack.env。" -ForegroundColor Gray
        return $existing
    }
    $init = @('init','--paper-dir',$paperDir)
    if ($env:BTCQ_PROJECT) { $init += @('--project',$env:BTCQ_PROJECT) }
    if ($env:BTCQ_API_PORT) { $init += @('--api-port',$env:BTCQ_API_PORT) }
    Invoke-BtcqDeploy $Stack $init | Out-Null
    return (Get-BtcqDeployConfig $Stack)
}

function Find-BtcqKeeperProcesses([string]$Project, [string]$Distro) {
    # 只认带本项目标记的进程：不关别人的 WSL 客户端，也不被别人的进程误导。
    # 标记走环境变量而不是命令行注释，避免经过 Start-Process 拼参数时被拆开。
    # 必须按完整记号匹配：子串匹配会让 btcquant-prod 命中 btcquant-prod2。
    $pattern = 'BTCQ_KEEPER=' + [regex]::Escape($Project) + '(?=\s|$)'
    @(Get-CimInstance Win32_Process -Filter "Name='wsl.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine -match $pattern -and
            $_.CommandLine -match ('(?:^|\s)-d\s+"?' + [regex]::Escape($Distro) + '"?(?:\s|$)') })
}

function Find-BtcqKeeper([string]$Project, [string]$Distro) {
    # 一次保活会产生父子两个 wsl.exe（客户端会再拉一层），必须按"会话"计数，
    # 否则会把一条会话看成两条，去重时反而把唯一的那条杀掉。
    $all = Find-BtcqKeeperProcesses $Project $Distro
    if ($all.Count -eq 0) { return @() }
    $ids = @($all | ForEach-Object { $_.ProcessId })
    @($all | Where-Object { $ids -notcontains $_.ParentProcessId })
}

function Start-BtcqKeeper($Stack, [string]$Project) {
    # WSL2 虚拟机在最后一个 wsl.exe 客户端退出约 8 秒后关机，容器会被一起带走。
    $roots = @(Find-BtcqKeeper $Project $Stack.BTCQ_WSL_DISTRO)
    if ($roots.Count -gt 0) {
        # 只保留一个：重复启动会攒下多个 sleep infinity，白占进程且更难排查
        if ($roots.Count -gt 1) {
            $dropped = @(($roots | Select-Object -Skip 1) | ForEach-Object { $_.ProcessId })
            Find-BtcqKeeperProcesses $Project $Stack.BTCQ_WSL_DISTRO |
                Where-Object { $dropped -contains $_.ProcessId -or $dropped -contains $_.ParentProcessId } |
                ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
        }
        return $true
    }
    Start-Process -FilePath 'wsl.exe' `
        -ArgumentList @('-d', $Stack.BTCQ_WSL_DISTRO, '-u', 'root', '--exec', 'env', "BTCQ_KEEPER=$Project", 'sleep', 'infinity') `
        -WindowStyle Hidden | Out-Null
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 250
        if (Find-BtcqKeeper $Project $Stack.BTCQ_WSL_DISTRO) { return $true }
    }
    return $false
}

function Stop-BtcqKeeper([string]$Project, [string]$Distro) {
    # 整条会话一起停：父子两个进程都要收掉，否则客户端退出后 VM 可能被另一条留住
    Find-BtcqKeeperProcesses $Project $Distro | ForEach-Object {
        Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
    }
}
