import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";
import { test } from "node:test";

const source = (await readFile(new URL("../block-worker.js", import.meta.url), "utf8")).replace(/^import .*\n/gm, "");

function loadWorker() {
    const messages = [];
    let receive;
    class WasmBlockWorker {
        prepare(bytes) { return new Uint8Array(bytes.length); }
    }
    vm.runInNewContext(source, {
        self: { addEventListener(_name, callback) { receive = callback; }, postMessage(message) { messages.push(message); } },
        init: async () => {},
        WasmBlockWorker, queueMicrotask, String,
    });
    const settle = async () => { for (let i = 0; i < 5; i++) await new Promise(setImmediate); };
    return { messages, settle, receive: (data) => receive({ data }) };
}

test("a job before init is answered with an error, not dropped", async () => {
    const worker = loadWorker();
    worker.receive({ type: "job", epoch: 3, index: 7, bytes: new Uint8Array(2) });
    assert.deepEqual(JSON.parse(JSON.stringify(worker.messages)), [{ type: "error", epoch: 3, index: 7, message: "job before init" }]);
});

test("a second init is answered with an error, even while the first is starting", async () => {
    const worker = loadWorker();
    worker.receive({ type: "init", module: {}, context: {} });
    worker.receive({ type: "init", module: {}, context: {} });
    await worker.settle();
    assert.deepEqual(worker.messages.map((m) => m.message ?? m.type), ["init twice", "ready"]);
});
