// Drives the stepped converter (ADR 0063) with a pool of block workers. The coordinator owns the
// converter: it hands out jobs, keeps early results until `cursor()` asks for them and applies them
// in plan order, so the output is byte-identical for every worker count.

const MIB = 1024 * 1024;
// Record CONVERSION_PARALELA_T4B_03-12-2026: worker wasm memory peaked at 24 MB; Chromium costs 30-126 MB per worker (Belvedere).
const DEFAULT_WORKER_PEAK_BYTES = 128 * MIB;
const MIN_WINDOW_BYTES = 64 * MIB;

/** Workers that fit the core count and the RAM left after the spools; never below 1. */
export function effectiveBlockWorkers({
    requested,
    hardwareConcurrency,
    ramBudgetBytes,
    spoolBudgetBytes = 0,
    workerPeakBytes = DEFAULT_WORKER_PEAK_BYTES,
}) {
    const wanted = Number.isFinite(requested) && requested >= 1 ? Math.floor(requested) : 1;
    const cores = Number.isFinite(hardwareConcurrency) && hardwareConcurrency >= 1 ? Math.floor(hardwareConcurrency) : 1;
    const freeBytes = Number.isFinite(ramBudgetBytes) ? ramBudgetBytes - spoolBudgetBytes : Infinity;
    const byMemory = Math.floor(freeBytes / workerPeakBytes);
    return Math.max(1, Math.min(wanted, cores - 1, byMemory));
}

/**
 * Bytes of jobs and results in flight: what the RAM budget leaves after the spools and the
 * workers' peaks, never below 64 MiB so one block always fits.
 */
export function blockWindowBytes({
    ramBudgetBytes,
    spoolBudgetBytes,
    workers,
    workerPeakBytes = DEFAULT_WORKER_PEAK_BYTES,
}) {
    return Math.max(MIN_WINDOW_BYTES, ramBudgetBytes - spoolBudgetBytes - workers * workerPeakBytes);
}

