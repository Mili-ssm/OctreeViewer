// Nested module worker of nested-worker.browser.mjs: instantiates the received module.
self.onmessage = async ({ data }) => {
    try {
        const { exports } = await WebAssembly.instantiate(data.module, {});
        self.postMessage({ nested: true, ok: true, value: exports.f(), length: data.buffer.byteLength });
    } catch (error) {
        self.postMessage({ nested: true, ok: false, error: String(error) });
    }
};
