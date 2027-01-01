// Exercise the shipped binary without the Unix shebangs used by the CLI fixtures.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

const experimental = { litheFunctions: { versions: [0] }, litheLogging: { versions: [0] } };
const requests = [
  { id: 1, method: "initialize", params: { capabilities: { experimental } } },
  { method: "initialized", params: {} },
  { id: 2, method: "shutdown", params: null },
  { method: "exit", params: {} },
];
const input = requests.map(request => {
  const body = JSON.stringify({ jsonrpc: "2.0", ...request });
  return `Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`;
}).join("");
let output = execFileSync(resolve(process.argv[2]), { input, timeout: 15_000, killSignal: "SIGKILL" });
const replies = new Map();
while (output.length) {
  const end = output.indexOf("\r\n\r\n");
  assert.ok(end > 0, "missing RPC header");
  const header = output.toString("ascii", 0, end);
  const length = Number(/^Content-Length: (\d+)$/im.exec(header)?.[1]);
  assert.ok(length > 0 && length <= output.length - end - 4, header);
  const message = JSON.parse(output.toString("utf8", end + 4, end + 4 + length));
  replies.set(message.id, message);
  output = output.subarray(end + 4 + length);
}
assert.ifError(replies.get(1)?.error);
assert.equal(replies.get(1).result.capabilities.experimental.litheFunctions.version, 0);
assert.equal(replies.get(2)?.result, null);
