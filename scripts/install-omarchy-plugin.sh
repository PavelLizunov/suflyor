#!/usr/bin/env bash
# Install Suflyor as the Omarchy plugin io.github.pavellizunov.suflyor from a
# prebuilt `--features remote-ui` overlay-host (docs/OMARCHY-PLUGIN-DESIGN.md).
# User data, configuration, models and the Omarchy bar placement are retained.
#
#   scripts/install-omarchy-plugin.sh [install|uninstall]
#
# SUFLYOR_BUILD_DIR: directory with the remote-ui overlay-host and, when built,
# suflyor-tts / suflyor-teratts (default: slint-experiment/target/debug).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
action="${1:-install}"
id="io.github.pavellizunov.suflyor"
plugins="${XDG_CONFIG_HOME:-$HOME/.config}/omarchy/plugins"
plugin_dir="$plugins/$id"
prefix="${SUFLYOR_PLUGIN_PREFIX:-$HOME/.local/lib/suflyor-omarchy}"
build="${SUFLYOR_BUILD_DIR:-$root/slint-experiment/target/debug}"

# Keep concurrent installs and removals from interleaving. A directory
# lock leaves no lock file in the shell's plugin registry.
mkdir -p "$plugins"
exec {plugin_lock}<"$plugins"
flock -n "$plugin_lock" || { printf 'Another plugin update is in progress.\n' >&2; exit 1; }

if [[ "$action" = uninstall ]]; then
    # The shell's plugin registry notices the removed directory; suflyord exits
    # with its socket gone from the next shell start.
    if [[ -x "$prefix/suflyord" && ! -L "$prefix/suflyord" ]]; then
        "$prefix/suflyord" --command quit 2>/dev/null || true
    fi
    rm -rf "$plugin_dir"
    for name in suflyord suflyor-tts suflyor-teratts; do rm -f "$prefix/$name"; done
    # The prefix can be shared. Only remove runtime trees we installed.
    for name in speech-gpu nemotron; do
        if [[ -d "$prefix/$name" && ! -L "$prefix/$name" ]]; then
            if [[ -f "$prefix/$name/.suflyor-omarchy-runtime" ]]; then
                rm -rf -- "$prefix/$name"
            else
                printf 'Kept unmarked runtime directory: %s\n' "$prefix/$name" >&2
            fi
        fi
    done
    rmdir "$prefix" 2>/dev/null || true
    printf 'Removed the Suflyor Omarchy plugin; configuration and models retained.\n'
    exit
fi
[[ "$action" = install ]] || { printf 'Usage: %s [install|uninstall]\n' "$0" >&2; exit 2; }

if [[ "$(uname -m)" = x86_64 ]] && ! grep -qw avx2 /proc/cpuinfo; then
    printf 'Suflyor Linux ONNX speech runtime requires an AVX2-capable CPU.\n' >&2
    exit 1
fi
command -v omarchy >/dev/null || { printf 'Omarchy is not installed: the plugin needs the Omarchy shell.\n' >&2; exit 1; }
for tool in pactl parec paplay grim slurp wl-copy wl-paste hyprctl xdg-open tesseract python3; do
    command -v "$tool" >/dev/null || { printf 'Missing required native tool: %s\n' "$tool" >&2; exit 1; }
done
[[ -x "$build/overlay-host" ]] || {
    printf 'No overlay-host in %s. Build it with:\n  cargo build --no-default-features --features remote-ui --manifest-path slint-experiment/Cargo.toml --bin overlay-host\n' "$build" >&2
    exit 1
}
# The plugin build must not draw its own windows: check it serves the shell socket.
grep -qa 'remote-ui platform is not installed' "$build/overlay-host" || {
    printf '%s/overlay-host is not a --features remote-ui build.\n' "$build" >&2
    exit 1
}

# Source builds can omit the optional speech tools. A distributed archive
# always ships both of them and must never use a stale sidecar from an update.
if [[ -f "$root/BUILD.txt" || "$build" == "$root/bin" ]]; then
    for name in suflyor-tts suflyor-teratts; do
        [[ -f "$build/$name" && -s "$build/$name" && -x "$build/$name" ]] || {
            printf 'Incomplete package: %s is missing or unusable.\n' "$name" >&2
            exit 1
        }
    done
fi
if [[ -n "$(find "$root/omarchy-plugin" -type l -print -quit)" ]]; then
    printf 'Refusing to install: the plugin tree contains a symlink.\n' >&2
    exit 1
fi

