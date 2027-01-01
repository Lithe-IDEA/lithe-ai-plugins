#!/usr/bin/env node
// Builds a plugin's backend, the Rust program in its backend/, for one platform
// into .artifacts/backend-<platform>/, where package.mjs takes it from:
//
//   darwin          backend, a universal binary of aarch64- and x86_64-apple-darwin
//                   joined with lipo and signed ad hoc, which Apple Silicon needs
//                   to run it. Built on macOS or Linux.
//   windows-x64     backend.exe for x86_64-pc-windows-msvc.
//   windows-arm64   backend.exe for aarch64-pc-windows-msvc.
//
// Next to the program it writes THIRD_PARTY_LICENSES.txt: every crate linked
// into that platform's build, its license, and the license files it ships, read
// from `cargo metadata`; crates only the tests use are left out. The targets
// must be installed (`rustup target add`).
//
// Linux hosts use cargo-xwin and LLVM for both MSVC targets. Windows hosts
// use the native toolchain. Linux uses cargo-zigbuild and rcodesign for Darwin.
//
// Usage, in the plugin's directory:
//   node ../../shared/scripts/build-backend.mjs <darwin|windows-x64|windows-arm64>

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { manifest } from "./plugin.mjs";

const PLATFORMS = {
  darwin: { host: "darwin", targets: ["aarch64-apple-darwin", "x86_64-apple-darwin"], program: "backend" },
  "windows-x64": { host: "win32", targets: ["x86_64-pc-windows-msvc"], program: "backend.exe" },
  "windows-arm64": { host: "win32", targets: ["aarch64-pc-windows-msvc"], program: "backend.exe" },
};
const BACKEND = resolve("backend");
const CARGO_TIMEOUT_MS = 20 * 60_000;

const platform = process.argv[2];
const spec = PLATFORMS[platform];
if (!Object.hasOwn(PLATFORMS, platform)) {
  console.error(`usage: node ../../shared/scripts/build-backend.mjs <${Object.keys(PLATFORMS).join("|")}>`);
  process.exit(2);
}
const useXwin = process.platform === "linux" && spec.host === "win32";
const useZig = process.platform === "linux" && platform === "darwin";
if (process.platform !== spec.host && !useXwin && !useZig) {
  console.error(`✗ ${platform} builds on ${spec.host}, this is ${process.platform}`);
  process.exit(1);
}

const output = resolve(".artifacts", `backend-${platform}`);
rmSync(output, { recursive: true, force: true });
mkdirSync(output, { recursive: true });

// universal2 builds both slices. Reserve space for the x86_64 signature command.
const targets = useZig ? ["universal2-apple-darwin"] : spec.targets;
const build = useZig ? ["zigbuild"] : useXwin ? ["xwin", "build"] : ["build"];
if (useZig) {
  process.env.MACOSX_DEPLOYMENT_TARGET ??= "11.0";
  process.env.RUSTFLAGS = [process.env.RUSTFLAGS, "-C link-arg=-Wl,-headerpad,0x1000", "-Lframework=../../../shared/darwin"].filter(Boolean).join(" ");
}
const built = targets.map((target) => {
  execFileSync("cargo", [...build, "--release", "--locked", "--target", target], {
    cwd: BACKEND, stdio: "inherit", timeout: CARGO_TIMEOUT_MS,
  });
  return join(BACKEND, "target", target, "release", spec.program);
});
const program = join(output, spec.program);
if (useZig) {
  execFileSync("rcodesign", ["sign", built[0], program], { stdio: "inherit", timeout: 60_000 });
} else if (built.length === 1) {
  copyFileSync(built[0], program);
} else {
  execFileSync("lipo", ["-create", ...built, "-output", program], { stdio: "inherit", timeout: 60_000 });
  // The linker signs only the arm64 slice. An ad-hoc signature without a
  // timestamp covers both and is the same for the same bytes.
  execFileSync("codesign", ["--sign", "-", "--force", "--timestamp=none", program], { stdio: "inherit", timeout: 60_000 });
  execFileSync("codesign", ["--verify", "--strict", program], { stdio: "inherit", timeout: 60_000 });
}

