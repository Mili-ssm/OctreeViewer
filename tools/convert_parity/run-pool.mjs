// Block worker pool parity under Node: the REAL `runBlockPool` (examples/web-host/block-pool.mjs)
// drives `WasmCoreConverter` with `worker_threads` workers (pool-worker.mjs). Build the bindings and
// `native_convert` first (the `convert parity bindings` step of scripts/check.sh does).
//
// Default mode, over the data/samples LAS files with a tiny spool budget (the spools spill, which
// each run asserts through `spilledBytes`):
//   - N = 1, 2 and 4 block workers give the SHA-256 of the native CLI for .oct and .octattrs
//     (N = 1 is the pool path with one worker, not `convert()`); each run must apply results that
//     workers prepared (a run that went inline fails);
//   - a worker that fails on job 2 (the third) rejects the conversion with that error and leaves no
//     file in the work directory;
//   - aborting after the first applied result rejects with `AbortError` and leaves no file either.
// The harness `cleanup` mirrors converter-worker.js `cleanup` (abort the pool, free the converter,
// close the handles, remove the partial files); that one removes OPFS entries, so it cannot run here.
// Exits non-zero on any mismatch or problem; every wait has a timeout.
//
// Single-case mode (one JSON line like time-bindings.mjs, no native comparison):
//   node run-pool.mjs --input FILE --block-workers N [--spool-budget-bytes B] [--ram-budget R] [--work-dir DIR]
// Defaults: B = 2 GiB, R = 4e9 (converter-worker.js DEFAULT_RAM_BUDGET), DIR = target/convert_parity/pool-single.
// Adds `blockWorkers` (workers used), `blockStageMs` (the `writing` stage, as in time-bindings),
// `coordinatorMemoryBytes` (peak of the coordinator's `memoryBytes()`, sampled after plan, after each
// applied result and after finish), `wasmMemorySampledBytes` (as in time-bindings: the wasm memory
// size seen at progress callbacks and after finish) and `workerMemoryBytesMax`.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { closeSync, createReadStream, existsSync, fstatSync, mkdirSync, openSync, readFileSync, readSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Worker } from "node:worker_threads";

import { runBlockPool } from "../../examples/web-host/block-pool.mjs";
import { createSpoolHost } from "../../examples/web-host/spool-tiers.mjs";
import { openFsSyncHandle } from "../../examples/web-host/tests/support/fs-sync-handle.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const pkg = join(root, "target/convert_parity/pkg");
const nativeBin = join(root, "target/release/native_convert");
const cli = {};
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i += 2) {
  if (!argv[i].startsWith("--") || argv[i + 1] === undefined) throw new Error(`bad argument ${argv[i]}`);
  cli[argv[i].slice(2)] = argv[i + 1];
}
const singleInput = cli.input !== undefined;

const TINY_SPOOL_BUDGET_BYTES = 64 * 1024;
const JOB_TIMEOUT_MS = 60_000;
const RUN_TIMEOUT_MS = 20 * 60_000;
// The window formula of converter-worker.js (ram budget minus spools minus the workers' peaks).
const GB = 1e9;
const RAM_BUDGET = Number(cli["ram-budget"] ?? 4 * GB);
if (!(RAM_BUDGET > 0)) throw new Error("--ram-budget must be a positive number of bytes");
const BLOCK_WORKER_PEAK_BYTES = 256 * 2 ** 20;
const MIN_WINDOW_BYTES = 64 * 2 ** 20;
const windowBytes = (spoolBudget, workers) => Math.max(MIN_WINDOW_BYTES, RAM_BUDGET - spoolBudget - workers * BLOCK_WORKER_PEAK_BYTES);

function fdBlob(fd, start = 0, end = fstatSync(fd).size) {
  return { size: end - start, fd, start, slice: (a, b) => fdBlob(fd, start + a, Math.min(start + b, end)) };
}
globalThis.FileReaderSync = class {
  readAsArrayBuffer(blob) {
    const buffer = new ArrayBuffer(blob.size);
    const view = new Uint8Array(buffer);
    let done = 0;
    while (done < view.length) {
      const n = readSync(blob.fd, view, done, view.length - done, blob.start + done);
      if (n === 0) throw new Error("unexpected end of input");
      done += n;
    }
    return buffer;
  }
};

const pkgUrl = pathToFileURL(join(pkg, "viewer_wasm.js")).href;
const { initSync, WasmCoreConverter } = await import(pkgUrl);
if (readdirSync(pkg).includes("snippets")) throw new Error("wasm-bindgen generated snippets");
const wasmModule = new WebAssembly.Module(readFileSync(join(pkg, "viewer_wasm_bg.wasm")));
const wasmExports = initSync({ module: wasmModule });

const sha256File = async (path) => {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
};

