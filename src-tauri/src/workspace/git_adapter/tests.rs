use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_repo() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "geminibridge-schema28-blame-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn git(root: &Path, args: &[&str]) {
    let executable = find_git_executable().expect("git.exe for schema28 blame fixture");
    let args = args.iter().map(os).collect::<Vec<_>>();
    let output =
        run_bounded_command(&executable, &args, root, Duration::from_secs(5), 64 * 1024)
            .unwrap();
    assert_eq!(
        output.exit_code,
        0,
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.output)
    );
}

#[test]
fn schema33_git_resolver_keeps_workspace_and_broker_path_domains_separate() {
    let base = temp_repo();
    let workspace = base.join("workspace");
    let outside_repo = base.join("outside-repo");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&outside_repo).unwrap();
    git(&outside_repo, &["init"]);

    let workspace_resolver = GitRepositoryResolver::new(&workspace).unwrap();
    assert!(matches!(
        workspace_resolver.resolve_existing(outside_repo.to_string_lossy().as_ref()),
        Err(ResolveError::OutsideWorkspace)
    ));

    let broker_resolver =
        GitRepositoryResolver::from_authority(WorkspaceResolver::broker_administrator());
    let location = broker_resolver
        .resolve_existing(outside_repo.to_string_lossy().as_ref())
        .unwrap();
    let resolved = broker_resolver
        .repository_for(location)
        .unwrap()
        .expect("outside repository");
    assert_eq!(
        resolved.repository.canonical_root,
        fs::canonicalize(&outside_repo).unwrap()
    );
    assert!(
        broker_resolver
            .authority
            .display_path(&resolved.repository.canonical_root)
            .unwrap()
            .contains("outside-repo")
    );

    fs::remove_dir_all(base).unwrap();
}

#[test]
fn blame_ranges_are_one_based_inclusive_and_invalid_reverse_range_fails_closed() {
    let root = temp_repo();
    git(&root, &["init"]);
    git(&root, &["config", "user.email", "schema28@example.invalid"]);
    git(&root, &["config", "user.name", "GeminiBridge Schema28"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    fs::write(
        root.join("blame.txt"),
        b"line1\nline2\nline3\nline4\nline5\nline6\n",
    )
    .unwrap();
    git(&root, &["add", "blame.txt"]);
    git(&root, &["commit", "-m", "schema28 blame fixture"]);

    let one = handle_git_tool(
        &root,
        "git_blame",
        &json!({"path":"blame.txt","start_line":5,"end_line":5,"max_lines":200}),
    )
    .unwrap();
    assert_eq!(one["isError"], false, "{one:#?}");
    let rows = one["structuredContent"]["lines"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{one:#?}");
    assert_eq!(rows[0]["line"], 5);
    assert_eq!(rows[0]["content"], "line5");
    assert_eq!(one["structuredContent"]["start_line"], 5);
    assert_eq!(one["structuredContent"]["end_line"], 5);

    let three = handle_git_tool(
        &root,
        "git_blame",
        &json!({"path":"blame.txt","start_line":1,"end_line":3,"max_lines":200}),
    )
    .unwrap();
    let rows = three["structuredContent"]["lines"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{three:#?}");
    assert_eq!(
        rows.iter()
            .map(|row| row["line"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    let invalid = handle_git_tool(
        &root,
        "git_blame",
        &json!({"path":"blame.txt","start_line":5,"end_line":3,"max_lines":200}),
    )
    .unwrap();
    assert_eq!(invalid["isError"], true);
    assert_eq!(
        invalid["structuredContent"]["error"]["code"],
        "INVALID_ARGUMENT"
    );

    let past_eof = handle_git_tool(
        &root,
        "git_blame",
        &json!({"path":"blame.txt","start_line":999,"end_line":1000,"max_lines":200}),
    )
    .unwrap();
    assert_eq!(past_eof["isError"], true, "{past_eof:#?}");

    for (tool, arguments) in [
        ("git_show", json!({"path":".","rev":"definitely-not-a-ref"})),
        ("git_log", json!({"path":".","ref":"definitely-not-a-ref"})),
    ] {
        let missing = handle_git_tool(&root, tool, &arguments).unwrap();
        assert_eq!(missing["isError"], true, "{tool}: {missing:#?}");
        assert_eq!(missing["structuredContent"]["ok"], false);
    }

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn git_show_unicode_deleted_path_uses_nul_delimited_machine_metadata() {
    let root = temp_repo();
    git(&root, &["init"]);
    git(&root, &["config", "user.email", "unicode@example.invalid"]);
    git(&root, &["config", "user.name", "GeminiBridge Unicode"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join("B.txt"), b"before\n").unwrap();
    fs::write(root.join("中文.txt"), b"delete me\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "unicode base"]);
    fs::write(root.join("B.txt"), b"after\n").unwrap();
    fs::remove_file(root.join("中文.txt")).unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "unicode delete"]);

    let shown = handle_git_tool(
        &root,
        "git_show",
        &json!({"path":".","rev":"HEAD","include_patch":true}),
    )
    .unwrap();
    assert_eq!(shown["isError"], false, "{shown:#?}");
    let files = shown["structuredContent"]["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "B.txt" && file["status"] == "modified"),
        "{files:#?}"
    );
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "中文.txt" && file["status"] == "deleted"),
        "{files:#?}"
    );
    assert!(
        !files
            .iter()
            .any(|file| file["path"] == "B.txt" && file["status"] == "deleted"),
        "{files:#?}"
    );
    assert!(
        shown["structuredContent"]["content"]
            .as_str()
            .is_some_and(|content| content.contains("deleted file mode"))
    );

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn git_status_preserves_unicode_arrow_and_rename_paths() {
    let root = temp_repo();
    git(&root, &["init"]);
    git(&root, &["config", "user.email", "status@example.invalid"]);
    git(&root, &["config", "user.name", "GeminiBridge Status"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    let original = "测试 old.txt";
    let renamed = "重命名 new.txt";
    let untracked = "未跟踪 文件.txt";
    fs::write(root.join(original), b"tracked\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "status fixture"]);
    git(&root, &["mv", original, renamed]);
    fs::write(root.join(untracked), b"untracked\n").unwrap();

    let status = handle_git_tool(
        &root,
        "git_status",
        &json!({"path":".","include_untracked":true}),
    )
    .unwrap();
    assert_eq!(status["isError"], false, "{status:#?}");
    let entries = status["structuredContent"]["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| { entry["path"] == renamed && entry["original_path"] == original }),
        "{entries:#?}"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry["path"] == untracked && entry["original_path"].is_null()),
        "{entries:#?}"
    );
    assert!(entries.iter().all(|entry| {
        !entry["path"]
            .as_str()
            .is_some_and(|path| path.contains("\\346") || path.starts_with('"'))
    }));
    let machine = b"## main\0R  to -> literal.txt\0from -> literal.txt\0";
    let (_, special) = parse_status_porcelain_v1_z(machine, false).unwrap();
    assert_eq!(special[0]["path"], "to -> literal.txt");
    assert_eq!(special[0]["original_path"], "from -> literal.txt");
    fs::remove_dir_all(root).unwrap();
}
