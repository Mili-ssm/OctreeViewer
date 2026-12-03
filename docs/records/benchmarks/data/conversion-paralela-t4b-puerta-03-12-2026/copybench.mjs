// Copy-cost microbenchmark for the planned pool. Usage: node copybench.mjs sizes.json [window]
// sizes.json: [[storedBytesIn, preparedBytesOut], ...] one pair per block, in plan order.
// Two phases per run:
//  (1) pure memcpy costs on the main thread (no threads), per role:
//        c1 = wasm memory A -> new ArrayBuffer (S), c2 = ArrayBuffer -> wasm memory B (S),
//        c3 = wasm memory B -> new ArrayBuffer (O), c4 = ArrayBuffer -> wasm memory A (O)
//  (2) pipelined postMessage(transfer) between two worker_threads with `window` blocks in flight:
//        main does c1 + post, worker does c2 + c3 + post back, main does c4. Reports wall total
//        and main-thread busy time (sum of its synchronous sections).
import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";
import { readFileSync } from "node:fs";

const PAGE = 65536;
const mk = (bytes) => new WebAssembly.Memory({ initial: Math.ceil(bytes / PAGE) + 1 });
const touch = (mem) => new Uint8Array(mem.buffer).fill(7); // pre-fault pages: a warm wasm memory

if (!isMainThread) {
  const { max, sab } = workerData;
  const mem = mk(max);
  touch(mem);
  const view = new Uint8Array(mem.buffer);
  parentPort.on("message", ({ id, buf, outBytes }) => {
    const t0 = performance.now();
    view.set(new Uint8Array(buf)); // c2
    const t1 = performance.now();
    const out = new ArrayBuffer(outBytes);
    new Uint8Array(out).set(view.subarray(0, outBytes)); // c3
    const t2 = performance.now();
    parentPort.postMessage({ id, buf: out, c2: t1 - t0, c3: t2 - t1 }, [out]);
  });
  parentPort.postMessage("ready");
} else {
  const sizes = JSON.parse(readFileSync(process.argv[2], "utf8"));
  const window = Number(process.argv[3] ?? 8);
  const max = Math.max(...sizes.flat());
  const A = mk(max), B = mk(max);
  touch(A); touch(B);
  const va = new Uint8Array(A.buffer), vb = new Uint8Array(B.buffer);
  const sum = (a) => a.reduce((x, y) => x + y, 0);

  // phase 1: sequential memcpy, no threads
  const c = [0, 0, 0, 0];
  for (const [S, O] of sizes) {
    let t = performance.now();
    const ab = new ArrayBuffer(S); new Uint8Array(ab).set(va.subarray(0, S)); c[0] += performance.now() - t;
    t = performance.now(); vb.set(new Uint8Array(ab)); c[1] += performance.now() - t;
    t = performance.now();
    const ob = new ArrayBuffer(O); new Uint8Array(ob).set(vb.subarray(0, O)); c[2] += performance.now() - t;
    t = performance.now(); va.set(new Uint8Array(ob)); c[3] += performance.now() - t;
  }
  const n = sizes.length;
  const res = { blocks: n, storedTotalMB: sum(sizes.map((s) => s[0])) / 1e6, preparedTotalMB: sum(sizes.map((s) => s[1])) / 1e6,
    memcpy_ms_total: { c1_A_to_AB: c[0], c2_AB_to_B: c[1], c3_B_to_AB: c[2], c4_AB_to_A: c[3] } };

  // phase 2: pipelined transfer
  const worker = new Worker(new URL(import.meta.url), { workerData: { max } });
  await new Promise((r) => worker.once("message", r));
  let sendMs = 0, recvMs = 0, w2 = 0, w3 = 0, sent = 0, done = 0;
  const wall0 = performance.now();
  await new Promise((resolve) => {
    const send = () => {
      const [S, O] = sizes[sent];
      const t = performance.now();
      const ab = new ArrayBuffer(S); new Uint8Array(ab).set(va.subarray(0, S)); // c1
      const t1 = performance.now();
      worker.postMessage({ id: sent, buf: ab, outBytes: O }, [ab]);
      sendMs += performance.now() - t; // c1 + post
      sent++;
    };
    worker.on("message", ({ id, buf, c2, c3 }) => {
      const t = performance.now();
      va.set(new Uint8Array(buf)); // c4
      recvMs += performance.now() - t;
      w2 += c2; w3 += c3; done++;
      if (sent < n) send();
      if (done === n) resolve();
    });
    for (let i = 0; i < Math.min(window, n); i++) send();
  });
  const wall = performance.now() - wall0;
  await worker.terminate();
  res.window = window;
  res.pipelined = { wall_ms: wall, main_busy_ms: sendMs + recvMs, main_send_ms_incl_c1: sendMs, main_recv_c4_ms: recvMs, worker_c2_ms: w2, worker_c3_ms: w3,
    per_block_ms: { wall: wall / n, main_busy: (sendMs + recvMs) / n, worker_busy: (w2 + w3) / n } };
  console.log(JSON.stringify(res));
}
