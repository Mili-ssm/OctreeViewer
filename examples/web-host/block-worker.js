import init, { WasmBlockWorker } from "../../pkg/viewer_wasm.js";

// Nested worker of the converter worker (block-pool.mjs drives it): prepares one block per job.
let worker = null;
let started = false;

function fail(message, { epoch, index } = {}) {
    self.postMessage({ type: "error", epoch, index, message });
}

async function start({ module, context }) {
    if (started) return fail("init twice");
    started = true;
    await init({ module_or_path: module });
    worker = new WasmBlockWorker(context);
    self.postMessage({ type: "ready" });
}

function prepare({ epoch, index, bytes }) {
    try {
        const result = worker.prepare(bytes);
        self.postMessage({ type: "result", epoch, index, bytes: result }, [result.buffer]);
    } catch (error) {
        self.postMessage({ type: "error", epoch, index, message: error instanceof Error ? error.message : String(error) });
    }
}

// A failed start is rethrown outside the promise so it surfaces as the worker's `error` event:
// the pool treats a never-ready worker as dropped.
self.addEventListener("message", ({ data }) => {
    if (data?.type === "init") start(data).catch((error) => queueMicrotask(() => { throw error; }));
    else if (data?.type === "job") worker ? prepare(data) : fail("job before init", data);
});
