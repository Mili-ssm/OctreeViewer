import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";
import { test } from "node:test";

// The worker is evaluated the way package-local.py ships it: spool-tiers inlined, imports removed.
const spoolTiers = (await readFile(new URL("../spool-tiers.mjs", import.meta.url), "utf8"))
    .replace(/^export /gm, "");
const blockPool = (await readFile(new URL("../block-pool.mjs", import.meta.url), "utf8")).replace(/^export /gm, "");
const source = spoolTiers + "\n" + blockPool + "\n" + (await readFile(new URL("../converter-worker.js", import.meta.url), "utf8"))
    .replace(/^import .*\n/gm, "");

async function run({
    fail = null, zones = 2, quota = null, opfs = true, userAgent = "Chrome", persist = undefined,
    estimate = {}, options = { maxError: 0.5, blockWorkers: 1 }, nestedWorkers = true, cores = 8, jobs = 3, failJob = null, finishFail = null,
} = {}) {
    const messages = [], handles = [], removed = [], events = [], seen = {};
    const spawned = [];
    // A block worker that answers the pool protocol; job `failJob` (if any) reports an error.
    class FakeBlockWorker {
        constructor() { this.listeners = {}; this.terminated = false; spawned.push(this); }
        addEventListener(name, callback) { (this.listeners[name] ??= []).push(callback); }
        terminate() { this.terminated = true; }
        emit(data) { queueMicrotask(() => { if (!this.terminated) for (const cb of this.listeners.message ?? []) cb({ data }); }); }
        postMessage(message) {
            if (message.type === "init") this.emit({ type: "ready" });
            else if (message.index === failJob) this.emit({ type: "error", epoch: message.epoch, index: message.index, message: "block 1 exploded" });
            else this.emit({ type: "result", epoch: message.epoch, index: message.index, bytes: new Uint8Array([message.index]) });
        }
    }
    let receive;
    const directory = {
        async getFileHandle(name) {
            events.push(`create:${name}`);
            const handle = {
                name, closed: false, flush() {}, truncate() {},
                close() { this.closed = true; events.push(`close:${name}`); },
            };
            handles.push(handle);
            return { async createSyncAccessHandle() { return handle; }, async getFile() { return { name }; } };
        },
        async removeEntry(name) {
            removed.push(name);
            events.push(`remove:${name}`);
        },
    };
    class CoreConverter {
        static estimate(file, options) {
            seen.estimateOptions = options;
            events.push("estimate");
            return { zones, spilledPeakBytes: 3e9, outputBytes: 1e9, ramOnlyBytes: 1e9, ...estimate };
        }
        constructor(file, primary, attrs, options, onProgress, spoolHost) {
            assert.notEqual(primary, attrs);
            seen.constructed = true;
            seen.handles = { primary, attrs };
            Object.assign(seen, { options, spoolHost, zoneCount: spoolHost.zoneCount });
            this.onProgress = onProgress;
        }
        // The stepped path: `jobs` blocks, applied in plan order.
        plan() { events.push("plan"); this.issued = 0; this.applied = 0; }
        workerContext() { return new Uint8Array([7]); }
        nextJob() {
            if (this.issued < jobs) return { kind: "job", epoch: 0, index: this.issued, bytes: new Uint8Array([this.issued++]) };
            return { kind: this.applied === jobs ? "done" : "wait" };
        }
        cursor() { return this.applied < this.issued ? { epoch: 0, index: this.applied } : undefined; }
        applyResult(_epoch, index) { assert.equal(index, this.applied); this.applied += 1; }
        fail(_epoch, index) { events.push(`fail:${index}`); }
        finish() { events.push("finish"); if (finishFail) throw finishFail; return { pointCount: "2", blockCount: jobs, spool: { spilledBytes: 7 } }; }
        convert() {
            events.push("convert");
            this.onProgress({ stage: "writing", processedPoints: 1, totalPoints: 2 });
            if (fail) throw fail;
            if (!opfs) {
                this.write = (handle, text) => handle.write(new TextEncoder().encode(text), { at: 0 });
                this.write(seen.handles.primary, "geometry-bytes");
                this.write(seen.handles.attrs, "attrs");
                // Validation reads the output back through the same handles.
                const view = new Uint8Array(64);
                seen.readBack = seen.handles.primary.read(view, { at: 0 });
            }
            return { pointCount: "2", blockCount: 3, spool: { spilledBytes: 7 } };
        }
        free() {}
    }
    const post = (message) => {
        messages.push(message);
        events.push(`post:${message.type}`);
    };
    const scope = {
        self: {
            addEventListener(_name, callback) { receive = callback; }, postMessage: post,
            location: { href: "http://host/examples/web-host/converter-worker.js" },
        },
        navigator: {
            userAgent,
            hardwareConcurrency: cores,
            storage: {
                async getDirectory() {
                    if (!opfs) throw new DOMException("denied", "SecurityError");
                    return { async getDirectoryHandle() { return directory; } };
                },
                async estimate() { return quota; },
                ...(persist === undefined ? {} : { async persist() { events.push("persist"); return persist; } }),
            },
        },
        TextEncoder, Uint8Array, Blob, URL, AbortController, queueMicrotask, clearTimeout,
        crypto: { randomUUID: () => "core-pair" }, performance, setTimeout, Date, DOMException,
        fetch: async () => ({ ok: true, clone() { return this; } }),
        WebAssembly: { compileStreaming: async () => ({ compiled: true }) },
        init: async () => {}, WasmCoreConverter: CoreConverter,
        ...(nestedWorkers ? { Worker: FakeBlockWorker } : {}),
    };
    vm.runInNewContext(source, scope);
    receive({ data: { type: "convert", engine: "core", options, file: { name: "source.las" } } });
    for (let i = 0; i < 20; i++) await new Promise(setImmediate);
    return { messages, handles, removed, events, seen, spawned, scope };
}

