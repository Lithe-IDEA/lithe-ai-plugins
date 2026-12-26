// Checks plugin.json's tool and terminal without requiring dist/ archives.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const id = "io.github.lithe-idea.magpie";
const source = JSON.parse(readFileSync(`${id}/plugin.json`, "utf8"));

test("Magpie launches the installed CLI in TUI mode on each platform", () => {
  const agent = source.pluginExtensions.extensions[0].data.agents.find((entry) => entry.id === "magpie");
  assert.equal(agent.tool, `${id}:magpie`);
  assert.ok(source.requiresTools.includes(agent.tool));
  assert.deepEqual(agent.terminal.arguments, ["tui"]);
  const tool = source.toolDefinitions.find((entry) => entry.id === agent.tool);
  for (const [platform, path] of [["macos", "bin/magpie"], ["windows", "bin/magpie.exe"]]) {
    assert.ok(tool.executableLayouts.some((layout) => layout.path === path && layout.platforms.includes(platform)), platform);
  }
});
