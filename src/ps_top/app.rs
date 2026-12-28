//! Live process monitor Ratatui application (`ps_top`).

use std::sync::Arc;

use oms_sdk::{Clock, SystemClock};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::{
    error::TuiAppError,
    frame::{ScrollState, render_viewer_chrome},
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard, NoticeTone, StatusBanner},
    ps_top::{
        traits::ProcessSnapshotSource,
        types::{
            ProcessBoardSnapshot, ProcessControlVerb, ProcessScope, ProcessState, ProcessUnit,
            ProcessUnitDetail, PsTopView,
        },
    },
    sanitize::{sanitize_single_line, truncate_to_width},
};

/// Maximum process units retained per board refresh (`CS-37`).
pub const MAX_PROCESS_UNITS: usize = 2_048;

/// Maximum log lines retained in the `Logs` sub-view (`CS-37`).
pub const MAX_PROCESS_LOG_LINES: usize = 2_000;

/// Fullscreen live process monitor application (`oms ps`).
///
/// Renders managed process units with live state/uptime/PID/command columns, supports
/// detail inspection (`Info`) and bounded sanitized log viewing (`Logs`), and enforces
/// explicit two-step confirmation before force-killing a unit.
pub struct PsTopApp {
    clock: Arc<dyn Clock>,
    guard: AuxiliarySurfaceGuard,
    all_scopes: bool,
    view: PsTopView,
    board: Option<ProcessBoardSnapshot>,
    last_refresh_ms: Option<u64>,
    selected_index: usize,
    selected_unit_id: Option<String>,
    detail: Option<ProcessUnitDetail>,
    log_lines: Vec<String>,
    pending_kill_unit_id: Option<String>,
    status: Option<StatusBanner>,
    scroll: ScrollState,
}

impl PsTopApp {
    /// Create a new [`PsTopApp`] using the system clock.
    pub fn new(all_scopes: bool) -> Self {
        Self::with_clock(all_scopes, Arc::new(SystemClock))
    }

