# 仅在 CI 或验收环境中检查本次构建的安装向导。
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory, [Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $Directory 'BTCQuant-Setup.exe'
$archive = Join-Path $Directory "BTCQuant-windows-$Version.tar"
foreach ($path in $exe,$archive) {
    $digest = (Get-FileHash -LiteralPath $path).Hash
    $expected = (Get-Content -LiteralPath "$path.sha256" -Raw).Trim()
    if ($expected -ne "$digest  $(Split-Path -Leaf $path)") { throw "校验文件不符 $path" }
}
$assembly = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes($exe))
$stream = $assembly.GetManifestResourceStream('desktop')
try {
    $payload = $assembly.GetType('Payload',$true)
    if ($payload.GetField('Version','NonPublic,Static').GetRawConstantValue() -cne $Version -or
        $payload.GetField('Hash','NonPublic,Static').GetRawConstantValue() -ne (Get-FileHash -InputStream $stream).Hash) {
        throw '安装向导中的版本或压缩包校验值不符'
    }
    $stream.Position = 0
    $gzip = [IO.Compression.GZipStream]::new($stream,[IO.Compression.CompressionMode]::Decompress)
    try {
        if ((Get-FileHash -InputStream $gzip).Hash -ne $digest) { throw '安装向导内嵌内容与 Windows 归档不符' }
    } finally { $gzip.Dispose() }
} finally { $stream.Dispose() }
Write-Host "PASS installer payload and checksums $Version"
