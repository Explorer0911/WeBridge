import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync, mkdirSync, mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { extname, join, relative, resolve } from "node:path";
import test from "node:test";
import { tmpdir } from "node:os";
import { cleanBuild } from "../clean-build.mjs";

import { repositoryRoot } from "./process.mjs";

function filesBelow(root) {
  const files = [];
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    const path = join(root, entry.name);
    if (entry.isDirectory()) files.push(...filesBelow(path));
    else files.push(path);
  }
  return files;
}

const testScripts = filesBelow(join(repositoryRoot, "tests")).filter((path) =>
  [".mjs", ".js", ".cjs"].includes(extname(path)),
);
test("legacy governance and schema-generation scripts cannot return to the live test tree", () => {
  const forbiddenNames = testScripts
    .map((path) => relative(repositoryRoot, path).replaceAll("\\", "/"))
    .filter((path) => /(?:^|\/)ARCH-|schema(?:39|40|41|42|43)[^/]*\.test\.mjs$/i.test(path));
  assert.deepEqual(forbiddenNames, []);
});

test("test scripts do not recursively launch the shared Rust or frontend gates", () => {
  const recursiveRunners = [];
  for (const path of testScripts) {
    const source = readFileSync(path, "utf8");
    if (
      /(?:spawnSync|execFileSync|execSync)\s*\(\s*["'](?:cargo|npm|npm\.cmd)["']/s.test(source)
    ) {
      recursiveRunners.push(relative(repositoryRoot, path).replaceAll("\\", "/"));
    }
  }
  assert.deepEqual(recursiveRunners, []);
});

test("the active Rust build and distribution contain no legacy MCP runtime", () => {
  const cargo = readFileSync(join(repositoryRoot, "src-tauri/Cargo.toml"), "utf8");
  const config = JSON.parse(readFileSync(join(repositoryRoot, "src-tauri/tauri.conf.json"), "utf8"));
  assert.doesNotMatch(cargo, /legacy-compat|webridge-privileged-broker|pdf-extract|pulldown-cmark/);
  for (const path of ["mcp", "privilege", "commands", "diagnostics", "document", "execution"]) {
    assert.equal(existsSync(join(repositoryRoot, "src-tauri/src", path)), false, path);
  }
  assert.doesNotMatch(JSON.stringify(config.bundle.resources), /runtime\/python|coding-tools-mcp|privileged-broker|runtime-policy/);
});

test("frontend build output stays decoupled from test artifacts and aligned between Vite and Tauri", () => {
  const tauriConfig = JSON.parse(readFileSync(join(repositoryRoot, "src-tauri/tauri.conf.json"), "utf8"));
  const viteConfig = readFileSync(join(repositoryRoot, "vite.config.ts"), "utf8");
  const tauriDist = resolve(repositoryRoot, "src-tauri", tauriConfig.build.frontendDist);
  const viteOutDirMatch = viteConfig.match(/outDir:\s*(?:process\.env\.WEBRIDGE_FRONTEND_DIST\s*\?\?\s*)?"([^"]+)"/);
  assert.ok(viteOutDirMatch, "vite.config.ts must declare a default build.outDir");
  const viteDist = resolve(repositoryRoot, "src", viteOutDirMatch[1]);
  const expectedDist = resolve(repositoryRoot, "dist");

  assert.equal(tauriDist, expectedDist);
  assert.equal(viteDist, expectedDist);
  assert.doesNotMatch(tauriConfig.build.frontendDist, /test-results|tests\/artifacts/i);
});

test("Windows batch launchers stay decoupled from internal Cargo target resource paths", () => {
  for (const launcher of ["start-webridge.cmd", "一键构建.bat"]) {
    const fullPath = join(repositoryRoot, launcher);
    if (!existsSync(fullPath)) continue;
    const source = readFileSync(fullPath, "utf8");
    assert.doesNotMatch(
      source,
      /src-tauri\\target\\(?:tsnet-bundle|toolbox-stage|release-stage)/i,
      `${launcher} should delegate staged resource checks to Node scripts`,
    );
  }
});

test("release resources are outside disposable compilation output", () => {
  const config = JSON.parse(readFileSync(join(repositoryRoot, "src-tauri/tauri.conf.json"), "utf8"));
  for (const source of Object.keys(config.bundle.resources)) {
    assert.doesNotMatch(source, /(?:^|[\\/])(?:target|\.build)(?:[\\/]|$)/);
  }
  assert.match(readFileSync(join(repositoryRoot, ".cargo/config.toml"), "utf8"), /target-dir\s*=\s*"\.build\/cargo"/);
  assert.equal(config.bundle.resources["../runtime/toolbox/bin/"], "runtime/toolbox/bin/");
  assert.equal(config.bundle.resources["../runtime/tailscale-funnel/tsnet-funnel.exe"], "runtime/tailscale-funnel/tsnet-funnel.exe");
});

test("build cleanup preserves runtime resources and delivery artifacts", () => {
  const root = mkdtempSync(join(tmpdir(), "webridge-clean-test-"));
  try {
    for (const file of [".build/cargo/debug/temp.bin", ".build/resources/archive", "runtime/toolbox/bin/tool.exe", "release-artifacts/WeBridge.exe", "src-tauri/src/main.rs"]) {
      mkdirSync(resolve(root, file, ".."), {recursive:true});
      writeFileSync(join(root, file), "fixture");
    }
    assert.equal(cleanBuild(root, {dryRun:true}).before, 14);
    assert.equal(existsSync(join(root, ".build")), true);
    assert.equal(cleanBuild(root).after, 0);
    assert.equal(existsSync(join(root, ".build")), false);
    for (const file of ["runtime/toolbox/bin/tool.exe", "release-artifacts/WeBridge.exe", "src-tauri/src/main.rs"]) {
      assert.equal(readFileSync(join(root, file), "utf8"), "fixture");
    }
  } finally { rmSync(root, {recursive:true,force:true}); }
});
