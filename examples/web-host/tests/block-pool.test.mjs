import assert from "node:assert/strict";
import { test } from "node:test";
import { blockWindowBytes, effectiveBlockWorkers, runBlockPool } from "../block-pool.mjs";

const EPOCH = 7;

class FakeWorker {
    constructor() {
        this.listeners = new Map();
        this.messages = [];
        this.terminateCount = 0;
    }

    addEventListener(type, callback) {
        const callbacks = this.listeners.get(type) ?? new Set();
        callbacks.add(callback);
        this.listeners.set(type, callbacks);
    }

    postMessage(message) { this.messages.push(message); }
    terminate() { this.terminateCount += 1; }
    dispatch(type, data) {
        for (const callback of this.listeners.get(type) ?? []) callback({ data, message: data?.message });
    }

    jobs() { return this.messages.filter((message) => message.type === "job"); }
    ready() { this.dispatch("message", { type: "ready" }); }
    answer(job) { this.dispatch("message", { type: "result", epoch: job.epoch, index: job.index, bytes: new Uint8Array([job.index]) }); }
    fail(job, message = "boom") { this.dispatch("message", { type: "error", epoch: job.epoch, index: job.index, message }); }
}

// Records the calls; hands out `total` jobs under the window like the real converter.
class FakeConverter {
    constructor(total) {
        this.total = total;
        this.issued = 0;
        this.pending = []; // issued, not applied, in plan order
        this.log = [];
        this.dead = false;
    }

    plan() { this.log.push("plan"); }
    workerContext() { this.log.push("workerContext"); return new Uint8Array([9]); }
    nextJob(maxInFlight, maxBytes) {
        this.log.push(`nextJob ${maxInFlight} ${maxBytes}`);
        if (this.issued === this.total) return this.pending.length === 0 ? { kind: "done" } : { kind: "wait" };
        if (this.pending.length >= maxInFlight) return { kind: "wait" };
        const index = this.issued++;
        this.pending.push(index);
        return { kind: "job", epoch: EPOCH, index, bytes: new Uint8Array([index]) };
    }
    cursor() { return this.pending.length ? { epoch: EPOCH, index: this.pending[0] } : undefined; }
    applyResult(epoch, index, bytes) {
        assert.deepEqual({ epoch, index }, this.cursor(), "applyResult must follow the cursor");
        assert.deepEqual([...bytes], [index]);
        this.pending.shift();
        this.log.push(`apply ${index}`);
    }
    stepInline() {
        this.log.push("stepInline");
        if (this.issued === this.total) return "done";
        this.issued += 1;
        return "job";
    }
    fail(epoch, index) {
        assert.equal(epoch, EPOCH);
        assert.ok(this.pending.includes(index), "fail needs a job in flight");
        this.dead = true;
        this.log.push(`fail ${index}`);
    }
    applied() { return this.log.filter((entry) => entry.startsWith("apply")).map((entry) => Number(entry.split(" ")[1])); }
}

const settled = () => new Promise((resolve) => setImmediate(resolve));

// Counts the timers set and not yet fired or cleared, until `restore()`.
function trackTimers() {
    const realSet = globalThis.setTimeout;
    const realClear = globalThis.clearTimeout;
    const active = new Set();
    globalThis.setTimeout = (callback, ...rest) => {
        const timer = realSet(() => { active.delete(timer); callback(); }, ...rest);
        active.add(timer);
        return timer;
    };
    globalThis.clearTimeout = (timer) => { active.delete(timer); realClear(timer); };
    return {
        pending: () => active.size,
        restore: () => { globalThis.setTimeout = realSet; globalThis.clearTimeout = realClear; },
    };
}

function start({ total = 4, workers = 2, configure, ...options } = {}) {
    const converter = new FakeConverter(total);
    configure?.(converter);
    const spawned = [];
    const promise = runBlockPool({
        converter,
        workers,
        spawn: () => { const worker = new FakeWorker(); spawned.push(worker); return worker; },
        wasmModule: "module",
        maxBytes: 1000,
        ...options,
    });
    promise.catch(() => {});
    return { converter, spawned, promise };
}

