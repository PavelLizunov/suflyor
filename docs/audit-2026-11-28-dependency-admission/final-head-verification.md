# Final-head qualification and delivery

PR #345 merged on 2026-11-28 as master
`4e3f53c66f6888c446b70ee2b188b527a3e18f80`. Its tree is byte-identical to
candidate `0f1800545fec550efd5be1a45f7cfedf1269b3c0`, tree
`da40eea225a3cdab6c1793db5d4ce420d3422e5c`.

Independent source/manifests/locks approval binds
`6af986e689245dbf924758c7a15aba28baf033fa`; the candidate's only subsequent
changes are documentation/evidence. The lead verified the complete non-docs diff
is empty. No material implementation changed after independent approval.

## Exact candidate native receipts

Windows job `suflyor-admission-native-0f180054`: targeted gate, configured
backend Clippy, configured host Clippy and ui-mcp build all exit 0. Source clean,
CARGO_INCREMENTAL=0, build jobs 2 and test threads 2. The existing platform
warnings remain; no lint/advisory/workflow policy was weakened.

Physical macOS job `suflyor-admission-native-0f180054`: all 15 checks exit 0:
locked host metadata; backend/host/TTS cargo-deny; backend/host fmt; backend strict
Clippy and tests; host compile seam, strict Clippy and tests; alloc/no_std core
seam; ui-mcp build; host/backend normal dependency trees. Tests: 840 backend,
255 host. Memory preflight 69% free with no competing build/model/application;
build jobs 2 and test threads 2. Post-run source clean.

Final Mac binary SHA-256:
`9b8ee96c0284670a7c7f61830abd1b80e7af80de6d8018fe856d9f6faf577c10`.
It is byte-identical to the matched macOS MCP before/after run's candidate binary.
Settings had no changed pixels; only dynamic RAM digits differed on the bar.

## Actual final Windows UI binary

Final binary SHA-256:
`971DAD4FE5449D139A223F308971694CBF02294B35631ED50C5F277B1A5DE298`.
It differs from the earlier 6af Windows binary. An identity guard stopped the
attempt to reuse that older UI evidence; the actual final binary was then
qualified separately in job `suflyor-admission-ui-0f180054-software`.

The documented software renderer was used for existing D-018; no graphics/security
setting or product renderer default was changed. The final bar and Profile +
context Settings captures were visually inspected in the same synthetic English
profile and 1280x64 / 720x600 geometry. Settings is pixel-identical to the retained
6af Windows capture. Native Windows pointer input changed Vision cloud to Off;
Off persisted after Settings was closed/reopened and in the owned synthetic
profile. F8 produced the expected disabled-route notice.

Settings > Diagnostics confirmed 13 registrations. All 13 shortcuts below had
separate application dispatch evidence after actual Windows input in interactive
session 1; the driver exited 0. Raw/private snapshots remain outside git. Model
inference, audio hardware and real TTS output remain untested as stated in the
main audit README; registration/dispatch is not an inference claim.

```text
[13:34:58Z] [overlay-host] F1 pressed — opening help
[13:34:59Z] [overlay-host] F1 pressed — closing help (toggle)
[13:34:59Z] [overlay-host] F4 pressed — opening palette
[13:35:00Z] [overlay-host] F4 pressed — closing palette (toggle)
[13:35:01Z] [overlay-host] F7 pressed — opening archive
[13:35:02Z] [overlay-host] F7 pressed — closing archive (toggle)
[13:35:02Z] [overlay-host] F3 pressed — reask_last
[13:35:04Z] [overlay-host] F6 pressed — manual_spawn_tile
[13:35:05Z] [overlay-host] F9 pressed — live ask streaming
[13:35:06Z] [overlay-host] Shift+F9 — one-shot CLOUD escalation
[13:35:08Z] [overlay-host] F8 pressed — capture overlay
[13:35:08Z] [overlay-host] F8: vision off and no local OCR — notice shown
[13:35:09Z] [overlay-host] Shift+F8 pressed — translate capture
[13:35:09Z] [overlay-host] F8: vision off and no local OCR — notice shown
[13:35:11Z] [overlay-host] Ctrl+F8 pressed — OCR / read-aloud capture
[13:35:11Z] [overlay-host] F8: vision off and no local OCR — notice shown
[13:35:14Z] [overlay-host] Shift+Alt+1 — read selection (clipboard)
[13:35:14Z] [overlay-host] Shift+Alt+2 — OCR region + read
[13:35:15Z] [overlay-host] F8: vision off and no local OCR — notice shown
[13:35:16Z] [overlay-host] Shift+Alt+3 — pause/resume read-aloud
```

The QA app was stopped, the opaque original Windows profile restored without
reading its contents, and its metadata checked: original exists, preserved backup
absent, QA marker absent, no native build/app processes active. The owned worker
lease `suflyor-admission-20261128` was released with exit 0. The subsequent SSH
tunnel timeout happened after this completed cleanup; it does not invalidate QA.

Gitleaks 8.30.1 with 100% redaction reported zero findings through candidate 0f.
Five required PR checks passed, including gate and all three cargo-deny graphs.
Supplemental macOS/Linux GitHub jobs were still running when merge was accepted;
physical native macOS/Windows qualification above was already complete.

Post-merge master workflows: CI 46151028388 and security 46151028411, both
bound to master `4e3f53c66f6888c446b70ee2b188b527a3e18f80`. Security completed
successfully. CI attempt 1 completed with Windows, macOS and gate successful;
Linux ended during host compilation after the hosted runner reported a shutdown
signal (exit 143). No Rust compilation error or test failure was reported in that
job; its backend test step had passed. Only interrupted job 140997531150 was
requested again on the same master SHA. The GitHub app lacked Actions write
permission (403); the already-authorized GitHub CLI accepted the targeted rerun.
Workflow attempt 2 completed successfully on the same master SHA: Linux,
Windows rust, macOS, validate, changes and gate all succeeded. Security run
46151028411 also completed successfully at that SHA. No source, check selection,
timeout, lint level or security policy was changed for the retry.

Source #328 was closed after its replacement and complete main CI were accepted.
Dependabot had already closed #342 automatically after the SHA-2 subset landed;
its remaining log/Tokio/ksni/cc bumps were deferred for lack of a present product
need. The SHA-2 upstream repair is delivered, not discarded. Human #313 remains
untouched. The code fixes close D-099 through D-102 and complete T10/T11.

No deployment, installer, release or production change was performed.
