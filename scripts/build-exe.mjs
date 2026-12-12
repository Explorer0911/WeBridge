import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { parseArgs } from "node:util";

const root = resolve(import.meta.dirname, "..");
const defaultOutput = resolve(root, "../Portable/WeBridge.exe");
const target = resolve(root, process.env.CARGO_TARGET_DIR?.trim() || ".build/cargo");
const portablePackager = resolve(root, "scripts/portable/build.py");
const prepareResources = resolve(root, "scripts/prepare-lb018-resources.mjs");
const tsc = resolve(root, "node_modules/typescript/bin/tsc");
const vite = resolve(root, "node_modules/vite/bin/vite.js");
const bundledPython = resolve(root, "runtime/python/python.exe");

function resolvePython() {
  const probe = spawnSync("python", ["--version"], { cwd: root, windowsHide: true, stdio: "ignore" });
  if (!probe.error && probe.status === 0) return "python";
  if (existsSync(bundledPython)) return bundledPython;
  throw new Error("Python not found on PATH and bundled runtime/python/python.exe is missing.");
}

function run(stage, program, args) {
  const started = Date.now();
  console.log("\n[build:exe] START " + stage);
  const result = spawnSync(program, args, { cwd: root, stdio: "inherit", windowsHide: true });
  if (result.error) throw new Error(stage + ": " + result.error.message);
  if (result.status !== 0) {
    throw new Error(stage + " failed (" + (result.status ?? result.signal) + ")");
  }
  console.log("[build:exe] PASS " + stage + " (" + ((Date.now() - started) / 1000).toFixed(1) + " s)");
}

function requireFile(path) {
  if (!existsSync(path) || !statSync(path).isFile() || statSync(path).size === 0)
    throw new Error("Missing or empty build artifact: " + path);
}

try {
  const { values } = parseArgs({ options: { help: { type: "boolean" }, output: { type: "string" } } });
  const output = values.output ? resolve(root, values.output) : defaultOutput;
  if (values.help) {
    console.log("npm run build:exe -- [--output <path>]\nBuilds and verifies the Windows x64 portable application at:\n" + output);
  } else {
    if (process.platform !== "win32" || process.arch !== "x64") {
      throw new Error("Run this script with x64 Node.js on Windows.");
    }
    if (!existsSync(tsc) || !existsSync(vite)) throw new Error("Install the project's dependencies with npm ci.");
    run("Release versions", process.execPath, ["scripts/public-release/verify-versions.mjs"]);
    const pythonExe = resolvePython();
    run("Python check", pythonExe, ["--version"]);
    run("Prepare resources", process.execPath, [prepareResources, "--portable-resources-only"]);
    run("TypeScript", process.execPath, [tsc, "-b"]);
    run("Vite", process.execPath, [vite, "build", "--config", "vite.config.ts"]);
    const tauriConfig = JSON.parse(readFileSync(resolve(root, "src-tauri/tauri.conf.json"), "utf8"));
    const frontendDist = resolve(root, "src-tauri", tauriConfig.build.frontendDist);
    requireFile(resolve(frontendDist, "index.html"));
    run("WeBridge Rust Release", "cargo", [
      "build", "--manifest-path", "src-tauri/Cargo.toml", "--target-dir", target,
      "--locked", "--release", "--features", "tauri/custom-protocol",
      "--bin", "webridge",
    ]);
    requireFile(resolve(target, "release/webridge.exe"));
    run("Portable packaging", pythonExe, ["-B", portablePackager, "--main", resolve(target, "release/webridge.exe"), "--output", output]);
    requireFile(output);
    console.log("[build:exe] COMPLETE " + output + " (" + statSync(output).size + " bytes)");
  }
} catch (error) {
  console.error("[build:exe] ERROR " + error.message);
  process.exitCode = 1;
}
