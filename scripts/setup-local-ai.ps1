<#
.SYNOPSIS
  One-shot setup of the LOCAL AI stack for suflyor (overlay-mvp): llama.cpp (LLM),
  whisper.cpp (mixed RU+EN STT) and GigaAM-v3 (Russian STT). Downloads the binaries
  + models, launches the two local servers, and prints the exact Settings values to
  enter in the app.

.DESCRIPTION
  After this finishes you point the app (Settings -> AI / STT) at the local servers:
    AI provider  : Local       URL http://127.0.0.1:8080/v1   model gemma-4-E4B-it-Q4_K_M.gguf
    STT engine   : Local Whisper                URL http://127.0.0.1:8081/v1   (mixed RU+EN)
    STT engine   : Local GigaAM-v3 (Russian)    dir <Root>\gigaam-v3           (best Russian)

  Everything runs on THIS PC; nothing is sent to the cloud. GigaAM runs in-process
  inside the app (no server) once you point the dir at it.

.PARAMETER Root
  Install dir for binaries + models. Default: %USERPROFILE%\suflyor-local-ai

.PARAMETER Cpu
  Force the CPU llama.cpp build even if an NVIDIA GPU is present.

.PARAMETER NoLaunch
  Download + install only; do not start the servers.

.PARAMETER SkipLlama / SkipWhisper / SkipGigaam
  Skip that component.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\setup-local-ai.ps1
