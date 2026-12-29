# Agent-agnostic selective git gate used by .githooks/pre-commit and pre-push.
# Docs use diff/syntax checks; code commits also check affected-crate fmt.
# Development/prereleases use fast targeted fmt/compile/tests (Slint unit tests
# + static guards, no Clippy).
# Full CI (Clippy + all tests) is explicit for an owner-authorized stable release:
#   powershell -File scripts/git-gate-native.ps1 push -Full
param(
    [ValidateSet('commit', 'push', 'manual', 'classify', 'prepare')]
    [string]$Stage = 'commit',
    [string]$Base = 'origin/master',
    [switch]$Full,
    [switch]$ListOnly,
    [string]$PushTip = ''
)

$ErrorActionPreference = 'Stop'
$env:CARGO_INCREMENTAL = '0'
# Match the CI test profile and reuse builds between targeted and full checks.
# Keep assertions and the caller's explicit symbol settings. Release is unchanged.
if (-not $env:CARGO_PROFILE_DEV_DEBUG) { $env:CARGO_PROFILE_DEV_DEBUG = '0' }
if (-not $env:CARGO_PROFILE_TEST_DEBUG) { $env:CARGO_PROFILE_TEST_DEBUG = '0' }
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (-not (Test-Path -LiteralPath $cargo)) { $cargo = 'cargo' }

$crateOrder = @(
    'overlay-backend',
    'slint-experiment',
    'suflyor-tts',
    'suflyor-teratts',
    'suflyor-wsola'
)

function Invoke-Git([string[]]$Arguments) {
    $result = @(& git.exe @Arguments)
    if ($LASTEXITCODE -ne 0) {
        throw "git $($Arguments -join ' ') failed"
    }
    return $result
}

# A single compile-only checkpoint in the worker's reserved checkout. Do
# not select tests or approve a later revision based on this invocation.
function Get-CheckoutState {
    $logPath = Invoke-Git @('rev-parse', '--git-path', 'logs/HEAD')
    if (Test-Path -LiteralPath $logPath -PathType Leaf) {
        return (Invoke-Git @('hash-object', '--', $logPath))
    }
    $headPath = Invoke-Git @('rev-parse', '--git-path', 'HEAD')
    return (Get-Item -LiteralPath $headPath -Force).LastWriteTimeUtc.Ticks
}

function Assert-Checkpoint {
    if ($PushTip -cne (Invoke-Git @('rev-parse', 'HEAD')) -or
        (Invoke-Git @('status', '--porcelain', '--untracked-files=normal')) -or
        $checkpointState -cne (Get-CheckoutState)) {
        throw 'Preparation needs a clean checkout of the exact checkpoint'
    }
}

$preparing = $Stage -eq 'prepare'
if ($preparing) {
    if ($Full -or $Base -cnotmatch '^[0-9a-f]{40}$' -or $PushTip -cnotmatch '^[0-9a-f]{40}$') {
        throw 'Use prepare with full -Base and -PushTip commit IDs, without -Full'
    }
    foreach ($key in 'GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_CONFIG','GIT_COMMON_DIR','GIT_OBJECT_DIRECTORY','GIT_ALTERNATE_OBJECT_DIRECTORIES') {
        if (Test-Path "Env:$key") { throw "Unset $key before preparing a worker checkout" }
    }
    $top = Get-Item -LiteralPath (Invoke-Git @('rev-parse', '--show-toplevel'))
    if ($top.FullName -ne $root) { throw 'Expected the worker repository root' }
    $checkpointState = Get-CheckoutState
    Assert-Checkpoint
    Invoke-Git @('merge-base', '--is-ancestor', $Base, $PushTip)
    if ($env:CARGO_TARGET_DIR -or $env:CARGO_BUILD_TARGET_DIR -or
        $env:CARGO_BUILD_BUILD_DIR -or $env:CARGO_BUILD_TARGET) {
        throw 'Preparation only supports the native per-crate target directory'
    }
}

