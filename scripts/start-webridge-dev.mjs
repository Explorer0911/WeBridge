import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:net";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");

async function availablePort(host, port) {
  const server = createServer();
  server.listen({ host, port });
  await once(server, "listening");
  const address = server.address();
  await new Promise((resolvePort, reject) => {
    server.close((error) => (error ? reject(error) : resolvePort()));
  });
  return address.port;
}

function ensureDevResources() {
  const prepareScript = resolve(root, "scripts/prepare-lb018-resources.mjs");
  const result = spawnSync(
    process.execPath,
    [prepareScript, "--portable-resources-only", "--if-missing"],
    { cwd: root, stdio: "inherit", windowsHide: true },
  );
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`Failed to prepare Tauri dev resources (code ${result.status ?? "unknown"})`);
  }
}

async function main() {
  const tauriCli = resolve(root, "node_modules/@tauri-apps/cli/tauri.js");
  if (!existsSync(tauriCli)) {
    throw new Error("Local dependencies are missing. Run `npm ci` first.");
  }
  ensureDevResources();

  const config = JSON.parse(await readFile(resolve(root, "src-tauri/tauri.conf.json"), "utf8"));
  const devUrl = new URL(config.build.devUrl);
  const preferredPort = Number(devUrl.port);

  let port;
  try {
    port = await availablePort(devUrl.hostname, preferredPort);
  } catch (error) {
    if (error.code !== "EADDRINUSE" && error.code !== "EACCES") throw error;
    port = await availablePort(devUrl.hostname, 0);
    console.log("[WeBridge] Dev port %d is unavailable. Using %d.", preferredPort, port);
  }
  devUrl.port = String(port);
  console.log("[WeBridge] Dev URL %s", devUrl.origin);

  const child = spawn(
    process.execPath,
    [
      tauriCli,
      "dev",
      "--config",
      JSON.stringify({ build: { devUrl: devUrl.origin } }),
    ],
    {
      cwd: root,
      stdio: "inherit",
      env: {
        ...process.env,
        WEBRIDGE_DEV_HOST: devUrl.hostname,
        WEBRIDGE_DEV_PORT: String(port),
      },
    },
  );
  const [code] = await once(child, "exit");
  process.exitCode = code ?? 1;
}

main().catch((error) => {
  console.error("[WeBridge] Could not start development mode:", error.message);
  process.exitCode = 1;
});
