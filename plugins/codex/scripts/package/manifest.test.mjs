// Checks plugin.json Windows layouts and shared npm definition invariants without requiring dist/ archives.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const codexManifest = JSON.parse(
  readFileSync(resolve("io.github.lithe-idea.codex/plugin.json"), "utf8"),
);
const claudeManifest = JSON.parse(
  readFileSync(resolve("../claude-code/io.github.lithe-idea.claude-code/plugin.json"), "utf8"),
);

test("codex declares Windows layouts and shared npm definition identical to claude-code", () => {
  assert.ok(codexManifest.requiresTools.includes("npm"));
  const codexTool = codexManifest.toolDefinitions.find((t) => t.id === "io.github.lithe-idea.codex:codex");
  assert.ok(codexTool.executableLayouts.some((l) => l.path === "codex.cmd" && l.platforms?.includes("windows")));

  const npmFromCodex = codexManifest.toolDefinitions.find((t) => t.id === "npm");
  const npmFromClaude = claudeManifest.toolDefinitions.find((t) => t.id === "npm");
  assert.ok(npmFromCodex, "codex must define shared npm");
  assert.ok(npmFromClaude, "claude-code must define shared npm");
  assert.ok(npmFromCodex.executableLayouts.some((l) => l.path === "npm.cmd" && l.platforms?.includes("windows")));
  assert.deepStrictEqual(npmFromCodex, npmFromClaude);
  assert.equal(codexManifest.commandInstallers[0].tool, "npm");
});
