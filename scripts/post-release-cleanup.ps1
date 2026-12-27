# Agent-agnostic post-release cleanup. Preview is the default; pass -Apply only
# after reading the plan. Stable releases and draft releases are untouched.
param(
    [switch]$Apply,
    [ValidateRange(1, 20)]
    [int]$KeepPrerelease = 1,
    # A product-specific prerelease must not clean another platform's releases or PRs.
    [string]$ReleasePrefix = ''
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
$mode = if ($Apply) { 'apply' } else { 'preview' }
$repo = (& gh.exe repo view --json nameWithOwner --jq .nameWithOwner).Trim()
if ($LASTEXITCODE -ne 0 -or -not $repo) { throw 'gh repository/auth lookup failed' }

function Say([string]$Action, [string]$Target) {
    Write-Host "[release-cleanup:$mode] $Action $Target"
}

function Assert-LastExit([string]$Operation) {
    if ($LASTEXITCODE -ne 0) { throw "$Operation failed" }
}

function Git-IsAncestor([string]$Commit) {
    if ($Commit -notmatch '^[0-9a-f]{40}$') { return $false }
    & git.exe merge-base --is-ancestor $Commit $masterRef 2>$null
    if ($LASTEXITCODE -le 1 -or $Apply) { return $LASTEXITCODE -eq 0 }
    # A preview may see commits absent locally. Check the advertised snapshot
    # without fetching into this checkout. Unprovable ancestry means keep.
    $ancestor = & gh.exe api "repos/$repo/compare/$Commit...$masterRef" --jq '.merge_base_commit.sha' 2>$null
    return $LASTEXITCODE -eq 0 -and $ancestor -ceq $Commit
}

function Read-Worktrees {
    $items = [System.Collections.Generic.List[object]]::new()
    $current = @{}
    foreach ($line in @(& git.exe worktree list --porcelain)) {
        if (-not $line) {
            if ($current.path) { $items.Add([pscustomobject]$current) }
            $current = @{}
            continue
        }
        if ($line -match '^worktree (.+)$') { $current.path = $Matches[1] }
        elseif ($line -match '^HEAD ([0-9a-f]{40})$') { $current.head = $Matches[1] }
        elseif ($line -match '^branch refs/heads/(.+)$') { $current.branch = $Matches[1] }
        elseif ($line -match '^locked(?: |$)') { $current.locked = $true }
    }
    Assert-LastExit 'listing worktrees'
    if ($current.path) { $items.Add([pscustomobject]$current) }
    return $items
}

function Remove-OldPrereleases([string]$Prefix = '') {
    $releases = @((& gh.exe release list --repo $repo --limit 200 --json 'tagName,isPrerelease,isDraft,publishedAt' | ConvertFrom-Json) |
        Where-Object { $_ -and $_.tagName })
    Assert-LastExit 'GitHub release list'
    $prereleases = @($releases | Where-Object {
        # Installed releases fetch pinned voice assets long after a new RC ships.
        $_.isPrerelease -and -not $_.isDraft -and $_.tagName -notlike 'tts-nini-work-v*' -and
        (($Prefix -and ([string]$_.tagName).StartsWith($Prefix, [StringComparison]::Ordinal)) -or
            (-not $Prefix -and $_.tagName -match '^v[0-9]+[.][0-9]+[.][0-9]+-'))
    } | Sort-Object { [DateTime]$_.publishedAt } -Descending)
    for ($i = $KeepPrerelease; $i -lt $prereleases.Count; $i++) {
        $tag = $prereleases[$i].tagName
        Say 'DELETE old prerelease and tag' $tag
        if ($Apply) {
            & gh.exe release delete $tag --repo $repo --cleanup-tag --yes
            Assert-LastExit "deleting release $tag"
        }
    }
}

& gh.exe auth status *> $null
if ($LASTEXITCODE -ne 0) { throw 'gh is not authenticated' }
if ($ReleasePrefix) {
    Remove-OldPrereleases $ReleasePrefix
    Write-Host "[release-cleanup:$mode] complete (release family: $ReleasePrefix)"
    exit 0
}
if ($Apply -and (Get-Process cargo, rustc -ErrorAction SilentlyContinue)) {
    throw 'Build in progress. Retry cleanup after it finishes.'
}
$masterRef = 'origin/master'
if ($Apply) {
    & git.exe fetch origin --prune
    Assert-LastExit 'git fetch'
}
else {
    # Preview must leave tracking branches and FETCH_HEAD intact.
    $advertised = @(& git.exe ls-remote --heads origin)
    Assert-LastExit 'reading remote branches'
    $masterRef = $null
    $remoteRefs = @(foreach ($line in $advertised) {
        if ($line -cmatch '^([0-9a-f]{40})\s+refs/heads/(.+)$') {
            if ($Matches[2] -ceq 'master') { $masterRef = $Matches[1] }
            "refs/remotes/origin/$($Matches[2])|$($Matches[1])"
        }
    })
    if (-not $masterRef) { throw 'origin did not advertise master' }
}

$deleteBranchOnMerge = (& gh.exe api "repos/$repo" --jq '.delete_branch_on_merge').Trim()
Assert-LastExit 'GitHub repository settings lookup'
if ($deleteBranchOnMerge -ne 'true') {
    Say 'ENABLE GitHub delete_branch_on_merge' $repo
    if ($Apply) {
        & gh.exe api --method PATCH "repos/$repo" -F delete_branch_on_merge=true *> $null
        Assert-LastExit 'enabling delete_branch_on_merge'
    }
}

# Close only a PR whose exact head SHA is already contained in origin/master.
# Never auto-merge open PRs during post-release cleanup: unrelated green PRs
# (such as Dependabot or parallel feature work) must stay open for explicit review.
$openPrs = @((& gh.exe pr list --repo $repo --state open --limit 1000 --json number,isDraft,headRefOid,headRefName,baseRefName,isCrossRepository | ConvertFrom-Json) |
    Where-Object { $_ -and $_.headRefOid })
Assert-LastExit 'listing open pull requests'
if ($openPrs.Count -ge 1000) { throw 'Open PR list may be incomplete' }
$inUse = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($pr in $openPrs) {
    if ($pr.baseRefName -ceq 'master' -and (Git-IsAncestor $pr.headRefOid)) {
        Say 'CLOSE redundant PR' "#$($pr.number) $($pr.headRefName)"
        if ($Apply) {
            $current = & gh.exe pr view $pr.number --repo $repo --json headRefOid,baseRefName | ConvertFrom-Json
            Assert-LastExit 'rechecking redundant PR head and base'
            if ($current.headRefOid -cne $pr.headRefOid -or $current.baseRefName -cne 'master') {
                throw 'PR changed during cleanup'
            }
            & gh.exe pr close $pr.number --repo $repo
            Assert-LastExit "closing PR #$($pr.number)"
        }
        continue
    }
    [void]$inUse.Add([string]$pr.baseRefName)
    if ($pr.isCrossRepository -eq $false) { [void]$inUse.Add([string]$pr.headRefName) }
    Say 'KEEP open PR (different base or unmerged head)' "#$($pr.number) $($pr.headRefName)"
}

if ($Apply) {
    & git.exe fetch origin --prune
    if ($LASTEXITCODE -ne 0) { throw 'post-merge fetch failed' }
}

# Keep independent plugin and model releases. Only the main application's
# prereleases compete for the same retention slots.
Remove-OldPrereleases

$allPrs = @((& gh.exe pr list --repo $repo --state all --limit 500 --json number,state,mergedAt,baseRefName,headRefName,headRefOid,isCrossRepository | ConvertFrom-Json) |
    Where-Object { $_ -and $_.headRefOid })
Assert-LastExit 'listing merged pull requests'
$mergedExact = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($pr in $allPrs) {
    if ($pr.mergedAt -and $pr.baseRefName -ceq 'master' -and $pr.isCrossRepository -eq $false) {
        [void]$mergedExact.Add("$($pr.headRefName)|$($pr.headRefOid)")
    }
}

# Delete legacy remote branches only with proof: exact ancestry in master or an
# exact head SHA recorded on a merged PR. GitHub's delete_branch_on_merge repo
# setting handles new PR branches automatically.
if ($Apply) {
    $remoteRefs = @(& git.exe for-each-ref --format='%(refname)|%(objectname)' refs/remotes/origin/)
    Assert-LastExit 'listing remote branches'
}
foreach ($line in $remoteRefs) {
    if ($line -notmatch '^refs/remotes/origin/(.+)\|([0-9a-f]{40})$') { continue }
    $branch = $Matches[1]
    $sha = $Matches[2]
    if ($branch -in @('HEAD', 'master')) { continue }
    if ($inUse.Contains($branch)) {
        Say 'KEEP branch used by an open PR' $branch
        continue
    }
    $safe = (Git-IsAncestor $sha) -or $mergedExact.Contains("$branch|$sha")
    if (-not $safe) {
        Say 'KEEP unproven remote branch' $branch
        continue
    }
    Say 'DELETE merged remote branch' $branch
    if ($Apply) {
        & git.exe push --no-verify "--force-with-lease=refs/heads/${branch}:$sha" origin ":refs/heads/$branch"
        Assert-LastExit "deleting remote branch $branch"
    }
}

$worktrees = @(Read-Worktrees)
if ($worktrees.Count -eq 0) { throw 'git returned no worktrees' }
$primary = [IO.Path]::GetFullPath($worktrees[0].path).TrimEnd('\')
$currentRoot = [IO.Path]::GetFullPath($root).TrimEnd('\')
# Git removes ignored build outputs together with a clean, completed
# worktree. Never recursively delete targets from dirty or unproven trees.

foreach ($wt in $worktrees) {
    $path = [IO.Path]::GetFullPath($wt.path).TrimEnd('\')
    if ($path -eq $primary -or $path -eq $currentRoot) {
        Say 'KEEP active/primary worktree' $path
        continue
    }
    if ($wt.locked -or ($wt.branch -and $inUse.Contains([string]$wt.branch))) {
        Say 'KEEP locked or in-use worktree' $path
        continue
    }
    if (-not (Test-Path -LiteralPath $path -PathType Container)) {
        Say 'PRUNE missing worktree registration' $path
        continue
    }
    $dirty = @(& git.exe --no-optional-locks -C $path status --porcelain=v1 --untracked-files=all)
    Assert-LastExit 'checking inactive worktree'
    $safe = Git-IsAncestor $wt.head
    if ($safe -and $dirty.Count -eq 0) {
        Say 'REMOVE clean completed worktree' $path
        if ($Apply) {
            & git.exe worktree remove $path
            Assert-LastExit "removing worktree $path"
        }
    }
    else {
        $reason = if ($dirty.Count -gt 0) { 'dirty/untracked' } else { 'unmerged/unproven' }
        Say "KEEP $reason worktree" $path
    }
}

if ($Apply) {
    & git.exe worktree prune
    Assert-LastExit 'pruning worktrees'
}

$checkedOut = @{}
foreach ($wt in @(Read-Worktrees)) {
    if ($wt.branch) { $checkedOut[[string]$wt.branch] = $true }
}
$localRefs = @(& git.exe for-each-ref --format='%(refname:strip=2)|%(objectname)' refs/heads/)
Assert-LastExit 'listing local branches'
foreach ($line in $localRefs) {
    if ($line -notmatch '^(.+)\|([0-9a-f]{40})$') { continue }
    $branch = $Matches[1]
    $sha = $Matches[2]
    if ($branch -eq 'master' -or $checkedOut.ContainsKey($branch) -or $inUse.Contains($branch)) { continue }
    $safe = (Git-IsAncestor $sha) -or $mergedExact.Contains("$branch|$sha")
    if (-not $safe) {
        Say 'KEEP unproven local branch' $branch
        continue
    }
    Say 'DELETE completed local branch' $branch
    if ($Apply) {
        & git.exe update-ref -d "refs/heads/$branch" $sha
        Assert-LastExit "deleting local branch $branch"
    }
}

Write-Host "[release-cleanup:$mode] complete"
exit 0
