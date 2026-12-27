# Suflyor agent instructions

Suflyor is a native meeting/interview assistant built with Rust and Slint. The
production code supports Windows and an active macOS port. The Omarchy/Wayland
Linux port follows `docs/goal-omarchy-port.md` and ships its plugin archive in
releases alongside Windows and macOS, though Linux remains an experimental port
outside the primary Windows/macOS product SLA. This repository has five
standalone crates and no root Cargo workspace.

This file applies to agents working through T3 Code and DeepSeek Harness (DSH).
System, developer, direct user, and global agent instructions remain higher
priority. Within repository instructions, more specific
`AGENTS.md` files apply inside their directories and the nearest file wins.

## Coordination and workers

- Use the active harness to inspect the repository, edit, coordinate workers
  and collect evidence. In DSH, coordinate from `harness-test`.
- Do not turn `harness-test` into a Windows/macOS builder and do not install
  platform SDKs there. Native compilation, tests, installers, and live UI QA run
  on homelab workers.
- Before any homelab, remote-worker, Tailscale, VM, build, or recovery action,
  load and follow the global `homelab` skill. The canonical infrastructure docs
  live outside this repository in `/var/lib/dsh/Project/homelab-infra-docs/`.
- Use trusted SSH aliases, not embedded IP addresses:
  - `windows-worker` / `windows-brat`: Windows Rust builds, native gate,
    installer, Windows runtime and Slint MCP QA.
  - `mac-worker` / `mac-mini`: macOS Rust/Swift builds, package checks, and
    physical macOS QA.
  - `linux-worker` / `debian-xfce`: Git/Python-only support tasks. It currently
    has no Rust toolchain; do not provision one as part of an unrelated task.
  - `omarchy-test` / `omarchy-worker`: experimental Linux/Hyprland builds and
    Wayland UI checks using its existing Rust toolchain.
- Remote builds use an immutable candidate commit: commit on the task branch,
  make the worker fetch and check out that exact SHA in its own clean checkout,
  then record the SHA, command, exit code, and artifact/evidence path. Never
  build from a shared mutable source directory or claim that a different SHA
  verifies the current change.
- Before Windows work, read `docs/winbrat-recovery.md`. A lost SSH session is not
  proof that a job failed: inspect its task, log, and exit marker before retrying.
- Read-only documentation checks such as `git diff --cached --check` may run on
  the DSH control plane. Cargo, native packaging, and live application checks do
  not.

## Start every task here

1. Run `git status --short --branch` and inspect recent `git log`; do not trust a
   handoff document over the actual checkout.
2. Read this file and every nested `AGENTS.md` governing the files to change.
3. Read a referenced `docs/goal-*.md` charter when one exists. Treat
   `docs/CODEX_HANDOFF.md` as an in-flight handoff for the branch/worktree it
   names, not as a universal description of `master`.
4. Keep scope narrow. Do not overwrite, stage, revert, or clean unrelated work.
5. Use `search-first` for new capabilities, dependencies, integrations,
   reusable utilities and architecture.
   For non-trivial implementation, present the `sdd` Micro-Spec. A direct
   implementation request covers routine decisions within that scope.
   Respect requests to discuss or review a plan before making changes.
6. Follow the owner's worker and model choices. The lead owns integration,
   verification and final acceptance.

## Project map

- `slint-experiment/`: `overlay-host`, Slint UI, host orchestration, native
  Windows/macOS adapters, translations, assets, and integration guards.
- `overlay-backend/`: UI-free domain crate: AI, audio, STT, config, journal,
  SQLite persistence, KB/RAG, personal memory, installers, and sidecar control.
- `suflyor-tts/`: Piper read-aloud and diarization sidecar. Links sherpa-onnx
  only and remains a separate process.
- `suflyor-teratts/`: experimental TeraTTSv2 sidecar. Links ONNX Runtime through
  `ort` only; model assets download on demand and are not bundled.
- `suflyor-wsola/`: pitch-preserving time-stretch helper used by playback.
- `scripts/`: gate, build, installer, release, maintenance, and QA tooling.
- `.github/`: CI, security, packaging, and release-document automation.
- `.agents/skills/`: project-owned DSH procedures. Load a matching skill rather
  than copying its procedure into task prompts.
- `docs/`: current architecture and operational docs plus historical plans and
  evidence. Read `docs/AGENTS.md` before changing them.
- `experiments/`: non-production feasibility spikes; never import them into a
  production crate.

The thin binary entrypoint is `slint-experiment/src/bin/overlay_host.rs`. The
canonical shared Windows/macOS runtime root is
`slint-experiment/src/bin/overlay_host_windows.rs`; host subsystems live in the
`slint-experiment/src/bin/overlay_host/` directory.

## Sources of truth