test("results_are_applied_in_cursor_order_when_workers_answer_out_of_order", async () => {
    const { converter, spawned, promise } = start({ total: 4, workers: 2 });
    assert.deepEqual(converter.log, ["plan", "workerContext"]);
    assert.deepEqual(spawned[0].messages[0], { type: "init", module: "module", context: new Uint8Array([9]) });
    spawned.forEach((worker) => worker.ready());
    await settled();
    assert.ok(converter.log.includes("nextJob 4 1000"));
    const all = spawned.flatMap((worker) => worker.jobs());
    assert.deepEqual(all.map((job) => job.index).sort(), [0, 1, 2, 3]);
    assert.equal(spawned[0].jobs().length, 2);
    assert.equal(spawned[1].jobs().length, 2);

    const byIndex = (index) => all.find((job) => job.index === index);
    const owner = (index) => spawned.find((worker) => worker.jobs().includes(byIndex(index)));
    owner(2).answer(byIndex(2));
    owner(1).answer(byIndex(1));
    await settled();
    assert.deepEqual(converter.applied(), []);
    owner(0).answer(byIndex(0));
    await settled();
    assert.deepEqual(converter.applied(), [0, 1, 2]);
    owner(3).answer(byIndex(3));
    assert.deepEqual(await promise, { workersUsed: 2 });
    assert.deepEqual(converter.applied(), [0, 1, 2, 3]);
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("a_worker_error_fails_with_the_lowest_job_and_terminates_all", async () => {
    const { converter, spawned, promise } = start({ total: 4, workers: 2 });
    spawned.forEach((worker) => worker.ready());
    await settled();
    const jobs = (worker) => worker.jobs();
    const [first, second] = [jobs(spawned[0])[0], jobs(spawned[1])[0]]; // indexes 0 and 1
    assert.deepEqual([first.index, second.index], [0, 1]);

    // A later job fails first: nothing is declared while job 0 is unresolved.
    spawned[1].fail(second, "later");
    await settled();
    assert.equal(converter.dead, false);
    spawned[0].fail(first, "earlier");
    await assert.rejects(promise, { message: "earlier" });
    assert.ok(converter.log.includes("fail 0"));
    assert.equal(converter.log.filter((entry) => entry.startsWith("fail")).length, 1);
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("an_earlier_result_is_applied_before_a_later_error_is_declared", async () => {
    const { converter, spawned, promise } = start({ total: 3, workers: 2 });
    spawned.forEach((worker) => worker.ready());
    await settled();
    const [zero, one] = [spawned[0].jobs()[0], spawned[1].jobs()[0]];
    spawned[1].fail(one);
    spawned[0].answer(zero);
    await assert.rejects(promise, { message: "boom" });
    assert.deepEqual(converter.log.filter((entry) => /^(apply|fail)/.test(entry)), ["apply 0", "fail 1"]);
});

test("a_worker_crash_fails_each_of_its_jobs_and_the_lowest_wins", async () => {
    const { converter, spawned, promise } = start({ total: 4, workers: 2 });
    spawned.forEach((worker) => worker.ready());
    await settled();
    const [zero, two] = spawned[0].jobs(); // worker 1 holds jobs 1 and 3
    spawned[0].answer(zero);
    spawned[0].answer(two);
    spawned[1].dispatch("error", { message: "worker died" });
    await assert.rejects(promise, { message: "worker died" });
    assert.ok(converter.log.includes("fail 1"));
    assert.equal(converter.log.filter((entry) => entry.startsWith("fail")).length, 1);
    // Jobs 1 and 3 both count as failed: even their late results are not applied.
    spawned[1].jobs().forEach((job) => spawned[1].answer(job));
    assert.deepEqual(converter.applied(), [0]);
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("a_late_result_after_a_failure_is_ignored", async () => {
    const { converter, spawned, promise } = start({ total: 2, workers: 2 });
    spawned.forEach((worker) => worker.ready());
    await settled();
    const [zero, one] = [spawned[0].jobs()[0], spawned[1].jobs()[0]];
    spawned[0].fail(zero);
    await assert.rejects(promise, { message: "boom" });
    spawned[0].answer(zero);
    spawned[1].answer(one);
    await settled();
    assert.deepEqual(converter.applied(), []);
});

test("a_throwing_apply_result_terminates_all_and_rejects_with_its_error", async () => {
    const { converter, spawned, promise } = start({
        total: 2,
        workers: 2,
        configure: (converter) => { converter.applyResult = () => { throw new Error("apply broke"); }; },
    });
    spawned.forEach((worker) => worker.ready());
    await settled();
    spawned[0].answer(spawned[0].jobs()[0]);
    await assert.rejects(promise, { message: "apply broke" });
    assert.equal(converter.dead, false);
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("a_throwing_fail_keeps_the_job_error", async () => {
    const { spawned, promise } = start({
        total: 1,
        workers: 1,
        configure: (converter) => { converter.fail = () => { throw new Error("fail broke"); }; },
    });
    spawned[0].ready();
    await settled();
    spawned[0].fail(spawned[0].jobs()[0], "job error");
    await assert.rejects(promise, { message: "job error" });
    assert.equal(spawned[0].terminateCount, 1);
});

test("no_timer_is_left_after_the_pool_settles", async () => {
    const timers = trackTimers();
    try {
        const ok = start({ total: 2, workers: 1 });
        ok.spawned[0].ready();
        await settled();
        ok.spawned[0].jobs().forEach((job) => ok.spawned[0].answer(job));
        await ok.promise;
        assert.equal(timers.pending(), 0, "after success");

        const failed = start({ total: 2, workers: 1 });
        failed.spawned[0].ready();
        await settled();
        failed.spawned[0].fail(failed.spawned[0].jobs()[0]);
        await assert.rejects(failed.promise, { message: "boom" });
        assert.equal(timers.pending(), 0, "after failure");

        const controller = new AbortController();
        const aborted = start({ total: 2, workers: 1, signal: controller.signal });
        aborted.spawned[0].ready();
        await settled();
        controller.abort();
        await assert.rejects(aborted.promise, { name: "AbortError" });
        assert.equal(timers.pending(), 0, "after abort");
    } finally {
        timers.restore();
    }
});

test("every_worker_dying_with_nothing_in_flight_falls_back_inline", async () => {
    const { converter, spawned, promise } = start({ total: 3, workers: 2 });
    // Both become ready and then crash before any job is handed out.
    for (const worker of spawned) {
        worker.ready();
        worker.dispatch("error", { message: "died" });
    }
    assert.deepEqual(await promise, { workersUsed: 1 });
    assert.equal(converter.log.filter((entry) => entry === "stepInline").length, 4);
    assert.ok(!converter.log.some((entry) => entry.startsWith("nextJob")));
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("a_job_without_answer_times_out", async () => {
    const { converter, spawned, promise } = start({ total: 1, workers: 1, jobTimeoutMs: 20 });
    spawned[0].ready();
    await assert.rejects(promise, /timed out/);
    assert.ok(converter.log.includes("fail 0"));
    assert.equal(spawned[0].terminateCount, 1);
});

test("a_stale_result_from_another_epoch_is_ignored", async () => {
    const { converter, spawned, promise } = start({ total: 1, workers: 1 });
    spawned[0].ready();
    await settled();
    const [job] = spawned[0].jobs();
    spawned[0].dispatch("message", { type: "result", epoch: EPOCH - 1, index: job.index, bytes: new Uint8Array([99]) });
    spawned[0].dispatch("message", { type: "result", epoch: EPOCH, index: 5, bytes: new Uint8Array([5]) });
    spawned[0].dispatch("message", { type: "error", epoch: EPOCH - 1, index: job.index, message: "old" });
    await settled();
    assert.deepEqual(converter.applied(), []);
    assert.equal(converter.dead, false);
    spawned[0].answer(job);
    assert.deepEqual(await promise, { workersUsed: 1 });
    assert.deepEqual(converter.applied(), [0]);
});

test("a_worker_that_never_becomes_ready_is_dropped_and_the_rest_run", async () => {
    // The ready timeout also bounds each job from its dispatch, so answer right after the drop.
    const { converter, spawned, promise } = start({ total: 2, workers: 2, jobTimeoutMs: 150 });
    spawned[0].ready();
    for (const deadline = Date.now() + 5000; spawned[1].terminateCount === 0 && Date.now() < deadline;) await settled();
    await settled();
    assert.equal(spawned[1].terminateCount, 1);
    assert.ok(converter.log.includes("nextJob 2 1000"));
    const jobs = spawned[0].jobs();
    assert.equal(jobs.length, 2);
    assert.equal(spawned[1].jobs().length, 0);
    jobs.forEach((job) => spawned[0].answer(job));
    assert.deepEqual(await promise, { workersUsed: 1 });
});

test("no_ready_worker_falls_back_to_inline", async () => {
    const { converter, spawned, promise } = start({ total: 3, workers: 2 });
    spawned.forEach((worker) => worker.dispatch("error", { message: "no module workers" }));
    assert.deepEqual(await promise, { workersUsed: 1 });
    assert.deepEqual(converter.log.filter((entry) => entry === "stepInline").length, 4);
    assert.ok(!converter.log.some((entry) => entry.startsWith("nextJob")));
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("an_abort_terminates_all_and_rejects_with_abort_error", async () => {
    const controller = new AbortController();
    const { converter, spawned, promise } = start({ total: 4, workers: 2, signal: controller.signal });
    spawned.forEach((worker) => worker.ready());
    await settled();
    controller.abort();
    await assert.rejects(promise, { name: "AbortError" });
    assert.ok(converter.log.includes("fail 0"));
    assert.ok(spawned.every((worker) => worker.terminateCount === 1));
});

test("a_pending_error_beats_an_abort", async () => {
    const controller = new AbortController();
    const { converter, spawned, promise } = start({ total: 2, workers: 2, signal: controller.signal });
    spawned.forEach((worker) => worker.ready());
    await settled();
    spawned[1].fail(spawned[1].jobs()[0], "real error");
    controller.abort();
    await assert.rejects(promise, { message: "real error" });
    assert.ok(converter.log.includes("fail 1"));
});

test("effective_workers_follow_cores_and_memory", () => {
    const GIB = 1024 ** 3;
    const base = { ramBudgetBytes: 4 * GIB, spoolBudgetBytes: 0, workerPeakBytes: GIB };
    assert.equal(effectiveBlockWorkers({ ...base, requested: 4, hardwareConcurrency: 2 }), 1);
    assert.equal(effectiveBlockWorkers({ ...base, requested: 8, hardwareConcurrency: 16, ramBudgetBytes: 3 * GIB, spoolBudgetBytes: GIB }), 2);
    assert.equal(effectiveBlockWorkers({ ...base, requested: 3, hardwareConcurrency: 16 }), 3);
    assert.equal(effectiveBlockWorkers({ ...base, requested: 4, hardwareConcurrency: undefined }), 1);
    assert.equal(effectiveBlockWorkers({ ...base, requested: NaN, hardwareConcurrency: 16 }), 1);
    assert.equal(effectiveBlockWorkers({ requested: 2, hardwareConcurrency: 16, ramBudgetBytes: 0, spoolBudgetBytes: GIB }), 1);
    assert.equal(effectiveBlockWorkers({ requested: 4, hardwareConcurrency: 16, ramBudgetBytes: 100 * 2 ** 30 }), 4);
});

test("the_window_is_what_the_budget_leaves_with_a_64_mib_floor", () => {
    const MIB = 1024 ** 2;
    const base = { ramBudgetBytes: 4096 * MIB, spoolBudgetBytes: 1024 * MIB, workers: 2 };
    assert.equal(blockWindowBytes(base), (4096 - 1024 - 2 * 128) * MIB);
    assert.equal(blockWindowBytes({ ...base, workerPeakBytes: 512 * MIB }), (4096 - 1024 - 2 * 512) * MIB);
    assert.equal(blockWindowBytes({ ...base, ramBudgetBytes: 1024 * MIB }), 64 * MIB);
});
