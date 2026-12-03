// --import preload: records every worker "result" message's memoryBytes (per worker thread) to $HOOK_OUT.
import { Worker } from "node:worker_threads";
import { appendFileSync } from "node:fs";
const out = process.env.HOOK_OUT;
const emit = Worker.prototype.emit;
Worker.prototype.emit = function (type, message) {
  if (type === "message" && message?.type === "result" && message.memoryBytes)
    appendFileSync(out, JSON.stringify({ w: this.threadId, i: message.index, m: message.memoryBytes, n: message.bytes?.length }) + "\n");
  return emit.apply(this, arguments);
};