For factual claims about the implementation, use the narrowest executable
source before prose; code does not override higher-priority instructions:

1. Current code, manifests, migrations, tests, and gate scripts.
2. This root file and the nearest nested `AGENTS.md`.
3. Active task charter and exact-SHA verification evidence.
4. Architecture/status documents explicitly marked current.
5. Historical plans, audits, and release evidence only for provenance.

`CLAUDE.md` is legacy tool-specific context. It may contain useful history, but
it is not the DSH operating contract and must not override current code,
`AGENTS.md`, or direct instructions. If a lasting rule changes, update the
relevant `AGENTS.md`; do not maintain two competing copies.

## Verification routing

The diff classifier is `scripts/git-gate-native.ps1`. Run it on
`windows-worker` against the exact candidate SHA for Windows-targeted work.

- **Docs:** Markdown/HTML/text-only changes. Before commit run
  `git diff --cached --check`; after commit use `git show --check <SHA>`. No
  Cargo build. The compiled KB inputs `overlay-backend/knowledge/glossary.md`,
  `commands.md`, and `patterns.md` require backend checks; a local
  `knowledge/AGENTS.md` edit remains documentation. GitHub's separate fast-path
  classifier also treats paths under `docs/` as docs-only.
- **Targeted:** every normal development change and every prerelease, including
  multi-crate and cross-cutting work. Run fast fmt/compile/tests without Clippy:
  Slint uses overlay-host check, lib/bin unit tests and shared static guards;
  other affected crates run their tests. Keep required live checks.
- **Full:** only when the owner requests a specific stable release. Invoke
  `scripts/git-gate-native.ps1 ... -Full` / `scripts/ci.ps1` explicitly and run
  the stable release's required platform gates. Never auto-promote a normal
  change or an RC/prerelease to Full based on diff size or path.
- Set `CARGO_INCREMENTAL=0`; gate scripts already do this. Inspect free space
  before heavy builds and follow homelab cache-hygiene rules. Do not clean
  caches or targets merely to be tidy.
- **Hard mac-worker memory rule (16 GiB):** before any Cargo/Swift build or gate,
  verify that no other Cargo, Rust, Swift, Suflyor host, or local-model process is
  active and that `memory_pressure` reports at least 40% system-wide free memory.
  Always use `CARGO_BUILD_JOBS=2` and `RUST_TEST_THREADS=2`; never raise either
  limit on this worker. The macOS gate enforces the same preflight. If macOS
  shows a memory-pressure/Force Quit warning, stop the owned build immediately,
  verify its processes exited, and report the interrupted gate; never close
  unrelated user applications to make room.
- GitHub Actions is independent supporting evidence, not a substitute for a
  required physical-worker or live UI check.

### Visible UI changes

For any `.slint` edit or Rust change that affects visible UI, load and follow
`slint-mcp-ui-audit`; it is the procedural source of truth. Non-negotiable
acceptance evidence is the exact candidate SHA, matching before/after captures,
and functional hotkey dispatch where required. A green compile or registration
log is not visual or functional acceptance.

## Repository-wide invariants

- Production Rust denies `clippy::unwrap_used`, `expect_used`, and `panic`.
  Test modules and integration tests may add the documented local allow.
- User-facing `.slint` strings are English `@tr("...")` source strings with an
  exact Russian `msgid`/`msgstr` pair in
  `slint-experiment/translations/ru/LC_MESSAGES/slint-replay.po`.
- A hardcoded Cyrillic literal without `@tr()` does not translate. Treat it as a bug.
- Avoid rare Unicode/emoji in UI text because Skia may render tofu. Use ASCII or
  the SVG icon set. New stroke icons use a 16x16 viewBox and stroke width 1.6.
- The Settings window is reused. Every transient `*-status`/`*-result` property
  must be reset by `populate_token_status`; never show optimistic success before
  an asynchronous operation confirms it.
- `suflyor-tts` and `suflyor-teratts` remain separate processes. Never combine
  their ONNX runtimes with each other or with in-process STT.
- Version metadata lives in both `slint-experiment/Cargo.toml` and
  `scripts/slint-installer.nsi` (`PRODUCT_VERSION`). Keep them synchronized.
- Committed lockfiles: `slint-experiment/Cargo.lock`, `suflyor-tts/Cargo.lock`,
  `suflyor-teratts/Cargo.lock`, `suflyor-wsola/Cargo.lock` and the two under
  `experiments/`. `overlay-backend/Cargo.lock` is ignored.

## Security and privacy

- Never print or commit `%APPDATA%\suflyor\config.json`, credentials, tokens,
  private transcripts, personal prep notes, or `nini-context-backup.txt`.
- `config.json` holds live `groq_api_key` and `ai_bearer` values. Never write them
  into journal entries, logs or chat.
