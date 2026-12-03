// Node counterpart of examples/web-host/block-worker.js, on `worker_threads`: prepares one block per
// job with the same `WasmBlockWorker`. Started by run-pool.mjs, which passes `{ pkgUrl, failIndex }`
// as `workerData`. `failIndex` (a job index) makes that job answer with an error, to prove the
// pool's failure path. Each result also carries the worker's `memoryBytes()` for the harness.
import { parentPort, workerData } from "node:worker_threads";

const { initSync, WasmBlockWorker } = await import(workerData.pkgUrl);
let worker = null;

parentPort.on("message", (message) => {
  if (message?.type === "init") {
    initSync({ module: message.module });
    worker = new WasmBlockWorker(message.context);
    parentPort.postMessage({ type: "ready" });
  } else if (message?.type === "job") {
    const { epoch, index, bytes } = message;
    try {
      if (workerData.failIndex === index) throw new Error(`injected failure on job ${index}`);
      const result = worker.prepare(bytes);
      parentPort.postMessage({ type: "result", epoch, index, bytes: result, memoryBytes: worker.memoryBytes() }, [result.buffer]);
    } catch (error) {
      parentPort.postMessage({ type: "error", epoch, index, message: error instanceof Error ? error.message : String(error) });
    }
  }
});