const output = ["conversion-core-pair.oct.partial", "conversion-core-pair.octattrs.partial"];
const zoneNames = (count) => Array.from({ length: count }, (_, i) => `conversion-core-pair.zone-${i}.partial`);

test("core engine sizes its zones from the estimate and announces every file before creating any", async () => {
    const { messages, events, seen } = await run({ zones: 3 });
    const names = [...output, ...zoneNames(3)];
    assert.deepEqual([...messages.find((message) => message.type === "partial-files").names], names);
    assert.equal(seen.zoneCount, 3);
    assert.equal(seen.options.maxError, 0.5);
    assert.equal(seen.estimateOptions.maxError, 0.5);
    const announced = events.indexOf("post:partial-files");
    assert.ok(announced >= 0);
    assert.deepEqual(events.filter((event) => event.startsWith("create:")), names.map((name) => `create:${name}`));
    assert.ok(events.findIndex((event) => event.startsWith("create:")) > announced);
    assert.ok(announced < events.indexOf("post:progress"));
});

test("core engine closes everything, drops the zone files and keeps the outputs on success", async () => {
    const { messages, handles, removed } = await run({ zones: 2 });
    const done = messages.find((message) => message.type === "complete");
    assert.equal(done.points, "2");
    assert.equal(done.outputAttributesName, "source.octattrs");
    assert.ok(handles.every((handle) => handle.closed));
    assert.deepEqual([...removed], zoneNames(2));
});

test("core engine failure reports the error, closes handles and removes every file", async () => {
    const { messages, handles, removed, events } = await run({ fail: new Error("conversion failed: bad input") });
    assert.match(messages.find((message) => message.type === "error").message, /bad input/);
    assert.ok(handles.every((handle) => handle.closed));
    assert.deepEqual([...removed].sort(), [...output, ...zoneNames(2)].sort());
    assert.ok(!messages.some((message) => message.type === "complete"));
    assert.ok(events.lastIndexOf("close:" + zoneNames(2)[1]) < events.indexOf("remove:" + output[0]));
});

test("a full browser store becomes a clear message and still cleans up", async () => {
    const fail = Object.assign(new Error("conversion failed: no space"), { name: "QuotaExceededError" });
    const { messages, handles, removed } = await run({ fail, quota: { quota: 10e9, usage: 7.5e9 } });
    const error = messages.find((message) => message.type === "error");
    assert.match(error.message, /not enough browser storage: need about 4\.0 GB, available 2\.5 GB/i);
    assert.ok(handles.every((handle) => handle.closed));
    assert.equal(removed.length, 4);
});

const GiB = 2 ** 30;

test("without OPFS the conversion runs RAM-only, warns, and delivers the output as Blobs", async () => {
    const { messages, seen, events } = await run({ opfs: false });
    assert.equal(seen.zoneCount, 0);
    assert.equal(seen.readBack, "geometry-bytes".length);
    assert.ok(!messages.some((message) => message.type === "partial-files"));
    const warning = messages.find((message) => message.type === "warning");
    assert.match(warning.message, /without browser storage.*limited to RAM.*http:\/\/localhost/);
    assert.ok(events.indexOf("post:warning") < events.indexOf("post:progress"));
    const done = messages.find((message) => message.type === "complete");
    assert.equal(done.outputName, "source.oct");
    assert.equal(done.outputAttributesName, "source.octattrs");
    assert.equal(await done.file.text(), "geometry-bytes");
    assert.equal(await done.attributesFile.text(), "attrs");
});

