import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
const mod = new WebAssembly.Module(readFileSync('target/wasm32-unknown-unknown/release/elysia_wasm.wasm'));
assert.deepEqual(WebAssembly.Module.imports(mod), []);
const { memory, reset, step } = new WebAssembly.Instance(mod).exports;
reset(1);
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
