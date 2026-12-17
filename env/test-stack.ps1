# Run without WSL or a database. The stubs observe the environment at launch.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'stack.ps1')

$stack = @{ BTCQ_WSL_DISTRO = 'Test'; BTCQ_WSL_USER = 'tester' }
$overrides = @{ BTCQ_PG_CONTAINER = 'test-pg'; CARGO_TARGET_DIR = '/tmp/target'; WS_PROXY = 'child' }

function Assert-ChildEnvironment {
    foreach ($key in $overrides.Keys) {
        if ([Environment]::GetEnvironmentVariable($key) -cne $overrides[$key] -or
            ($env:WSLENV -split ':') -cnotcontains $key) {
            throw "Missing child override: $key"
        }
    }
}

function wsl.exe {
    Assert-ChildEnvironment
    $script:LASTEXITCODE = [int]$args[-1]
}

function Start-Process {
    Assert-ChildEnvironment
    return 'started'
}

function Assert-CallerEnvironment {
    if ($null -ne $env:BTCQ_PG_CONTAINER) { throw 'Absent container override was not removed' }
    if ($env:CARGO_TARGET_DIR -cne 'LocalTarget') { throw 'Cargo target changed' }
    if ($env:WS_PROXY -cne $originalProxy) { throw 'Empty proxy changed' }
    if ($env:WSLENV -cne $originalWslEnv) { throw 'WSLENV changed' }
}

$container = $env:BTCQ_PG_CONTAINER
$target = $env:CARGO_TARGET_DIR
$proxy = $env:WS_PROXY
$wslEnv = $env:WSLENV
try {
    $env:BTCQ_PG_CONTAINER = $null
    $env:CARGO_TARGET_DIR = 'LocalTarget'
    $env:WS_PROXY = ''
    $originalProxy = $env:WS_PROXY  # Older PowerShell removes empty values.
    foreach ($originalWslEnv in @($null, 'KEEP/u:CARGO_TARGET_DIR/p')) {
        $env:WSLENV = $originalWslEnv
        Invoke-BtcqLinux $stack $overrides @('exit', '0')
        Assert-CallerEnvironment
        $result = Invoke-BtcqLinux $stack $overrides -Background
        if ($result -ne 'started') { throw 'Background launch failed' }
        Assert-CallerEnvironment
        try {
            Invoke-BtcqLinux $stack $overrides @('exit', '17')
            throw 'Nonzero exit was ignored'
        } catch {
            if ($_.Exception.Message -notmatch '17$') { throw }
        }
        Assert-CallerEnvironment
    }
} finally {
    $env:BTCQ_PG_CONTAINER = $container
    $env:CARGO_TARGET_DIR = $target
    $env:WS_PROXY = $proxy
    $env:WSLENV = $wslEnv
}

# Exercise the same entry points from a source tree and a packaged install.
& {
    $root = Join-Path ([IO.Path]::GetTempPath()) ('btcq-stack-' + [guid]::NewGuid().ToString('N'))
    $scripts = Join-Path $root 'env'
    $oldData = $env:BTCQ_DATA_DIR
    $oldConfig = $env:BTCQ_DEPLOY_CONFIG_DIR
    $null = New-Item -ItemType Directory -Path $scripts
    try {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'stack.ps1') -Destination $scripts
        . (Join-Path $scripts 'stack.ps1')
        if ((Resolve-BtcqStackMode '') -ne 'local') { throw 'Source default changed' }
        [IO.File]::WriteAllText((Join-Path $root 'manifest.json'), '{}')
        [IO.File]::WriteAllText((Join-Path $root 'install.ps1'), '')
        try {
            $null = Resolve-BtcqStackMode ''
            throw 'Uninstalled package accepted'
        } catch {
            if ($_.Exception.Message -notmatch 'install\.ps1') { throw }
        }
        $env:BTCQ_DATA_DIR = Join-Path $root 'wrong'
        $env:BTCQ_DEPLOY_CONFIG_DIR = '/wrong'
        $record = @{
            BTCQ_PROJECT = 'demo'; BTCQ_INSTANCE_ID = 'abc'; BTCQ_API_PORT = '19001'
            BTCQ_WSL_DISTRO = 'Test'; BTCQ_WSL_USER = 'tester'
            BTCQ_DATA_DIR = (Join-Path $root '数据 files'); BTCQ_DEPLOY_CONFIG_DIR = ''
        }
        $record | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $scripts 'installation.json') -Encoding UTF8
        $installed = Get-BtcqStack
        if ((Resolve-BtcqStackMode '') -ne 'deploy' -or $installed.BTCQ_DEPLOY_CONFIG_DIR -or
            $installed.BTCQ_DATA_DIR -cne $record.BTCQ_DATA_DIR) { throw 'Installation binding ignored' }
        try {
            $null = Resolve-BtcqStackMode 'local'
            throw 'Local stack selected in package'
        } catch {
            if ($_.Exception.Message -notmatch '仅支持 deploy') { throw }
        }
        function wsl.exe {
            $script:LASTEXITCODE = 0
            'BTCQ_PROJECT=demo', 'BTCQ_INSTANCE_ID=abc', 'BTCQ_API_PORT=19002'
        }
        try {
            $null = Get-BtcqDeployConfig $installed
            throw 'Different port accepted'
        } catch {
            if ($_.Exception.Message -notmatch '端口不一致') { throw }
        }
    } finally {
        $env:BTCQ_DATA_DIR = $oldData
        $env:BTCQ_DEPLOY_CONFIG_DIR = $oldConfig
        foreach ($name in 'env\installation.json','env\stack.ps1','install.ps1','manifest.json') {
            $file = Join-Path $root $name
            if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
        }
        [IO.Directory]::Delete($scripts)
        [IO.Directory]::Delete($root)
    }
}
