use std::collections::HashMap;
use serde_json::Value;
use super::errors::{FacadeError, FacadeErrorCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrivateParameterKind {
    String,
    Integer,
    Boolean,
    StringArray,
    StringMap,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PrivateParameterContract {
    name: &'static str,
    kind: PrivateParameterKind,
    min_length: Option<u64>,
    minimum: Option<i64>,
    maximum: Option<i64>,
    enum_values: &'static [&'static str],
}

#[derive(Debug)]
pub(super) struct PrivateCapabilityContract {
    name: &'static str,
    required: &'static [&'static str],
    parameters: &'static [PrivateParameterContract],
}

pub(super) const fn private_parameter(
    name: &'static str,
    kind: PrivateParameterKind,
) -> PrivateParameterContract {
    PrivateParameterContract {
        name,
        kind,
        min_length: None,
        minimum: None,
        maximum: None,
        enum_values: &[],
    }
}

pub(super) const fn private_string(
    name: &'static str,
    min_length: Option<u64>,
    enum_values: &'static [&'static str],
) -> PrivateParameterContract {
    PrivateParameterContract {
        name,
        kind: PrivateParameterKind::String,
        min_length,
        minimum: None,
        maximum: None,
        enum_values,
    }
}

pub(super) const fn private_integer(
    name: &'static str,
    minimum: Option<i64>,
    maximum: Option<i64>,
) -> PrivateParameterContract {
    PrivateParameterContract {
        name,
        kind: PrivateParameterKind::Integer,
        min_length: None,
        minimum,
        maximum,
        enum_values: &[],
    }
}

