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

## Repeating the checks

The **Package Windows** and **Omarchy plugin** workflows accept an optional
`verify_gigaam` input. The check pins a public English speech sample by
SHA-256, downloads both model packages into a temporary directory and runs
the native one-shot recognition path. The Windows job also activates each
package in the Slint QA host. The Linux socket test checks that browsing
the three choices leaves the active model unchanged. A release executable
is always built separately from the QA host.

Run `python3 .github/scripts/test-gigaam.py` locally for the English
download test. For an offline check, set `SUFLYOR_GIGAAM_V4_TEST_MODELS`
to the parent of both installed v4 folders and `SUFLYOR_GIGAAM_V4_TEST_WAV`
to a signed 16-bit mono 16 kHz WAV containing “привет”. Run
`cargo test --manifest-path overlay-backend/Cargo.toml --lib real_gigaam_v4_recognizes_speech -- --ignored`.

The v4 CTC E2E export comes from
[ai-babai/gigaam-v4-onnx](https://huggingface.co/ai-babai/gigaam-v4-onnx/tree/b383b237364db47ff2e0682cde51be5396c97b7b/ctc-e2e).
Its matching frontend and vocabulary are required. Each file is checked
against the pinned digest in `local_ai/gigaam_v4.rs` before model load.
