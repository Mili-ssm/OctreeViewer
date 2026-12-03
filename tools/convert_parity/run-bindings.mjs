// Runs the REAL `viewer_wasm` glue (`WasmCoreConverter`) under Node and compares its output with
// the native CLI path (SHA-256 of the `.oct` and `.octattrs`), converting with a tiny spool budget
// so the spill zones are exercised. The browser pieces are shimmed: `FileReaderSync` and the input
// Blob read an fd, outputs and zones are `fs`-backed sync-access-handle fakes. Build first:
//   cargo build --release -p viewer_wasm --target wasm32-unknown-unknown
//   wasm-bindgen --target web --out-dir target/convert_parity/pkg \
//     target/wasm32-unknown-unknown/release/viewer_wasm.wasm
//   cargo build --release -p convert_parity --bin native_convert
// Exits non-zero on any mismatch, unexpected failure, run that never spilled or a quota error
// that is not named `QuotaExceededError`.
//
// Single-input mode (the Node gate of the web converter, no native comparison, one JSON line):
//   node run-bindings.mjs --input FILE [--spool-budget-bytes B] [--work-dir DIR]
// V8 options only (V8 fixes the format, points per block and divisions). Defaults: B = 2 GiB, DIR = target/convert_parity/single. The zone count comes from
// `WasmCoreConverter.estimate`, like the web host. Prints the elapsed `convert()` time, the SHA-256
// of both outputs, `exports.memory.buffer.byteLength`, the spool counters and the process RSS.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { closeSync, createReadStream, fstatSync, mkdirSync, openSync, readFileSync, readSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { createSpoolHost } from "../../examples/web-host/spool-tiers.mjs";
import { openFsSyncHandle } from "../../examples/web-host/tests/support/fs-sync-handle.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const pkg = join(root, "target/convert_parity/pkg");
const nativeBin = join(root, "target/release/native_convert");
const cli = (() => {
  const values = {};
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || argv[i + 1] === undefined) throw new Error(`bad argument ${argv[i]}`);
    values[argv[i].slice(2)] = argv[i + 1];
  }
  return values;
})();
const singleInput = cli.input !== undefined;
const workDir = singleInput
  ? join(root, cli["work-dir"] ?? "target/convert_parity/single")
  : join(root, "target/convert_parity/bindings");
rmSync(workDir, { recursive: true, force: true });
mkdirSync(workDir, { recursive: true });

const SPOOL_BUDGET_BYTES = 64 * 1024;
const ZONES = 2;
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

// The glue only calls `size` and `slice` on the input and `readAsArrayBuffer` on the reader.
function fdBlob(fd, start = 0, end = fstatSync(fd).size) {
  return {
    size: end - start,
    fd,
    start,
    slice: (a, b) => fdBlob(fd, start + a, Math.min(start + b, end)),
  };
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

const { initSync, WasmCoreConverter, WasmBlockWorker, WasmAsyncFormatReader } = await import(pathToFileURL(join(pkg, "viewer_wasm.js")).href);
if (readdirSync(pkg).includes("snippets")) throw new Error("wasm-bindgen generated snippets");
const wasmExports = initSync({ module: readFileSync(join(pkg, "viewer_wasm_bg.wasm")) });

async function sha256Stream(path) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}

if (singleInput) {
  const budget = Number(cli["spool-budget-bytes"] ?? 2 * 1024 ** 3);
  const options = { maxError: 0.01, spoolBudgetBytes: budget };
  const fd = openSync(cli.input, "r");
  const paths = ["single.oct", "single.octattrs"].map((file) => join(workDir, file));
  const estimate = WasmCoreConverter.estimate(fdBlob(fd), options);
  const handles = paths.map((path) => openFsSyncHandle(path));
  const zones = Array.from({ length: estimate.zones }, (_, i) => openFsSyncHandle(join(workDir, `zone${i}`)));
  const converter = new WasmCoreConverter(fdBlob(fd), handles[0], handles[1], options, undefined, createSpoolHost({ zones }));
  const started = performance.now();
  const summary = converter.convert();
  const elapsedMs = performance.now() - started;
  const wasmMemoryBytes = wasmExports.memory.buffer.byteLength;
  converter.free();
  closeSync(fd);
  for (const handle of [...handles, ...zones]) handle.close();
  const status = readFileSync("/proc/self/status", "utf8");
  const kb = (key) => Number(status.match(new RegExp(`${key}:\\s+(\\d+) kB`))[1]) * 1024;
  console.log(
    JSON.stringify({
      side: "wasm",
      elapsedMs: Math.round(elapsedMs * 10) / 10,
      blocks: summary.blockCount,
      pointCount: summary.pointCount,
      wasmMemoryBytes,
      rssBytes: kb("VmRSS"),
      peakRssBytes: kb("VmHWM"),
      zones: estimate.zones,
      estimate,
      spool: summary.spool,
      octSha256: await sha256Stream(paths[0]),
      octattrsSha256: await sha256Stream(paths[1]),
    }),
  );
  process.exit(0);
}

