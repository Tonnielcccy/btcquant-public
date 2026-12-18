# Windows PowerShell 5.1, STA. No WSL, Docker, network or real installation required.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationFramework,PresentationCore,WindowsBase,System.Windows.Forms
$builder = Join-Path $PSScriptRoot 'build-setup.ps1'
$work = Join-Path ([IO.Path]::GetTempPath()) ('BTCQuant-setup-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
$tar = Join-Path $work 'mini.tar'
$setup = Join-Path $work 'BTCQuant-Setup.exe'
try {
    [IO.File]::WriteAllText((Join-Path $work 'VERSION'), "0.1.0-test")
    & tar.exe -cf $tar -C $work VERSION
    if ($LASTEXITCODE) { throw 'Could not build test tar' }
    [IO.File]::WriteAllText("$tar.sha256", ('0' * 64))
    try {
        & $builder -Archive $tar
        throw 'Tampered archive accepted'
    } catch { if ($_.Exception.Message -notmatch 'SHA-256 不匹配') { throw } }

    $tarHash = (Get-FileHash -LiteralPath $tar).Hash
    [IO.File]::WriteAllText("$tar.sha256", $tarHash)
    & $builder -Archive $tar
    if ((Get-FileHash -LiteralPath $setup).Hash -ne ((Get-Content -LiteralPath "$setup.sha256" -Raw) -split '\s+')[0]) {
        throw 'Incorrect setup hash'
    }

    $verify = Join-Path $PSScriptRoot 'verify-windows-artifact.ps1'
    & $verify -Path $setup -Version '0.1.0-test'
    try {
        & $verify -Path $setup -Version '0.1.0-other'
        throw 'Mismatched product version accepted'
    } catch { if ($_.Exception.Message -notmatch '元数据不符') { throw } }
    try {
        & $verify -Path $setup -Version '0.1.0-test' -RequireSignature
        throw 'Unsigned program accepted for production'
    } catch { if ($_.Exception.Message -notmatch '发布者验证失败') { throw } }
    $assembly = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes($setup))
    $stream = $assembly.GetManifestResourceStream('desktop')
    $gzip = New-Object IO.Compression.GZipStream($stream, [IO.Compression.CompressionMode]::Decompress)
    try {
        if ((Get-FileHash -Algorithm SHA256 -InputStream $gzip).Hash -ne $tarHash) { throw 'Payload mismatch' }
    } finally { $gzip.Dispose(); $stream.Dispose() }

    $type = $assembly.GetType('BTCQuant.Setup.Wizard',$true)
    $wizard = [Activator]::CreateInstance($type,$true)
    $window = $type.GetField('window','NonPublic,Instance').GetValue($wizard)
    $logo = $window.FindName('BrandLogo').Source
    if (!$logo -or $logo.PixelWidth -ne 256 -or $logo.PixelHeight -ne 256 -or $logo -ne $window.Icon) {
        throw 'Missing BTCQuant installer logo or window icon'
    }
    foreach ($name in 'Distro','PickApp','PickData','NetworkNotice','PrivacyDetails','Port','Next','Proxy','Progress','Recheck','ApplyProxy','Shortcut') {
        if (!$window.FindName($name)) { throw "Missing control $name" }
    }
    if ($window.FindName('Next').IsEnabled) { throw 'Installation allowed before preflight' }
    if ($window.FindName('Next').Content -cne '开始安装') { throw 'Unexpected step before installation' }
    foreach ($name in 'Advanced','PrivacyDetails','ChecksDetail','LogDetails','InstallDetails','ProxyDetails') {
        $section = $window.FindName($name)
        if (!$section -or $section.IsExpanded) { throw "Expected a collapsed $name section" }
    }
    if ($window.FindName('Port').Text -ne '8788' -or $window.FindName('Proxy').Text -or
        !$window.FindName('Shortcut').IsChecked) { throw 'Unexpected default settings' }

    # Render missing and ready states without running any system command.
    $instance = [Reflection.BindingFlags]'NonPublic,Instance'
    $checks = [Activator]::CreateInstance($assembly.GetType('BTCQuant.Setup.Checks',$true),$true)
    $checks.Windows = $checks.Virtualization = $checks.Browser = $true
    $show = $type.GetMethod('ShowChecks',$instance)
    $show.Invoke($wizard,@($checks,0))
    if ($window.FindName('Issues').Children.Count -ne 1 -or
        $window.FindName('OptionsPage').Visibility -ne 'Collapsed' -or
        $window.FindName('Refresh').Visibility -ne 'Visible') { throw 'Missing Ubuntu action or unrelated warnings' }
    $window.FindName('Issues').Children.Clear()
    $window.FindName('Rows').Children.Clear()
    $checks.Linux = $checks.Docker = $true
    $checks.Distro = 'Ubuntu-24.04'
    $checks.Detail = 'Ubuntu-24.04 / test'
    $type.GetField('checks',$instance).SetValue($wizard,$checks)
    $show.Invoke($wizard,@($checks,1))
    $type.GetMethod('Busy',$instance).Invoke($wizard,@($false))
    if (!$window.FindName('Next').IsEnabled -or $window.FindName('Issues').Children.Count -ne 0 -or
        $window.FindName('Rows').Children.Count -ne 4 -or $window.FindName('OptionsPage').Visibility -ne 'Visible' -or
        $window.FindName('Refresh').Visibility -ne 'Collapsed') { throw 'Expected compact ready state' }
    $window.FindName('ChecksDetail').IsExpanded = $true
    if ($window.FindName('Refresh').Visibility -ne 'Visible') { throw 'Recheck action missing' }
    $window.FindName('Advanced').IsExpanded = $true
    $view = $window.Content
    $view.Measure([Windows.Size]::new(464,348))
    $view.Arrange([Windows.Rect]::new(0,0,464,348))
    $view.UpdateLayout()
    $next = $window.FindName('Next')
    $pos = $next.TranslatePoint([Windows.Point]::new(0,0),$view)
    if ($pos.Y + $next.ActualHeight -gt 348 -or $next.ActualHeight -le 0 -or
        $window.FindName('Body').ScrollableHeight -le 0) { throw 'Small window hides controls' }

    $plan = $assembly.GetType('BTCQuant.Setup.Plan',$true)
    $static = [Reflection.BindingFlags]'NonPublic,Static'
    $parse = $plan.GetMethod('ParseProxy',$static)
    foreach ($address in 'http://host.docker.internal:7890','http://proxy:80','') {
        if ($parse.Invoke($null, @($address)) -cne $address) { throw 'Expected valid proxy' }
    }
    foreach ($address in 'https://example.org:443','http://localhost:7890','http://127.0.0.1:7890',
                            'http://user@proxy:8080','http://proxy:0','http://proxy:88/path','http://host:8080|bad') {
        try {
            $null = $parse.Invoke($null, @($address))
            throw 'Unsafe or unusable proxy accepted'
        } catch { if ($_.Exception.GetBaseException() -isnot [ArgumentException]) { throw } }
    }

    $installer = $assembly.GetType('BTCQuant.Setup.Installer',$true)
    $json = $installer.GetMethod('Json',$static)
    $check = $installer.GetMethod('CheckIdentity',$static)
    $health = $json.Invoke($null, @('{"ok":true,"db":true,"service":{"name":"btcq-server","api":2,"instance":"abc"}}'))
    $null = $check.Invoke($null, @($health,'abc'))
    try {
        $null = $check.Invoke($null, @($health,'def'))
        throw 'Unexpected service identity accepted'
    } catch { if ($_.Exception.GetBaseException() -isnot [IO.InvalidDataException]) { throw } }
    $health['db'] = $false
    try {
        $null = $check.Invoke($null, @($health,'abc'))
        throw 'Unavailable database accepted'
    } catch { if ($_.Exception.GetBaseException() -isnot [InvalidOperationException]) { throw } }
    Write-Host 'PASS Windows installer packaging, compact WPF states, proxy and service checks'
} finally {
    foreach ($name in 'VERSION','mini.tar','mini.tar.sha256','BTCQuant-Setup.exe','BTCQuant-Setup.exe.sha256') {
        $file = Join-Path $work $name
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    }
    [IO.Directory]::Delete($work)
}
