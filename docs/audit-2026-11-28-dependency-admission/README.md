# Dependency admission QA

Baseline source: `f9faf6d70d8e769b8b97ae44138b7e29082420f2`.
Native physical macOS worker; `ui-mcp`, `SLINT_EMIT_DEBUG_INFO=1` at build time.
Synthetic process-only profile, no credentials, sessions or downloaded models;
English UI, default dark theme, unchanged native display/DPI.

Before framework implementation edits, the feature-enabled baseline was built
and launched, its MCP tree read, and its bar and Profile + context Settings
surfaces captured and visually inspected. Bar capture: 1280x64, microphone muted;
Settings: 720x600, empty profile/editor, initial scroll position. No keys, endpoint
URLs, user paths or personal content appear in these captures. The owned QA
process was stopped before further Cargo work.

The final candidate must repeat the same conditions and supply its exact source
and binary SHA, matching after captures and focused calendar/date regressions.
No layout or user-facing string is being changed. Windows functional hotkey
checks and native platform gates remain required before acceptance; a baseline
capture or a successful compile is not final UI acceptance.

Baseline build first stalled reading Cargo metadata from the external build
cache. Only the two owned attempts were terminated; shared caches and the volume
were preserved. A fresh task-owned internal Cargo home/target and direct existing
rustc completed the baseline build. Use those owned locations for continuation.


## Qualified implementation

Source candidate: `6af986e689245dbf924758c7a15aba28baf033fa`, tree
`88e49426165c13fb6bade6a05019dab53607ba78`. Independent DeepSeek source,
manifest and lock review approved this revision with no mandatory findings.
`verification.json` records native commands/results and binary hashes;
`independent-review.md` records the review boundary. Evidence-only commits do
not change the reviewed runtime sources.

Physical macOS completed all recorded checks: locked metadata, backend/host
fmt and strict Clippy, 840 backend and 255 host tests, all three cargo-deny
graphs, the alloc/no_std compile seam, ui-mcp build and dependency trees.
Five actual-host API regressions cover date behavior, including rejection of
ambiguous/repeated fields. A separate native diagnostic used byte-identical
date code for 1,920 supported format/parse pairs against Chrono with zero
mismatches and matching local today. Unsupported forms are explicitly documented
in the source patch; this is not a claim of complete Chrono parity.

Matched macOS after captures use the same dimensions, profile, theme, language,
scroll position and display as the baseline above. Settings is pixel-identical;
the 38 changed bar pixels are dynamic RAM digits. Both pairs were visually
inspected. No strings/layout were changed, and no Suflyor product caller uses
the patched date/calendar builtins.

Windows native targeted gate, configured backend/host Clippy and ui-mcp build
passed at the same SHA: 1,185 tests across backend, host, static guards and TTS.
The extra strict macOS lint check passed; Windows retains four pre-existing
platform warnings under its configured policy. The first Windows wrapper
stalled after its child gate exited, so the final r2 wrapper waits for the
root process and records actual exit codes. No checks were suppressed.

Windows default OpenGL cannot provide glCreateShader (existing D-018).
The runbook's winit-software renderer opens the exact QA binary. Its after-only
bar and Profile + context screenshots supplement the matched macOS pairs;
they do not constitute a Windows before/after comparison. They were visually
inspected. Settings > Diagnostics reports all 13 global hotkeys registered.
`windows-hotkey-dispatch.txt` records all 13 distinct dispatches after real
Windows input in interactive session 1. Region surfaces were cancelled and
selection used disposable Notepad text. The driver skips stale MCP window
handles; those handles are not treated as visible application windows.

Using real Windows pointer input, Vision changed from cloud to Off; Off remained
after closing/reopening Settings, the synthetic profile saved off, and subsequent
F8 showed the expected disabled-route notice. This qualifies route persistence,
not external inference. No model credentials or downloaded models were used;
external model inference, real TTS output and audio hardware remain untested.
The VM has no default system-audio device. These existing worker/service limits
are distinct from the dependency/date change.

QA processes were stopped. Windows original profile was preserved and restored
as an opaque directory; its contents were never read. The synthetic profile is
retained in the owned job as private evidence. No original profile or secrets
were included in screenshots or the redacted Gitleaks scan (zero findings).
No release, installer, deployment or production action was performed.

## UI checklist

- Bar and Profile + context geometry, labels, enabled states and empty editor
  remain consistent with the matched baseline; no new text/translations/icons.
- Focused date regressions and documented safe parse rejection qualify the
  framework change; full Settings sidebar layout did not change.
- Windows F1, F3, F4, F6, F7, F8, Shift+F8, Ctrl+F8, F9, Shift+F9,
  Shift+Alt+1, Shift+Alt+2 and Shift+Alt+3 have native dispatch evidence.
- Vision route persists; disabled route gives an honest notice rather than
  claiming successful inference. Region selection and synthetic clipboard
  actions were exercised without publishing desktop content.
- Baseline/after captures and native binaries are bound to their recorded
  revisions. Final merge also requires current-head CI/native evidence.
