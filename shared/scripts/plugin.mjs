// The plugin the scripts beside this file work on: the one whose directory,
// such as plugins/codex, they run in.

import { existsSync, readdirSync, readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

// The package directory is the one with a plugin.json; its name is the plugin's ID.
const packages = readdirSync(".").filter((name) => existsSync(join(name, "plugin.json")));
if (packages.length !== 1) {
  console.error(`✗ ${resolve(".")} holds ${packages.length} packages, not one: run this in a plugin's directory, such as plugins/codex`);
  process.exit(1);
}

/** The plugin's ID, which is also the package directory. */
export const id = packages[0];
/** `plugin.json` as it is written. */
export const source = readFileSync(join(id, "plugin.json"), "utf8");
export const manifest = JSON.parse(source);
/** The directory under plugins/. The archives and the release tags start with it. */
export const directory = basename(resolve("."));
/** The archive of a platform, for the version in `plugin.json`. */
export const archive = (platform) => `${directory}-${manifest.version}-${platform}.zip`;
