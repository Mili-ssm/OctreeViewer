"""Run nested-worker.html in Chromium and Firefox with Playwright (Python) and print JSON.

    python3 examples/web-host/tests/browser/nested-worker.run.py [chromium|firefox ...]

Needs Playwright for Python (`pip install playwright`). Serves this folder over HTTP on a free
port; Chromium also opens the page from file:// (the packaged build's origin), reported as
`classicBlobFile`. Exit code: 0 all answers yes; 1 a browser gave a "no" or a malformed result;
2 Chromium (the gate) could not be launched, or no browser ran. A Firefox that cannot launch is
"not run" and does not fail the run while Chromium ran.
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


CHECKS = ("nestedWorker", "moduleTransfer", "bufferTransfer")


def verdict(name, flavour, answers):
    """Print a message and return False when `answers` is malformed or has a "no"."""
    if not isinstance(answers, dict) or any(not isinstance(answers.get(k), bool) for k in CHECKS):
        print(f"{name}/{flavour}: malformed result: {json.dumps(answers)}", file=sys.stderr)
        return False
    no = [k for k in CHECKS if not answers[k]]
    if no:
        print(f"{name}/{flavour}: no for {', '.join(no)}: {answers.get('error')}", file=sys.stderr)
    return not no


def main():
    names = sys.argv[1:] or ["chromium", "firefox"]

    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    handler = functools.partial(Quiet, directory=str(HERE))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    http_url = f"http://127.0.0.1:{server.server_port}/nested-worker.html"
    file_url = (HERE / "nested-worker.html").as_uri()
    failed = False
    ran = []
    gate_missing = False
    with sync_playwright() as p:
        for name in names:
            try:
                browser = getattr(p, name).launch(executable_path=EXECUTABLES.get(name))
            except Exception as error:  # noqa: BLE001
                print(json.dumps({"browser": name, "status": "not run", "error": str(error)}))
                gate_missing |= name == "chromium"
                continue
            try:
                try:
                    pages = [("", http_url, ("module", "classicBlob"))]
                    if name == "chromium":
                        pages.append(("File", file_url, ("classicBlob",)))
                    entry = {"browser": name, "version": browser.version}
                    answers = {}
                    for suffix, url, flavours in pages:
                        page = browser.new_page()
                        page.goto(url)
                        result = page.evaluate("window.nestedWorkerResults")
                        if not isinstance(result, dict):
                            result = {}
                        entry.setdefault("userAgent", result.get("userAgent"))
                        for flavour in flavours:
                            key = flavour + suffix
                            entry[key] = answers[key] = result.get(flavour, {"error": result.get("error")})
                        page.close()
                except Exception as error:  # noqa: BLE001
                    print(json.dumps({"browser": name, "status": "not run", "error": str(error)}))
                    gate_missing |= name == "chromium"
                    continue
                ran.append(name)
                print(json.dumps(entry, indent=2))
                for key, value in answers.items():
                    failed |= not verdict(name, key, value)
            finally:
                browser.close()
    server.shutdown()
    sys.exit(2 if gate_missing or not ran else 1 if failed else 0)


main()
