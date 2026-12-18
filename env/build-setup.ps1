# 将已校验的桌面发行包嵌入原生 Windows 安装向导。需要 Windows 自带的 .NET Framework 4.8。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Archive,
    [string]$OutDir
)
$ErrorActionPreference = 'Stop'
$Archive = (Resolve-Path -LiteralPath $Archive).ProviderPath
if (!$OutDir) { $OutDir = Split-Path -Parent $Archive }
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$src = Join-Path (Split-Path -Parent $PSScriptRoot) 'deploy\windows\setup'
$brand = Join-Path (Split-Path -Parent $PSScriptRoot) 'assets\brand'
$fx = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$compiler = Join-Path $fx 'csc.exe'
if (!(Test-Path -LiteralPath $compiler)) { throw '需要 Windows x64 的 .NET Framework 4.8' }
$exe = Join-Path $OutDir 'BTCQuant-Setup.exe'
if ((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath "$exe.sha256")) { throw "输出已存在，请选择新目录 $exe" }
$expected = ((Get-Content -LiteralPath "$Archive.sha256" -Raw) -split '\s+')[0]
if ($expected -notmatch '^[a-f0-9]{64}$') { throw '无效的 tar.sha256' }
$null = New-Item -Path $OutDir -ItemType Directory -Force
$work = Join-Path $OutDir ('.setup-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
Push-Location -LiteralPath $work
try {
    $inputFile = [IO.File]::OpenRead($Archive)
    try {
        if ((Get-FileHash -InputStream $inputFile -Algorithm SHA256).Hash -ne $expected) { throw '发行包 SHA-256 不匹配' }
        $inputFile.Position = 0
        $version = & (Join-Path $env:SystemRoot 'System32\tar.exe') -xOf $Archive VERSION
        if ($LASTEXITCODE -ne 0 -or "$version" -cnotmatch '^[0-9A-Za-z._-]+$') { throw '无法读取发行版本' }
        $out = [IO.File]::Create((Join-Path $work 'desktop.tar.gz'))
        try {
            $gzip = New-Object IO.Compression.GZipStream($out, [IO.Compression.CompressionMode]::Compress)
            try { $inputFile.CopyTo($gzip, 1048576) } finally { $gzip.Dispose() }
        } finally { $out.Dispose() }
    } finally { $inputFile.Dispose() }
    $hash = (Get-FileHash -LiteralPath 'desktop.tar.gz' -Algorithm SHA256).Hash
    $cargo = Get-Content -LiteralPath (Join-Path $PSScriptRoot '..\Cargo.toml') -Raw -Encoding UTF8
    if ($cargo -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)') { throw '缺少 Cargo 版本号' }
    $fileVersion = $Matches[1] + '.0'
    $attributes = @"
using System.Reflection;
[assembly: AssemblyProduct("BTCQuant")]
[assembly: AssemblyTitle("BTCQuant Setup")]
[assembly: AssemblyCompany("BTCQuant contributors")]
[assembly: AssemblyVersion("$fileVersion")]
[assembly: AssemblyFileVersion("$fileVersion")]
[assembly: AssemblyInformationalVersion("$version")]
"@
    $constants = 'internal static class Payload { internal const string Version = "' + $version + '", Hash = "' + $hash + '"; }'
    [IO.File]::WriteAllText((Join-Path $work 'Payload.cs'), ($attributes + [Environment]::NewLine + $constants))
    $references = @('System.dll','System.Core.dll','System.Web.Extensions.dll','System.Windows.Forms.dll','Microsoft.CSharp.dll','System.Xml.dll','System.Xaml.dll','System.Management.dll') |
        ForEach-Object { "/reference:$fx\$_" }
    $references += @('WindowsBase.dll','PresentationCore.dll','PresentationFramework.dll') |
        ForEach-Object { "/reference:$fx\WPF\$_" }
    $sources = @(Get-ChildItem -LiteralPath $src -Filter '*.cs' -File | ForEach-Object FullName)
    & $compiler /nologo /target:winexe /platform:x64 /optimize+ /codepage:65001 /utf8output /warnaserror+ @references `
        "/win32icon:$brand\btcquant.ico" "/resource:$brand\btcquant.png,logo" `
        "/win32manifest:$src\setup.manifest" "/resource:$src\Wizard.xaml,wizard" "/resource:$src\docker.sh,docker" `
        /resource:desktop.tar.gz,desktop /out:BTCQuant-Setup.exe Payload.cs @sources
    if ($LASTEXITCODE -ne 0) { throw '安装向导编译失败' }
    & (Join-Path $PSScriptRoot 'verify-windows-artifact.ps1') -Path (Join-Path $work 'BTCQuant-Setup.exe') -Version $version
    $digest = (Get-FileHash -LiteralPath 'BTCQuant-Setup.exe' -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::Move((Join-Path $work 'BTCQuant-Setup.exe'), $exe)
    [IO.File]::WriteAllText("$exe.sha256", "$digest  BTCQuant-Setup.exe`n", (New-Object Text.UTF8Encoding($false)))
    Write-Host "Windows 安装向导 $exe  sha256 $digest"
} finally {
    Pop-Location
    foreach ($file in 'desktop.tar.gz','Payload.cs','BTCQuant-Setup.exe') {
        $temp = Join-Path $work $file
        if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
    }
    [IO.Directory]::Delete($work)
}
