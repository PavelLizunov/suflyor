# macOS in-app update candidate

Baseline: `aa2096c048ad7c611d78c48641593d8ff4b65fe7`, on Mac mini, synthetic
profiles in English and Russian, default Settings window and theme, top of
Backup. Slint MCP screenshots: `en-backup.png` and `ru-backup.png`; baseline
process exit: `0`. No update was offered on macOS.

## Micro-spec

- Check only the official stable release. On Apple Silicon offer only its exact
  versioned macOS DMG, with an exact official URL and a valid API SHA-256.
- Verify downloaded bytes and disk image format before handing off to macOS.
  Use bounded downloads and do not disable quarantine or Gatekeeper.
- Keep the running app and its data unchanged. Finder handles the explicit
  replacement; no automatic quit, relaunch, or application replacement.
- Test version and artifact selection, invalid checksums/payloads, and EN/RU
  Settings before/after; actual replacement and data retention are separate QA.
