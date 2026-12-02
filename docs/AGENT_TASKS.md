# Agent task queue

Self-contained tasks for delegated agents (Codex etc.). Rules of engagement:
AGENTS.md (read it first). One task = one `codex/<name>` branch = one session.
Definition of done for EVERY task: the docs/targeted gate selected by
`scripts/git-gate-native.ps1` is green, plus the task's own acceptance bullets.
Full `scripts/ci.ps1` is reserved for publishing an owner-authorized stable
release, never normal development or a prerelease. Do NOT publish a stable
release, push a stable tag, or merge to master unless the task says so.

Status legend: [ ] open · [~] claimed (write your agent/branch) · [x] done.

---

## [~] Qualify the native gate classifier from PR #314

**Claimed:** `codex/native-gate-pr314`. Preserve the PR history without reverting
newer CI guards. The three Markdown files embedded by `kb.rs` require backend
checks, including when renamed; ordinary crate documentation must not run Cargo.
Check staged docs, each embedded input, a rename and a mixed diff using a
disposable Git repository and the actual Windows gate before merge.

## [x] Upgrade Slint to 1.19.1

**Claimed** by Codex on `codex/update-slint-stable`, based on
`f73a365ffeba0fc2c2d32e4998fef26387e8c733`.
The owner requested the latest stable Slint and assigned this migration a
separate worktree.

