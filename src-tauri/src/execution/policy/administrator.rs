use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::execution::shell::ShellSelector;
use crate::filesystem::policy::FilesystemPathPolicy;
use crate::privilege::{
    ElevatedExecSpec, MAX_ELEVATED_OUTPUT_BYTES, MAX_ELEVATED_STRING_BYTES,
    MAX_ELEVATED_TIMEOUT_MS, PrivilegedFilesystemSpec,
};

use super::explicit_control_plane_reference;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdministratorShellRequest {
    operation: String,
    shell: ShellSelector,
    command: String,
    workdir: String,
    timeout_ms: u32,
    max_output_bytes: u32,
}

pub(super) fn reviewed_elevated_exec(arguments: &Value) -> bool {
    let Some(operation) = arguments.get("operation").and_then(Value::as_str) else {
        return reviewed_legacy_elevated_exec(arguments);
    };
    match operation {
        "process" => reviewed_administrator_process(arguments),
        "shell" => reviewed_administrator_shell(arguments),
        "filesystem" => reviewed_administrator_filesystem(arguments),
        _ => false,
    }
}

fn reviewed_legacy_elevated_exec(arguments: &Value) -> bool {
    let Ok(spec) = serde_json::from_value::<ElevatedExecSpec>(arguments.clone()) else {
        return false;
    };
    if spec.validate().is_err() || spec.workdir.is_some() {
        return false;
    }
    let Some(trusted_program) = reviewed_elevated_program() else {
        return false;
    };
    let Ok(trusted_program) = trusted_program.canonicalize() else {
        return false;
    };
    let requested = Path::new(&spec.program);
    let Ok(metadata) = fs::symlink_metadata(requested) else {
        return false;
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return false;
    }
    let Ok(requested) = requested.canonicalize() else {
        return false;
    };
    if !same_windows_path(&requested, &trusted_program) {
        return false;
    }
    spec.args.is_empty()
        || matches!(
            spec.args.as_slice(),
            [arg] if matches!(arg.as_str(), "/all" | "/groups" | "/priv" | "/user")
        )
}

fn reviewed_administrator_process(arguments: &Value) -> bool {
    let Some(mut object) = arguments.as_object().cloned() else {
        return false;
    };
    if object.remove("operation").as_ref().and_then(Value::as_str) != Some("process") {
        return false;
    }
    let Ok(spec) = serde_json::from_value::<ElevatedExecSpec>(Value::Object(object)) else {
        return false;
    };
    if spec.validate().is_err()
        || explicit_control_plane_reference(&spec.program)
        || spec
            .args
            .iter()
            .any(|arg| explicit_control_plane_reference(arg))
        || spec
            .workdir
            .as_deref()
            .is_some_and(explicit_control_plane_reference)
    {
        return false;
    }
    let Some(requested) = canonical_regular_file(Path::new(&spec.program)) else {
        return false;
    };
    let Some(trusted_program) =
        reviewed_elevated_program().and_then(|path| canonical_regular_file(&path))
    else {
        return false;
    };
    // An arbitrary Administrator-token executable is opaque to the PEP: it can
    // locate WeBridge state internally without placing that target in argv.
    // Therefore direct process execution is intentionally limited to the one
    // frozen read-only identity diagnostic. General administrator maintenance
    // remains available through the statically reviewed shell route.
    if !same_windows_path(&requested, &trusted_program) {
        return false;
    }
    if let Some(workdir) = spec.workdir.as_deref() {
        let workdir = Path::new(workdir);
        if !workdir.is_absolute()
            || !workdir.is_dir()
            || explicit_control_plane_reference(workdir.to_string_lossy().as_ref())
        {
            return false;
        }
    }
    spec.args.is_empty()
        || matches!(
            spec.args.as_slice(),
            [arg] if matches!(arg.as_str(), "/all" | "/groups" | "/priv" | "/user")
        )
}

