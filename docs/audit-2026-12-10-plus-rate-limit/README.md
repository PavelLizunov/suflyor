# Tile continuation and provider throttling

Baseline: PR #371 at `4d3da26e33e19083de887b91230cb8f453e84bbd`
(code `829314caae7d8764723242f7d682164bf6442e23`), Apple M4, Slint MCP,
English UI, default tile layout, isolated configuration, synthetic transcript,
and loopback responses. No live audio or provider credentials.

## Before / after

| Matched scenario | Before | After |
| --- | --- | --- |
| Completed ordinary `+` | [No field](before-plus.png) | [Field visible](after-plus.png), [typed answer in the same tile](after-plus-followup.png) |
| Automatic tile, 429 and `Retry-After: 90` | [Three attempts, generic notice](before-auto-429.png) | [One attempt, wait shown](after-auto-429.png) |
| Queue follow-up, 429 and `Retry-After: 90` | [No wait, empty draft](before-followup-429.png) | [Wait and editable draft](after-followup-429.png) |
| Whisper probe, 429 and `Retry-After: 90` | [False success](before-stt-probe-429.png) | [Speech rate limit](after-stt-probe-429.png) |

The pairs use the same dark theme and default 460×360 tiles or 720×520 wizard,
English UI, the same synthetic transcript, and no manual scrolling for the
paired state. Additional captures: [Fast `+` in Russian](after-fast-plus-429-ru.png),
[first `+` rejected before a dialog exists](after-first-plus-429.png), and
[Russian speech-rate-limit copy](after-stt-probe-429-ru.png).

## Candidate verification

- Base: `4d3da26e33e19083de887b91230cb8f453e84bbd`; uncommitted code diff SHA-256 `053c901383bdfef6ad1569610725a4b0010d0cb7c2c70408c60cadc0db515099` from `git diff --binary -- overlay-backend slint-experiment`.
- `overlay-host` SHA-256 `8c72f0c32c9bb99e4d61f4fc3de0968f51eb9f7a0154a5d6f8f42b6fb8795d00`, built on macOS with `SLINT_EMIT_DEBUG_INFO=1` and `--features ui-mcp`.
- 1,001 backend, 94 Slint library, 229 host, and three tile-layout guard tests passed. Scoped checks cover agent fallback, one-shot retries, auto-tile retries, `Retry-After` parsing, Whisper probe statuses, and synthetic PCM sent to a throttled speech endpoint.
- Slint MCP: ordinary and Fast `+`, failed and missing-header requests, auto tile, queue follow-up, both speech probe entry points, and native macOS `F9` dispatch via CGEvent. Standard and Fast `+`, auto-tile error, and speech probes passed in English and Russian. The `+` microphone callback was exercised without credentials or capture.
- Windows, Omarchy, other global shortcuts, live capture, and real providers were not exercised. An extra attempt to compile macOS with the Linux `remote-ui` feature hit pre-existing missing macOS audio settings accessors in the remote UI bindings; that combination does not validate Omarchy.
