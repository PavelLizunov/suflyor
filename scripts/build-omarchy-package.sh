#!/usr/bin/env bash
# Build and package the Omarchy/Wayland Linux x86_64 release archive
# (remote-ui overlay-host + CPU suflyor-tts / suflyor-teratts + omarchy-plugin).
set -euo pipefail
umask 077

if [[ "$(uname -s)" != "Linux" || "$(uname -m)" != "x86_64" ]]; then
  echo "build-omarchy-package.sh must run on Linux x86_64" >&2
  exit 1
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
out_dir="${1:-$root/slint-experiment/target/release/bundle}"
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd -P)"

version="$(awk '
  /^\[package\]$/ { package = 1; next }
  package && /^\[/ { exit }
  package && /^version = "/ {
    value = $0
    sub(/^version = "/, "", value)
    sub(/".*$/, "", value)
    print value
    exit
  }
' "$root/slint-experiment/Cargo.toml")"
if [[ -z "$version" || "$version" == */* ]]; then
  echo "failed to read safe package version from slint-experiment/Cargo.toml" >&2
  exit 1
fi

sha="$(git -C "$root" rev-parse HEAD)"
tree="$(git -C "$root" rev-parse 'HEAD^{tree}')"
stem="suflyor-${version}-omarchy-linux-x86_64"

export CARGO_INCREMENTAL=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/slint-experiment/target}"
tts_target="${SUFLYOR_TTS_TARGET_DIR:-$CARGO_TARGET_DIR}"

cargo build --locked --release --no-default-features --features remote-ui \
  --bin overlay-host --manifest-path "$root/slint-experiment/Cargo.toml"
CARGO_TARGET_DIR="$tts_target" cargo build --locked --release --bin suflyor-tts \
  --manifest-path "$root/suflyor-tts/Cargo.toml"
cargo build --locked --release --bin suflyor-teratts \
  --manifest-path "$root/suflyor-teratts/Cargo.toml"

stage="$(mktemp -d "${TMPDIR:-/tmp}/suflyor-omarchy-pkg.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT

pkg="$stage/$stem"
mkdir -p "$pkg/bin" "$pkg/scripts"

cat > "$pkg/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
package_dir=$(cd "$(dirname "$0")" && pwd -P)
export SUFLYOR_BUILD_DIR="$package_dir/bin"
exec "$package_dir/scripts/install-omarchy-plugin.sh" "$@"
EOF
chmod 755 "$pkg/install.sh"
bash -n "$pkg/install.sh"

install -m 755 "$root/scripts/install-omarchy-plugin.sh" "$pkg/scripts/"
install -m 644 "$root/LICENSE" "$pkg/"
cat > "$pkg/BUILD.txt" <<EOF
version=$version
commit=$sha
tree=$tree
host_features=remote-ui
speech=cpu
EOF

git -C "$root" archive HEAD omarchy-plugin | tar -xf - -C "$pkg"
test -s "$pkg/omarchy-plugin/locales/ru.json"
test -s "$pkg/omarchy-plugin/locales/plugin.ru.json"
test ! -L "$pkg/omarchy-plugin"
test -z "$(find "$pkg/omarchy-plugin" -type l -print -quit)"

install -m 755 "$CARGO_TARGET_DIR/release/overlay-host" "$tts_target/release/suflyor-tts" \
  "$CARGO_TARGET_DIR/release/suflyor-teratts" "$pkg/bin/"
# Strip the packaged copies only. Keep symbols in the builder's binaries for
# debugging and leave the dynamic symbols needed by the speech runtimes intact.
strip --strip-unneeded "$pkg/bin/suflyor-tts" "$pkg/bin/suflyor-teratts"
for name in overlay-host suflyor-tts suflyor-teratts; do
  if ldd "$pkg/bin/$name" | grep -q 'not found'; then
    echo "missing shared library in $name:" >&2
    ldd "$pkg/bin/$name" >&2
    exit 1
  fi
done
grep -aq 'remote-ui platform is not installed' "$pkg/bin/overlay-host"

archive="$out_dir/${stem}.tar.zst"
tar -C "$stage" --sort=name --owner=0 --group=0 --numeric-owner -cf - "$stem" \
  | zstd -T2 -12 -q -f -o "$archive"
zstd -tq "$archive"

hash="$(sha256sum "$archive" | awk '{print $1}')"
length="$(stat -c '%s' "$archive")"
cat > "$out_dir/SHA256SUMS.txt" <<EOF
commit=$sha
length=$length
sha256=$hash
EOF

printf 'packaged=%s bytes=%s sha256=%s\n' "$archive" "$length" "$hash"
