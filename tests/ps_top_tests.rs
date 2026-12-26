//! Integration tests for live process monitor (`PsTopApp`) and `ProcessSnapshotSource`.

#![cfg(feature = "ps-top")]

use std::sync::Arc;

use oms_contracts::SessionId;
use oms_sdk::FixedClock;
use oms_tui_apps::{
    AppKeyCode, AppKeyEvent, AppOutcome, DaemonSummary, ProcessBoardSnapshot, ProcessControlVerb,
    ProcessScope, ProcessSnapshotSource, ProcessState, ProcessUnit, ProcessUnitDetail, PsTopApp,
    PsTopView, TuiAppError, render_to_test_string,
};

struct InMemoryProcessSource {
    units: Vec<ProcessUnit>,
    control_log: Vec<(String, ProcessControlVerb)>,
}

impl InMemoryProcessSource {
    fn sample() -> Self {
        Self {
            units: vec![
                ProcessUnit {
                    id: "unit-lsp-1".to_owned(),
                    kind: "lsp".to_owned(),
                    key: "rust-analyzer".to_owned(),
                    label: Some("lsp-srv\x1b[31m-ok".to_owned()),
                    scope: ProcessScope::Project {
                        dir: "/workspace/demo".to_owned(),
                    },
                    state: ProcessState::Running,
                    pids: vec![4242],
                    started_at_ms: 1_700_000_000_000,
                    leases: 2,
                    restart_count: 0,
                    command: "rust-analyzer --stdio".to_owned(),
                    cwd: Some("/workspace/demo".to_owned()),
                    supervised: true,
                },
                ProcessUnit {
                    id: "unit-sess-2".to_owned(),
                    kind: "shell".to_owned(),
                    key: "build-watch".to_owned(),
                    label: None,
                    scope: ProcessScope::Session {
                        session_id: SessionId::new(9),
                    },
                    state: ProcessState::Exited { code: Some(0) },
                    pids: Vec::new(),
                    started_at_ms: 1_700_000_010_000,
                    leases: 0,
                    restart_count: 1,
                    command: "cargo check".to_owned(),
                    cwd: None,
                    supervised: false,
                },
            ],
            control_log: Vec::new(),
        }
    }
}

impl ProcessSnapshotSource for InMemoryProcessSource {
    fn collect_board(&self, all_scopes: bool) -> Result<ProcessBoardSnapshot, TuiAppError> {
        let filtered = if all_scopes {
            self.units.clone()
        } else {
            self.units
                .iter()
                .filter(|unit| !matches!(unit.scope, ProcessScope::Session { .. }))
                .cloned()
                .collect()
        };
        Ok(ProcessBoardSnapshot {
            daemon: Some(DaemonSummary {
                pid: 1001,
                build: "0.1.0".to_owned(),
                started_at_ms: 1_699_999_000_000,
            }),
            units: filtered,
        })
    }

    fn describe_unit(&self, unit_id: &str) -> Result<ProcessUnitDetail, TuiAppError> {
        let unit = self
            .units
            .iter()
            .find(|unit| unit.id == unit_id)
            .cloned()
            .ok_or_else(|| TuiAppError::DataSource(format!("unknown unit {unit_id}")))?;
        Ok(ProcessUnitDetail {
            unit,
            exit_reason: None,
            owner: Some("oms-host".to_owned()),
            hold_policy: "leases".to_owned(),
            restart_policy: "on-failure".to_owned(),
        })
    }

    fn read_unit_logs(&self, _unit_id: &str, max_lines: usize) -> Result<Vec<String>, TuiAppError> {
        Ok(vec![
            "ready on stdio\x1b]0;spoofed-title\x07".to_owned(),
            "indexed 42 crates".to_owned(),
        ]
        .into_iter()
        .take(max_lines)
        .collect())
    }

