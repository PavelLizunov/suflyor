#!/usr/bin/env bash
# Install a prebuilt native candidate; user data and models are never removed.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
action="${1:-install}"
prefix="${SUFLYOR_PREFIX:-$HOME/.local/lib/suflyor}"
bin_dir="${SUFLYOR_BIN_DIR:-$HOME/.local/bin}"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
source_dir="${SUFLYOR_BUILD_DIR:-${CARGO_TARGET_DIR:-$root/overlay-backend/target}/debug}"
hypr_config="${SUFLYOR_HYPR_CONFIG:-$HOME/.config/hypr/hyprland.lua}"
if [[ -z "${SUFLYOR_BUILD_DIR:-}" && ! -x "$source_dir/overlay-host" && -x "$root/slint-experiment/target/debug/overlay-host" ]]; then
    source_dir="$root/slint-experiment/target/debug"
fi
hypr_rules() {
    python3 - "$hypr_config" "$prefix" "$1" <<'PY'
from pathlib import Path
import json, os, sys, tempfile
path = Path(sys.argv[1]).resolve()
action = sys.argv[3]
if action == "uninstall" and not path.exists():
    sys.exit(0)
text = path.read_text()
lines = text.splitlines(keepends=True)
begin, end = "-- BEGIN SUFLYOR NATIVE", "-- END SUFLYOR NATIVE"
markers = [(i, line.strip()) for i, line in enumerate(lines) if line.strip() in (begin, end)]
if markers and [label for _, label in markers] != [begin, end]:
    raise SystemExit("Incomplete or duplicate Suflyor block in Hyprland Lua config. Repair the markers and retry.")
if action == "check":
    sys.exit(0)
block = ""
if action == "install":
    lua = json.dumps(str(Path(sys.argv[2]) / "suflyor-hyprland.lua"), ensure_ascii=False)
    block = f"{begin}\ndofile({lua})\n{end}\n"
if markers:
    lines[markers[0][0]:markers[1][0]+1] = [block]
elif block:
    lines.append(("" if not text or text.endswith("\n") else "\n") + block)
updated = "".join(lines)
if updated != text:
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as tmp:
        pending = Path(tmp.name)
        try:
            tmp.write(updated)
            tmp.close()
            pending.chmod(path.stat().st_mode & 0o777)
            if path.read_text() != text:
                raise SystemExit("Hyprland Lua config changed during setup. Retry the update.")
            os.replace(pending, path)
        finally:
            pending.unlink(missing_ok=True)
PY
}
if [[ "$action" = uninstall ]]; then
    hypr_rules uninstall
    systemctl --user disable --now suflyor.service 2>/dev/null || true
    rm -f "$config/systemd/user/suflyor.service" "$data/applications/suflyor.desktop" "$data/icons/hicolor/256x256/apps/suflyor.png"
    rm -f "$prefix/suflyor-hyprland.lua" "$prefix/launch" "$prefix/stop"
    command -v hyprctl >/dev/null && hyprctl reload >/dev/null || true
    command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
    if [[ -L "$bin_dir/suflyor" ]]; then
        target=$(readlink "$bin_dir/suflyor")
        [[ "$target" != "$prefix/overlay-host" && "$target" != "$prefix/launch" ]] || rm "$bin_dir/suflyor"
    fi
    for name in overlay-host suflyor-tts suflyor-teratts; do rm -f "$prefix/$name"; done
    systemctl --user daemon-reload
    printf 'Removed Suflyor executables and launcher; configuration and models retained.\n'
    exit
fi
[[ "$action" = install || "$action" = autostart || "$action" = no-autostart ]] || { printf 'Usage: %s [install|autostart|no-autostart|uninstall]\n' "$0" >&2; exit 2; }
if [[ "$action" != install ]]; then
    if [[ "$action" = autostart ]]; then
        systemctl --user enable suflyor.service
    else
        systemctl --user disable suflyor.service
        # Disable also removes linked units; retain manual launch for custom XDG roots.
        systemctl --user link "$config/systemd/user/suflyor.service" >/dev/null
        systemctl --user daemon-reload
    fi
    exit
fi
if [[ "$(uname -m)" = x86_64 ]] && ! grep -qw avx2 /proc/cpuinfo; then
    printf 'Suflyor Linux ONNX speech runtime requires an AVX2-capable CPU.\n' >&2
    exit 1
fi
for tool in pactl parec paplay grim slurp wl-copy wl-paste hyprctl xdg-open tesseract python3; do
    command -v "$tool" >/dev/null || { printf 'Missing required native tool: %s\n' "$tool" >&2; exit 1; }
