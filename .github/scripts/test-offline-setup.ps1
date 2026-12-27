# Use tiny models, a fake listener and a fake capture process. These tests
# never contact a service, start a server or capture a real desktop.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$temp = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N'))
$originalPath = $env:PATH
$originalAppData = $env:APPDATA
$state = @{ starts=0; stops=0; busy=$false; port=8080 }
function curl.exe {
    $global:LASTEXITCODE = 0
    [IO.File]::WriteAllText($args[$args.IndexOf('-o')+1], '<html>not a vocabulary</html>')
}
function Get-NetTCPConnection {
    if ($state.busy) { return [pscustomobject]@{LocalPort=8080;LocalAddress='127.0.0.1';OwningProcess=50} }
    if ($state.process) { [pscustomobject]@{LocalPort=$state.port;LocalAddress='127.0.0.1';OwningProcess=42} }
}
function Get-Process {
    if ($state.busy) { return [pscustomobject]@{Path='other.exe';Id=50} }
    return $state.process
}
function Get-CimInstance { [pscustomobject]@{CommandLine=$state.command} }
function Start-Process {
    param($FilePath, $ArgumentList, $WindowStyle, [switch]$PassThru)
    $state.starts++
    $state.process = [pscustomobject]@{Path=$FilePath;Id=42;HasExited=$false}
    $state.command = "$FilePath " + ($ArgumentList -join ' ')
    return $state.process
}
function Stop-Process {
    param($InputObject, [switch]$Force)
    if (-not [object]::ReferenceEquals($InputObject, $state.process)) { throw 'Stopped an unrelated process' }
    $state.stops++
}
function Expect-Failure([scriptblock]$Test, [string]$Pattern) {
    try { & $Test; throw 'Unexpected success' }
    catch { if ($_ -notmatch $Pattern) { throw } }
}

try {
    $env:PATH = ''
    $env:APPDATA = $temp
    $scripts = Join-Path $temp scripts
    $models = Join-Path $temp 'local models'
    $llama = Join-Path $models llama.cpp
    $gigaam = Join-Path $models gigaam-v3
    $null = New-Item -Type Directory -Path $scripts,$llama,$gigaam -Force
    $setup = Join-Path $scripts setup-local-ai.ps1
    $source = [IO.File]::ReadAllText((Join-Path $root 'scripts/setup-local-ai.ps1'))
    [IO.File]::WriteAllText($setup, $source.Replace('4977169568','8').Replace('224893347','8').Replace('874188075','8'))
    $model = Join-Path $gigaam 'model.int8.onnx'
    [IO.File]::WriteAllText($model, '123456789')
    $offline = { & $setup -Root $models -SkipWhisper -SkipLlama -NoLaunch -Cpu }
    Expect-Failure $offline 'larger than expected'
    [IO.File]::WriteAllText($model, '12345678')
    Expect-Failure $offline 'Invalid GigaAM vocabulary'
    $vocab = Join-Path $gigaam vocab.txt
    if (Test-Path $vocab) { throw 'Installed an invalid vocabulary' }
    $assets = New-Item -Type Directory -Path (Join-Path $temp 'overlay-backend/assets') -Force
    Copy-Item (Join-Path $root 'overlay-backend/assets/gigaam-v3-vocab.txt') $assets
    & $offline
    if (-not ([IO.File]::ReadAllText($vocab)).StartsWith('<unk>')) { throw 'Missing bundled vocabulary' }
    [IO.File]::AppendAllText($vocab, 'user-entry')
    & $offline
    if (-not ([IO.File]::ReadAllText($vocab)).EndsWith('user-entry')) { throw 'Overwrote user vocabulary' }

    [IO.File]::WriteAllText((Join-Path $llama llama-server.exe), 'fixture')
    [IO.File]::WriteAllText((Join-Path $llama gemma-4-E4B-it-Q4_K_M.gguf), '12345678')
    $launch = { & $setup -Root $models -SkipWhisper -SkipGigaam -Cpu }
    & $launch
    if ($state.command -notmatch ' -m "[^"]+local models[^"]+\.gguf" ') { throw 'Lost model path quoting' }
    & $launch
    $state.command += ' --different'
    Expect-Failure $launch 'Port 8080 is in use'
    $state.busy = $true
    Expect-Failure $launch 'Port 8080 is in use'
    if ($state.starts -ne 1 -or $state.stops) { throw 'Wrong server ownership on repeated setup' }
    $state.busy = $false
    $state.process = $null
    $state.port = 8081
    $whisper = New-Item -Type Directory -Path (Join-Path $models whisper.cpp)
    [IO.File]::WriteAllText((Join-Path $whisper whisper-server.exe), 'fixture')
    [IO.File]::WriteAllText((Join-Path $whisper ggml-large-v3-turbo-q8_0.bin), '12345678')
    & $setup -Root $models -SkipLlama -SkipGigaam -Cpu
    if ($state.command -notmatch ' -m "[^"]+local models[^"]+\.bin" ') { throw 'Lost Whisper path quoting' }

    # Match only processes in the installation directory. Never stop a live process.
    $guard = Join-Path $root 'scripts/stop-installed-suflyor.ps1'
    $state.process.Path = Join-Path $models 'overlay-host.exe'
    & $guard -InstallDir $models -CheckOnly
    if ($LASTEXITCODE -ne 10) { throw 'Missed the installed copy' }
    & $guard -InstallDir $temp -CheckOnly
    if ($LASTEXITCODE -ne 0) { throw 'Matched a foreign copy' }

    # Exercise finally after a manifest failure, both launched and attached.
    function Add-Type { }
    function Start-Sleep { }
    function Out-File { throw 'Simulated manifest failure' }
    $capture = Join-Path $scripts 'capture-reference-shots.ps1'
    $source = [IO.File]::ReadAllText((Join-Path $root 'scripts/capture-reference-shots.ps1'))
    $source = $source.Replace('[RefShotEnum]::Collect($Pids)', '@()').Replace('[System.Windows.Forms.SendKeys]::SendWait($Keys)', '$null')
    $source = $source.Replace('[System.Drawing.Graphics]::FromHwnd([IntPtr]::Zero)', '$null')
    [IO.File]::WriteAllText($capture, $source)
    $null = New-Item -Type File -Path (Join-Path $temp 'slint-experiment/target/release/overlay-host.exe') -Force
    Expect-Failure { & $capture -BootWaitSec 0 } 'Simulated manifest failure'
    Expect-Failure { & $capture -SkipLaunch } 'Simulated manifest failure'
    if ($state.stops -ne 1) { throw 'Wrong capture cleanup count' }
    Write-Output 'Offline setup and capture fixtures passed.'
} finally {
    $env:PATH = $originalPath
    $env:APPDATA = $originalAppData
    Remove-Item -LiteralPath $temp -Recurse -Force
}
