# WeBridge test structure

- `src/__tests__`: frontend unit and component tests.
- `src-tauri/src/web_bridge/`: current four-channel MCP protocol, OAuth, session isolation, workspace, file operations, command lifecycle and task tests.
- `src-tauri/src/`: shared filesystem and path-authority safety tests, credentials, settings, desktop and process tests.
- `tests/`: registered Rust integration and migration tests plus release preflight tests.
- `scripts/test/ci-gate.mjs`: ordered local/CI gate.

Run from the repository root:

```powershell
node scripts/test/ci-gate.mjs --list
npm test
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --locked -- --test-threads=1
node --test scripts/test/ci-gate.test.mjs scripts/test/structure.test.mjs scripts/public-release/verify-versions.test.mjs
node tests/integration/release-preflight/public_release.test.mjs
```

Keep process-backed tests scoped to owned child processes and temporary workspaces. Do not weaken workspace authority, authentication or credential protections for tests. The historical LocalBridge runtime and its dedicated tests are no longer part of this source tree. The shared safety tests remain in the Rust test build.

For a running debug desktop binary, use an isolated Cargo target directory via `GEMINIBRIDGE_CARGO_TARGET_DIR` when executing the shared gate.
