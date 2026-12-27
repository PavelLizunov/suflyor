#!/usr/bin/env bash
# Exercise the actual path selector, required gate and cargo-deny validation.
# No Actions runner, checkout credentials, network or build tools are needed.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CI="$ROOT/.github/workflows/ci.yml"
SECURITY="$ROOT/.github/workflows/security.yml"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Read only the named job and one literal run block in its steps. Fail on
# missing or ambiguous matches instead of picking up a neighbouring job.
workflow_job() {
  awk -v id="$2" '
    /^jobs:/ {jobs=1; next}
    /^[^ #]/ {jobs=0}
    jobs && /^  [^ #]/ {selected=($1 == id ":"); if (selected) count++}
    jobs && selected {print}
    END {exit count != 1}
  ' "$1"
}

workflow_run() {
  awk -v step="$1" '
    /^    [^ #]/ {steps=($1 == "steps:"); selected=0}
    steps && /^      - / {selected=(step == "" || $0 == "      - " step)}
    selected && /^      (  |- )(if|continue-on-error):/ {conditional=1}
    selected && /^        run: \|[-+]? *$/ {copy=1; count++; next}
    copy && (/^          / || !NF) {
      sub(/^          /, "")
      if (NF && $1 !~ /^#/) command=1
      print; next
    }
    {copy=0}
    END {exit count != 1 || !command || conditional}
  '
}

gate_job="$(workflow_job "$CI" gate)" || { echo "FAIL: expected one gate job"; exit 1; }
deny_job="$(workflow_job "$SECURITY" cargo-deny)" || { echo "FAIL: expected one cargo-deny job"; exit 1; }
gate_run="$(workflow_run '' <<< "$gate_job")" || { echo "FAIL: missing or ambiguous gate command"; exit 1; }
deny_run="$(workflow_run 'name: Validate path selector' <<< "$deny_job" |
  sed 's/\${{ matrix\.crate }}/suflyor-tts/g')" || { echo "FAIL: missing or ambiguous deny validation"; exit 1; }
selector="$(workflow_job "$CI" changes | workflow_run 'id: classify')" ||
  { echo "FAIL: missing or ambiguous path selector"; exit 1; }
for script in "$gate_run" "$deny_run" "$selector"; do
  env -i "$BASH" --noprofile --norc -n -c "$script"
done

# Both validators use only shell builtins. Run each case in a fresh,
# restricted shell with no inherited variables, startup files or executables.
validate() (
  local script="$1"; shift
  cd "$tmp" || exit 1
  env -i HOME="$tmp" PATH=/dev/null "$@" "$BASH" --noprofile --norc -re -c "$script" >/dev/null 2>&1
)

gate() {
  validate "$gate_run" CHANGES_RESULT="$1" VALIDATE_RESULT="$2" RUST_NEEDED="$3" \
    RUST_RESULT="$4" LINUX_RESULT="$5" MACOS_RESULT="$6" \
    LOCAL_RESULT="${7-success}" MACOS_ROUTE="${8-cloud}" MACOS_VERIFIED="${9-}"
}

cargo_deny_validate() {
  validate "$deny_run" CHANGES_RESULT="$1" DOCS_ONLY="$2"
}

fail=0
t() {
  local desc="$1" expect="$2"; shift 2
  local got status=0
  "$@" || status=$?
  case "$status" in
    0) got=pass ;;
    1) got=fail ;;
    *) got="error $status" ;;
  esac
  if [ "$got" != "$expect" ]; then
    echo "FAIL: $desc (got=$got want=$expect)"
    fail=1
  else
    echo "ok:   $desc -> $got"
  fi
}

# ---- ci.yml gate ----
t 'gate: docs-only, platforms skipped'     pass  gate success success false skipped   skipped   skipped skipped ""
t 'gate: docs-only, platforms forced'      pass  gate success success false success   success   success
t 'gate: docs-only, stray cancellation'    fail  gate success success false skipped   cancelled skipped
t 'gate: docs-only, validate failed'       fail  gate success failure false skipped   skipped   skipped
t 'gate: docs-only, stray failure'         fail  gate success success false failure   skipped   skipped
t 'gate: code, all platforms success'      pass  gate success success true  success   success   success
t 'gate: code, rust failure'               fail  gate success success true  failure   success   success
t 'gate: code, rust cancelled'             fail  gate success success true  cancelled success   success
t 'gate: code, linux failure'              fail  gate success success true  success   failure   success
t 'gate: code, macos failure'              fail  gate success success true  success   success   failure
t 'gate: code, macos cancelled'            fail  gate success success true  success   success   cancelled
t 'gate: code, validate failure'           fail  gate success failure true  success   success   success
t 'gate: changes crashed'                  fail  gate failure success ''    skipped   skipped   skipped
t 'gate: failed changes with valid output' fail  gate failure success true  success   success   success
t 'gate: changes cancelled'                fail  gate cancelled success ''  ''        ''        ''
t 'gate: code, rust skipped (bug)'         fail  gate success success true  skipped   success   success
t 'gate: invalid rust value (empty)'       fail  gate success success ''    skipped   skipped   skipped
t 'gate: invalid rust value (junk)'        fail  gate success success maybe success   success   success

