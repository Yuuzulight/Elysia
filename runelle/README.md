# Elysia (Runelle 1.1.0 Rewrite)

Standalone native Runelle `1.1.0` rewrite of Elysia's durable LSM/WAL storage engine, HLC + 16-bucket Merkle offline sync, authenticated/encrypted v2 TCP peer sync (BLAKE3 + ChaCha20-Poly1305), fixed-group (`3..=5`) Raft consensus with chunked snapshots, deterministic fault simulator / Studio ABI, Jepsen-style verifier, and portable C11 ABI (`include/elysia.h`).

Everything in this directory lives strictly under `runelle/` without modifying Elysia's existing Rust/C/docs/config files.

## Architecture

| File | Responsibility |
| --- | --- |
| `runelle.pkg` | Runelle `1.1.0` package manifest (`edition = 2026`, `min_runelle = 1.1.0`). |
| `build.sh` | Supports `--check`, default build (`target/elysia` + `target/libelysia.a`), `--test`, `--cross-check` (`linux-x64`, `win64`, `linux-arm64`, `darwin-arm64`), `--ffi-test`, and `--wasm` (`target/elysia_wasm.wasm`). |
| `runtime/elysia_host_bridge.c` | Portable C11 (`-std=c11 -O2 -Wall -Wextra -Werror`, POSIX + Win32) host bridge: `flock`/`LockFileEx` exclusive directory locks with explicit Win32 error mapping, atomic publish with `fsync`/`FlushFileBuffers` + `MoveFileExA(..., MOVEFILE_REPLACE_EXISTING \| MOVEFILE_WRITE_THROUGH)` (bounded retry on `ERROR_SHARING_VIOLATION`) + directory sync barrier + temp-file cleanup on failure, WAL truncation bounds checks, `u64` exact arithmetic on 8-byte LE handles, IEEE CRC32, Bloom filter bits, monotonic ns/ms clocks, OS CSPRNG (`getrandom`/`arc4random_buf`/`BCryptGenRandom`), numeric IPv4/loopback TCP, and the full standalone `include/elysia.h` C ABI (`-DELYSIA_FFI_STANDALONE`). |
| `src/util.runelle` | `u64` handle helpers, hex encode/decode, CRC32 framing/scanning, sorted packed map (`pmap`), and CLI arg helpers. |
| `src/storage.runelle` | Durable LSM/WAL `Store` with exact `ELYMAN01`, `CURRENT`, `ELYSST01` (64-row CRC32-framed blocks, 128-bit Bloom filter, sparse first-key/offset index), L0->L1->L2 compaction with tombstone GC only at L2, incomplete-tail WAL trimming, checksum rejection, and abandoned-file cleanup. |
| `src/sync.runelle` | Hybrid Logical Clock `(ms, counter, device_id)`, tombstone retention, 16-bucket 2-level FNV-1a Merkle tree, delta computation, and convergent merge. |
| `src/peer.runelle` | `Peer` owning `Store` + durable checksummed `SYNC` snapshot (exact 41-byte row layout). Uses Runelle `stdlib/stage4/{blake3,crypto}` for v2 keyed BLAKE3 handshake/key derivation + RFC 8439 ChaCha20-Poly1305 AEAD (`ELYSIA_KEY` 64 hex digits, directional `u64` sequence nonces, fail-closed at `u64::MAX`, no v1 downgrade) and retains plaintext v1 CRC32 when explicitly unkeyed. |
| `src/raft.runelle` | Fixed-group (`3..=5`) Raft with leader election, term/vote persistence, log matching, earlier-term commit safety, `compact()` snapshots, 1024-byte `InstallSnapshot` chunking with `Progress` restart, and BLAKE3-checked atomic `Durable` node images. |
| `src/sim.runelle` | Deterministic LCG PRNG fault simulator (partitions, drop, delay, reorder, duplicate, crash/restart from framed checkpoints), Studio ABI (`studio_reset`, `studio_step` ops `0..=8`), and Jepsen-style verifier (seeds `328` & `991` × `10,000` ticks). |
| `src/studio_wasm.runelle` | 100% pure Stage-4 Runelle Studio simulator compiled by `runellec4-wasm` into zero-import `target/elysia_wasm.wasm` (`reset(seed)` + `step(op, a, b, c)` ops `0..=8`, returning `r4_wasm_ptr` to 13 LE `u32` words `[3 × (role, term, commit_len), 2 × (present, value)]`). Uses exact overflow-safe 64-bit LCG arithmetic, lazy singleton init inside an immortal 696,036-byte root handle (zero heap/memory growth across resets and steps), and matches `elysia-wasm/src/lib.rs` wire behavior and `smoke.mjs` assertions byte-for-byte. |
| `src/main.runelle` | CLI matching `elysia-cli`, plus `sim`, `jepsen`, `bench`, `version`, and `help`. |