writeFileSync(join(output, "THIRD_PARTY_LICENSES.txt"), notices(spec.targets));
const sha256 = createHash("sha256").update(readFileSync(program)).digest("hex");
console.log(`.artifacts/backend-${platform}/${spec.program} ${sha256}`);

/**
 * The license notices of every crate a build for `targets` links, the backend
 * itself left out. A crate that ships no license file, such as the plugin SDK,
 * whose repository keeps none, is covered by the Apache License 2.0 text at
 * the end, kept in licenses/Apache-2.0.txt beside this script: the plugin's
 * own license is MIT and covers none of them.
 */
function notices(targets) {
  const crates = new Map();
  for (const target of targets) {
    const metadata = JSON.parse(execFileSync("cargo", [
      "metadata", "--format-version", "1", "--locked", "--filter-platform", target,
    ], { cwd: BACKEND, encoding: "utf8", maxBuffer: 64 * 1024 * 1024, timeout: 5 * 60_000 }));
    const packages = new Map(metadata.packages.map((entry) => [entry.id, entry]));
    const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
    // What the program links: normal dependencies followed from the backend.
    // Dev-dependencies, which only the tests link, and build-script
    // dependencies are left out.
    const linked = [metadata.resolve.root];
    for (let index = 0; index < linked.length; index += 1) {
      for (const dependency of nodes.get(linked[index]).deps) {
        const normal = dependency.dep_kinds.some((kind) => kind.kind === null);
        if (normal && !linked.includes(dependency.pkg)) linked.push(dependency.pkg);
      }
    }
    for (const id of linked.slice(1)) {
      const entry = packages.get(id);
      crates.set(`${entry.name} ${entry.version}`, entry);
    }
  }
  const sorted = [...crates.values()].sort((a, b) => a.name.localeCompare(b.name));
  const lines = [
    `Third-party software in the ${manifest.displayName} backend`,
    "",
    "The backend program links these crates. Each line gives the crate, its",
    "version, its license and its source; the license files the crates ship follow.",
    "",
  ];
  let needsApache = false;
  for (const entry of sorted) {
    const source = entry.repository ?? (entry.source ?? "").replace(/^git\+/, "").replace(/[?#].*$/, "");
    lines.push(`${entry.name} ${entry.version} (${entry.license}) ${source}`);
  }
  const seen = new Map();
  for (const entry of sorted) {
    const directory = dirname(entry.manifest_path);
    const files = readdirSync(directory).filter((name) => /^(licen[cs]e|copying|notice)/i.test(name)).sort();
    if (files.length === 0) {
      if (!/\bApache-2\.0\b/.test(entry.license ?? "")) {
        throw new Error(`${entry.name} ${entry.version} ships no license file and is not Apache-2.0: ${entry.license}`);
      }
      needsApache = true;
      lines.push("", `==== ${entry.name} ${entry.version} ====`, "", "Ships no license file; Apache License 2.0, text below.");
      continue;
    }
    for (const file of files) {
      const text = lf(readFileSync(join(directory, file), "utf8")).trimEnd();
      const digest = createHash("sha256").update(text).digest("hex");
      lines.push("", `==== ${entry.name} ${entry.version}: ${file} ====`, "");
      if (seen.has(digest)) {
        lines.push(`The same text as ${seen.get(digest)} above.`);
      } else {
        seen.set(digest, `${entry.name} ${entry.version}: ${file}`);
        lines.push(text);
      }
    }
  }
  if (needsApache) {
    const license = new URL("licenses/Apache-2.0.txt", import.meta.url);
    lines.push("", "==== Apache License 2.0 ====", "", lf(readFileSync(license, "utf8")).trimEnd());
  }
  return `${lines.join("\n")}\n`;
}

/** `text` with LF line ends, which a Windows checkout's CRLF files lack. */
function lf(text) {
  return text.replace(/\r\n/g, "\n");
}