const REQUIRED_PRIVATE_CAPABILITIES: &[PrivateCapabilityContract] = &[
    PrivateCapabilityContract {
        name: "server_info",
        required: &[],
        parameters: &[],
    },
    PrivateCapabilityContract {
        name: "check_exec_environment",
        required: &[],
        parameters: &[],
    },
    PrivateCapabilityContract {
        name: "get_default_cwd",
        required: &[],
        parameters: &[],
    },
    PrivateCapabilityContract {
        name: "set_default_cwd",
        required: &[],
        parameters: &[private_parameter("path", PrivateParameterKind::String)],
    },
    PrivateCapabilityContract {
        name: "read_file",
        required: &["path"],
        parameters: &[
            private_string("path", Some(1), &[]),
            private_integer("start_line", Some(1), None),
            private_integer("end_line", Some(1), None),
            private_integer("max_lines", Some(1), None),
            private_integer("max_bytes", Some(1), Some(1_048_576)),
        ],
    },
    PrivateCapabilityContract {
        name: "list_dir",
        required: &[],
        parameters: &[
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("include_hidden", PrivateParameterKind::Boolean),
            private_parameter("include_ignored", PrivateParameterKind::Boolean),
            private_parameter("max_depth", PrivateParameterKind::Integer),
            private_parameter("max_entries", PrivateParameterKind::Integer),
            private_parameter("recursive", PrivateParameterKind::Boolean),
            private_parameter("sort", PrivateParameterKind::String),
        ],
    },
    PrivateCapabilityContract {
        name: "list_files",
        required: &[],
        parameters: &[
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("patterns", PrivateParameterKind::StringArray),
            private_parameter("glob", PrivateParameterKind::String),
            private_parameter("exclude_patterns", PrivateParameterKind::StringArray),
            private_parameter("include_hidden", PrivateParameterKind::Boolean),
            private_parameter("include_ignored", PrivateParameterKind::Boolean),
            private_parameter("max_results", PrivateParameterKind::Integer),
            private_parameter("sort", PrivateParameterKind::String),
        ],
    },
    PrivateCapabilityContract {
        name: "search_text",
        required: &["query"],
        parameters: &[
            private_string("query", Some(1), &[]),
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("regex", PrivateParameterKind::Boolean),
            private_parameter("case_sensitive", PrivateParameterKind::Boolean),
            private_parameter("include_globs", PrivateParameterKind::StringArray),
            private_parameter("exclude_globs", PrivateParameterKind::StringArray),
            private_parameter("glob", PrivateParameterKind::String),
            private_parameter("context_lines", PrivateParameterKind::Integer),
            private_parameter("max_results", PrivateParameterKind::Integer),
            private_parameter("max_preview_bytes", PrivateParameterKind::Integer),
        ],
    },
    PrivateCapabilityContract {
        name: "apply_patch",
        required: &["patch"],
        parameters: &[
            private_string("patch", Some(1), &[]),
            private_parameter("dry_run", PrivateParameterKind::Boolean),
        ],
    },
    PrivateCapabilityContract {
        name: "exec_command",
        required: &["cmd"],
        parameters: &[
            private_string("cmd", Some(1), &[]),
            private_parameter("workdir", PrivateParameterKind::String),
            private_integer("timeout_ms", Some(1), Some(600_000)),
            private_integer("yield_time_ms", Some(0), Some(30_000)),
            private_integer("max_output_bytes", Some(1), Some(1_048_576)),
            private_parameter("stdin", PrivateParameterKind::String),
            private_parameter("env", PrivateParameterKind::StringMap),
        ],
    },
    PrivateCapabilityContract {
        name: "write_stdin",
        required: &["session_id"],
        parameters: &[
            private_string("session_id", Some(1), &[]),
            private_parameter("chars", PrivateParameterKind::String),
            private_integer("yield_time_ms", Some(0), Some(30_000)),
            private_integer("max_output_bytes", Some(1), Some(1_048_576)),
        ],
    },
    PrivateCapabilityContract {
        name: "kill_session",
        required: &["session_id"],
        parameters: &[
            private_string("session_id", Some(1), &[]),
            private_string("signal", None, &["TERM", "KILL", "INT"]),
            private_integer("wait_ms", Some(0), Some(30_000)),
            private_integer("max_output_bytes", Some(1), Some(1_048_576)),
        ],
    },
    PrivateCapabilityContract {
        name: "read_output",
        required: &["output_ref"],
        parameters: &[
            private_string("output_ref", Some(1), &[]),
            private_string("stream", None, &["stdout", "stderr"]),
            private_integer("offset", Some(0), None),
            private_integer("limit", Some(1), Some(1_048_576)),
        ],
    },
    PrivateCapabilityContract {
        name: "git_status",
        required: &[],
        parameters: &[
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("include_untracked", PrivateParameterKind::Boolean),
            private_parameter("max_entries", PrivateParameterKind::Integer),
        ],
    },
    PrivateCapabilityContract {
        name: "git_diff",
        required: &[],
        parameters: &[
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("paths", PrivateParameterKind::StringArray),
            private_parameter("staged", PrivateParameterKind::Boolean),
            private_parameter("unstaged", PrivateParameterKind::Boolean),
            private_parameter("context_lines", PrivateParameterKind::Integer),
            private_parameter("max_bytes", PrivateParameterKind::Integer),
        ],
    },
    PrivateCapabilityContract {
        name: "git_log",
        required: &[],
        parameters: &[
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("ref", PrivateParameterKind::String),
            private_parameter("max_count", PrivateParameterKind::Integer),
            private_parameter("skip", PrivateParameterKind::Integer),
        ],
    },
    PrivateCapabilityContract {
        name: "git_show",
        required: &[],
        parameters: &[
            private_parameter("rev", PrivateParameterKind::String),
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("paths", PrivateParameterKind::StringArray),
            private_parameter("context_lines", PrivateParameterKind::Integer),
            private_parameter("max_bytes", PrivateParameterKind::Integer),
        ],
    },
    PrivateCapabilityContract {
        name: "git_blame",
        required: &["path"],
        parameters: &[
            private_parameter("path", PrivateParameterKind::String),
            private_parameter("rev", PrivateParameterKind::String),
            private_parameter("start_line", PrivateParameterKind::Integer),
            private_parameter("end_line", PrivateParameterKind::Integer),
            private_parameter("max_lines", PrivateParameterKind::Integer),
        ],
    },
    PrivateCapabilityContract {
        name: "view_image",
        required: &["path"],
        parameters: &[
            private_string("path", Some(1), &[]),
            private_integer("max_bytes", Some(1_024), Some(10_485_760)),
            private_integer("max_width", Some(1), Some(10_000)),
            private_integer("max_height", Some(1), Some(10_000)),
            private_parameter("auto_resize", PrivateParameterKind::Boolean),
        ],
    },
];