### Wire & On-Disk Compatibility

- `LOCK`, `CURRENT`, `MANIFEST-<gen>` (`ELYMAN01`), `<id>.wal`, `<id>.sst` (`ELYSST01`), and `SYNC` match Elysia's exact CRC32-framed little-endian formats.
- A directory written by `runelle/target/elysia` can be opened and mutated by `runelle/target/libelysia.a` (and vice versa).
- TCP v2 encrypted handshake (`"ELYS\x02"` + role + 32-byte nonce, keyed BLAKE3 proofs/session derivation, 19-byte AAD header + ChaCha20-Poly1305 ciphertext/16-byte tag) matches `elysia-core/src/peer.rs` byte-for-byte.
- Raft `RAFT` durable image matches `elysia-core/src/raft/disk.rs` (32-byte BLAKE3 hash + `[id, n]` + checkpoint).
- Studio WASM (`target/elysia_wasm.wasm`, `10,377` bytes, zero imports) matches `elysia-wasm/src/lib.rs` ops `0..=8` and `elysia-core/src/sim.rs` PRNG/Raft/HLC semantics byte-for-byte.

### Build Constraints

- Every function is defined before its first call site across module concatenation order and within each module (single-pass `rc4-win64` compatible).
- All Runelle functions and `el_*` C bridge functions obey the Stage-4 ABI (`<= 8` `int32_t` parameters, `int32_t` return).
- Zero-leak heap discipline verified via a 1,200-iteration stress loop in `tests/unit_test.runelle` and zero linear-memory growth in `target/elysia_wasm.wasm`.

## Usage

### Build & Test

```sh
bash runelle/build.sh --check          # runelle check + runelle-pkg resolve
bash runelle/build.sh                  # builds target/elysia & target/libelysia.a
bash runelle/build.sh --test           # builds & runs target/elysia_unit_test
bash runelle/build.sh --cross-check    # linux-x64, win64, linux-arm64, darwin-arm64
bash runelle/build.sh --ffi-test       # C11 smoke test against include/elysia.h + target/libelysia.a
bash runelle/build.sh --wasm           # zero-import target/elysia_wasm.wasm via runellec4-wasm
node --test --test-timeout=30000 runelle/tests/elysia_e2e.test.mjs
node runelle/tests/bench.mjs
```

### CLI

```sh
./runelle/target/elysia alice 1 put 7 42
./runelle/target/elysia alice 1 get 7
./runelle/target/elysia alice 1 scan 0 7
./runelle/target/elysia alice 1 status
./runelle/target/elysia alice 1 del 7

export ELYSIA_KEY=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
./runelle/target/elysia alice 1 serve 127.0.0.1:9100 --once
./runelle/target/elysia bob 2 sync 127.0.0.1:9100

./runelle/target/elysia sim 42 500
./runelle/target/elysia jepsen              # seeds 328 & 991 x 10,000 ticks (durable)
./runelle/target/elysia jepsen 328 10000 --mem
./runelle/target/elysia bench
./runelle/target/elysia version
```

### C ABI (`include/elysia.h`)

Link `runelle/target/libelysia.a` with `-Iinclude`. `libelysia.a` is compiled with `-DELYSIA_FFI_STANDALONE` (no `main` symbol or Runelle runtime symbols required) and exposes `elysia_open`, `elysia_close`, `elysia_get`, `elysia_put`, `elysia_delete`, `elysia_scan`, and `elysia_buffer_free`.

