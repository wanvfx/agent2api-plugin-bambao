// Package a locally verified WASM; strip only custom metadata, never byte-scan or patch code.
import { readFileSync } from 'node:fs';
import { deflateRawSync } from 'node:zlib';
import { zip } from './zip.mjs';

function leb(data, offset) {
  let value = 0, shift = 0, b;
  do {
    if (offset >= data.length || shift > 63) throw new Error('Malformed WASM section length');
    b = data[offset++];
    value += (b & 0x7f) * 2 ** shift;
    shift += 7;
  } while (b & 0x80);
  return [value, offset];
}

export function withoutCustomSections(input) {
  if (input.subarray(0, 8).toString('hex') !== '0061736d01000000') throw new Error('Not a WASM binary');
  const chunks = [input.subarray(0, 8)];
  let p = 8;
  const seen = new Map();
  while (p < input.length) {
    const start = p, id = input[p++];
    if (id > 12) throw new Error('Unknown section');
    const [len, after] = leb(input, p);
    const end = after + len;
    if (end > input.length) throw new Error('Truncated section');
    if (id === 0) {
      const [n, nameStart] = leb(input, after);
      const name = input.subarray(nameStart, nameStart + n).toString('utf8');
      console.log(`[package] omit custom section: ${name}`);
    } else {
      if (seen.has(id) || (id === 12 && !seen.has(10))) throw new Error('Out-of-order core section');
      seen.set(id, true);
      chunks.push(input.subarray(start, end));
    }
    p = end;
  }
  for (const id of [1, 3, 7, 10]) if (!seen.has(id)) throw new Error(`Missing core section ${id}`);
  return Buffer.concat(chunks);
}

export function packageWasm(bytes) {
  // Context-independent Deflate makes repeated local builds reproducible byte-for-byte.
  return deflateRawSync(bytes, { level: 9, memLevel: 9 });
}

export { readFileSync, zip };
