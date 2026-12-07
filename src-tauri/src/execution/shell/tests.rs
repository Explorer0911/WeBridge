use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct FakeDiscovery {
    pwsh: Vec<PathBuf>,
    trusted: HashSet<PathBuf>,
    windows: Option<PathBuf>,
    cmd: Option<PathBuf>,
}

impl ShellDiscovery for FakeDiscovery {
    fn pwsh_candidates(&self) -> Vec<PathBuf> {
        self.pwsh.clone()
    }
    fn windows_powershell_candidate(&self) -> Option<PathBuf> {
        self.windows.clone()
    }
    fn cmd_candidate(&self) -> Option<PathBuf> {
        self.cmd.clone()
    }
    fn trusted_pwsh(&self, candidate: &Path) -> bool {
        self.trusted.contains(candidate)
    }
    fn trusted_windows_powershell(&self, candidate: &Path) -> bool {
        self.windows.as_deref() == Some(candidate)
    }
    fn trusted_cmd(&self, candidate: &Path) -> bool {
        self.cmd.as_deref() == Some(candidate)
    }
    fn trusted_management_module(&self, candidate: &Path) -> Option<PathBuf> {
        (self.trusted.contains(candidate) || self.windows.as_deref() == Some(candidate)).then(
            || {
                candidate
                    .parent()
                    .unwrap_or_else(|| Path::new(r"C:\\trusted"))
                    .join("Modules")
                    .join("Microsoft.PowerShell.Management")
                    .join("Microsoft.PowerShell.Management.psd1")
            },
        )
    }
}

#[derive(Clone)]
struct FakeProbe {
    versions: HashMap<PathBuf, SemanticVersion>,
    probed: Arc<Mutex<Vec<PathBuf>>>,
}

impl ShellVersionProbe for FakeProbe {
    fn probe_powershell_core(&self, executable: &Path) -> Option<SemanticVersion> {
        self.probed.lock().unwrap().push(executable.to_path_buf());
        self.versions.get(executable).copied()
    }
}

fn version(value: &str) -> SemanticVersion {
    SemanticVersion::parse(value).unwrap()
}

#[test]
fn semantic_version_is_numeric_not_lexical() {
    assert!(version("7.10.0") > version("7.9.99"));
    assert!(version("8.0.0.1") > version("8.0.0"));
}

#[test]
fn auto_chooses_highest_trusted_core_and_never_probes_untrusted_path_candidate() {
    let malicious = PathBuf::from(r"C:\attacker\pwsh.exe");
    let core7 = PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");
    let core8 = PathBuf::from(r"C:\Program Files\PowerShell\8\pwsh.exe");
    let probed = Arc::new(Mutex::new(Vec::new()));
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![malicious.clone(), core7.clone(), core8.clone()],
            trusted: [core7.clone(), core8.clone()].into_iter().collect(),
            windows: Some(PathBuf::from(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            )),
            cmd: Some(PathBuf::from(r"C:\Windows\System32\cmd.exe")),
        },
        FakeProbe {
            versions: [
                (core7.clone(), version("7.5.1")),
                (core8.clone(), version("8.0.0")),
            ]
            .into_iter()
            .collect(),
            probed: Arc::clone(&probed),
        },
    );
    let resolved = resolver.resolve(ShellSelector::Auto).unwrap();
    assert_eq!(resolved.executable, core8);
    assert!(!probed.lock().unwrap().contains(&malicious));
}

#[test]
fn broker_shell_preparation_never_runs_version_probe_under_ordinary_token() {
    let core7 = PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");
    let core81 = PathBuf::from(r"C:\Program Files\PowerShell\8.1\pwsh.exe");
    let probed = Arc::new(Mutex::new(Vec::new()));
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![core7.clone(), core81.clone()],
            trusted: [core7, core81.clone()].into_iter().collect(),
            windows: None,
            cmd: Some(PathBuf::from(r"C:\Windows\System32\cmd.exe")),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::clone(&probed),
        },
    );
    let direct = ShellExecutor::new(resolver)
        .broker_direct_spec(&ShellExecutionSpec {
            shell: ShellSelector::Pwsh,
            command: "Write-Output LB012_BROKER_SHELL".into(),
            cwd: PathBuf::from(r"C:\Windows\Temp"),
            timeout_ms: 1_000,
            max_output_bytes: 4_096,
        })
        .unwrap();
    assert_eq!(direct.program, core81);
    assert!(probed.lock().unwrap().is_empty());
    assert!(
        direct
            .args
            .last()
            .unwrap()
            .to_string_lossy()
            .ends_with("Write-Output LB012_BROKER_SHELL")
    );
}