const small = join(root, "data/samples/fs_e430_n4008_18.las");
const synthetic = join(root, "tools/laz_chunk_probe/fixtures/synthetic_variable_chunks.laz");

function nativeConvert(name, input) {
  const output = join(workDir, `${name}.native.oct`);
  const run = spawnSync(nativeBin, [input, output], { encoding: "utf8" });
  if (run.status !== 0) throw new Error(`native conversion failed: ${run.stderr}`);
  return { oct: sha256(readFileSync(output)), attrs: sha256(readFileSync(`${output}attrs`)) };
}

// Drives the stepped API the way the pool host does, with two block workers in this thread: the
// window is filled first, the issued jobs are prepared in REVERSE order (so results come back out
// of plan order) and each is delivered only when `cursor()` names it.
const STEPPED_EPOCH = 7;
function steppedRun(converter, workerCount = 2) {
  converter.plan();
  const context = converter.workerContext();
  const workers = Array.from({ length: workerCount }, () => new WasmBlockWorker(context));
  const issued = [];
  const prepared = new Map();
  for (;;) {
    const step = converter.nextJob(workerCount, 64 * 1024 * 1024);
    if (step.kind === "job") {
      if (step.epoch !== STEPPED_EPOCH) throw new Error(`job ${step.index} carries epoch ${step.epoch}`);
      issued.push(step);
    } else if (step.kind === "wait") {
      for (const job of issued.splice(0).reverse()) {
        prepared.set(job.index, workers[job.index % workerCount].prepare(job.bytes));
      }
      let delivered = 0;
      for (let at = converter.cursor(); at && prepared.has(at.index); at = converter.cursor()) {
        if (at.epoch !== STEPPED_EPOCH) throw new Error(`cursor carries epoch ${at.epoch}`);
        converter.applyResult(at.epoch, at.index, prepared.get(at.index));
        prepared.delete(at.index);
        delivered += 1;
      }
      if (delivered === 0) throw new Error("stepped run is stuck: waiting with nothing to deliver");
    } else {
      break;
    }
  }
  for (const worker of workers) worker.free();
  return converter.finish();
}

// Prepares and writes every block on the converter's own instance.
function inlineRun(converter) {
  converter.plan();
  while (converter.stepInline() === "job");
  return converter.finish();
}

// Runs one binding conversion with `drive(converter)` (default `convert()`); `outputQuota` and
// `zoneQuota` (bytes) make the fakes write short.
function bindingConvert(name, input, { outputQuota = Infinity, zoneQuota = Infinity, removed = {}, onProgress, drive = (converter) => converter.convert() } = {}) {
  const paths = [`${name}.oct`, `${name}.octattrs`].map((file) => join(workDir, file));
  const handles = [
    openFsSyncHandle(paths[0], { quotaBytes: outputQuota }),
    openFsSyncHandle(paths[1], { quotaBytes: outputQuota }),
  ];
  const zones = Array.from({ length: ZONES }, (_, i) =>
    openFsSyncHandle(join(workDir, `${name}.zone${i}`), { quotaBytes: zoneQuota }),
  );
  const fd = openSync(input, "r");
  let converter;
  try {
    converter = new WasmCoreConverter(
      fdBlob(fd),
      handles[0],
      handles[1],
      {
        maxError: 0.01,
        spoolBudgetBytes: SPOOL_BUDGET_BYTES,
        epoch: STEPPED_EPOCH,
        ...removed,
      },
      onProgress,
      createSpoolHost({ zones }),
    );
    const summary = drive(converter);
    return { summary, oct: sha256(readFileSync(paths[0])), attrs: sha256(readFileSync(paths[1])) };
  } finally {
    converter?.free();
    closeSync(fd);
    for (const handle of [...handles, ...zones]) handle.close();
  }
}

let failed = false;
const report = (ok, line) => {
  failed ||= !ok;
  console.log(`${ok ? "ok  " : "FAIL"} ${line}`);
};

