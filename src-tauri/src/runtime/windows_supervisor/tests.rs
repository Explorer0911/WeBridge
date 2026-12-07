use std::fs;
use std::sync::mpsc;

use super::*;

#[test]
fn windows_argument_quoting_preserves_spaces_quotes_and_trailing_slashes() {
    assert_eq!(quote_windows_arg(OsStr::new("plain")), "plain");
    assert_eq!(quote_windows_arg(OsStr::new("two words")), "\"two words\"");
    assert_eq!(quote_windows_arg(OsStr::new("a\\\"b")), "\"a\\\\\\\"b\"");
    assert_eq!(
        quote_windows_arg(OsStr::new("C:\\with space\\")),
        "\"C:\\with space\\\\\""
    );
}

#[test]
fn child_environment_override_is_case_insensitive_and_debug_redacted() {
    let spec = ManagedProcessSpec::new("env-test", r"C:\Windows\System32\cmd.exe")
        .unwrap()
        .env("Path", "LB006_ENV_SECRET_SENTINEL")
        .unwrap();
    let debug = format!("{spec:?}");
    assert!(debug.contains("Path"));
    assert!(!debug.contains("LB006_ENV_SECRET_SENTINEL"));

    let block = build_environment_block(&spec.environment, &spec.environment_removals).unwrap();
    let entries = block
        .0
        .split(|value| *value == 0)
        .filter(|entry| !entry.is_empty())
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>();
    let paths = entries
        .iter()
        .filter(|entry| {
            entry
                .split_once('=')
                .is_some_and(|(key, _)| key.eq_ignore_ascii_case("path"))
        })
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0], "Path=LB006_ENV_SECRET_SENTINEL");
}

#[test]
fn invalid_child_environment_name_fails_closed() {
    let error = ManagedProcessSpec::new("env-test", r"C:\Windows\System32\cmd.exe")
        .unwrap()
        .env("BAD=NAME", "value")
        .unwrap_err();
    assert!(matches!(
        error,
        SupervisorError::InvalidSpec("invalid environment name")
    ));
}

#[test]
fn child_environment_removal_is_case_insensitive_and_not_an_empty_override() {
    let spec = ManagedProcessSpec::new("env-remove-test", r"C:\Windows\System32\cmd.exe")
        .unwrap()
        .env_remove("PaTh")
        .unwrap();
    let debug = format!("{spec:?}");
    assert!(debug.contains("PaTh"));

    let block = build_environment_block(&spec.environment, &spec.environment_removals).unwrap();
    let entries = block
        .0
        .split(|value| *value == 0)
        .filter(|entry| !entry.is_empty())
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>();
    assert!(!entries.iter().any(|entry| {
        entry
            .split_once('=')
            .is_some_and(|(key, _)| key.eq_ignore_ascii_case("path"))
    }));
    assert!(
        !entries
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case("path="))
    );
}

#[test]
fn explicit_environment_override_supersedes_prior_removal() {
    let spec = ManagedProcessSpec::new("env-remove-test", r"C:\Windows\System32\cmd.exe")
        .unwrap()
        .env_remove("WEBRIDGE_TEST_ENV")
        .unwrap()
        .env("webridge_test_env", "synthetic-value")
        .unwrap();
    assert!(spec.environment_removals.is_empty());
    let block = build_environment_block(&spec.environment, &spec.environment_removals).unwrap();
    let entries = block
        .0
        .split(|value| *value == 0)
        .filter(|entry| !entry.is_empty())
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>();
    assert!(
        entries
            .iter()
            .any(|entry| entry == "webridge_test_env=synthetic-value")
    );
}

#[test]
fn bounded_process_inherits_only_its_declared_output_handle() {
    let temp = std::env::temp_dir().join(format!(
        "webridge-handle-list-{}",
        NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&temp).unwrap();
    let marker = temp.join("started.txt");
    let (unrelated_read, unrelated_write) = create_bounded_output_pipe().unwrap();
    let command_dir = temp.clone();
    let command = thread::spawn(move || {
        run_bounded_command(
            Path::new(r"C:\Windows\System32\cmd.exe"),
            &[
                OsString::from("/d"),
                OsString::from("/s"),
                OsString::from("/c"),
                OsString::from("echo ready>started.txt & ping 127.0.0.1 -n 4 >nul & echo done"),
            ],
            &command_dir,
            Duration::from_secs(6),
            4096,
        )
    });

    let started = Instant::now();
    while !marker.is_file() && started.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.is_file(), "child did not reach its marker");
    close_handle(unrelated_write);

    let (eof_tx, eof_rx) = mpsc::channel();
    let unrelated_reader = unrelated_read as usize;
    let reader = thread::spawn(move || {
        let (bytes, _) = drain_bounded_output(unrelated_reader as HANDLE, 16);
        let _ = eof_tx.send(bytes);
    });
    let eof = eof_rx.recv_timeout(Duration::from_millis(750));
    let output = command.join().unwrap().unwrap();
    reader.join().unwrap();
    fs::remove_dir_all(&temp).unwrap();

    assert_eq!(eof.unwrap(), Vec::<u8>::new());
    assert_eq!(output.exit_code, 0);
    assert!(String::from_utf8_lossy(&output.output).contains("done"));
}
