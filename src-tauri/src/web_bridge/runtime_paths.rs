//! Sidecars are resolved only from this application or its Cargo checkout.
use std::path::{Path, PathBuf};

pub(super) fn resolve_sidecar(relative: &str) -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    resolve_from(executable.parent()?, Path::new(env!("CARGO_MANIFEST_DIR")), Path::new(env!("WEBRIDGE_BUILD_PROFILE_DIR")), relative)
}

fn resolve_from(executable_dir: &Path, manifest_dir: &Path, profile_dir: &Path, relative: &str) -> Option<PathBuf> {
    let installed = executable_dir.join(relative);
    if installed.is_file() {
        return Some(installed);
    }
    let cargo_target = profile_dir.canonicalize().ok()?;
    let actual = executable_dir.canonicalize().ok()?;
    if actual != cargo_target && actual != cargo_target.join("deps") && actual != cargo_target.join("examples") {
        return None;
    }
    let development = manifest_dir.parent()?.join(relative);
    development.is_file().then_some(development)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_and_checkout_paths_are_isolated() {
        let root = std::env::temp_dir().join(crate::security::random_prefixed_id("webridge-paths-"));
        let manifest = root.join("src-tauri");
        let checkout = root.join(".build/cargo/debug");
        let installed = root.join("installed");
        let relative = "runtime/tunnel-client/tunnel-client.exe";
        for dir in [&checkout, &installed, &root.join("runtime/tunnel-client")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let source = root.join(relative);
        std::fs::write(&source, b"test").unwrap();
        assert_eq!(resolve_from(&checkout, &manifest, &checkout, relative), Some(source));
        assert_eq!(resolve_from(&installed, &manifest, &checkout, relative), None);
        let bundled = installed.join(relative);
        std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        std::fs::write(&bundled, b"test").unwrap();
        assert_eq!(resolve_from(&installed, &manifest, &checkout, relative), Some(bundled));
        std::fs::remove_dir_all(root).unwrap();
    }
}
