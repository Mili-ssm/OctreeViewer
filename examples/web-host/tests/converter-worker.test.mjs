import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";
import { test } from "node:test";

const blockPool = (await readFile(new URL("../block-pool.mjs", import.meta.url), "utf8")).replace(/^export /gm, "");
const source = blockPool + "\n" + (await readFile(new URL("../converter-worker.js", import.meta.url), "utf8"))
    .replace(/^import .*\n/gm, "");

async function send(data) {
    const messages = [], converted = [];
    let receive;
    class Converter {
        static estimate() { throw new Error("stop after dispatch"); }
    }
    vm.runInNewContext(source, {
        self: {
            addEventListener(_name, callback) { receive = callback; },
            postMessage(message) { messages.push(message); },
            location: { href: "http://host/examples/web-host/converter-worker.js" },
        },
        navigator: {},
        fetch: async () => ({ ok: true, clone() { return this; } }),
        WebAssembly: { compileStreaming: async () => ({}) },
        init: async () => { converted.push(data.engine ?? "default"); },
        WasmCoreConverter: Converter, performance, DOMException, URL, AbortController,
    });
    receive({ data });
    for (let i = 0; i < 10; i++) await new Promise(setImmediate);
    return { messages, converted };
}

test("a convert message without engine runs the core converter", async () => {
    const { messages, converted } = await send({ type: "convert", file: { name: "source.las" } });
    assert.deepEqual(converted, ["default"]);
    assert.match(messages[0].message, /stop after dispatch/);
});

test("engine core is accepted", async () => {
    const { converted } = await send({ type: "convert", engine: "core", file: { name: "source.las" } });
    assert.deepEqual(converted, ["core"]);
});

test("engine legacy fails with a clear message before touching the converter", async () => {
    const { messages, converted } = await send({ type: "convert", engine: "legacy", file: { name: "source.las" } });
    assert.deepEqual(converted, []);
    assert.equal(messages.length, 1);
    assert.equal(messages[0].type, "error");
    assert.equal(messages[0].message, 'the legacy converter was removed; omit `engine` or use "core"');
});

function loadWorker({ response = { ok: true, status: 200, clone() { return this; } } } = {}) {
    const messages = [], counts = { fetch: 0, compile: 0, init: 0 };
    let receive;
    class Converter {
        static estimate() { throw new Error("stop after dispatch"); }
    }
    vm.runInNewContext(source, {
        self: {
            addEventListener(_name, callback) { receive = callback; },
            postMessage(message) { messages.push(message); },
            location: { href: "http://host/examples/web-host/converter-worker.js" },
        },
        navigator: {},
        fetch: async () => { counts.fetch++; return response; },
        WebAssembly: { compileStreaming: async () => { counts.compile++; return {}; } },
        init: async () => { counts.init++; },
        WasmCoreConverter: Converter, performance, DOMException, URL, AbortController,
    });
    const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(setImmediate); };
    return { messages, counts, receive: (data) => receive({ data }), settle };
}

test("the wasm is fetched, compiled and initialised once per worker, even for quick conversions", async () => {
    const worker = loadWorker();
    const convert = { type: "convert", file: { name: "source.las" } };
    worker.receive(convert);
    worker.receive(convert); // while the first load is still in flight
    await worker.settle();
    worker.receive(convert); // after it finished
    await worker.settle();
    assert.deepEqual(worker.counts, { fetch: 1, compile: 1, init: 1 });
    assert.equal(worker.messages.length, 3);
});

test("a non-OK wasm response fails with its status and URL, and the next conversion retries", async () => {
    const worker = loadWorker({ response: { ok: false, status: 404, clone() { return this; } } });
    worker.receive({ type: "convert", file: { name: "source.las" } });
    await worker.settle();
    assert.equal(worker.counts.compile, 0);
    assert.match(worker.messages[0].message, /HTTP 404 for http:\/\/host\/pkg\/viewer_wasm_bg\.wasm/);
    worker.receive({ type: "convert", file: { name: "source.las" } });
    await worker.settle();
    assert.equal(worker.counts.fetch, 2);
});
