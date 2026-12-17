# 仅用于开发栈。已存在的配置和数据库均不改动。
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$infra = Join-Path (Split-Path -Parent $PSScriptRoot) 'infra'
$path = Join-Path $infra '.env'
if (Test-Path -LiteralPath $path) {
    Write-Host '保留已有 infra/.env。'
    return
}
$bytes = New-Object byte[] 32
$rng = [Security.Cryptography.RandomNumberGenerator]::Create()
try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
$secret = [BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
$template = [IO.File]::ReadAllText((Join-Path $infra '.env.example'))
if ($template -notmatch '(?m)^POSTGRES_PASSWORD=\r?$') { throw '配置模板缺少空的 POSTGRES_PASSWORD' }
$content = $template.Replace('POSTGRES_PASSWORD=', "POSTGRES_PASSWORD=$secret")
$stream = [IO.File]::Open($path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
try {
    $data = [Text.Encoding]::UTF8.GetBytes($content)
    $stream.Write($data, 0, $data.Length)
} finally { $stream.Dispose() }
Write-Host '已生成 infra/.env，请勿分享此文件。'
