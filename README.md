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

- **Storage** uses a locked single-writer file. Store::write syncs each u64 key and optional u64 value before updating the sorted MemTable. None deletes. Recovery trims incomplete final frames and rejects CRC32 mismatches. A failed sync leaves the write outcome uncertain. Reopen before retrying. Flush creates immutable in-memory runs with Bloom filters. Table::encode and parse support independent SSTable images. The full WAL remains necessary for restart. No disk manifest or WAL rotation yet.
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
