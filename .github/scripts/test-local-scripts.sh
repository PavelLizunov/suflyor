#!/usr/bin/env bash
# Exercise the real hook and Linux installers with disposable Git, XDG and
# application trees. Desktop commands and all application binaries are stubs.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/share" XDG_STATE_HOME="$tmp/state"
export SUFLYOR_BUILD_DIR="$tmp/build" SUFLYOR_BIN_DIR="$tmp/bin" SUFLYOR_PREFIX="$tmp/native"
export SUFLYOR_HYPR_CONFIG="$tmp/hyprland.lua" SUFLYOR_PLUGIN_PREFIX="$tmp/with spaces & \$literal"
export PATH="$tmp/stubs:/usr/bin:/bin" TRACE="$tmp/trace" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
mkdir -p stubs home bin build scripts omarchy-plugin
for tool in systemctl update-desktop-database omarchy omarchy-shell pactl parec paplay grim slurp \
    wl-copy wl-paste hyprctl xdg-open; do ln -s /usr/bin/true "stubs/$tool"; done
printf '#!/bin/sh\necho rus\necho eng\n' > stubs/tesseract
chmod +x stubs/tesseract
cat > stubs/powershell.exe <<'SH'
#!/bin/sh
echo "$*" >> "$TRACE"
SH
chmod +x stubs/powershell.exe
reject() {
    if "$@" >"$tmp/output" 2>&1; then echo "Unexpected success: $*" >&2; exit 1; fi
}

# Validate every push ref before running the checked-out candidate.
git init -q
git config core.hooksPath unused-hooks
git config user.name Fixture
git config user.email fixture@example.invalid
git commit -q --allow-empty -m base
base=$(git rev-parse HEAD)
git commit -q --allow-empty -m head
tip=$(git rev-parse HEAD)
zero=0000000000000000000000000000000000000000
hook="$root/.githooks/pre-push"
reject sh "$hook" <<< "refs/heads/old $base refs/heads/old $tip"
sh "$hook" <<< "(delete) $zero refs/heads/old $base"
[[ ! -f "$TRACE" ]]
sh "$hook" <<< "HEAD $tip refs/heads/topic $base"
grep -Fq "push -Base $base -PushTip $tip" "$TRACE"
sh "$hook" <<< "HEAD $tip refs/heads/new $zero"
grep -Fq "push -Base $(git mktree </dev/null) -PushTip $tip" "$TRACE"

# Never replace a foreign command or guess how to repair a damaged config.
for exe in overlay-host suflyor-tts suflyor-teratts; do
    printf '#!/bin/sh\n# remote-ui platform is not installed\necho "$*" >> "$TRACE"\n' > "build/$exe"
    chmod +x "build/$exe"
done
native="$root/scripts/install-linux.sh"
echo '-- user config' > hyprland.lua
echo 'user command' > bin/suflyor
reject bash "$native"
grep -Fxq 'user command' bin/suflyor
rm bin/suflyor
ln -s /other/command bin/suflyor
reject bash "$native"
[[ "$(readlink bin/suflyor)" == /other/command ]]
rm bin/suflyor
for marker in BEGIN END; do
    echo "-- $marker SUFLYOR NATIVE" > hyprland.lua
    reject bash "$native"
    reject bash "$native" uninstall
    grep -Fxq -- "-- $marker SUFLYOR NATIVE" hyprland.lua
done
[[ ! -e native ]]
echo '-- user config' > hyprland.lua
bash "$native"
bash "$native"
[[ "$(readlink bin/suflyor)" == "$SUFLYOR_PREFIX/launch" ]]
[[ "$(grep -c '^dofile(' hyprland.lua)" == 1 ]]
bash "$native" uninstall
[[ ! -L bin/suflyor && "$(cat hyprland.lua)" == '-- user config' ]]

# A lost private compositor must report the launcher's actual fallback.
session="$root/scripts/hyprland-capture/session.sh"
bash "$session" enable "$tmp/build/suflyor-tts"
bash "$session" status | grep -F 'Next uwsm login: Suflyor clean capture'
rm build/suflyor-tts
bash "$session" status | grep -F 'Next uwsm login: stock'
bash "$session" disable

# Verify the launcher with shell metacharacters and retain unrelated data.
cp "$root/scripts/install-omarchy-plugin.sh" scripts/
echo '{"entryPoints":{"bar":"Bar.qml"}}' > omarchy-plugin/manifest.json
echo 'Item {}' > omarchy-plugin/Bar.qml
mkdir -p build/speech-gpu build/nemotron "$SUFLYOR_PLUGIN_PREFIX"
mkdir "$SUFLYOR_PLUGIN_PREFIX/.speech-gpu.new"
echo old > "$SUFLYOR_PLUGIN_PREFIX/.speech-gpu.new/library"
echo current > build/speech-gpu/library
echo old > "$SUFLYOR_PLUGIN_PREFIX/suflyord"
ln -s Bar.qml omarchy-plugin/invalid
reject bash scripts/install-omarchy-plugin.sh
grep -Fxq old "$SUFLYOR_PLUGIN_PREFIX/suflyord"
rm omarchy-plugin/invalid
rm "$SUFLYOR_PLUGIN_PREFIX/suflyord"
bash scripts/install-omarchy-plugin.sh
grep -Fxq current "$SUFLYOR_PLUGIN_PREFIX/speech-gpu/library"
plugin="$XDG_CONFIG_HOME/omarchy/plugins/io.github.pavellizunov.suflyor"
"$plugin/bin/suflyord" probe
grep -Fxq probe "$TRACE"
rm "$SUFLYOR_PLUGIN_PREFIX/nemotron/.suflyor-omarchy-runtime"
echo retained > "$SUFLYOR_PLUGIN_PREFIX/nemotron/user"
bash scripts/install-omarchy-plugin.sh uninstall
[[ ! -e "$SUFLYOR_PLUGIN_PREFIX/speech-gpu" && ! -e "$plugin" ]]
grep -Fxq retained "$SUFLYOR_PLUGIN_PREFIX/nemotron/user"
grep -Fxq old "$SUFLYOR_PLUGIN_PREFIX/.speech-gpu.new/library"
echo 'Local hook and installer fixtures passed.'
