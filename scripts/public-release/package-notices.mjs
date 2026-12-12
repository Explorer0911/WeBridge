import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const toolboxNotices = {
  "aria2-AUTHORS.txt": "674f3d71beaed6015a9fc189fb28835e3bc538aa30dd5c9b4c7effd7024250c1",
  "aria2-COPYING.txt": "8177f97513213526df2cf6184d8ff986c675afb514d4e68a404010521b880643",
  "aria2-LICENSE.OpenSSL.txt": "8bf8790acc763bbae4e03f90fd28ee25acdf6daadd3b2adc90101365a403ed07",
  "aria2-README.mingw.txt": "a27706a20cbdd5af86b137441afd9e2d55504df18aa4906235aa73489ffe5e23",
  "7zip-License.txt": "39d2187b942cc88818dd959e53c6b7dddd152097a42061467c4d56050168d646",
  "7zip-COPYING-LGPL.txt": "dc626520dcd53a22f727af3ee42c770e56c97a64fe3adb063799d8ab032fe551",
  "jq-COPYING.txt": "ad2b4a266b2268939c1446979759706077421cf906a203aa188c6f396e8cfd74",
};

export function auditPackageNotices(base, sidecarNoticePath) {
  const files = new Map([
    ["LICENSE", null],
    ["THIRD_PARTY_NOTICES.md", null],
    ["runtime/tunnel-client/LICENSE", null],
    ...Object.entries(toolboxNotices).map(([file, sha]) => ["runtime/toolbox/licenses/" + file, sha]),
  ]);
  if (sidecarNoticePath) files.set(sidecarNoticePath, null);

  const violations = [];
  for (const [path, expectedSha] of files) {
    let bytes;
    try {
      bytes = readFileSync(resolve(base, path));
    } catch (error) {
      if (!["ENOENT", "ENOTDIR", "EISDIR"].includes(error.code)) throw error;
    }
    if (!bytes?.length || !bytes.toString("utf8").trim()) {
      violations.push({ path, reason: "missing_release_notice" });
    } else if (expectedSha && createHash("sha256").update(bytes).digest("hex") !== expectedSha) {
      violations.push({ path, reason: "release_notice_checksum_mismatch" });
    }
  }
  return violations;
}