```sh
cc -std=c11 -O2 -Iinclude app.c runelle/target/libelysia.a -o app
```

## Verification Matrix

| Check | Result |
| --- | --- |
| `build.sh --check` (`runelle check` × 9 files incl. `src/studio_wasm.runelle` + `runelle-pkg resolve`) | PASS |
| `build.sh` (`target/elysia` = `159,736` bytes, `target/libelysia.a` = `25,356` bytes) | PASS |
| `build.sh --wasm` (`target/elysia_wasm.wasm` = `10,377` bytes, zero imports, `1 MiB` static memory) | PASS |
| `build.sh --test` (`target/elysia_unit_test` = `163,832` bytes; unit + WAL recovery + LSM L0->L1->L2 + crash hooks + HLC/Merkle + Raft + Durable vote/snapshot + Jepsen `328` & `991` × `10,000` durable ticks + 1,200-iter leak loop) | PASS |
| `build.sh --cross-check` (`linux-x64` 157K, `win64` 263K, `linux-arm64` 265K, `darwin-arm64` 227K) | 4/4 PASS |
| `build.sh --ffi-test` (`tests/ffi_smoke.c` vs `include/elysia.h` + `target/libelysia.a`) | PASS |
| `node --test --test-timeout=30000 runelle/tests/elysia_e2e.test.mjs` (CLI + encrypted v2 TCP + crash recovery + sim/jepsen + Studio zero-import WASM `smoke.mjs` parity) | 5/5 PASS (`825 ms`) |

## Benchmarks (7-Trial Median)

Run via `node runelle/tests/bench.mjs` on this Linux VM (Ubuntu 24.04). The Rust baseline values are from the root `README.md` (single Windows 11 / AMD Ryzen 7 5800X run — different OS/filesystem `fsync` latency and CPU timer granularity).

| Metric | Runelle 1.1.0 (Linux VM, 7-trial median) | Rust README Baseline (Windows, 1 run) |
| --- | ---: | ---: |
| Binary size (`target/elysia`) | `159,736` bytes (`156 KiB`) | — |
| Static C library (`target/libelysia.a`) | `25,356` bytes (`24.8 KiB`) | — |
| Studio WASM (`target/elysia_wasm.wasm`, zero imports) | `10,377` bytes (`10.1 KiB`) | — |
| Cold start (`version`) | `4.262` ms | — |
| Sequential writes (256 keys, `fsync`/write) | `156.82` ops/s | `453.69` ops/s |
| Random writes (256 keys, seed 42, `fsync`/write) | `160.02` ops/s | `456.11` ops/s |
| Two flushes combined (2 × 16 keys) | `95.204` ms | `38.641` ms |
| One compaction | `35.49` ms | `13.8695` ms |
| Present lookup p50 / p99 (10k in-memory reads) | `524` / `813` ns | `0` / `100` ns |
| Absent Bloom miss p50 / p99 (10k reads) | `250` / `378` ns | `100` / `100` ns |
| Jepsen seed `328` × `10,000` ticks (in-memory) | `1,508` ms | — |
| Jepsen seed `991` × `10,000` ticks (in-memory) | `1,505` ms | — |
| Jepsen seed `328` × `10,000` ticks (durable, 1 run) | `17,782` ms | — |
| Jepsen seed `991` × `10,000` ticks (durable, 1 run) | `18,508` ms | — |
| Peak RSS (`RUSAGE_CHILDREN`) | `9,600` KB | — |

Write, flush, compaction, and durable Jepsen timings are dominated by VM `fsync` + directory sync latency. In-memory lookup p50/p99 includes two `clock_gettime(CLOCK_MONOTONIC)` calls across the C bridge inside the timed loop. Note: `x86_64-w64-mingw32-gcc` is not installed on this VM, so the hardened `#if defined(_WIN32)` durability paths were audited by inspection while POSIX paths were compiled and verified under `cc -std=c11 -O2 -Wall -Wextra -Werror`.
