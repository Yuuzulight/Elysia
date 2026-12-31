#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUNELLE_HOME="${RUNELLE_HOME:-$HOME/.local/runelle}"
BIN_DIR="$RUNELLE_HOME/bin"
STDLIB="$RUNELLE_HOME/stdlib/stage4"
RT="$RUNELLE_HOME/runtime"
CC="${CC:-cc}"
AR="${AR:-ar}"
OUT_DIR="$ROOT/target"
INCLUDE_DIR="$ROOT/../include"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/elysia-runelle-build.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

MODE="build"
if [[ "${1:-}" == "--test" ]]; then
  MODE="test"
elif [[ "${1:-}" == "--cross-check" ]]; then
  MODE="cross"
elif [[ "${1:-}" == "--check" ]]; then
  MODE="check"
elif [[ "${1:-}" == "--ffi-test" ]]; then
  MODE="ffi"
elif [[ "${1:-}" == "--wasm" ]]; then
  MODE="wasm"
fi

mkdir -p "$OUT_DIR"

STDLIB_MODS=(
  "$STDLIB/mem.runelle"
  "$STDLIB/buf.runelle"
  "$STDLIB/vec.runelle"
  "$STDLIB/str.runelle"
  "$STDLIB/io.runelle"
  "$STDLIB/blake3.runelle"
  "$STDLIB/crypto.runelle"
)

APP_LIBS=(
  "$ROOT/src/util.runelle"
  "$ROOT/src/storage.runelle"
  "$ROOT/src/sync.runelle"
  "$ROOT/src/peer.runelle"
  "$ROOT/src/raft.runelle"
  "$ROOT/src/sim.runelle"
)

if [[ "$MODE" == "check" ]]; then
  for f in "${APP_LIBS[@]}" "$ROOT/src/main.runelle" "$ROOT/src/studio_wasm.runelle" "$ROOT/tests/unit_test.runelle"; do
    "$BIN_DIR/runelle" check "$f"
  done
  "$BIN_DIR/runelle-pkg" resolve "$ROOT"
  exit 0
fi

if [[ "$MODE" == "wasm" ]]; then
  echo "[wasm] compiling $ROOT/src/studio_wasm.runelle via runellec4-wasm..."
  "$BIN_DIR/runellec4-wasm" "$ROOT/src/studio_wasm.runelle" -o "$OUT_DIR/elysia_wasm.wasm"
  test -s "$OUT_DIR/elysia_wasm.wasm"
  echo "[wasm] OK: $OUT_DIR/elysia_wasm.wasm ($(wc -c < "$OUT_DIR/elysia_wasm.wasm") bytes)"
  exit 0
fi

combine_sources() {
  local entry="$1"
  local out="$2"
  : > "$out"
  for f in "${STDLIB_MODS[@]}" "${APP_LIBS[@]}"; do
    cat "$f" >> "$out"
    printf '\n' >> "$out"
  done
  cat "$entry" >> "$out"
  printf '\n' >> "$out"
}

if [[ "$MODE" == "cross" ]]; then
  COMB="$TMP_DIR/elysia_combined.runelle"
  combine_sources "$ROOT/src/main.runelle" "$COMB"
  echo "[cross] combined size: $(wc -c < "$COMB") bytes ($(wc -l < "$COMB") lines)"
  echo "[cross] compiling linux-x64 object via rc4opt_3..."
  "$BIN_DIR/rc4opt_3" < "$COMB" > "$TMP_DIR/elysia-x64.o"
  test -s "$TMP_DIR/elysia-x64.o"
  echo "[cross] compiling win64 COFF object via rc4-win64..."
  "$BIN_DIR/rc4-win64" < "$COMB" > "$TMP_DIR/elysia-win64.obj"
  test -s "$TMP_DIR/elysia-win64.obj"
  echo "[cross] compiling linux-arm64 ELF object via rc4-arm64..."
  "$BIN_DIR/rc4-arm64" < "$COMB" > "$TMP_DIR/elysia-arm64.o"
  test -s "$TMP_DIR/elysia-arm64.o"
  echo "[cross] compiling darwin-arm64 Mach-O object via rc4-arm64 --format macho..."
  "$BIN_DIR/rc4-arm64" --format macho < "$COMB" > "$TMP_DIR/elysia-darwin-arm64.o"
  test -s "$TMP_DIR/elysia-darwin-arm64.o"
  ls -lh "$TMP_DIR"/elysia-*.o "$TMP_DIR"/elysia-*.obj
  echo "[cross] all 4 target codegen checks PASSED."
  exit 0
fi

compile_rt() {
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror -I"$INCLUDE_DIR" -c "$1" -o "$2"
}

build_lib() {
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror -DELYSIA_FFI_STANDALONE \
    -I"$INCLUDE_DIR" -c "$ROOT/runtime/elysia_host_bridge.c" -o "$TMP_DIR/elysia_ffi.o"
  rm -f "$OUT_DIR/libelysia.a"
  "$AR" rcs "$OUT_DIR/libelysia.a" "$TMP_DIR/elysia_ffi.o"
  echo "[lib] OK: $OUT_DIR/libelysia.a ($(wc -c < "$OUT_DIR/libelysia.a") bytes)"
}

build_binary() {
  local entry="$1"
  local out_bin="$2"
  local comb="$TMP_DIR/combined.runelle"
  combine_sources "$entry" "$comb"
  echo "[build] compiling Runelle sources ($(wc -l < "$comb") lines, $(wc -c < "$comb") bytes) with rc4opt_3..."
  "$BIN_DIR/rc4opt_3" < "$comb" > "$TMP_DIR/app.o"
  echo "[build] compiling portable C11 runtime + elysia_host_bridge.c..."
  compile_rt "$RT/runtime-stage4-portable.c" "$TMP_DIR/rt_base.o"
  compile_rt "$ROOT/runtime/elysia_host_bridge.c" "$TMP_DIR/rt_bridge.o"
  echo "[build] linking $out_bin..."
  "$CC" -O2 \
    "$TMP_DIR/rt_base.o" \
    "$TMP_DIR/rt_bridge.o" \
    "$TMP_DIR/app.o" \
    -Wl,-z,noexecstack \
    -ldl -lm \
    -o "$out_bin"
  chmod +x "$out_bin"
  echo "[build] OK: $out_bin ($(wc -c < "$out_bin") bytes)"
}

if [[ "$MODE" == "ffi" ]]; then
  build_lib
  echo "[ffi] compiling C11 smoke test against include/elysia.h + target/libelysia.a..."
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror \
    -I"$INCLUDE_DIR" \
    "$ROOT/tests/ffi_smoke.c" \
    "$OUT_DIR/libelysia.a" \
    -o "$TMP_DIR/ffi_smoke"
  "$TMP_DIR/ffi_smoke"
  exit 0
fi

if [[ "$MODE" == "test" ]]; then
  build_binary "$ROOT/tests/unit_test.runelle" "$OUT_DIR/elysia_unit_test"
  "$OUT_DIR/elysia_unit_test"
  exit 0
fi

build_lib
build_binary "$ROOT/src/main.runelle" "$OUT_DIR/elysia"
