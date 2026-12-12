#!/usr/bin/env bash
# Disposable hosted runner only. No use of the developer's audio or clipboard.
set -euo pipefail
umask 077
[[ "${RUNNER_ENVIRONMENT:-}" == github-hosted && -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]]
scratch=$(mktemp -d "${RUNNER_TEMP:?}/suflyor-desktop.XXXXXXXX")
export XDG_RUNTIME_DIR="$scratch/runtime"
export PIPEWIRE_RUNTIME_DIR="$XDG_RUNTIME_DIR"
export PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native"
unset WAYLAND_DISPLAY DISPLAY
mkdir -m 700 "$XDG_RUNTIME_DIR"
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait || true
  rm -rf -- "$scratch"
}
trap cleanup EXIT

# All external audio clients connect to this session's private Pulse socket.
pipewire >"$scratch/pw.log" 2>&1 &
pids+=("$!")
for _ in {1..100}; do
  [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break
  sleep 0.1
done
test -S "$XDG_RUNTIME_DIR/pipewire-0"
wireplumber >"$scratch/wp.log" 2>&1 &
pids+=("$!")
pipewire-pulse >"$scratch/pulse.log" 2>&1 &
pids+=("$!")
for _ in {1..100}; do
  if pactl info >/dev/null 2>&1; then break; fi
  sleep 0.1
done
pactl info | grep -i 'PipeWire'
export SUFLYOR_TEST_AUDIO_SINK=suflyor_qa
export SUFLYOR_TEST_AUDIO_SOURCE=suflyor_qa.monitor
pactl load-module module-null-sink sink_name="$SUFLYOR_TEST_AUDIO_SINK" rate=48000 channels=2
for _ in {1..100}; do
  if pactl list short sources | cut -f2 | grep -Fxq "$SUFLYOR_TEST_AUDIO_SOURCE"; then break; fi
  sleep 0.1
done
pactl set-default-sink "$SUFLYOR_TEST_AUDIO_SINK"
pactl set-default-source "$SUFLYOR_TEST_AUDIO_SOURCE"
pactl set-sink-volume "$SUFLYOR_TEST_AUDIO_SINK" 100%
pactl set-sink-mute "$SUFLYOR_TEST_AUDIO_SINK" 0
pactl get-default-sink | grep -Fx "$SUFLYOR_TEST_AUDIO_SINK"
pactl get-default-source | grep -Fx "$SUFLYOR_TEST_AUDIO_SOURCE"
# Keep the sink clock active between short fixtures. Both native capture
# paths hear the same generated signal. This does not emulate a physical mic.
pacat --playback --device="$SUFLYOR_TEST_AUDIO_SINK" --raw --rate=48000 --channels=2 </dev/zero &
pids+=("$!")

export SUFLYOR_TEST_MODEL_ROOT="$scratch/models"
# "Внимание, проверка связи." synthesized with the app's Piper Irina medium
# voice (speed 1), converted to 16 kHz mono s16 PCM and normalized to -3 dB.
# Use identical input on every runner. eSpeak lost both test words even
# during direct file transcription, before any PipeWire capture.
export SUFLYOR_TEST_SPEECH_WAV="$PWD/.github/scripts/fixtures/connection-ru.wav"
test -r "$SUFLYOR_TEST_SPEECH_WAV"

# A changed Cargo filter must never count an empty test suite as a pass.
run_ignored() {
  local count=$1
  shift
  timeout 15m cargo test "$@" -- --ignored --test-threads=1 | tee "$scratch/result.log"
  grep -Fq "test result: ok. $count passed; 0 failed" "$scratch/result.log"
}
run_ignored 3 --manifest-path overlay-backend/Cargo.toml --lib audio::tests::live_
run_ignored 2 --manifest-path overlay-backend/Cargo.toml --test linux_speech_acceptance

# Validate the real Wayland clipboard protocol in a separate headless session.
# Compositor-specific capture and shortcuts still need Hyprland.
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
printf 'xwayland disable\n' >"$scratch/sway.conf"
sway -c "$scratch/sway.conf" >"$scratch/compositor.log" 2>&1 &
pids+=("$!")
for _ in {1..100}; do
  for sock in "$XDG_RUNTIME_DIR"/wayland-*; do
    if [[ -S "$sock" ]]; then
      export WAYLAND_DISPLAY="${sock##*/}"
      break 2
    fi
  done
  sleep 0.1
done
test -S "$XDG_RUNTIME_DIR/${WAYLAND_DISPLAY:?}"
run_ignored 1 --manifest-path slint-experiment/Cargo.toml --locked --no-default-features \
  --features ui-mcp --test linux_platform wayland_clipboard_round_trip
