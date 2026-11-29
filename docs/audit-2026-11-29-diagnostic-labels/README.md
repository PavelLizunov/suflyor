# Diagnostic credential label maintenance — 2026-11-29

## Delivered revision

- Corrective PR: https://github.com/PavelLizunov/suflyor/pull/350
- Candidate: `b6175993ac1e1aea18b3a35f5e4f59ff4b847478`.
- Candidate tree: `0bece4f2de4bed054d6af90cde14918fe394846d`.
- Base: `03da0e54dfa09f3dbfdf3d144e414b9f1d742511`.
- Merge: `43b3d3ec903bec947b51e197b4683f0743af5b26`; its tree equals the candidate.
- Complete post-merge CI: https://github.com/PavelLizunov/suflyor/actions/runs/46251598725
- Complete post-merge security: https://github.com/PavelLizunov/suflyor/actions/runs/46251598721
- Both push workflows completed successfully on the merge SHA, attempt 1.

## Scope and acceptance

The existing diagnostic export filter missed seven prefixed config identifiers.
Recognize their full names at word boundaries and require explicit colon/equal
assignments for those new matches. Preserve the existing generic secret matcher,
legacy whitespace-only masking, empty-value handling, UTF-8 safety and status text.
Three new host tests cover 35 assignment forms, 35 unchanged forms and four legacy
whitespace forms. An actual native Rust harness using the original base's matcher
fails the new assignment test while status/legacy tests pass (expected exit 101).
The candidate's actual host tests pass those regressions.

An independent DeepSeek v4.1 Flash review, owner-routed through opencodeGo at
variant max, approved the exact candidate/tree/base with no mandatory findings.
It independently checked the seven names against the canonical credential list,
no-unmasking behavior, status producers and UTF-8 boundaries. Optional test/style
suggestions were nonblocking; the qualified source remained frozen.

## Physical native evidence

- Windows job `SuflyorDiagLabels-b6175993`: targeted native gate against the exact
  base and configured host Clippy both exit 0; 337 tests pass, two existing ignored.
  Rust/Cargo 1.97.1, jobs 2, test threads 2, incremental disabled. Source clean and
  no native build/app processes remain; owned FIFO lease sequence 164 released.
- Physical macOS, exact candidate: host fmt, compile seams, strict host Clippy and
  backend/host/TTS cargo-deny checks exit 0. Host tests pass 258, two existing
  ignored. Source clean; incremental disabled, jobs 2 and test threads 2. Every
  native invocation passed the no-competing-process/memory preflight.
- The first macOS test link failed on stale cached compiler-runtime discovery;
  a follow-up compiler selection lacked the SDK headers. Selecting the existing
  compiler with job-local CC and SDKROOT resolved the environment, and the same
  unchanged candidate's host tests passed. The receipts preserve the original
  failed step plus its successful exact-SHA replacement; no source/policy/SDK
  installation/global setting/cache cleanup changes were used.
- Gitleaks 8.30.1, candidate range with 100% redaction: zero findings.
- No Slint properties, text, layout, controls or visible UI changed; the pure
  redactor's report-copy/log-export callers do not trigger a live UI audit.
- No real config, private log, application profile or secret was read. All
  regression fixtures are synthetic. This is a demonstrated filter-contract
  gap, not a claim that real credentials were observed leaking.

## Source proposals

Actual commit author/committer metadata confirmed Google Labs Jules bot origin
for all three commits in each source PR; a human PR author/name alone was not
used as bot attribution. Source #322 at `7eb9b18499c7e9f7bf0884f23283bb3177588e8e`
and subset #311 at `d57520cff3295b66534345ef053fb639b42aa668` were rechecked and
closed with replacement links after #350 and complete master CI passed.
Their global delimiter restriction and unrelated old lockfile changes were
omitted. The subset's yanked clipboard-win exception was not needed: current
master already resolves 5.4.3 and all three admission graphs pass. No unresolved
security update was discarded. Human #313 was inspected only to prevent duplicate
work and was left untouched. No dependency, lockfile, gate or policy was weakened.

This record closes D-103/T12. No release, deployment or production action occurred.