const cases = [
  { name: "small-v8", input: small },
  { name: "synthetic-v8", input: synthetic },
];
for (const { name, input } of cases) {
  const native = nativeConvert(name, input);
  const { summary, oct, attrs } = bindingConvert(name, input);
  const problems = [];
  for (const [label, drive] of [["stepped", steppedRun], ["inline", inlineRun]]) {
    const pool = bindingConvert(`${name}-${label}`, input, { drive });
    if (pool.oct !== native.oct) problems.push(`${label} oct differs`);
    if (pool.attrs !== native.attrs) problems.push(`${label} octattrs differs`);
    if (pool.summary.blockCount !== summary.blockCount || pool.summary.pointCount !== summary.pointCount) {
      problems.push(`${label} summary differs`);
    }
    for (const [field, value] of Object.entries(summary.spool)) {
      // The pool reads the spools in reverse job order, so its page re-reads differ (inline matches).
      if (label === "stepped" && field === "pageReadBytes") continue;
      if (pool.summary.spool[field] !== value) {
        problems.push(`${label} spool.${field} ${pool.summary.spool[field]} != ${value}`);
      }
    }
  }
  if (oct !== native.oct) problems.push("oct differs");
  if (attrs !== native.attrs) problems.push("octattrs differs");
  if (!(summary.spool.spilledBytes > 0)) problems.push("never spilled");
  if (summary.spool.livePayloadBytes !== 0) problems.push("spools left alive");
  report(
    problems.length === 0,
    `${name} blocks=${summary.blockCount} bindings=${oct.slice(0, 12)} native=${native.oct.slice(0, 12)} ` +
      `attrs=${attrs.slice(0, 12)}/${native.attrs.slice(0, 12)} spilled=${summary.spool.spilledBytes}B` +
      (problems.length ? ` (${problems.join(", ")})` : ""),
  );
}

// The stepped API refuses what the host must never send: bad numbers, calls in the wrong state and
// malformed bytes are thrown JS errors (a panic would trap the instance), and the context and job
// bytes it returns are owned copies that survive wasm memory growth.
{
  const fd = openSync(small, "r");
  const handles = ["guard.oct", "guard.octattrs"].map((file) => openFsSyncHandle(join(workDir, file)));
  const zones = Array.from({ length: ZONES }, (_, i) => openFsSyncHandle(join(workDir, `guard.zone${i}`)));
  const make = (extra = {}) =>
    new WasmCoreConverter(fdBlob(fd), handles[0], handles[1], { maxError: 0.01, spoolBudgetBytes: SPOOL_BUDGET_BYTES, ...extra }, undefined, createSpoolHost({ zones }));
  const refuses = (call) => {
    try {
      call();
    } catch (error) {
      return error instanceof WebAssembly.RuntimeError ? "trapped" : String(error?.message ?? error);
    }
    return "";
  };
  const converter = make();
  const early = ["workerContext", "cursor", "stepInline", "finish"].map((method) => [method, refuses(() => converter[method]())]);
  early.push(["nextJob", refuses(() => converter.nextJob(1, 1024))], ["applyResult", refuses(() => converter.applyResult(0, 0, new Uint8Array(4)))], ["fail", refuses(() => converter.fail(0, 0))]);
  report(early.every(([, message]) => message && message !== "trapped"), `stepped calls before plan() are thrown (${early.map(([m]) => m).join(", ")})`);
  converter.plan();
  report(refuses(() => converter.plan()) !== "", "plan() twice is thrown");
  report(refuses(() => converter.convert()) !== "", "convert() after plan() is thrown");
  const bad = [[-1, 1024], [NaN, 1024], [1.5, 1024], [2 ** 40, 1024], [1, -1], [1, NaN], [1, 2.5], [1, Infinity]];
  const bads = bad.map(([a, b]) => refuses(() => converter.nextJob(a, b)));
  report(bads.every((message) => message && message !== "trapped"), "nextJob refuses negative, NaN, fractional and out-of-range windows");
  report(["x", -1, 2.5, NaN, 2 ** 32].every((epoch) => refuses(() => make({ epoch })) !== ""), "constructor refuses a bad epoch");
  const job = converter.nextJob(1, 64 * 1024 * 1024);
  const context = converter.workerContext();
  const cursor = converter.cursor();
  report(job.kind === "job" && cursor.index === job.index && cursor.epoch === 0, "first nextJob gives job 0 of epoch 0 and the cursor points at it");
  const malformed = [
    ["applyResult with garbage", () => converter.applyResult(cursor.epoch, cursor.index, new Uint8Array([1, 2, 3]))],
  ];
  report(malformed.every(([, call]) => { const m = refuses(call); return m && m !== "trapped"; }), "applyResult with malformed bytes is thrown");
  report(refuses(() => converter.nextJob(1, 1024)) !== "", "the conversion is dead after a rejected result");
  for (const [label, bytes] of [["empty", new Uint8Array(0)], ["garbage", new Uint8Array(64).fill(7)], ["truncated", context.slice(0, context.length - 3)]]) {
    const message = refuses(() => new WasmBlockWorker(bytes));
    report(message && message !== "trapped", `WasmBlockWorker refuses a ${label} context`);
  }
  const worker = new WasmBlockWorker(context);
  for (const [label, bytes] of [["empty", new Uint8Array(0)], ["garbage", new Uint8Array(64).fill(7)], ["truncated", job.bytes.slice(0, job.bytes.length - 3)]]) {
    const message = refuses(() => worker.prepare(bytes));
    report(message && message !== "trapped", `WasmBlockWorker.prepare refuses a ${label} job`);
  }
  report(Number.isInteger(worker.memoryBytes()) && worker.memoryBytes() === converter.memoryBytes() && worker.memoryBytes() === wasmExports.memory.buffer.byteLength, "memoryBytes is the wasm memory size on both classes");
  worker.free();
  converter.free();
  closeSync(fd);
  for (const handle of [...handles, ...zones]) handle.close();
}

