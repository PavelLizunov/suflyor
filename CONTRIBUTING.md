# Contributing to suflyor

Single-user pet project, but if you fork or want to send a PR — here's the lay of the land. The app is **pure Rust + [Slint](https://slint.dev)** (no Node, no browser engine).

## Setup

**Prerequisites:**
- Windows 10/11 for the Windows product (WASAPI + Win32 native APIs). The macOS port builds on Apple Silicon; see the macOS block below.
- Rust and Cargo via rustup. On Windows use `rustup default stable-msvc` and
  Visual Studio Build Tools 2022 with the C++ workload.

**One-time:**
```bash
git clone https://github.com/PavelLizunov/suflyor.git
cd suflyor
git config core.hooksPath .githooks
```

**Dev loop:**
```bash
cd slint-experiment
cargo run --bin overlay-host          # builds + launches the overlay
```

`.slint` UI files are compiled at build time (via `build.rs` + `slint-build`); editing them triggers a rebuild on the next `cargo run`.

**Build the Windows installer**

Install NSIS 3 with `winget install --id NSIS.NSIS -e` or `scoop install nsis`.
The packaging script looks for `makensis.exe` in the NSIS folder under either
Program Files directory or in the current user’s Scoop installation.
Run the script from the repository root.
```powershell
scripts\build-slint-release.ps1 -Installer
# → slint-experiment\target\release\bundle\suflyor-slint-setup.exe (NSIS)
```

**Build the macOS package**

Use Apple Silicon, macOS 14.2 or later, Rust and Swift 6.1 or later. The bundled
MLX helper also needs the Metal toolchain. With Xcode installed and selected,
run `xcodebuild -downloadComponent MetalToolchain` if it is missing. Check
`swift --version`, `xcrun -f metal` and `xcrun -f metallib`. A Command Line
Tools installation also works when macOS has already mounted the signed Metal
toolchain detected by `suflyor-mlx/Scripts/build-metallib.sh`.
Run these commands from the repository root.
```bash
./slint-experiment/scripts/build-macos-dmg.sh
# → slint-experiment/target/bundle/Suflyor-<version>-macos-arm64.dmg

# Optional personal-build identity from the login Keychain (exact SHA-1):
SUFLYOR_MACOS_SIGN_IDENTITY="<40-hex certificate SHA-1>" \
  ./slint-experiment/scripts/build-macos-dmg.sh
```
The identity must already exist as a code-signing identity in the login Keychain. Its private key is never stored in this repository.

## Tests / gates

