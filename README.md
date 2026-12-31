# Suflyor

A native meeting and interview assistant for Windows, with an Apple Silicon
macOS preview and an experimental Omarchy plugin. It transcribes meetings in
real time and answers technical questions through an LLM, cloud or fully local,
in small floating windows ("tiles") beside the meeting window.

<!-- latest-release:start -->
Latest published build: [v0.42.0](https://github.com/PavelLizunov/suflyor/releases/tag/v0.42.0).
<!-- latest-release:end -->
The link above tracks the latest stable release. For platform-specific
downloads, see [Install](#install). The `master` branch may contain unreleased
work.

Windows 10/11 and Apple Silicon macOS 14.2+. Single user, no telemetry.
Interface in English and Russian, switchable at runtime. Windows and Mac use Rust and
[Slint](https://slint.dev). The Omarchy shell uses a QML plugin and a Rust host.

![Overlay bar, Glacier theme](docs/showcase/overlay-bar-glacier.png)

![AI answer tile](docs/showcase/tile-answer.png)

More screenshots: [docs/showcase/](docs/showcase/).

## What it does

- **Cloud or local AI.** A cloud LLM through an OpenAI-compatible bridge, a
  managed llama.cpp with Gemma profiles (CUDA or CPU), or managed MLX on Apple
  Silicon.
- **Speech-to-text.** Groq Whisper in the cloud, a local whisper.cpp server, or
  in-process GigaAM. GigaAM v4 INT8 and INT4 support Russian and
  English. GigaAM v3 INT8 supports Russian.
- **Overlay bar.** Always on top: session status, live transcript, microphone
  and system-audio toggles, timer.
- **AI tiles.** Markdown answers with pin, maximize, copy and follow-up.
  A question detector can open them automatically or collect questions for
  review. In **Settings → Auto-tiles**, choose the question queue and start
  a new session. The queue uses rules by default. Optional T-Decision models
  (0.8B or 2B) run locally with a compatible llama-server.
  Open **Questions** to inspect the original transcript or request an answer
  in a new tile or an existing text conversation.
- **Meeting summary.** One click; long sessions are processed in chunks.
- **Recording and archive (F7).** New sessions use separate Opus tracks
  for the microphone and system audio. Search transcripts and jump to a
  phrase in the player. Existing WAV recordings remain available.
- **Personal memory.** Your terms and names are injected into answers.
  Candidates found in sessions wait for your review.
- **Vision (F8).** Analyse, translate or read aloud a screen region.
- **Read-aloud and speaker diarization.** Download a local voice or choose
  a subscription voice if available. Online voices send the text to the service.
- **Knowledge base (F4).** A built-in glossary, commands and patterns; no AI
  call.
- **Stealth mode.** Asks Windows to exclude the overlay from screen capture.
  Off by default; test it with your own meeting software before relying on it.
- **Windows auto-update.** Downloads the installer from GitHub only and checks
  its SHA-256 against the release metadata before running it.

## Install

| Channel | Windows x64 | macOS (Apple Silicon) | Omarchy x86_64 (experimental) |
|---|---|---|---|
| [Latest stable](https://github.com/PavelLizunov/suflyor/releases/latest) | Installer | DMG | Archive |
| [Previews](https://github.com/PavelLizunov/suflyor/releases) | Installer | DMG | Archive |

The **[0.43.0 release notes](docs/release-notes-v0.43.0.md)** explain where to
find the setup wizard, choose a model, check recording readiness on Omarchy
and try early local answers. Choose the same release tag for all devices and
check each download against its `SHA256SUMS.txt`. Preview updates are manual.

### Local speech recognition

Open **Settings → STT → Local GigaAM**. Choose **v4 INT8** (231 MiB) or
**v4 INT4** (145 MiB), then select **Download / Resume**. Both run on the
CPU. Downloads are separate from **v3 INT8** (214 MiB). An existing v3
installation stays on disk.

The selected model changes after the package passes verification and loads.
You can cancel a download and resume it later. To switch back to an installed
model, choose it and click **Use this model**. Start a new session for the
change to take effect. Switching speech recognition to local leaves your
chosen AI answer provider unchanged.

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

Download the Apple Silicon DMG from a release that includes it and
follow the [macOS installation and permissions guide](docs/macos-install.md)
before the first launch. The package is ad-hoc signed and not notarized, so
Gatekeeper asks for confirmation. Check system audio before a meeting.
The capture test can time out on some Macs.

### Omarchy (Linux x86_64)

Download `suflyor-<version>-omarchy-linux-x86_64.tar.zst` from the stable or preview
release above.
Extract it and run `./install.sh`; on a first installation, run
`omarchy bar put io.github.pavellizunov.suflyor`. No Rust toolchain is required.
The current Omarchy shell, an AVX2 CPU and native audio/capture tools are needed.
Existing settings, models, recordings and bar placement are retained.

The main panel offers quick tile timeouts and tenths-of-a-second countdowns.
See [plugin behavior and capture limitations](omarchy-plugin/README.md) for
details. Check screen-sharing behavior with your own meeting software.

### Local AI (optional)

Open **Settings → AI models**. On Windows and Omarchy, **On this PC**
lists installed models, **Servers** lets you choose a server and model ID,
and **Cloud services** includes Ninitux AI. Open **Download models** to
browse the catalogue. **Check compatibility** installs the Strata tools
and checks this computer without downloading model weights. Unchecked
variants stay separate from incompatible ones. A verified subscription
reuses the saved link. Use **Change subscription link** to replace it.

Download ahead of time without switching text, screenshot or speech-recognition
routes. Choose **Use** to start and verify a downloaded local model before it
becomes the answer provider. On Windows, the built-in engine uses llama.cpp;
an existing compatible Strata installation is another option. Its optional
experimental CPU Vision encoder is downloaded and enabled separately under
**Screenshots (F8)**. On Apple Silicon choose **Managed MLX**. For the standalone
Windows setup script, see [scripts/README.md](scripts/README.md).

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

These are the default shortcuts. Open **Settings → Hotkeys** to check
availability, change a binding or restore the defaults.

## Privacy

- **No usage telemetry.** Downloads and update checks use the network.
- **Local processing.** Select local speech recognition and local AI. Check
  the routes for screenshots, read-aloud, web tools and cloud escalation
  separately before using sensitive material.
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
