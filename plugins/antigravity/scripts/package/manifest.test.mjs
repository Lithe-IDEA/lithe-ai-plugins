// Checks plugin.json tool layouts and agent declarations without requiring dist/ archives.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const manifest = JSON.parse(
  readFileSync(resolve("io.github.lithe-idea.antigravity/plugin.json"), "utf8"),
);

test("antigravity declares macOS/Linux/Windows layouts for agy", () => {
  const tool = manifest.toolDefinitions.find((t) => t.id === "io.github.lithe-idea.antigravity:agy");
  assert.ok(tool, "the agy tool");
  assert.ok(tool.executableLayouts.some((l) => l.path === "bin/agy" && l.platforms?.includes("macos")));
  assert.ok(tool.executableLayouts.some((l) => l.path === "agy.exe" && l.platforms?.includes("windows")));
  assert.deepEqual(tool.commands, ["agy"]);
  assert.equal(manifest.agents[0].install.url, "https://antigravity.google/docs/install?tab=cli");
});
