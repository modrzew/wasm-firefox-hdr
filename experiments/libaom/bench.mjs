// Encode one yuv420p10le frame with the libaom wasm build, in this process.
//
//   node bench.mjs --dist <dir with aomenc.mjs> --input <file.yuv> --w W --h H
//        --cpu N --cq Q [--flags F] [--runs 4] [--out file.obu]
//        [--opts tune=iq,enable-cdef=1] [--stackprobe 1]
//
// Prints one JSON line. Run 0 is the cold first call in a fresh module; the
// caller treats it as the warm-up and takes the median of the remaining runs.
// flags: 1 = cfg.full_still_picture_hdr, 2 = AV1E_SET_FORCE_VIDEO_MODE.
import { readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const args = {};
for (let i = 2; i < process.argv.length; i += 2) args[process.argv[i].replace(/^--/, '')] = process.argv[i + 1];
const need = (k) => { if (args[k] === undefined) throw new Error(`missing --${k}`); return args[k]; };
const dist = resolve(need('dist'));
const w = +need('w'), h = +need('h'), cpu = +need('cpu'), cq = +need('cq');
const flags = +(args.flags ?? 0), runs = +(args.runs ?? 4);

const cw = (w + 1) >> 1, ch = (h + 1) >> 1;
const yBytes = w * h * 2, cBytes = cw * ch * 2;
const input = readFileSync(need('input'));
if (input.length !== yBytes + 2 * cBytes) throw new Error(`input is ${input.length} bytes, expected ${yBytes + 2 * cBytes}`);

const t0 = performance.now();
const { default: createModule } = await import(pathToFileURL(resolve(dist, 'aomenc.mjs')).href);
const M = await createModule();
const instantiateMs = performance.now() - t0;

const memBytes = () => M.wasmMemory.buffer.byteLength;
const memAtStart = memBytes();

// Stack high-water mark: the stack grows down from base to end and starts out
// zeroed, so the lowest non-zero byte marks the deepest use so far.
const stackBase = M._emscripten_stack_get_base(), stackEnd = M._emscripten_stack_get_end();
// With --stackprobe 1 the unused part of the stack is first filled with 0xA5
// (more reliable: deep frames that only ever stored zeros are still detected
// unless they were never written at all).
const probe = +(args.stackprobe ?? 0) === 1 && typeof M._emscripten_stack_get_current === 'function';
const fill = probe ? 0xa5 : 0;
if (probe) M.HEAPU8.fill(fill, stackEnd, M._emscripten_stack_get_current() - 256);
const stackUsed = () => {
  const heap = M.HEAPU8;
  let p = stackEnd;
  while (p < stackBase && heap[p] === fill) p++;
  return stackBase - p;
};

const yPtr = M._malloc(yBytes), uPtr = M._malloc(cBytes), vPtr = M._malloc(cBytes);
if (!yPtr || !uPtr || !vPtr) throw new Error('malloc failed');
M.HEAPU8.set(input.subarray(0, yBytes), yPtr);
M.HEAPU8.set(input.subarray(yBytes, yBytes + cBytes), uPtr);
M.HEAPU8.set(input.subarray(yBytes + cBytes), vPtr);
const memAfterInput = memBytes();

// Optional aomenc-style key=value options, queued in the shim.
const cstr = (str) => {
  const b = new TextEncoder().encode(str);
  const p = M._malloc(b.length + 1);
  M.HEAPU8.set(b, p);
  M.HEAPU8[p + b.length] = 0;
  return p;
};
for (const kv of (args.opts ?? '').split(',').filter(Boolean)) {
  const [k, v] = kv.split('=');
  const kp = cstr(k), vp = cstr(v);
  if (M._hdr_aom_set_option(kp, vp) !== 0) throw new Error(`could not queue option ${kv}`);
  M._free(kp); M._free(vp);
}

const res = {
  dist: args.dist, input: args.input, w, h, cpu, cq, flags, opts: args.opts ?? '',
  version: M.UTF8ToString(M._hdr_aom_version()),
  node: process.version, instantiateMs: +instantiateMs.toFixed(1),
  memAtStart, memAfterInput, times: [], sizes: [], sha256: [], memAfterRun: [],
};

let lastOut = null;
for (let i = 0; i < runs; i++) {
  const t = performance.now();
  const rc = M._hdr_aom_encode(yPtr, uPtr, vPtr, w, h, cpu, cq, flags);
  const ms = performance.now() - t;
  if (rc !== 0) {
    res.error = `rc=${rc}: ${M.UTF8ToString(M._hdr_aom_error())}`;
    break;
  }
  const ptr = M._hdr_aom_output(), len = M._hdr_aom_output_len();
  lastOut = Buffer.from(M.HEAPU8.subarray(ptr, ptr + len)); // copy out of the heap
  res.times.push(+ms.toFixed(1));
  res.sizes.push(len);
  res.sha256.push(createHash('sha256').update(lastOut).digest('hex').slice(0, 16));
  res.memAfterRun.push(memBytes());
}
res.stackUsed = stackUsed();
res.stackSize = stackBase - stackEnd;
res.stackProbe = probe;
if (!res.error) {
  const warm = res.times.slice(1).sort((a, b) => a - b);
  res.coldMs = res.times[0];
  res.medianWarmMs = warm.length ? warm[warm.length >> 1] : null;
  res.bytes = res.sizes[0];
  res.deterministic = new Set(res.sha256).size === 1;
  res.peakMem = res.memAfterRun[res.memAfterRun.length - 1];
  res.memAfterFirst = res.memAfterRun[0];
  if (args.out) writeFileSync(args.out, lastOut);
}
console.log(JSON.stringify(res));
