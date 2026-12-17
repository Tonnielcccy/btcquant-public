# cargo 按空格拆分 RUSTFLAGS，路径含空格时必须用单元分隔符传递独立参数。
param([Parameter(Mandatory)][string]$Root, [string]$Version)

$ErrorActionPreference = 'Stop'
$previous = $env:CARGO_ENCODED_RUSTFLAGS
$previousVersion = $env:BTCQ_BUILD_VERSION
$separator = [char]31
Push-Location -LiteralPath $Root
try {
    $flags = @()
    # 与 Cargo 的优先级一致，已设置的编码参数优先于 RUSTFLAGS。
    if ($null -ne $previous) {
        if ($previous.Length) { $flags += $previous }
    } elseif ($env:RUSTFLAGS) {
        $flags += $env:RUSTFLAGS.Split([char[]]' ', [StringSplitOptions]::RemoveEmptyEntries)
    }

    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    # rustc 采用最后匹配的前缀。用户目录在前，具体的子目录在后。
    $prefixes = @($env:USERPROFILE, $PWD.Path, $cargoHome, $target)
    $labels = @('user', 'btcq', 'cargo', 'target')
    for ($i = 0; $i -lt $prefixes.Count; $i++) {
        if (!$prefixes[$i]) { continue }
        $prefix = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($prefixes[$i]).TrimEnd('\')
        foreach ($path in @($prefix, $prefix.Replace('\', '/'))) {
            $flags += "--remap-path-prefix=$path=/build/$($labels[$i])"
        }
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $separator
    $env:BTCQ_BUILD_VERSION = if ($Version) { $Version } else { $null }
    & cargo build --release --locked -p desktop
    if ($LASTEXITCODE -ne 0) { throw '桌面程序构建失败' }
} finally {
    $env:BTCQ_BUILD_VERSION = $previousVersion
    Pop-Location
    if ($null -eq $previous) { Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue }
    else { $env:CARGO_ENCODED_RUSTFLAGS = $previous }
}