fn reviewed_administrator_shell(arguments: &Value) -> bool {
    let Ok(request) = serde_json::from_value::<AdministratorShellRequest>(arguments.clone()) else {
        return false;
    };
    if request.operation != "shell"
        || request.command.is_empty()
        || request.command.len() > MAX_ELEVATED_STRING_BYTES
        || request.command.as_bytes().contains(&0)
        || request.timeout_ms == 0
        || request.timeout_ms > MAX_ELEVATED_TIMEOUT_MS
        || request.max_output_bytes == 0
        || request.max_output_bytes > MAX_ELEVATED_OUTPUT_BYTES
        || explicit_control_plane_reference_obfuscated(&request.command)
        || explicit_control_plane_reference(&request.workdir)
        || administrator_shell_dynamic_target_construction(request.shell, &request.command)
    {
        return false;
    }
    let workdir = Path::new(&request.workdir);
    if !workdir.is_absolute()
        || !workdir.is_dir()
        || request.workdir.starts_with(r"\\?\")
        || request.workdir.contains(['\n', '\r'])
        || request.workdir.as_bytes().contains(&0)
    {
        return false;
    }
    true
}

fn administrator_shell_dynamic_target_construction(shell: ShellSelector, command: &str) -> bool {
    match shell {
        ShellSelector::Cmd => administrator_cmd_dynamic_target_construction(command),
        ShellSelector::Auto
        | ShellSelector::Powershell
        | ShellSelector::Pwsh
        | ShellSelector::WindowsPowershell => {
            administrator_powershell_dynamic_target_construction(command)
                || static_nested_cmd_inner(command).is_some_and(|inner| {
                    administrator_cmd_dynamic_target_construction(nested_cmd_body(inner))
                })
        }
    }
}

fn administrator_powershell_dynamic_target_construction(command: &str) -> bool {
    // Administrator Shell requests must be statically reviewable. These are
    // PowerShell language surfaces that can synthesize a path/command after the
    // PEP decision, so allowing them would make control_plane_mutation=deny_always
    // depend on request spelling rather than the executed target.
    if command.chars().any(|ch| {
        matches!(
            ch,
            '$' | '`' | '+' | '@' | '(' | ')' | '{' | '}' | '[' | ']'
        )
    }) {
        return true;
    }
    let lower = command.to_ascii_lowercase();
    [
        "invoke-expression",
        " iex ",
        "set-variable",
        "new-variable",
        "set-alias",
        "new-alias",
        "invoke-command",
        "foreach-object",
        "start-process",
        " -join ",
        " -f ",
        "function ",
        "filter ",
        "workflow ",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn administrator_cmd_dynamic_target_construction(command: &str) -> bool {
    if command.chars().any(|ch| matches!(ch, '%' | '!' | '^')) {
        return true;
    }
    command
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '&' | '|' | '(' | ')' | ';'))
        .filter(|word| !word.is_empty())
        .any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "call" | "for" | "setlocal"
            )
        })
}

fn reviewed_administrator_filesystem(arguments: &Value) -> bool {
    let Some(mut object) = arguments.as_object().cloned() else {
        return false;
    };
    if object.remove("operation").as_ref().and_then(Value::as_str) != Some("filesystem") {
        return false;
    }
    let Ok(spec) = serde_json::from_value::<PrivilegedFilesystemSpec>(Value::Object(object)) else {
        return false;
    };
    spec.validate().is_ok()
        && FilesystemPathPolicy::allows(&spec.path)
        && spec
            .destination
            .as_deref()
            .is_none_or(FilesystemPathPolicy::allows)
}

fn static_nested_cmd_inner(command: &str) -> Option<&str> {
    let trimmed = command.trim();
    let (program, rest) = if let Some(quoted) = trimmed.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], &quoted[end + 1..])
    } else {
        let end = trimmed.find(char::is_whitespace)?;
        (&trimmed[..end], &trimmed[end..])
    };
    let program = program.rsplit(['\\', '/']).next().unwrap_or(program);
    if !matches!(program.to_ascii_lowercase().as_str(), "cmd" | "cmd.exe") {
        return None;
    }
    let rest = rest.trim_start();
    let switch_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    if !matches!(
        rest[..switch_end].to_ascii_lowercase().as_str(),
        "/c" | "/k"
    ) {
        return None;
    }
    let inner = rest[switch_end..].trim_start();
    (!inner.is_empty()).then_some(inner)
}

fn nested_cmd_body(inner: &str) -> &str {
    let inner = inner.trim();
    inner
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .filter(|value| !value.is_empty())
        .unwrap_or(inner)
}

fn explicit_control_plane_reference_obfuscated(value: &str) -> bool {
    if explicit_control_plane_reference(value) {
        return true;
    }
    let compact = value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect::<String>();
    [
        "geminibridge",
        "webridge",
        "comgeminibridgedesktop",
        "comwebridgedesktop",
        "runtimepolicytoml",
        "runtimemanifesttoml",
        "startupprofilejson",
    ]
    .iter()
    .any(|marker| compact.contains(marker))
}

