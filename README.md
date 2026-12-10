# Suflyor

A native meeting and interview assistant for Windows, with an Apple Silicon
macOS preview and an experimental Omarchy plugin. It transcribes meetings in
real time and answers technical questions through an LLM, cloud or fully local,
in small floating windows ("tiles") beside the meeting window.

<!-- latest-release:start -->
Latest published build: [v0.40.0](https://github.com/PavelLizunov/suflyor/releases/tag/v0.40.0).
<!-- latest-release:end -->
The link above tracks the latest stable release. For platform-specific
downloads, see [Install](#install). The `master` branch may contain unreleased
work.

Windows 10/11 and Apple Silicon macOS 14.2+. Single user, no telemetry.
Interface in English and Russian, switchable at runtime. Built in pure Rust and
[Slint](https://slint.dev): no browser engine, no Node.

![Overlay bar, Glacier theme](docs/showcase/overlay-bar-glacier.png)

![AI answer tile](docs/showcase/tile-answer.png)

More screenshots: [docs/showcase/](docs/showcase/).

## What it does

- **Cloud or local AI.** A cloud LLM through an OpenAI-compatible bridge, a
  managed llama.cpp with Gemma profiles (CUDA or CPU), or managed MLX on Apple
  Silicon.
- **Speech-to-text.** Groq Whisper in the cloud, an OpenAI-compatible STT
  server, or GigaAM-v3 in-process for Russian.
- **Overlay bar.** Always on top: session status, live transcript, microphone
  and system-audio toggles, timer.
- **AI tiles.** Markdown answers with pin, maximize, copy and follow-up.
  A question detector can open them automatically.
- **Meeting summary.** One click; long sessions are processed in chunks.
- **Recording and archive (F7).** Microphone and system audio as separate WAV
  files, full-text search over past sessions, a player with click-to-seek.
- **Personal memory.** Your terms and names are injected into answers.
  Candidates found in sessions wait for your review.
- **Vision (F8).** Analyse, translate or read aloud a screen region.
- **Read-aloud and speaker diarization** in a separate sidecar process.
- **Knowledge base (F4).** A built-in glossary, commands and patterns; no AI
  call.
- **Stealth mode.** Asks Windows to exclude the overlay from screen capture.
  Off by default; test it with your own meeting software before relying on it.
- **Windows auto-update.** Downloads the installer from GitHub only and checks
  its SHA-256 against the release metadata before running it.

## Install

| Channel | Windows x64 | macOS (Apple Silicon) | Omarchy x86_64 (experimental) |
|---|---|---|---|
| [Stable v0.40.0](https://github.com/PavelLizunov/suflyor/releases/tag/v0.40.0) | Installer | No DMG | Archive |
| [Preview v0.41.0-rc.2](https://github.com/PavelLizunov/suflyor/releases/tag/v0.41.0-rc.2) | Installer | DMG | No archive |
| [Preview v0.41.0-rc.1](https://github.com/PavelLizunov/suflyor/releases/tag/v0.41.0-rc.1) | Installer | DMG | Archive |

Use `rc.2` to try the fix for [truncated manual `+` answers](https://github.com/PavelLizunov/suflyor/issues/366):
with Fast answers off, `+` now requests up to 4096 tokens instead of 600 and
marks replies cut short by the provider's token limit. `rc.1` does not include
this fix. See the `rc.2` release notes for what was and was not tested.

### Windows

1. Download `suflyor-slint-setup.exe` from the stable or preview release above.
   Windows update checks offer stable releases only.
2. Run it. The binary is unsigned, so SmartScreen may warn: **More info**,
   then **Run anyway**.
3. It installs to `%LOCALAPPDATA%\suflyor-slint\` without admin rights.
4. Launch the app. A seven-step wizard sets up AI, speech recognition,
   microphone and system audio.

Settings live in `%APPDATA%\suflyor\config.json`. In **Settings, Audio** you
choose the microphone and the playback device Suflyor captures; a change
applies to the next session.

### macOS (Apple Silicon)

Download `Suflyor-0.41.0-rc.2-macos-arm64.dmg` from the `rc.2` preview and
follow the [macOS installation and permissions guide](docs/macos-install.md)
before the first launch. The package is ad-hoc signed and not notarized, so
Gatekeeper asks for confirmation.

### Omarchy (Linux x86_64)

Download `suflyor-<version>-omarchy-linux-x86_64.tar.zst` from `v0.40.0` or,
for the experimental preview, `v0.41.0-rc.1`. Do not use the `rc.1` archive to
test the `rc.2` fix.
Extract it and run `./install.sh`; on a first installation, run
`omarchy bar put io.github.pavellizunov.suflyor`. No Rust toolchain is required.
The current Omarchy shell, an AVX2 CPU and native audio/capture tools are needed.
Existing settings, models, recordings and bar placement are retained.

The main panel offers quick tile timeouts and tenths-of-a-second countdowns.
See [plugin behavior and capture limitations](omarchy-plugin/README.md) and
[0.39.0 release notes](docs/release-notes-v0.39.0.md). Linux remains an
experimental product target, not a claim of Windows-equivalent capture privacy.

### Local AI (optional)

**Settings, AI providers** separates downloading models from using them.
Download ahead of time without switching text, screenshot or speech-recognition
routes. Choose **Use** to start and verify a downloaded local model before it
becomes the answer provider. On Windows, the built-in engine uses llama.cpp;
an existing compatible Strata installation is another option. Its optional
experimental CPU Vision encoder is downloaded and enabled separately under
**Screenshots (F8)**. On Apple Silicon choose **Managed MLX**. For the standalone
Windows setup script, see [scripts/README.md](scripts/README.md).

### GigaAM-v4 speech recognition (experimental)

To try Russian/English GigaAM-v4 E2E RNN-T, use the existing external STT
connection rather than replacing the in-process GigaAM-v3 ONNX files. For
example, run [CrispASR v0.8.58](https://github.com/CrispStrobe/CrispASR/releases/tag/v0.8.58)
with its [GigaAM-v4 E2E RNN-T Q8_0 GGUF](https://huggingface.co/cstr/gigaam-v4-GGUF/tree/e871032515f71694ac45ee2cc9e1790ec58a718f).
Example for Linux x86-64 with Vulkan:

```sh
crispasr --server --host 127.0.0.1 --port 18086 --gpu-backend vulkan -t 4 -nt \
  -m gigaam-v4-e2e-rnnt-q8_0.gguf
```

In Settings, choose the speech-to-text engine **Local Whisper (whisper.cpp)**
or **External Whisper (whisper-server)**, whichever is shown. Save
`http://127.0.0.1:18086/v1` as the server URL and `gigaam-v4-e2e-rnnt` as the
model ID. Do not append `/audio/transcriptions`. CrispASR uses the weights
loaded by `-m`; setting a model ID in Suflyor does not switch server models.
The URL assumes a same-machine server or a trusted local tunnel. Keep the test
server bound to loopback and leave the optional bearer field empty for this
example. The endpoint receives your audio; do not expose it directly to your
network.

Make a short test recording in each language before trying it in a session.
The existing connection sends WAV chunks, not a native GigaAM-v4 streaming
session. Do not assume Whisper prompt-based spelling bias or a Deck gateway's
dictionary is available on this route. Switch back to your previous STT engine
and settings if the results are worse. Nothing is downloaded or switched
automatically by Suflyor.

## First five minutes

1. On Windows, finish the first-launch wizard. On macOS, follow the
   [setup and permissions guide](docs/macos-install.md). Use
   **Settings → Diagnostics → Check all** to check your setup.
2. The long top bar is the control panel: the microphone and speaker chips
   choose what Suflyor hears, **Start** begins a session, **+ tile** opens a
   manual answer.
3. Speak normally. The bar shows the latest transcript line and its source.
4. Press **F1** for help.

## Hotkeys

| Key | Action |
|---|---|
| **F1** | Help |
| **F3** | Re-ask the last question |
| **F4** | Knowledge base |
| **F6** | Manual tile |
| **F7** | Session archive |
| **F8** | Screen region to Vision AI |
| **Shift+F8** | Translate a screen region |
| **Ctrl+F8** | OCR and read aloud |
| **F9** | Ask the AI now |
| **Shift+F9** | Ask with cloud escalation |
| **Shift+Alt+1** | Read selected text aloud |
| **Shift+Alt+2** | Read an OCR region aloud |
| **Shift+Alt+3** | Pause or resume read-aloud |

All of them are listed in **Settings, Hotkeys**.

## Privacy

- **No telemetry.** Nothing is collected or reported.
- **Local-first option.** With local AI and local speech recognition, audio,
  transcripts and prompts stay on your machine.
- **Secrets stay local.** API keys are stored in `config.json` and sent only to
  the services you configure.
- **Updates are verified** against GitHub release metadata. The installer is
  not Authenticode-signed.

## Limits

- The Linux archive is experimental and targets Omarchy x86_64, not Linux in
  general.
- Windows builds are unsigned; macOS builds are not notarized.
- macOS asks for microphone and system-audio permission, and may ask again
  after an update.
- One user, one session at a time.
- The largest local model needs a GPU with enough memory.
- Capture exclusion is not a guarantee on every recorder.

## More

- User guide (Russian): [docs/GUIDE.md](docs/GUIDE.md)
- Updating and going back a version: [UPGRADING.md](UPGRADING.md)
- Developer overview: [docs/architecture.md](docs/architecture.md)
- Building from source: [CONTRIBUTING.md](CONTRIBUTING.md)
- Reporting a vulnerability: [SECURITY.md](SECURITY.md)

## License

[GPL-3.0](LICENSE)

## Origin

Suflyor is a 100% vibe-coded product. The product owner has not manually read
or written a single line of its source code. Their role has been to choose the
stack, define the product direction, and make technical decisions. The
implementation was produced with Codex, Claude Code, and Qwen Code.