done
ocr_languages=$(tesseract --list-langs 2>/dev/null) || ocr_languages=''
if ! grep -qx rus <<< "$ocr_languages" || ! grep -qx eng <<< "$ocr_languages"; then
    printf 'Warning: Tesseract rus/eng language data is missing or unavailable. Install tesseract-data-rus and tesseract-data-eng to enable Russian/English OCR.\n' >&2
fi
[[ -f "$hypr_config" ]] || { printf 'Missing Hyprland Lua config: %s\n' "$hypr_config" >&2; exit 1; }
hypr_rules check
command_path="$bin_dir/suflyor"
if [[ -e "$command_path" || -L "$command_path" ]]; then
    target="$(readlink -- "$command_path" || true)"
    if [[ "$target" != "$prefix/launch" && "$target" != "$prefix/overlay-host" ]]; then
        printf 'Another suflyor command exists. Choose a different SUFLYOR_BIN_DIR.\n' >&2
        exit 1
    fi
fi
for name in overlay-host suflyor-tts suflyor-teratts; do
    [[ -x "$source_dir/$name" ]] || { printf 'Missing native executable: %s\n' "$source_dir/$name" >&2; exit 1; }
done
mkdir -p "$prefix" "$bin_dir" "$config/systemd/user" "$data/applications" "$data/icons/hicolor/256x256/apps"
install -m644 "$root/scripts/suflyor-hyprland.lua" "$prefix/suflyor-hyprland.lua"
install -m644 "$root/slint-experiment/assets/icon.png" "$data/icons/hicolor/256x256/apps/suflyor.png"
for name in overlay-host suflyor-tts suflyor-teratts; do
    install -m755 "$source_dir/$name" "$prefix/.$name.next"
    mv "$prefix/.$name.next" "$prefix/$name"
done
python3 - "$prefix" "$config" "$data" <<'PY'
import pathlib,sys,shlex
prefix,config,data=map(pathlib.Path,sys.argv[1:])
launch=prefix/"launch"
host=shlex.quote(str(prefix/"overlay-host"))
launch.write_text(f'''#!/bin/sh
export XDG_CONFIG_HOME={shlex.quote(str(config))}
if [ "$#" -gt 0 ]; then exec {host} "$@"; fi
{host} --command show 2>/dev/null && exit 0
exec systemctl --user start suflyor.service
''')
launch.chmod(0o755)
stop=prefix/"stop"
stop.write_text(f'''#!/bin/sh
export XDG_CONFIG_HOME={shlex.quote(str(config))}
{host} --command quit 2>/dev/null || exit 0
while [ -n "$MAINPID" ] && kill -0 "$MAINPID" 2>/dev/null; do sleep 0.1; done
''')
stop.chmod(0o755)
def unit(value): return str(value).replace('\\','\\\\').replace('"','\\"').replace('%','%%')
(config/'systemd/user/suflyor.service').write_text('''[Unit]
Description=Suflyor native Wayland assistant
After=graphical-session.target pipewire-pulse.service
PartOf=graphical-session.target
[Service]
Type=exec
ExecStart="%s"
ExecStop="%s"
Environment=SLINT_BACKEND=winit-software
Environment=WINIT_UNIX_BACKEND=wayland
Environment=SUFLYOR_USER_SERVICE=suflyor.service
Environment="XDG_CONFIG_HOME=%s"
Restart=on-failure
RestartSec=3
KillMode=control-group
TimeoutStopSec=10
[Install]
WantedBy=graphical-session.target
''' % (unit(prefix/'overlay-host'),unit(prefix/'stop'),unit(config)))
exe=str(prefix/'launch').replace('\\','\\\\').replace('"','\\"').replace('`','\\`').replace('$','\\$').replace('%','%%')
(data/'applications/suflyor.desktop').write_text('''[Desktop Entry]
Type=Application
Name=Suflyor
Comment=Meeting and interview assistant
Exec="%s"
Terminal=false
Categories=Utility;Office;
StartupWMClass=suflyor
Icon=suflyor
''' % exe)
PY
if [[ -L "$command_path" && "$(readlink -- "$command_path")" == "$prefix/overlay-host" ]]; then
    rm -- "$command_path"
fi
if [[ ! -L "$command_path" || "$(readlink -- "$command_path")" != "$prefix/launch" ]]; then
    ln -sT -- "$prefix/launch" "$command_path"
fi
hypr_rules install
systemctl --user daemon-reload
systemctl --user link "$config/systemd/user/suflyor.service" >/dev/null
hyprctl reload >/dev/null
errors=$(hyprctl configerrors)
[[ -z "$errors" ]] || { printf '%s\n' "$errors" >&2; exit 1; }
systemctl --user try-restart suflyor.service
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
printf 'Installed native binaries and launcher. Start: systemctl --user start suflyor.service\n'
printf 'Optional autostart: bash scripts/install-linux.sh autostart\n'
