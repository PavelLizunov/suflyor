# Local GigaAM v4 downloads

Issue [#373](https://github.com/PavelLizunov/suflyor/issues/373). Reuse the
Settings → STT → Local GigaAM download, progress, and cancellation flow.
Offer v3 INT8, v4 INT8, and v4 INT4. V4 runs locally on CPU using the existing
ONNX Runtime and a pinned CTC E2E export with its matching frontend and tokens.
FP32, streaming, and new execution providers are out of scope.

Keep the existing default and v3 files. Store the two v4 packages in separate
directories. Changing the picker does not change the current STT route. Activate
v4 only after integrity verification, successful model load, and configuration save.
A failed or cancelled download leaves the previous route in place.

Check both quantizations with real inference on a synthetic 16 kHz mono WAV.
Exercise the localized picker, download, activation, reopen, and switching back.
Do not infer microphone or system-audio support from a WAV-based test.

## Verification on macOS

Compared the STT Settings panel at 720×600 in the default theme in English
and Russian against the RC.4 base `db2a9ae16`. Captured the picker, progress,
cancelled download, selected model and reopened Settings using Slint MCP.
Downloading INT8 and cancelling/resuming INT4 left the previous model selected
until the new package was verified. Switching back to v3 and reusing the
installed INT4 both worked without downloading model weights again.

Both v4 packages recognized synthetic Russian speech through the native
`transcribe_once` route. Backend tests, Slint library/host tests, macOS
Settings guards and translation guards passed. The Omarchy schema and locale
generators passed their freshness checks. Live audio, native Windows and the
running Omarchy shell were not exercised.
