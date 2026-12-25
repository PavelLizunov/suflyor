#!/usr/bin/env bash
# Build the standalone CPU worker in a disposable checkout of upstream ZONOS3-Mini.
set -euo pipefail
root=$(cd "$(dirname "$0")" && pwd)
source_dir=${1:?expected source directory}
out=${2:?expected output binary}
rev=77a3bafdeb2eb2b99d1c15d2bf3339b6062bfc74
test "$(git -C "$source_dir" rev-parse HEAD)" = "$rev"
git -C "$source_dir" submodule update --init servers/ggml/ggml third_party/zyphra-textnorm
git -C "$source_dir" apply "$root/stdio.patch"
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 RUST_TEST_THREADS=2
cmake -S "$source_dir/servers/ggml" -B "$source_dir/build" \
    -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF \
    -DGGML_METAL=OFF -DGGML_OPENMP=OFF -DGGML_BLAS=OFF
cmake --build "$source_dir/build" --config Release --target zonos3-cli -j 2
case "$out" in
  *.exe) cp "$source_dir/build/Release/zonos3-cli.exe" "$out" ;;
  *) cp "$source_dir/build/zonos3-cli" "$out" ;;
esac
if [[ $(uname) = Darwin ]]; then
    codesign --force --sign - "$out"
    codesign --verify --strict "$out"
fi
