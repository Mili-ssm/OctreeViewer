// Nested module worker of nested-worker.browser.mjs: instantiates the received module.
self.onmessage = async ({ data }) => {
    try {
        const { exports } = await WebAssembly.instantiate(data.module, {});
        self.postMessage({ ok: true, value: exports.f(), length: data.buffer.byteLength });
    } catch (error) {
        self.postMessage({ ok: false, error: String(error) });
    }
};
