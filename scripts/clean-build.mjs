import { existsSync, lstatSync, readdirSync, rmSync } from "node:fs";
import { resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { parseArgs } from "node:util";
import { pathToFileURL } from "node:url";

export function buildCache(root) {
  return resolve(root, ".build");
}
function bytes(path) {
  if (!existsSync(path)) return 0;
  const stat = lstatSync(path);
  if (stat.isSymbolicLink()) return 0;
  return stat.isDirectory()
    ? readdirSync(path).reduce((total, name) => total + bytes(resolve(path, name)), 0)
    : stat.size;
}
export function cleanBuild(root, { dryRun = false } = {}) {
  const cache = buildCache(root);
  const before = bytes(cache);
  if (!dryRun) rmSync(cache, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 });
  return { cache, before, after: dryRun ? before : bytes(cache), dryRun };
}
function main() {
  const { values } = parseArgs({ options: { "dry-run": { type: "boolean" } } });
  if (process.platform === "win32" && !values["dry-run"]) {
    const result = spawnSync("powershell.exe", ["-NoProfile", "-Command",
      "if (Get-Process cargo,rustc,link,go -ErrorAction SilentlyContinue) { exit 1 }"], { windowsHide: true });
    if (result.error || result.status !== 0) throw new Error("Stop active compilation before cleaning the build cache.");
  }
  const report = cleanBuild(resolve(import.meta.dirname, ".."), { dryRun: values["dry-run"] });
  console.log(JSON.stringify(report));
  console.log("Only the repository .build cache is cleaned; runtime and release-artifacts are untouched.");
  if (process.env.CARGO_TARGET_DIR) console.log("Custom CARGO_TARGET_DIR is not cleaned automatically.");
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
