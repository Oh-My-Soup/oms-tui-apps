//! Data model types for the live process monitor TUI (`ps_top`).

use oms_contracts::SessionId;
use serde::{Deserialize, Serialize};

/// Scope under which a managed daemon process unit runs (`CS-27` typed `SessionId`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessScope {
    /// Global daemon-wide unit.
    Global,
    /// Unit scoped to a workspace project directory.
    Project {
        /// Display path of the project directory.
        dir: String,
    },
    /// Unit scoped to a specific OMS session.
    Session {
        /// Typed OMS session identifier (`CS-27`).
        session_id: SessionId,
    },
}

impl ProcessScope {
    /// Human-readable scope heading shown above grouped units.
    pub fn display_label(&self) -> String {
        match self {
            Self::Global => "global".to_owned(),
            Self::Project { dir } => format!("project {dir}"),
            Self::Session { session_id } => format!("session {session_id}"),
        }
    }
}

/// Lifecycle state of a process unit (`CS-83`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProcessState {
    /// Starting up.
    Starting,
    /// Healthy and ready.
    Ready,
    /// Actively running.
    Running,
    /// Gracefully stopping.
    Stopping,
    /// Exited cleanly or via signal.
    Exited {
        /// Optional exit status code.
        code: Option<i32>,
    },
    /// Terminated abnormally.
    Failed {
        /// Optional exit status code.
        code: Option<i32>,
    },
}

impl ProcessState {
    /// Return `true` if the unit is no longer running.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Exited { .. } | Self::Failed { .. })
    }

    /// Short table cell representation (e.g. `running`, `exited(143)`).
    pub fn label(self) -> String {
        match self {
            Self::Starting => "starting".to_owned(),
            Self::Ready => "ready".to_owned(),
            Self::Running => "running".to_owned(),
            Self::Stopping => "stopping".to_owned(),
            Self::Exited { code: Some(code) } => format!("exited({code})"),
            Self::Exited { code: None } => "exited".to_owned(),
            Self::Failed { code: Some(code) } => format!("failed({code})"),
            Self::Failed { code: None } => "failed".to_owned(),
        }
    }
}

/// Snapshot of one managed process unit displayed in the `ps_top` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessUnit {
    /// Unique unit identifier.
    pub id: String,
    /// Unit kind (e.g. `lsp`, `mcp`, `shell`, `worker`).
    pub kind: String,
    /// Unit lookup key.
    pub key: String,
    /// Optional human-friendly label.
    pub label: Option<String>,
    /// Owning scope.
    pub scope: ProcessScope,
    /// Current lifecycle state.
    pub state: ProcessState,
    /// Live OS process IDs associated with the unit.
    pub pids: Vec<u32>,
    /// Start timestamp in Unix milliseconds.
    pub started_at_ms: u64,
    /// Active lease count holding this unit alive.
    pub leases: u32,
    /// Restart counter.
    pub restart_count: u32,
    /// Launch command line.
    pub command: String,
    /// Optional working directory.
    pub cwd: Option<String>,
    /// Whether the unit is supervised by the daemon.
    pub supervised: bool,
}

impl ProcessUnit {
    /// Preferred display name (`label` when non-empty, otherwise `key`).
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|val| !val.is_empty())
            .unwrap_or(self.key.as_str())
    }
}

/// Metadata for the answering daemon process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonSummary {
    /// Daemon process ID.
    pub pid: u32,
    /// Build identifier string.
    pub build: String,
    /// Daemon start timestamp in Unix milliseconds.
    pub started_at_ms: u64,
}

/// Point-in-time snapshot of all visible process units.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessBoardSnapshot {
    /// Daemon metadata when live (`None` for offline stored units).
    pub daemon: Option<DaemonSummary>,
    /// Process units matching the requested scope filter.
    pub units: Vec<ProcessUnit>,
}

/// Detailed metadata for one selected unit in the `Info` sub-view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessUnitDetail {
    /// Base unit snapshot.
    pub unit: ProcessUnit,
    /// Optional exit or failure explanation.
    pub exit_reason: Option<String>,
    /// Optional owner label.
    pub owner: Option<String>,
    /// Hold lifetime policy (e.g. `leases`, `pinned`).
    pub hold_policy: String,
    /// Restart policy (e.g. `on-failure`, `never`).
    pub restart_policy: String,
}

/// Control verb issued against a managed process unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessControlVerb {
    /// Request graceful stop.
    Stop,
    /// Force-terminate immediately (guarded by two-step confirmation in `PsTopApp`).
    Kill,
    /// Restart the unit.
    Restart,
}

impl ProcessControlVerb {
    /// Lowercase display verb.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Kill => "kill",
            Self::Restart => "restart",
        }
    }
}

/// Active screen view inside [`crate::ps_top::PsTopApp`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PsTopView {
    /// Process table grouped by scope.
    #[default]
    Table,
    /// Detailed key-value inspection for the selected unit.
    Info,
    /// Bounded sanitized process log stream for the selected unit.
    Logs,
}
