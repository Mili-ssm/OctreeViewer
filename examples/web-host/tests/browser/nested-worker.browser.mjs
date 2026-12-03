// Probe: can a worker spawn workers, and do a compiled WebAssembly.Module and a transferred
// ArrayBuffer reach the nested worker? Answers the four questions of the block-pool plan
// (docs/plans/conversion-paralela-4b-pool-de-bloques.md, Task 1) for module workers and for
// classic workers created from a Blob URL (the packaged file:// build).
// Run with nested-worker.html through nested-worker.run.py, or open the page and read
// window.nestedWorkerResults. No build of the project's wasm package is needed.
// Despite the extension this is a classic script (no import/export): file:// pages cannot load
// module scripts, and the classic-Blob flavour must be probed from file://.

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
        self.postMessage({ nested: true, ok: true, value: exports.f(), length: data.buffer.byteLength });
    } catch (error) { self.postMessage({ nested: true, ok: false, error: String(error) }); }
};`;
const CLASSIC_OUTER = `
const inner = new Worker(URL.createObjectURL(new Blob([${JSON.stringify(CLASSIC_INNER)}], { type: "text/javascript" })));
let outerDetached = false;
inner.onmessage = ({ data }) => self.postMessage({ ...data, outerDetached });
inner.onerror = event => self.postMessage({ ok: false, error: "inner error: " + event.message });
self.onmessage = ({ data }) => { inner.postMessage(data, [data.buffer]); outerDetached = data.buffer.byteLength === 0; };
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
        // Three independent answers; only a reply sent by the nested worker proves it was created.
        const errors = [];
        result.nestedWorker = reply.nested === true;
        if (!result.nestedWorker) errors.push(reply.error ?? "no reply from the nested worker");
        result.moduleTransfer = reply.ok === true && reply.value === 42;
        if (!result.moduleTransfer && result.nestedWorker) errors.push(reply.error ?? `module returned ${reply.value}`);
        const detachedHere = buffer.byteLength === 0;
        result.bufferTransfer = reply.length === BUFFER_LENGTH && detachedHere && reply.outerDetached === true;
        if (!result.bufferTransfer && result.nestedWorker) {
            errors.push(`buffer: nested length ${reply.length}, detached at page ${detachedHere}, detached at outer worker ${reply.outerDetached}`);
        }
        result.error = errors.length ? errors.join("; ") : null;
    } catch (error) {
        result.error = String(error);
    } finally {
        worker?.terminate();
    }
    return result;
}

// flavours: which of "module" and "classicBlob" to run (the file:// page cannot use module workers).
async function probe(flavours) {
    const makers = {
        module: () => new Worker(new URL("./nested-worker-outer.mjs", document.baseURI), { type: "module" }),
        classicBlob: () => new Worker(URL.createObjectURL(new Blob([CLASSIC_OUTER], { type: "text/javascript" }))),
    };
    const result = { userAgent: navigator.userAgent, protocol: location.protocol };
    for (const name of flavours) result[name] = await flavour(makers[name]);
    return result;
}
