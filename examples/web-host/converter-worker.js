import init, { WasmCoreConverter } from "../../pkg/viewer_wasm.js";
import { createMemorySyncHandle, createSpoolHost, removeWithRetry } from "./spool-tiers.mjs";
import { blockWindowBytes, effectiveBlockWorkers, runBlockPool } from "./block-pool.mjs";

// Compiled once and kept: the block workers receive this module instead of compiling their own.
// (Not `wasmModule`: the generated bindings declare that name in the packaged single script.)
let compiledWasm = null;

async function compileWasm() {
    const url = new URL("../../pkg/viewer_wasm_bg.wasm", self.location.href);
    const response = await fetch(url);
    if (!response.ok) throw new Error(`Could not load the converter module: HTTP ${response.status} for ${url}`);
    try {
        return await WebAssembly.compileStreaming(response.clone());
    } catch { // streaming unavailable or the server sends the wrong MIME type
        return WebAssembly.compile(await response.arrayBuffer());
    }
}

// package-local.py swaps these two lines for the embedded-bytes initializer.
async function loadWasm() {
    compiledWasm = await compileWasm();
    await init({ module_or_path: compiledWasm });
}

// Once per worker, however many conversions it runs; two quick conversions share one in-flight load.
let wasmReady = null;
function initWasm() {
    wasmReady ??= loadWasm().catch((error) => {
        wasmReady = null; // a failed load (network) may be retried by the next conversion
        throw error;
    });
    return wasmReady;
}

// Nested workers are created like this one is loaded: package-local.py swaps it for a Blob worker.
function spawnBlockWorker() {
    return new Worker(new URL("./block-worker.js", self.location.href), { type: "module" });
}

const LEGACY_REMOVED = 'the legacy converter was removed; omit `engine` or use "core"';

// The host cancels by terminating this worker (see converter-api.mjs), which takes the pool with it.
self.addEventListener("message", ({ data }) => {
    if (data?.type !== "convert") return;
    if (data.engine === "legacy") self.postMessage({ type: "error", message: LEGACY_REMOVED });
    else void convertWithCore(data.file, data.options ?? {});
});

const PARTIAL_DIRECTORY = "octree-viewer-conversions";
const GB = 1e9;

async function availableSummary() {
    try {
        const { quota, usage } = await navigator.storage.estimate();
        if (Number.isFinite(quota)) return `${(Math.max(0, quota - (usage ?? 0)) / GB).toFixed(1)} GB`;
    } catch { /* the estimate API is optional */ }
    return "unknown";
}

async function quotaMessage(estimate) {
    const need = (estimate?.spilledPeakBytes ?? 0) + (estimate?.outputBytes ?? 0);
    return `Not enough browser storage: need about ${(need / GB).toFixed(1)} GB, available ${await availableSummary()}. `
        + "Free disk space or convert a smaller file.";
}

function closeAll(handles) {
    for (const handle of handles) {
        try { handle.close(); } catch { /* already closed by a failed finalization */ }
    }
}

/** The state a failure must release: handles, the converter, partial files and the block pool. */
function createSession() {
    return { handles: [], converter: null, directory: null, names: [], abort: new AbortController() };
}

/**
 * The one place that tears a conversion down: stops the pool (aborting is what makes `runBlockPool`
 * terminate its workers), frees the converter, closes the handles and removes the partial files.
 * Safe to call twice. `beforeRemoval` runs once the handles are released, so the host can be told
 * (and may terminate this worker) before the slow removal starts.
 */
async function cleanup(session, beforeRemoval = () => {}) {
    session.abort.abort();
    try { session.converter?.free(); } catch { /* an untrusted instance may trap again */ }
    session.converter = null;
    closeAll(session.handles);
    session.handles.length = 0;
    await beforeRemoval();
    if (session.directory) await removeWithRetry(session.directory, session.names).catch(() => {});
}

const DEFAULT_RAM_BUDGET = 4 * GB;
// Mirrors the converter's default `spoolBudgetBytes`.
const DEFAULT_SPOOL_BUDGET = 2 * 2 ** 30;
const MAX_RAM_BUDGET = 8 * GB;
// Firefox without persistent storage stops writing at 10 GiB - 1 MiB (OPFS_QUOTA_2026-10-29).
const FIREFOX_TEMPORARY_LIMIT = 10 * 2 ** 30 - 2 ** 20;
const RAM_WARNING = "Running without browser storage: the conversion is limited to RAM. "
    + "Serve the page over http://localhost for large files.";

function ramBudgetOf(options) {
    const value = options?.ramBudget;
    if (value === undefined || value === null) return DEFAULT_RAM_BUDGET;
    if (!Number.isFinite(value) || value <= 0) throw new Error("option ramBudget must be a positive number of bytes");
    return Math.min(value, MAX_RAM_BUDGET);
}

