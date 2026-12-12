# Local GigaAM v4 downloads

## RNN-T for a new installation

Settings → STT → Local GigaAM suggests **GigaAM v4 RNN-T Q8** when
no working GigaAM folder exists. On Windows x64, Apple Silicon and Linux x64
the download includes the CPU engine. Leave the window open until the active
model label changes. Selecting another entry only previews it. To go back,
select the previous package and choose **Use this model**. Existing v3
folders and external Whisper routes retain their own configuration.

The guided Russian speech repair uses the same package when no earlier
installation is available. Speech setup still checks the recorded phrase
before saving. Configuring an LLM separately skips the legacy v3 download.

The weights match the GigaAM-v4 E2E RNN-T Q8_0 used on Steam Deck. This
desktop profile uses four CPU threads and one OpenBLAS thread. It has no
dependency on the Deck gateway, its personal dictionary or a cloud API.
The application downloads [CrispASR v0.8.58](https://github.com/CrispStrobe/CrispASR/releases/tag/v0.8.58)
and [the pinned GGUF](https://huggingface.co/cstr/gigaam-v4-GGUF/tree/e871032515f71694ac45ee2cc9e1790ec58a718f)
on demand. Upstream licenses apply. The executable, libraries and notices
are verified against the per-platform manifest, with separate SHA-256 checks
for the archive and GGUF. The package lives under `gigaam-v4-rnnt-q8`.
Resumable files live under `.gigaam-rnnt-download` on the same volume.

The local server binds to 127.0.0.1 on a temporary port. Each launch has
its own key and model identifier. The client checks the child and identifier
before sending speech, rejects redirects, and bypasses proxies. An English
speech probe runs before activation. A failed install, validation or save
leaves the selected route intact. The cache owns the server during dictation.
If the child exits between utterances, the next utterance starts a fresh
verified instance. An upload that fails is never replayed. **Test STT
connection** checks speech again on a warm RNN-T server.

After a stop, the next session verifies the package and authenticates the
new engine before capture. Only setup and explicit checks decode the synthetic
probe. Ordinary starts and automatic recovery avoid that extra transcription.
During repair the previous package stays available until the new directory
is in place. The installer then retires replaced package files, leaving
unrelated entries in the staging backup.

Run the native RNN-T test in an isolated, writable directory by setting
`SUFLYOR_GIGAAM_V4_TEST_MODELS` to its absolute path and running
`cargo test --manifest-path overlay-backend/Cargo.toml --lib real_gigaam_rnnt_recognizes_speech -- --ignored`.
It downloads the package when needed. The two 16 kHz mono signed little-endian
PCM fixtures are synthetic eSpeak NG speech generated with `--stdout` and
resampled using `ffmpeg -i pipe:0 -ar 16000 -ac 1 -f s16le`.

| File | Voice and speed | Words |
| --- | --- | --- |
| `gigaam-rnnt-check.s16` | `-v en-us -s 148` | Open GitHub and check the server. |
| `gigaam-rnnt-ru.s16` | `-v ru -s 156` | Сегодня хорошая погода. |

The test covers each language and the two clips joined with 2,250 silent
samples. It also covers a different loopback listener, child exit and a stale model identifier. These
checks cover routing, lifecycle and decoding. They cannot establish microphone
quality or accuracy on spontaneous bilingual speech.

## ONNX CTC packages

Issue [#373](https://github.com/PavelLizunov/suflyor/issues/373). Reuse the
Settings → STT → Local GigaAM download, progress, and cancellation flow.
Offer v3 INT8, v4 INT8, and v4 INT4. V4 runs locally on CPU using the existing
ONNX Runtime and a pinned CTC E2E export with its matching frontend and tokens.
FP32, streaming, and new execution providers are out of scope.

Keep existing v3 files. Store the two CTC packages in separate
directories. Changing the picker does not change the current STT route. Activate
v4 only after integrity verification, successful model load, and configuration save.
A failed or cancelled download leaves the previous route in place.

Check both quantizations with real inference on a synthetic 16 kHz mono WAV.
Exercise the localized picker, download, activation, reopen, and switching back.
Do not infer microphone or system-audio support from a WAV-based test.

## Repeating the checks

The **Package Windows** and **Omarchy plugin** workflows accept an optional
`verify_gigaam` input. The check pins a public English speech sample by
SHA-256, downloads the CTC and RNN-T packages into a temporary directory and
runs the native one-shot recognition path. The Windows job also activates each
package in the Slint QA host. The Linux socket test checks that browsing
the choices leaves the active model unchanged. A release executable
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