// One converter runs `convert()` or the stepped path, once, and the stepped state says what
// happened: a failed plan() leaves no conversion, and a worker failure kills the conversion.
{
  const refusal = (call) => {
    try {
      call();
    } catch (error) {
      return error instanceof WebAssembly.RuntimeError ? "trapped" : String(error?.message ?? error);
    }
    return "";
  };
  const thrown = (message) => message !== "" && message !== "trapped";
  const drive = (name, options, body) => bindingConvert(name, small, { ...options, drive: (converter) => (body(converter), {}) });
  drive("state-convert-first", {}, (converter) => {
    converter.convert();
    report(thrown(refusal(() => converter.plan())), "plan() after convert() is thrown");
    report(thrown(refusal(() => converter.convert())), "convert() twice is thrown");
    report(thrown(refusal(() => converter.nextJob(1, 1024))), "stepped calls after convert() are thrown");
  });
  drive("state-failed-plan", { zoneQuota: 256 * 1024 }, (converter) => {
    const first = refusal(() => converter.plan());
    report(thrown(first), `plan() on a full zone throws (${first.slice(0, 50)})`);
    report(thrown(refusal(() => converter.plan())), "plan() after a failed plan() is thrown");
    const later = refusal(() => converter.nextJob(1, 1024));
    report(later.includes("plan() failed"), `a call after a failed plan() says the plan failed (${later})`);
    report(thrown(refusal(() => converter.convert())), "convert() after a failed plan() is thrown");
  });
  drive("state-fail", {}, (converter) => {
    converter.plan();
    const job = converter.nextJob(2, 64 * 1024 * 1024);
    report(job.kind === "job" && job.epoch === STEPPED_EPOCH, `the job carries the configured epoch ${STEPPED_EPOCH}`);
    converter.fail(job.epoch, job.index);
    const dead = [
      ["nextJob", () => converter.nextJob(2, 64 * 1024 * 1024)],
      ["applyResult", () => converter.applyResult(job.epoch, job.index, new Uint8Array(4))],
      ["stepInline", () => converter.stepInline()],
      ["finish", () => converter.finish()],
    ];
    report(dead.every(([, call]) => thrown(refusal(call))), "after fail() nextJob, applyResult, stepInline and finish are thrown");
  });
  const rejected = [
    ["another epoch", (job) => [job.epoch + 1, job.index]],
    ["a job not in flight", (job) => [job.epoch, job.index + 1]],
  ];
  for (const [label, ids] of rejected) {
    drive(`state-fail-${label.replaceAll(" ", "-")}`, {}, (converter) => {
      converter.plan();
      const job = converter.nextJob(2, 64 * 1024 * 1024);
      const message = refusal(() => converter.fail(...ids(job)));
      report(thrown(message) && message.includes("failure of"), `fail() for ${label} is thrown (${message.slice(0, 80)})`);
      report(thrown(refusal(() => converter.nextJob(2, 64 * 1024 * 1024))), `the conversion is dead after fail() for ${label}`);
    });
  }
}

