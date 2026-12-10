// Encode one yuv420p10le frame with the libvpx wasm build, in this process.
//
//   node bench.mjs --dist <dir with vpxenc.mjs> --input <file.yuv> --w W --h H
//        --cpu N --cq Q [--deadline rt|good|best] [--runs 4] [--out file.ivf-less.vp9]
//        [--ctrls 33=0,47=1]   (raw codec control ids from vpx/vp8cx.h, integer values)
//
// Prints one JSON line. Run 0 is the cold first call in a fresh module; report the median of
// the remaining runs. Peak memory is the wasm memory size after the runs (it only grows).
import { readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const args = {};
for (let i = 2; i < process.argv.length; i += 2) args[process.argv[i].replace(/^--/, '')] = process.argv[i + 1];
const need = (k) => { if (args[k] === undefined) throw new Error(`missing --${k}`); return args[k]; };
const dist = resolve(need('dist'));
const w = +need('w'), h = +need('h'), cpu = +need('cpu'), cq = +need('cq');
const deadlineName = args.deadline ?? 'good';
const deadline = { best: 0, rt: 1, good: 2 }[deadlineName];
if (deadline === undefined) throw new Error(`--deadline must be rt, good or best`);
const runs = +(args.runs ?? 4);

const cw = (w + 1) >> 1, ch = (h + 1) >> 1;
const yBytes = w * h * 2, cBytes = cw * ch * 2;
const input = readFileSync(need('input'));
if (input.length !== yBytes + 2 * cBytes) throw new Error(`input is ${input.length} bytes, expected ${yBytes + 2 * cBytes}`);

const t0 = performance.now();
const { default: createModule } = await import(pathToFileURL(resolve(dist, 'vpxenc.mjs')).href);
const M = await createModule();
const instantiateMs = performance.now() - t0;
const memBytes = () => M.wasmMemory.buffer.byteLength;
const memAtStart = memBytes();

const yPtr = M._malloc(yBytes), uPtr = M._malloc(cBytes), vPtr = M._malloc(cBytes);
if (!yPtr || !uPtr || !vPtr) throw new Error('malloc failed');
M.HEAPU8.set(input.subarray(0, yBytes), yPtr);
M.HEAPU8.set(input.subarray(yBytes, yBytes + cBytes), uPtr);
M.HEAPU8.set(input.subarray(yBytes + cBytes), vPtr);
const memAfterInput = memBytes();

for (const kv of (args.ctrls ?? '').split(',').filter(Boolean)) {
  const [k, v] = kv.split('=').map(Number);
  if (M._hdr_vpx_set_ctrl(k, v) !== 0) throw new Error(`could not queue control ${kv}`);
}

const res = {
  dist: args.dist, input: args.input, w, h, cpu, cq, deadline: deadlineName, ctrls: args.ctrls ?? '',
  version: M.UTF8ToString(M._hdr_vpx_version()), node: process.version,
  instantiateMs: +instantiateMs.toFixed(1), memAtStart, memAfterInput,
  times: [], sizes: [], sha256: [], memAfterRun: [],
};
let lastOut = null;
for (let i = 0; i < runs; i++) {
  const t = performance.now();
  const rc = M._hdr_vpx_encode(yPtr, uPtr, vPtr, w, h, cpu, cq, deadline);
  const ms = performance.now() - t;
  if (rc !== 0) { res.error = `rc=${rc}: ${M.UTF8ToString(M._hdr_vpx_error())}`; break; }
  const ptr = M._hdr_vpx_output(), len = M._hdr_vpx_output_len();
  lastOut = Buffer.from(M.HEAPU8.subarray(ptr, ptr + len));
  res.times.push(+ms.toFixed(1));
  res.sizes.push(len);
  res.sha256.push(createHash('sha256').update(lastOut).digest('hex').slice(0, 16));
  res.memAfterRun.push(memBytes());
}
if (!res.error) {
  const warm = res.times.slice(1).sort((a, b) => a - b);
  res.coldMs = res.times[0];
  res.medianWarmMs = warm.length ? warm[warm.length >> 1] : null;
  res.bytes = res.sizes[0];
  res.deterministic = new Set(res.sha256).size === 1;
  res.peakMem = res.memAfterRun[res.memAfterRun.length - 1];
  if (args.out) writeFileSync(args.out, lastOut);
}
console.log(JSON.stringify(res));
