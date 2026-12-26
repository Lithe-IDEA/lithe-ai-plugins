// Checks plugin.json Windows layouts and shared npm definition invariants without requiring dist/ archives.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const claudeManifest = JSON.parse(
  readFileSync(resolve("io.github.lithe-idea.claude-code/plugin.json"), "utf8"),
);
const codexManifest = JSON.parse(
  readFileSync(resolve("../codex/io.github.lithe-idea.codex/plugin.json"), "utf8"),
);

test("the session source declares a positive parser version", () => {
  const source = claudeManifest.pluginExtensions.extensions[0].data.agents.flatMap((agent) => agent.sessionSources ?? []).find((entry) => entry.id === "projects");
  assert.ok(Number.isInteger(source?.parserVersion) && source.parserVersion > 0);
});

test("claude-code declares Windows layouts and shared npm definition identical to codex", () => {
  assert.ok(claudeManifest.requiresTools.includes("npm"));
  const claudeTool = claudeManifest.toolDefinitions.find((t) => t.id === "io.github.lithe-idea.claude-code:claude");
  assert.ok(claudeTool.executableLayouts.some((l) => l.path === "claude.cmd" && l.platforms?.includes("windows")));
  // npm's global directories are scanned, so claude.cmd is found when PATH does not carry them.
  assert.ok(
    claudeTool.discovery.some(
      (d) =>
        d.root.kind === "environment" &&
        d.root.variable === "APPDATA" &&
        d.pattern === "npm" &&
        d.platforms?.length === 1 &&
        d.platforms[0] === "windows",
    ),
  );
  assert.ok(claudeTool.discovery.some((d) => d.root.kind === "home" && d.pattern === ".npm-global" && !d.platforms));

  const npmFromClaude = claudeManifest.toolDefinitions.find((t) => t.id === "npm");
  const npmFromCodex = codexManifest.toolDefinitions.find((t) => t.id === "npm");
  assert.ok(npmFromClaude, "claude-code must define shared npm");
  assert.ok(npmFromCodex, "codex must define shared npm");
  assert.ok(npmFromClaude.executableLayouts.some((l) => l.path === "npm.cmd" && l.platforms?.includes("windows")));
  assert.deepStrictEqual(npmFromClaude, npmFromCodex);
  assert.equal(claudeManifest.commandInstallers[0].tool, "npm");
});
