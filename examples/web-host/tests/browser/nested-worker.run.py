"""Run nested-worker.html in Chrome and Firefox with Playwright (Python) and print JSON.

    python3 examples/web-host/tests/browser/nested-worker.run.py [chromium|firefox ...]

Serves this folder over HTTP on a free port. A browser that cannot launch is reported as
"not run" with the error; the exit code is 1 if any browser that ran gave a "no".
"""
import functools
import http.server
import json
import os
import sys
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
# Optional override, e.g. NESTED_WORKER_FIREFOX=/path/to/firefox when Playwright's revision is not installed.
EXECUTABLES = {"chromium": os.environ.get("NESTED_WORKER_CHROMIUM"), "firefox": os.environ.get("NESTED_WORKER_FIREFOX")}


def main():
    names = sys.argv[1:] or ["chromium", "firefox"]
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    handler = functools.partial(Quiet, directory=str(HERE))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/nested-worker.html"
    failed = False
    with sync_playwright() as p:
        for name in names:
            try:
                browser = getattr(p, name).launch(executable_path=EXECUTABLES.get(name))
            except Exception as error:  # noqa: BLE001
                print(json.dumps({"browser": name, "status": "not run", "error": str(error)}))
                continue
            try:
                try:
                    page = browser.new_page()
                except Exception as error:  # noqa: BLE001
                    print(json.dumps({"browser": name, "status": "not run", "error": str(error)}))
                    continue
                page.goto(url)
                result = page.evaluate("window.nestedWorkerResults")
                print(json.dumps({"browser": name, "version": browser.version, **result}, indent=2))
                for flavour in ("module", "classicBlob"):
                    failed |= not all(result[flavour][k] for k in ("nestedWorker", "moduleTransfer", "bufferTransfer"))
            finally:
                browser.close()
    server.shutdown()
    sys.exit(1 if failed else 0)


main()
