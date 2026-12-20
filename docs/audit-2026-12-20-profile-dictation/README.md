# Profile dictation, recording safety and RC review

Candidate code SHA `3e21cf8325c3577c49a1d13bd366f49b0a52e757` (tree
`6bd1643d0eab4dc3a9e51b5d65b6bd726faf9cb7`, baseline
`5f0c5d077946e8255ac1606324ca571562786e06`).

## Conditions

- Windows QA desktop: 1024 × 768 at 100%, 720 × 600 Settings, default
  theme, English and Russian, disposable profile state with original
  configuration restored after every run. Local HTTP fixtures for
  delayed AI/Hermes/Vision responses.
- macOS arm64 physical worker: 72% free memory, 17 GB free disk,
  `CARGO_BUILD_JOBS=2`, `RUST_TEST_THREADS=2`.
- Linux local verification: single-threaded resource-capped scope on the
  exact clean candidate snapshot.

## Recorded checks on `3e21cf8325c3577c49a1d13bd366f49b0a52e757`

- Static and schema guards: `git diff --check`, `cargo fmt --check` on
  `overlay-backend` and `slint-experiment`, `format-host --check`,
  `tools/remote-ui/generate.py --check`, `po2json.py --check`,
  `tools/remote-ui` unittest (2/2), `omarchy plugin validate`, `qmllint`,
  `qmltestrunner` Bar states (3/3). Net production line delta: -347 lines
  (+1207 test lines).
- Linux backend and host suites: `overlay-backend` 1110 passed + 1
  `no_window_guard` + 4 `archive_cycle` + 1 `hermes_plugin_smoke`;
  `slint-experiment` host 397 passed, `remote-ui` 385 passed, live
  hybrid session 2 passed.
- Hybrid question-routing replay (0.8B local model, 88 synthetic
  windows): 61/61 ready recall, 0/27 false positives, 0/12 premature,
  36/36 target routing, 86/88 intent label, 0 failed.
- Windows native targeted gate: exit 0, 1557 passed, 0 failed, 8 ignored.
- Windows `ui-mcp` live checks (English and Russian, screenshots
  inspected, original settings restored in all 5 runs):
  - `profile3`: Hermes rejection keeps draft; first notes persist as a
    named profile; switching between two profiles preserves distinct
    content; trash/restore works; delayed Hermes reply saves separately
    without overwriting an active draft.
  - `busy`: during AI structuring, `Dictate`, `Save context`, and
    `Structuring…` are disabled (`accessibleEnabled` unset); clicking
    `Dictate` leaves structuring active with no error or STT request;
    structured result populates the editor and re-enables controls.
  - `undo2`: closing and restoring a read-aloud card via Undo reopens
    the same card, accepts a text follow-up, and `close all` clears Undo.
  - `slow`: closing a read-aloud card during an in-flight follow-up and
    restoring it shows only the last completed turn with no stuck
    ellipsis and drops the delayed response.
  - `keys`: Vision route persists after Settings closes; F8 drag sends
    one 360 × 120 JPEG and opens/closes the reply tile; Esc, repeat F8,
    right-click, and tiny tap cancel cleanly without sending extra
    images; all 13 global hotkeys registered and dispatched.
- Physical macOS arm64 gate: exit 0, 1707 passed, 0 failed, 8 ignored.

## Limitations and unverified items

- Virtual Windows VM 100 has no audio input device; microphone dictation
  capture could not be exercised live on Windows and was verified via
  unit tests and UI state guards.
- Real P100 and external cloud services were not exercised.
- Live Omarchy VM 107 checks (`audio-fixture`, `run-isolated`, Wayland
  hotkeys, live Quickshell plugin) were not run because the worker host
  RAM budget blocked starting the 16 GiB VM while another reserved VM
  was active. Exact candidate binaries and checksums were built and
  verified locally.
- Screenshots and per-build logs remain outside the repository.
