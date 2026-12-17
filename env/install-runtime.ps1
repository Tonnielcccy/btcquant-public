# 安装"内置" Python 3.12 运行时到 runtime\python312
#
# 设计目标：用户无需自行安装 Python、配置 Conda 或手动处理依赖。
# 所以这里不碰系统 Python，也不写注册表——用 nuget 的 CPython 包解压出来的
# **可重定位** 解释器，整个目录跟着软件走，卸载就是删目录。
#
# 用法：
#   .\env\install-runtime.ps1              # 首次安装
#   .\env\install-runtime.ps1 -Force       # 重装
#   .\env\install-runtime.ps1 -Version 3.12.10

param(
    [string]$Version = "3.12.10",
    [switch]$Force,
    [string]$Proxy = "",
    [string]$PipIndex = "https://pypi.tuna.tsinghua.edu.cn/simple"
)

$ErrorActionPreference = "Stop"
$env:PYTHONNOUSERSITE = "1"
$root = Split-Path -Parent $PSScriptRoot
$runtimeDir = Join-Path $root "runtime"
$pyDir = Join-Path $runtimeDir "python312"
$pyExe = Join-Path $pyDir "python.exe"

function Say($msg) { Write-Host "  $msg" -ForegroundColor Gray }
function Ok($msg) { Write-Host "  OK  $msg" -ForegroundColor Green }
function Die($msg) { Write-Host "  ERR $msg" -ForegroundColor Red; exit 1 }

Write-Host "`n=== 安装内置 Python $Version ===" -ForegroundColor Cyan

if ((Test-Path $pyExe) -and -not $Force) {
    Say "已存在：$pyExe"
    $v = & $pyExe -c "import sys; print(sys.version.split()[0])" 2>$null
    Say "版本 $v（如需重装加 -Force）"
} else {
    if (Test-Path $pyDir) { Remove-Item $pyDir -Recurse -Force }

    $nupkg = Join-Path $env:TEMP "python-$Version.nupkg"
    $zip = Join-Path $env:TEMP "python-$Version.zip"
    $url = "https://www.nuget.org/api/v2/package/python/$Version"

    Say "下载 $url"
    $args = @{ Uri = $url; OutFile = $nupkg; UseBasicParsing = $true }
    if ($Proxy) { $args.Proxy = $Proxy }
    try {
        Invoke-WebRequest @args
    } catch {
        Die "下载失败：$($_.Exception.Message)`n  提示：确认代理可用，或手动下载后放到 $nupkg"
    }

    Say "解压…"
    Copy-Item $nupkg $zip -Force
    $tmp = Join-Path $env:TEMP "py-extract-$(Get-Random)"
    Expand-Archive -Path $zip -DestinationPath $tmp -Force

    $tools = Join-Path $tmp "tools"
    if (-not (Test-Path $tools)) { Die "包结构异常：找不到 tools 目录" }

    New-Item -ItemType Directory -Force -Path $runtimeDir | Out-Null
    Move-Item $tools $pyDir

    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $nupkg, $zip -Force -ErrorAction SilentlyContinue
    Ok "解压到 $pyDir"
}

if (-not (Test-Path $pyExe)) { Die "python.exe 不存在" }

Say "解释器版本：$(& $pyExe -c 'import sys; print(sys.version)')"

# pip：nuget 包通常自带，没有就装一个
$hasPip = $false
try { & $pyExe -m pip --version | Out-Null; $hasPip = $true } catch { $hasPip = $false }
if (-not $hasPip) {
    Say "pip 缺失，安装 get-pip"
    $gp = Join-Path $env:TEMP "get-pip.py"
    $a = @{ Uri = "https://bootstrap.pypa.io/get-pip.py"; OutFile = $gp; UseBasicParsing = $true }
    if ($Proxy) { $a.Proxy = $Proxy }
    Invoke-WebRequest @a
    & $pyExe $gp --index-url $PipIndex
    if ($LASTEXITCODE -ne 0) { Die "get-pip 失败" }
}

# 固定内置研究环境，含 JupyterLab / ipykernel；不读取用户 site-packages。
$requirements = Join-Path $PSScriptRoot "python-runtime-requirements.txt"
Say "安装研究环境（含本地 Jupyter Notebook 内核）"
& $pyExe -s -m pip install --index-url $PipIndex --quiet --no-warn-script-location -r $requirements
if ($LASTEXITCODE -ne 0) { Die "依赖安装失败（检查镜像或网络）" }
& $pyExe -s -m pip check
if ($LASTEXITCODE -ne 0) { Die "依赖一致性检查失败" }

Write-Host "`n  --- 自检 ---" -ForegroundColor Cyan
& $pyExe -s (Join-Path $PSScriptRoot "check-python-runtime.py") --smoke
if ($LASTEXITCODE -ne 0) { Die "研究环境自检失败，不能报告安装完成" }

Write-Host "`n完成。桌面端研究中心可直接打开内嵌 Jupyter Notebook。" -ForegroundColor Green
