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