#[test]
fn production_core_discovery_is_not_path_authoritative() {
    let source = include_str!("../shell.rs");
    let discovery = source
        .split("impl ShellDiscovery for SystemShellDiscovery")
        .nth(1)
        .and_then(|tail| tail.split("impl ShellVersionProbe").next())
        .expect("production shell discovery source exists");
    assert!(!discovery.contains("var_os(\"PATH\")"));
    assert!(!discovery.contains("split_paths"));
    assert!(discovery.contains("trusted_powershell_root"));
}

#[test]
fn selectors_and_fallbacks_are_deterministic() {
    let win = PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: Some(win.clone()),
            cmd: Some(cmd.clone()),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    assert_eq!(
        resolver.resolve(ShellSelector::Auto).unwrap().executable,
        win
    );
    assert_eq!(
        resolver.resolve(ShellSelector::Powershell).unwrap().kind,
        ResolvedShellKind::WindowsPowerShell
    );
    assert!(matches!(
        resolver.resolve(ShellSelector::Pwsh),
        Err(ShellResolveError::NoShellAvailable)
    ));
    assert_eq!(
        resolver
            .resolve(ShellSelector::WindowsPowershell)
            .unwrap()
            .kind,
        ResolvedShellKind::WindowsPowerShell
    );
    assert_eq!(
        resolver.resolve(ShellSelector::Cmd).unwrap().executable,
        cmd
    );

    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: None,
            cmd: Some(cmd.clone()),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    assert_eq!(
        resolver.resolve(ShellSelector::Auto).unwrap().executable,
        cmd
    );
    assert!(matches!(
        resolver.resolve(ShellSelector::Powershell),
        Err(ShellResolveError::NoShellAvailable)
    ));
}

#[test]
fn shell_spec_exposes_only_logical_selector_not_executable_path() {
    let value = serde_json::to_value(ShellExecutionSpec {
        shell: ShellSelector::Pwsh,
        command: "Get-Location".into(),
        cwd: PathBuf::from(r"C:\work"),
        timeout_ms: 1000,
        max_output_bytes: 4096,
    })
    .unwrap();
    assert_eq!(value["shell"], "pwsh");
    assert!(value.get("program").is_none());
    assert!(value.get("executable").is_none());
    assert!(
        serde_json::from_value::<ShellExecutionSpec>(serde_json::json!({
            "shell":"C:\\attacker\\pwsh.exe",
            "command":"whoami",
            "cwd":"C:\\work",
            "timeout_ms":1000,
            "max_output_bytes":4096
        }))
        .is_err()
    );
}

#[test]
fn no_candidate_fails_closed_without_install_or_update_fallback() {
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: None,
            cmd: None,
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    assert!(matches!(
        resolver.resolve(ShellSelector::Auto),
        Err(ShellResolveError::NoShellAvailable)
    ));
}

#[test]
fn direct_process_and_shell_specs_are_structurally_separate() {
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: None,
            cmd: Some(cmd.clone()),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    let executor = ShellExecutor::new(resolver);
    let shell = ShellExecutionSpec {
        shell: ShellSelector::Cmd,
        command: "echo ok".into(),
        cwd: PathBuf::from(r"C:\work"),
        timeout_ms: 1000,
        max_output_bytes: 4096,
    };
    let direct = executor.direct_spec(&shell).unwrap();
    assert_eq!(direct.program, cmd);
    assert_eq!(direct.args[0], OsString::from("/d"));
    assert_ne!(
        std::any::TypeId::of::<DirectProcessSpec>(),
        std::any::TypeId::of::<ShellExecutionSpec>()
    );
}

