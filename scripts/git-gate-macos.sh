#!/usr/bin/env bash
set -euo pipefail

# Fast fmt/compile/unit/static-guard checks by default; Clippy for stable --full.
usage() {
  echo "usage: $0 [--full] [--part rust|mlx]" >&2
  exit 1
}

# Local hooks still run the entire gate in order. Each CI part runs in a
# separate VM and must pass the same process and memory checks below.
full=false
part=all
case "${1:-}" in
  --full) full=true; shift ;;
esac
if (($#)); then
  [[ $# == 2 && $1 == --part ]] || usage
  case "$2" in
    rust|mlx) part="$2" ;;
    *) usage ;;
  esac
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
export CARGO_INCREMENTAL=0
export CARGO_BUILD_JOBS=2
export RUST_TEST_THREADS=2

if [[ "$(uname -m)" != "arm64" ]]; then
  echo "macOS gate requires an Apple Silicon arm64 host" >&2
  exit 1
fi

active=()
for name in cargo rustc swift swiftc swift-build swift-test swift-frontend \
  overlay-host suflyor-mlx suflyor-tts suflyor-teratts llama-server whisper-server; do
  if pgrep -x "$name" >/dev/null 2>&1; then
    active+=("$name")
  fi
done
if ((${#active[@]} > 0)); then
  printf 'macOS gate refused: active build/model processes: %s\n' "${active[*]}" >&2
  exit 2
fi

free_percent="$(memory_pressure | awk -F': ' '/System-wide memory free percentage/ {gsub(/%/, "", $2); print $2; exit}')"
if [[ ! "$free_percent" =~ ^[0-9]+$ ]] || ((free_percent < 40)); then
  echo "macOS gate refused: system-wide free memory must be at least 40% (observed ${free_percent:-unknown}%)" >&2
  exit 2
fi
printf 'macOS memory preflight: %s%% free; Cargo jobs=%s; Rust test threads=%s\n' \
  "$free_percent" "$CARGO_BUILD_JOBS" "$RUST_TEST_THREADS"

if [[ $part == all || $part == rust ]]; then
  echo "=== macOS backend ==="
  cargo fmt --manifest-path overlay-backend/Cargo.toml --all -- --check
  if $full; then
    cargo clippy --manifest-path overlay-backend/Cargo.toml --all-targets -- -D warnings
  fi
  cargo test --manifest-path overlay-backend/Cargo.toml

  echo "=== CoreAudio capture lifecycle (simulated devices) ==="
  (
    fixture="$(mktemp -d "${TMPDIR:-/tmp}/suflyor-capture.XXXXXXXX")"
    trap 'rm -f "$fixture/test"; rmdir "$fixture"' EXIT
    xcrun clang -fobjc-arc -fblocks -mmacosx-version-min=14.2 \
      -I overlay-backend/native/macos -framework Foundation -framework CoreAudio \
      overlay-backend/tests/macos_capture_lifecycle.m -o "$fixture/test"
    "$fixture/test"
    echo "=== Selection copy (private pasteboard) ==="
    xcrun clang -fobjc-arc -fblocks -mmacosx-version-min=14.2 \
      -framework AppKit -framework ApplicationServices \
      slint-experiment/tests/macos_clipboard.m -o "$fixture/test"
    "$fixture/test"
  )

  echo "=== macOS portable Slint/UI ==="
  cargo fmt --manifest-path slint-experiment/Cargo.toml --all -- --check
  cargo check --locked --lib --bin slint-replay --bin markdown-spike --bin overlay-host \
    --manifest-path slint-experiment/Cargo.toml
  if $full; then
    cargo clippy --locked --lib --bin slint-replay --bin markdown-spike --bin overlay-host --tests \
      --manifest-path slint-experiment/Cargo.toml -- -D warnings
  fi

  echo "=== macOS Slint tests ==="
  if $full; then
    cargo test --locked --bin slint-replay --manifest-path slint-experiment/Cargo.toml
  fi
  # Resolve Cargo metadata and compile the selected tests once. The two
  # interaction targets use Slint's headless testing backend.
  guards=(
    audio_settings_guard
    codex_copy_guard
    design_guard
    i18n_guard
    icon_guard
    lock_chip_geometry_guard
    lock_mode_menu_guard
    lock_mode_menu_interaction
    macos_app_packaging_guard
    macos_capture_watchdog_guard
    macos_global_hotkeys_guard
    macos_popups_guard
    macos_settings_guard
    macos_text_ask_guard
    macos_tile_manager_guard
    macos_ui_callbacks_guard
    mlx_lifecycle_guard
    native_lifecycle_guard
    native_macos_status_guard
    native_macos_window_guard
    native_screen_guard
    overlay_bar_geometry
    rc3_regression_guard
    settings_download_lifecycle
    settings_provider_geometry
    settings_reset_guard
    tera_tts_layout_guard
    tile_player_layout_guard
    tray_guard
    tts_speech_policy_guard
    version_guard
  )
  targets=()
  for guard in "${guards[@]}"; do targets+=(--test "$guard"); done
  cargo test --locked --lib --bin overlay-host --manifest-path slint-experiment/Cargo.toml "${targets[@]}"
fi

if [[ $part == all || $part == mlx ]]; then
  echo "=== macOS MLX sidecar (locked) ==="
  test -f suflyor-mlx/Package.resolved
  swift test --package-path suflyor-mlx --jobs 2 --disable-automatic-resolution
  swift build --package-path suflyor-mlx -c release --jobs 2 --disable-automatic-resolution
  mlx_metallib="$(suflyor-mlx/Scripts/build-metallib.sh release)"
  test -s "$mlx_metallib"
fi

if [[ $part == all || $part == rust ]]; then
  echo "=== macOS TTS sidecar ==="
  cargo fmt --manifest-path suflyor-tts/Cargo.toml --all -- --check
  if $full; then
    cargo clippy --locked --manifest-path suflyor-tts/Cargo.toml --all-targets -- -D warnings
  fi
  cargo test --locked --manifest-path suflyor-tts/Cargo.toml

  echo "=== macOS WSOLA sidecar ==="
  cargo fmt --manifest-path suflyor-wsola/Cargo.toml --all -- --check
  if $full; then
    cargo clippy --locked --manifest-path suflyor-wsola/Cargo.toml --all-targets -- -D warnings
  fi
  cargo test --locked --manifest-path suflyor-wsola/Cargo.toml

  echo "=== macOS TeraTTS sidecar ==="
  cargo fmt --manifest-path suflyor-teratts/Cargo.toml --all -- --check
  if $full; then
    cargo clippy --locked --manifest-path suflyor-teratts/Cargo.toml --all-targets -- -D warnings
  fi
  cargo test --locked --manifest-path suflyor-teratts/Cargo.toml
fi

if [[ $part == all ]]; then
  echo "All macOS compile-seam layers green."
else
  echo "macOS compile-seam gate passed ($part)."
fi
