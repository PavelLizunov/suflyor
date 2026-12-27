# Run the actual cleanup in a disposable directory. All Git and GitHub
# operations resolve to fixtures, with no external commands on PATH.
$ErrorActionPreference = 'Stop'
$temp = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N'))
$originalPath = $env:PATH
$head = 'a' * 40
$master = 'b' * 40
$events = [Collections.Generic.List[string]]::new()
function Get-Process { }
function gh.exe {
    $global:LASTEXITCODE = 0
    $events.Add("gh $args")
    switch ("$($args[0]) $($args[1])") {
        'repo view' { 'fixture/local' }
        'auth status' { }
        'api repos/fixture/local' { 'true' }
        'pr list' {
            if ($args -contains 'open') {
                @(
                    @{number=1;headRefName='fix';baseRefName='master';headRefOid=$head;isCrossRepository=$false}
                    @{number=2;headRefName='backport';baseRefName='maintenance';headRefOid=$head;isCrossRepository=$false}
                ) | ConvertTo-Json
            } else { '[]' }
        }
        'pr view' { @{headRefOid=$newHead;baseRefName=$newBase} | ConvertTo-Json }
        'pr close' { if ($args[2] -ne 1) { throw 'Closed a PR against another base' } }
        'release list' { '[]' }
        default { throw "Unexpected GitHub command: $args" }
    }
}
function git.exe {
    $global:LASTEXITCODE = 0
    $events.Add("git $args")
    switch ($args[0]) {
        'ls-remote' { "$master refs/heads/master"; "$head refs/heads/fix"; "$head refs/heads/backport" }
        'merge-base' { if ($args[3] -notin @($master,'origin/master')) { throw 'Wrong base' } }
        'fetch' { }
        'worktree' {
            if ($args[1] -eq 'list') { "worktree $temp"; "HEAD $master"; 'branch refs/heads/master' }
        }
        'for-each-ref' {
            if ($args[-1] -eq 'refs/remotes/origin/') {
                foreach ($ref in 'fix','backport','maintenance') { "refs/remotes/origin/$ref|$head" }
            }
        }
        'push' {
            if ($args -notcontains "--force-with-lease=refs/heads/fix:$head" -or $args[-1] -ne ':refs/heads/fix') {
                throw 'Deleted an in-use branch or lost the exact lease'
            }
            if ($stale) { $global:LASTEXITCODE = 1 }
        }
        default { throw "Unexpected Git command: $args" }
    }
}

Push-Location
try {
    $scripts = New-Item -Type Directory -Path (Join-Path $temp scripts) -Force
    $scriptPath = Join-Path $scripts.FullName 'post-release-cleanup.ps1'
    Copy-Item (Join-Path $PSScriptRoot '../../scripts/post-release-cleanup.ps1') $scriptPath
    $env:PATH = ''
    $newHead = $head
    $newBase = 'master'
    $stale = $false
    & $scriptPath
    if ($events -match '^(git (push|fetch|update-ref|worktree (remove|prune))|gh pr close)') {
        throw 'Preview modified state'
    }
    $events.Clear()
    & $scriptPath -Apply
    if (-not ($events -match '^gh pr close 1 ') -or -not ($events -match '^git push ')) {
        throw 'Redundant changes were missed'
    }
    foreach ($case in 'base','head','stale') {
        $events.Clear()
        $newHead = if ($case -eq 'head') { $master } else { $head }
        $newBase = if ($case -eq 'base') { 'other' } else { 'master' }
        $stale = $case -eq 'stale'
        try {
            & $scriptPath -Apply
            throw 'Concurrent change was ignored'
        } catch {
            if ($stale) {
                if ($_ -notmatch 'deleting remote branch fix failed') { throw }
            } elseif ($_ -notmatch 'PR changed' -or ($events -match '^gh pr close')) { throw }
        }
    }
    Write-Output 'Post-release cleanup fixtures passed.'
} finally {
    $env:PATH = $originalPath
    Pop-Location
    Remove-Item -LiteralPath $temp -Recurse -Force
}
exit 0
