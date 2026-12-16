# Engine catalog verification, 2026-12-16

The candidate was `e7b97ed072728f4075b779b37b57123384385aac`, tree
`99cf9c362ceb731100154f955aa11d5b9c081aa5`. The comparison for the
catalog integration used `aa73507d9aac2ecf3a3d47dbdbd74533aee498c4`.
That baseline already includes the Vision and Apply edits. The comparison
does not establish their appearance before those edits.

## User scenarios

| Scenario | Expected outcome and recovery | Observation |
|---|---|---|
| Fresh profile with insufficient space | Show the shortfall and prevent a download that cannot fit. Retry after freeing space. | Both Basalt variants showed a disabled action and the amount to free in RU and EN. |
| User pack in a model folder | Discover the existing file without switching the selected provider. | A synthetic Qwen4 file appeared with Start. Installed only hid the two downloads while retaining the file in RU and EN. No inference ran on the fixture. |
| Full disk budget | Offer standard and short-reasoning Qwen4 separately. | Each card showed 34.4 GB and a download action. |
| Broken transfer or damaged model | Resume partial bytes, check SHA-256 and isolate rejected managed files. Preserve imports. | Unit tests cover the remaining budget, digest changes and isolation. A Windows Basalt ZIP resumed and passed digest verification. |
| Cancel, failed readiness or occupied port | Keep the previous choice, restore the previous managed server when possible and surface rollback failures. | Automated tests covered cancellation, incompatible hardware, port conflicts, missing replies and rollback. |
| Untrusted catalog | Reject altered or older updates and keep the last verified list. | Signature, cache, revision and archive tests passed. No public signing channel was configured. |
| Change F8 provider | Reopen Settings with the selected route. | Slint MCP confirmed the Codex and bridge panels after closing and reopening with a synthetic image-capable local endpoint. No external image submission. |

## UI checks

The Omarchy Slint MCP binary used the ui-mcp feature and debug information.
Its SHA-256 was `3793a87a8934c77ba3dd248ad5a3dfcec1d7d1bd0b02b65dcfb4d7f86397ab8c`.
Matched dark-theme captures used 720 by 600 logical pixels, 900 by 750
physical pixels. The pairs cover AI providers, model rows, an imported pack,
the installed-only filter, Screenshots and Diagnostics in English and Russian.
A Russian navigation pass also covered Profile, Coaching, Components, STT,
TTS, Auto-tiles, Knowledge base, Hermes, Audio, Interface, Hotkeys, Stealth
and Updates. Model titles, actions and space warnings remained legible.
Screenshots and machine-specific logs are held outside git.

Diagnostics reported binding conflicts in the isolated Wayland session.
Dispatch remains unverified for F1, F3, F4, F6, F7, F8, Shift+F8, Ctrl+F8,
F9, Shift+F9, Shift+Alt+1/2/3, both edges of Super+F9 and Super+Shift+F9,
and Super+F10. Windows global shortcuts and live UI were not exercised.
No end-to-end screen capture, paid-provider response or account sign-in
was tested.

## Scope of evidence

- On Linux the candidate passed 1,055 backend unit tests and the console
  guard. Five unit tests were ignored. The remote-ui check and generated
  schema and translation checks passed. On the parent revision 362 host,
  library and integration tests passed and three were ignored.
- The macOS targeted gate passed with Swift 6.3.3, two build jobs and two
  test threads. It ran 1,636 passing Rust tests with six ignored, plus
  13 passing Swift tests. The release MLX helper and Metal library built.
- Linux installation checks verified the Basalt 0.8.0 and uv archives, the
  frozen Python environment, the cuBLAS wheel and both library locations.
  Windows archive inspection confirmed Basalt, its lockfile, uv and the
  architecture-specific DLL directory.
- An earlier development build returned a visible reply with an existing
  Qwen4 pack on a 5060 Ti. A subsequent concurrent build and live trial
  exhausted host memory. No inference was repeated on the candidate.
  The standard and Swift weight downloads, inference throughput, an
  upgrade of an actual Gemma installation and a full clean-machine install
  remain unverified. Maya and Plinth require existing servers. PolyStrata
  and the Strata Qwen4 recipe remain previews.
- On Windows, the targeted push gate for `11f2cff831458339b6bd12a84a9346192e2f695f`
  against `b780a6fd4c7129e64d28355655f642683aa65235` passed with 1,486 tests
  and six ignored. The final change only affected the backend. Its targeted
  push gate against that parent passed with 1,059 tests and four ignored,
  including the Windows cuBLAS path test. A separate locked overlay-host
  check also passed on the final candidate. Both exit markers were zero.
  The test machine was released.
