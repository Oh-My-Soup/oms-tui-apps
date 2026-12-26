//! Bounded, filterable, expandable fullscreen session log viewer (`LogViewerApp`).

use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

use oms_contracts::SessionId;
use oms_sdk::{Clock, SystemClock};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use serde_json::Value;

use crate::{
    error::TuiAppError,
    frame::{ScrollState, render_viewer_chrome},
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard, NoticeTone, StatusBanner},
    sanitize::{sanitize_single_line, truncate_to_width, wrap_to_width},
};

/// Default maximum log entries retained in memory (`CS-37`).
pub const DEFAULT_MAX_LOG_ENTRIES: usize = 10_000;

/// Absolute upper cap on log ring capacity (`CS-37`).
pub const HARD_MAX_LOG_ENTRIES: usize = 50_000;

/// Maximum bytes retained per single log line (`CS-37`).
pub const MAX_LOG_LINE_BYTES: usize = 16_384;

/// Maximum bytes accepted in the interactive filter query (`CS-37`).
pub const MAX_LOG_FILTER_BYTES: usize = 256;

/// Entries revealed per older-history load step.
pub const LOG_PAGE_CHUNK: usize = 50;

/// Marker line inserted between entries from earlier sessions and the active process.
pub const SESSION_BOUNDARY_WARNING: &str =
    "### WARNING - Logs above are older than current session!";

/// Injected historical log pager trait (`CS-29`).
pub trait LogHistorySource: Send {
    /// Return `true` when older log chunks remain available to load.
    fn has_older_logs(&self) -> bool;

    /// Load the next older chunk of raw log lines (oldest first).
    fn load_older_logs(&mut self, max_lines: usize) -> Result<Vec<String>, TuiAppError>;
}

/// One sanitized, parsed log entry stored in [`BoundedLogRing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Monotonically assigned sequence number within the ring.
    pub sequence: u64,
    /// Sanitized single-line representation (`CS-55`).
    pub text: String,
    /// Parsed Unix millisecond timestamp when present in JSON logs.
    pub timestamp_ms: Option<u64>,
    /// Parsed process ID when present in JSON logs.
    pub pid: Option<u32>,
    /// Optional typed OMS session identifier (`CS-27`).
    pub session_id: Option<SessionId>,
    /// Optional log level (`error`, `warn`, `info`, `debug`).
    pub level: Option<String>,
    /// Whether the original line exceeded [`MAX_LOG_LINE_BYTES`] and was truncated.
    pub truncated: bool,
}

/// Bounded FIFO ring buffer of sanitized log entries (`CS-37`).
#[derive(Debug, Clone)]
pub struct BoundedLogRing {
    entries: VecDeque<LogEntry>,
    max_entries: usize,
    next_sequence: u64,
    dropped_entries: u64,
    total_ingested: u64,
}

impl BoundedLogRing {
    /// Create a bounded log ring capped at `max_entries` (clamped to `1..=HARD_MAX_LOG_ENTRIES`).
    pub fn new(max_entries: usize) -> Self {
        let bounded = max_entries.clamp(1, HARD_MAX_LOG_ENTRIES);
        Self {
            entries: VecDeque::new(),
            max_entries: bounded,
            next_sequence: 1,
            dropped_entries: 0,
            total_ingested: 0,
        }
    }

    /// Configured maximum entry capacity.
    pub const fn capacity(&self) -> usize {
        self.max_entries
    }

    /// Number of entries currently retained.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the ring contains zero entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of oldest entries evicted because of capacity limits.
    pub const fn dropped_entries(&self) -> u64 {
        self.dropped_entries
    }

    /// Total entries ingested since creation.
    pub const fn total_ingested(&self) -> u64 {
        self.total_ingested
    }

    /// Borrow an entry by 0-based index (oldest first).
    pub fn get(&self, index: usize) -> Option<&LogEntry> {
        self.entries.get(index)
    }

