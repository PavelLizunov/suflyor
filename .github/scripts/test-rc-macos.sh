#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
scratch="$(mktemp -d "${RUNNER_TEMP:?}/suflyor-rc-smoke.XXXXXX")"
mount_dir="$scratch/mount"
app_pid=''
launcher_pid=''
mounted=false
cleanup() {
  if [[ -n "$app_pid" ]]; then
    kill "$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
  fi
  if [[ -n "$launcher_pid" ]]; then
    kill "$launcher_pid" 2>/dev/null || true
    wait "$launcher_pid" 2>/dev/null || true
  fi
  if $mounted; then
    hdiutil detach -quiet "$mount_dir" || return 1
  fi
  rm -rf -- "$scratch"
}
trap cleanup EXIT

case "${1:-}" in
  package)
    [[ "${RUNNER_ENVIRONMENT:-}" == github-hosted ]]
    asset="Suflyor-${RC_TAG#v}-macos-arm64.dmg"
    dmg="$scratch/$asset"
    curl --fail --silent --show-error --location --retry 2 --max-time 180 -o "$dmg" \
      "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/releases/download/$RC_TAG/$asset"
    printf '%s  %s\n' "$RC_DMG_SHA256" "$dmg" | shasum -a 256 -c - >/dev/null
    printf 'RC commit=%s DMG SHA-256=%s\n' "$RC_COMMIT" "$RC_DMG_SHA256"

    mkdir "$mount_dir"
    hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount_dir" "$dmg"
    mounted=true
    [[ "$(readlink "$mount_dir/Applications")" == /Applications ]]
    test -s "$mount_dir/Install Suflyor.txt"
    app="$mount_dir/Suflyor.app"
    codesign --verify --deep --strict "$app"
    [[ "$(/usr/libexec/PlistBuddy -c 'Print :SuflyorReleaseVersion' "$app/Contents/Info.plist")" == "${RC_TAG#v}" ]]
    for executable in overlay-host suflyor-mlx suflyor-tts suflyor-teratts; do
      test -x "$app/Contents/MacOS/$executable"
    done
    ditto "$app" "$scratch/Suflyor.app"
    hdiutil detach -quiet "$mount_dir"
    mounted=false
    echo 'Published DMG, bundle structure and code signature: PASS'

    mkdir -m 700 "$scratch/home"
    app_log="$scratch/home/Library/Application Support/suflyor/overlay-host.log"
    HOME="$scratch/home" "$scratch/Suflyor.app/Contents/MacOS/overlay-host" >"$scratch/launch.log" 2>&1 &
    app_pid=$!
    for ((attempt = 0; attempt < 120; attempt++)); do
      if ! kill -0 "$app_pid" 2>/dev/null; then
        echo 'Packaged macOS app exited before the UI event loop.' >&2
        exit 1
      fi
      logs=("$scratch/launch.log")
      if [[ -f "$app_log" ]]; then logs+=("$app_log"); fi
      if grep -Fq 'PANIC:' "${logs[@]}"; then
        echo 'Packaged macOS app panicked during startup.' >&2
        exit 1
      fi
      if grep -Fq "overlay-host $RC_TAG start" "${logs[@]}" &&
         grep -Fq '[overlay-host] auto-enabling sys capture on startup' "${logs[@]}"; then
        sleep 2
        kill -0 "$app_pid"
        if grep -Fq 'PANIC:' "${logs[@]}"; then exit 1; fi
        echo 'Packaged macOS app startup: PASS'
        exit 0
      fi
      sleep 0.25
    done
    echo 'Packaged macOS app did not reach its UI event loop.' >&2
    exit 1
    ;;
  audio)
    src="$root/rc-source"
    [[ "$(git -C "$src" rev-parse HEAD)" == "$RC_COMMIT" ]]
    cp "$root/.github/scripts/rc_system_audio_smoke.rs" "$src/overlay-backend/examples/rc_system_audio_smoke.rs"
    export CARGO_TARGET_DIR="$scratch/target"
    cargo build --manifest-path "$src/overlay-backend/Cargo.toml" --example rc_system_audio_smoke

    app="$scratch/SuflyorAudioSmoke.app"
    mkdir -p "$app/Contents/MacOS"
    cp "$CARGO_TARGET_DIR/debug/examples/rc_system_audio_smoke" "$app/Contents/MacOS/rc_system_audio_smoke"
    plist="$app/Contents/Info.plist"
    cp "$src/slint-experiment/macos/Info.plist" "$plist"
    /usr/libexec/PlistBuddy -c 'Set :CFBundleExecutable rc_system_audio_smoke' \
      -c 'Set :CFBundleIdentifier com.ninitux.suflyor.audio-smoke' "$plist"
    codesign --force --sign - "$app"

    printf 'CoreAudio probe source commit=%s (LaunchServices)\n' "$RC_COMMIT"
    probe_log="$scratch/probe.log"
    pid_file="$scratch/probe.pid"
    touch "$probe_log"
    /usr/bin/open -n -W --stdout "$probe_log" --stderr "$scratch/probe.stderr" "$app" --args "$pid_file" &
    launcher_pid=$!
    for ((attempt = 0; attempt < 200; attempt++)); do
      if [[ -z "$app_pid" && -s "$pid_file" ]]; then
        pid="$(cat "$pid_file")"
        if [[ "$pid" =~ ^[1-9][0-9]+$ ]]; then app_pid="$pid"; fi
      fi
      if ! kill -0 "$launcher_pid" 2>/dev/null; then
        status=0
        wait "$launcher_pid" || status=$?
        launcher_pid=''
        app_pid=''
        cat "$probe_log"
        if [[ -f "$scratch/probe.stderr" ]]; then cat "$scratch/probe.stderr"; fi
        if [[ "$status" == 0 ]] && grep -Fxq 'CoreAudio cue capture: PASS' "$probe_log"; then
          exit 0
        fi
        echo 'The macOS audio probe exited without a confirmed cue.' >&2
        exit 1
      fi
      sleep 0.25
    done
    cat "$probe_log"
    if [[ -f "$scratch/probe.stderr" ]]; then cat "$scratch/probe.stderr"; fi
    echo 'CoreAudio probe timed out; capture remains unverified.' >&2
    if [[ -n "$app_pid" ]] && /usr/bin/sample "$app_pid" 1 10 -file "$scratch/sample.txt" >/dev/null 2>&1; then
      stack='AudioHardwareCreateProcessTap|AudioHardwareCreateAggregateDevice|AudioDeviceCreateIOProcIDWithBlock|AudioDeviceStart|AudioObjectGetPropertyData|system_capture_start|classify_output_probe|TCCAccess[A-Za-z_]*'
      symbols="$(grep -Eo "$stack" "$scratch/sample.txt" | sort -u || true)"
      if [[ -n "$symbols" ]]; then
        printf 'Probe stack symbols at timeout:\n%s\n' "$symbols"
      else
        echo 'Probe stack had no matching CoreAudio/TCC symbols.'
      fi
    else
      echo 'Could not sample the timed-out probe on this runner.'
    fi
    tcc_count="$(/usr/bin/log show --last 2m --style compact \
      --predicate 'subsystem == "com.apple.TCC" AND eventMessage CONTAINS[c] "kTCCServiceAudioCapture"' \
      2>/dev/null | awk '/kTCCServiceAudioCapture/ { count++ } END { print count+0 }')" || tcc_count=unavailable
    printf 'System audio TCC log event count (runner-wide): %s\n' "$tcc_count"
    exit 1
    ;;
  *) echo "usage: $0 package|audio" >&2; exit 2 ;;
esac
