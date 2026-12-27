#!/usr/bin/env bash
# Exercise the real gate on Linux without compiling anything. Compare command
# multisets: each step of the local gate must run exactly once across CI.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/scripts" "$tmp/suflyor-mlx/Scripts"
cp "$root/scripts/git-gate-macos.sh" "$tmp/scripts/"
touch "$tmp/suflyor-mlx/Package.resolved"
cat > "$tmp/suflyor-mlx/Scripts/build-metallib.sh" <<'STUB'
#!/bin/bash
echo "metallib $*" >> "$TRACE"
echo "$TRACE"
STUB
chmod +x "$tmp/suflyor-mlx/Scripts/build-metallib.sh"
# Exercise the app packager's actual command substitution in a checkout
# with spaces. The stub also returns an output path containing spaces.
mkdir -p "$tmp/checkout with spaces"
cp -R "$tmp/suflyor-mlx" "$tmp/checkout with spaces/"
metallib=$(grep '^mlx_metallib=' "$root/slint-experiment/scripts/build-macos-app.sh")
env -i PATH=/usr/bin:/bin mlx_root="$tmp/checkout with spaces/suflyor-mlx" TRACE="$tmp/Metal output" \
  bash -ec "$metallib"'; [[ "$mlx_metallib" == "$TRACE" ]]'
grep -Fxq 'metallib release' "$tmp/Metal output"
uname() { echo arm64; }
pgrep() { [[ ${BUSY:-} == "$2" ]]; }
memory_pressure() { echo "System-wide memory free percentage: ${FREE:-80}%"; }
cargo() {
  [[ $CARGO_INCREMENTAL == 0 && $CARGO_BUILD_JOBS == 2 && $RUST_TEST_THREADS == 2 ]] || exit 2
  echo "cargo $*" >> "$TRACE"
  [[ ${FAIL_TEST:-} != "$1" ]]
}
swift() { echo "swift $*" >> "$TRACE"; }
xcrun() {
  echo "xcrun ${*:1:$#-2}" >> "$TRACE"
  printf '#!/bin/bash\necho capture-test >> "$TRACE"\n' > "${!#}"
  chmod +x "${!#}"
}
export -f uname pgrep memory_pressure cargo swift xcrun

gate="$tmp/scripts/git-gate-macos.sh"
workflow="$root/.github/workflows/ci.yml"
matrix=$(grep '^        part: ' "$workflow")
[[ $matrix == *"github.event_name == 'workflow_dispatch' && inputs.package_macos && '[\"all\"]' || "* ]]
parts=$(sed -n "s/.* || '\\[\\(.*\\)\\]'.*/\\1/p" <<< "$matrix" | tr -d '"' | tr ',' ' ')
[[ $parts == "rust mlx" ]]
# Exercise the workflow's actual argument forwarding, including the single
# packaging job. macOS bash 3.2 also supports set -- and "$@".
workflow_script() {
  awk -v name="$1" '
    $0 == "      - name: " name {found=1}
    found && /run: \|/ {copy=1; next}
    copy && !/^          / {exit}
    copy {sub(/^          /, ""); print}
  ' "$workflow"
}
run_gate=$(workflow_script 'macOS compile-seam gate')
check_dmg=$(workflow_script 'Check for restored DMG build dependencies')
[[ -n $run_gate && -n $check_dmg ]]
cd "$tmp"

# A partial DMG cache must also prevent a second extraction into the same
# target directories. Only a cold package job may borrow the Rust cache.
grep -Fq "if: matrix.part == 'rust' || steps.dmg-deps.outputs.cold == 'true'" "$workflow"
grep -Fq "save-if: \${{ matrix.part == 'rust' }}" "$workflow"
for restored in none slint-experiment overlay-backend both; do
  mkdir "$restored"
  (
    cd "$restored"
    if [[ $restored == both || $restored == slint-experiment ]]; then mkdir -p slint-experiment/target; fi
    if [[ $restored == both || $restored == overlay-backend ]]; then mkdir -p overlay-backend/target; fi
    : > result
    GITHUB_OUTPUT=result bash -e -c "$check_dmg"
    if [[ $restored == none ]]; then grep -qx 'cold=true' result; else test ! -s result; fi
  )
done

for mode in '' --full; do
  TRACE="$tmp/local" bash "$gate" ${mode:+"$mode"}
  export FULL_GATE=false
  if [[ $mode == --full ]]; then FULL_GATE=true; fi
  for part in $parts; do
    TRACE="$tmp/ci" PART="$part" bash -e -c "$run_gate"
  done
  diff -u <(sort "$tmp/local") <(sort "$tmp/ci")
  TRACE="$tmp/package" PART=all bash -e -c "$run_gate"
  diff -u "$tmp/local" "$tmp/package"
  rm "$tmp/local" "$tmp/ci" "$tmp/package"
done

if TRACE="$tmp/blocked" bash "$gate" --part typo 2>/dev/null; then exit 1; fi
if FREE=39 TRACE="$tmp/blocked" bash "$gate" --part mlx 2>/dev/null; then exit 1; fi
if BUSY=rustc TRACE="$tmp/blocked" bash "$gate" --part rust 2>/dev/null; then exit 1; fi
test ! -e "$tmp/blocked"
if FAIL_TEST=test TRACE="$tmp/fail" bash "$gate" --part rust; then exit 1; fi
grep -q '^cargo test ' "$tmp/fail"
echo "macOS parts cover both gate modes."
