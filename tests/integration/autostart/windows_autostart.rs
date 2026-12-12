use super::*;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyW};

#[test]
fn current_user_run_registration_is_exact_background_command_and_reversible() {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let subkey = format!(r"Software\WeBridgeTests\LB014-{nonce}-{}", std::process::id());
    let value = format!("WeBridge-LB014-{nonce}");
    let executable = std::env::current_exe().unwrap();
    let manager = AutostartManager::for_test(&executable, subkey.clone(), value).unwrap();

    manager.set_enabled(true).unwrap();
    assert_eq!(
        manager.registered_command().unwrap().as_deref(),
        Some(manager.command_line().as_str())
    );
    assert!(manager.command_line().starts_with('"'));
    assert!(manager.command_line().ends_with(" --background"));

    manager.set_enabled(false).unwrap();
    assert_eq!(manager.registered_command().unwrap(), None);
    let wide_subkey = wide(&subkey);
    unsafe {
        RegDeleteKeyW(HKEY_CURRENT_USER, wide_subkey.as_ptr());
    }
}


#[test]
fn portable_launcher_is_used_only_for_extracted_payload() {
    let root = std::env::temp_dir().join(crate::security::random_prefixed_id("webridge-autostart-test-"));
    std::fs::create_dir_all(&root).unwrap();
    let launcher = root.join("WeBridge portable.exe");
    std::fs::write(&launcher, b"fixture").unwrap();
    let cache = root.join("WeBridge").join("portable").join("A".repeat(64)).join("WeBridge.exe");
    let installed = root.join("installed").join("webridge.exe");
    assert_eq!(select_executable(cache.clone(), Some(launcher.clone())), launcher);
    assert_eq!(select_executable(installed.clone(), Some(launcher.clone())), installed);
    assert_eq!(select_executable(cache.clone(), Some(cache.clone())), cache);
    assert_eq!(select_executable(cache.clone(), Some(PathBuf::from("relative.exe"))), cache);
    assert_eq!(select_executable(cache.clone(), None), cache);
    std::fs::remove_dir_all(root).unwrap();
}
