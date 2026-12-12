import assert from "node:assert/strict";
import { mkdir, rm, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { auditPackageRoot, scanTextForSensitive } from "../../../scripts/public-release/preflight.mjs";
import { isPrivatePath, isPublicPath, sanitizePublicText } from "../../../scripts/public-release/policy.mjs";

assert.equal(isPrivatePath("PR_CONTRACTS.json"), true);
assert.equal(isPrivatePath("governance/G4_PRE_RELEASE_AUTHORIZATION.txt"), true);
assert.equal(isPrivatePath(".coding-tools/task-state.json"), true);
assert.equal(isPrivatePath("runtime/tunnel-client/cloudflared.exe"), true);
assert.equal(isPublicPath("src/App.tsx"), true);
assert.equal(isPublicPath("src-tauri/src/lib.rs"), true);
assert.equal(isPublicPath("README.md"), true);
assert.equal(isPublicPath("scripts/prepare-lb018-resources.mjs"), true);
assert.equal(isPrivatePath("compatibility/coding-tools/0.2.2/tools-list.json"), true);
assert.equal(isPublicPath("compatibility/coding-tools/0.2.2/tools-list.json"), false);
assert.equal(isPrivatePath("compatibility/coding-tools/0.2.2/run-help.txt"), true);
assert.equal(isPublicPath("compatibility/coding-tools/0.2.2/run-help.txt"), false);
assert.equal(isPublicPath("tests/black-box/chatgpt/client.mjs"), false);
assert.equal(isPublicPath("tests/black-box/chatgpt/client.test.mjs"), false);
assert.equal(isPublicPath("tests/black-box/chatgpt/revision46.mjs"), false);
assert.equal(isPublicPath("tests/e2e/dashboard/lb015_contract.test.mjs"), false);
assert.equal(isPublicPath("tests/integration/release-preflight/lb018pre.test.mjs"), true);

const manifest = '[verification]\ncompatibility_gate = "LB-000"\npackaging_gate = "LB-018"\n\n[privileged_broker]\nkind = "first_party_rust_binary"\n';
const sanitizedManifest = sanitizePublicText("runtime-manifest.toml", manifest);
assert.equal(sanitizedManifest.includes("LB-018"), false);
assert.equal(sanitizedManifest.includes("[privileged_broker]"), true);
const publicPackage = JSON.parse(sanitizePublicText("package.json", JSON.stringify({ scripts: { dev: "vite", build: "vite build", test: "vitest run", "toolbox:prepare": "node scripts/prepare-toolbox.mjs", "verify:architecture:negative": "node private/PR_INDEX.json", "verify:lb001": "internal" } })));
assert.deepEqual(Object.keys(publicPackage.scripts), ["dev", "build", "test", "toolbox:prepare"]);
assert.equal(publicPackage.license, "MIT");
assert.equal(JSON.stringify(publicPackage).includes("PR_INDEX.json"), false);

const syntheticSecret = "sk-" + "A".repeat(36);
assert.equal(scanTextForSensitive(`Runtime API Key=${syntheticSecret}`, "fixture").high.length, 1);
assert.equal(scanTextForSensitive(`synthetic test token=${syntheticSecret}`, "fixture").high.length, 0);
assert.equal(scanTextForSensitive("path=C:\\Users\\alice\\Desktop\\dump.txt", "fixture").warnings.length > 0, true);

const fixture = resolve("release-artifacts/preflight/lb018pre-package-fixture");
await rm(fixture, { recursive: true, force: true });
await mkdir(fixture, { recursive: true });
await writeFile(resolve(fixture, "WeBridge.exe"), "synthetic binary placeholder");
assert.equal((await auditPackageRoot(fixture)).ok, true);
await mkdir(resolve(fixture, "runtime/toolbox/bin"), { recursive: true });
await writeFile(resolve(fixture, "runtime/toolbox/bin/aria2c.exe"), "synthetic binary placeholder");
const missing = await auditPackageRoot(fixture);
assert.ok(missing.violations.some(({ path, reason }) =>
  path === "runtime/toolbox/licenses/aria2-COPYING.txt" && reason === "missing_release_notice"));
await mkdir(resolve(fixture, "runtime/toolbox/licenses"), { recursive: true });
await writeFile(resolve(fixture, "runtime/toolbox/licenses/aria2-COPYING.txt"), "synthetic incorrect notice");
const corrupted = await auditPackageRoot(fixture);
assert.ok(corrupted.violations.some(({ path, reason }) =>
  path === "runtime/toolbox/licenses/aria2-COPYING.txt" && reason === "release_notice_checksum_mismatch"));
await writeFile(resolve(fixture, "PR_CONTRACTS.json"), "{}");
assert.ok((await auditPackageRoot(fixture)).violations.some(({ path, reason }) =>
  path === "PR_CONTRACTS.json" && reason === "forbidden_release_path"));
await rm(fixture, { recursive: true, force: true });

console.log("PUBLIC_RELEASE_PREFLIGHT_TEST=PASS private_governance=false fresh_history_policy=true package_audit=true");