# Prepare everything on each destination filesystem. GNU mv --exchange
# replaces a live executable or a nonempty plugin directory atomically.
# The old items stay in staging until the very last swap succeeds.
mkdir -p "$prefix"
bin_stage=$(mktemp -d "$prefix/.update.XXXXXXXX")
ui_stage=
declare -a sources=() destinations=() staged_ids=()
committed=0
finish_install() {
    local status=$? i src dst failed=0
    trap - EXIT INT TERM HUP
    if (( ! committed )); then
        for ((i=${#staged_ids[@]} - 1; i>=0; --i)); do
            src=${sources[i]}
            dst=${destinations[i]}
            # A signal can arrive after the kernel renamed a file but before
            # mv returned. Undo only the swaps which actually took place.
            if [[ "$(stat -c '%d:%i' -- "$src" 2>/dev/null)" == "${staged_ids[i]}" ]]; then
                continue
            fi
            if [[ "$(stat -c '%d:%i' -- "$dst" 2>/dev/null)" != "${staged_ids[i]}" ]]; then
                failed=1
                continue
            fi
            if [[ -e "$src" || -L "$src" ]]; then
                mv --exchange -T -- "$src" "$dst" || failed=1
            else
                mv -T -- "$dst" "$src" || failed=1
            fi
        done
    fi
    if (( failed )); then
        printf 'Rollback incomplete. Previous files retained in %s and %s.\n' "$bin_stage" "$ui_stage" >&2
        exit 1
    fi
    rm -rf -- "$bin_stage"
    if [[ -n "$ui_stage" ]]; then rm -rf -- "$ui_stage"; fi
    exit "$status"
}
trap finish_install EXIT
trap 'exit 130' INT TERM HUP
ui_stage=$(mktemp -d "$plugins/.$id.XXXXXXXX")
staging="$ui_stage/plugin"
install -m 0755 "$build/overlay-host" "$bin_stage/suflyord"
for name in suflyor-tts suflyor-teratts; do
    if [[ -x "$build/$name" ]]; then
        install -m 0755 "$build/$name" "$bin_stage/$name"
    fi
done
for name in speech-gpu nemotron; do
    if [[ -d "$build/$name" ]]; then
        [[ ! -L "$build/$name" ]] || { printf 'Runtime root cannot be a symlink: %s\n' "$name" >&2; exit 1; }
        cp -R "$build/$name" "$bin_stage/$name"
        install -m 0644 /dev/null "$bin_stage/$name/.suflyor-omarchy-runtime"
    fi
done

# A fresh source URL avoids Qt retaining old nested types in the shared shell.
# The stable manifest points into a versioned tree. Both paths must work, but
# identical files can share storage within this new installation.
ui_revision="$(find "$root/omarchy-plugin" -type f -name '*.qml' -print0 | sort -z | xargs -0 sha256sum | sha256sum | cut -c1-16)"
ui_name="ui-$ui_revision"
cp -R "$root/omarchy-plugin" "$staging"
rm -f "$staging/AGENTS.md"
mkdir -p "$staging/bin"
printf '#!/usr/bin/env bash\nexec %q "$@"\n' "$prefix/suflyord" > "$staging/bin/suflyord"
chmod 0755 "$staging/bin/suflyord"
# Never hard-link the source checkout, downloaded files or previous install.
# Fall back to a real copy on filesystems without hard links.
if ! cp -Rl -- "$staging" "$ui_stage/versioned" 2>/dev/null; then
    rm -rf -- "$ui_stage/versioned"
    cp -R -- "$staging" "$ui_stage/versioned"
fi
mv -T -- "$ui_stage/versioned" "$staging/$ui_name"
python3 - "$staging/manifest.json" "$ui_name" <<'PY'
import json, sys
from pathlib import Path
p = Path(sys.argv[1])
m = json.loads(p.read_text())
base = p.parent / sys.argv[2]
def valid(name):
    relative = Path(name)
    return not relative.is_absolute() and ".." not in relative.parts and (base / relative).is_file()
if not m.get("entryPoints") or not all(valid(v) for v in m["entryPoints"].values()):
    raise SystemExit("Incomplete plugin entry points")
m["entryPoints"] = {key: f"{sys.argv[2]}/{value}" for key, value in m["entryPoints"].items()}
p.unlink()  # Only the outer manifest points into the versioned tree.
p.write_text(json.dumps(m, indent=2) + "\n")
PY

publish() {
    local src=$1 dst=$2 identity
    if [[ -L "$dst" ]]; then
        printf 'Refusing to replace a symbolic link: %s\n' "$dst" >&2
        return 1
    fi
    identity=$(stat -c '%d:%i' -- "$src")
    sources+=("$src")
    destinations+=("$dst")
    staged_ids+=("$identity")
    if [[ -e "$dst" ]]; then
        mv --exchange -T -- "$src" "$dst"
    else
        mv -T -- "$src" "$dst"
    fi
}
for name in speech-gpu nemotron suflyor-tts suflyor-teratts suflyord; do
    if [[ -e "$bin_stage/$name" ]]; then publish "$bin_stage/$name" "$prefix/$name"; fi
done
publish "$staging" "$plugin_dir"
committed=1
# Do not pass the directory lock to a newly launched process.
exec {plugin_lock}<&-

# Restart only after replacing the artifacts. Disabling the plugin would delete
# its bar entry (including its section, index and settings); the native reload
# keeps that entry and lets the existing service start the newly installed host.
if "$prefix/suflyord" --command quit 2>/dev/null; then
    printf 'Requested restart of the existing Suflyor daemon.\n'
fi
if ! omarchy-shell shell rescanPlugins >/dev/null 2>&1; then
    printf 'Shell reload unavailable; the new plugin loads on the next shell start.\n' >&2
fi
printf 'Installed %s in %s and suflyord in %s; existing bar placement retained.\n' "$id" "$plugin_dir" "$prefix"
printf 'For a first install, enable it with: omarchy bar put %s\n' "$id"
