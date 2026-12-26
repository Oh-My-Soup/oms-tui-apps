//! Fullscreen live process monitor TUI application (`ps_top`).
//!
//! Process board snapshots, unit descriptions, logs, and control actions are injected
//! through [`ProcessSnapshotSource`] so this crate maintains zero dependencies on
//! `oms-engine` or OS process APIs (`CS-29`).

mod app;
mod traits;
mod types;

pub use self::{
    app::{MAX_PROCESS_LOG_LINES, MAX_PROCESS_UNITS, PsTopApp},
    traits::ProcessSnapshotSource,
    types::{
        DaemonSummary, ProcessBoardSnapshot, ProcessControlVerb, ProcessScope, ProcessState,
        ProcessUnit, ProcessUnitDetail, PsTopView,
    },
};