    /// Create a new [`PsTopApp`] with an injectable [`Clock`] (`CS-20`, `CS-52`).
    pub fn with_clock(all_scopes: bool, clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            guard: AuxiliarySurfaceGuard::new(),
            all_scopes,
            view: PsTopView::Table,
            board: None,
            last_refresh_ms: None,
            selected_index: 0,
            selected_unit_id: None,
            detail: None,
            log_lines: Vec::new(),
            pending_kill_unit_id: None,
            status: None,
            scroll: ScrollState::new(false),
        }
    }

    /// Return the `R16` surface guard confirming this app cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Current active view (`Table`, `Info`, or `Logs`).
    pub const fn view(&self) -> PsTopView {
        self.view
    }

    /// Whether all scopes are shown instead of only the current project/global scopes.
    pub const fn all_scopes(&self) -> bool {
        self.all_scopes
    }

    /// Latest board snapshot, if loaded.
    pub const fn board(&self) -> Option<&ProcessBoardSnapshot> {
        self.board.as_ref()
    }

    /// Currently selected process unit, if any.
    pub fn selected_unit(&self) -> Option<&ProcessUnit> {
        self.board
            .as_ref()
            .and_then(|board| board.units.get(self.selected_index))
    }

    /// Unit ID currently awaiting kill confirmation, if any.
    pub fn pending_kill_unit_id(&self) -> Option<&str> {
        self.pending_kill_unit_id.as_deref()
    }

    /// Loaded unit detail for the `Info` sub-view.
    pub const fn detail(&self) -> Option<&ProcessUnitDetail> {
        self.detail.as_ref()
    }

    /// Bounded sanitized log lines for the `Logs` sub-view.
    pub fn log_lines(&self) -> &[String] {
        &self.log_lines
    }

    /// Latest status banner, if any.
    pub const fn status(&self) -> Option<&StatusBanner> {
        self.status.as_ref()
    }

    /// Refresh the process board from `source`, preserving unit selection across updates.
    pub fn refresh(&mut self, source: &dyn ProcessSnapshotSource) -> Result<(), TuiAppError> {
        let mut board = source.collect_board(self.all_scopes)?;
        board.units.truncate(MAX_PROCESS_UNITS);
        if let Some(daemon) = board.daemon.as_mut() {
            daemon.build = sanitize_single_line(&daemon.build);
        }
        for unit in &mut board.units {
            sanitize_unit(unit);
        }
        board.units.sort_by(|lhs, rhs| {
            lhs.scope
                .cmp(&rhs.scope)
                .then_with(|| lhs.state.is_terminal().cmp(&rhs.state.is_terminal()))
                .then_with(|| lhs.kind.cmp(&rhs.kind))
                .then_with(|| lhs.display_name().cmp(rhs.display_name()))
        });

        let restored = self
            .selected_unit_id
            .as_deref()
            .and_then(|id| board.units.iter().position(|unit| unit.id == id));
        if let Some(pos) = restored {
            self.selected_index = pos;
        } else {
            self.selected_index = self.selected_index.min(board.units.len().saturating_sub(1));
            self.selected_unit_id = board
                .units
                .get(self.selected_index)
                .map(|unit| unit.id.clone());
        }
        self.board = Some(board);
        self.last_refresh_ms = Some(self.clock.now_unix_ms());
        Ok(())
    }

    /// Dispatch a keyboard input event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(
        &mut self,
        key: AppKeyEvent,
        source: &mut dyn ProcessSnapshotSource,
    ) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            return AppOutcome::Exit;
        }

        if let Some(confirm_id) = self.pending_kill_unit_id.clone() {
            return match key.code {
                AppKeyCode::Char('x' | 'y' | 'Y') | AppKeyCode::Enter => {
                    self.pending_kill_unit_id = None;
                    self.execute_control(&confirm_id, ProcessControlVerb::Kill, source);
                    AppOutcome::Continue
                }
                AppKeyCode::Esc | AppKeyCode::Char('n' | 'N') => {
                    self.pending_kill_unit_id = None;
                    self.set_status(NoticeTone::Info, "Kill cancelled");
                    AppOutcome::Continue
                }
                _ => AppOutcome::Continue,
            };
        }

        if self.view != PsTopView::Table {
            return match key.code {
                AppKeyCode::Esc | AppKeyCode::Char('q') => {
                    self.view = PsTopView::Table;
                    self.detail = None;
                    self.scroll.jump_top();
                    AppOutcome::Continue
                }
                AppKeyCode::Up | AppKeyCode::Char('k') => {
                    self.scroll.scroll_by(-1, self.active_body_len());
                    AppOutcome::Continue
                }
                AppKeyCode::Down | AppKeyCode::Char('j') => {
                    self.scroll.scroll_by(1, self.active_body_len());
                    AppOutcome::Continue
                }
                AppKeyCode::Char('l') if self.view == PsTopView::Info => {
                    self.open_logs(source);
                    AppOutcome::Continue
                }
                AppKeyCode::Char('r') if self.view == PsTopView::Logs => {
                    self.open_logs(source);
                    AppOutcome::Continue
                }
                _ => AppOutcome::Ignored,
            };
        }

        match key.code {
            AppKeyCode::Esc | AppKeyCode::Char('q') => AppOutcome::Exit,
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.move_selection(-1);
                AppOutcome::Continue
            }
            AppKeyCode::Down | AppKeyCode::Char('j') => {
                self.move_selection(1);
                AppOutcome::Continue
            }
            AppKeyCode::Char('a') => {
                self.all_scopes = !self.all_scopes;
                self.set_status(
                    NoticeTone::Info,
                    if self.all_scopes {
                        "Showing all scopes"
                    } else {
                        "Showing current scope"
                    },
                );
                if let Err(err) = self.refresh(source) {
                    self.set_error(&err);
                }
                AppOutcome::Continue
            }
            AppKeyCode::Enter | AppKeyCode::Char('i') => {
                self.open_info(source);
                AppOutcome::Continue
            }
            AppKeyCode::Char('l') => {
                self.open_logs(source);
                AppOutcome::Continue
            }
            AppKeyCode::Char('s') => {
                if let Some(unit_id) = self.selected_unit().map(|unit| unit.id.clone()) {
                    self.execute_control(&unit_id, ProcessControlVerb::Stop, source);
                }
                AppOutcome::Continue
            }
            AppKeyCode::Char('r') => {
                if let Some(unit_id) = self.selected_unit().map(|unit| unit.id.clone()) {
                    self.execute_control(&unit_id, ProcessControlVerb::Restart, source);
                }
                AppOutcome::Continue
            }
            AppKeyCode::Char('x') => {
                if let Some(unit) = self.selected_unit() {
                    let unit_id = unit.id.clone();
                    let name = unit.display_name().to_owned();
                    self.pending_kill_unit_id = Some(unit_id);
                    self.set_status(
                        NoticeTone::Warning,
                        format!("Kill {name}? Press x/y/Enter to confirm, Esc/n to cancel"),
                    );
                }
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    /// Render the live process monitor onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let now_ms = self.clock.now_unix_ms();
        let max_w = usize::from(area.width).saturating_sub(2).max(1);

        let (title, header_lines, body_lines, footer_lines) = match self.view {
            PsTopView::Table => self.build_table_frame(now_ms, max_w),
            PsTopView::Info => self.build_info_frame(now_ms, max_w),
            PsTopView::Logs => self.build_logs_frame(max_w),
        };

        render_viewer_chrome(
            frame,
            area,
            &title,
            &header_lines,
            &body_lines,
            &mut self.scroll,
            &footer_lines,
        );
    }

    fn move_selection(&mut self, delta: isize) {
        let total = self.board.as_ref().map_or(0, |board| board.units.len());
        if total == 0 {
            return;
        }
        let max_idx = total.saturating_sub(1);
        let next = if delta < 0 {
            self.selected_index.saturating_sub(delta.unsigned_abs())
        } else {
            self.selected_index.saturating_add(delta.unsigned_abs())
        }
        .min(max_idx);
        self.selected_index = next;
        self.selected_unit_id = self
            .board
            .as_ref()
            .and_then(|board| board.units.get(next))
            .map(|unit| unit.id.clone());
        self.scroll.ensure_visible(next, total);
    }

    fn open_info(&mut self, source: &dyn ProcessSnapshotSource) {
        let Some(unit_id) = self.selected_unit().map(|unit| unit.id.clone()) else {
            return;
        };
        match source.describe_unit(&unit_id) {
            Ok(mut detail) => {
                sanitize_unit(&mut detail.unit);
                detail.exit_reason = detail.exit_reason.map(|val| sanitize_single_line(&val));
                detail.owner = detail.owner.map(|val| sanitize_single_line(&val));
                detail.hold_policy = sanitize_single_line(&detail.hold_policy);
                detail.restart_policy = sanitize_single_line(&detail.restart_policy);
                self.detail = Some(detail);
                self.view = PsTopView::Info;
                self.scroll.jump_top();
            }
            Err(err) => self.set_error(&err),
        }
    }

    fn open_logs(&mut self, source: &dyn ProcessSnapshotSource) {
        let Some(unit_id) = self.selected_unit().map(|unit| unit.id.clone()) else {
            return;
        };
        match source.read_unit_logs(&unit_id, MAX_PROCESS_LOG_LINES) {
            Ok(raw_lines) => {
                self.log_lines = raw_lines
                    .into_iter()
                    .take(MAX_PROCESS_LOG_LINES)
                    .map(|line| sanitize_single_line(&line))
                    .collect();
                self.view = PsTopView::Logs;
                self.scroll.set_follow_tail(true);
            }
            Err(err) => self.set_error(&err),
        }
    }

    fn execute_control(
        &mut self,
        unit_id: &str,
        verb: ProcessControlVerb,
        source: &mut dyn ProcessSnapshotSource,
    ) {
        match source.control_unit(unit_id, verb) {
            Ok(mut updated) => {
                sanitize_unit(&mut updated);
                self.set_status(
                    NoticeTone::Success,
                    format!(
                        "Issued {} on {} ({})",
                        verb.label(),
                        updated.display_name(),
                        updated.state.label()
                    ),
                );
                if let Err(err) = self.refresh(source) {
                    self.set_error(&err);
                }
            }
            Err(err) => self.set_error(&err),
        }
    }

    fn active_body_len(&self) -> usize {
        match self.view {
            PsTopView::Table => self.board.as_ref().map_or(0, |board| board.units.len()),
            PsTopView::Info => 12,
            PsTopView::Logs => self.log_lines.len(),
        }
    }

    fn build_table_frame(
        &self,
        now_ms: u64,
        max_w: usize,
    ) -> (
        String,
        Vec<Line<'static>>,
        Vec<Line<'static>>,
        Vec<Line<'static>>,
    ) {
        let units = self.board.as_ref().map_or(&[][..], |board| &board.units);
        let running = units
            .iter()
            .filter(|unit| !unit.state.is_terminal())
            .count();
        let stopped = units.len().saturating_sub(running);
        let daemon_part = self
            .board
            .as_ref()
            .and_then(|board| board.daemon.as_ref())
            .map_or_else(
                || "daemon offline".to_owned(),
                |daemon| format!("daemon pid {} ({})", daemon.pid, daemon.build),
            );
        let scope_mode = if self.all_scopes {
            "all scopes"
        } else {
            "current scope"
        };
        let summary =
            format!("{running} running | {stopped} stopped | {scope_mode} | {daemon_part}");
        let columns =
            "  KIND      NAME             STATE        PID       UPTIME   LEASES  COMMAND";

        let header = vec![
            Line::from(Span::styled(
                truncate_to_width(&summary, max_w),
                Style::default().fg(Color::Cyan),
            )),
            Line::from(Span::styled(
                truncate_to_width(columns, max_w),
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )),
        ];

        let mut body = Vec::new();
        if units.is_empty() {
            body.push(Line::from(Span::styled(
                "No managed units found. Press 'a' to toggle all scopes.",
                Style::default().fg(Color::DarkGray),
            )));
        } else {
            for (idx, unit) in units.iter().enumerate() {
                let selected = idx == self.selected_index;
                let marker = if selected { ">" } else { " " };
                let pids = if unit.pids.is_empty() || unit.state.is_terminal() {
                    "-".to_owned()
                } else {
                    unit.pids
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let uptime = if unit.state.is_terminal() {
                    "-".to_owned()
                } else {
                    format_duration_ms(now_ms.saturating_sub(unit.started_at_ms))
                };
                let row_text = format!(
                    "{marker} {:<9} {:<16} {:<12} {:<9} {:<8} {:<7} {}",
                    truncate_to_width(&unit.kind, 9),
                    truncate_to_width(unit.display_name(), 16),
                    truncate_to_width(&unit.state.label(), 12),
                    truncate_to_width(&pids, 9),
                    truncate_to_width(&uptime, 8),
                    unit.leases,
                    unit.command
                );
                let style = if selected {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    state_style(unit.state)
                };
                body.push(Line::from(Span::styled(
                    truncate_to_width(&row_text, max_w),
                    style,
                )));
            }
        }

        let footer_text = self.status.as_ref().map_or_else(
            || {
                "j/k select | Enter/i info | l logs | s stop | r restart | x kill | a all | q quit"
                    .to_owned()
            },
            |banner| banner.text.clone(),
        );
        let footer = vec![Line::from(Span::styled(
            truncate_to_width(&footer_text, max_w),
            status_style(self.status.as_ref()),
        ))];

        ("Processes".to_owned(), header, body, footer)
    }

    fn build_info_frame(
        &self,
        now_ms: u64,
        max_w: usize,
    ) -> (
        String,
        Vec<Line<'static>>,
        Vec<Line<'static>>,
        Vec<Line<'static>>,
    ) {
        let Some(detail) = &self.detail else {
            return (
                "Process Info".to_owned(),
                vec![Line::from("No unit selected")],
                vec![Line::from("Press Esc to return")],
                vec![Line::from("Esc/q back")],
            );
        };
        let unit = &detail.unit;
        let title = format!("Process Info: {}", unit.display_name());
        let header = vec![Line::from(Span::styled(
            truncate_to_width(
                &format!("{} ({}) — {}", unit.kind, unit.id, unit.state.label()),
                max_w,
            ),
            state_style(unit.state).add_modifier(Modifier::BOLD),
        ))];

        let uptime = if unit.state.is_terminal() {
            "-".to_owned()
        } else {
            format_duration_ms(now_ms.saturating_sub(unit.started_at_ms))
        };
        let mut body = vec![
            kv_line("Scope", &unit.scope.display_label(), max_w),
            kv_line("Key", &unit.key, max_w),
            kv_line("Command", &unit.command, max_w),
            kv_line("Directory", unit.cwd.as_deref().unwrap_or("-"), max_w),
            kv_line("Uptime", &uptime, max_w),
            kv_line("Leases", &unit.leases.to_string(), max_w),
            kv_line("Restarts", &unit.restart_count.to_string(), max_w),
            kv_line("Hold Policy", &detail.hold_policy, max_w),
            kv_line("Restart Policy", &detail.restart_policy, max_w),
            kv_line("Owner", detail.owner.as_deref().unwrap_or("-"), max_w),
        ];
        if let Some(reason) = &detail.exit_reason {
            body.push(kv_line("Exit Reason", reason, max_w));
        }

        let footer = vec![Line::from("Esc/q back | l view logs")];
        (title, header, body, footer)
    }

    fn build_logs_frame(
        &self,
        max_w: usize,
    ) -> (
        String,
        Vec<Line<'static>>,
        Vec<Line<'static>>,
        Vec<Line<'static>>,
    ) {
        let name = self
            .selected_unit()
            .map_or("unit", ProcessUnit::display_name);
        let title = format!("Process Logs: {name}");
        let header = vec![Line::from(format!(
            "{} lines captured",
            self.log_lines.len()
        ))];
        let body = if self.log_lines.is_empty() {
            vec![Line::from(Span::styled(
                "No process log output",
                Style::default().fg(Color::DarkGray),
            ))]
        } else {
            self.log_lines
                .iter()
                .map(|line| Line::from(truncate_to_width(line, max_w)))
                .collect()
        };
        let footer = vec![Line::from("Esc/q back | j/k scroll | r reload logs")];
        (title, header, body, footer)
    }

    fn set_status(&mut self, tone: NoticeTone, text: impl Into<String>) {
        self.status = Some(StatusBanner {
            tone,
            text: sanitize_single_line(&text.into()),
            emitted_at_ms: self.clock.now_unix_ms(),
            sticky: tone == NoticeTone::Error,
        });
    }

    fn set_error(&mut self, err: &TuiAppError) {
        self.set_status(NoticeTone::Error, err.to_string());
    }
}

