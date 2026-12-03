"""Convert the repository sample with 1 and 2 block workers in Chromium and compare the outputs.

    python3 examples/web-host/tests/browser/block-pool.run.py

Needs Playwright for Python (`pip install playwright`) and fresh bindings in `pkg/`
(`scripts/build-wasm-bindings.sh`). Drives the demo page (the Convert panel), from a local HTTP
server (`examples/web-host/index.html`) and from the packaged `file://` build (`package-local.py`
into a temporary folder), with `blockWorkers` 1 and 2. Prints one SHA-256 per run and checks that
the four `.oct` (and the four `.octattrs`) are non-empty and identical and that the pool really ran
(Playwright counts the converter worker and its nested block workers, and the page shows the worker
count the pool reports, which must equal the requested one: a silent fallback to one worker fails).
A `pageerror` fails the run. Then cancels a conversion with 2 block
workers over HTTP and checks that no `.partial` file remains in OPFS (polled for up to 20 s: the host
removes them after the worker's file handles are released). Every wait has a timeout.
Exit code: 0 all checks pass; 1 a check failed; 2 Chromium could not be launched.
`BLOCK_POOL_CHROMIUM` overrides the browser executable; `BLOCK_POOL_INPUT` the LAS/LAZ to convert.
"""
import functools
import hashlib
import http.server
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[4]
INPUT = Path(os.environ.get("BLOCK_POOL_INPUT") or ROOT / "data" / "samples" / "fs_e432_n4002_18.las")
CHROMIUM = os.environ.get("BLOCK_POOL_CHROMIUM")
TIMEOUT_MS = 180_000
CANCEL_TIMEOUT_MS = 60_000
PARTIALS_TIMEOUT_S = 20
PAGE_ERRORS = []
# The sample converts in under a second; the cancel run uses this many copies of its points.
CANCEL_COPIES = 40

LIST_PARTIALS = """async () => {
    const found = [];
    const walk = async (directory, prefix) => {
        for await (const [name, handle] of directory.entries()) {
            if (handle.kind === "directory") await walk(handle, prefix + name + "/");
            else if (name.endsWith(".partial")) found.push(prefix + name);
        }
    };
    await walk(await navigator.storage.getDirectory(), "");
    return found;
}"""


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def repeated_las(source, target, times):
    """A longer LAS 1.x (legacy header) made of `times` copies of the points of `source`."""
    data = source.read_bytes()
    offset, = struct.unpack_from("<I", data, 96)
    count, = struct.unpack_from("<I", data, 107)
    returns = struct.unpack_from("<5I", data, 111)
    header = bytearray(data[:offset])
    struct.pack_into("<I", header, 107, count * times)
    struct.pack_into("<5I", header, 111, *(n * times for n in returns))
    target.write_bytes(bytes(header) + data[offset:] * times)
    return target


def open_page(browser, url, blockWorkers, workdir, source=None):
    page = browser.new_page(accept_downloads=True)
    page.set_default_timeout(TIMEOUT_MS)
    page.on("pageerror", lambda error: (print(f"pageerror: {error}", file=sys.stderr), PAGE_ERRORS.append(str(error))))
    page.goto(url)
    page.set_input_files("#convert-file", str(source or INPUT))
    page.evaluate("document.getElementById('convert-options').open = true")
    page.fill("#opt-block-workers", str(blockWorkers))
    return page


def convert(browser, label, url, blockWorkers, workdir):
    page = open_page(browser, url, blockWorkers, workdir)
    spawned = []
    page.on("worker", lambda worker: spawned.append(worker.url))
    page.click("#convert-start", timeout=TIMEOUT_MS)
    # A failed conversion shows an error notice and re-enables the button: stop there, not at the timeout.
    page.wait_for_function(
        "!document.getElementById('convert-download').hidden || !document.getElementById('convert-start').disabled",
        timeout=TIMEOUT_MS,
    )
    if page.is_hidden("#convert-download"):
        raise RuntimeError(f"{label} blockWorkers={blockWorkers}: {page.inner_text('#convert-result')}")
    result = page.inner_text("#convert-result")
    details = page.inner_text("#convert-details")
    reported = re.search(r"Block workers: (\d+)", details)
    warning = page.inner_text("#convert-warning") if page.is_visible("#convert-warning") else ""
    saved = {}
    for kind, button in (("oct", "#convert-download"), ("octattrs", "#convert-download-attributes")):
        with page.expect_download(timeout=TIMEOUT_MS) as download:
            page.click(button)
        target = Path(workdir) / f"{label}-{blockWorkers}.{kind}"
        download.value.save_as(target)
        saved[kind] = sha256(target)
        saved[kind + "Size"] = target.stat().st_size
    page.close()
    entry = {"run": f"{label} blockWorkers={blockWorkers}", "oct": saved["oct"], "octattrs": saved["octattrs"],
             "octSize": saved["octSize"], "octattrsSize": saved["octattrsSize"],
             "result": result, "warning": warning, "workersSpawned": len(spawned),
             "workersReported": int(reported[1]) if reported else None}
    print(json.dumps(entry))
    return entry