// An `onProgress` that throws stops the conversion and its exception surfaces from the call that
// was running, never as a plain cancellation; `false` is still the cancellation.
{
  const throwing = (event) => {
    if (event.stage === "writing") throw new Error("boom from onProgress");
  };
  const message = (drive) => {
    try {
      bindingConvert("throwing-progress", small, { onProgress: throwing, drive });
    } catch (error) {
      return String(error?.message ?? error);
    }
    return "";
  };
  const surfaces = (text) => text.includes("boom from onProgress") && !/cancel/i.test(text);
  const viaConvert = message((converter) => converter.convert());
  report(surfaces(viaConvert), `convert() throws what onProgress threw (${viaConvert.slice(0, 60)})`);
  const viaStepped = message((converter) => steppedRun(converter));
  report(surfaces(viaStepped), `the stepped path (applyResult) throws what onProgress threw (${viaStepped.slice(0, 60)})`);
  const viaInline = message(inlineRun);
  report(surfaces(viaInline), `the stepped path (stepInline) throws what onProgress threw (${viaInline.slice(0, 60)})`);
  let cancelled = "";
  try {
    bindingConvert("cancelling-progress", small, { onProgress: () => false });
  } catch (error) {
    cancelled = String(error?.message ?? error);
  }
  report(/cancel/i.test(cancelled), `onProgress returning false still cancels (${cancelled.slice(0, 60)})`);
}

// V8 fixes the format, row order, points per block and divisions, and `attrCodec` was removed
// (ADR 0060): the bindings refuse each of them with a message that names it, before any work.
for (const [name, value] of [["formatVersion", "v8"], ["formatVersion", "v5"], ["rowOrder", "hybrid"], ["pointsPerBlock", 64000], ["spatialDivisions", 2], ["attrCodec", "lz4"], ["rowOrder", null]]) {
  let message = "";
  try {
    bindingConvert(`refused-${name}`, small, { removed: { [name]: value } });
  } catch (error) {
    message = String(error?.message ?? error);
  }
  const expected = name === "attrCodec" ? "attrCodec was removed (ADR 0060)" : `option ${name} was removed: V8 is the only format and fixes it`;
  report(message.includes(expected), `${name}=${value} is refused by the bindings (${message.slice(0, 70)})`);
}

// The browser keeps its cap of 8 `spatialWorkers` while the native CLI goes up to the cores: 4 is
// accepted and gives the native bytes, 9 is refused with the cap in the message.
{
  const native = nativeConvert("workers-native", small);
  const { oct, attrs } = bindingConvert("workers-4", small, { removed: { spatialWorkers: 4 } });
  report(oct === native.oct && attrs === native.attrs, `spatialWorkers=4 is accepted and matches native (${oct.slice(0, 12)})`);
  let message = "";
  try {
    bindingConvert("workers-9", small, { removed: { spatialWorkers: 9 } });
  } catch (error) {
    message = String(error?.message ?? error);
  }
  report(
    message.includes("spatial worker count must be between 1 and 8, got 9"),
    `spatialWorkers=9 is refused by the bindings (${message.slice(0, 70)})`,
  );
}

// Opening a file of a retired family names it and says to reconvert (A4 of the V8 freeze). The
// fixtures are the real header and footer of each retired writer; the async reader decides from
// the footer it already read, so a V8 open costs no extra request.
const retiredDir = join(root, "crates/viewer_format/tests/fixtures/retired");
for (const name of ["v5", "v6.1-pre", "v6.2-pre", "v6.3-pre", "v6.4-pre", "v7.1-pre", "v7.2-pre", "v7.3-pre", "v7.4-pre", "v7.5-pre", "v7", "v8.1-pre", "v8.2-pre"]) {
  const head = readFileSync(join(retiredDir, `${name}.head`));
  const foot = readFileSync(join(retiredDir, `${name}.foot`));
  const bytes = Buffer.concat([head, Buffer.alloc(200), foot]);
  let message = "";
  try {
    await WasmAsyncFormatReader.open(new Blob([bytes]), undefined, undefined);
  } catch (error) {
    message = String(error?.message ?? error);
  }
  report(
    message.includes(`this file is format ${name}, retired with V8`) && message.includes("reconvert"),
    `${name} is refused by the async reader as retired (${message.slice(0, 80)})`,
  );
}

// A full spill zone or a full output surfaces as a `QuotaExceededError`.
const quotaCases = [
  { name: "zone-quota", options: { zoneQuota: 256 * 1024 } },
  { name: "output-quota", options: { outputQuota: 64 * 1024 } },
];
for (const { name, options } of quotaCases) {
  try {
    bindingConvert(name, small, options);
    report(false, `${name}: the conversion succeeded`);
  } catch (error) {
    report(error?.name === "QuotaExceededError", `${name}: ${error?.name ?? typeof error}: ${error?.message ?? error}`);
  }
}
process.exit(failed ? 1 : 0);