fn sanitize_unit(unit: &mut ProcessUnit) {
    unit.id = sanitize_single_line(&unit.id);
    unit.kind = sanitize_single_line(&unit.kind);
    unit.key = sanitize_single_line(&unit.key);
    unit.label = unit.label.as_deref().map(sanitize_single_line);
    unit.command = sanitize_single_line(&unit.command);
    unit.cwd = unit.cwd.as_deref().map(sanitize_single_line);
    if let ProcessScope::Project { dir } = &mut unit.scope {
        *dir = sanitize_single_line(dir);
    }
}

fn format_duration_ms(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1_000;
    let hours = total_secs / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m{seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

fn kv_line(key: &str, value: &str, max_width: usize) -> Line<'static> {
    Line::from(truncate_to_width(&format!("{key:<15}: {value}"), max_width))
}

fn state_style(state: ProcessState) -> Style {
    match state {
        ProcessState::Ready | ProcessState::Running => Style::default().fg(Color::Green),
        ProcessState::Failed { .. } => Style::default().fg(Color::Red),
        ProcessState::Exited { .. } => Style::default().fg(Color::DarkGray),
        ProcessState::Starting | ProcessState::Stopping => Style::default().fg(Color::Yellow),
    }
}

fn status_style(status: Option<&StatusBanner>) -> Style {
    match status.map(|banner| banner.tone) {
        Some(NoticeTone::Error) => Style::default().fg(Color::Red),
        Some(NoticeTone::Warning) => Style::default().fg(Color::Yellow),
        Some(NoticeTone::Success) => Style::default().fg(Color::Green),
        _ => Style::default().fg(Color::DarkGray),
    }
}
