// Outer module worker of nested-worker.browser.mjs: spawns a nested module worker and forwards
// the message (a WebAssembly.Module and an ArrayBuffer, the latter transferred).
const inner = new Worker(new URL("./nested-worker-inner.mjs", import.meta.url), { type: "module" });
let outerDetached = false;
inner.onmessage = ({ data }) => self.postMessage({ ...data, outerDetached });
inner.onerror = event => self.postMessage({ ok: false, error: "inner error: " + event.message });
self.onmessage = ({ data }) => { inner.postMessage(data, [data.buffer]); outerDetached = data.buffer.byteLength === 0; };
self.postMessage({ spawned: true });