pub fn validate_runtime_capabilities(catalog: &Value) -> Result<(), FacadeError> {
    let tools = catalog
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(runtime_capability_mismatch)?;
    let by_name = tools
        .iter()
        .filter_map(|tool| Some((tool.get("name")?.as_str()?.to_owned(), tool)))
        .collect::<HashMap<_, _>>();
    for contract in REQUIRED_PRIVATE_CAPABILITIES {
        let tool = by_name
            .get(contract.name)
            .copied()
            .ok_or_else(runtime_capability_mismatch)?;
        let schema = tool
            .get("inputSchema")
            .and_then(Value::as_object)
            .ok_or_else(runtime_capability_mismatch)?;
        if schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err(runtime_capability_mismatch());
        }
        let schema_properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .ok_or_else(runtime_capability_mismatch)?;
        let required = schema
            .get("required")
            .and_then(Value::as_array)
            .ok_or_else(runtime_capability_mismatch)?;
        let mut actual_required = required
            .iter()
            .map(|value| value.as_str().ok_or_else(runtime_capability_mismatch))
            .collect::<Result<Vec<_>, _>>()?;
        actual_required.sort_unstable();
        let mut expected_required = contract.required.to_vec();
        expected_required.sort_unstable();
        if actual_required != expected_required {
            return Err(runtime_capability_mismatch());
        }
        for parameter in contract.parameters {
            let property = schema_properties
                .get(parameter.name)
                .ok_or_else(runtime_capability_mismatch)?;
            if !private_parameter_schema_compatible(property, *parameter) {
                return Err(runtime_capability_mismatch());
            }
        }
    }
    Ok(())
}

pub(super) fn private_parameter_schema_compatible(schema: &Value, contract: PrivateParameterContract) -> bool {
    let type_compatible = match contract.kind {
        PrivateParameterKind::String => schema_accepts_type(schema, "string"),
        PrivateParameterKind::Integer => schema_accepts_type(schema, "integer"),
        PrivateParameterKind::Boolean => schema_accepts_type(schema, "boolean"),
        PrivateParameterKind::StringArray => {
            schema_accepts_type(schema, "array")
                && schema
                    .get("items")
                    .is_some_and(|items| schema_accepts_type(items, "string"))
        }
        PrivateParameterKind::StringMap => {
            schema_accepts_type(schema, "object")
                && schema
                    .get("additionalProperties")
                    .is_some_and(|items| schema_accepts_type(items, "string"))
        }
    };
    type_compatible
        && min_length_compatible(schema, contract.min_length)
        && integer_bounds_compatible(schema, contract.minimum, contract.maximum)
        && enum_values_compatible(schema, contract.enum_values)
}

pub(super) fn min_length_compatible(schema: &Value, expected: Option<u64>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    match schema.get("minLength") {
        None => true,
        Some(value) => value.as_u64().is_some_and(|actual| actual <= expected),
    }
}

pub(super) fn integer_bounds_compatible(
    schema: &Value,
    expected_minimum: Option<i64>,
    expected_maximum: Option<i64>,
) -> bool {
    if let Some(expected) = expected_minimum {
        if let Some(actual) = schema.get("minimum") {
            let Some(actual) = actual.as_f64() else {
                return false;
            };
            if actual > expected as f64 {
                return false;
            }
        }
    }
    if let Some(expected) = expected_maximum {
        if let Some(actual) = schema.get("maximum") {
            let Some(actual) = actual.as_f64() else {
                return false;
            };
            if actual < expected as f64 {
                return false;
            }
        }
    }
    true
}

pub(super) fn enum_values_compatible(schema: &Value, expected: &[&str]) -> bool {
    if expected.is_empty() {
        return true;
    }
    let Some(actual) = schema.get("enum") else {
        return true;
    };
    let Some(actual) = actual.as_array() else {
        return false;
    };
    expected
        .iter()
        .all(|expected| actual.iter().any(|value| value.as_str() == Some(*expected)))
}

pub(super) fn schema_accepts_type(schema: &Value, expected: &str) -> bool {
    match schema.get("type") {
        Some(Value::String(actual)) => actual == expected,
        Some(Value::Array(actual)) => actual.iter().any(|value| value.as_str() == Some(expected)),
        _ => false,
    }
}

pub(super) fn runtime_capability_mismatch() -> FacadeError {
    FacadeError::new(
        FacadeErrorCode::RuntimeCapabilityMismatch,
        "编码运行时能力与 WeBridge facade 不兼容",
        false,
    )
}