t 'gate: verified mini' pass gate success success true success success skipped success mini true
t 'gate: missing mini proof' fail gate success success true success success skipped success mini
t 'gate: both paths' fail gate success success true success success success success mini true
t 'gate: no route' fail gate success success true success success success success ""
t 'gate: cloud skipped' fail gate success success true success success skipped success cloud
t 'gate: cloud with stale proof' fail gate success success true success success success success cloud true
for state in failure cancelled abandoned skipped ""; do
  t "gate: mini $state" fail gate success success true success success skipped "$state" mini true
  t "gate: unconfirmed fallback $state" fail gate success success true success success success "$state" cloud
done
t 'gate: docs with failed router' fail gate success success false skipped skipped skipped failure

# ---- security.yml cargo-deny validate ----
t 'deny: docs-only'                   pass  cargo_deny_validate success true
t 'deny: code'                        pass  cargo_deny_validate success false
t 'deny: changes crashed'             fail  cargo_deny_validate failure true
t 'deny: changes cancelled'           fail  cargo_deny_validate cancelled false
t 'deny: invalid docs_only (empty)'   fail  cargo_deny_validate success ''
t 'deny: invalid docs_only (junk)'    fail  cargo_deny_validate success maybe

# ---- actual workflow full selector on isolated Git trees ----
mkdir -p "$tmp/.github/scripts"
cp "$ROOT/.github/scripts/is-docs-only.sh" "$tmp/.github/scripts/"
fixture() (
  cd "$tmp" || exit 1
  env -i HOME="$tmp" PATH=/usr/bin:/bin "$@"
)
fixture git init -q
tree="$(fixture git mktree </dev/null)"
blob="$(fixture git hash-object -w --stdin </dev/null)"
code="$(printf '100644 blob %s\tlib.rs\n' "$blob" | fixture git mktree)"
output="$tmp/output"
selects() {
  local expected_full="$1" expected_rust="$2"
  : > "$output"
  fixture EVENT_NAME="$3" REF="$4" FULL_REQUEST="$5" \
    BASE_SHA="$tree" HEAD_SHA="${6:-$tree}" GITHUB_OUTPUT="$output" \
    "$BASH" --noprofile --norc -eo pipefail -c "$selector" || return 1
  grep -qx "full=$expected_full" "$output" && grep -qx "rust=$expected_rust" "$output"
}
t 'selector: PR fast' pass selects false false pull_request refs/pull/1/merge false
t 'selector: PR with code' pass selects false true pull_request refs/pull/1/merge false "$code"
t 'selector: ordinary push fast' pass selects false false push refs/heads/master false
t 'selector: stable tag full' pass selects true true push refs/tags/v12.34.56 ''
t 'selector: RC fast' pass selects false true push refs/tags/v1.2.3-rc.1 ''
t 'selector: malformed tag fast' pass selects false true push refs/tags/v1.2.3extra ''
t 'selector: manual default fast' pass selects false true workflow_dispatch refs/heads/master false
t 'selector: manual full' pass selects true true workflow_dispatch refs/heads/master true
t 'selector: manual tag still fast' pass selects false true workflow_dispatch refs/tags/v1.2.3 false

# Every command in the required Windows matrix must select a real suite.
# A typo in a step condition would otherwise silently skip that command.
windows="$(workflow_job "$CI" rust)"
t 'Windows: all suites' pass grep -Fq 'suite: [slint, backend, ui-mcp]' <<< "$windows"
t 'Windows: independent results' pass grep -Fq 'fail-fast: false' <<< "$windows"
t 'Windows: commands have one valid suite' pass awk -v quote="'" '
  /^      - / {selected=0}
  /^        if:/ && index($0, "matrix.suite == " quote) {
    split($0, parts, "matrix.suite == " quote)
    split(parts[2], value, quote)
    if (value[1] ~ /^(slint|backend|ui-mcp)$/) selected++
  }
  /^        run:/ {if (selected != 1) bad=1; count++}
  END {exit bad || !count}
' <<< "$windows"

# Native targeted code starts after the full-tier early exit.
native="$ROOT/scripts/git-gate-native.ps1"
targeted="$(awk '/^foreach \(\$crate in \$affectedCrates\)/ {copy=1} copy' "$native")"
t 'targeted: no clippy' fail grep -qi clippy <<< "$targeted"
t 'targeted: no all-targets' fail grep -q -- --all-targets <<< "$targeted"
t 'targeted: overlay compile' pass grep -Fq 'check --locked --manifest-path $manifest --bin overlay-host' <<< "$targeted"
t 'targeted: include host and library tests for Rust changes' pass grep -Fq "\$testArgs += @('--lib', '--bin', 'overlay-host')" <<< "$targeted"
t 'targeted: one Slint test build' pass test "$(grep -Fc '& $cargo @testArgs --no-run' <<< "$targeted")" -eq 1
t 'targeted: one Slint DirectML stage' pass test "$(grep -Fc "Run 'slint stage DirectML'" <<< "$targeted")" -eq 1
t 'targeted: one shared guard list' pass test "$(grep -Fc 'codex_copy_guard' "$native")" -eq 1
# Compare the two Windows selections by name. The macOS list also contains
# platform-specific targets and is intentionally different.
native_guards="$(awk -F"'" '
  /^ *\$guards = @\(/ {list=1; next}
  list && /^ *\)/ {exit}
  list {for (i=2; i<=NF; i+=2) print $i}
