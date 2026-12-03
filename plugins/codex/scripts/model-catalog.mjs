#!/usr/bin/env node
// Writes backend/src/model-catalog.json, the plugin's snapshot of the models
// Codex offers, from the catalog an installed Codex carries. It never goes
// online:
//
//   codex debug models --bundled > bundled.json
//   node scripts/model-catalog.mjs "$(codex --version)" bundled.json
//
// Only the models Codex lists in its picker (`visibility: "list"`) and the
// fields the backend reads are kept, in Codex's own field names, so the
// backend reads the snapshot and Codex's models_cache.json the same way.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const [versionText, input] = process.argv.slice(2);
const version = /(\d+\.\d+\.\d+)/.exec(versionText ?? "")?.[1];
if (!version || !input) {
  console.error('usage: node scripts/model-catalog.mjs "$(codex --version)" bundled.json');
  process.exit(2);
}

const bundled = JSON.parse(readFileSync(input, "utf8"));
if (!Array.isArray(bundled.models)) {
  console.error(`${input} has no models array: is it the output of codex debug models --bundled?`);
  process.exit(1);
}

const kept = (object, keys) =>
  Object.fromEntries(keys.filter((key) => object[key] != null).map((key) => [key, object[key]]));

const models = bundled.models
  .filter((model) => model.visibility === "list")
  .map((model) => ({
    ...kept(model, [
      "slug",
      "display_name",
      "description",
      "visibility",
      "priority",
      "default_reasoning_level",
    ]),
    supported_reasoning_levels: (model.supported_reasoning_levels ?? []).map((level) =>
      kept(level, ["effort"]),
    ),
    ...kept(model, ["context_window"]),
    service_tiers: (model.service_tiers ?? []).map((tier) => kept(tier, ["id", "name"])),
    ...kept(model, ["default_service_tier"]),
  }));

const output = join(dirname(fileURLToPath(import.meta.url)), "../backend/src/model-catalog.json");
writeFileSync(output, `${JSON.stringify({ client_version: version, models }, null, 2)}\n`);
console.log(`${models.length} models of Codex ${version} written to ${output}`);