- Resolve the AI endpoint with `cfg.ai_endpoint(false)`, which picks local or cloud
  by the provider setting. The raw `ai_base_url` field is always the cloud bridge.
- Keep screenshot-visible errors generic. Redact local paths, usernames, URLs,
  hostnames, and LAN addresses from logs, diagnostics, docs, and evidence.
- Do not bypass SSH host-key checking or weaken platform security/TCC controls.
- Do not touch `.claude/**` or `.codex/**` unless the task explicitly owns those
  files.

## Git and delivery

- Work on `codex/<short-task-name>`; one task, one branch, one coherent change.
  Never push directly to `master`.
- A request to implement a change includes merging its task-owned PR. Once
  the required project checks and GitHub checks pass and review concerns
  are resolved, merge it without asking for another confirmation. Verify
  the current base and head, pin the merge to the tested head and check the
  resulting tree. If the base changes, verify the new integration first.
- Honor requests to stop at a draft, review or PR. Leave unrelated PRs alone.
  For independent ready PRs, merge the one requiring platform builds before
  a docs-only PR to avoid repeating the longer checks.
- Enable `.githooks` in native worker/developer clones that provide
  `powershell.exe`. Do not enable the Windows-only hook in the Linux DSH
  control-plane checkout.
- Use `--no-verify` on the control plane only when the selected native gate
  moves to a worker testing that exact SHA or for a docs-only commit after
  `git diff --cached --check`. Push only the task branch.
  For ordinary changes, collect the required local and worker evidence before
  opening a PR. Release candidates may start with a draft as described below.
- Commit only task-owned, verified files. In the final summary state what
  changed, exact verification evidence, and what was not run.

### Preparing a release while the owner is away

1. For a requested RC or stable release, freeze the version and candidate SHA.
   Push the task branch and open or reuse one **draft PR** immediately. Start
   GitHub checks, independent native gates and package builds in parallel.
   Dispatch the separate Windows and Omarchy packaging workflows when used.
   Verify the SHA on the workers and package runs. Match GitHub PR checks
   to the current head and base, allowing GitHub's temporary merge commit.
   Avoid dispatching a duplicate of the PR checks.
   Prepare release notes and checksums while other work runs.
2. Run each live check as soon as its matching build is available. Respect
   worker leases and memory limits. Serialize builds on the same Mac.
   Windows and Omarchy share one VM pool. Group work by VM, save the
   evidence and release the active lease before waiting for the other VM.
   Their GitHub packaging jobs can run concurrently.
3. Continue without waiting for routine confirmations. On resume, check the
   PR, running jobs, exit markers and artifacts before repeating an action.
   Diagnose failures. Retry interrupted work or transient failures on the
   same SHA once the cause clears. For a code fix, return the PR to draft if
   needed, push a new candidate to the same PR and verify it afresh.
   Never carry test results or packages across candidate SHAs.
4. Keep the PR in draft until the required checks, packages and live evidence
   pass. Pending, cancelled, failed or unexpectedly skipped checks block
   readiness. Recheck the PR head and base before marking it ready and again
   before merging. If the base changed, verify the new integration before
   proceeding. Pin the merge to the verified head SHA. Check
   the merged tree against the tested tree before publishing.
5. Use existing owner approvals only within their stated scope. If a decision
   is missing, finish independent work and report the precise remaining step,
   candidate SHA, PR and evidence. Leave the work resumable and free up idle
   workers. Never treat the owner's absence as consent.

Aim for 15–20 minutes from the first frozen candidate to verified public
downloads. Include queues, retries and approval waits. Report the waits,
the time to downloads and the total through cleanup. Never skip a check to
meet the target.

### Release authorization

Follow the `source-command-release` skill. Merge verified release PRs under
the delivery rules above. Publishing a stable release still requires explicit
authorization for that version.

- **Packages:** every release (RC or stable) builds and verifies all three
  platform packages from the same exact commit SHA — Windows NSIS installer,
  macOS arm64 DMG, and Omarchy Linux x86_64 archive — plus `SHA256SUMS.txt`
  and `BUILD.json`.
- **RC prerelease:** standing owner authorization applies once the selected
  Targeted gate, required physical-worker/UI evidence, and all three packages
  are green. Never mark an RC as Latest.
- **Stable release:** requires Full gate (`scripts/ci.ps1` on Windows and
  `scripts/git-gate-macos.sh --full` on macOS), all three packages from the
  exact candidate SHA, live evidence, and explicit owner authorization
  (`релизь`) for that specific version after presenting the evidence.
- **Finish hook:** publishing is not complete until
  `scripts/post-release-cleanup.ps1` completes both preview and `-Apply`
  phases. Cleanup closes only redundant PRs already in `origin/master` and
  never auto-merges unrelated open PRs.
