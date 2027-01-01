#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STAGE6_DIR="$ROOT/runelle/stage6"
OUT_DIR="${OUT_DIR:-$ROOT/runelle/target/stage6}"
RC6="${RC6:-/tmp/rc6_shared/rc6_3}"
RT6_OBJ="${RT6_OBJ:-$(dirname "$RC6")/runtime-stage6-vheap.o}"
CC="${CC:-gcc}"

MODE="run"
if [[ "${1:-}" == "--build-only" ]]; then
  MODE="build"
elif [[ "${1:-}" == "--cross-check" ]]; then
  MODE="cross"
fi

if [[ ! -x "$RC6" ]]; then
  echo "error: Stage-6c compiler not executable at RC6=$RC6" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"

if [[ "$MODE" == "cross" ]]; then
  for tgt in x64-elf win64-coff arm64-elf arm64-macho; do
    tdir="$OUT_DIR/cross-$tgt"
    mkdir -p "$tdir"
    echo "[stage6/cross] compiling 4 modules for $tgt via .rmi separate compilation..."
    "$RC6" "$STAGE6_DIR/bloom_s6.runelle" --lib --target "$tgt" \
      --emit-rmi "$tdir/bloom_s6.rmi" -o "$tdir/bloom_s6.o"
    "$RC6" "$STAGE6_DIR/storage_s6.runelle" --lib --target "$tgt" \
      --import-rmi "$tdir/bloom_s6.rmi" \
      --emit-rmi "$tdir/storage_s6.rmi" -o "$tdir/storage_s6.o"
    "$RC6" "$STAGE6_DIR/raft_s6.runelle" --lib --target "$tgt" \
      --import-rmi "$tdir/bloom_s6.rmi" --import-rmi "$tdir/storage_s6.rmi" \
      --emit-rmi "$tdir/raft_s6.rmi" -o "$tdir/raft_s6.o"
    "$RC6" "$STAGE6_DIR/elysia_s6_test.runelle" --target "$tgt" \
      --import-rmi "$tdir/bloom_s6.rmi" --import-rmi "$tdir/storage_s6.rmi" \
      --import-rmi "$tdir/raft_s6.rmi" -o "$tdir/elysia_s6_test.o"
  done
  echo "[stage6/cross] 4/4 targets compiled cleanly (x64-elf, win64-coff, arm64-elf, arm64-macho)."
  exit 0
fi

if [[ ! -f "$RT6_OBJ" ]]; then
  if [[ -f "/tmp/rc6_shared/runtime-stage6-vheap.o" ]]; then
    RT6_OBJ="/tmp/rc6_shared/runtime-stage6-vheap.o"
  else
    echo "error: Stage-6 runtime object not found at RT6_OBJ=$RT6_OBJ" >&2
    exit 1
  fi
fi

echo "[stage6] compiling bloom_s6.runelle -> bloom_s6.rmi + bloom_s6.o..."
"$RC6" "$STAGE6_DIR/bloom_s6.runelle" --lib \
  --emit-rmi "$OUT_DIR/bloom_s6.rmi" -o "$OUT_DIR/bloom_s6.o"

echo "[stage6] compiling storage_s6.runelle -> storage_s6.rmi + storage_s6.o..."
"$RC6" "$STAGE6_DIR/storage_s6.runelle" --lib \
  --import-rmi "$OUT_DIR/bloom_s6.rmi" \
  --emit-rmi "$OUT_DIR/storage_s6.rmi" -o "$OUT_DIR/storage_s6.o"

echo "[stage6] compiling raft_s6.runelle -> raft_s6.rmi + raft_s6.o..."
"$RC6" "$STAGE6_DIR/raft_s6.runelle" --lib \
  --import-rmi "$OUT_DIR/bloom_s6.rmi" \
  --import-rmi "$OUT_DIR/storage_s6.rmi" \
  --emit-rmi "$OUT_DIR/raft_s6.rmi" -o "$OUT_DIR/raft_s6.o"

echo "[stage6] compiling elysia_s6_test.runelle -> elysia_s6_test.o..."
"$RC6" "$STAGE6_DIR/elysia_s6_test.runelle" \
  --import-rmi "$OUT_DIR/bloom_s6.rmi" \
  --import-rmi "$OUT_DIR/storage_s6.rmi" \
  --import-rmi "$OUT_DIR/raft_s6.rmi" \
  -o "$OUT_DIR/elysia_s6_test.o"

echo "[stage6] linking $OUT_DIR/elysia_s6_test..."
"$CC" -no-pie \
  "$OUT_DIR/elysia_s6_test.o" \
  "$OUT_DIR/raft_s6.o" \
  "$OUT_DIR/storage_s6.o" \
  "$OUT_DIR/bloom_s6.o" \
  "$RT6_OBJ" \
  -Wl,-z,noexecstack \
  -o "$OUT_DIR/elysia_s6_test"
chmod +x "$OUT_DIR/elysia_s6_test"
echo "[stage6] OK: $OUT_DIR/elysia_s6_test ($(wc -c < "$OUT_DIR/elysia_s6_test") bytes)"

if [[ "$MODE" == "run" ]]; then
  "$OUT_DIR/elysia_s6_test"
fi