**Verdict: Extend** — [Slint 1.19.1](https://crates.io/crates/slint/1.19.1)
is the highest non-yanked stable version in the crates.io index on 2026-12-01.
The upstream [v1.19.1 tag](https://github.com/slint-ui/slint/releases/tag/v1.19.1)
resolves to `5d235f5fbf237c74d18c1c6af4dd1821fe46acd0`. The published core
still requires Chrono, so rebase the existing Jiff patch on the published
source. The release requires Rust 1.95 and the pinned product CI uses 1.97.1.

**Scope** includes the host runtime, build and test dependencies, the remote
schema compiler and generated schema if its output changes, both macOS
experiment manifests, and affected tracked locks. Preserve the existing
calendar compatibility contract, product features, and dependency admission
policy. Keep unrelated updates, audit work, releases and merges outside
this task.

**Verification** requires worker-generated locks and a coherent 1.19.1 Slint
graph, the targeted Windows gate on the exact candidate, the macOS host
and experiment checks after preflight, and a schema generator comparison.
Check calendar tests, the vendor no_std compilation, dependency admission,
and live baseline/candidate Slint MCP coverage on Windows including
keyboard dispatch. For D-018, reach the last AI providers control using
Windows mouse-wheel input and activate it with a native click on both versions.
Keep newer Slint versions out of automated updates until they are qualified
together with the vendored core. Record missing evidence before deciding PR
readiness.

**Delivered:** PR #359, master `970080952b47de44b74e02e59e68d0ea93a0af2e`.
Candidate `92a645a7d74587beec2c3c367cd9526782da64dc` passed the Windows
targeted gate (386 passed, 2 ignored) and macOS host tests (93 passed, 1
ignored). Windows native input exercised D-018 in English and Russian and all
13 hotkey handlers. Audible TTS pause/resume was not verified without a voice.

## [x] T13 — preserve private Strata logs without changing per-run truncation

**Delivered:** PR #354, master `9945e737921c8a9fcf84ef30674e1467b0fcee7e`.
Complete post-merge CI 46405689502 and security 46405689375 passed on this SHA.
The merge tree equals the independently approved and native-qualified candidate
`374a2adb32875efbcfbd3d57bef85e02e1eed826`: Windows targeted gate and configured
backend Clippy passed (832 tests, three existing ignored); physical macOS backend
tests, fmt, Clippy, host compile seam and all three admission graphs passed
(843 tests, three existing ignored). A synthetic native baseline witness confirms
that File::create retains broad existing modes. Gitleaks reported zero findings.
Source #321 was closed as replaced after master CI passed; its append behavior
and unrelated lock update were omitted. Windows lease177 was released; the
initial scheduler account-mapping issue was resolved before any native build.
No live model or visible UI check was needed, and no private data was read.
Completed evidence is indexed in HISTORY-INDEX.md. No release/production action.

**Claimed:** Codex, branch `codex/strata-log-privacy-20261130`.
**Authorization:** daily bot-PR maintenance, 2026-11-30; Jules-authored source
#321 at `d902672ee4ea014b7339de4ca19e6134c7c6499f` (both commits verified).
**Problem:** setup/server log creation uses ordinary File::create. On Unix it
can create broad-mode logs and retains a pre-existing broad mode. The server
launcher is shared; setup itself is Windows/Linux-only. No Strata inference,
private log, configuration or credential was inspected to establish this finding.
**Scope:** local file-opening correction for both log names: create with mode
0600, restrict the opened handle before truncating and returning a writer, retain
per-run truncation and existing optional-setup/required-server error handling.
No append behavior, path changes, dependency/lock/policy changes, new platform
support, live model setup or human PR edits. Human #313 does not touch strata.rs.
If Unix chmod fails (including an unsupported filesystem), setup continues with
no log and server start fails through its existing error path; old bytes remain.
Keep the pre-existing symlink-follow behavior, using handle-based restriction
without claiming protection from a malicious log path in an untrusted directory.
**Search verdict:** Extend — reuse the existing write_private ordering and TTS
opened-handle restriction pattern in a narrowly scoped Strata log helper.
**Verification:** synthetic tests for fresh/reopened files and shorter new runs,
existing 0644/0664 modes, and injected restriction failure preserving old bytes.
Run exact-candidate Windows targeted gate, affected Clippy, physical macOS
backend tests/compile seams, fmt and admission checks; redacted secret scan,
independent owner-routed review, required PR checks and complete post-merge CI.
No visible UI is changed; no live model or UI audit is required by this log-only
change. Workers must be idle/leased as applicable; do not interrupt release jobs.

## [x] T12 — redact prefixed credential labels in diagnostic exports

**Delivered:** PR #350, master `43b3d3ec903bec947b51e197b4683f0743af5b26`.
Complete post-merge CI 46251598725 and security 46251598721 passed on this SHA.
The merge tree equals the independently approved and native-qualified candidate
`b6175993ac1e1aea18b3a35f5e4f59ff4b847478`: Windows 337 tests and macOS 258 tests
passed, with two existing ignored tests on each platform. Host fmt/compile seams,
affected Clippy, all three admission graphs and the redacted secret scan passed.
A native baseline harness reproduces the missing assignment masking using only
synthetic values. No visible UI changed; live UI checks were not triggered.
Source bot #322 and subset #311 were closed as replaced after master CI passed;
human #313 is untouched. The Windows lease was released and no owned native
build/app processes remain. Completed evidence is indexed in HISTORY-INDEX.md.
No release, deployment or production action.

**Claimed:** Codex, branch `codex/diagnostic-label-redaction-20261129`.
**Authorization:** daily bot-PR maintenance, 2026-11-29; source bot #322 at
`7eb9b18499c7e9f7bf0884f23283bb3177588e8e`, confirmed Jules commit authorship.
**Problem:** current diagnostic filter skips generic bearer/API-key suffixes
inside config field identifiers. Synthetic assigned values for seven existing
credential fields survive in diagnostic text accepted by the log/report exporter.
Human #313 covers only three of those labels and is left untouched.
**Scope:** extend the existing pure `redact_secrets` matcher, requiring an explicit
colon/equal assignment for newly recognized config labels. Preserve whitespace-only
legacy password/API-key/Bearer masking, quoted/case-insensitive handling, empty
values, UTF-8 safety, readable status messages and word boundaries. No dependency,
lockfile, advisory, gate, UI/layout/string, or human-branch edits.
**Search verdict:** Extend — existing labelled-secret matcher — both report and
log exporters already call it; no new library or parser is needed.
**Verification:** synthetic assignment/quote/case/status/legacy regressions through
the actual export redactor; exact-SHA physical Windows targeted host gate and
physical macOS host unit/diagnostic checks, fmt/affected Clippy, security admission,
redacted secret scan, independent owner-routed DeepSeek review, required PR CI,
expected-head merge and complete master CI afterwards. No live config, credentials,
log exports, or application profile are read. No visible UI is changed; live UI
smoke is not a substitute for, or required by, this pure export-filter change.
**Known source-PR issue:** #322 also changes a generic delimiter rule and old
lockfiles; omit those changes because they can weaken legacy password masking
and are unrelated to the missing labels. Confirm behavior with meaningful tests.

## [x] T11 — remove the dependency-admission blockers

**Delivered:** PR #345, master `4e3f53c66f6888c446b70ee2b188b527a3e18f80`.
Complete post-merge CI
46151028388 (attempt 2) and security 46151028411 passed on this SHA.
Windows/macOS native and live UI qualification bound candidate 0f180054; the
merge tree is identical. No production/release action.

**Claimed:** Codex, branch `codex/dependency-admission-20261128`.
**Authorization:** the owner explicitly asked to resolve the reported blocker on
2026-11-28. Deliver the preserved T10 configuration fix together with the narrow
dependency remediation through reviewed PR/merge and post-merge checks.
**Result:** backend and host no longer resolve unmaintained humantime/chrono;
all existing advisory/ban/license/source policy remains unchanged.
**Scope:** retain exact Slint 1.17.1 and STT 0.3.12 / ORT rc12 interfaces. Use
checksum-verified published sources, retain their licenses and provenance, and
document a small Cargo source patch for STT dependency metadata and Slint's
date/calendar implementation. Avoid a framework upgrade, renamed advisory shim,
disabled calendar implementation, or version-only workaround.
**Compatibility:** preserve configuration bytes/path behavior and the T10 tests;
preserve real Gregorian dates, leap/century rules, Sunday-based calendar offsets,
date formatting/parsing and system-local today, including no_std calendar support.
The replacement library's year range and strftime dialect are material unknowns:
resolve them with source inspection and boundary/regression tests before claiming
compatibility. Invalid dates/formats must not introduce production panics.
**Resolved boundary:** Jiff accepts years -9999..9999 rather than Chrono's
extended range. Suflyor has no calendar/date builtin callers; reject outside
that range explicitly and document it in the source patch. Regression tests
cover leap/century rules, aliases, BCE year formatting and the 69/70 pivot.
Reject redundant/mixed date fields rather than accept Jiff's last-writer-wins
parsing. This and other narrower dialect/timezone limits are explicit in PATCHES;
no current product caller depends on those helpers. Independent review must
assess this product compatibility boundary.
**New acceptance findings (2026-11-28):** current audit also reports url 2.5.8
RUSTSEC-2026-0592 in all three graphs; include the upstream 2.5.9 security fix.
Also take only sha2 0.11.1 from bot #342: upstream #922 corrects ARM64
round-constant loads (D-102), directly relevant to native macOS integrity checks.
Its MSRV1.88 fits the existing toolchains; other optional group bumps are deferred.
Strict native macOS Clippy exposes two pre-existing unused platform bindings;
correct cfg/argument use without suppressing checks or changing runtime behavior.
**Verification:** record baseline UI before framework edits; exact-SHA native
Windows/macOS targeted gates and backend/host tests; focused calendar/date tests,
no_std compile seam, fmt/affected Clippy, all three cargo-deny graphs, secret scan,
applicable live Slint MCP before/after and hotkey smoke, independent DeepSeek
review of the complete candidate, required PR checks, expected-head merge and
post-merge main CI. Build only on homelab workers and retain lease/job receipts.
**Accepted evidence:** independent DeepSeek source/manifests/locks approval at
`6af986e689245dbf924758c7a15aba28baf033fa`; final candidate
`0f1800545fec550efd5be1a45f7cfedf1269b3c0` differs only in documentation.
Both physical native targets, all admission graphs and live UI/hotkey smoke passed.
The actual final Windows binary was requalified after its hash changed. Original
profile restored, QA processes stopped and worker lease released. The initial
hosted Linux run received a shutdown signal (143); the targeted retry completed
green with no source/check/policy changes. Completed evidence lives in git;
see HISTORY-INDEX.md under the 2026-11-28 dependency-admission closeout.
**Research:** DeepSeek independently investigated the STT metadata patch; the
lead owns Slint migration, integration and acceptance. No production or release
action, no upstream posting, no foreign working-copy/index changes.

## [x] T10 — make the configuration directory owner-only

**Delivered:** PR #345, master `4e3f53c66f6888c446b70ee2b188b527a3e18f80`.
Complete post-merge CI
46151028388 (attempt 2) and security 46151028411 passed on this SHA.
Windows/macOS native and live UI qualification bound candidate 0f180054; the
merge tree is identical. No production/release action.

**Claimed:** Codex, branch `codex/private-config-directory-20261118`;
scheduled bot maintenance authorizes delivery through merge.
**Problem:** `config_path` uses ordinary directory creation. PR #328's backup
portion was delivered by #344; its remaining config-directory boundary is now
delivered by #345.
**Scope:** wire the existing `ensure_private_dir` into a path-injected config
entrypoint; preserve path resolution, file bytes, Windows behavior and the
helper's existing nonfatal chmod policy. Keep its warning free of local paths.
Human #313 changes helper visibility/tests but does not wire this config caller;
no human branch is changed or duplicated. Dependency remediation is owned by T11.
**Accept:** synthetic production-seam tests cover fresh directories and existing
0755/0777 directories, mode 0700 on Unix, unchanged config/backup bytes and no
creation of config contents. Exact-SHA Windows targeted gate, physical macOS
backend/security checks, independent review under the current owner route and
required CI pass before
expected-head merge; verify main CI afterwards. No live config/secrets are read.
**Delivered with T11:** PR #345 includes the configuration boundary and reviewed
STT/Slint graph remediation, plus the URL advisory and SHA-2 ARM64 repair.
All native/live qualification and complete post-merge CI passed. Source #328 was
closed as replaced after acceptance; the backup portion remains delivered by #344.
No security policy was relaxed and human branches were not changed.

## [x] T9 — preserve corrupt configuration with private permissions

**Delivered:** PR #344, master `1e675d339001287d99d6595220494b21e4079aa8`.
Complete post-merge CI run 44055970606 passed, including macOS; verified on
2026-11-18. Source #340 was closed as superseded.
**Claimed:** Codex, branch `codex/private-config-backup-20261117`; scheduled
bot maintenance authorizes delivery through merge.
**Problem:** a renamed malformed config retains its original POSIX mode. PR
#340 tightens it only after rename and tolerates a permission failure.
**Scope:** use the existing permission helper before rename; if restriction
fails, keep the original intact without creating a permissive backup. Preserve
exact bytes, timestamp naming, Windows behavior and default-load recovery.
Use a narrow injected restriction seam for deterministic failure coverage.
**Accept:** production-entrypoint tests cover fresh/existing 0644 and 0664
fixtures and verbatim backup bytes; a synthetic restriction failure leaves the
original bytes/name intact and creates no backup. Exact-SHA Windows targeted
gate, physical macOS backend tests/security checks, independent Codex review,
required PR checks and post-merge main checks pass. No real config, secret,
dependency, UI, production or release changes.
**Unknowns:** platform verification and worker admission remain to be checked.

## [x] T8 — restrict both new and existing TTS sidecar logs

**Delivered:** PR #343, master `6f4287b07c0da4bbbe14632d99464c86c11345df`.
Complete post-merge CI run 43840996679 passed, including macOS; verified on
2026-11-17. Source #335 was closed as superseded.
**Claimed:** Codex, branch `codex/private-tts-logs-20261116`; authorized by
scheduled bot maintenance on 2026-11-16.
**Problem:** `sidecar_stderr` opens both engine logs using ordinary append mode.
PR #335 fixes new-file creation but leaves pre-existing 0644/0664 logs readable.
**Scope:** use the existing private append helper and restrict the opened file
handle to 0600 on Unix before passing it to a child process. Keep log contents,
append semantics, Windows behavior and the existing null-stderr error fallback.
No UI, dependency, advisory-policy or unrelated bot-journal edits.
**Accept:** synthetic tests cover both log names, new files and existing wide
files; check permissions before appending and preserve previous bytes. Permission
errors must propagate before the handle can reach a sidecar. Exact-SHA native
Windows targeted gate and physical macOS backend tests pass, followed by
independent Codex review, required CI, expected-head merge and master checks.
**Unknowns:** worker availability and native tests determine platform behavior;
no live user log or configuration is inspected.

## [x] T7 — deliver bot dependency security remediation

**Delivered:** PR #341, master `25b9f15f4f45dfb2ce9e3d24dd669593e64de3dd`.
Post-merge CI run 43711534558 (including macOS) and security run 43711534664
completed successfully; verified on 2026-11-16.
**Claimed:** Codex, branch `codex/sqlite-security-20261115`; owner requested
completion through verified merge on 2026-11-15.
**Problem:** the application lockfile carries affected bundled SQLite and
Markdown releases, a yanked executor, and an archived pinning build dependency.
**Scope:** adopt rusqlite 0.41.1 / bundled SQLite 3.54.1, pulldown-cmark 0.13.6
and async-executor 1.14.1; regenerate the consumer lockfile. Preserve the
published spin_on 0.1.1 executor and its no_std API as a small vendored build
helper, replacing pin-utils::pin_mut! with core::pin::pin! and removing that
dependency. Preserve upstream licenses and record archive provenance.
**Invariants:** no security-policy weakening; no schema, UI, audio or executor
polling changes; preserve unrelated work. Never use old-SHA check evidence.
**Accept:** a !Unpin pending future retains its address through repeated polls;
existing helper tests pass; cargo-deny advisories/bans/sources/licenses pass
unchanged; exact-SHA native Windows/macOS targeted checks and independent Codex
review pass; required GitHub checks pass before expected-head merge, followed
by main-branch CI verification.
**CI follow-up:** Rust/Cargo 1.100 changed its internal build layout and breaks
ort-sys rc.12 DLL staging (D-096). Pin CI's toolchain action to the verified
native Windows Rust 1.97.1 release. Keep all tests/security gates and restore a
newer toolchain only with a compatible ORT/native-staging migration.
**Verification:** affected workflow shell guards, exact-SHA native gates,
independent review and required GitHub CI must pass before merge.

## [~] T5 — finish common mathematical notation rendering

**Claimed:** Claude Code, branch `claude/t5-math-notation`. Parser tests are in the
PR; the owner screenshot and the streaming check are still open.

**Priority:** backlog after the macOS port.
**Problem:** v0.37.0 renders the main matrix/fraction/root cases, but some
generated notation is still shown as raw TeX, including `\operatorname{...}`,
`\bar{...}`, `\overline{...}`, and related inline commands.
**Do:** extend the existing math normalizer/renderer without adding a second
rendering stack. Preserve stable streaming layout and ordinary prose/code.
**Accept:** focused parser tests cover operator names, accents, determinants,
and mixed prose; the full gate is green; an owner screenshot contains no raw
supported TeX commands and no streaming text jumps.

## [~] T6 — restore the custom tray context menu on owner Windows

**Claimed:** Claude Code, branch `claude/t6-tray-menu`. Event-routing coverage is
in the PR; owner verification on the affected installation is still open.

**Priority:** backlog after the macOS port.
**Problem:** left-click restore works in v0.37.0, but right-clicking the tray
icon can produce no menu on the owner's Windows installation.
**Do:** trace both legacy `WM_RBUTTONUP` and notification-icon v4
`WM_CONTEXTMENU` delivery, including Explorer/taskbar recreation. Keep the
project-styled menu above the taskbar; do not fall back to a native popup.
**Accept:** automated event-routing coverage plus owner verification that one
right-click opens exactly one styled menu in front of the taskbar.

---

## Completed Tasks

- [x] **T1 — TTS number normalization** (`a13f671f`): Implemented in `overlay-backend/src/tts_normalize.rs` (`normalize_for_speech`) and integrated into `overlay-backend/src/tts.rs` with 15+ unit tests.
- [x] **T2 — Diarization segment post-merge** (`c7c9b952`): Implemented in `suflyor-tts/src/diar.rs` (`postprocess` function with 4 unit tests covering gap merging, fragment attachment, fragment dropping, and sorting).
- [x] **T3 — Icon guard test + star.svg regridding** (`f5eb3fb6`): Redrawn `slint-experiment/assets/icons/star.svg` on 16x16 grid (stroke 1.6) and added `slint-experiment/tests/icon_guard.rs` static guard test.
- [x] **T4 — deps: global-hotkey 0.6 → 0.8** (`af224317`): Updated `global-hotkey` dependency to `0.8` in `slint-experiment/Cargo.toml` and fixed API drift in `src/bin/overlay_host/hotkeys.rs`.
