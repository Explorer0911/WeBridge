use super::*;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn current_user_acl_sddl_contains_only_current_sid_allow_entry() {
    let sid = current_user_sid_string().unwrap();
    assert!(sid.starts_with("S-1-"));
    let sddl = current_user_pipe_sddl(&sid);
    assert_eq!(sddl, format!("D:P(A;;GA;;;{sid})"));
    assert!(!sddl.contains(";;;WD"));
    assert!(!sddl.contains(";;;AU"));
    assert!(!sddl.contains(";;;AN"));
}

#[test]
fn current_process_elevation_is_a_typed_os_observation() {
    assert!(current_process_is_elevated().is_ok());
}

#[test]
fn random_nonce_and_pipe_names_are_not_deterministic_or_debug_exposed() {
    let first = random_session_nonce().unwrap();
    let second = random_session_nonce().unwrap();
    assert_ne!(first, second);
    assert_eq!(format!("{first:?}"), "SessionNonce([REDACTED])");
    let a = NamedPipeServer::create().unwrap();
    let b = NamedPipeServer::create().unwrap();
    assert_ne!(a.name(), b.name());
    assert!(a.name().starts_with(r"\\.\pipe\WeBridge-Privileged-"));
}

#[test]
fn explicit_uac_parameters_contain_only_pipe_and_generation() {
    let parameters = build_uac_parameters(
        r"\\.\pipe\WeBridge-Privileged-0123456789abcdef0123456789abcdef",
        9,
    )
    .unwrap();
    assert_eq!(
        parameters,
        r"--pipe \\.\pipe\WeBridge-Privileged-0123456789abcdef0123456789abcdef --generation 9"
    );
    for forbidden in ["nonce", "secret", "token", "password", "api-key"] {
        assert!(!parameters.to_ascii_lowercase().contains(forbidden));
    }
    assert!(build_uac_parameters("bad pipe", 1).is_err());
    assert!(build_uac_parameters(r"\\.\pipe\WeBridge-Privileged-a", 0).is_err());
}

#[test]
fn broker_launch_target_is_bound_to_canonical_protected_sibling() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "webridge-broker-trust-{}-{nonce}",
        std::process::id()
    ));
    let protected = root.join("Program Files");
    let install = protected.join("WeBridge");
    let decoy = root.join("attacker");
    fs::create_dir_all(&install).unwrap();
    fs::create_dir_all(&decoy).unwrap();
    let app = install.join("webridge.exe");
    let broker = install.join("webridge-privileged-broker.exe");
    let decoy_broker = decoy.join("webridge-privileged-broker.exe");
    fs::write(&app, b"test app").unwrap();
    fs::write(&broker, b"trusted test broker").unwrap();
    fs::write(&decoy_broker, b"attacker test broker").unwrap();

    let accepted = validate_broker_executable(&broker, &app, Some(&protected)).unwrap();
    assert!(same_windows_path(
        &accepted,
        &broker.canonicalize().unwrap()
    ));
    assert_eq!(
        validate_broker_executable(&decoy_broker, &app, Some(&protected)),
        Err(UacLaunchError::InvalidBrokerExecutable)
    );
    assert_eq!(
        validate_broker_executable(&broker, &app, Some(&decoy)),
        Err(UacLaunchError::InvalidBrokerExecutable)
    );
    assert_eq!(
        verify_broker_installation_not_mutable_by_unprivileged_principal(
            &install,
            &broker,
            Some(&protected),
        ),
        Err(UacLaunchError::InvalidBrokerExecutable),
        "a canonical Broker under a same-user-writable Program Files-shaped tree must fail ACL trust"
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(debug_assertions)]
#[test]
fn development_broker_pin_blocks_write_and_delete_during_uac_handoff() {
    use std::os::windows::fs::OpenOptionsExt;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "webridge-dev-broker-pin-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let broker = root.join("webridge-privileged-broker.exe");
    fs::write(&broker, b"development broker fixture").unwrap();

    let pin = pin_development_broker(&broker).unwrap();
    assert!(
        OpenOptions::new()
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&broker)
            .is_err()
    );
    assert!(fs::remove_file(&broker).is_err());

    drop(pin);
    assert!(OpenOptions::new().write(true).open(&broker).is_ok());
    fs::remove_file(&broker).unwrap();
    fs::remove_dir_all(root).unwrap();
}
