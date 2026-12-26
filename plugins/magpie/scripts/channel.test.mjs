import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { checkAdapter } from "../../../shared/testing/channel.mjs";

checkAdapter({
  history: async (call, cwd) => {
    const source = { agentID: "magpie", sourceID: "usage" };
    const path = join(cwd, "usage.jsonl");
    const ledger = JSON.stringify({
      agent: "codex", session: "abc", t: "2026-01-01T00:00:00Z",
      in: 20, out: 13, served: "local", body: "private-text",
    }) + "\n";
    writeFileSync(path, ledger);
    const page = await call("magpie.sessions.convert", { ...source, paths: [path], known: {} });
    const { content } = page.result.files[0];
    assert.ok(!content.includes("private-text"));
    let offset = 0;
    const lines = content.trimEnd().split("\n").map(text => {
      const line = { offset, length: Buffer.byteLength(text) + 1, text };
      offset += line.length;
      return line;
    });
    const scan = await call("magpie.sessions.scan", { ...source, lines });
    assert.equal(scan.result.sessions[0].sessionID, "gateway:codex:abc");
    assert.equal(scan.result.calls[0].tokens.input, 20);
    const result = await call("magpie.sessions.read", {
      ...source, mode: "titles", items: [{ lines: [lines[0].text] }],
    });
    assert.deepEqual(result.result, { items: [{ title: "Magpie · codex:abc" }] });
    assert.equal(readFileSync(path, "utf8"), ledger);
  },
});
