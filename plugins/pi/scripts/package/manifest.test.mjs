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

  // Windows tries layouts in order and runs the first that exists. pi.cmd and pi.exe
  // run; the JavaScript entry point cannot start without an interpreter. The bare "pi"
  // layout is the shell shim npm and pi's own installer put on PATH, which maps back
  // to the home that holds the runnable shims.
  const windowsLayouts = tool.executableLayouts
    .filter((l) => l.platforms?.includes("windows"))
    .map((l) => l.path);
  assert.ok(windowsLayouts.includes("pi"));
  assert.ok(
    windowsLayouts.indexOf("pi.cmd") <
      windowsLayouts.indexOf("node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"),
  );

  const npm = manifest.toolDefinitions.find((t) => t.id === "npm");
  assert.ok(npm, "the shared npm tool");
  assert.ok(npm.executableLayouts.some((l) => l.path === "npm.cmd" && l.platforms?.includes("windows")));
  assert.equal(manifest.commandInstallers[0].tool, "npm");
  assert.ok(manifest.commandInstallers[0].arguments.includes("--ignore-scripts"));
  assert.ok(manifest.commandInstallers[0].arguments.includes("@earendil-works/pi-coding-agent"));
});
