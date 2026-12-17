# Third-Party Notices

WeBridge first-party source is distributed under the MIT License in `LICENSE`. Third-party software remains under its own terms.

The portable and NSIS builds include this notice, the WeBridge MIT license and the third-party license files listed below. Release preparation verifies the presence of the notices and checks the toolbox texts against their pinned SHA-256 values.

Bundled runtime components

- OpenAI tunnel-client — bundled executable and license in `runtime/tunnel-client/`.
- aria2 1.37.0 — GPL-2.0-or-later — binary archive `https://github.com/aria2/aria2/releases/download/release-1.37.0/aria2-1.37.0-win-64bit-build1.zip` — archive SHA256 `67d015301eef0b612191212d564c5bb0a14b5b9c4796b76454276a4d28d9b288` — packaged executable SHA256 `be2099c214f63a3cb4954b09a0becd6e2e34660b886d4c898d260febfe9d70c2`
- 7-Zip Extra 26.02 standalone console (`x64/7za.exe`, packaged as `7z.exe`) — LGPL-2.1-or-later, with BSD-2-Clause and BSD-3-Clause notices as listed for `7za.exe` by the upstream Extra archive — binary archive `https://www.7-zip.org/a/7z2602-extra.7z` — archive SHA256 `081df9e9311dfd9c9e0e98c1c80180b99bb51e4cb24156b5f3057fe3c259d70a` — packaged executable SHA256 `35d4d69d7cd6cb44558f208c3b1334268013f9daf82d2dda848893a1c30c59c2`
- jq 1.8.2 — MIT — binary `https://github.com/jqlang/jq/releases/download/jq-1.8.2/jq-windows-amd64.exe` — archive/executable SHA256 `a6fc67fedaf9128a3309a1e2ebb8b986aeccf70122ee46d2cb4849e423f0c627`

## Toolbox license texts and source locations

Toolbox license and attribution files are installed under `runtime/toolbox/licenses/`. The paths below identify the matching upstream releases.

| Tool | License and attribution files | Upstream source |
| --- | --- | --- |
| aria2 1.37.0 | `aria2-COPYING.txt`, `aria2-LICENSE.OpenSSL.txt`, `aria2-AUTHORS.txt` and `aria2-README.mingw.txt` from the Windows binary archive | [Release source archives](https://github.com/aria2/aria2/releases/tag/release-1.37.0), [tagged Windows build files](https://github.com/aria2/aria2/tree/release-1.37.0) |
| 7-Zip Extra 26.02 | `7zip-License.txt` from the Extra archive and `7zip-COPYING-LGPL.txt` from the matching source tag | [Release with source archives](https://github.com/ip7z/7zip/releases/tag/26.02) |
| jq 1.8.2 | `jq-COPYING.txt` from the matching source tag, including upstream notices for bundled code | [Release with source archives](https://github.com/jqlang/jq/releases/tag/jq-1.8.2) |

The aria2 Windows build is statically linked. Its upstream build README records GMP, Expat, SQLite, zlib, c-ares and libssh2 and their versions. When publishing binaries, retain the corresponding source material and build scripts for the exact binaries distributed, including the applicable statically linked components. These links identify upstream inputs for that review.

## Build-only tools

- Python Embedded Runtime 3.12.10 — optional repository-only interpreter for packaging and process tests; not distributed with the application. License: `runtime/python/LICENSE.txt`.

## Application and system dependencies

- Tauri 2 and Rust crates — licenses are declared by the locked Cargo dependency metadata and are verified by the release preflight.
- React/Vite/TypeScript and npm dependencies — licenses are declared by `package-lock.json` package metadata and are verified by the release preflight.
- Microsoft WebView2 Runtime — supplied by Windows/system installation and **not redistributed** in the WeBridge bundle.

Windows `curl.exe` is a system runtime dependency and is not redistributed by WeBridge; WeBridge resolves only `%SystemRoot%/System32/curl.exe` after its runtime capability probe.

Exact embedded runtime versions and binary checksums are recorded in `runtime-manifest.toml`. An inventory of npm and Cargo license metadata is produced by the release preflight.

## Embedded Tailscale Funnel

The embedded Funnel runtime uses the BSD-3-Clause Tailscale `tsnet` library. The build places dependency license and notice texts in `runtime/tailscale-funnel/THIRD-PARTY-LICENSES.txt`. The auxiliary executable uses the dependency versions recorded in `tools/tsnet-funnel/go.mod` and `go.sum`.
