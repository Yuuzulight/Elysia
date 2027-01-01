import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BIN = path.resolve(__dirname, '../target/elysia');
const KEY = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
const WRONG_KEY = 'fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210';

function runCli(args, env = {}) {
  return execFileSync(BIN, args, {
    encoding: 'utf8',
    env: { ...process.env, ...env },
    timeout: 25000,
  }).trim();
}

function mkTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function spawnServer(dir, id, key) {
  return new Promise((resolve, reject) => {
    const child = spawn(BIN, [dir, String(id), 'serve', '127.0.0.1:0', '--once'], {
      env: { ...process.env, ELYSIA_KEY: key },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error(`server timed out waiting for listen; stderr=${stderr}`));
    }, 10000);

    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString('utf8');
      const m = stdout.match(/^listening (\d+\.\d+\.\d+\.\d+:\d+)/m);
      if (m) {
        clearTimeout(timer);
        resolve({ child, addr: m[1], getOutput: () => ({ stdout, stderr }) });
      }
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8');
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      if (!stdout.match(/^listening /m)) {
        reject(new Error(`server exited early code=${code} stderr=${stderr}`));
      }
    });
  });
}

function waitExit(child) {
  return new Promise((resolve) => {
    if (child.exitCode !== null || child.signalCode !== null) {
      resolve({ code: child.exitCode, signal: child.signalCode });
      return;
    }
    child.on('exit', (code, signal) => resolve({ code, signal }));
  });
}

