use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::runtime::run_bounded_command;
use crate::workspace::WorkspaceValidator;

use super::path_authority::{PathAuthorityError, WorkspaceResolver};

mod helpers;
mod operations;
use helpers::*;
use operations::*;

const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;
const DEFAULT_TEXT_BYTES: usize = 256 * 1024;
const DEFAULT_MAX_LINES: usize = 2_000;

#[cfg(test)]
pub(crate) fn handle_git_tool(workspace: &Path, name: &str, arguments: &Value) -> Option<Value> {
    let authority = match crate::workspace::WorkspaceResolver::active_workspace(workspace) {
        Ok(authority) => authority,
        Err(error) => return Some(resolve_error(authority_error(error))),
    };
    handle_git_tool_with_authority(&authority, name, arguments)
}

pub(crate) fn handle_git_tool_with_authority(
    authority: &WorkspaceResolver,
    name: &str,
    arguments: &Value,
) -> Option<Value> {
    if !matches!(
        name,
        "git_status" | "git_diff" | "git_log" | "git_show" | "git_blame"
    ) {
        return None;
    }
    let Some(arguments) = arguments.as_object() else {
        return Some(tool_error("INVALID_ARGUMENT", "Git 工具参数必须是对象"));
    };
    let resolver = GitRepositoryResolver::from_authority(authority.clone());
    match name {
        "git_status" => git_status(&resolver, arguments),
        "git_diff" => git_diff(&resolver, arguments),
        "git_log" => git_log(&resolver, arguments),
        "git_show" => git_show(&resolver, arguments),
        "git_blame" => git_blame(&resolver, arguments),
        _ => None,
    }
}

