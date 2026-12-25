---
name: source-command-release
description: Build, verify, publish, and clean up Suflyor RC or stable releases under the repository-wide release policy.
---

# Suflyor release

Use this repository instruction whenever any agent prepares or publishes a
Suflyor release. `AGENTS.md` remains authoritative.

## 1. Version and gate

Update both `slint-experiment/Cargo.toml` and
`scripts/slint-installer.nsi` (`PRODUCT_VERSION`) to the same SemVer. RCs use
`X.Y.Z-rc.N`.

Run `powershell scripts/git-gate-native.ps1 manual` on `windows-worker` (Targeted
tier for an RC; a version-only bump does not force Full). Stable releases always
require `powershell scripts/ci.ps1` on `windows-worker` and
`bash scripts/git-gate-macos.sh --full` on `mac-worker`. GitHub Actions CI is
supporting evidence only and does not replace required physical-worker or live
UI checks (see root `AGENTS.md`). Never build or test on the owner's
workstation when it is not an authorized test host.

For changed UI, complete `.agents/skills/slint-mcp-ui-audit/SKILL.md`. Build all three platform packages from the same exact commit SHA:
- Windows installer (`suflyor-slint-setup.exe`) via `powershell scripts/build-slint-release.ps1 -Installer` or `.github/workflows/package-windows.yml`.
- macOS Apple Silicon DMG (`Suflyor-<ver>-macos-arm64.dmg`) via `bash slint-experiment/scripts/build-macos-dmg.sh`.
- Omarchy/Wayland Linux x86_64 archive (`suflyor-<ver>-omarchy-linux-x86_64.tar.zst`) via `bash scripts/build-omarchy-package.sh` or `.github/workflows/omarchy-plugin.yml` (`package-omarchy` job).

Record every asset's SHA-256, byte size, embedded version, `SHA256SUMS.txt`, `BUILD.json`, and required runtime evidence.

## 2. Publish policy

- **RC prerelease:** standing owner authorization applies. When its selected
  gate and evidence are green, publish the next RC without asking again.
  Verify the exact tag, prerelease flag, and all three platform assets
  (Windows EXE, macOS DMG, Omarchy `.tar.zst`) plus `SHA256SUMS.txt` and
  `BUILD.json`; do not mark it Latest.
- **Stable release:** show the evidence and stop until the owner explicitly
  authorizes that stable version with `релизь`. Never infer stable approval
  from RC authorization.

Commit only intended paths on a `codex/<task>` branch, use a PR, and never push
a release directly from `master`.

## 3. Mandatory finish hook

Publishing is not complete until both commands succeed:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/post-release-cleanup.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/post-release-cleanup.ps1 -Apply
```

Verify afterward that no redundant (already-merged) PR remains open, unrelated
open PRs stay untouched, merged remote branches are gone, only the newest
published prerelease is retained, dirty/unproven work remains untouched, and
inactive rebuildable targets were removed. GitHub repository setting
`delete_branch_on_merge` must remain enabled. Include the cleanup result and
every deliberately preserved item in the release summary.
