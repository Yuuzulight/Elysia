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
