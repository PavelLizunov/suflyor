#!/usr/bin/env bash
# Published x86_64 daemon and shell protocol. The real shell needs Hyprland.
set -euo pipefail

[[ "${RUNNER_ENVIRONMENT:-}" == github-hosted ]]
scratch="$(mktemp -d "${RUNNER_TEMP:?}/suflyor-rc.XXXXXXXX")"
pid=''
cleanup() {
  if [[ -n "$pid" ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" || true
  fi
  rm -rf -- "$scratch"
}
trap cleanup EXIT

name="suflyor-${RC_TAG#v}-omarchy-linux-x86_64"
curl --fail --silent --show-error --location --retry 2 --max-time 180 \
  -o "$scratch/package.tar.zst" \
  "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/releases/download/$RC_TAG/$name.tar.zst"
printf '%s  %s\n' "$RC_ARCHIVE_SHA256" "$scratch/package.tar.zst" | sha256sum -c -
tar --zstd -xf "$scratch/package.tar.zst" -C "$scratch"
pkg="$scratch/$name"
grep -Fxq "commit=$RC_COMMIT" "$pkg/BUILD.txt"
grep -Fxq "tree=$RC_TREE" "$pkg/BUILD.txt"
grep -Fxq "version=${RC_TAG#v}" "$pkg/BUILD.txt"
test -s "$pkg/omarchy-plugin/settings/TabStt.qml"
bash -n "$pkg/install.sh"
bash -n "$pkg/scripts/install-omarchy-plugin.sh"
for bin in overlay-host suflyor-tts suflyor-teratts; do
  test -x "$pkg/bin/$bin"
  deps="$(ldd "$pkg/bin/$bin")"
  if [[ "$deps" == *"not found"* ]]; then
    echo "Missing runtime dependency for $bin" >&2
    exit 1
  fi
done

export HOME="$scratch/home" XDG_RUNTIME_DIR="$scratch/runtime"
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR"
"$pkg/bin/overlay-host" >"$scratch/host.log" 2>&1 &
pid=$!
python3 tools/remote-ui/smoke.py "$XDG_RUNTIME_DIR/suflyor/shell.sock" "$scratch/messages.jsonl"
kill -0 "$pid"