    /// Iterate over all retained entries from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.iter()
    }

    /// Push one raw log line, sanitizing escapes and enforcing line and ring bounds (`CS-37`, `CS-55`).
    pub fn push_line(&mut self, raw_line: &str) {
        let entry = parse_sanitized_log_line(self.next_sequence, raw_line);
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.total_ingested = self.total_ingested.saturating_add(1);
        if self.entries.len() >= self.max_entries {
            self.entries.pop_front();
            self.dropped_entries = self.dropped_entries.saturating_add(1);
        }
        self.entries.push_back(entry);
    }

    /// Prepend older historical lines if room remains without evicting newer entries.
    pub fn prepend_older_lines(&mut self, older_lines: &[String]) -> usize {
        let room = self.max_entries.saturating_sub(self.entries.len());
        if room == 0 || older_lines.is_empty() {
            return 0;
        }
        let start = older_lines.len().saturating_sub(room);
        let slice = older_lines.get(start..).unwrap_or(&[]);
        let mut added = 0usize;
        for raw in slice.iter().rev() {
            let entry = parse_sanitized_log_line(self.next_sequence, raw);
            self.next_sequence = self.next_sequence.saturating_add(1);
            self.entries.push_front(entry);
            added = added.saturating_add(1);
        }
        added
    }
}

impl Default for BoundedLogRing {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_LOG_ENTRIES)
    }
}

/// Fullscreen interactive session log viewer (`oms debug logs`).
pub struct LogViewerApp {
    clock: Arc<dyn Clock>,
    guard: AuxiliarySurfaceGuard,
    ring: BoundedLogRing,
    process_start_ms: u64,
    process_pid: u32,
    filter_query: String,
    process_only: bool,
    visible_indices: Vec<usize>,
    cursor: usize,
    selection_anchor: Option<usize>,
    expanded_sequences: BTreeSet<u64>,
    scroll: ScrollState,
    status: Option<StatusBanner>,
}

impl LogViewerApp {
    /// Create a new [`LogViewerApp`] using the system clock and default ring capacity.
    pub fn new(process_start_ms: u64, process_pid: u32) -> Self {
        Self::with_capacity_and_clock(
            DEFAULT_MAX_LOG_ENTRIES,
            process_start_ms,
            process_pid,
            Arc::new(SystemClock),
        )
    }