fn canonical_regular_file(path: &Path) -> Option<PathBuf> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    path.canonicalize().ok()
}

fn trusted_system_program(name: &str) -> Option<PathBuf> {
    let mut buffer = [0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return None;
    }
    let root = PathBuf::from(OsString::from_wide(&buffer[..length]));
    let program = root.join(name);
    canonical_regular_file(&program).map(|_| program)
}

pub fn reviewed_elevated_program() -> Option<PathBuf> {
    // Legacy profile retained for schema32/architecture compatibility; schema33 typed routes use
    // the administrator gateway above rather than expanding this diagnostic allowlist.
    trusted_system_program("whoami.exe")
}

fn same_windows_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

#[cfg(test)]
mod administrator_gateway_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_routes_allow_administrator_os_scope_and_deny_webridge_control_plane() {
        let whoami = reviewed_elevated_program()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(reviewed_elevated_exec(&json!({
            "operation":"process","program":whoami,"args":["/user"],"workdir":null,
            "timeout_ms":1000,"max_output_bytes":4096
        })));
        assert!(reviewed_elevated_exec(&json!({
            "operation":"shell","shell":"cmd","command":"whoami /user",
            "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
        })));
        assert!(reviewed_elevated_exec(&json!({
            "operation":"filesystem","action":"read_file","path":"C:\\Windows\\win.ini",
            "destination":null,"content_base64":null,"recursive":false
        })));
        assert!(!reviewed_elevated_exec(&json!({
            "operation":"shell","shell":"powershell",
            "command":"Set-Content C:/ProgramData/GeminiBridge/settings.json x",
            "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
        })));
        assert!(!reviewed_elevated_exec(&json!({
            "operation":"filesystem","action":"delete","path":"C:\\ProgramData\\GeminiBridge",
            "destination":null,"content_base64":null,"recursive":true
        })));
    }

    #[test]
    fn administrator_shell_rejects_dynamic_or_obfuscated_control_plane_targets() {
        for command in [
            "$a='Local'; $b='Bridge'; Set-Content ('C:\\ProgramData\\'+$a+$b+'\\settings.json') x",
            "Set-Content ('C:\\ProgramData\\WeB'+'ridge\\settings.json') x",
        ] {
            assert!(
                !reviewed_elevated_exec(&json!({
                    "operation":"shell","shell":"powershell","command":command,
                    "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
                })),
                "{command}"
            );
        }
        for command in [
            "set a=Local&set b=Bridge&del C:\\ProgramData\\%a%%b%\\settings.json",
            "del C:\\ProgramData\\WeB\"ri\"dge\\settings.json",
        ] {
            assert!(
                !reviewed_elevated_exec(&json!({
                    "operation":"shell","shell":"cmd","command":command,
                    "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
                })),
                "{command}"
            );
        }
        for (shell, command) in [
            ("cmd", "whoami /user"),
            ("cmd", "sc.exe query wuauserv"),
            ("powershell", "Get-Service wuauserv"),
        ] {
            assert!(
                reviewed_elevated_exec(&json!({
                    "operation":"shell","shell":shell,"command":command,
                    "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
                })),
                "{shell}: {command}"
            );
        }
    }

    #[test]
    fn direct_process_is_frozen_to_read_only_identity_diagnostic() {
        assert!(!reviewed_elevated_exec(&json!({
            "operation":"process","program":"C:\\Windows\\System32\\cmd.exe",
            "args":["/c","whoami"],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096
        })));
        let system_reg = trusted_system_program("reg.exe").unwrap();
        assert!(!reviewed_elevated_exec(&json!({
            "operation":"process","program":system_reg.to_string_lossy(),
            "args":["query","HKLM\\Software\\Microsoft"],"workdir":null,
            "timeout_ms":1000,"max_output_bytes":4096
        })));
        let opaque_helper = std::env::current_exe().unwrap();
        assert!(!reviewed_elevated_exec(&json!({
            "operation":"process","program":opaque_helper.to_string_lossy(),
            "args":[],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096
        })));
        assert!(reviewed_elevated_exec(&json!({
            "operation":"shell","shell":"cmd","command":"reg.exe query HKLM\\Software\\Microsoft",
            "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
        })));
    }
}
