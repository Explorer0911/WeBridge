use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_root() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "webridge-schema33-path-authority-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn active_workspace_accepts_relative_or_absolute_inside_and_is_canonical_root_bound() {
    let root = temp_root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(workspace.join("inside.txt"), b"inside").unwrap();
    std::fs::write(outside.join("outside.txt"), b"outside").unwrap();

    let authority = WorkspaceResolver::active_workspace(&workspace).unwrap();
    let canonical_workspace = std::fs::canonicalize(&workspace).unwrap();
    let canonical_inside = std::fs::canonicalize(workspace.join("inside.txt")).unwrap();
    let canonical_outside = std::fs::canonicalize(outside.join("outside.txt")).unwrap();
    assert!(authority.allows_canonical(&canonical_workspace));
    assert!(authority.discovery_stops_at(&canonical_workspace));
    assert_eq!(
        authority.display_path(&canonical_inside).unwrap(),
        "inside.txt"
    );
    assert!(!authority.allows_canonical(&canonical_outside));
    let inside = authority.resolve_existing("inside.txt").unwrap();
    assert!(inside.starts_with(authority.canonical_root().unwrap()));
    assert_eq!(authority.display_path(&inside).unwrap(), "inside.txt");
    let absolute_inside = authority
        .resolve_existing(workspace.join("inside.txt").to_string_lossy().as_ref())
        .unwrap();
    assert_eq!(absolute_inside, inside);
    assert_eq!(
        authority
            .display_path(
                &authority
                    .resolve_existing(workspace.to_string_lossy().as_ref())
                    .unwrap()
            )
            .unwrap(),
        "."
    );
    assert_eq!(
        authority.resolve_existing(outside.join("outside.txt").to_string_lossy().as_ref()),
        Err(PathAuthorityError::OutsideAuthority)
    );
    assert_eq!(
        authority.resolve_existing(outside.join("missing.txt").to_string_lossy().as_ref()),
        Err(PathAuthorityError::OutsideAuthority)
    );
    assert_eq!(
        authority.resolve_missing_leaf(
            outside
                .join("must-not-be-created.txt")
                .to_string_lossy()
                .as_ref()
        ),
        Err(PathAuthorityError::OutsideAuthority)
    );
    assert_eq!(
        authority.input_path("../outside/outside.txt"),
        Err(PathAuthorityError::InvalidPath)
    );
    assert!(!workspace_input_path_valid(r"\\server\share\file.txt"));
    assert!(!workspace_input_path_valid(r"\\?\C:\project\file.txt"));
    assert!(!workspace_input_path_valid(r"C:\project\file.txt:ads"));

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn workspace_resolver_unifies_absolute_relative_and_default_cwd_inputs() {
    let root = temp_root();
    let workspace = root.join("workspace");
    let nested = workspace.join("nested");
    let file = nested.join("inside.txt");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(&file, b"inside").unwrap();

    let resolver = WorkspaceResolver::active_workspace(&workspace).unwrap();
    let expected = ordinary_path(&std::fs::canonicalize(&file).unwrap()).unwrap();
    assert_eq!(
        resolver
            .resolve_workspace_path(Some("inside.txt"), "nested", false)
            .unwrap(),
        expected
    );
    assert_eq!(
        resolver
            .resolve_workspace_path(Some(file.to_string_lossy().as_ref()), ".", false)
            .unwrap(),
        expected
    );
    assert_eq!(
        resolver
            .resolve_workspace_path(None, "nested", false)
            .unwrap(),
        ordinary_path(&std::fs::canonicalize(&nested).unwrap()).unwrap()
    );
    assert_eq!(
        resolver.resolve_workspace_path(Some("../outside"), "nested", false),
        Err(PathAuthorityError::InvalidPath)
    );

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn active_workspace_rejects_regular_file_hard_link_aliases() {
    use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;

    let root = temp_root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let outside_file = outside.join("shared.txt");
    let workspace_alias = workspace.join("alias.txt");
    std::fs::write(&outside_file, b"outside").unwrap();
    std::fs::hard_link(&outside_file, &workspace_alias).unwrap();

    let authority = WorkspaceResolver::active_workspace(&workspace).unwrap();
    assert!(matches!(
        authority.open_validated_handle(&workspace_alias, FILE_GENERIC_READ),
        Err(PathAuthorityError::OutsideAuthority)
    ));

    let broker = WorkspaceResolver::broker_administrator();
    assert!(
        broker
            .open_validated_handle(&workspace_alias, FILE_GENERIC_READ)
            .is_ok()
    );
    assert_eq!(std::fs::read(&outside_file).unwrap(), b"outside");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn active_workspace_lifetime_pin_binds_the_original_root_file_id() {
    let root = temp_root();
    let workspace = root.join("workspace");
    let displaced = root.join("workspace-old");
    std::fs::create_dir(&workspace).unwrap();
    let pin = WorkspaceResolver::pin_active_workspace_lifetime(&workspace).unwrap();
    assert_eq!(pin.validate_current(), Ok(()));
    std::fs::rename(&workspace, &displaced).unwrap();
    std::fs::create_dir(&workspace).unwrap();
    assert_eq!(
        pin.validate_current(),
        Err(PathAuthorityError::OutsideAuthority)
    );
    std::fs::remove_dir(&workspace).unwrap();
    std::fs::rename(&displaced, &workspace).unwrap();
    assert_eq!(pin.validate_current(), Ok(()));
    drop(pin);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn broker_administrator_accepts_only_ordinary_absolute_dispatch_paths() {
    let root = temp_root();
    let target = root.join("outside.txt");
    std::fs::write(&target, b"outside").unwrap();
    let authority = WorkspaceResolver::broker_administrator();
    assert_eq!(authority.scope(), PathAuthorityScope::BrokerAdministrator);
    assert_eq!(
        authority.input_path("relative.txt"),
        Err(PathAuthorityError::InvalidPath)
    );
    let authorized = authority
        .input_path(target.to_string_lossy().as_ref())
        .unwrap();
    assert_eq!(authorized, target);
    let resolved = authority
        .resolve_existing(authorized.to_string_lossy().as_ref())
        .unwrap();
    assert!(resolved.is_absolute());
    assert!(
        authority
            .display_path(&resolved)
            .unwrap()
            .contains("outside.txt")
    );
    assert_eq!(
        authority.input_path(r"\\?\C:\Windows\System32"),
        Err(PathAuthorityError::InvalidPath)
    );

    std::fs::remove_dir_all(root).unwrap();
}
