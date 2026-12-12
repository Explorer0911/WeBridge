import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";
import { verifyReleaseVersions } from "./verify-versions.mjs";

const root = resolve(import.meta.dirname, "../..");
const read = (path) => readFileSync(resolve(root, path), "utf8");
const withOverride = (path, contents) => (file) => file === path ? contents : read(file);

test("active application metadata agrees without reading historical runtime files", () => {
  assert.doesNotThrow(() => verifyReleaseVersions((file) => {
    assert.ok(!["runtime-policy.toml", "runtime/coding-tools-mcp/runtime-metadata.json", "src-tauri/src/lib.rs"].includes(file));
    return read(file);
  }));
});

test("packaging rejects an application version mismatch", () => {
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  config.version = "999.0.0";
  assert.throws(
    () => verifyReleaseVersions(withOverride("src-tauri/tauri.conf.json", JSON.stringify(config))),
    /src-tauri\/tauri\.conf\.json version=999\.0\.0/,
  );
});

test("the first changelog section cannot silently fall back to an upstream release", () => {
  const { packageVersion } = verifyReleaseVersions(read);
  const historical = "## 上游历史\n\n### [" + packageVersion + "] - 2026-09-03\n";
  assert.throws(
    () => verifyReleaseVersions(withOverride("CHANGELOG.md", historical)),
    /CHANGELOG\.md current application version=\(missing\)/,
  );
  assert.doesNotThrow(() => verifyReleaseVersions(
    withOverride("CHANGELOG.md", "## [" + packageVersion + "] - 2026-12-06\n" + historical),
  ));
});

test("packaging rejects Cargo.lock application version drift", () => {
  const lockfile = read("src-tauri/Cargo.lock").replace(
    /(name = "webridge"\r?\nversion = ")[^"]+(")/,
    "$1999.0.0$2",
  );
  assert.throws(
    () => verifyReleaseVersions(withOverride("src-tauri/Cargo.lock", lockfile)),
    /src-tauri\/Cargo\.lock webridge version=999\.0\.0/,
  );

});