    /// Create a [`LogViewerApp`] with explicit ring capacity and injectable [`Clock`].
    pub fn with_capacity_and_clock(
        max_entries: usize,
        process_start_ms: u64,
        process_pid: u32,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            clock,
            guard: AuxiliarySurfaceGuard::new(),
            ring: BoundedLogRing::new(max_entries),
            process_start_ms,
            process_pid,
            filter_query: String::new(),
            process_only: false,
            visible_indices: Vec::new(),
            cursor: 0,
            selection_anchor: None,
            expanded_sequences: BTreeSet::new(),
            scroll: ScrollState::new(true),
            status: None,
        }
    }

    /// Return the `R16` surface guard confirming this viewer cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Access the underlying bounded log ring buffer.
    pub const fn ring(&self) -> &BoundedLogRing {
        &self.ring
    }

    /// Active substring filter query.
    pub fn filter_query(&self) -> &str {
        &self.filter_query
    }

    /// Whether PID-only filtering is enabled.
    pub const fn process_only(&self) -> bool {
        self.process_only
    }

    /// Number of entries matching the active filter.
    pub fn visible_count(&self) -> usize {
        self.visible_indices.len()
    }

    /// Number of currently expanded entries.
    pub fn expanded_count(&self) -> usize {
        self.expanded_sequences.len()
    }

    /// Ingest a raw log line into the bounded ring and refresh visible indices.
    pub fn push_line(&mut self, raw_line: &str) {
        self.ring.push_line(raw_line);
        self.rebuild_visible();
    }

    /// Ingest newline-delimited raw log text.
    pub fn push_log_block(&mut self, raw_text: &str) {
        for line in raw_text.lines().filter(|line| !line.is_empty()) {
            self.ring.push_line(line);
        }
        self.rebuild_visible();
    }

    /// Load older history lines from an injected [`LogHistorySource`].
    pub fn load_older_from(
        &mut self,
        source: &mut dyn LogHistorySource,
    ) -> Result<usize, TuiAppError> {
        if !source.has_older_logs() {
            return Ok(0);
        }
        let older = source.load_older_logs(LOG_PAGE_CHUNK)?;
        let added = self.ring.prepend_older_lines(&older);
        self.rebuild_visible();
        if added > 0 {
            self.set_status(
                NoticeTone::Info,
                format!("Loaded {added} older log entries"),
            );
        }
        Ok(added)
    }

    /// Update the substring filter query.
    pub fn set_filter_query(&mut self, query: impl Into<String>) {
        let mut clean = sanitize_single_line(&query.into());
        while clean.len() > MAX_LOG_FILTER_BYTES {
            clean.pop();
        }
        self.filter_query = clean;
        self.rebuild_visible();
    }

    /// Toggle filtering to entries matching `process_pid`.
    pub fn toggle_process_only(&mut self) {
        self.process_only = !self.process_only;
        self.rebuild_visible();
    }

    /// Return all currently selected sanitized log lines.
    pub fn selected_lines(&self) -> Vec<String> {
        self.selected_visible_positions()
            .into_iter()
            .filter_map(|vis_pos| self.visible_indices.get(vis_pos).copied())
            .filter_map(|ring_idx| self.ring.get(ring_idx))
            .map(|entry| entry.text.clone())
            .collect()
    }

    /// Dispatch a keyboard event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(
        &mut self,
        key: AppKeyEvent,
        history: Option<&mut dyn LogHistorySource>,
    ) -> AppOutcome {
        if key.modifiers.ctrl {
            match key.code {
                AppKeyCode::Char('c') => {
                    let payload = self.selected_lines().join("\n");
                    if payload.is_empty() {
                        self.set_status(NoticeTone::Warning, "No log entry selected");
                        return AppOutcome::Continue;
                    }
                    let count = payload.lines().count();
                    self.set_status(NoticeTone::Success, format!("Copied {count} log entries"));
                    return AppOutcome::CopyToClipboard(payload);
                }
                AppKeyCode::Char('p') => {
                    self.toggle_process_only();
                    return AppOutcome::Continue;
                }
                AppKeyCode::Char('a') => {
                    if !self.visible_indices.is_empty() {
                        self.selection_anchor = Some(0);
                        self.cursor = self.visible_indices.len().saturating_sub(1);
                    }
                    return AppOutcome::Continue;
                }
                AppKeyCode::Char('u') => {
                    self.filter_query.clear();
                    self.rebuild_visible();
                    return AppOutcome::Continue;
                }
                AppKeyCode::Char('o') => {
                    if let Some(source) = history {
                        if let Err(err) = self.load_older_from(source) {
                            self.set_status(NoticeTone::Error, err.to_string());
                        }
                    }
                    return AppOutcome::Continue;
                }
                _ => {}
            }
        }

        match key.code {
            AppKeyCode::Esc => AppOutcome::Exit,
            AppKeyCode::Up => {
                if self.cursor == 0 {
                    if let Some(source) = history {
                        if let Err(err) = self.load_older_from(source) {
                            self.set_status(NoticeTone::Error, err.to_string());
                        }
                    }
                }
                self.move_cursor(-1, key.modifiers.shift);
                AppOutcome::Continue
            }
            AppKeyCode::Down => {
                self.move_cursor(1, key.modifiers.shift);
                AppOutcome::Continue
            }
            AppKeyCode::PageUp => {
                let page = isize::try_from(self.scroll.viewport_height())
                    .unwrap_or(10)
                    .max(1);
                self.move_cursor(-page, false);
                AppOutcome::Continue
            }
            AppKeyCode::PageDown => {
                let page = isize::try_from(self.scroll.viewport_height())
                    .unwrap_or(10)
                    .max(1);
                self.move_cursor(page, false);
                AppOutcome::Continue
            }
            AppKeyCode::Home => {
                self.selection_anchor = None;
                self.cursor = 0;
                self.scroll.jump_top();
                AppOutcome::Continue
            }
            AppKeyCode::End => {
                self.selection_anchor = None;
                self.cursor = self.visible_indices.len().saturating_sub(1);
                self.scroll.jump_bottom(self.visible_indices.len(), true);
                AppOutcome::Continue
            }
            AppKeyCode::Right => {
                self.set_selected_expanded(true);
                AppOutcome::Continue
            }
            AppKeyCode::Left => {
                self.set_selected_expanded(false);
                AppOutcome::Continue
            }
            AppKeyCode::Backspace => {
                self.filter_query.pop();
                self.rebuild_visible();
                AppOutcome::Continue
            }
            AppKeyCode::Space => {
                if self.filter_query.len() < MAX_LOG_FILTER_BYTES {
                    self.filter_query.push(' ');
                    self.rebuild_visible();
                }
                AppOutcome::Continue
            }
            AppKeyCode::Char(ch)
                if !key.modifiers.ctrl && !key.modifiers.alt && !ch.is_control() =>
            {
                if self.filter_query.len().saturating_add(ch.len_utf8()) <= MAX_LOG_FILTER_BYTES {
                    self.filter_query.push(ch);
                    self.rebuild_visible();
                }
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    /// Render the log viewer onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let max_w = usize::from(area.width).saturating_sub(2).max(1);
        let selected_set: BTreeSet<usize> = self.selected_visible_positions().into_iter().collect();

        let summary = format!(
            "showing {}/{} | dropped {} | selected {} | expanded {}",
            self.visible_indices.len(),
            self.ring.len(),
            self.ring.dropped_entries(),
            selected_set.len(),
            self.expanded_sequences.len(),
        );
        let pid_badge = if self.process_only {
            format!("pid={} [ON]", self.process_pid)
        } else {
            "pid [OFF]".to_owned()
        };
        let filter_row = if self.filter_query.is_empty() {
            format!("filter: <type to filter>  |  {pid_badge}")
        } else {
            format!("filter: {}  |  {pid_badge}", self.filter_query)
        };
        let header = vec![
            Line::from(Span::styled(
                truncate_to_width(&summary, max_w),
                Style::default().fg(Color::Cyan),
            )),
            Line::from(Span::styled(
                truncate_to_width(&filter_row, max_w),
                Style::default().fg(Color::Yellow),
            )),
        ];

        let mut body = Vec::new();
        let mut saw_older = false;
        let mut boundary_emitted = false;
        let mut cursor_body_row = 0usize;

        for (vis_pos, &ring_idx) in self.visible_indices.iter().enumerate() {
            let Some(entry) = self.ring.get(ring_idx) else {
                continue;
            };
            if let Some(ts) = entry.timestamp_ms {
                if ts < self.process_start_ms {
                    saw_older = true;
                } else if saw_older && !boundary_emitted {
                    boundary_emitted = true;
                    body.push(Line::from(Span::styled(
                        truncate_to_width(SESSION_BOUNDARY_WARNING, max_w),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
            }

            let is_cursor = vis_pos == self.cursor;
            let is_selected = selected_set.contains(&vis_pos);
            let is_expanded = self.expanded_sequences.contains(&entry.sequence);
            let marker = if is_cursor {
                ">"
            } else if is_selected {
                "*"
            } else {
                " "
            };
            let arrow = if is_expanded { "v" } else { ">" };
            let prefix = format!("{marker}{arrow} ");
            let style = log_entry_style(entry.level.as_deref(), is_selected);
            if is_cursor {
                cursor_body_row = body.len();
            }

            let content_w = max_w.saturating_sub(prefix.len()).max(1);
            if is_expanded {
                let wrapped = wrap_to_width(&entry.text, content_w, 32);
                for (line_idx, seg) in wrapped.into_iter().enumerate() {
                    let row_prefix = if line_idx == 0 {
                        prefix.as_str()
                    } else {
                        "   "
                    };
                    body.push(Line::from(Span::styled(
                        truncate_to_width(&format!("{row_prefix}{seg}"), max_w),
                        style,
                    )));
                }
            } else {
                body.push(Line::from(Span::styled(
                    truncate_to_width(&format!("{prefix}{}", entry.text), max_w),
                    style,
                )));
            }
        }

        if body.is_empty() {
            body.push(Line::from(Span::styled(
                "No matching log entries",
                Style::default().fg(Color::DarkGray),
            )));
        } else if !self.scroll.is_following_tail() {
            self.scroll.ensure_visible(cursor_body_row, body.len());
        }

        let footer_msg = self.status.as_ref().map_or_else(
            || "Esc close | Ctrl+C copy | Up/Down move | Shift select | Left/Right expand | Ctrl+P pid | Ctrl+A all".to_owned(),
            |banner| banner.text.clone(),
        );
        let footer = vec![Line::from(truncate_to_width(&footer_msg, max_w))];

        render_viewer_chrome(
            frame,
            area,
            "Recent Logs",
            &header,
            &body,
            &mut self.scroll,
            &footer,
        );
    }

    fn rebuild_visible(&mut self) {
        let lower_query = self.filter_query.to_ascii_lowercase();
        self.visible_indices.clear();
        for (idx, entry) in self.ring.iter().enumerate() {
            if self.process_only && entry.pid != Some(self.process_pid) {
                continue;
            }
            if !lower_query.is_empty() && !entry.text.to_ascii_lowercase().contains(&lower_query) {
                continue;
            }
            self.visible_indices.push(idx);
        }
        if self.visible_indices.is_empty() {
            self.cursor = 0;
            self.selection_anchor = None;
        } else {
            let last = self.visible_indices.len().saturating_sub(1);
            self.cursor = self.cursor.min(last);
            if let Some(anchor) = self.selection_anchor {
                self.selection_anchor = Some(anchor.min(last));
            }
        }
    }

    fn move_cursor(&mut self, delta: isize, extend_selection: bool) {
        if self.visible_indices.is_empty() {
            return;
        }
        self.scroll.set_follow_tail(false);
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        let max_idx = self.visible_indices.len().saturating_sub(1);
        let next = if delta < 0 {
            self.cursor.saturating_sub(delta.unsigned_abs())
        } else {
            self.cursor.saturating_add(delta.unsigned_abs())
        };
        self.cursor = next.min(max_idx);
    }

    fn selected_visible_positions(&self) -> Vec<usize> {
        if self.visible_indices.is_empty() {
            return Vec::new();
        }
        let clamped_cursor = self
            .cursor
            .min(self.visible_indices.len().saturating_sub(1));
        match self.selection_anchor {
            Some(anchor) => {
                let clamped_anchor = anchor.min(self.visible_indices.len().saturating_sub(1));
                let low = clamped_anchor.min(clamped_cursor);
                let high = clamped_anchor.max(clamped_cursor);
                (low..=high).collect()
            }
            None => vec![clamped_cursor],
        }
    }

    fn set_selected_expanded(&mut self, expanded: bool) {
        let sequences: Vec<u64> = self
            .selected_visible_positions()
            .into_iter()
            .filter_map(|vis_pos| self.visible_indices.get(vis_pos).copied())
            .filter_map(|ring_idx| self.ring.get(ring_idx))
            .map(|entry| entry.sequence)
            .collect();
        for seq in sequences {
            if expanded {
                self.expanded_sequences.insert(seq);
            } else {
                self.expanded_sequences.remove(&seq);
            }
        }
    }

    fn set_status(&mut self, tone: NoticeTone, text: impl Into<String>) {
        self.status = Some(StatusBanner {
            tone,
            text: sanitize_single_line(&text.into()),
            emitted_at_ms: self.clock.now_unix_ms(),
            sticky: tone == NoticeTone::Error,
        });
    }
}

fn parse_sanitized_log_line(sequence: u64, raw_line: &str) -> LogEntry {
    let mut timestamp_ms = None;
    let mut pid = None;
    let mut session_id = None;
    let mut level = None;

    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_line) {
        if let Some(ts_num) = map.get("timestamp_ms").and_then(Value::as_u64) {
            timestamp_ms = Some(ts_num);
        }
        if let Some(pid_num) = map
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|val| u32::try_from(val).ok())
        {
            pid = Some(pid_num);
        }
        if let Some(sid_num) = map.get("session_id").and_then(Value::as_u64) {
            session_id = Some(SessionId::new(sid_num));
        }
        if let Some(lvl_str) = map.get("level").and_then(Value::as_str) {
            level = Some(sanitize_single_line(lvl_str).to_ascii_lowercase());
        }
    }

    let cleaned = sanitize_single_line(raw_line);
    let (text, truncated) = bound_utf8_bytes(&cleaned, MAX_LOG_LINE_BYTES);

    LogEntry {
        sequence,
        text,
        timestamp_ms,
        pid,
        session_id,
        level,
        truncated,
    }
}

fn bound_utf8_bytes(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_owned(), false);
    }
    let mut out = String::with_capacity(max_bytes);
    for ch in input.chars() {
        if out.len().saturating_add(ch.len_utf8()) > max_bytes.saturating_sub(3) {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    (out, true)
}

fn log_entry_style(level: Option<&str>, selected: bool) -> Style {
    let base = match level {
        Some("error" | "fatal") => Style::default().fg(Color::Red),
        Some("warn" | "warning") => Style::default().fg(Color::Yellow),
        Some("debug" | "trace") => Style::default().fg(Color::DarkGray),
        _ => Style::default().fg(Color::White),
    };
    if selected {
        base.add_modifier(Modifier::REVERSED)
    } else {
        base
    }
}