#>
[CmdletBinding()]
param(
    [string]$Root = "$env:USERPROFILE\suflyor-local-ai",
    [switch]$Cpu,
    [switch]$NoLaunch,
    [switch]$SkipLlama,
    [switch]$SkipWhisper,
    [switch]$SkipGigaam
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

# --- pinned model coordinates (HuggingFace) + exact byte sizes for integrity ---
$GEMMA_URL  = 'https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf'
$GEMMA_FILE = 'gemma-4-E4B-it-Q4_K_M.gguf'
$GEMMA_SIZE = 4977169568

$WHISPER_URL  = 'https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin'
$WHISPER_FILE = 'ggml-large-v3-turbo-q8_0.bin'
$WHISPER_SIZE = 874188075

$GIGAAM_MODEL_URL = 'https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/main/v3_e2e_ctc.int8.onnx'
$GIGAAM_MODEL_SIZE = 224893347
$GIGAAM_VOCAB_URL = 'https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/main/v3_e2e_ctc_vocab.txt'

function Write-Step($msg) { Write-Host "`n=== $msg ===" -ForegroundColor Cyan }

# Resilient HuggingFace download. The Xet CDN resets open-ended GETs; curl -C -
# resumes with a closed range on retry, so we loop until the file reaches the
# known size. GitHub release zips use a normal CDN and need no looping.
function Save-Model([string]$Url, [string]$Out, [long]$ExpectedSize) {
    for ($i = 0; $i -lt 60; $i++) {
        $cur = if (Test-Path -LiteralPath $Out) { (Get-Item -LiteralPath $Out).Length } else { 0 }
        if ($cur -gt $ExpectedSize) { throw "Model is larger than expected. Check $Out ($cur / $ExpectedSize)" }
        if ($cur -eq $ExpectedSize) { break }
        Write-Host ("  {0:N0} / {1:N0} bytes ({2:N1}%) - fetching..." -f $cur, $ExpectedSize, ($cur / $ExpectedSize * 100))
        & curl.exe --fail -L --retry 10 --retry-all-errors --retry-delay 2 -C - -o $Out $Url
    }
    $cur = if (Test-Path -LiteralPath $Out) { (Get-Item -LiteralPath $Out).Length } else { 0 }
    if ($cur -ne $ExpectedSize) { throw "unexpected model size: $Out ($cur / $ExpectedSize)" }
    Write-Host ("  OK {0:N0} bytes" -f $cur) -ForegroundColor Green
}

function Assert-GigaamVocab([string]$Path) {
    $lines = [IO.File]::ReadAllLines($Path)
    if ($lines.Length -lt 250 -or -not $lines[0].StartsWith('<unk>')) {
        throw "Invalid GigaAM vocabulary. Check $Path"
    }
}

function Install-GigaamVocab([string]$Out) {
    if ((Test-Path -LiteralPath $Out) -and (Get-Item -LiteralPath $Out).Length) {
        # Never overwrite an existing custom vocabulary.
        Assert-GigaamVocab $Out
        return
    }
    $bundled = Join-Path $PSScriptRoot '..\overlay-backend\assets\gigaam-v3-vocab.txt'
    $temp = "$Out.$([guid]::NewGuid().ToString('N')).tmp"
    try {
        if (Test-Path -LiteralPath $bundled -PathType Leaf) {
            Copy-Item -LiteralPath $bundled -Destination $temp
        } else {
            & curl.exe --fail -sSL --retry 8 --retry-all-errors --retry-delay 2 -o $temp $GIGAAM_VOCAB_URL
            if ($LASTEXITCODE -ne 0) { throw 'GigaAM vocabulary download failed' }
        }
        Assert-GigaamVocab $temp
        Move-Item -LiteralPath $temp -Destination $Out -Force
    } finally {
        Remove-Item -LiteralPath $temp -Force -ErrorAction SilentlyContinue
    }
}

function Get-ListenerOwners([int]$Port) {
    Get-NetTCPConnection -State Listen -ErrorAction Stop |
        Where-Object { $_.LocalPort -eq $Port -and $_.LocalAddress -in @('127.0.0.1','0.0.0.0','::') } |
        Select-Object -ExpandProperty OwningProcess -Unique
}

function Start-LocalServer([string]$Exe, [int]$Port, [string[]]$Arguments) {
    if (-not $Exe) { throw "Server executable for port $Port not found" }
    $owners = @(Get-ListenerOwners $Port)
    if ($owners.Count) {
        $existing = Get-Process -Id $owners[0] -ErrorAction Stop
        if ($owners.Count -eq 1 -and $existing.Path -eq $Exe) {
            $command = (Get-CimInstance Win32_Process -Filter "ProcessId = $($existing.Id)").CommandLine
            if ($command -and $command.EndsWith(" " + ($Arguments -join ' '))) {
                Write-Host "  Server already listening on port $Port with these settings."
                return $existing
            }
        }
        throw "Port $Port is in use. Stop the existing server before changing settings."
    }
    $server = Start-Process -FilePath $Exe -WindowStyle Hidden -ArgumentList $Arguments -PassThru
    $deadline = [DateTime]::UtcNow.AddMinutes(2)
    try {
        do {
            if ($server.HasExited) { throw "Server exited before listening on port $Port" }
            $owners = @(Get-ListenerOwners $Port)
            if ($owners.Count -eq 1 -and $owners[0] -eq $server.Id) { return $server }
            if ($owners.Count) { throw "Another process acquired port $Port" }
            Start-Sleep -Milliseconds 500
        } while ([DateTime]::UtcNow -lt $deadline)
        throw "Server did not start listening on port $Port"
    } catch {
        if (-not $server.HasExited) { Stop-Process -InputObject $server -Force -ErrorAction SilentlyContinue }
        throw
    }
}

# Pick a release asset URL by regex from a GitHub repo's latest release.
function Get-ReleaseAsset([string]$Repo, [string]$Pattern) {
    $json = & curl.exe -sL --retry 6 --retry-all-errors --max-time 40 "https://api.github.com/repos/$Repo/releases/latest" | ConvertFrom-Json
    $asset = $json.assets | Where-Object { $_.name -match $Pattern } | Select-Object -First 1
    if (-not $asset) { throw "no asset matching /$Pattern/ in latest $Repo release" }
    return $asset
}

function Expand-AssetZip($Asset, [string]$DestDir) {
    $zip = Join-Path $DestDir $Asset.name
    Write-Host "  $($Asset.name)"
    & curl.exe -L --retry 8 --retry-all-errors -o $zip $Asset.browser_download_url
    Expand-Archive -Path $zip -DestinationPath $DestDir -Force
    Remove-Item $zip -Force
}

function Get-ZipAsset([string]$Repo, [string]$Pattern, [string]$DestDir) {
    Expand-AssetZip (Get-ReleaseAsset $Repo $Pattern) $DestDir
}

# Pick the llama.cpp Windows CUDA build with the HIGHEST CUDA version, plus its
# matching cudart. Newer GPUs need newer CUDA: the RTX 50-series (Blackwell,
# sm_120) needs CUDA >= 12.8 -- an older 12.4 build loads but offloads 0 layers
# and silently runs on CPU. Picking the newest build tracks new GPUs
# automatically. Returns @{ Build; Cudart; Version }.
function Get-LlamaCudaPair([string]$Repo) {
    $json = & curl.exe -sL --retry 6 --retry-all-errors --max-time 40 "https://api.github.com/repos/$Repo/releases/latest" | ConvertFrom-Json
    $builds = $json.assets |
        Where-Object { $_.name -match '^llama-.*-bin-win-cuda-(\d+)\.(\d+)-x64\.zip$' } |
        ForEach-Object {
            $null = $_.name -match 'cuda-(\d+)\.(\d+)-x64'
            [pscustomobject]@{ Asset = $_; Major = [int]$Matches[1]; Minor = [int]$Matches[2] }
        } | Sort-Object Major, Minor -Descending
    if (-not $builds) { throw "no llama CUDA build in latest $Repo release" }
    $top = $builds[0]
    $ver = "$($top.Major).$($top.Minor)"
    $verEsc = [regex]::Escape($ver)
    $cudart = $json.assets | Where-Object { $_.name -match "^cudart-.*-cuda-$verEsc-x64\.zip$" } | Select-Object -First 1
    if (-not $cudart) { throw "no cudart for CUDA $ver in latest $Repo release" }
    return [pscustomobject]@{ Build = $top.Asset; Cudart = $cudart; Version = $ver }
}

# Pick the whisper.cpp Windows cuBLAS (GPU) build with the HIGHEST CUDA version.
# Unlike llama.cpp the cuBLAS zip BUNDLES the CUDA runtime DLLs (cudart/cublas/
# ggml-cuda) inside, so there's no separate cudart download. Verified on an
# RTX 5060 Ti (Blackwell, sm_120): cublas-12.4 GPU-accelerates via PTX JIT
# (whisper_init: use gpu = 1, model loads into VRAM, shows in nvidia-smi).
# Returns the asset, or $null if no cuBLAS build exists in the latest release.
function Get-WhisperCublas([string]$Repo) {
    $json = & curl.exe -sL --retry 6 --retry-all-errors --max-time 40 "https://api.github.com/repos/$Repo/releases/latest" | ConvertFrom-Json
    $builds = $json.assets |
        Where-Object { $_.name -match '^whisper-cublas-(\d+)\.(\d+)\.(\d+)-bin-x64\.zip$' } |
        ForEach-Object {
            $null = $_.name -match '^whisper-cublas-(\d+)\.(\d+)\.(\d+)-bin-x64'
            [pscustomobject]@{ Asset = $_; Major = [int]$Matches[1]; Minor = [int]$Matches[2]; Patch = [int]$Matches[3] }
        } | Sort-Object Major, Minor, Patch -Descending
    if (-not $builds) { return $null }
    return $builds[0].Asset
}

New-Item -ItemType Directory -Force $Root | Out-Null
$Root = (Get-Item -LiteralPath $Root).FullName
$llamaDir   = Join-Path $Root 'llama.cpp'
$whisperDir = Join-Path $Root 'whisper.cpp'
$gigaamDir  = Join-Path $Root 'gigaam-v3'

$hasNvidia = [bool](Get-Command nvidia-smi -ErrorAction SilentlyContinue) -and -not $Cpu
$CudaVer = 'installed'   # filled with the chosen CUDA version when we download it
Write-Host "Install root : $Root"
Write-Host ("GPU build    : {0}" -f $(if ($hasNvidia) { 'CUDA (NVIDIA detected)' } else { 'CPU' }))

# ============================== llama.cpp (LLM) ==============================
if (-not $SkipLlama) {
    Write-Step 'llama.cpp + Gemma-4-E4B'
    New-Item -ItemType Directory -Force $llamaDir | Out-Null
    if (-not (Get-ChildItem $llamaDir -Recurse -Filter 'llama-server.exe' -ErrorAction SilentlyContinue)) {
        if ($hasNvidia) {
            # Newest CUDA build (the release ships several, e.g. 12.4 + 13.3).
            # RTX 50-series / Blackwell needs CUDA >= 12.8, so pinning 12.4 made
            # those GPUs fall back to CPU. We pick the HIGHEST version; the
            # matching cudart ships the runtime DLLs next to llama-server.exe.
            $pair = Get-LlamaCudaPair 'ggml-org/llama.cpp'
            $CudaVer = $pair.Version
            Write-Host ("  CUDA build: {0} (cuda {1})" -f $pair.Build.name, $pair.Version) -ForegroundColor Cyan
            Expand-AssetZip $pair.Build  $llamaDir
            Expand-AssetZip $pair.Cudart $llamaDir
        } else {
            Get-ZipAsset 'ggml-org/llama.cpp' '^llama-.*-bin-win-cpu-x64\.zip$' $llamaDir
        }
    } else { Write-Host '  llama-server.exe already present - skipping binary' }
    $gemmaPath = Join-Path $llamaDir $GEMMA_FILE
    Save-Model $GEMMA_URL $gemmaPath $GEMMA_SIZE
}

# ============================== whisper.cpp (STT, mixed RU+EN) ==============================
if (-not $SkipWhisper) {
    Write-Step 'whisper.cpp + Whisper large-v3-turbo'
    New-Item -ItemType Directory -Force $whisperDir | Out-Null
    if (-not (Get-ChildItem $whisperDir -Recurse -Filter '*server.exe' -ErrorAction SilentlyContinue)) {
        $wcublas = if ($hasNvidia) { Get-WhisperCublas 'ggml-org/whisper.cpp' } else { $null }
        if ($wcublas) {
            # GPU (cuBLAS) build -- self-contained, bundles the CUDA runtime DLLs.
            # whisper-server auto-uses the GPU (use gpu = 1 by default).
            Write-Host ("  cuBLAS build: {0}" -f $wcublas.name) -ForegroundColor Cyan
            Expand-AssetZip $wcublas $whisperDir
        } else {
            # CPU build: no NVIDIA, -Cpu forced, or no cuBLAS asset in the release.
            Get-ZipAsset 'ggml-org/whisper.cpp' '^whisper-bin-x64\.zip$' $whisperDir
        }
    } else { Write-Host '  whisper-server.exe already present - skipping binary' }
    Save-Model $WHISPER_URL (Join-Path $whisperDir $WHISPER_FILE) $WHISPER_SIZE
}

# ============================== GigaAM-v3 (STT, Russian, in-process) ==============================
if (-not $SkipGigaam) {
    Write-Step 'GigaAM-v3 (Russian STT, runs in-process in the app)'
    New-Item -ItemType Directory -Force $gigaamDir | Out-Null
    Save-Model $GIGAAM_MODEL_URL (Join-Path $gigaamDir 'model.int8.onnx') $GIGAAM_MODEL_SIZE
    Install-GigaamVocab (Join-Path $gigaamDir 'vocab.txt')
    Write-Host '  GigaAM model.int8.onnx + vocab.txt ready' -ForegroundColor Green
}

# ============================== launch servers ==============================
if (-not $NoLaunch) {
    if (-not $SkipLlama) {
        Write-Step 'Starting llama-server on :8080'
        $srv = Get-ChildItem $llamaDir -Recurse -Filter 'llama-server.exe' | Select-Object -First 1
        $ngl = if ($hasNvidia) { '99' } else { '0' }
        $llama = Start-LocalServer $srv.FullName 8080 @(
            '-m', ('"{0}"' -f $gemmaPath), '--host', '127.0.0.1', '--port', '8080',
            '-ngl', $ngl, '-c', '8192', '--jinja')
        Write-Host '  llama-server listening on :8080'
        if ($hasNvidia) {
            # Verify the GPU is ACTUALLY used. A CUDA build too old for the
            # driver/arch loads fine but offloads 0 layers -> silent CPU. Poll
            # nvidia-smi until llama-server shows up as a compute app (or give up).
            Write-Host '  checking GPU offload (up to ~30s)...'
            $apps = $null
            $line = $null
            foreach ($try in 1..6) {
                Start-Sleep -Seconds 5
                $apps = & nvidia-smi --query-compute-apps=pid,process_name,used_memory --format=csv,noheader 2>$null
                $line = $apps | Where-Object { $_ -match "^\s*$($llama.Id)," } | Select-Object -First 1
                if ($line) { break }
            }
            if ($line) {
                Write-Host ("  LLM compute: GPU  (CUDA {0}; {1})" -f $CudaVer, $line) -ForegroundColor Green
            } else {
                Write-Host ("  LLM compute: CPU  -- GPU offload NOT detected with CUDA {0}." -f $CudaVer) -ForegroundColor Yellow
                Write-Host '    Likely the NVIDIA driver is too old for this GPU/CUDA. Update the driver and re-run.' -ForegroundColor Yellow
            }
        } else {
            Write-Host '  LLM compute: CPU  (no NVIDIA GPU detected, or -Cpu set)' -ForegroundColor Yellow
        }
    }
    if (-not $SkipWhisper) {
        Write-Step 'Starting whisper-server on :8081'
        $wsrv = Get-ChildItem $whisperDir -Recurse -Filter 'whisper-server.exe' | Select-Object -First 1
        $null = Start-LocalServer $wsrv.FullName 8081 @(
            '-m', ('"{0}"' -f (Join-Path $whisperDir $WHISPER_FILE)), '--host', '127.0.0.1', '--port', '8081',
            '--inference-path', '/v1/audio/transcriptions')
        Write-Host '  whisper-server listening on :8081'
    }
}

# ============================== done - Settings values ==============================
Write-Step 'DONE - enter these in the app (gear icon)'
Write-Host @"
  AI tab    -> Provider: Local        URL: http://127.0.0.1:8080/v1   model: $GEMMA_FILE
  STT tab   -> Local Whisper          URL: http://127.0.0.1:8081/v1            (mixed RU+EN)
  STT tab   -> Local GigaAM-v3        dir: $gigaamDir   (best Russian, in-process)

  Tip: the bar's active-stack readout shows 'local: ... - ...' when nothing leaves your PC.
  Re-running reuses matching servers. Stop them first to change their settings.
"@ -ForegroundColor Green