def cancel_check(browser, url, source):
    """Cancel while the pool writes; the page must report a cancel and OPFS must hold no partials."""
    page = open_page(browser, url, 2, None, source)
    page.set_default_timeout(CANCEL_TIMEOUT_MS)
    # Cancel from inside the page (faster than a Playwright click) at the first "Writing blocks" status, which is posted once the block pool runs.
    page.evaluate("""() => {
        const status = document.getElementById("convert-status");
        new MutationObserver((_, observer) => {
            if (!/writing/i.test(status.textContent)) return;
            observer.disconnect();
            document.getElementById("convert-cancel").click();
        }).observe(status, { childList: true, characterData: true, subtree: true });
    }""")
    page.click("#convert-start")
    page.wait_for_function("!document.getElementById('convert-start').disabled", timeout=CANCEL_TIMEOUT_MS)
    notice = page.inner_text("#convert-result")
    # The host removes the files after terminating the worker; Chrome releases its handles a while later.
    deadline = time.monotonic() + PARTIALS_TIMEOUT_S
    partials = page.evaluate(LIST_PARTIALS)
    while partials and time.monotonic() < deadline:
        page.wait_for_timeout(250)
        partials = page.evaluate(LIST_PARTIALS)
    page.close()
    print(json.dumps({"run": "cancel blockWorkers=2 (http)", "notice": notice, "partials": partials}))
    return notice, partials


def main():
    if not INPUT.is_file():
        print(f"input not found: {INPUT}", file=sys.stderr)
        sys.exit(2)

    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    failures = []
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(ROOT)))
    try:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        http_url = f"http://127.0.0.1:{server.server_port}/examples/web-host/index.html"
        run_all(http_url, failures)
    finally:
        server.shutdown()
        server.server_close()
    print("FAIL: " + "; ".join(failures) if failures else "PASS: four identical non-empty outputs, 1 and 2 workers reported, no partials after cancel")
    sys.exit(1 if failures else 0)


def run_all(http_url, failures):
    with tempfile.TemporaryDirectory() as directory, sync_playwright() as p:
        package = Path(directory) / "package"
        subprocess.run([sys.executable, str(ROOT / "examples/web-host/package-local.py"), "--output", str(package)],
                       check=True, stdout=subprocess.DEVNULL, timeout=120)
        file_url = (package / "index.html").as_uri()
        try:
            browser = p.chromium.launch(executable_path=CHROMIUM)
        except Exception as error:  # noqa: BLE001
            print(json.dumps({"browser": "chromium", "status": "not run", "error": str(error)}))
            sys.exit(2)
        try:
            print(json.dumps({"browser": "chromium", "version": browser.version, "input": INPUT.name}))
            runs = []
            for label, url in (("http", http_url), ("file", file_url)):
                for workers in (1, 2):
                    runs.append(convert(browser, label, url, workers, directory))
            for kind in ("oct", "octattrs"):
                digests = {run[kind] for run in runs}
                if len(digests) != 1:
                    failures.append(f"{kind} outputs differ: {sorted(digests)}")
            for run, workers in zip(runs, (1, 2, 1, 2)):
                for kind in ("oct", "octattrs"):
                    if run[kind + "Size"] <= 0:
                        failures.append(f"{run['run']}: empty .{kind}")
                if run["workersReported"] != workers:
                    failures.append(f"{run['run']}: pool reported {run['workersReported']} workers, requested {workers}")
                # The converter worker plus its block workers (none for 1: the single-call path).
                expected = 1 if workers == 1 else 1 + workers
                if run["workersSpawned"] != expected:
                    failures.append(f"{run['run']}: {run['workersSpawned']} workers spawned, expected {expected}")
                # A pool that fell back to one worker would pass the SHA check without testing anything.
                if "workers" in run["warning"].lower():
                    failures.append(f"{run['run']}: {run['warning']}")
            notice, partials = cancel_check(browser, http_url, repeated_las(INPUT, Path(directory) / 'long.las', CANCEL_COPIES))
            if partials:
                failures.append(f"partial files left after cancel: {partials}")
            if "cancel" not in notice.lower():
                failures.append(f"no cancel notice: {notice!r}")
            if PAGE_ERRORS:
                failures.append(f"page errors: {PAGE_ERRORS}")
        finally:
            browser.close()


main()
