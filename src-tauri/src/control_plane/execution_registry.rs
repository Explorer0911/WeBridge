use std::collections::HashMap;
use std::env;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::domain::{
    AdoptionToken, AdoptionTokenHash, ExecutionId, ExecutionRecord, ExecutionState,
    ExecutionTerminal, McpSessionId, PublicSessionId, RuntimeCommandHandle, TaskId,
    TerminalOutcome,
};

mod storage;
use storage::*;

const EXECUTION_STATE_VERSION: u32 = 4;
const MAX_ACTIVE_EXECUTIONS: usize = 64;
const MAX_TERMINAL_EXECUTIONS: usize = 64;
pub(crate) const EXECUTION_ORPHAN_TTL_MS: u64 = 30 * 60 * 1_000;
pub(crate) const EXECUTION_MAX_DETACHED_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
const MAX_OUTPUT_REFS: usize = 4;
const MAX_STABLE_TOKEN: usize = 128;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedExecutionState {
    version: u32,
    executions: Vec<ExecutionRecord>,
}

impl Default for PersistedExecutionState {
    fn default() -> Self {
        Self {
            version: EXECUTION_STATE_VERSION,
            executions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyCommandOwner {
    task_id: String,
    session_id: String,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyCurrentCommand {
    owner: LegacyCommandOwner,
    started_at_ms: u64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyTerminalStatus {
    Completed,
    Failed,
    TimedOut,
    Cancelled,
    Lost,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyTerminalCommand {
    owner: LegacyCommandOwner,
    status: LegacyTerminalStatus,
    exit_code: Option<i64>,
    signal: Option<String>,
    output_refs: Vec<String>,
    error_code: Option<String>,
    completed_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyTaskState {
    version: u32,
    #[serde(rename = "current_command")]
    legacy_running_command: Option<LegacyCurrentCommand>,
    terminal_commands: Vec<LegacyTerminalCommand>,
}

#[derive(Debug)]
struct ExecutionRegistryInner {
    path: PathBuf,
    state: PersistedExecutionState,
    cancellation_signals: HashMap<ExecutionId, String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ExecutionRegistry(Arc<Mutex<ExecutionRegistryInner>>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExecutionRegistryError {
    Storage(&'static str),
    CapacityExceeded,
    UnknownExecution(ExecutionId),
    UnknownPublicSession(PublicSessionId),
    PublicSessionCollision(PublicSessionId),
    OwnerConflict {
        execution_id: ExecutionId,
        existing: McpSessionId,
        attempted: McpSessionId,
    },
    NotOrphaned(ExecutionId),
    AdoptionDenied,
    RuntimeHandleCollision(RuntimeCommandHandle),
    AlreadyTerminal {
        execution_id: ExecutionId,
        outcome: TerminalOutcome,
    },
}

impl fmt::Display for ExecutionRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(operation) => write!(f, "execution registry {operation} failed"),
            Self::CapacityExceeded => f.write_str("execution registry capacity exceeded"),
            Self::UnknownExecution(id) => write!(f, "unknown execution {id}"),
            Self::UnknownPublicSession(id) => write!(f, "unknown public session {id}"),
            Self::PublicSessionCollision(id) => write!(f, "public session collision {id}"),
            Self::OwnerConflict {
                execution_id,
                existing,
                attempted,
            } => write!(
                f,
                "execution {execution_id} is owned by {existing}, not {attempted}"
            ),
            Self::NotOrphaned(id) => write!(f, "execution {id} is not orphaned"),
            Self::AdoptionDenied => f.write_str("execution adoption credential was rejected"),
            Self::RuntimeHandleCollision(handle) => {
                write!(f, "runtime command handle collision {}", handle.as_str())
            }
            Self::AlreadyTerminal {
                execution_id,
                outcome,
            } => write!(
                f,
                "execution {execution_id} already terminal as {}",
                outcome.as_str()
            ),
        }
    }
}

#[derive(Debug)]
pub(crate) struct StartedExecution {
    pub execution_id: ExecutionId,
    pub adoption_token: AdoptionToken,
}

#[derive(Debug)]
pub(crate) struct AdoptedExecution {
    pub execution: ExecutionRecord,
    pub next_adoption_token: AdoptionToken,
}

impl std::error::Error for ExecutionRegistryError {}

impl ExecutionRegistry {
    pub(crate) fn for_workspace(workspace: &Path) -> Result<Self, ExecutionRegistryError> {
        Self::open_at(default_execution_state_path(workspace))
    }

    pub(crate) fn open_at(path: PathBuf) -> Result<Self, ExecutionRegistryError> {
        let (mut state, migrated) = if path.exists() {
            let mut bytes = Vec::new();
            File::open(&path)
                .and_then(|mut file| file.read_to_end(&mut bytes))
                .map_err(|_| ExecutionRegistryError::Storage("read"))?;
            match serde_json::from_slice::<PersistedExecutionState>(&bytes) {
                Ok(mut state) if matches!(state.version, 2 | 3 | EXECUTION_STATE_VERSION) => {
                    let migrated = state.version != EXECUTION_STATE_VERSION;
                    state.version = EXECUTION_STATE_VERSION;
                    for execution in &mut state.executions {
                        if execution.last_observed_at_ms == 0 {
                            execution.last_observed_at_ms = execution.started_at_ms;
                        }
                    }
                    (state, migrated)
                }
                _ => {
                    let legacy: LegacyTaskState = serde_json::from_slice(&bytes)
                        .map_err(|_| ExecutionRegistryError::Storage("parse"))?;
                    if legacy.version != 1 {
                        return Err(ExecutionRegistryError::Storage("version"));
                    }
                    (migrate_legacy_state(legacy), true)
                }
            }
        } else {
            (PersistedExecutionState::default(), false)
        };

        let mut recovered = false;
        for execution in &mut state.executions {
            if !execution.state.is_terminal() {
                execution.state = ExecutionState::Terminal(lost_terminal());
                execution.adoption_token_hash = None;
                recovered = true;
            }
        }
        trim_state(&mut state);
        if migrated || recovered {
            persist_state(&path, &state)?;
        }

        Ok(Self(Arc::new(Mutex::new(ExecutionRegistryInner {
            path,
            state,
            cancellation_signals: HashMap::new(),
        }))))
    }

    #[cfg(test)]
    pub(crate) fn start(
        &self,
        task_id: TaskId,
        public_session_id: PublicSessionId,
    ) -> Result<ExecutionId, ExecutionRegistryError> {
        self.start_with_adoption(task_id, public_session_id)
            .map(|started| started.execution_id)
    }

    #[cfg(test)]
    pub(crate) fn start_with_adoption(
        &self,
        task_id: TaskId,
        public_session_id: PublicSessionId,
    ) -> Result<StartedExecution, ExecutionRegistryError> {
        self.start_owned(task_id, public_session_id, None)
    }

    pub(crate) fn start_owned(
        &self,
        task_id: TaskId,
        public_session_id: PublicSessionId,
        owner_session: Option<McpSessionId>,
    ) -> Result<StartedExecution, ExecutionRegistryError> {
        let execution_id = next_execution_id();
        let adoption_token = next_adoption_token();
        let adoption_token_hash = hash_adoption_token(&adoption_token);
        self.transact("start", |state| {
            if state
                .executions
                .iter()
                .filter(|execution| !execution.state.is_terminal())
                .count()
                >= MAX_ACTIVE_EXECUTIONS
            {
                return Err(ExecutionRegistryError::CapacityExceeded);
            }
            if state
                .executions
                .iter()
                .any(|execution| execution.public_session_id == public_session_id)
            {
                return Err(ExecutionRegistryError::PublicSessionCollision(
                    public_session_id.clone(),
                ));
            }
            let now = now_unix_ms();
            state.executions.push(ExecutionRecord {
                id: execution_id.clone(),
                task_id,
                public_session_id,
                owner_session,
                adoption_token_hash: Some(adoption_token_hash.clone()),
                runtime_handle: None,
                state: ExecutionState::Running,
                started_at_ms: now,
                last_observed_at_ms: now,
                orphaned_at_ms: None,
            });
            Ok(())
        })?;
        Ok(StartedExecution {
            execution_id,
            adoption_token,
        })
    }

    #[cfg(test)]
    pub(crate) fn bind_owner(
        &self,
        execution_id: &ExecutionId,
        owner: McpSessionId,
    ) -> Result<(), ExecutionRegistryError> {
        self.transact("bind_owner", |state| {
            let execution = state
                .executions
                .iter_mut()
                .find(|execution| &execution.id == execution_id)
                .ok_or_else(|| ExecutionRegistryError::UnknownExecution(execution_id.clone()))?;
            match &execution.owner_session {
                Some(existing) if existing == &owner => return Ok(()),
                Some(existing) => {
                    return Err(ExecutionRegistryError::OwnerConflict {
                        execution_id: execution_id.clone(),
                        existing: existing.clone(),
                        attempted: owner,
                    });
                }
                None => {}
            }
            execution.owner_session = Some(owner);
            execution.orphaned_at_ms = None;
            Ok(())
        })
    }

    pub(crate) fn adopt_owner(
        &self,
        public_session_id: &PublicSessionId,
        adoption_token: &AdoptionToken,
        owner: McpSessionId,
    ) -> Result<AdoptedExecution, ExecutionRegistryError> {
        let mut adopted = None;
        let next_adoption_token = next_adoption_token();
        let next_adoption_token_hash = hash_adoption_token(&next_adoption_token);
        self.transact("adopt_owner", |state| {
            let execution = state
                .executions
                .iter_mut()
                .find(|execution| &execution.public_session_id == public_session_id)
                .ok_or_else(|| {
                    ExecutionRegistryError::UnknownPublicSession(public_session_id.clone())
                })?;
            if let ExecutionState::Terminal(terminal) = &execution.state {
                return Err(ExecutionRegistryError::AlreadyTerminal {
                    execution_id: execution.id.clone(),
                    outcome: terminal.outcome,
                });
            }
            if let Some(existing) = execution.owner_session.as_ref() {
                return Err(ExecutionRegistryError::OwnerConflict {
                    execution_id: execution.id.clone(),
                    existing: existing.clone(),
                    attempted: owner.clone(),
                });
            }
            if execution.orphaned_at_ms.is_none() {
                return Err(ExecutionRegistryError::NotOrphaned(execution.id.clone()));
            }
            if execution.adoption_token_hash.as_ref() != Some(&hash_adoption_token(adoption_token))
            {
                return Err(ExecutionRegistryError::AdoptionDenied);
            }
            execution.owner_session = Some(owner);
            execution.adoption_token_hash = Some(next_adoption_token_hash.clone());
            execution.orphaned_at_ms = None;
            execution.last_observed_at_ms = now_unix_ms();
            adopted = Some(execution.clone());
            Ok(())
        })?;
        adopted
            .map(|execution| AdoptedExecution {
                execution,
                next_adoption_token,
            })
            .ok_or_else(|| ExecutionRegistryError::UnknownPublicSession(public_session_id.clone()))
    }

    /// The workflow owner validates its transfer credential before calling this transaction.
    /// A live execution owned by another session cannot be taken over by a workflow transfer.
    pub(crate) fn transfer_orphaned_workflow_executions(
        &self,
        task_id: &TaskId,
        owner: &McpSessionId,
    ) -> Result<(), ExecutionRegistryError> {
        self.transact("transfer_workflow_executions", |state| {
            for execution in state
                .executions
                .iter()
                .filter(|item| &item.task_id == task_id)
            {
                if execution.state.is_terminal() || execution.owner_session.as_ref() == Some(owner)
                {
                    continue;
                }
                if let Some(existing) = &execution.owner_session {
                    return Err(ExecutionRegistryError::OwnerConflict {
                        execution_id: execution.id.clone(),
                        existing: existing.clone(),
                        attempted: owner.clone(),
                    });
                }
                if execution.orphaned_at_ms.is_none() {
                    return Err(ExecutionRegistryError::NotOrphaned(execution.id.clone()));
                }
            }
            for execution in state
                .executions
                .iter_mut()
                .filter(|item| &item.task_id == task_id)
            {
                execution.owner_session = Some(owner.clone());
                execution.orphaned_at_ms = None;
            }
            Ok(())
        })
    }

    pub(crate) fn bind_runtime_handle(
        &self,
        execution_id: &ExecutionId,
        handle: RuntimeCommandHandle,
    ) -> Result<(), ExecutionRegistryError> {
        self.transact("bind_runtime_handle", |state| {
            if state.executions.iter().any(|execution| {
                &execution.id != execution_id
                    && execution.runtime_handle.as_ref() == Some(&handle)
                    && !execution.state.is_terminal()
            }) {
                return Err(ExecutionRegistryError::RuntimeHandleCollision(handle));
            }
            let execution = state
                .executions
                .iter_mut()
                .find(|execution| &execution.id == execution_id)
                .ok_or_else(|| ExecutionRegistryError::UnknownExecution(execution_id.clone()))?;
            match &execution.runtime_handle {
                Some(existing) if existing == &handle => Ok(()),
                Some(existing) => Err(ExecutionRegistryError::RuntimeHandleCollision(
                    existing.clone(),
                )),
                None => {
                    execution.runtime_handle = Some(handle);
                    Ok(())
                }
            }
        })
    }

    pub(crate) fn request_cancellation(
        &self,
        public_session_id: &PublicSessionId,
        signal: &str,
    ) -> Result<(), ExecutionRegistryError> {
        let mut inner = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let execution = inner
            .state
            .executions
            .iter()
            .find(|execution| &execution.public_session_id == public_session_id)
            .ok_or_else(|| {
                ExecutionRegistryError::UnknownPublicSession(public_session_id.clone())
            })?;
        if let ExecutionState::Terminal(terminal) = &execution.state {
            return Err(ExecutionRegistryError::AlreadyTerminal {
                execution_id: execution.id.clone(),
                outcome: terminal.outcome,
            });
        }
        let execution_id = execution.id.clone();
        inner
            .cancellation_signals
            .insert(execution_id, bounded_token(signal.to_string()));
        Ok(())
    }

    pub(crate) fn cancellation_signal(
        &self,
        public_session_id: &PublicSessionId,
    ) -> Option<String> {
        let inner = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let execution = inner
            .state
            .executions
            .iter()
            .find(|execution| &execution.public_session_id == public_session_id)?;
        if execution.state.is_terminal() {
            None
        } else {
            inner.cancellation_signals.get(&execution.id).cloned()
        }
    }

    pub(crate) fn clear_cancellation(&self, public_session_id: &PublicSessionId) {
        let mut inner = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let execution_id = inner
            .state
            .executions
            .iter()
            .find(|execution| &execution.public_session_id == public_session_id)
            .map(|execution| execution.id.clone());
        if let Some(execution_id) = execution_id {
            inner.cancellation_signals.remove(&execution_id);
        }
    }

    pub(crate) fn finish(
        &self,
        execution_id: &ExecutionId,
        terminal: ExecutionTerminal,
    ) -> Result<(), ExecutionRegistryError> {
        let result = self.transact("finish", |state| {
            let execution = state
                .executions
                .iter_mut()
                .find(|execution| &execution.id == execution_id)
                .ok_or_else(|| ExecutionRegistryError::UnknownExecution(execution_id.clone()))?;
            match &execution.state {
                ExecutionState::Queued | ExecutionState::Running => {
                    execution.last_observed_at_ms = terminal.completed_at_ms;
                    execution.runtime_handle = None;
                    execution.adoption_token_hash = None;
                    execution.state = ExecutionState::Terminal(sanitize_terminal(terminal));
                    Ok(())
                }
                ExecutionState::Terminal(existing) if existing.outcome == terminal.outcome => {
                    Ok(())
                }
                ExecutionState::Terminal(existing) => {
                    Err(ExecutionRegistryError::AlreadyTerminal {
                        execution_id: execution_id.clone(),
                        outcome: existing.outcome,
                    })
                }
            }
        });
        if result.is_ok() {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cancellation_signals
                .remove(execution_id);
        }
        result
    }

    pub(crate) fn execution_for_public_session(
        &self,
        public_session_id: &PublicSessionId,
    ) -> Option<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .iter()
            .find(|execution| &execution.public_session_id == public_session_id)
            .cloned()
    }

    pub(crate) fn latest_running(&self) -> Option<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .iter()
            .rev()
            .find(|execution| matches!(execution.state, ExecutionState::Running))
            .cloned()
    }

    pub(crate) fn running(&self) -> Vec<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .iter()
            .filter(|execution| matches!(execution.state, ExecutionState::Running))
            .cloned()
            .collect()
    }

    pub(crate) fn all(&self) -> Vec<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .clone()
    }

    pub(crate) fn orphan_owned_by(
        &self,
        owner: &McpSessionId,
    ) -> Result<usize, ExecutionRegistryError> {
        let now = now_unix_ms();
        let mut orphaned = 0usize;
        self.transact("orphan_owner", |state| {
            for execution in &mut state.executions {
                if !execution.state.is_terminal() && execution.owner_session.as_ref() == Some(owner)
                {
                    execution.owner_session = None;
                    execution.orphaned_at_ms.get_or_insert(now);
                    orphaned = orphaned.saturating_add(1);
                }
            }
            Ok(())
        })?;
        Ok(orphaned)
    }

    pub(crate) fn observe_all_running(&self) -> Result<(), ExecutionRegistryError> {
        let now = now_unix_ms();
        self.transact("observe", |state| {
            for execution in &mut state.executions {
                if matches!(execution.state, ExecutionState::Running) {
                    execution.last_observed_at_ms = now;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn reap_stale(
        &self,
        now_ms: u64,
    ) -> Result<Vec<ExecutionId>, ExecutionRegistryError> {
        let mut lost = Vec::new();
        self.transact("reap_stale", |state| {
            for execution in &mut state.executions {
                if execution.state.is_terminal() {
                    continue;
                }
                let orphan_expired = execution.orphaned_at_ms.is_some_and(|orphaned_at| {
                    now_ms.saturating_sub(orphaned_at) >= EXECUTION_ORPHAN_TTL_MS
                });
                let max_age_expired =
                    now_ms.saturating_sub(execution.started_at_ms) >= EXECUTION_MAX_DETACHED_AGE_MS;
                if orphan_expired || max_age_expired {
                    let execution_id = execution.id.clone();
                    execution.state = ExecutionState::Terminal(ExecutionTerminal {
                        outcome: TerminalOutcome::Lost,
                        exit_code: None,
                        signal: None,
                        output_refs: Vec::new(),
                        error_code: Some(if orphan_expired {
                            "ExecutionOrphanExpired".to_string()
                        } else {
                            "ExecutionMaxAgeExceeded".to_string()
                        }),
                        completed_at_ms: now_ms,
                    });
                    execution.adoption_token_hash = None;
                    execution.last_observed_at_ms = now_ms;
                    lost.push(execution_id);
                }
            }
            Ok(())
        })?;
        if !lost.is_empty() {
            let mut inner = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for execution_id in &lost {
                inner.cancellation_signals.remove(execution_id);
            }
        }
        Ok(lost)
    }

    pub(crate) fn running_owned_by(&self, owner: &McpSessionId) -> Vec<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .iter()
            .filter(|execution| {
                matches!(execution.state, ExecutionState::Running)
                    && execution.owner_session.as_ref() == Some(owner)
            })
            .cloned()
            .collect()
    }

    pub(crate) fn latest_terminal(&self) -> Option<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .iter()
            .rev()
            .find(|execution| execution.state.is_terminal())
            .cloned()
    }

    #[cfg(test)]
    pub(crate) fn latest_terminal_for_task(&self, task_id: &TaskId) -> Option<ExecutionRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .executions
            .iter()
            .rev()
            .find(|execution| &execution.task_id == task_id && execution.state.is_terminal())
            .cloned()
    }

    fn transact<F>(&self, operation: &'static str, mutate: F) -> Result<(), ExecutionRegistryError>
    where
        F: FnOnce(&mut PersistedExecutionState) -> Result<(), ExecutionRegistryError>,
    {
        let mut inner = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = inner.state.clone();
        mutate(&mut next)?;
        trim_state(&mut next);
        persist_state(&inner.path, &next)
            .map_err(|_| ExecutionRegistryError::Storage(operation))?;
        inner.state = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
