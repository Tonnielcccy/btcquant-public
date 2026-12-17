<#
.SYNOPSIS
    跑回测（在 WSL 的 venv 里执行）。

.DESCRIPTION
    使用工作区 python 子目录与 BTCQ_WSL_PYTHON 指定的解释器
    （ext4，避开 9p 的小文件开销）。

.EXAMPLE
    .\env\run-backtest.ps1
    .\env\run-backtest.ps1 -Fast 10 -Slow 60 -Size 5
    .\env\run-backtest.ps1 -Tf 5m -Csv .\out\equity.csv

.EXAMPLE
    # 只跑测试
    .\env\run-backtest.ps1 -TestOnly
#>
[CmdletBinding()]
param(
    [string]$Inst = 'BTC-USDT-SWAP',
    [string]$Tf = '1m',
    [int]$Fast = 5,
    [int]$Slow = 20,
    [string]$Size = '10',
    [string]$Cash = '10000',
    [string]$Start,
    [string]$End,
    [string]$Csv,
    [switch]$TestOnly
)

$ErrorActionPreference = 'Stop'
$env:WSL_UTF8 = '1'

. (Join-Path $PSScriptRoot 'stack.ps1')
$stack = Get-BtcqStack
$vars = @{PYTHONPATH='python'; BTCQ_DATA_DIR=(ConvertTo-BtcqLinuxPath $stack.BTCQ_DATA_DIR); PYTHONDONTWRITEBYTECODE='1'}
$arguments = @($stack.BTCQ_WSL_PYTHON)
if ($TestOnly) {
    Invoke-BtcqLinux $stack $vars ($arguments + @('-m','pytest','python/tests','-q','-o','addopts=','-p','no:cacheprovider'))
    return
}
$vars.DATABASE_URL = (Get-BtcqServiceEnvironment $stack).DATABASE_URL
$arguments += @('python/scripts/run_backtest.py','--inst',$Inst,'--tf',$Tf,'--fast',$Fast,'--slow',$Slow,'--size',$Size,'--cash',$Cash)
if ($Csv) {
    $win = [IO.Path]::GetFullPath($Csv)
    $null = New-Item -ItemType Directory -Force -Path (Split-Path $win)
    $arguments += @('--csv',(ConvertTo-BtcqLinuxPath $win))
}
if ($Start) { $arguments += @('--start',$Start) }
if ($End) { $arguments += @('--end',$End) }
Invoke-BtcqLinux $stack $vars $arguments
