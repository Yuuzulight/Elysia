# Elysia 0.1

A deterministic Rust laboratory for crash recovery, offline memory sync and consensus.
Two workspace crates, zero third-party dependencies. CPU only.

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

## Guarantees and boundaries

- **Storage** (native, std) uses a dedicated directory per Store::open with an exclusive writer lock. Existing standalone WAL files need separate migration. Store::write syncs each u64 key and optional u64 value before updating the MemTable. None deletes. Reopen after an I/O failure because the outcome may be uncertain. Recovery trims incomplete final WAL frames and rejects checksum errors.
  - Call flush() to publish L0 and rotate the WAL. Each compact() advances one level, merging all source and destination runs. Only L2 removes tombstones. Both return io::Result. get(key) and range(start, end) read newest values across all levels. The ordered range excludes end.
  - SSTables contain CRC32-framed sorted blocks of up to 64 rows, a Bloom filter, a sparse first-key/offset index and an ELYSST01 footer. Open validates and loads all live tables into memory. Range scans materialize matching keys.
  - CURRENT atomically selects a checksummed MANIFEST generation listing levels and the active WAL number. Files are staged, synced and renamed before obsolete generations are removed. Reopen cleans abandoned outputs. Process-crash recovery assumes atomic same-directory replacement. Directory sync is Unix-only, so Windows power-loss durability is unverified.
- **Offline sync** orders edits by hybrid clock and unique device ID. Exchange both deltas before merging. Keep device clocks and tombstones across sessions. A later winning write can recreate a key. The two-level Merkle tree uses 16 noncryptographic bucket hashes. For collision-independent reconciliation exchange all rows. Replica persistence belongs to the host.
- **Raft** accepts trusted messages for fixed groups of 3 through 5. Persist checkpoints before sending replies. Only committed entries are final. Each heartbeat carries a full sequence snapshot plus uncommitted suffix, so bandwidth grows with history. Earlier-term entries require a current-term proposal to advance commitment. There is no quorum read API.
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
