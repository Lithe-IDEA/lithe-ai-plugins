// Checks plugin.json Windows layouts and the npm installer without requiring dist/ archives.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const manifest = JSON.parse(
  readFileSync(resolve("io.github.lithe-idea.pi/plugin.json"), "utf8"),
);

test("pi declares Windows layouts, its tool and a shared npm installer", () => {
  assert.ok(manifest.requiresTools.includes("npm"));
  const tool = manifest.toolDefinitions.find((t) => t.id === "io.github.lithe-idea.pi:pi");
  assert.ok(tool, "the pi tool");
  assert.ok(tool.executableLayouts.some((l) => l.path === "pi.cmd" && l.platforms?.includes("windows")));
  assert.ok(tool.executableLayouts.some((l) => l.path === "bin/pi" && l.platforms?.includes("macos")));
  assert.ok(tool.executableLayouts.some((l) => l.path.includes("@earendil-works/pi-coding-agent") && l.platforms?.includes("macos")));
  assert.deepEqual(tool.commands, ["pi"]);

  const npm = manifest.toolDefinitions.find((t) => t.id === "npm");
  assert.ok(npm, "the shared npm tool");
  assert.ok(npm.executableLayouts.some((l) => l.path === "npm.cmd" && l.platforms?.includes("windows")));
  assert.equal(manifest.commandInstallers[0].tool, "npm");
  assert.ok(manifest.commandInstallers[0].arguments.includes("--ignore-scripts"));
  assert.ok(manifest.commandInstallers[0].arguments.includes("@earendil-works/pi-coding-agent"));
});
