# Changelog

## 1.0.0

- Added the Mana C interface, persistent elysia commands and authenticated TCP sync service. Both interfaces share the Peer directory format and use inclusive scan bounds.
- Includes native WAL and leveled tables, offline reconciliation, TCP peer deltas, durable fixed-group Raft with snapshot transfer, deterministic simulation and the import-free Wasm studio.
- Existing standalone WALs require migration. In-memory Raft checkpoints changed in M3. Windows power-loss durability remains unverified. See README for protocol and recovery limits.