$diffArguments = @()
$includeUntracked = $false
if ($Stage -eq 'commit') {
    $diffArguments = @('--cached')
}
elseif ($Stage -eq 'push' -or $preparing) {
    if ($PushTip) {
        if ($PushTip -cne (Invoke-Git @('rev-parse', 'HEAD'))) { throw 'Push tip is not checked out' }
        $diffArguments = @($Base, $PushTip)
    }
    else {
        & git.exe rev-parse --verify --quiet --end-of-options $Base > $null
        if ($LASTEXITCODE -eq 0) { $diffArguments = @("$Base...HEAD") }
        else {
            # Windows PowerShell can write a UTF-8 BOM even for an empty pipeline.
            $emptyTree = & git.exe hash-object -t tree --no-filters /dev/null
            if ($LASTEXITCODE -ne 0 -or -not $emptyTree) { throw 'Cannot identify the empty Git tree' }
            $diffArguments = @($emptyTree, 'HEAD')
        }
    }
}
else {
    & git.exe rev-parse --verify --quiet --end-of-options $Base > $null
    if ($LASTEXITCODE -ne 0) { $Base = 'HEAD' }
    # Manual/classify includes staged and unstaged working-tree changes.
    $diffArguments = @($Base)
    $includeUntracked = $true
}