test("without OPFS an estimate above ramBudget is rejected before the converter exists", async () => {
    const { messages, seen } = await run({ opfs: false, estimate: { ramOnlyBytes: 5e9 } });
    assert.equal(seen.constructed, undefined);
    const error = messages.find((message) => message.type === "error");
    assert.match(error.message, /about 5\.0 GB of RAM but the limit is 4\.0 GB.*http:\/\/localhost/s);
    assert.ok(!messages.some((message) => message.type === "warning" || message.type === "complete"));
});

test("ramBudget comes from the options and is capped at 8 GB", async () => {
    const fits = await run({ opfs: false, estimate: { ramOnlyBytes: 6e9 }, options: { ramBudget: 7e9 } });
    assert.ok(fits.messages.some((message) => message.type === "complete"));
    const capped = await run({ opfs: false, estimate: { ramOnlyBytes: 9e9 }, options: { ramBudget: 64e9 } });
    assert.match(capped.messages.find((message) => message.type === "error").message, /limit is 8\.0 GB/);
});

// Quota rule (R4, C11): only Firefox without persist() is rejected up front (hard stop at 10 GiB - 1 MiB
// while estimate() may report more); Chrome enforces far more than it reports, so it is never rejected.
const need15 = { spilledPeakBytes: 12 * GiB, outputBytes: 3 * GiB };

test("Firefox without persistent storage is rejected when the need exceeds the 10 GiB limit", async () => {
    const { messages, seen, events } = await run({
        userAgent: "Mozilla/5.0 Gecko/20100101 Firefox/130.0", persist: false,
        quota: { quota: 100 * GiB, usage: 1 * GiB }, estimate: need15,
    });
    assert.equal(seen.constructed, undefined);
    assert.ok(!events.some((event) => event.startsWith("create:")));
    const error = messages.find((message) => message.type === "error");
    assert.match(error.message, /need about 16\.1 GB, available 9\.7 GB.*persistent storage/s);
});

test("Firefox with persistent storage granted uses the reported free space", async () => {
    const firefox = "Mozilla/5.0 Gecko/20100101 Firefox/130.0";
    const ok = await run({ userAgent: firefox, persist: true, quota: { quota: 476 * GiB, usage: 0 }, estimate: need15 });
    assert.ok(ok.messages.some((message) => message.type === "complete"));
    assert.ok(ok.events.indexOf("persist") < ok.events.findIndex((event) => event.startsWith("create:")));
});

test("Chrome reporting 10 GiB is not rejected for a 15 GiB need", async () => {
    const { messages, events } = await run({
        userAgent: "Mozilla/5.0 Chrome/130.0 Safari/537.36", persist: false,
        quota: { quota: 10 * GiB, usage: 0 }, estimate: need15,
    });
    assert.ok(events.includes("persist"));
    assert.ok(messages.some((message) => message.type === "complete"));
    assert.ok(!messages.some((message) => message.type === "error"));
});

test("block_workers_one_keeps_the_single_call", async () => {
    const { messages, events, spawned } = await run({ options: { maxError: 0.5, blockWorkers: 1 } });
    assert.equal(events.filter((event) => event === "convert").length, 1);
    assert.ok(!events.includes("plan") && !events.includes("finish"));
    assert.equal(spawned.length, 0);
    assert.equal(messages.find((message) => message.type === "complete").blockWorkers, 1);
    assert.ok(!messages.some((message) => message.type === "warning"));
});

test("the_default_requests_four_workers_without_a_warning", async () => {
    const pooled = await run({ options: { maxError: 0.5 } });
    assert.equal(pooled.spawned.length, 4);
    assert.equal(pooled.messages.find((message) => message.type === "complete").blockWorkers, 4);
    const fewCores = await run({ options: { maxError: 0.5 }, cores: 2 });
    assert.ok(fewCores.events.includes("convert") && fewCores.spawned.length === 0);
    assert.equal(fewCores.messages.find((message) => message.type === "complete").blockWorkers, 1);
    assert.ok(!fewCores.messages.some((message) => message.type === "warning"));
});

test("block_workers_two_plans_runs_the_pool_and_finishes", async () => {
    const { messages, events, spawned } = await run({ options: { maxError: 0.5, blockWorkers: 2 } });
    assert.ok(!events.includes("convert"));
    assert.ok(events.indexOf("plan") < events.indexOf("finish"));
    assert.equal(spawned.length, 2);
    assert.ok(spawned.every((worker) => worker.terminated));
    const done = messages.find((message) => message.type === "complete");
    assert.equal(done.blockWorkers, 2);
    assert.equal(done.blocks, 3);
    assert.ok(!messages.some((message) => message.type === "warning" || message.type === "error"));
});

