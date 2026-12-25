# Elysia 1.0.0

A deterministic Rust laboratory for crash recovery, offline memory sync and consensus.
Four workspace crates. Native std sync uses BLAKE3, ChaCha20-Poly1305 and OS randomness. The no-default-features core and Wasm remain dependency-free apart from workspace code. CPU only.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dark.svg">
  <img src="docs/assets/light.svg" alt="The native host and Wasm studio drive shared Rust storage, sync and Raft components. Only the native adapter accesses disk.">
</picture>

## Run locally

Use current stable Rust and Node for the Wasm smoke test.

```sh
cargo test -j 2 -- --test-threads=2
cargo check -j 2 -p elysia-core --no-default-features
rustup target add wasm32-unknown-unknown
cargo build -j 2 --release --target wasm32-unknown-unknown -p elysia-wasm
node smoke.mjs
```

## CLI and Mana

Build with `cargo build --locked -j 2 -p elysia-cli -p elysia-ffi`. Run the binary from target/debug. Each command opens or creates a dedicated directory with a permanent unsigned device ID. Keys and values are unsigned 64-bit integers. Writes use system milliseconds. Missing gets and other errors exit nonzero.

```sh
elysia alice 1 put 7 42
elysia alice 1 get 7
elysia alice 1 scan 0 7
elysia alice 1 status
elysia alice 1 del 7
elysia alice 1 scan
```

Scan lists live key/value pairs in ascending order with optional inclusive bounds. Status shows device and live count. Set ELYSIA_KEY in both environments to the same random 32 bytes encoded as 64 hex digits before networking.

```sh
# Terminal one holds the exclusive directory lock until stopped
elysia alice 1 serve 127.0.0.1:9100
# Terminal two initiates one bidirectional delta exchange
elysia bob 2 sync 127.0.0.1:9100
```

Serve handles one session at a time. Append `--once` for a single attempt. Use numeric socket addresses. Stop the service before opening its directory locally. Neither interface schedules compaction, so WAL usage can grow.

Link the native shared or static library using [include/elysia.h](include/elysia.h). The opaque handle uses the same Peer storage as the CLI. Serialize calls and initialize outputs as documented. Read get output only on success. Scan buffers outlive the handle and must be released with elysia_buffer_free. An unwinding Rust panic returns ELYSIA_PANIC. Invalid foreign pointers, ownership violations and aborts remain outside this guarantee. Close and reopen after I/O errors or panics.

## Native TCP sync (Milestone 2)

Open one Peer per dedicated Store directory with a permanent unique device ID. Both hosts supply the same random 32-byte secret. Keyed peers require v2 and reject v1 without fallback. Upgrade both ends together. Explicit None on both ends retains unauthenticated plaintext v1 with CRC32 only for trusted isolated networks.

Each side generates a fresh 32-byte OS challenge. Role-specific keyed BLAKE3 proofs cover both ordered challenges including magic, version and roles. Separate labels derive a session key and independent directional keys. ChaCha20-Poly1305 encrypts every payload including Hello. Each direction starts at sequence zero and requires the exact next number. The nonce is four zero bytes followed by the little-endian u64 sequence. The connection fails closed before using u64::MAX or on any protocol or randomness error.

The secret authenticates group membership. Any holder can claim any device ID. There is no forward secrecy, so later key disclosure exposes recorded sessions. Message types, sizes and timing remain visible. Storage is not encrypted by sync. Restrict network access to limit connection exhaustion and keep secrets outside the database.

```rust
use elysia_core::peer::Peer;
use std::net::{SocketAddr, TcpListener};

fn server(listener: &TcpListener, secret: [u8; 32]) -> std::io::Result<()> {
    let mut peer = Peer::open("server-db", 1, Some(secret))?;
    peer.serve_once(listener)?;
    Ok(())
}

fn client(addr: SocketAddr, secret: [u8; 32], now_ms: u64) -> std::io::Result<()> {
    let mut peer = Peer::open("client-db", 2, Some(secret))?;
    peer.write(now_ms, 7, Some(42))?;
    let counts = peer.connect(addr)?;
    println!("{counts:?}");
    Ok(())
}
```

Bind the listener to a reachable interface and repeat serve_once for successive connections. Each connection exchanges Hello IDs, then runs Summary → DeltaRequest → DeltaBatch → Ack in each direction. Summaries list every key and its winning (physical milliseconds, logical counter, device ID). Only newer or missing edits travel in batches. Stats counts edits, excluding metadata. The authenticated v2 header contains ELYS, version 2, type, direction (1 client to server, 0 reverse), u64 sequence and u32 payload length in little-endian order. Ciphertext and a 16-byte tag follow.

The 8 MiB payload limit permits 204,600 keys including retained tombstones (41 bytes each). Each commit rewrites a checksummed SYNC snapshot before applying Store writes and acknowledging. Reopen Peer after I/O errors to repair interrupted writes. Retry dropped sessions, as directions commit separately. First open imports existing live Store values at clock zero. Thereafter write exclusively through Peer. Raw Store writes bypass version tracking. Loopback tests cover the protocol. LAN and Tailscale deployment remain untested.

## Guarantees and boundaries