    fn control_unit(
        &mut self,
        unit_id: &str,
        verb: ProcessControlVerb,
    ) -> Result<ProcessUnit, TuiAppError> {
        self.control_log.push((unit_id.to_owned(), verb));
        let unit = self
            .units
            .iter_mut()
            .find(|unit| unit.id == unit_id)
            .ok_or_else(|| TuiAppError::DataSource(format!("unknown unit {unit_id}")))?;
        if verb == ProcessControlVerb::Kill {
            unit.state = ProcessState::Exited { code: Some(137) };
        }
        Ok(unit.clone())
    }
}

struct ReadOnlyProcessSource;

impl ProcessSnapshotSource for ReadOnlyProcessSource {
    fn collect_board(&self, _all_scopes: bool) -> Result<ProcessBoardSnapshot, TuiAppError> {
        Ok(ProcessBoardSnapshot::default())
    }

    fn describe_unit(&self, unit_id: &str) -> Result<ProcessUnitDetail, TuiAppError> {
        Err(TuiAppError::DataSource(format!("not found: {unit_id}")))
    }

    fn read_unit_logs(
        &self,
        _unit_id: &str,
        _max_lines: usize,
    ) -> Result<Vec<String>, TuiAppError> {
        Ok(Vec::new())
    }
}

#[test]
fn ps_top_renders_table_info_and_sanitized_logs_with_kill_confirmation() {
    let clock = Arc::new(FixedClock::new(1_700_000_090_000));
    let mut source = InMemoryProcessSource::sample();
    let mut app = PsTopApp::with_clock(false, clock);
    app.refresh(&source).unwrap();

    // Only project scope visible initially; toggling 'a' expands to session units.
    assert_eq!(app.board().unwrap().units.len(), 1);
    assert_eq!(
        app.handle_key(AppKeyEvent::char('a'), &mut source),
        AppOutcome::Continue
    );
    assert!(app.all_scopes());
    assert_eq!(app.board().unwrap().units.len(), 2);

    let table_render = render_to_test_string(110, 22, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert_eq!(app.selected_unit().unwrap().display_name(), "lsp-srv-ok");
    assert!(table_render.contains("lsp-srv-ok"));
    assert!(table_render.contains("build-watch"));
    assert!(!table_render.contains('\x1b'));

    // Open Info view, render, then switch to Logs view and verify OSC title strip.
    assert_eq!(
        app.handle_key(AppKeyEvent::char('i'), &mut source),
        AppOutcome::Continue
    );
    assert_eq!(app.view(), PsTopView::Info);
    let info_render = render_to_test_string(90, 20, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(info_render.contains("on-failure"));

    assert_eq!(
        app.handle_key(AppKeyEvent::char('l'), &mut source),
        AppOutcome::Continue
    );
    assert_eq!(app.view(), PsTopView::Logs);
    let logs_render = render_to_test_string(90, 20, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(logs_render.contains("ready on stdio"));
    assert!(!logs_render.contains('\x1b'));
    assert!(!logs_render.contains("spoofed-title"));

    // Return to table and exercise two-step kill confirmation.
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Esc), &mut source),
        AppOutcome::Continue
    );
    assert_eq!(app.view(), PsTopView::Table);

    assert_eq!(
        app.handle_key(AppKeyEvent::char('x'), &mut source),
        AppOutcome::Continue
    );
    assert!(app.pending_kill_unit_id().is_some());
    assert_eq!(source.control_log.len(), 0);

    // Confirming with 'y' executes kill.
    assert_eq!(
        app.handle_key(AppKeyEvent::char('y'), &mut source),
        AppOutcome::Continue
    );
    assert!(app.pending_kill_unit_id().is_none());
    assert_eq!(source.control_log.len(), 1);
    assert_eq!(source.control_log[0].1, ProcessControlVerb::Kill);
}

#[test]
fn read_only_process_source_rejects_control_actions_fail_closed() {
    let mut ro = ReadOnlyProcessSource;
    let err = ro
        .control_unit("unit-1", ProcessControlVerb::Kill)
        .unwrap_err();
    assert!(matches!(err, TuiAppError::Rejected(_)));
}
