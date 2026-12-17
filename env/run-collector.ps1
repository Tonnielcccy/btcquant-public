<#
.SYNOPSIS
    运行 OKX 行情采集服务（market-svc）。

.DESCRIPTION
    实际二进制在 WSL 里编译和运行：cargo 的依赖缓存、TLS 根证书、代理环境都在 Linux 侧，
    在 Windows 上另建一套工具链没有意义。

.PARAMETER Days
    启动时回补多少天 1m 历史。默认读 BACKFILL_DAYS，未配置时为 2。

.PARAMETER Bbo
    是否订阅 BBO 频道（需要较高 API Key 等级，默认关）。

.PARAMETER Build
    先编译再运行。

.PARAMETER RepairGaps
    扫描并修复全部已采集历史中的缺失和过期未收盘分钟，核验后退出。
    不启动另一份行情服务，可与当前服务同时运行。

.PARAMETER RepairMarks
    补齐永续成交历史区间内的独立标记价格分钟线，断点续传并核验后退出。

.EXAMPLE
    .\env\run-collector.ps1 -Build
    .\env\run-collector.ps1 -Days 7
    .\env\run-collector.ps1 -Build -RepairGaps
    .\env\run-collector.ps1 -Build -RepairMarks
#>
[CmdletBinding()]
param(
    [int]$Days = 2,
    [switch]$Bbo,
    [switch]$Build,
    [switch]$RepairGaps,
    [switch]$RepairMarks,
    [string]$Instruments = 'BTC-USDT,BTC-USDT-SWAP'
)

$ErrorActionPreference = 'Stop'
$env:WSL_UTF8 = '1'

. (Join-Path $PSScriptRoot 'stack.ps1')
$stack = Get-BtcqStack -DefaultBackfillDays 2
$vars = Get-BtcqServiceEnvironment $stack
if ($PSBoundParameters.ContainsKey('Instruments')) { $vars.INSTRUMENTS = $Instruments }
if ($PSBoundParameters.ContainsKey('Days')) { $vars.BACKFILL_DAYS = [string]$Days }
$vars.SUBSCRIBE_BBO = $Bbo.IsPresent.ToString().ToLowerInvariant()
$Instruments = $vars.INSTRUMENTS
$Days = $vars.BACKFILL_DAYS
& wsl.exe -d $stack.BTCQ_WSL_DISTRO -u root -- docker exec $stack.BTCQ_PG_CONTAINER pg_isready -U $stack.POSTGRES_USER -d $stack.POSTGRES_DB
if ($LASTEXITCODE -ne 0) { throw '数据库未就绪，先执行 .\env\btcq.ps1 up' }
if ($Build) {
    Invoke-BtcqLinux $stack @{CARGO_TARGET_DIR=$stack.BTCQ_WSL_TARGET} @('bash','-lc','cargo build --locked --release -p market-svc')
}
$arguments = @("$($stack.BTCQ_WSL_TARGET)/release/btcq-server")
if ($RepairGaps) { $arguments += '--repair-gaps' } elseif ($RepairMarks) { $arguments += '--repair-marks' }

if ($RepairMarks) {
    Write-Host ">> 补齐并核验历史标记价格：品种=$Instruments" -ForegroundColor Green
} elseif ($RepairGaps) {
    Write-Host ">> 定向修复历史缺口：品种=$Instruments" -ForegroundColor Green
} else {
    Write-Host ">> 启动采集：品种=$Instruments 回补=${Days}天 BBO=$Bbo" -ForegroundColor Green
    Write-Host "   Ctrl-C 停止（会先把缓冲区写完）" -ForegroundColor DarkGray
}

Invoke-BtcqLinux $stack $vars $arguments