- **Storage** (native, std) uses a dedicated directory per Store::open with an exclusive writer lock. Existing standalone WAL files need separate migration. Store::write syncs each u64 key and optional u64 value before updating the MemTable. None deletes. Reopen after an I/O failure because the outcome may be uncertain. Recovery trims incomplete final WAL frames and rejects checksum errors.
  - Call flush() to publish L0 and rotate the WAL. Each compact() advances one level, merging all source and destination runs. Only L2 removes tombstones. Both return io::Result. get(key) and range(start, end) read newest values across all levels. The ordered range excludes end.
  - SSTables contain CRC32-framed sorted blocks of up to 64 rows, a Bloom filter, a sparse first-key/offset index and an ELYSST01 footer. Open validates and loads all live tables into memory. Range scans materialize matching keys.
  - CURRENT atomically selects a checksummed MANIFEST generation listing levels and the active WAL number. Files are staged, synced and renamed before obsolete generations are removed. Reopen cleans abandoned outputs. Process-crash recovery assumes atomic same-directory replacement. Directory sync is Unix-only, so Windows power-loss durability is unverified.
- **Offline sync** orders edits by hybrid clock and unique device ID. Exchange both deltas before merging. Keep device clocks and tombstones across sessions. A later winning write can recreate a key. The two-level Merkle tree uses 16 noncryptographic bucket hashes. For collision-independent reconciliation exchange all rows. Replica persistence belongs to the host.
- **Raft** accepts trusted messages for fixed groups of 3 through 5. Only committed entries are final. Earlier-term entries require a current-term proposal to advance commitment. There is no quorum read API.
- With std, use `raft::Durable::open(directory, id, count)` with one exclusive writer per node directory. Changes to term, vote, commit index, snapshot and remaining log are published together before returning packets or proposal indices. Each change rewrites a BLAKE3-checked image via a synced temporary file and rename, with directory sync on Unix. Reopen on write failure. This targets process crashes. Windows power-loss durability is unverified. The in-memory Node requires caller-managed persistence and its checkpoint layout changed in M3.
- Call `compact()` to move the committed prefix into a snapshot. InstallSnapshot sends up to 1024 bytes per chunk and restarts after loss of partial receiver state. Append carries the full remaining suffix. The sequence state machine keeps decoded history for inspection, so memory and snapshot size still grow with history.
- The native Jepsen-style test runs seeds 328 and 991 for 10,000 ticks each with partitions, loss, delays, reordering, duplicates and disk reopen. It checks historical election safety, log matching and append-only committed prefixes with real-time ordering. It simulates crashes between calls, without killing OS processes.
- **Simulation** replays framed checkpoints from memory. Tests exercise 500 ticks per cluster size, checking prefix agreement and real-time ordering of completed sequence appends under faults. These bounded checks do not establish general linearizability. The simulator also compares actual replica maps after reconciliation.

## Studio ABI

Instantiate elysia_wasm.wasm without imports. Call reset(seed) then step(op,a,b,c) with unsigned 32-bit arguments. Zero means invalid or rejected. Otherwise read 13 little-endian u32 words at the returned byte offset before the next call. Reacquire memory.buffer after each call.

Three node triples give role (0 down, 1 follower, 2 candidate, 3 leader), term and commit index. Two device pairs give presence and value for key zero.

| op | action | arguments |
|---|---|---|
| 0 | tick | |
| 1 / 2 | kill / restart | node |
| 3 | split network | bit mask, zero heals |
| 4 | configure network | drop percentage, reorder flag |
| 5 | propose | node, command |
| 6 / 7 | put / delete | device, value, milliseconds |
| 8 | reconcile | 0, 0, milliseconds |

Source available under [Mashiron-1.0](LICENSE). Retain the [NOTICE](NOTICE).

## Benchmarks

Run `cargo run --release -p elysia-bench -j 2`. One CPU-only run on an AMD Ryzen 7 5800X
(8 cores), Windows 11 Home build 26300, rustc 1.99.0, using the local temporary directory:

| Workload | Measured result |
| --- | ---: |
| Sequential writes | 453.69 ops/s |
| Random writes | 456.11 ops/s |
| Present lookup p50 / p99 | 0 / 100 ns |
| Absent Bloom rejection p50 / p99 | 100 / 100 ns |
| Two flushes combined | 38.641 ms |
| One compaction | 13.8695 ms |
| Encrypted v2 delta / full sync | 4,651 / 5,690 bytes |

Each write pass inserts keys 0 through 255 into a fresh store with a WAL sync per write.
Random order uses a seed-42 Fisher-Yates shuffle. A separate store flushes two batches
of 16 consecutive keys and compacts them together. Each lookup distribution uses 10,000
individually timed in-memory reads cycling over 32 keys, with nearest-rank percentiles.
The absent set excludes false positives using the current Bloom bit calculation.
The 0 ns median means the timer did not advance between reads of the clock.
Timer granularity and overhead limit both distributions. These are single-run observations.

A loopback relay counts TCP payload bytes in both directions including authentication,
summaries, requests, encrypted batches and acknowledgements. After an unmeasured initial
64-key sync, the sender changes one value and syncs to the previous replica, then sends
the same state to an empty replica. The benchmark checks transferred edit counts and
replica equality. Network headers and retransmissions are excluded.
