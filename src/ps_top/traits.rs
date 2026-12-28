//! Dependency-injection trait for `ps_top` (`CS-29`, `CS-34`).

use crate::{
    error::TuiAppError,
    ps_top::types::{ProcessBoardSnapshot, ProcessControlVerb, ProcessUnit, ProcessUnitDetail},
};

/// Injected process telemetry and control port for [`crate::ps_top::PsTopApp`].
///
/// [`ProcessSnapshotSource::control_unit`] fails closed by default (`CS-34`) so read-only
/// diagnostic hosts cannot inadvertently kill or restart live processes.
pub trait ProcessSnapshotSource: Send {
    /// Collect a snapshot of visible process units (`all_scopes` expands beyond current workspace).
    fn collect_board(&self, all_scopes: bool) -> Result<ProcessBoardSnapshot, TuiAppError>;

    /// Load detailed metadata for a single unit.
    fn describe_unit(&self, unit_id: &str) -> Result<ProcessUnitDetail, TuiAppError>;

    /// Read up to `max_lines` recent log lines for a single unit.
    fn read_unit_logs(&self, unit_id: &str, max_lines: usize) -> Result<Vec<String>, TuiAppError>;

    /// Issue a lifecycle control verb against `unit_id` (fail-closed by default, `CS-34`).
    fn control_unit(
        &mut self,
        _unit_id: &str,
        _verb: ProcessControlVerb,
    ) -> Result<ProcessUnit, TuiAppError> {
        Err(TuiAppError::Rejected(
            "process lifecycle control is disabled on this read-only ProcessSnapshotSource"
                .to_owned(),
        ))
    }
}