// Without the option the count is "auto, up to 4": the cores and the RAM may lower it without a warning.
const DEFAULT_BLOCK_WORKERS = 4;

function blockWorkersOf(options) {
    const value = options?.blockWorkers;
    if (value === undefined || value === null) return { requested: DEFAULT_BLOCK_WORKERS, explicit: false };
    if (!Number.isInteger(value) || value < 1) throw new Error("option blockWorkers must be a whole number of 1 or more");
    return { requested: value, explicit: true };
}

/** Block workers that fit this browser; fewer than an explicit request posts a warning. */
function effectiveWorkers({ requested, explicit }, ramBudget, reservedBytes) {
    const effective = typeof Worker === "undefined" || requested === 1
        ? 1
        : effectiveBlockWorkers({
            requested,
            hardwareConcurrency: navigator.hardwareConcurrency,
            ramBudgetBytes: ramBudget,
            spoolBudgetBytes: reservedBytes,
        });
    if (explicit && effective < requested) {
        self.postMessage({
            type: "warning",
            message: `Using ${effective} block worker${effective === 1 ? "" : "s"} instead of the ${requested} requested: `
                + "the cores, the memory budget or nested workers do not allow more.",
        });
    }
    return effective;
}

async function requestPersistence() {
    try {
        return (await navigator.storage.persist?.()) === true;
    } catch {
        return false;
    }
}

/**
 * Storage preflight (R4, C11). Only a case that is certain to fail is rejected up front:
 *  - Firefox without persistent storage hard-stops at ~10 GiB (short writes) whatever `estimate()`
 *    says, so `need` is checked against min(reported quota, 10 GiB - 1 MiB) - usage.
 *  - Firefox with `persist()` granted allows far more (476 GiB measured) and reports it honestly,
 *    so the reported free space is used.
 *  - Every other browser is never rejected here: Chrome enforces a larger quota than it reports
 *    (40 GiB+ written with a 10 GiB estimate), so a conversion it would allow must not be refused.
 *    A real shortage still surfaces as a QuotaExceededError and becomes the same message.
 */
