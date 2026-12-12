param([string]$LocalInstaller)

$ErrorActionPreference = 'Stop'

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'The installer smoke requires a disposable GitHub-hosted runner.'
}

function Invoke-Setup($Path, $Arguments) {
    $process = Start-Process -FilePath $Path -ArgumentList $Arguments -PassThru
    try {
        if (-not $process.WaitForExit(120000)) {
            $process.Kill($true)
            throw 'Installer or uninstaller timed out.'
        }
        if ($process.ExitCode -ne 0) {
            throw "Installer or uninstaller exited with code $($process.ExitCode)."
        }
    } finally {
        $process.Dispose()
    }
}

$version = $env:RC_TAG.TrimStart('v')
$installer = Join-Path $env:RUNNER_TEMP 'suflyor-slint-setup.exe'
$installDir = Join-Path $env:LOCALAPPDATA 'suflyor-slint'
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\suflyor-slint'
$data = Join-Path $env:APPDATA 'suflyor'
$legacy = Join-Path $env:APPDATA 'overlay-mvp'
$models = Join-Path $env:USERPROFILE 'suflyor-local-ai'
$startMenu = Join-Path ([Environment]::GetFolderPath('Programs')) 'suflyor-slint\suflyor (Slint).lnk'
$desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'suflyor (Slint).lnk'
foreach ($path in @($installDir, $entry, $data, $legacy, $models, $startMenu, $desktop)) {
    if (Test-Path -LiteralPath $path) { throw 'The runner already has Suflyor state.' }
}

if ($LocalInstaller) {
    Copy-Item -LiteralPath $LocalInstaller -Destination $installer
} else {
    $url = "$env:GITHUB_SERVER_URL/$env:GITHUB_REPOSITORY/releases/download/$env:RC_TAG/suflyor-slint-setup.exe"
    Invoke-WebRequest -Uri $url -OutFile $installer -TimeoutSec 180
}
if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ne $env:RC_INSTALLER_SHA256) {
    throw 'Windows installer SHA-256 mismatch.'
}
if ((Get-Item -LiteralPath $installer).VersionInfo.ProductVersion -ne $version) {
    throw 'Windows installer product version mismatch.'
}
Write-Output "RC commit=$env:RC_COMMIT installer SHA-256=$env:RC_INSTALLER_SHA256"

Invoke-Setup $installer '/S'
$installedFiles = @('overlay-host.exe', 'suflyor-tts.exe', 'suflyor-teratts.exe', 'DirectML.dll', 'uninstall.exe')
foreach ($name in $installedFiles) {
    if (-not (Test-Path -LiteralPath (Join-Path $installDir $name) -PathType Leaf)) {
        throw "Missing installed file: $name"
    }
}
$registration = Get-ItemProperty -LiteralPath $entry
if ($registration.DisplayVersion -ne $version -or $registration.InstallLocation.Trim('"') -ne $installDir) {
    throw 'Add/Remove Programs registration does not match the installation.'
}
foreach ($shortcut in @($startMenu, $desktop)) {
    if (-not (Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw 'Missing application shortcut.' }
}
Write-Output 'Silent install and registration: PASS'

$env:SLINT_BACKEND = 'winit-software'
$startupError = $null
$app = $null
try {
    $app = Start-Process -FilePath (Join-Path $installDir 'overlay-host.exe') -PassThru
    $log = Join-Path $data 'overlay-host.log'
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        if ($app.HasExited) { throw "Installed app exited early ($($app.ExitCode))." }
        $ready = (Test-Path -LiteralPath $log) -and (Select-String -LiteralPath $log -Pattern '[overlay-host] auto-enabling sys capture on startup' -SimpleMatch -Quiet)
        if (-not $ready) { Start-Sleep -Milliseconds 250 }
    } until ($ready -or [DateTime]::UtcNow -ge $deadline)
    if (-not $ready) { throw 'Installed app did not reach its UI event loop.' }
    Write-Output 'Installed app startup: PASS'
} catch {
    $startupError = $_
} finally {
    if ($null -ne $app) {
        if (-not $app.HasExited) { $app.Kill($true); $app.WaitForExit() }
        $app.Dispose()
    }
}

$sentinels = foreach ($directory in @($data, $legacy, $models)) {
    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    $sentinel = Join-Path $directory 'rc-smoke-preserve.txt'
    Set-Content -LiteralPath $sentinel -Value 'keep'
    $sentinel
}
$uninstaller = Join-Path $installDir 'uninstall.exe'
$uninstallCopy = Join-Path $env:RUNNER_TEMP 'suflyor-uninstall.exe'
Copy-Item -LiteralPath $uninstaller -Destination $uninstallCopy
Invoke-Setup $uninstallCopy "/S _?=$installDir"
foreach ($path in @($installDir, $entry, $startMenu, $desktop)) {
    if (Test-Path -LiteralPath $path) { throw 'Silent uninstall left installed files, shortcuts or registration.' }
}
foreach ($sentinel in $sentinels) {
    if ((Get-Content -LiteralPath $sentinel -Raw).Trim() -ne 'keep') {
        throw 'Silent uninstall did not preserve user data.'
    }
}
Write-Output 'Silent uninstall and user-data preservation: PASS'
if ($null -ne $startupError) { throw $startupError }
