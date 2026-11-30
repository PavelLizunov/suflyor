# Strata log privacy maintenance — 2026-11-30

## Delivered revision

- Corrective PR: https://github.com/PavelLizunov/suflyor/pull/354
- Candidate: `374a2adb32875efbcfbd3d57bef85e02e1eed826`.
- Tree: `89fc1d7d7c360895d73ea3f253d864816dc2543d`.
- Base: `de3c3450a4d136a7fb458bba9e33e54903eb6d43`.
- Merge: `9945e737921c8a9fcf84ef30674e1467b0fcee7e`; its tree equals the candidate.
- Complete post-merge CI: https://github.com/PavelLizunov/suflyor/actions/runs/46405689502
- Complete post-merge security: https://github.com/PavelLizunov/suflyor/actions/runs/46405689375
- Both push workflows completed successfully on the merge SHA, attempt 1.

## Source contract and independent review

Ordinary File::create retained a broad mode when reopening the two Strata logs.
The correction creates new logs with mode 0600 and restricts the opened handle
before clearing or returning it. Both callers retain their existing error paths:
setup omits its optional log on failure; the required server log prevents launch.
The fail-closed behavior on Unix filesystems without chmod support is deliberate.
The source keeps symlink-follow behavior and makes no malicious-path guarantee.
The server entry is shared; setup itself is Windows/Linux-only. No macOS Strata
installation or inference result is claimed.

An independent owner-routed DeepSeek v4.1 Flash review (Pi/CPAMC, thinking high)
approved the exact candidate/tree/base with no mandatory findings. It verified
open/restrict/truncate ordering, fresh and existing modes, repeat-run behavior,
error wiring and platform gates. The helper stays local to strata.rs; shared
paths.rs and human #313 remain untouched. No visible UI audit was triggered.

Three synthetic regression tests cover both log names: fresh and shorter/repeated
runs, new 0600 and existing 0644/0664 files, and injected permission-restriction
failure with byte-exact old content preserved. A separate native baseline witness
checks that the actual base uses File::create at both sites and demonstrates the
retained 0644 mode on synthetic files (expected failing assertion, exit 101).

## Physical native verification

- Windows: Rust/Cargo 1.97.1; exact-SHA targeted native gate against the base and
  configured backend all-targets Clippy both exit 0. Complete affected-crate tests
  pass 832, with three existing ignored. Source clean; no native build/app remains.
- Windows job: `SuflyorStrataLogs-374a2adb`. The first FIFO request expired after
  one hour behind unrelated release work; a documented continuation obtained
  lease177, which was released after proof collection. No competing build or
  preemption was used. An initial account-name mapping error prevented task
  registration; after confirming no task, PID or Cargo process existed, the same
  Interactive/Limited principal was registered using its current SID. The gate
  ran once. The warm target was reused with 27 GiB free; no cache cleanup occurred.
- Physical macOS: Rust 1.96.0; 843 backend/integration tests passed, three existing
  ignored. Backend fmt, all-targets Clippy, host compile seam and backend/host/TTS
  admission checks all exit 0. The baseline proof also exits 0 after verifying
  its expected failing baseline test. Source clean; all eight steps bind this SHA.
- macOS waited for unrelated native work to finish, then checked process absence,
  at least 40% free system memory and disk capacity before every native command.
  Incremental compilation was disabled, with build jobs 2 and test threads 2.
- Gitleaks 8.30.1, both candidate commits, 100% redaction: zero findings.

## Source proposal and scope

GitHub commit metadata confirms both source #321 commits were authored and
committed by Google Labs Jules bot. Its head remained
`d902672ee4ea014b7339de4ca19e6134c7c6499f` at closure. The branch's append-only
opening failed to repair existing broad files and changed per-run log clearing;
its clipboard-win lock update was unrelated. All were omitted from the replacement.
Source #321 was closed with a replacement link after #354 and complete master CI
passed. No unresolved security update was discarded.

No real log, configuration, profile, private transcript, credential or model setup
was accessed; all fixtures are synthetic. No dependency, lockfile, policy, gate,
workflow, translation, layout or human-branch changes. D-104/T13 are closed by
the merged correction. No release, deployment or production action occurred.