test('CLI put/get/del/scan/status and UINT64_MAX roundtrip', () => {
  const dir = mkTempDir('elysia-e2e-cli-');
  try {
    assert.equal(runCli(['version']), 'elysia 1.1.0 (runelle)');
    runCli([dir, '1', 'put', '7', '42']);
    runCli([dir, '1', 'put', '2', '9']);
    runCli([dir, '1', 'put', '18446744073709551615', '18446744073709551614']);

    assert.equal(runCli([dir, '1', 'get', '7']), '42');
    assert.equal(runCli([dir, '1', 'get', '18446744073709551615']), '18446744073709551614');
    assert.equal(runCli([dir, '1', 'scan', '2', '7']), '2 9\n7 42');
    assert.equal(runCli([dir, '1', 'scan']), '2 9\n7 42\n18446744073709551615 18446744073709551614');
    assert.equal(runCli([dir, '1', 'status']), 'device=1 live=3');

    runCli([dir, '1', 'del', '7']);
    assert.equal(runCli([dir, '1', 'status']), 'device=1 live=2');
    assert.throws(() => runCli([dir, '1', 'get', '7']));
    // Wrong device ID rejected
    assert.throws(() => runCli([dir, '2', 'status']));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('Encrypted v2 TCP serve --once and sync convergence', async () => {
  const alice = mkTempDir('elysia-e2e-alice-');
  const bob = mkTempDir('elysia-e2e-bob-');
  let srv = null;
  try {
    runCli([alice, '1', 'put', '10', '100']);
    runCli([alice, '1', 'put', '20', '200']);
    runCli([bob, '2', 'put', '30', '300']);

    srv = await spawnServer(alice, 1, KEY);
    const syncOut = runCli([bob, '2', 'sync', srv.addr], { ELYSIA_KEY: KEY });
    const exit = await waitExit(srv.child);
    assert.equal(exit.code, 0, `server stderr=${srv.getOutput().stderr}`);
    assert.match(syncOut, /Stats \{ sent: 1, received: 2 \}/);
    assert.match(srv.getOutput().stdout, /Stats \{ sent: 2, received: 1 \}/);
    srv = null;

    assert.equal(runCli([alice, '1', 'get', '30']), '300');
    assert.equal(runCli([bob, '2', 'get', '10']), '100');
    assert.equal(runCli([bob, '2', 'get', '20']), '200');
    assert.equal(runCli([alice, '1', 'status']), 'device=1 live=3');
    assert.equal(runCli([bob, '2', 'status']), 'device=2 live=3');

    // Wrong key fails closed without mutating stores
    runCli([alice, '1', 'put', '40', '400']);
    srv = await spawnServer(alice, 1, KEY);
    assert.throws(() => runCli([bob, '2', 'sync', srv.addr], { ELYSIA_KEY: WRONG_KEY }));
    const badExit = await waitExit(srv.child);
    assert.notEqual(badExit.code, 0);
    srv = null;
    assert.throws(() => runCli([bob, '2', 'get', '40']));
    // Missing ELYSIA_KEY fails closed
    assert.throws(() => runCli([bob, '2', 'sync', '127.0.0.1:9'], { ELYSIA_KEY: '' }));
  } finally {
    if (srv && srv.child.exitCode === null) srv.child.kill('SIGKILL');
    fs.rmSync(alice, { recursive: true, force: true });
    fs.rmSync(bob, { recursive: true, force: true });
  }
});

test('Crash recovery reopen trims truncated WAL tail and rejects corrupt checksum', () => {
  const dir = mkTempDir('elysia-e2e-crash-');
  try {
    runCli([dir, '1', 'put', '5', '55']);
    runCli([dir, '1', 'put', '6', '66']);
    const walPath = path.join(dir, '1.wal');
    const orig = fs.readFileSync(walPath);
    // Append partial garbage frame header (truncated tail)
    const truncated = Buffer.concat([orig, Buffer.from([16, 0, 0, 0])]);
    // Write CRC32 of len=16 so it stops as incomplete tail rather than checksum error
    const tmp = Buffer.alloc(orig.length + 10);
    orig.copy(tmp);
    tmp.writeUInt32LE(16, orig.length);
    // Compute IEEE CRC32 of 4 bytes [16,0,0,0]
    let c = 0xffffffff >>> 0;
    for (let i = 0; i < 4; i++) {
      c ^= tmp[orig.length + i];
      for (let j = 0; j < 8; j++) c = ((c >>> 1) ^ ((c & 1) ? 0xedb88320 : 0)) >>> 0;
    }
    tmp.writeUInt32LE((~c) >>> 0, orig.length + 4);
    fs.writeFileSync(walPath, tmp);

    assert.equal(runCli([dir, '1', 'get', '6']), '66');
    assert.equal(fs.statSync(walPath).size, orig.length);

    // Corrupt a payload byte inside 1.wal -> must reject
    const bad = Buffer.from(orig);
    bad[9] ^= 0xff;
    fs.writeFileSync(walPath, bad);
    assert.throws(() => runCli([dir, '1', 'get', '5']));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('sim and jepsen CLI pass invariants', () => {
  const simOut = runCli(['sim', '42', '500']);
  assert.match(simOut, /^sim ok seed=42 ticks=500 committed=\d+$/);

  const jepOut = runCli(['jepsen', '328', '1000', '--mem']);
  assert.match(jepOut, /^jepsen ok seed=328 ticks=1000 completed=\d+ durable=0 elapsed_ms=\d+$/);
});

test('Studio zero-import WASM matches smoke.mjs assertions and edge cases', () => {
  const wasmPath = path.resolve(__dirname, '../target/elysia_wasm.wasm');
  const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
  assert.deepEqual(WebAssembly.Module.imports(mod), []);
  const { memory, reset, step } = new WebAssembly.Instance(mod).exports;

  reset(1);
  const initMemBytes = memory.buffer.byteLength;
  function call(...args) {
    const ptr = step(...args);
    assert.ok(ptr);
    return new Uint32Array(memory.buffer, ptr, 13);
  }
  for (let i = 0; i < 15; i++) call(0);
  assert.equal(call(5, 0, 42)[0], 3);
  for (let i = 0; i < 6; i++) call(0);
  assert.equal(call(6, 0, 42, 1)[8], 1);
  assert.deepEqual([...call(8).slice(9)], [1, 42, 1, 42]);

  function electionTrace(rate) {
    reset(1);
    if (rate === 100) call(4, rate, 0, 0);
    else if (rate !== undefined) assert.equal(step(4, rate, 0, 0), 0);
    // Copy each view before the next step reuses the output buffer.
    return Array.from({ length: 24 }, () => [...call(0)]);
  }
  const control = electionTrace();
  assert.equal(control.at(-1)[0], 3);
  for (const rate of [101, 0xffffffff]) {
    assert.deepEqual(electionTrace(rate), control);
  }
  for (const state of electionTrace(100)) {
    for (const role of [0, 3, 6]) assert.notEqual(state[role], 3);
  }

  // Verify lazy initialization when step() is called before reset().
  const lazyInst = new WebAssembly.Instance(mod).exports;
  const lazyPtr = lazyInst.step(0, 0, 0, 0);
  assert.ok(lazyPtr);
  assert.deepEqual([...new Uint32Array(lazyInst.memory.buffer, lazyPtr, 13)], control[0]);

  // Invalid ops / out-of-range indices return 0 without corrupting state.
  assert.equal(step(1, 3, 0, 0), 0);
  assert.equal(step(2, -1, 0, 0), 0);
  assert.equal(step(5, 3, 99, 0), 0);
  assert.equal(step(6, 2, 1, 1), 0);
  assert.equal(step(7, -1, 0, 1), 0);
  assert.equal(step(9, 0, 0, 0), 0);
  assert.equal(step(0xffffffff, 0, 0, 0), 0);

  // Fault injection, kill/restart, partition, tombstone sync, and zero memory growth.
  reset(7);
  call(4, 25, 1, 0);
  for (let i = 0; i < 120; i++) call(0);
  call(1, 0, 0, 0);
  assert.equal(step(5, 0, 123, 0), 0);
  assert.equal(call(2, 0, 0, 0)[0], 1);
  call(3, 1, 0, 0);
  call(0);
  call(3, 0, 0, 0);
  call(6, 0, 0xabcdef01, 5);
  assert.deepEqual([...call(8, 0, 0, 6).slice(9)], [1, 0xabcdef01, 1, 0xabcdef01]);
  call(7, 1, 0, 10);
  assert.deepEqual([...call(8, 0, 0, 11).slice(9)], [0, 0, 0, 0]);
  assert.equal(memory.buffer.byteLength, initMemBytes);
});