The gate depends on the change; `AGENTS.md`, "Verification routing", owns the
rule. `scripts/git-gate-native.ps1 manual` classifies the diff as docs (a
whitespace check, no build) or targeted (fmt, compile and tests of the affected
crate, without Clippy). The full gate is for a stable release:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/ci.ps1
```

It runs fmt, clippy with warnings denied and the full tests of all five crates,
plus the i18n guard and a compile check for the `ui-mcp` QA feature. Do not
replace a crate's tests with `cargo test --lib`; that skips integration guard
tests.

Visible UI changes also require the repository's Slint MCP audit against the
exact binary being reviewed. Keep matching before/after screenshots for every
changed surface. Shared Settings layout changes require every sidebar entry
(currently 17) at 720×600, followed by the platform's complete shortcut smoke test.
Windows registers 13 shortcuts: F1, F3, F4, F6, F7, F8, Shift+F8, Ctrl+F8,
F9, Shift+F9, and Shift+Alt+1/2/3. Wayland uses those same shortcuts plus
Super+F9 (microphone PTT press and release), Super+Shift+F9 (system-audio PTT
press and release), and Super+F10 (show). That is 18 Hyprland binding entries,
including the two release bindings.

The MCP server is compiled in **only** by the `ui-mcp` Cargo feature;
`SLINT_MCP_PORT` / `SLINT_EMIT_DEBUG_INFO` alone do not enable it. Build the
audited binary with Slint debug metadata enabled at compile time:

```powershell
$env:SLINT_EMIT_DEBUG_INFO="1"
cargo build --locked --bin overlay-host --features ui-mcp --manifest-path slint-experiment/Cargo.toml
```

Audit that exact binary. See `.agents/skills/slint-mcp-ui-audit/SKILL.md` for
the launch and evidence procedure.

## Project layout

```
slint-experiment/        # the product: `overlay-host` binary
  src/bin/overlay_host.rs # thin entrypoint
  src/bin/overlay_host/   # multi-window manager, callbacks, settings, tiles, diagnostics
  src/                    # app_state, slint_session, win32 (HWND helpers), markdown, …
  ui/*.slint              # overlay_bar / tile / palette / settings_panel + tokens
  translations/ru/…/*.po  # bundled RU translation (gettext-style, msgctxt-free)
overlay-backend/         # shared crate (no UI): audio, stt, ai, persistence, journal, kb, config
  knowledge/*.md          # embedded KB — glossary + commands + patterns
suflyor-tts/             # separate read-aloud/diarization sidecar; voices/models install on demand
scripts/                 # build-slint-release.ps1, ci.ps1, capture/click helpers
docs/                    # ADRs + migration history (the React→Slint move)
.claude/                 # Claude Code hooks (git-gate, etc.)
README.md                # user-facing
```

## Critical invariants (DO NOT BREAK)

- Transparent always-on-top windows are set via Win32 in `slint-experiment/src/win32.rs` (`make_transparent_overlay`/`_tile`, `set_always_on_top`, `set_stealth`). Apply them after the HWND exists (a short Timer after `show()`).
- Tile windows are not `Send`; spawn them on the UI thread. Cross-thread work (record/STT/AI) ships results back via an mpsc channel drained by a UI-thread Timer, or `slint::invoke_from_event_loop` with a `slint::Weak` (Weak IS Send).
- Slint+skia font fallback renders some glyphs (✕ ✓ ⏹ …) as empty boxes — prefer ASCII or a `Rectangle` over an exotic glyph.
- gettext matches by exact msgid; `build.rs` uses `DefaultTranslationContext::None`, so the `.po` is context-free and every `@tr("…")` string must have an exact matching `msgid`.

## Code style

- Rust: `cargo fmt` (4-space). Comments explain WHY, not WHAT; cite live-test / bug-hunt origin where relevant.
- Crate lints deny `unwrap_used` / `expect_used` / `panic` — use `?`, `match`, `unwrap_or_*`.
- Commit messages: imperative mood, first line < 70 chars, body explains motivation + tradeoffs.
- Work on a `codex/<task>` branch and open a PR. Never push directly to `master`.
- Never commit API keys, `%APPDATA%\suflyor\config.json`, private transcripts,
  local paths, LAN addresses, or screenshots containing them.

## Version bump / release

Releases and tags are owner-triggered only. When explicitly requested, keep
`slint-experiment/Cargo.toml` and `scripts/slint-installer.nsi`
(`PRODUCT_VERSION`) in sync, together with the product lockfile and both macOS
Info.plist version fields. RCs use the selected native gate; owner-authorized
stable publication uses the full gate. Build Windows packages with
`scripts\build-slint-release.ps1 -Installer`. The release procedure is
`.agents/skills/source-command-release/SKILL.md`.

After a GitHub release is published, `.github/workflows/docs-after-release.yml`
updates the README's latest-release marker only when it differs, using an
automation branch and a reviewable PR. If repository policy blocks PR creation,
it opens a fallback issue instead. It never writes directly to `master`.

Validate this workflow without a product build:

```powershell
pwsh -NoProfile -File .github/scripts/test-release-docs.ps1
```

## Security

- `%APPDATA%\suflyor\config.json` holds live API credentials. NEVER print its contents to chat, logs, or screenshots.
- The diagnostic dump and copied report blank secrets and redact local paths.

## License

GPL-3.0