#[test]
fn powershell_runtime_invocation_encodes_user_text_for_single_parse_and_utf8_prologue() {
    let win = PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: Some(win),
            cmd: Some(cmd.clone()),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    let executor = ShellExecutor::new(resolver);
    let user = "Write-Output \"a|b\"; Write-Output \"a&b\"; Write-Output 'q|b'; Write-Output 'q&b'; Write-Output '中文输出✓'";
    let invocation = executor
        .runtime_invocation(&ShellExecutionSpec {
            shell: ShellSelector::WindowsPowershell,
            command: user.into(),
            cwd: PathBuf::from(r"C:\work"),
            timeout_ms: 1000,
            max_output_bytes: 4096,
        })
        .unwrap();
    assert_eq!(invocation.comspec, cmd);
    assert!(!invocation.command_line.contains("a|b"));
    assert!(!invocation.command_line.contains("a&b"));
    assert!(!invocation.command_line.contains("中文输出"));
    let encoded = invocation.command_line.split_whitespace().last().unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    assert_eq!(bytes.len() % 2, 0);
    let units = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect::<Vec<_>>();
    let decoded = String::from_utf16(&units).unwrap();
    assert!(
        decoded
            .starts_with("[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false);")
    );
    assert!(!decoded.contains("PSModuleAutoLoadingPreference"));
    assert!(!decoded.contains("Import-Module"));
    assert!(decoded.contains("OutputEncoding"));
    assert!(decoded.ends_with(user));
}

#[test]
fn ordinary_powershell_direct_spec_preserves_current_user_language_surface() {
    let win = PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: Some(win),
            cmd: Some(cmd),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    let executor = ShellExecutor::new(resolver);
    let user = "Write-Output 'LB_DIRECT_USER'";
    let direct = executor
        .direct_spec(&ShellExecutionSpec {
            shell: ShellSelector::WindowsPowershell,
            command: user.into(),
            cwd: PathBuf::from(r"C:\workspace"),
            timeout_ms: 1_000,
            max_output_bytes: 4_096,
        })
        .unwrap();
    let script = direct.args.last().unwrap().to_string_lossy();
    assert!(
        script
            .starts_with("[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false);")
    );
    assert!(!script.contains("PSModuleAutoLoadingPreference"));
    assert!(!script.contains("Import-Module"));
    assert!(script.contains("OutputEncoding"));
    assert!(script.ends_with(user));
}

#[test]
fn cmd_runtime_invocation_preserves_native_nul_device_redirection() {
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: None,
            cmd: Some(cmd.clone()),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    let executor = ShellExecutor::new(resolver);
    let invocation = executor
        .runtime_invocation(&ShellExecutionSpec {
            shell: ShellSelector::Cmd,
            command: "echo ok>nul && echo done 2> NUL".into(),
            cwd: PathBuf::from(r"C:\work"),
            timeout_ms: 1000,
            max_output_bytes: 4096,
        })
        .unwrap();
    assert_eq!(invocation.comspec, cmd);
    assert_eq!(invocation.command_line, "echo ok>nul && echo done 2> NUL");
    assert_eq!(invocation.output_encoding, "windows_oem");
    assert!(!invocation.command_line.contains("nul.geminibridge"));
}

#[test]
fn cmd_runtime_invocation_keeps_user_text_raw_and_binds_trusted_comspec() {
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let resolver = ShellResolver::new(
        FakeDiscovery {
            pwsh: vec![],
            trusted: HashSet::new(),
            windows: None,
            cmd: Some(cmd.clone()),
        },
        FakeProbe {
            versions: HashMap::new(),
            probed: Arc::new(Mutex::new(Vec::new())),
        },
    );
    let executor = ShellExecutor::new(resolver);
    let command = "echo a^|b & echo a^&b";
    let invocation = executor
        .runtime_invocation(&ShellExecutionSpec {
            shell: ShellSelector::Cmd,
            command: command.into(),
            cwd: PathBuf::from(r"C:\work"),
            timeout_ms: 1000,
            max_output_bytes: 4096,
        })
        .unwrap();
    assert_eq!(invocation.comspec, cmd);
    assert_eq!(invocation.command_line, command);
    assert_eq!(invocation.output_encoding, "windows_oem");
}