// A browser-Worker-shaped view of a `worker_threads` Worker; `stats.workerMemoryBytesMax` collects
// the `memoryBytes` the workers attach to their results (block-pool.mjs ignores the extra field).
function spawner(stats, failIndex) {
  return () => {
    const worker = new Worker(join(root, "tools/convert_parity/pool-worker.mjs"), { workerData: { pkgUrl, failIndex } });
    worker.on("message", (message) => {
      if (message?.memoryBytes) stats.workerMemoryBytesMax = Math.max(stats.workerMemoryBytesMax, message.memoryBytes);
    });
    return {
      postMessage: (message, transfer) => worker.postMessage(message, transfer),
      terminate: () => worker.terminate(),
      addEventListener: (type, listener) => {
        if (type === "message") worker.on("message", (data) => listener({ data }));
        else if (type === "error") worker.on("error", (error) => listener({ message: error?.message ?? String(error) }));
      },
    };
  };
}

// One conversion through the pool. Resolves the result and SHAs; rejects with the conversion's error
// after `cleanup` has removed every file this run created.
async function poolConvert({ input, workers, spoolBudget, workDir, failIndex, abortAfterFirst = false }) {
  rmSync(workDir, { recursive: true, force: true });
  mkdirSync(workDir, { recursive: true });
  const session = { fd: null, handles: [], files: [], converter: null, abort: new AbortController() };
  const open = (name) => {
    const path = join(workDir, name);
    session.files.push(path);
    const handle = openFsSyncHandle(path);
    session.handles.push(handle);
    return handle;
  };
  const cleanup = () => {
    session.abort.abort();
    try { session.converter?.free(); } catch { /* an untrusted instance may trap again */ }
    session.converter = null;
    for (const handle of session.handles) handle.close();
    session.handles.length = 0;
    if (session.fd !== null) closeSync(session.fd);
    session.fd = null;
    for (const path of session.files) rmSync(path, { force: true });
  };
  const stats = { workerMemoryBytesMax: 0 };
  const watchdog = setTimeout(() => {
    console.error(`FAIL pool run exceeded ${RUN_TIMEOUT_MS} ms`);
    process.exit(1);
  }, RUN_TIMEOUT_MS);
  try {
    const options = { maxError: 0.01, spoolBudgetBytes: spoolBudget };
    session.fd = openSync(input, "r");
    const estimate = WasmCoreConverter.estimate(fdBlob(session.fd), options);
    const geometry = open("out.oct");
    const attributes = open("out.octattrs");
    const zones = Array.from({ length: estimate.zones }, (_, i) => open(`zone${i}`));
    const stages = [];
    let coordinatorMemoryBytes = 0;
    let wasmMemorySampledBytes = 0;
    let appliedResults = 0;
    const started = performance.now();
    const onProgress = ({ stage }) => {
      if (stages.at(-1)?.stage !== stage) stages.push({ stage, startMs: performance.now() - started });
      wasmMemorySampledBytes = Math.max(wasmMemorySampledBytes, wasmExports.memory.buffer.byteLength);
      return true;
    };
    const converter = new WasmCoreConverter(fdBlob(session.fd), geometry, attributes, options, onProgress, createSpoolHost({ zones }));
    session.converter = converter;
    const sample = () => { coordinatorMemoryBytes = Math.max(coordinatorMemoryBytes, converter.memoryBytes()); };
    const plan = converter.plan.bind(converter);
    converter.plan = () => { const result = plan(); sample(); return result; };
    // Results applied from workers (inline steps do not go through `applyResult`). The abort fires in a
    // microtask, after block-pool's `pump` has returned, so it lands between results.
    const apply = converter.applyResult.bind(converter);
    converter.applyResult = (...args) => {
      const result = apply(...args);
      appliedResults += 1;
      sample();
      if (abortAfterFirst && appliedResults === 1) queueMicrotask(() => session.abort.abort());
      return result;
    };
    const { workersUsed } = await runBlockPool({
      converter,
      workers,
      spawn: spawner(stats, failIndex),
      wasmModule,
      maxBytes: windowBytes(spoolBudget, workers),
      jobTimeoutMs: JOB_TIMEOUT_MS,
      signal: session.abort.signal,
    });
    const summary = converter.finish();
    const elapsedMs = performance.now() - started;
    sample();
    wasmMemorySampledBytes = Math.max(wasmMemorySampledBytes, wasmExports.memory.buffer.byteLength);
    stages.forEach((s, i) => (s.ms = Math.round(((stages[i + 1]?.startMs ?? elapsedMs) - s.startMs) * 10) / 10));
    converter.free();
    session.converter = null;
    for (const handle of session.handles) handle.close();
    session.handles.length = 0;
    const [oct, octattrs] = [session.files[0], session.files[1]];
    return {
      summary,
      estimate,
      workersUsed,
      appliedResults,
      stages,
      elapsedMs,
      coordinatorMemoryBytes,
      wasmMemorySampledBytes,
      workerMemoryBytesMax: stats.workerMemoryBytesMax,
      octSha256: await sha256File(oct),
      octattrsSha256: await sha256File(octattrs),
      cleanup,
    };
  } catch (error) {
    cleanup();
    throw error;
  } finally {
    clearTimeout(watchdog);
  }
}

