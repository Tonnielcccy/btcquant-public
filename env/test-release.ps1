# 不构建完整工作区，直接校验发布脚本传给 Cargo 的环境。
$ErrorActionPreference = 'Stop'
$build = Join-Path $PSScriptRoot 'build-desktop.ps1'
$work = Join-Path ([IO.Path]::GetTempPath()) ('BTCQuant build ' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
$before = $PWD.Path
$originalExitCode = $global:LASTEXITCODE
$original = @{}
foreach ($key in 'RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','CARGO_HOME','CARGO_TARGET_DIR') {
    $original[$key] = [Environment]::GetEnvironmentVariable($key)
}

function cargo {
    if (($args -join ' ') -cne 'build --release --locked -p desktop') { throw 'Unexpected build command' }
    $actual = $env:CARGO_ENCODED_RUSTFLAGS.Split([char]31)
    foreach ($flag in $expected) {
        if ($actual -cnotcontains $flag) { throw "Missing argument $flag" }
    }
    if ($actual.Length -ne $expected.Length + 8) { throw 'Arguments split, lost or duplicated' }
    foreach ($pair in $paths.GetEnumerator()) {
        foreach ($path in @($pair.Value, $pair.Value.Replace('\', '/'))) {
            if ($actual -cnotcontains "--remap-path-prefix=$path=/build/$($pair.Key)") {
                throw "Missing remap for $path"
            }
        }
    }
    $global:LASTEXITCODE = $code
}

try {
    $env:CARGO_HOME = Join-Path $work 'Cargo home'
    $env:CARGO_TARGET_DIR = 'build output'
    $paths = @{ user=$env:USERPROFILE; btcq=$work; cargo=$env:CARGO_HOME; target=(Join-Path $work 'build output') }
    $env:RUSTFLAGS = '-C  debuginfo=0'
    foreach ($encoded in @($null, '', ("--cfg" + [char]31 + 'feature="with spaces"'))) {
        $env:CARGO_ENCODED_RUSTFLAGS = $encoded
        $saved = $env:CARGO_ENCODED_RUSTFLAGS
        $expected = @()
        if ($null -eq $saved) { $expected = @('-C', 'debuginfo=0') }
        elseif ($saved.Length) { $expected = $saved.Split([char]31) }
        foreach ($code in 0, 17) {
            try {
                & $build -Root $work
                if ($code) { throw 'Nonzero cargo status ignored' }
            } catch {
                if (!$code -or $_.Exception.Message -ne '桌面程序构建失败') { throw }
            }
            if ($PWD.Path -cne $before -or $env:RUSTFLAGS -cne '-C  debuginfo=0' -or
                $env:CARGO_ENCODED_RUSTFLAGS -cne $saved) { throw 'Caller environment changed' }
        }
    }
    Write-Host 'PASS release flags, paths with spaces and environment restoration'
} finally {
    $global:LASTEXITCODE = $originalExitCode
    foreach ($key in $original.Keys) {
        if ($null -eq $original[$key]) { Remove-Item -LiteralPath "Env:$key" -ErrorAction SilentlyContinue }
        else { Set-Item -LiteralPath "Env:$key" -Value $original[$key] }
    }
    [IO.Directory]::Delete($work)
}