# Git quotes non-ASCII paths in line-oriented output. Read the raw UTF-8
# names instead so the leading crate directory is always preserved.
$previousEncoding = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    $paths = Invoke-Git (@('diff') + $diffArguments + @('--no-renames', '--name-only', '-z'))
    $changedInput = @(($paths -join "`n") -split "`0")
    if ($includeUntracked) {
        $paths = Invoke-Git @('ls-files', '--others', '--exclude-standard', '-z')
        $changedInput += @(($paths -join "`n") -split "`0")
    }
}
finally {
    [Console]::OutputEncoding = $previousEncoding
}
$changed = @($changedInput |
    ForEach-Object { $_.Replace('\', '/') } |
    Where-Object { $_ } |
    Sort-Object -Unique)

if ($changed.Count -eq 0 -and -not $Full) {
    Write-Host "[gate:$Stage] no changed files"
    exit 0
}

$affectedCrates = @($crateOrder | Where-Object {
    $prefix = "$_/"
    @($changed | Where-Object { $_.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
})

$embeddedKnowledge = @(
    'overlay-backend/knowledge/glossary.md',
    'overlay-backend/knowledge/commands.md',
    'overlay-backend/knowledge/patterns.md'
)
$docsOnly = @($changed | Where-Object {
    $_ -notmatch '(^|/)[^/]+\.(md|html|txt)$' -or $_ -in $embeddedKnowledge
}).Count -eq 0

$tier = 'targeted'
if ($docsOnly) { $tier = 'docs' }
if ($Full) { $tier = 'full' }

Write-Host "[gate:$Stage] tier=$tier files=$($changed.Count) crates=$($affectedCrates -join ',')"
if ($Full) {
    Write-Host "[gate:$Stage] full reason: explicit stable-release gate"
}
$changed | ForEach-Object { Write-Host "[gate:$Stage]   $_" }
# The lockfile and path dependencies can change again before the final
# edit. Avoid an extra large build. This never narrows the final gate.
if ($preparing -and ($changed -match '^(slint-experiment/Cargo\.(toml|lock)$|overlay-backend/Cargo\.toml$|suflyor-wsola/|vendor/)')) {
    Write-Host '[prepare] Dependency inputs changed. Skipping preparation. No tests ran.'
    exit 0
}
if ($ListOnly -or $Stage -eq 'classify') { exit 0 }

function Run([string]$Label, [scriptblock]$Command) {
    Write-Host "[gate:$Stage] $Label"
    & $Command
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[gate:$Stage] FAIL: $Label" -ForegroundColor Red
        exit 1
    }
}

function Check-PowerShellSyntax {
    foreach ($path in @($changed | Where-Object { $_ -like '*.ps1' })) {
        $fullPath = Join-Path $root $path
        if (-not (Test-Path -LiteralPath $fullPath -PathType Leaf)) { continue }
        $tokens = $null
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile(
            $fullPath,
            [ref]$tokens,
            [ref]$errors
        )
        if ($errors.Count -gt 0) {
            $errors | ForEach-Object { Write-Host "[gate:$Stage] ${path}: $($_.Message)" -ForegroundColor Red }
            exit 1
        }
    }
}

# Only precompile Slint. The other manifests have different feature sets,
# independent native runtimes or no committed lockfile. In particular, do
# not transfer Sherpa state or stage DirectML before the final build.
if ($preparing) {
    if ($tier -eq 'docs' -or 'slint-experiment' -notin $affectedCrates) {
        Write-Host '[prepare] No Slint work. No tests ran.'
        exit 0
    }
    $affectedCrates = @('slint-experiment')
}
else {
    Run 'git diff --check' {
        & git.exe diff @diffArguments --check
    }
    Check-PowerShellSyntax
}

if ($tier -eq 'docs') {
    Write-Host "[gate:$Stage] OK (docs-only; no Cargo work)" -ForegroundColor Green
    exit 0
}

if ($Stage -eq 'commit' -and -not $Full) {
    foreach ($crate in $affectedCrates) {
        $manifest = Join-Path $root "$crate\Cargo.toml"
        Run "$crate fmt --check" {
            & $cargo fmt --manifest-path $manifest --all -- --check
        }
    }
    Write-Host "[gate:$Stage] OK ($tier)" -ForegroundColor Green
    exit 0
}

if ($tier -eq 'full') {
    Run 'full scripts/ci.ps1' {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'scripts\ci.ps1')
    }
    Write-Host "[gate:$Stage] OK (full)" -ForegroundColor Green
    exit 0
}

foreach ($crate in $affectedCrates) {
    $manifest = Join-Path $root "$crate\Cargo.toml"
    if (-not $preparing) {
        Run "$crate fmt --check" {
            & $cargo fmt --manifest-path $manifest --all -- --check
        }
    }

    $crateFiles = @($changed | Where-Object { $_.StartsWith("$crate/", [StringComparison]::OrdinalIgnoreCase) })
    $slintUiOnly = $crate -eq 'slint-experiment' -and
        @($crateFiles | Where-Object { $_ -match '\.(rs|toml|lock)$' }).Count -eq 0

    if ($crate -eq 'slint-experiment') {
        Run 'slint UI compile check' {
            & $cargo check --locked --manifest-path $manifest --bin overlay-host
        }
        if ($preparing) { Assert-Checkpoint }
        # Build the selected tests together. Cargo must produce DirectML.dll
        # before staging it beside the binaries, then run the same selection.
        $testArgs = @('test', '--locked', '--manifest-path', $manifest)
        if (-not $slintUiOnly) {
            $testArgs += @('--lib', '--bin', 'overlay-host')
        }
        $guards = @(
            'audio_settings_guard', 'codex_copy_guard', 'design_guard',
            'i18n_guard', 'icon_guard',
            'lock_chip_geometry_guard',
            'lock_mode_menu_guard', 'lock_mode_menu_interaction',
            'macos_settings_guard', 'overlay_bar_geometry',
            'rc3_regression_guard', 'settings_download_lifecycle',
            'settings_provider_geometry', 'settings_reset_guard',
            'tera_tts_layout_guard', 'tile_player_layout_guard',
            'tray_guard', 'version_guard'
        )
        foreach ($guard in $guards) { $testArgs += @('--test', $guard) }
        Run 'slint selected tests build' {
            & $cargo @testArgs --no-run
        }
        if ($preparing) {
            Assert-Checkpoint
            Write-Host "[prepare] Compiled $PushTip. No tests ran. Run the final gate separately."
            exit 0
        }
        Run 'slint stage DirectML' {
            & (Join-Path $PSScriptRoot 'stage-directml.ps1') -CrateDir (Join-Path $root $crate)
        }
        Run 'slint selected tests' {
            & $cargo @testArgs
        }
    }
    else {
        # Build first: DirectML.dll appears in target\debug only after the
        # build, and the test executables need it beside them.
        Run "$crate test build" {
            & $cargo test --manifest-path $manifest --no-run
        }
        Run "$crate stage DirectML" {
            & (Join-Path $PSScriptRoot 'stage-directml.ps1') -CrateDir (Join-Path $root $crate)
        }
        Run "$crate test" {
            & $cargo test --manifest-path $manifest
        }
    }
}

Write-Host "[gate:$Stage] OK (targeted)" -ForegroundColor Green
exit 0