if (singleInput) {
  const workers = Number(cli["block-workers"]);
  if (!Number.isInteger(workers) || workers < 1) throw new Error("--block-workers N (a whole number of 1 or more) is required");
  const workDir = join(root, cli["work-dir"] ?? "target/convert_parity/pool-single");
  if (existsSync(workDir) && readdirSync(workDir).length > 0) throw new Error(`work dir ${workDir} is not empty`);
  const kb = (key) => Number(readFileSync("/proc/self/status", "utf8").match(new RegExp(`${key}:\\s+(\\d+) kB`))[1]) * 1024;
  const run = await poolConvert({ input: cli.input, workers, spoolBudget: Number(cli["spool-budget-bytes"] ?? 2 * 1024 ** 3), workDir });
  try {
    console.log(
      JSON.stringify({
        side: "wasm-pool",
        blockWorkers: run.workersUsed,
        elapsedMs: Math.round(run.elapsedMs * 10) / 10,
        stages: run.stages.map(({ stage, ms }) => ({ stage, ms })),
        blockStageMs: run.stages.find((s) => s.stage === "writing")?.ms ?? null,
        blocks: run.summary.blockCount,
        pointCount: run.summary.pointCount,
        appliedResults: run.appliedResults,
        coordinatorMemoryBytes: run.coordinatorMemoryBytes,
        wasmMemorySampledBytes: run.wasmMemorySampledBytes,
        workerMemoryBytesMax: run.workerMemoryBytesMax,
        peakRssBytes: kb("VmHWM"),
        zones: run.estimate.zones,
        spool: run.summary.spool,
        octSha256: run.octSha256,
        octattrsSha256: run.octattrsSha256,
      }),
    );
  } finally {
    run.cleanup();
    rmSync(workDir, { recursive: true, force: true });
  }
  process.exit(0);
}

const workDir = join(root, "target/convert_parity/pool");
const samples = ["fs_e430_n4008_18.las", "fs_e432_n4002_18.las"].map((name) => join(root, "data/samples", name));
let failed = false;
const report = (ok, line) => {
  failed ||= !ok;
  console.log(`${ok ? "ok  " : "FAIL"} ${line}`);
};
// Files left in the work dir other than the native reference outputs.
const leftovers = (dir = workDir) =>
  existsSync(dir)
    ? readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
        e.isDirectory() ? leftovers(join(dir, e.name)) : e.name.startsWith("native.oct") ? [] : [join(dir, e.name)],
      )
    : [];

for (const input of samples) {
  const name = input.split("/").at(-1);
  try {
    rmSync(workDir, { recursive: true, force: true });
    mkdirSync(workDir, { recursive: true });
    const nativeOut = join(workDir, "native.oct");
    const native = spawnSync(nativeBin, [input, nativeOut], { encoding: "utf8" });
    if (native.status !== 0) throw new Error(`native conversion failed: ${native.stderr}`);
    const expected = { oct: await sha256File(nativeOut), attrs: await sha256File(`${nativeOut}attrs`) };

    for (const workers of [1, 2, 4]) {
      const run = await poolConvert({ input, workers, spoolBudget: TINY_SPOOL_BUDGET_BYTES, workDir: join(workDir, `n${workers}`) });
      run.cleanup();
      const problems = [];
      if (run.octSha256 !== expected.oct) problems.push("oct differs");
      if (run.octattrsSha256 !== expected.attrs) problems.push("octattrs differs");
      if (run.summary.spool.livePayloadBytes !== 0) problems.push("spools left alive");
      if (run.appliedResults === 0) problems.push("no result from a worker was applied (ran inline)");
      if (run.workersUsed !== workers) problems.push(`${run.workersUsed} workers ran, expected ${workers}`);
      if (!(run.summary.spool.spilledBytes > 0)) problems.push("nothing spilled");
      report(problems.length === 0, `${name} N=${workers} blocks=${run.summary.blockCount} applied=${run.appliedResults} spilled=${run.summary.spool.spilledBytes} oct=${run.octSha256.slice(0, 12)} native=${expected.oct.slice(0, 12)}${problems.length ? ` (${problems.join(", ")})` : ""}`);
    }

    const faultDir = join(workDir, "fault");
    try {
      await poolConvert({ input, workers: 2, spoolBudget: TINY_SPOOL_BUDGET_BYTES, workDir: faultDir, failIndex: 2 });
      report(false, `${name} fault: the conversion succeeded`);
  } catch (error) {
    report(String(error?.message).includes("injected failure on job 2") && readdirSync(faultDir).length === 0, `${name} fault: rejected with "${error?.message}", work dir has ${readdirSync(faultDir).length} files`);
  }

  const abortDir = join(workDir, "abort");
  try {
    await poolConvert({ input, workers: 2, spoolBudget: TINY_SPOOL_BUDGET_BYTES, workDir: abortDir, abortAfterFirst: true });
    report(false, `${name} abort: the conversion succeeded`);
  } catch (error) {
    report(error?.name === "AbortError" && readdirSync(abortDir).length === 0, `${name} abort: ${error?.name}, work dir has ${readdirSync(abortDir).length} files`);
  }
  } catch (error) {
    report(false, `${name} unexpected error: ${error?.stack ?? error}`);
  }
}
const left = leftovers();
if (left.length > 0) report(false, `files left in the work dir: ${left.join(", ")}`);
rmSync(workDir, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
