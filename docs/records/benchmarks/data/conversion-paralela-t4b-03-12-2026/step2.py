"""One Belvedere conversion in Chromium (OPFS) with N block workers; PSS of the browser processes sampled every 0.5 s.

    python3 step2.py LABEL N OUTDIR

Per run writes OUTDIR/LABEL.json: stage timings from the converter worker's messages (page clock), sampled PSS
(renderer = the page + its dedicated and nested workers; total = every Chromium process), the Chromium version,
SHA-256 of both outputs. Adapted from examples/web-host/tests/browser/block-pool.run.py. Every wait has a timeout.
"""
import functools, hashlib, http.server, json, os, re, sys, threading, time
from pathlib import Path
from playwright.sync_api import sync_playwright

ROOT = Path("/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree-fase-a")
INPUT = "/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree_viewer_v3/data/datasets/belv_2009_digital-aerial_pcd_copc.laz"
TIMEOUT_MS = 20 * 60_000
label, workers, outdir = sys.argv[1], int(sys.argv[2]), Path(sys.argv[3])

INIT = """
window.__msgs = [];
const add = Worker.prototype.addEventListener;
Worker.prototype.addEventListener = function (type, listener, ...rest) {
  if (type !== "message") return add.call(this, type, listener, ...rest);
  return add.call(this, type, (event) => {
    const d = event.data || {};
    if (d.type === "progress" || d.type === "complete" || d.type === "warning" || d.type === "status" || d.type === "error")
      window.__msgs.push({ t: performance.now(), type: d.type, stage: d.stage, processed: d.processedPoints, message: d.message });
    return listener(event);
  }, ...rest);
};
"""

def descendants(root_pid):
    kids = {}
    for p in os.listdir("/proc"):
        if p.isdigit():
            try:
                stat = Path(f"/proc/{p}/stat").read_text()
                ppid = int(stat[stat.rindex(")") + 2:].split()[1])
                kids.setdefault(ppid, []).append(int(p))
            except OSError:
                pass
    out, todo = [], [root_pid]
    while todo:
        for c in kids.get(todo.pop(), []):
            out.append(c); todo.append(c)
    return out

def classify(pid):
    try:
        cmd = Path(f"/proc/{pid}/cmdline").read_bytes().decode(errors="replace").split("\0")
        if any("playwright/driver" in c or c.endswith("/node") for c in cmd[:1]): return None
        m = re.search(r"--type=(\S+)", " ".join(cmd))
        if not any("chrom" in c for c in cmd[:1]): return None
        return m[1] if m else "browser"
    except OSError:
        return None

def pss(pid):
    try:
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
            if line.startswith("Pss:"): return int(line.split()[1]) * 1024
    except OSError:
        pass
    return 0

samples, stop = [], threading.Event()
def sampler(t0):
    while not stop.is_set():
        by = {}
        for pid in descendants(os.getpid()):
            kind = classify(pid)
            if kind: by[kind] = by.get(kind, 0) + pss(pid)
        samples.append({"t": round(time.monotonic() - t0, 2), **by, "total": sum(by.values())})
        stop.wait(0.5)

class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a): pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(ROOT)))
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{server.server_port}/examples/web-host/index.html"

result = {"label": label, "blockWorkers": workers, "load_start": open("/proc/loadavg").read().split()[:3]}
with sync_playwright() as p:
    browser = p.chromium.launch()
    result["chromium"] = browser.version
    page = browser.new_page(accept_downloads=True)
    page.set_default_timeout(TIMEOUT_MS)
    page.add_init_script(INIT)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.goto(url)
    page.set_input_files("#convert-file", INPUT)
    page.evaluate("document.getElementById('convert-options').open = true")
    page.fill("#opt-block-workers", str(workers))
    t0 = time.monotonic()
    threading.Thread(target=sampler, args=(t0,), daemon=True).start()
    time.sleep(1.0)  # a baseline of idle samples before the start
    t_click = page.evaluate("performance.now()")
    page.click("#convert-start")
    page.wait_for_function(
        "!document.getElementById('convert-download').hidden || !document.getElementById('convert-start').disabled",
        timeout=TIMEOUT_MS, polling=500)
    t_done_wall = time.monotonic() - t0
    time.sleep(1.0)
    stop.set()
    result["load_end"] = open("/proc/loadavg").read().split()[:3]
    ok = page.is_visible("#convert-download")
    result["ok"] = ok
    result["resultText"] = page.inner_text("#convert-result")
    result["details"] = page.inner_text("#convert-details") if page.is_visible("#convert-details") else ""
    msgs = page.evaluate("window.__msgs")
    result["pageerrors"] = errors
    # stage timings: first message of each stage to the next one; the last to "complete"
    stages, last = [], None
    for m in msgs:
        if m["type"] == "progress" and m["stage"] != last:
            stages.append({"stage": m["stage"], "startMs": m["t"] - t_click}); last = m["stage"]
    done = [m for m in msgs if m["type"] == "complete"]
    end = (done[0]["t"] - t_click) if done else None
    for i, s in enumerate(stages):
        nxt = stages[i + 1]["startMs"] if i + 1 < len(stages) else end
        s["ms"] = round(nxt - s["startMs"], 1) if nxt is not None else None
    result["stages"] = stages
    result["totalMs"] = round(end, 1) if end else None
    result["warnings"] = [m["message"] for m in msgs if m["type"] in ("warning", "error")]
    result["samples"] = samples
    if ok:
        dl = Path.home() / ".cache" / f"t4b-dl-{label}"
        dl.mkdir(parents=True, exist_ok=True)
        for kind, button in (("oct", "#convert-download"), ("octattrs", "#convert-download-attributes")):
            with page.expect_download(timeout=TIMEOUT_MS) as d:
                page.click(button)
            target = dl / f"o.{kind}"
            d.value.save_as(target)
            h = hashlib.sha256()
            with open(target, "rb") as f:
                for chunk in iter(lambda: f.read(1 << 22), b""): h.update(chunk)
            result[kind + "Sha256"] = h.hexdigest()
            target.unlink()
        dl.rmdir()
    browser.close()
server.shutdown()
(outdir / f"{label}.json").write_text(json.dumps(result))
print(json.dumps({k: v for k, v in result.items() if k != "samples"}))
