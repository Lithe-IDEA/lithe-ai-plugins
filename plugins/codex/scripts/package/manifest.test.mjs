// Checks plugin.json Windows layouts without requiring dist/ archives.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const codexManifest = JSON.parse(
  readFileSync(resolve("io.github.lithe-idea.codex/plugin.json"), "utf8"),
);
const { agents } = codexManifest.pluginExtensions.extensions[0].data;

test("the session source declares a positive parser version", () => {
  const source = agents.flatMap((agent) => agent.sessionSources ?? []).find((entry) => entry.id === "sessions");
  assert.ok(Number.isInteger(source?.parserVersion) && source.parserVersion > 0);
});

test("codex declares Windows layouts", () => {
  const codexTool = codexManifest.toolDefinitions.find((t) => t.id === "io.github.lithe-idea.codex:codex");
  assert.ok(codexTool.executableLayouts.some((l) => l.path === "codex.cmd" && l.platforms?.includes("windows")));
  // npm's global directories are scanned, so codex.cmd is found when PATH does not carry them.
  assert.ok(
    codexTool.discovery.some(
      (d) =>
        d.root.kind === "environment" &&
        d.root.variable === "APPDATA" &&
        d.pattern === "npm" &&
        d.platforms?.length === 1 &&
        d.platforms[0] === "windows",
    ),
  );
  assert.ok(codexTool.discovery.some((d) => d.root.kind === "home" && d.pattern === ".npm-global" && !d.platforms));
});
