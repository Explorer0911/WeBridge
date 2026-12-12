import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { parseArgs } from "node:util";
import { auditPackageNotices } from "./public-release/package-notices.mjs";

const root = resolve(import.meta.dirname, "..");
const { values } = parseArgs({
  options: {
    "portable-resources-only": { type: "boolean" },
    "if-missing": { type: "boolean" },
  },
});

const stagedPortableArtifacts = [
  "runtime/tailscale-funnel/tsnet-funnel.exe",
  "runtime/tailscale-funnel/THIRD-PARTY-LICENSES.txt",
  ...["aria2c.exe", "7z.exe", "jq.exe", "curl.cmd"].map(file => "runtime/toolbox/bin/" + file),
];

if (
  values["if-missing"] &&
  values["portable-resources-only"] &&
  stagedPortableArtifacts.every((rel) => existsSync(resolve(root, rel)))
) {
  console.log("LB018_PORTABLE_RESOURCES=CACHED");
  process.exit(0);
}
const run = (program, args) => {
  const result = spawnSync(program, args, { cwd: root, stdio: "inherit", windowsHide: true });
  if (result.status !== 0) throw new Error(`${program} ${args.join(" ")} failed (${result.status ?? "start failure"})`);
};

for (const forbidden of ["runtime/tunnel-client/cloudflared.exe", "runtime/tunnel-client/cloudflared-manifest.json"]) {
  if (existsSync(resolve(root, forbidden))) throw new Error(`forbidden final runtime payload exists: ${forbidden}`);
}
for (const required of [
  "runtime/tunnel-client/tunnel-client.exe",
  "runtime/tunnel-client/LICENSE",
  "runtime-manifest.toml",
  "LICENSE",
  "THIRD_PARTY_NOTICES.md",
]) if (!existsSync(resolve(root, required))) throw new Error(`required release payload missing: ${required}`);

const sourceNoticeIssues = auditPackageNotices(root);
if (sourceNoticeIssues.length) throw new Error("Invalid release notices: " + JSON.stringify(sourceNoticeIssues));

const manifest = readFileSync(resolve(root, "runtime-manifest.toml"), "utf8");
if (/cloudflared|cloudflare managed/i.test(manifest)) throw new Error("runtime-manifest still advertises Cloudflare runtime");

run(process.execPath, [resolve(root, "scripts/prepare-toolbox.mjs")]);
run(process.execPath, [resolve(root, "scripts/build-tsnet-funnel.mjs")]);
const noticeIssues = auditPackageNotices(root, "runtime/tailscale-funnel/THIRD-PARTY-LICENSES.txt");
if (noticeIssues.length) throw new Error("Invalid staged release notices: " + JSON.stringify(noticeIssues));
console.log("WEBRIDGE_RELEASE_RESOURCES=PASS runtime=sidecars-and-toolbox");
