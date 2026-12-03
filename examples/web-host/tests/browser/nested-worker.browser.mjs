// Probe: can a worker spawn workers, and do a compiled WebAssembly.Module and a transferred
// ArrayBuffer reach the nested worker? Answers the four questions of the block-pool plan
// (docs/plans/conversion-paralela-4b-pool-de-bloques.md, Task 1) for module workers and for
// classic workers created from a Blob URL (the packaged file:// build).
// Run with nested-worker.html through nested-worker.run.py, or open the page and read
// window.nestedWorkerResults. No build of the project's wasm package is needed.

// (module func () -> i32 { 42 }), exported as "f".
const WASM_BYTES = new Uint8Array([
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f,
    0x03, 0x02, 0x01, 0x00,
    0x07, 0x05, 0x01, 0x01, 0x66, 0x00, 0x00,
    0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x2a, 0x0b,
]);
const BUFFER_LENGTH = 1 << 20;
const TIMEOUT_MS = 10000;

// Classic worker sources (no imports possible): outer spawns inner from a Blob URL.
const CLASSIC_INNER = `
self.onmessage = async ({ data }) => {
    try {
        const { exports } = await WebAssembly.instantiate(data.module, {});
        self.postMessage({ ok: true, value: exports.f(), length: data.buffer.byteLength });
    } catch (error) { self.postMessage({ ok: false, error: String(error) }); }
};`;
const CLASSIC_OUTER = `
const inner = new Worker(URL.createObjectURL(new Blob([${JSON.stringify(CLASSIC_INNER)}], { type: "text/javascript" })));
inner.onmessage = ({ data }) => self.postMessage(data);
inner.onerror = event => self.postMessage({ ok: false, error: "inner error: " + event.message });
self.onmessage = ({ data }) => inner.postMessage(data, [data.buffer]);
self.postMessage({ spawned: true });`;

function roundTrip(worker, message, transfer) {
    return new Promise(resolve => {
        const timer = setTimeout(() => resolve({ ok: false, error: "timeout" }), TIMEOUT_MS);
        const done = result => { clearTimeout(timer); resolve(result); };
        worker.onmessage = ({ data }) => { if (!data.spawned) done(data); };
        worker.onerror = event => done({ ok: false, error: "outer error: " + event.message });
        worker.postMessage(message, transfer);
    });
}

async function flavour(makeOuter) {
    const result = { nestedWorker: false, moduleTransfer: false, bufferTransfer: false, error: null };
    let worker;
    try {
        worker = makeOuter();
        const module = await WebAssembly.compile(WASM_BYTES);
        const buffer = new ArrayBuffer(BUFFER_LENGTH);
        const reply = await roundTrip(worker, { module, buffer }, [buffer]);
        // The inner worker answered, so it was created; module and buffer arrived through two hops.
        result.nestedWorker = reply.ok === true || reply.length !== undefined;
        result.moduleTransfer = reply.ok === true && reply.value === 42;
        result.bufferTransfer = reply.length === BUFFER_LENGTH && buffer.byteLength === 0;
        if (!reply.ok) result.error = reply.error;
    } catch (error) {
        result.error = String(error);
    } finally {
        worker?.terminate();
    }
    return result;
}

export async function probe() {
    const moduleFlavour = await flavour(() => new Worker(
        new URL("./nested-worker-outer.mjs", import.meta.url), { type: "module" }));
    const blobFlavour = await flavour(() => new Worker(
        URL.createObjectURL(new Blob([CLASSIC_OUTER], { type: "text/javascript" }))));
    return {
        userAgent: navigator.userAgent,
        module: moduleFlavour,
        classicBlob: blobFlavour,
    };
}
