# Release Verification Methodology

**Established 2026-05-26 after a release shipped a P0 bug the user caught
on first launch** (built + committed + tagged + pushed WITHOUT running the
binary once). Tests + clippy are necessary but NOT sufficient — some bugs
only manifest at runtime.

> **Authoritative policy:** Release authorization, package list, gate tiers
> (Docs / Targeted / Full), and worker assignments are defined in root
> `AGENTS.md` and executed via `.agents/skills/source-command-release/SKILL.md`.
> This checklist summarizes the practical runtime verification steps.

---

## Gate 1 — Static checks on dedicated workers

All five standalone crates (`slint-experiment`, `overlay-backend`,
`suflyor-tts`, `suflyor-teratts`, `suflyor-wsola`) are verified on dedicated
homelab workers against the exact candidate commit SHA (GitHub Actions CI is
supporting evidence only):

- **RC prerelease (Targeted tier):**
  - Windows (`windows-worker`): `powershell scripts/git-gate-native.ps1 manual`
  - macOS (`mac-worker`): `bash scripts/git-gate-macos.sh`
- **Stable release (Full tier):**
  - Windows (`windows-worker`): `powershell scripts/ci.ps1` (all 5 crates, fmt + clippy `-D warnings` + full tests)
  - macOS (`mac-worker`): `bash scripts/git-gate-macos.sh --full` (with `CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2`, >= 40% free memory)

Exit 0. **Fail:** fix, push a new candidate commit, and rerun before going further.

---

## Gate 2 — Build all three release packages from the exact SHA

Every release ships all three packages built from the same commit SHA plus
`SHA256SUMS.txt` and `BUILD.json`:

- **Windows:** `powershell scripts/build-slint-release.ps1 -Installer` →
  `slint-experiment/target/release/bundle/suflyor-slint-setup.exe`
- **macOS (arm64):** `bash slint-experiment/scripts/build-macos-dmg.sh` →
  `slint-experiment/target/bundle/Suflyor-<ver>-macos-arm64.dmg`
- **Omarchy / Linux x86_64:** `bash scripts/build-omarchy-package.sh` →
  `suflyor-<ver>-omarchy-linux-x86_64.tar.zst`

---

## Gate 3 — Install on dedicated test workers

Run installer/package smoke on dedicated homelab workers (`windows-worker`,
`mac-worker`, `omarchy-test`) — never use the owner's workstation as an ad-hoc
test host unless explicitly authorized. On Windows the user-level installer
targets `%LOCALAPPDATA%\suflyor-slint\`. Quit any running instance first via
`powershell scripts/stop-installed-suflyor.ps1`.

---

## Gate 4 — Smoke test (visual + Slint MCP UI audit)

For any visible UI change, follow `.agents/skills/slint-mcp-ui-audit/SKILL.md`.
Verify on live windows (RU and EN):

1. Overlay bar appears at a sane position + size; right edge ≤ screen width, left ≥ 0.
2. Status pill + chips render; no missing-glyph boxes or clipped text.
3. Wait ~5 s, inspect again — dimensions stable (no resize loop / flicker).

**Fail:** broken — do NOT publish.

---

## Gate 5 — Feature-specific verification

Exercise whatever changed:
- **Settings:** open ⚙, navigate tabs, toggle + Save + reopen → value persists.
- **Hotkeys:** global shortcuts (F3 / F4 / F6 / F7 / F8 / F9 / PTT / read-aloud) dispatch cleanly.
- **Tiles:** spawn, drag, pin, close, and 16-tile cap eviction work cleanly.
- **Push-to-record / TTS:** hold PTT or read selection → expected output and clean fallback.

---

## Gate 6 — Quit cleanly

Quit via tray/bar/IPC. Verify zero orphan processes remain (`overlay-host`,
`suflyor-tts`, `suflyor-teratts`, and managed local servers).

---

## After all gates pass

Follow root `AGENTS.md` and `.agents/skills/source-command-release/SKILL.md`:

- Work on a `codex/<task>` branch, push that branch, and open a PR against
  `master`. Direct pushes to `master` are forbidden.
- **RC prereleases** have standing owner authorization once Targeted gate,
  packages, and required live evidence are green.
- **Stable releases** require presenting exact-SHA verification evidence and
  waiting for explicit owner authorization (`релизь`) for that specific version.
- Run `scripts/post-release-cleanup.ps1` (preview then `-Apply`) to finish
  publication; cleanup never auto-merges unrelated open PRs.

## What this does NOT catch

- Live third-party cloud provider outages or real-meeting acoustics — monitor user feedback and run dedicated live fixtures when changing audio/AI paths.