test("a_pool_failure_closes_handles_and_removes_partials", async () => {
    const { messages, handles, removed, events, spawned, scope } = await run({ options: { maxError: 0.5, blockWorkers: 2 }, failJob: 1 });
    assert.equal(messages.find((message) => message.type === "error").message, "block 1 exploded");
    assert.ok(!messages.some((message) => message.type === "complete"));
    assert.ok(events.includes("fail:1"));
    assert.ok(handles.every((handle) => handle.closed));
    assert.deepEqual([...removed].sort(), [...output, ...zoneNames(2)].sort());
    assert.ok(spawned.every((worker) => worker.terminated));
    // The shared cleanup is safe to call again (the Task 11 harness calls it too).
    const session = scope.createSession();
    let frees = 0, closes = 0;
    session.converter = { free() { frees += 1; } };
    session.handles.push({ close() { closes += 1; } });
    await scope.cleanup(session);
    await scope.cleanup(session);
    assert.deepEqual([frees, closes, session.abort.signal.aborted], [1, 1, true]);
});

test("an_effective_count_below_the_request_posts_a_warning", async () => {
    const fewCores = await run({ options: { maxError: 0.5, blockWorkers: 4 }, cores: 2 });
    const warning = fewCores.messages.find((message) => message.type === "warning");
    assert.match(warning.message, /1 block worker instead of the 4 requested/);
    assert.equal(fewCores.messages.find((message) => message.type === "complete").blockWorkers, 1);
    assert.ok(fewCores.events.includes("convert"));
    const noNested = await run({ options: { maxError: 0.5, blockWorkers: 2 }, nestedWorkers: false });
    assert.match(noNested.messages.find((message) => message.type === "warning").message, /1 block worker instead of the 2 requested/);
    assert.ok(noNested.messages.some((message) => message.type === "complete"));
    const fewer = await run({ options: { maxError: 0.5, blockWorkers: 8 }, cores: 3 });
    assert.match(fewer.messages.find((message) => message.type === "warning").message, /2 block workers instead of the 8 requested/);
    assert.equal(fewer.messages.find((message) => message.type === "complete").blockWorkers, 2);
});

test("RAM-only counts the in-memory output: a tight budget keeps one worker, an ample one the pool", async () => {
    const tight = await run({ opfs: false, estimate: { ramOnlyBytes: 3.95e9 }, options: { maxError: 0.5 } });
    assert.ok(tight.events.includes("convert") && tight.spawned.length === 0);
    assert.equal(tight.messages.find((message) => message.type === "complete").blockWorkers, 1);
    assert.ok(!tight.messages.some((message) => message.type === "error"));
    const ample = await run({ opfs: false, estimate: { ramOnlyBytes: 1e9 }, options: { maxError: 0.5 } });
    assert.ok(!ample.events.includes("convert"));
    assert.equal(ample.spawned.length, 4);
    assert.equal(ample.messages.find((message) => message.type === "complete").blockWorkers, 4);
    // OPFS mode is unchanged: the same estimate does not limit the pool.
    const opfs = await run({ estimate: { ramOnlyBytes: 3.95e9 }, options: { maxError: 0.5 } });
    assert.equal(opfs.spawned.length, 4);
});

test("the automatic default cleans up like an explicit count: quota failure and pool failure", async () => {
    const fail = Object.assign(new Error("conversion failed: no space"), { name: "QuotaExceededError" });
    // Automatic requests the pool, so the failure surfaces from finish() instead of convert().
    const quota = await run({ finishFail: fail, quota: { quota: 10e9, usage: 7.5e9 }, options: { maxError: 0.5 } });
    assert.equal(quota.spawned.length, 4);
    assert.match(quota.messages.find((message) => message.type === "error").message, /not enough browser storage: need about 4\.0 GB, available 2\.5 GB/i);
    assert.ok(quota.spawned.every((worker) => worker.terminated));
    assert.ok(!quota.messages.some((message) => message.type === "complete"));
    assert.ok(quota.handles.every((handle) => handle.closed));
    assert.deepEqual([...quota.removed].sort(), [...output, ...zoneNames(2)].sort());
    const pool = await run({ options: { maxError: 0.5 }, failJob: 1 });
    assert.equal(pool.spawned.length, 4);
    assert.equal(pool.messages.find((message) => message.type === "error").message, "block 1 exploded");
    assert.ok(pool.handles.every((handle) => handle.closed));
    assert.deepEqual([...pool.removed].sort(), [...output, ...zoneNames(2)].sort());
    assert.ok(pool.spawned.every((worker) => worker.terminated));
});

test("an invalid blockWorkers is an option error before any file is touched", async () => {
    for (const blockWorkers of [0, 1.5, "2", -1]) {
        const { messages, handles, seen } = await run({ options: { blockWorkers } });
        assert.match(messages.find((message) => message.type === "error").message, /option blockWorkers must be a whole number of 1 or more/);
        assert.equal(seen.constructed, undefined);
        assert.equal(handles.length, 0);
    }
});