async function checkStorageQuota(estimate, persisted) {
    if (!/\bFirefox\//.test(navigator.userAgent ?? "")) return;
    let quota, usage;
    try {
        ({ quota, usage } = await navigator.storage.estimate());
    } catch {
        return; // no estimate: let the write fail if it must
    }
    if (!Number.isFinite(quota)) return;
    const effective = persisted ? quota : Math.min(quota, FIREFOX_TEMPORARY_LIMIT);
    const free = Math.max(0, effective - (usage ?? 0));
    const need = (estimate.spilledPeakBytes ?? 0) + (estimate.outputBytes ?? 0);
    if (need > free) {
        throw new Error(
            `Not enough browser storage: need about ${(need / GB).toFixed(1)} GB, available ${(free / GB).toFixed(1)} GB. `
            + "Allow persistent storage for this site (it lifts Firefox's 10 GiB limit), free disk space or convert a smaller file.",
        );
    }
}

async function openOpfsFiles(directory, names, handles, files) {
    for (const name of names) {
        const entry = await directory.getFileHandle(name, { create: true });
        files.push(entry);
        const handle = await entry.createSyncAccessHandle();
        handles.push(handle);
        handle.truncate(0);
    }
}

/**
 * One synchronous call over the shared native-equivalent converter. Cancelling is
 * the host's job (it terminates this worker and deletes the partial files named in `partial-files`).
 * With OPFS, spill zones are sized from the header estimate and every file is announced before it
 * is created. Without OPFS (Chrome `file://`) the conversion runs RAM-only into memory handles.
 */
async function convertWithCore(file, options) {
    const startedAt = performance.now();
    const session = createSession();
    const { handles } = session;
    let spoolHost = null;
    let directory = null;
    let names = [];
    let estimate = null;
    try {
        if (!file || !/\.la[sz]$/i.test(file.name)) throw new Error("Choose a .las or .laz file.");
        const ramBudget = ramBudgetOf(options);
        const requestedWorkers = blockWorkersOf(options);
        await initWasm();
        estimate = WasmCoreConverter.estimate(file, options);
        let root = null;
        try {
            root = (await navigator.storage?.getDirectory?.()) ?? null;
        } catch { /* Chrome file:// rejects: no OPFS */ }
        const ramOnly = root === null;
        const files = [];
        let geometryHandle, attributesHandle, zoneHandles = [], zoneNames = [];
        if (ramOnly) {
            if (estimate.ramOnlyBytes > ramBudget) {
                throw new Error(
                    `Not enough memory without browser storage: this file needs about ${(estimate.ramOnlyBytes / GB).toFixed(1)} GB `
                    + `of RAM but the limit is ${(ramBudget / GB).toFixed(1)} GB. Serve the page over http://localhost `
                    + "(for example python3 -m http.server) so the converter can use disk-backed storage.",
                );
            }
            self.postMessage({ type: "warning", message: RAM_WARNING });
            geometryHandle = createMemorySyncHandle();
            attributesHandle = createMemorySyncHandle();
            spoolHost = createSpoolHost({ zones: [] });
        } else {
            const persisted = await requestPersistence();
            await checkStorageQuota(estimate, persisted);
            directory = await root.getDirectoryHandle(PARTIAL_DIRECTORY, { create: true });
            const id = crypto.randomUUID();
            zoneNames = Array.from({ length: estimate.zones }, (_, i) => `conversion-${id}.zone-${i}.partial`);
            names = [`conversion-${id}.oct.partial`, `conversion-${id}.octattrs.partial`, ...zoneNames];
            Object.assign(session, { directory, names });
            // Announced before the files exist so a cancel can always find what to delete.
            self.postMessage({ type: "partial-files", directory: PARTIAL_DIRECTORY, names });
            await openOpfsFiles(directory, names, handles, files);
            [geometryHandle, attributesHandle, ...zoneHandles] = handles;
            spoolHost = createSpoolHost({ zones: zoneHandles });
        }
        self.postMessage({ type: "status", message: `Converting ${file.name} locally…` });
        let lastProgressAt = -Infinity;
        const onProgress = (progress) => {
            const now = performance.now();
            if (now - lastProgressAt < 100) return true;
            lastProgressAt = now;
            self.postMessage({ type: "progress", ...progress, sourceName: file.name });
            return true;
        };
        const converter = new WasmCoreConverter(
            file, geometryHandle, attributesHandle, options, onProgress, spoolHost,
        );
        session.converter = converter;
        const spoolBudget = Number(options?.spoolBudgetBytes ?? DEFAULT_SPOOL_BUDGET);
        // RAM-only keeps the output and the spools in memory (the estimate); with OPFS only the spool budget is resident.
        const reservedBytes = Math.min(ramBudget, ramOnly ? estimate.ramOnlyBytes : spoolBudget);
        const workers = effectiveWorkers(requestedWorkers, ramBudget, reservedBytes);
        let summary;
        let workersUsed = 1;
        if (workers > 1) {
            // The window is what the RAM budget leaves after the resident bytes and the workers' peaks.
            const maxBytes = blockWindowBytes({
                ramBudgetBytes: ramBudget, spoolBudgetBytes: reservedBytes, workers,
            });
            ({ workersUsed } = await runBlockPool({
                converter, workers, spawn: spawnBlockWorker, wasmModule: compiledWasm, maxBytes, signal: session.abort.signal,
            }));
            summary = converter.finish();
        } else {
            summary = converter.convert();
        }
        converter.free();
        session.converter = null;
        geometryHandle.flush();
        attributesHandle.flush();
        const outputName = file.name.replace(/\.(las|laz)$/i, ".oct");
        const outputAttributesName = outputName.replace(/\.oct$/i, ".octattrs");
        let outputFile, outputAttributes;
        if (ramOnly) {
            spoolHost.dispose();
            const asFile = (blob, name) => (typeof File === "function" ? new File([blob], name) : blob);
            outputFile = asFile(geometryHandle.toBlob(), outputName);
            outputAttributes = asFile(attributesHandle.toBlob(), outputAttributesName);
        } else {
            // Scratch zones go first: removing them releases quota before the output is handed over.
            closeAll(zoneHandles);
            spoolHost.dispose();
            await removeWithRetry(directory, zoneNames).catch(() => {});
            closeAll([geometryHandle, attributesHandle]);
            outputFile = await files[0].getFile();
            outputAttributes = await files[1].getFile();
        }
        self.postMessage({
            type: "complete",
            file: outputFile,
            attributesFile: outputAttributes,
            outputName,
            outputAttributesName,
            points: summary.pointCount,
            blocks: summary.blockCount,
            spool: summary.spool,
            blockWorkers: workersUsed,
            timings: { totalMs: Math.round(performance.now() - startedAt) },
        });
    } catch (error) {
        // The handles are released before the (awaited) quota text is built, as before the pool existed.
        await cleanup(session, async () => {
            const message = error?.name === "QuotaExceededError"
                ? await quotaMessage(estimate)
                : error instanceof Error ? error.message : String(error);
            self.postMessage(error?.name === "AbortError"
                ? { type: "cancelled", message }
                : { type: "error", message });
        });
    }
}
