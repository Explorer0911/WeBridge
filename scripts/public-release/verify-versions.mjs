import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const root = resolve(import.meta.dirname, "../..");
const versionPattern = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function tomlVersion(text, section, key) {
  const sections = text.split(/^[ \t]*\[([^\]\r\n]+)\][^\r\n]*\r?\n/m);
  const index = section ? sections.findIndex((name, i) => i % 2 === 1 && name === section) : -1;
  const body = section ? (index < 0 ? "" : sections[index + 1]) : sections[0];
  return body.match(new RegExp(`^[ \\t]*${key}[ \\t]*=[ \\t]*["\']([^"\'\\r\\n]+)["\'][ \\t]*(?:#[^\\r\\n]*)?\\r?$`, "m"))?.[1];
}

function cargoLockPackageVersion(text, packageName) {
  const blocks = text.split(/^\[\[package\]\][ \t]*\r?$/m).slice(1);
  const namePattern = new RegExp(`^[ \\t]*name[ \\t]*=[ \\t]*"${packageName}"[ \\t]*\\r?$`, "m");
  const match = blocks.find((block) => namePattern.test(block));
  return match?.match(/^[ \t]*version[ \t]*=[ \t]*"([^"\r\n]+)"[ \t]*\r?$/m)?.[1];
}

function changelogVersion(text) {
  const current = text.split(/^##[ \t]+/m)[1];
  if (!current) return undefined;
  const heading = current.split(/\r?\n/, 1)[0];
  const version = heading.match(/^\[([^\]]+)\]/)?.[1];
  if (version !== "Unreleased") return version;
  return current.match(/^\*\*应用版本\*\*[ \t]+`([^`\r\n]+)`[ \t]*\r?$/m)?.[1];
}

function checkVersions(expected, entries) {
  const mismatches = entries.filter(([, version]) => !versionPattern.test(version ?? "") || version !== expected);
  if (mismatches.length) {
    const description = mismatches.map(([source, value]) => `${source}=${value ?? "(missing)"}`).join(", ");
    throw new Error(`Expected ${expected}; ${description}`);
  }
}

export function verifyReleaseVersions(read = (path) => readFileSync(resolve(root, path), "utf8")) {
  const packageVersion = JSON.parse(read("package.json")).version;
  if (!versionPattern.test(packageVersion ?? "")) throw new Error("Invalid package.json version");
  const lockfile = JSON.parse(read("package-lock.json"));
  const manifest = read("runtime-manifest.toml");
  checkVersions(packageVersion, [
    ["package-lock.json version", lockfile.version],
    ["package-lock.json root package version", lockfile.packages?.[""]?.version],
    ["src-tauri/Cargo.toml [package].version", tomlVersion(read("src-tauri/Cargo.toml"), "package", "version")],
    ["src-tauri/Cargo.lock webridge version", cargoLockPackageVersion(read("src-tauri/Cargo.lock"), "webridge")],
    ["src-tauri/tauri.conf.json version", JSON.parse(read("src-tauri/tauri.conf.json")).version],
    ["runtime-manifest.toml [product].release", tomlVersion(manifest, "product", "release")],
    ["CHANGELOG.md current application version", changelogVersion(read("CHANGELOG.md"))],
  ]);

  return { packageVersion };
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    const { packageVersion } = verifyReleaseVersions();
    console.log(`RELEASE_VERSIONS=PASS app=${packageVersion}`);
  } catch (error) {
    console.error(`RELEASE_VERSIONS=FAIL ${error.message}`);
    process.exitCode = 1;
  }
}