function abortError() {
    return new DOMException("The conversion was aborted", "AbortError");
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
// Nested timers clamp to ~4 ms, so the inline fallback yields by elapsed time, not per block.
const INLINE_YIELD_MS = 50;

/**
 * Converts with `workers` block workers; resolves `{ workersUsed }` once `nextJob` says "done".
 * The caller calls `converter.finish()` afterwards.
 *
 * `plan()` runs first because `workerContext()` needs the plan; workers start after it.
 * A job's error is declared only when every earlier job is resolved, and the lowest one wins.
 * `jobTimeoutMs` counts from the dispatch of a job (and from the start for `ready`).
 */
export async function runBlockPool({ converter, workers, spawn, wasmModule, maxBytes, jobTimeoutMs = 120_000, signal }) {
    if (signal?.aborted) throw abortError();
    converter.plan();
    const context = converter.workerContext();
    const pool = [];
    const timers = new Set();
    let finished = false;
    let peakReady = 0; // workers that became ready, even if some died later
    let appliedFromWorkers = 0; // with none, the whole conversion ran inline: one worker used

    const terminateAll = () => {
        finished = true;
        for (const timer of timers) clearTimeout(timer);
        timers.clear();
        for (const entry of pool) terminate(entry);
    };
    const terminate = (entry) => {
        if (entry.terminated) return;
        entry.terminated = true;
        entry.worker.terminate();
    };
    const startTimer = (callback) => {
        const timer = setTimeout(() => { timers.delete(timer); callback(); }, jobTimeoutMs);
        timers.add(timer);
        return timer;
    };
    const stopTimer = (timer) => { clearTimeout(timer); timers.delete(timer); };

    try {
        const ready = await startWorkers();
        if (ready.length === 0) return await runInline();
        return await drive(ready);
    } catch (error) {
        terminateAll();
        throw error;
    } finally {
        terminateAll();
    }

    async function startWorkers() {
        const waiting = [];
        for (let i = 0; i < workers; i += 1) {
            const entry = { worker: spawn(), ready: false, dead: false, jobs: new Map(), onEvent: null };
            pool.push(entry);
            waiting.push(new Promise((resolve) => {
                const timer = startTimer(() => { entry.dead = true; resolve(); });
                entry.onEvent = (kind) => {
                    stopTimer(timer);
                    if (kind === "ready") entry.ready = true; else entry.dead = true;
                    resolve();
                };
            }));
            entry.worker.addEventListener("message", (event) => {
                const message = event.data;
                if (message?.type === "ready") entry.onEvent?.("ready");
            });
            entry.worker.addEventListener("error", () => entry.onEvent?.("error"));
            try {
                entry.worker.postMessage({ type: "init", module: wasmModule, context });
            } catch {
                entry.onEvent("error");
            }
        }
        let onAbort;
        const aborted = new Promise((resolve) => { onAbort = resolve; signal?.addEventListener("abort", onAbort, { once: true }); });
        const outcome = await Promise.race([Promise.all(waiting).then(() => "started"), aborted]);
        signal?.removeEventListener("abort", onAbort);
        if (outcome !== "started") throw abortError();
        for (const entry of pool) if (!entry.ready && !entry.dead) entry.dead = true;
        peakReady = pool.filter((entry) => entry.ready).length;
        for (const entry of pool) if (entry.dead) terminate(entry);
        return pool.filter((entry) => entry.ready && !entry.dead);
    }

    async function runInline() {
        let lastYield = performance.now();
        for (;;) {
            if (signal?.aborted) throw abortError();
            if (converter.stepInline() === "done") {
                return { workersUsed: appliedFromWorkers > 0 ? Math.max(1, peakReady) : 1 };
            }
            if (performance.now() - lastYield >= INLINE_YIELD_MS) {
                await tick();
                lastYield = performance.now();
            }
        }
    }

    function drive(live) {
        return new Promise((resolve, reject) => {
            let epoch; // epoch of the jobs this run issued; anything else is stale
            const jobs = new Map(); // index -> { entry, timer, bytes? }
            const errors = new Map(); // index -> Error
            const settle = (action) => {
                if (finished) return;
                signal?.removeEventListener("abort", pump);
                terminateAll();
                action();
            };
            // The job's error is the one to report: a failing `fail` must not replace it.
            const failJob = (cursorEpoch, index) => {
                try { converter.fail(cursorEpoch, index); } catch { /* keep the caller's error */ }
            };
            const failWith = (index, error) => {
                failJob(epoch, index);
                settle(() => reject(error));
            };
            const lowestError = () => Math.min(...errors.keys());

            const alive = () => live.filter((entry) => !entry.dead);
            const recordError = (index, error) => {
                const job = jobs.get(index);
                if (!job || errors.has(index)) return;
                stopTimer(job.timer);
                errors.set(index, error);
            };

            const pump = () => {
                if (finished) return;
                try {
                    // Apply every result the converter is ready for, in plan order.
                    for (let cursor = converter.cursor(); cursor; cursor = converter.cursor()) {
                        const job = jobs.get(cursor.index);
                        if (cursor.epoch !== epoch || !job?.bytes) break;
                        converter.applyResult(cursor.epoch, cursor.index, job.bytes);
                        appliedFromWorkers += 1;
                        job.entry.jobs.delete(cursor.index);
                        jobs.delete(cursor.index);
                    }
                    if (errors.size > 0) {
                        const index = lowestError();
                        const cursor = converter.cursor();
                        // On abort the lowest KNOWN error is declared at once, even with earlier jobs
                        // unresolved: cancelling means we stop waiting for them.
                        if (signal?.aborted || cursor?.index === index) failWith(index, errors.get(index));
                        return;
                    }
                    if (signal?.aborted) {
                        const cursor = converter.cursor();
                        if (cursor) failJob(cursor.epoch, cursor.index);
                        settle(() => reject(abortError()));
                        return;
                    }
                    for (;;) {
                        const entries = alive();
                        // No worker left and no error pending: nothing is in flight, so finish inline.
                        if (entries.length === 0) return settle(() => resolve(runInline()));
                        const step = converter.nextJob(2 * entries.length, maxBytes);
                        if (step.kind === "done") return settle(() => resolve({ workersUsed: peakReady }));
                        if (step.kind === "wait") return;
                        epoch ??= step.epoch;
                        dispatch(entries, step);
                        if (errors.size > 0) return pump();
                    }
                } catch (error) {
                    settle(() => reject(error));
                }
            };

            const dispatch = (entries, { epoch: jobEpoch, index, bytes }) => {
                const entry = entries.reduce((best, next) => (next.jobs.size < best.jobs.size ? next : best));
                const job = { entry, timer: null, bytes: null };
                jobs.set(index, job);
                entry.jobs.set(index, job);
                job.timer = startTimer(() => {
                    recordError(index, new Error(`block job ${index} timed out after ${jobTimeoutMs} ms`));
                    pump();
                });
                try {
                    entry.worker.postMessage({ type: "job", epoch: jobEpoch, index, bytes }, [bytes.buffer]);
                } catch (error) {
                    recordError(index, error);
                }
            };

            for (const entry of live) {
                entry.onEvent = null;
                entry.worker.addEventListener("message", (event) => {
                    const message = event.data;
                    if (finished || !message) return;
                    const job = jobs.get(message.index);
                    // A result or error is valid only for a job this run issued and still waits for.
                    if (message.epoch !== epoch || !job || job.entry !== entry || job.bytes || errors.has(message.index)) return;
                    if (message.type === "result") {
                        stopTimer(job.timer);
                        job.bytes = message.bytes;
                    } else if (message.type === "error") {
                        recordError(message.index, new Error(message.message ?? "block worker failed"));
                    } else {
                        return;
                    }
                    pump();
                });
                entry.worker.addEventListener("error", (event) => {
                    if (finished) return;
                    entry.dead = true;
                    const reason = event?.message ?? "block worker crashed";
                    for (const [index, job] of entry.jobs) if (!job.bytes) recordError(index, new Error(reason));
                    pump();
                });
            }
            signal?.addEventListener("abort", pump, { once: true });
            pump();
        });
    }
}