pub(crate) fn changed_paths_with_authority(
    authority: &WorkspaceResolver,
    path: &str,
) -> Result<Vec<String>, String> {
    let result = handle_git_tool_with_authority(
        authority,
        "git_status",
        &json!({"path":path,"include_untracked":true,"max_entries":10_000}),
    )
    .ok_or_else(|| "git status unavailable".to_string())?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err("git status failed".into());
    }
    let mut paths = result
        .pointer("/structuredContent/entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("path").and_then(Value::as_str))
        .map(str::to_string)
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolveError {
    InvalidPath,
    NotFound,
    OutsideWorkspace,
    ReparseEscape,
    RepositoryMismatch,
    InvalidRepository,
}

#[derive(Debug, Clone)]
struct ResolvedLocation {
    canonical: PathBuf,
    discovery_dir: PathBuf,
    is_dir: bool,
    display: String,
}

#[derive(Debug, Clone)]
struct GitRepository {
    canonical_root: PathBuf,
    execution_root: PathBuf,
}

#[derive(Debug, Clone)]
struct ResolvedRepositoryLocation {
    repository: GitRepository,
    location: ResolvedLocation,
    pathspec: Option<String>,
}

pub(crate) struct GitRepositoryResolver {
    authority: WorkspaceResolver,
}

impl GitRepositoryResolver {
    #[cfg(test)]
    fn new(workspace: &Path) -> Result<Self, ResolveError> {
        let authority = crate::workspace::WorkspaceResolver::active_workspace(workspace)
            .map_err(authority_error)?;
        Ok(Self::from_authority(authority))
    }

    fn from_authority(authority: WorkspaceResolver) -> Self {
        Self { authority }
    }

    fn resolve_existing(&self, raw: &str) -> Result<ResolvedLocation, ResolveError> {
        self.resolve(raw, false)
    }

    fn resolve_allow_missing(&self, raw: &str) -> Result<ResolvedLocation, ResolveError> {
        self.resolve(raw, true)
    }

    fn resolve(&self, raw: &str, allow_missing: bool) -> Result<ResolvedLocation, ResolveError> {
        let candidate = self.authority.input_path(raw).map_err(authority_error)?;

        let (existing, suffix, full_exists) = nearest_existing_ancestor(&candidate)?;
        if !allow_missing && !full_exists {
            return Err(ResolveError::NotFound);
        }
        let canonical_existing = fs::canonicalize(&existing).map_err(|_| ResolveError::NotFound)?;
        if !self.authority.allows_canonical(&canonical_existing) {
            return Err(ResolveError::OutsideWorkspace);
        }
        let metadata = fs::metadata(&existing).map_err(|_| ResolveError::NotFound)?;
        if !metadata.is_dir() && !suffix.is_empty() {
            return Err(ResolveError::NotFound);
        }
        let canonical = suffix
            .iter()
            .fold(canonical_existing.clone(), |path, part| path.join(part));
        if !self.authority.allows_canonical(&canonical) {
            return Err(ResolveError::OutsideWorkspace);
        }
        let full_metadata = if full_exists {
            fs::metadata(&candidate).ok()
        } else {
            None
        };
        let is_dir = full_metadata
            .as_ref()
            .is_some_and(|metadata| metadata.is_dir());
        let discovery_dir = if full_exists && !is_dir {
            canonical
                .parent()
                .ok_or(ResolveError::InvalidPath)?
                .to_path_buf()
        } else if full_exists {
            canonical.clone()
        } else if metadata.is_dir() {
            canonical_existing
        } else {
            return Err(ResolveError::NotFound);
        };
        let display = self
            .authority
            .display_path(&canonical)
            .map_err(authority_error)?;
        Ok(ResolvedLocation {
            canonical,
            discovery_dir,
            is_dir,
            display: if display.is_empty() {
                ".".to_string()
            } else {
                display
            },
        })
    }

    fn repository_for(
        &self,
        location: ResolvedLocation,
    ) -> Result<Option<ResolvedRepositoryLocation>, ResolveError> {
        let Some(repository) = self.discover_repository(&location.discovery_dir)? else {
            return Ok(None);
        };
        let pathspec = location
            .canonical
            .strip_prefix(&repository.canonical_root)
            .map(path_to_slashes)
            .map_err(|_| ResolveError::RepositoryMismatch)?;
        Ok(Some(ResolvedRepositoryLocation {
            repository,
            location,
            pathspec: (!pathspec.is_empty()).then_some(pathspec),
        }))
    }

    fn discover_repository(&self, start: &Path) -> Result<Option<GitRepository>, ResolveError> {
        let mut current = start.to_path_buf();
        loop {
            if !self.authority.allows_canonical(&current) {
                return Err(ResolveError::OutsideWorkspace);
            }
            let marker = current.join(".git");
            if fs::symlink_metadata(&marker).is_ok() {
                validate_git_marker(&marker, &current, &self.authority)?;
                let validated = WorkspaceValidator
                    .validate(&current)
                    .map_err(|_| ResolveError::InvalidRepository)?;
                let execution_root = validated.execution_path().to_path_buf();
                if is_verbatim_path(&execution_root) {
                    return Err(ResolveError::InvalidRepository);
                }
                let canonical_execution = fs::canonicalize(&execution_root)
                    .map_err(|_| ResolveError::InvalidRepository)?;
                if canonical_execution != current
                    || !self.authority.allows_canonical(&canonical_execution)
                {
                    return Err(ResolveError::ReparseEscape);
                }
                return Ok(Some(GitRepository {
                    canonical_root: current,
                    execution_root,
                }));
            }
            if self.authority.discovery_stops_at(&current) {
                return Ok(None);
            }
            if !current.pop() {
                return Ok(None);
            }
        }
    }
}

fn nearest_existing_ancestor(
    candidate: &Path,
) -> Result<(PathBuf, Vec<OsString>, bool), ResolveError> {
    if fs::symlink_metadata(candidate).is_ok() {
        return Ok((candidate.to_path_buf(), Vec::new(), true));
    }
    let mut current = candidate.to_path_buf();
    let mut suffix = Vec::new();
    loop {
        let Some(name) = current.file_name().map(OsStr::to_os_string) else {
            return Err(ResolveError::NotFound);
        };
        suffix.insert(0, name);
        if !current.pop() {
            return Err(ResolveError::NotFound);
        }
        if fs::symlink_metadata(&current).is_ok() {
            return Ok((current, suffix, false));
        }
    }
}

fn validate_git_marker(
    marker: &Path,
    repository: &Path,
    authority: &WorkspaceResolver,
) -> Result<(), ResolveError> {
    let metadata = fs::symlink_metadata(marker).map_err(|_| ResolveError::InvalidRepository)?;
    if metadata.file_type().is_symlink() {
        return Err(ResolveError::ReparseEscape);
    }
    if metadata.is_dir() {
        let canonical = fs::canonicalize(marker).map_err(|_| ResolveError::InvalidRepository)?;
        return authority
            .allows_canonical(&canonical)
            .then_some(())
            .ok_or(ResolveError::ReparseEscape);
    }
    if !metadata.is_file() {
        return Err(ResolveError::InvalidRepository);
    }
    let content = fs::read_to_string(marker).map_err(|_| ResolveError::InvalidRepository)?;
    let target = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:").map(str::trim))
        .filter(|value| !value.is_empty())
        .ok_or(ResolveError::InvalidRepository)?;
    let target = Path::new(target);
    let target = if target.is_absolute() {
        target.to_path_buf()
    } else {
        repository.join(target)
    };
    let canonical = fs::canonicalize(target).map_err(|_| ResolveError::InvalidRepository)?;
    authority
        .allows_canonical(&canonical)
        .then_some(())
        .ok_or(ResolveError::ReparseEscape)
}

#[cfg(all(test, windows))]
mod tests;