' <<< "$targeted" | sort)"
ci_guards="$(awk '
  /cargo test --locked --manifest-path slint-experiment\/Cargo.toml --lib --bin overlay-host/ {list=1}
  /^      - / {list=0}
  list && $1 == "--test" {print $2}
' <<< "$windows" | sort)"
same_guards() { [[ -n "$ci_guards" && "$native_guards" == "$ci_guards" ]]; }
t 'targeted: same Slint guards in Windows CI and native gate' pass same_guards
t 'targeted: other crates run their tests' pass grep -Eq '^[[:space:]]*& \$cargo test --manifest-path \$manifest[[:space:]]*$' <<< "$targeted"
t 'CI: five full-only clippy steps' pass test "$(awk '/- name: .* clippy -D warnings/ {getline; if ($0 ~ /if: needs.changes.outputs.full == '\''true'\''/) n++} END {print n+0}' "$CI")" -eq 5
t 'CI: Windows tests cover wsola and teratts' pass bash -c 'grep -Fq suflyor-wsola/Cargo.toml "$1" && grep -Fq suflyor-teratts/Cargo.toml "$1"' _ "$CI"
t 'CI: macOS job forwards --full flag' pass grep -Fq 'bash scripts/git-gate-macos.sh --full' "$CI"
t 'CI: fast Slint unit tests' pass grep -Fq 'cargo test --locked --manifest-path slint-experiment/Cargo.toml --lib --bin overlay-host' "$CI"
t 'CI: full Slint tests guarded' pass test "$(awk '/- name: slint test \(full suite/ {getline; if ($0 ~ /if: needs.changes.outputs.full == '\''true'\''/) n++} END {print n+0}' "$CI")" -eq 1
t 'CI: stable tag trigger' pass grep -Fq "tags: ['v[0-9]+.[0-9]+.[0-9]+']" "$CI"
# Scope these assertions to the required contexts. Order is immaterial.
required_job() {
  awk -v id="$1" -v dependencies="$2" '
    BEGIN {n=split(dependencies, expected, " ")}
    {sub(/[[:space:]]+#.*/, "")}
    /^    name:/ && (NF != 2 || $2 != id) {bad=1}
    /^    if:/ {if (NF == 2 && $2 == "always()") always++; else bad=1}
    /^    needs:/ {
      gsub(/[][ ,]/, " ")
      for (i=2; i<=NF; i++) {seen[$i]++; count++}
    }
    END {
      for (i=1; i<=n; i++) if (seen[expected[i]] != 1) bad=1
      exit bad || count != n || always != 1
    }
  '
}
t 'CI: gate always needs all platforms and validate' pass required_job gate 'changes validate rust linux macos-local macos' <<< "$gate_job"
t 'security: cargo-deny always needs changes' pass required_job cargo-deny changes <<< "$deny_job"
# The synthetic inputs above must also be bound to the right Actions results.
check_bindings() {
  local job="$1" binding
  shift
  for binding; do
    grep -Fqx "          ${binding%=*}: \${{ ${binding#*=} }}" <<< "$job" || return 1
  done
}
t 'CI: gate input bindings' pass check_bindings "$gate_job" \
  CHANGES_RESULT=needs.changes.result VALIDATE_RESULT=needs.validate.result \
  RUST_NEEDED=needs.changes.outputs.rust RUST_RESULT=needs.rust.result \
  LINUX_RESULT=needs.linux.result MACOS_RESULT=needs.macos.result \
  LOCAL_RESULT=needs.macos-local.result MACOS_ROUTE=needs.macos-local.outputs.route \
  MACOS_VERIFIED=needs.macos-local.outputs.verified
t 'security: cargo-deny input bindings' pass check_bindings "$deny_job" \
  CHANGES_RESULT=needs.changes.result DOCS_ONLY=needs.changes.outputs.docs_only
macos="$ROOT/scripts/git-gate-macos.sh"
t 'macOS: full flag' pass grep -Fq -- '--full) full=true' "$macos"
t 'macOS: all five clippy calls guarded' pass test "$(awk '/if \$full; then/ {guard=1} /^ *fi$/ {guard=0} /^ *cargo clippy/ {if (!guard) bad=1; n++} END {print (!bad && n==5)}' "$macos")" -eq 1
t 'macOS: combined unit tests' pass grep -Fq 'cargo test --locked --lib --bin overlay-host' "$macos"

[ "$fail" -eq 0 ] || { echo "logic tests FAILED"; exit 1; }
echo "All gate/cargo-deny logic tests passed."
