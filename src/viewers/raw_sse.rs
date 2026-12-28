//! Bounded raw provider SSE viewer with mandatory header and API-key redaction (`CS-37`, `CS-55`).

use std::{collections::VecDeque, sync::Arc};

use oms_sdk::{Clock, SystemClock};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    frame::{ScrollState, render_viewer_chrome},
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard, NoticeTone, StatusBanner},
    redact::StreamRedactor,
    sanitize::{sanitize_single_line, truncate_to_width},
};

/// Default maximum SSE records retained in [`RawSseRingBuffer`] (`CS-37`).
pub const DEFAULT_MAX_SSE_RECORDS: usize = 1_000;

/// Default maximum aggregate bytes retained in [`RawSseRingBuffer`] (`CS-37`).
pub const DEFAULT_MAX_SSE_BYTES: usize = 512_000;

/// Maximum bytes retained for a single SSE event payload before head-truncation (`CS-37`).
pub const MAX_SSE_EVENT_BYTES: usize = 64_000;

/// Maximum headers retained per HTTP response record (`CS-37`).
pub const MAX_SSE_HEADER_COUNT: usize = 128;

/// Maximum bytes retained per HTTP header name (`CS-37`).
pub const MAX_SSE_HEADER_NAME_BYTES: usize = 256;

/// Maximum bytes retained per HTTP header value (`CS-37`).
pub const MAX_SSE_HEADER_VALUE_BYTES: usize = 2_048;

/// Maximum bytes retained per SSE metadata field (`provider`, `model`, `request_id`, `event_name`).
pub const MAX_SSE_METADATA_FIELD_BYTES: usize = 256;

/// Length threshold above which JSON `data:` payloads are pretty-printed across lines.
const PRETTY_PRINT_THRESHOLD: usize = 100;

/// Sanitized and redacted HTTP header captured on a provider SSE response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawSseHeader {
    /// Sanitized header name.
    pub name: String,
    /// Redacted and sanitized header value (`CS-55`).
    pub value: String,
}

/// One captured provider HTTP response header block or raw Server-Sent Event record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RawSseRecord {
    /// HTTP response metadata and redacted headers initiating an SSE stream.
    Response {
        /// Monotonic sequence number in the ring.
        sequence: u64,
        /// Capture timestamp in Unix milliseconds.
        timestamp_ms: u64,
        /// Provider identifier.
        provider: String,
        /// Model identifier.
        model: String,
        /// HTTP status code.
        status: u16,
        /// Optional provider request ID.
        request_id: Option<String>,
        /// Captured headers with sensitive credentials redacted (`CS-55`).
        headers: Vec<RawSseHeader>,
    },
    /// One raw SSE frame belonging to a stream.
    Event {
        /// Monotonic sequence number in the ring.
        sequence: u64,
        /// Capture timestamp in Unix milliseconds.
        timestamp_ms: u64,
        /// Provider identifier.
        provider: String,
        /// Model identifier.
        model: String,
        /// Optional SSE `event:` type.
        event_name: Option<String>,
        /// Redacted and sanitized wire lines (`event:`, `data:`, etc.).
        raw_lines: Vec<String>,
        /// Whether this event exceeded [`MAX_SSE_EVENT_BYTES`] and was truncated.
        truncated: bool,
        /// Original byte length before truncation.
        original_bytes: usize,
    },
}

impl RawSseRecord {
    /// Estimate the retained byte footprint of this record for `CS-37` ring accounting.
    pub fn retained_bytes(&self) -> usize {
        match self {
            Self::Response {
                provider,
                model,
                request_id,
                headers,
                ..
            } => {
                let header_bytes: usize = headers
                    .iter()
                    .map(|hdr| {
                        hdr.name
                            .len()
                            .saturating_add(hdr.value.len())
                            .saturating_add(4)
                    })
                    .fold(0usize, usize::saturating_add);
                provider
                    .len()
                    .saturating_add(model.len())
                    .saturating_add(request_id.as_ref().map_or(0, String::len))
                    .saturating_add(header_bytes)
                    .saturating_add(32)
            }
            Self::Event {
                provider,
                model,
                event_name,
                raw_lines,
                ..
            } => {
                let line_bytes: usize = raw_lines
                    .iter()
                    .map(|line| line.len().saturating_add(1))
                    .fold(0usize, usize::saturating_add);
                provider
                    .len()
                    .saturating_add(model.len())
                    .saturating_add(event_name.as_ref().map_or(0, String::len))
                    .saturating_add(line_bytes)
                    .saturating_add(16)
            }
        }
    }

    /// Format this record into sanitized SSE wire lines.
    pub fn wire_lines(&self) -> Vec<String> {
        match self {
            Self::Response {
                provider,
                model,
                status,
                request_id,
                headers,
                ..
            } => {
                let mut out = vec![format!(
                    ": response provider={provider} model={model} status={status}{}",
                    request_id
                        .as_deref()
                        .map_or_else(String::new, |req| format!(" request_id={req}"))
                )];
                for header in headers {
                    out.push(format!(": header {}: {}", header.name, header.value));
                }
                out
            }
            Self::Event { raw_lines, .. } => raw_lines.clone(),
        }
    }
}

/// Snapshot of retained records and eviction counters from [`RawSseRingBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSseSnapshot {
    /// Retained redacted records in oldest-to-newest order.
    pub records: Vec<RawSseRecord>,
    /// Number of evicted oldest records due to memory/count bounds.
    pub dropped_records: u64,
    /// Aggregate bytes evicted from the ring.
    pub dropped_bytes: u64,
    /// Total SSE events observed.
    pub total_events: u64,
    /// Current retained byte footprint.
    pub retained_bytes: usize,
    /// Timestamp of most recent capture, if any.
    pub last_updated_ms: Option<u64>,
}

/// Bounded ring buffer of redacted raw SSE records (`CS-37`, `CS-55`).
#[derive(Debug, Clone)]
pub struct RawSseRingBuffer {
    records: VecDeque<(RawSseRecord, usize)>,
    max_records: usize,
    max_bytes: usize,
    max_event_bytes: usize,
    retained_bytes: usize,
    next_sequence: u64,
    dropped_records: u64,
    dropped_bytes: u64,
    total_events: u64,
    last_updated_ms: Option<u64>,
    redactor: StreamRedactor,
}

impl RawSseRingBuffer {
    /// Create a ring buffer with explicit record, aggregate byte, and per-event byte limits (`CS-37`).
    ///
    /// Clamps `max_event_bytes` to at most `max_bytes` so single records never bypass the ring cap.
    pub fn new(max_records: usize, max_bytes: usize, max_event_bytes: usize) -> Self {
        let bounded_max_bytes = max_bytes.max(256);
        let bounded_event_bytes = max_event_bytes.clamp(128, bounded_max_bytes);
        Self {
            records: VecDeque::new(),
            max_records: max_records.max(1),
            max_bytes: bounded_max_bytes,
            max_event_bytes: bounded_event_bytes,
            retained_bytes: 0,
            next_sequence: 1,
            dropped_records: 0,
            dropped_bytes: 0,
            total_events: 0,
            last_updated_ms: None,
            redactor: StreamRedactor::new(),
        }
    }

    /// Register an additional session secret literal to scrub from all captured frames (`CS-55`).
    pub fn register_secret(&mut self, secret: impl Into<String>) -> bool {
        self.redactor.register_secret(secret)
    }

    /// Record a provider HTTP response with mandatory header redaction, escape sanitization,
    /// and strict per-field and aggregate byte caps (`CS-37`, `CS-55`).
    pub fn push_response(
        &mut self,
        timestamp_ms: u64,
        provider: &str,
        model: &str,
        status: u16,
        request_id: Option<&str>,
        raw_headers: &[(String, String)],
    ) {
        let field_cap = MAX_SSE_METADATA_FIELD_BYTES.min(self.max_bytes / 4);
        let safe_provider = bound_utf8_bytes(
            &sanitize_single_line(&self.redactor.redact_text(provider)),
            field_cap,
        );
        let safe_model = bound_utf8_bytes(
            &sanitize_single_line(&self.redactor.redact_text(model)),
            field_cap,
        );
        let safe_request_id = request_id.map(|val| {
            bound_utf8_bytes(
                &sanitize_single_line(&self.redactor.redact_text(val)),
                field_cap,
            )
        });

        let base_overhead = safe_provider
            .len()
            .saturating_add(safe_model.len())
            .saturating_add(safe_request_id.as_ref().map_or(0, String::len))
            .saturating_add(32);
        let header_budget = self
            .max_event_bytes
            .min(self.max_bytes)
            .saturating_sub(base_overhead);
        let mut header_bytes_used = 0usize;
        let mut headers = Vec::new();

        for (name, value) in raw_headers.iter().take(MAX_SSE_HEADER_COUNT) {
            let clean_name =
                bound_utf8_bytes(&sanitize_single_line(name), MAX_SSE_HEADER_NAME_BYTES);
            let safe_value = bound_utf8_bytes(
                &sanitize_single_line(&self.redactor.redact_header_value(&clean_name, value)),
                MAX_SSE_HEADER_VALUE_BYTES,
            );
            let entry_cost = clean_name
                .len()
                .saturating_add(safe_value.len())
                .saturating_add(4);
            if header_bytes_used.saturating_add(entry_cost) > header_budget {
                break;
            }
            header_bytes_used = header_bytes_used.saturating_add(entry_cost);
            headers.push(RawSseHeader {
                name: clean_name,
                value: safe_value,
            });
        }

        let record = RawSseRecord::Response {
            sequence: self.next_sequence,
            timestamp_ms,
            provider: safe_provider,
            model: safe_model,
            status,
            request_id: safe_request_id,
            headers,
        };
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.last_updated_ms = Some(timestamp_ms);
        self.push_bounded(record);
    }

    /// Record one raw SSE event with mandatory key/token redaction, escape sanitization,
    /// and pre-storage per-event and aggregate byte caps (`CS-37`, `CS-55`).
    pub fn push_event(
        &mut self,
        timestamp_ms: u64,
        provider: &str,
        model: &str,
        event_name: Option<&str>,
        raw_lines: &[String],
    ) {
        let field_cap = MAX_SSE_METADATA_FIELD_BYTES.min(self.max_bytes / 4);
        let safe_provider = bound_utf8_bytes(
            &sanitize_single_line(&self.redactor.redact_text(provider)),
            field_cap,
        );
        let safe_model = bound_utf8_bytes(
            &sanitize_single_line(&self.redactor.redact_text(model)),
            field_cap,
        );
        let safe_event_name = event_name.map(|val| {
            bound_utf8_bytes(
                &sanitize_single_line(&self.redactor.redact_text(val)),
                field_cap,
            )
        });

        let original_bytes: usize = raw_lines
            .iter()
            .map(|line| line.len().saturating_add(1))
            .fold(0usize, usize::saturating_add);

        let base_overhead = safe_provider
            .len()
            .saturating_add(safe_model.len())
            .saturating_add(safe_event_name.as_ref().map_or(0, String::len))
            .saturating_add(16);
        let line_budget = self
            .max_event_bytes
            .min(self.max_bytes)
            .saturating_sub(base_overhead);

        let mut cleaned_lines = Vec::new();
        let mut budget_used = 0usize;
        let mut truncated = false;

        for raw_line in raw_lines {
            let scrubbed = sanitize_single_line(&self.redactor.redact_text(raw_line));
            let line_cost = scrubbed.len().saturating_add(1);
            if budget_used.saturating_add(line_cost) > line_budget {
                let remaining = line_budget.saturating_sub(budget_used);
                if remaining > 4 {
                    cleaned_lines.push(bound_utf8_bytes(&scrubbed, remaining.saturating_sub(1)));
                }
                truncated = true;
                break;
            }
            budget_used = budget_used.saturating_add(line_cost);
            cleaned_lines.push(scrubbed);
        }

        let record = RawSseRecord::Event {
            sequence: self.next_sequence,
            timestamp_ms,
            provider: safe_provider,
            model: safe_model,
            event_name: safe_event_name,
            raw_lines: cleaned_lines,
            truncated,
            original_bytes,
        };
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.total_events = self.total_events.saturating_add(1);
        self.last_updated_ms = Some(timestamp_ms);
        self.push_bounded(record);
    }

    /// Snapshot all retained redacted records and eviction statistics.
    pub fn snapshot(&self) -> RawSseSnapshot {
        RawSseSnapshot {
            records: self.records.iter().map(|(rec, _)| rec.clone()).collect(),
            dropped_records: self.dropped_records,
            dropped_bytes: self.dropped_bytes,
            total_events: self.total_events,
            retained_bytes: self.retained_bytes,
            last_updated_ms: self.last_updated_ms,
        }
    }

    /// Export all retained redacted records as sanitized SSE wire text.
    pub fn to_redacted_wire_text(&self) -> String {
        let mut lines = Vec::new();
        if self.dropped_records > 0 {
            lines.push(format!(
                ": oms-debug-dropped records={} bytes={}",
                self.dropped_records, self.dropped_bytes
            ));
            lines.push(String::new());
        }
        for (record, _) in &self.records {
            lines.extend(record.wire_lines());
            if let RawSseRecord::Event {
                truncated: true,
                original_bytes,
                ..
            } = record
            {
                lines.push(format!(
                    ": oms-debug-event-truncated original_bytes={original_bytes}"
                ));
            }
            lines.push(String::new());
        }
        lines.join("\n")
    }

    fn push_bounded(&mut self, record: RawSseRecord) {
        let size = record.retained_bytes();
        if size > self.max_bytes {
            self.dropped_records = self.dropped_records.saturating_add(1);
            self.dropped_bytes = self
                .dropped_bytes
                .saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
            return;
        }
        while !self.records.is_empty()
            && (self.records.len() >= self.max_records
                || self.retained_bytes.saturating_add(size) > self.max_bytes)
        {
            if let Some((_, evicted_size)) = self.records.pop_front() {
                self.retained_bytes = self.retained_bytes.saturating_sub(evicted_size);
                self.dropped_records = self.dropped_records.saturating_add(1);
                self.dropped_bytes = self
                    .dropped_bytes
                    .saturating_add(u64::try_from(evicted_size).unwrap_or(u64::MAX));
            }
        }
        self.retained_bytes = self.retained_bytes.saturating_add(size);
        self.records.push_back((record, size));
    }
}

impl Default for RawSseRingBuffer {
    fn default() -> Self {
        Self::new(
            DEFAULT_MAX_SSE_RECORDS,
            DEFAULT_MAX_SSE_BYTES,
            MAX_SSE_EVENT_BYTES,
        )
    }
}

/// Fullscreen raw provider SSE frame viewer (`oms debug raw-sse`).
///
/// Redacts HTTP headers (`Authorization`, `x-api-key`, `Cookie`, etc.) and embedded API
/// keys/tokens before storage, display, or clipboard export (`CS-55`), and caps memory
/// via [`RawSseRingBuffer`] (`CS-37`).
pub struct RawSseViewerApp {
    clock: Arc<dyn Clock>,
    guard: AuxiliarySurfaceGuard,
    buffer: RawSseRingBuffer,
    pretty_print: bool,
    scroll: ScrollState,
    status: Option<StatusBanner>,
}

impl RawSseViewerApp {
    /// Create a new [`RawSseViewerApp`] with default bounds and the system clock.
    pub fn new() -> Self {
        Self::with_buffer_and_clock(RawSseRingBuffer::default(), Arc::new(SystemClock))
    }

    /// Create a [`RawSseViewerApp`] with a custom bounded ring buffer and injectable [`Clock`].
    pub fn with_buffer_and_clock(buffer: RawSseRingBuffer, clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            guard: AuxiliarySurfaceGuard::new(),
            buffer,
            pretty_print: true,
            scroll: ScrollState::new(true),
            status: None,
        }
    }

    /// Return the `R16` surface guard confirming this viewer cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Register a session secret to scrub from all future ingested SSE records (`CS-55`).
    pub fn register_secret(&mut self, secret: impl Into<String>) -> bool {
        self.buffer.register_secret(secret)
    }

    /// Capture a provider HTTP response with mandatory header redaction.
    pub fn push_response(
        &mut self,
        provider: &str,
        model: &str,
        status: u16,
        request_id: Option<&str>,
        raw_headers: &[(String, String)],
    ) {
        let now_ms = self.clock.now_unix_ms();
        self.buffer
            .push_response(now_ms, provider, model, status, request_id, raw_headers);
    }

    /// Capture a raw SSE frame with mandatory key redaction and size bounds.
    pub fn push_event(
        &mut self,
        provider: &str,
        model: &str,
        event_name: Option<&str>,
        raw_lines: &[String],
    ) {
        let now_ms = self.clock.now_unix_ms();
        self.buffer
            .push_event(now_ms, provider, model, event_name, raw_lines);
    }

    /// Snapshot current redacted ring contents and eviction counters.
    pub fn snapshot(&self) -> RawSseSnapshot {
        self.buffer.snapshot()
    }

    /// Export retained redacted SSE wire text.
    pub fn to_redacted_wire_text(&self) -> String {
        self.buffer.to_redacted_wire_text()
    }

    /// Whether long JSON `data:` frames are pretty-printed.
    pub const fn pretty_print(&self) -> bool {
        self.pretty_print
    }

    /// Whether the viewer currently auto-follows newly arriving frames.
    pub const fn is_following_tail(&self) -> bool {
        self.scroll.is_following_tail()
    }

    /// Dispatch a keyboard event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(&mut self, key: AppKeyEvent) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            let payload = self.buffer.to_redacted_wire_text();
            if payload.trim().is_empty() {
                self.set_status(NoticeTone::Warning, "No raw SSE frames to copy");
                return AppOutcome::Continue;
            }
            self.set_status(NoticeTone::Success, "Copied redacted SSE stream");
            return AppOutcome::CopyToClipboard(payload);
        }

        let total_hint = self.estimate_body_lines();
        match key.code {
            AppKeyCode::Esc | AppKeyCode::Char('q') => AppOutcome::Exit,
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.scroll.scroll_by(-1, total_hint);
                AppOutcome::Continue
            }
            AppKeyCode::Down | AppKeyCode::Char('j') => {
                self.scroll.scroll_by(1, total_hint);
                AppOutcome::Continue
            }
            AppKeyCode::PageUp => {
                let page = isize::try_from(self.scroll.viewport_height())
                    .unwrap_or(10)
                    .max(1);
                self.scroll.scroll_by(-page, total_hint);
                AppOutcome::Continue
            }
            AppKeyCode::PageDown => {
                let page = isize::try_from(self.scroll.viewport_height())
                    .unwrap_or(10)
                    .max(1);
                self.scroll.scroll_by(page, total_hint);
                AppOutcome::Continue
            }
            AppKeyCode::Home | AppKeyCode::Char('g') => {
                self.scroll.jump_top();
                AppOutcome::Continue
            }
            AppKeyCode::End | AppKeyCode::Char('G') => {
                self.scroll.jump_bottom(total_hint, true);
                AppOutcome::Continue
            }
            AppKeyCode::Char('f') => {
                let next = !self.scroll.is_following_tail();
                self.scroll.set_follow_tail(next);
                AppOutcome::Continue
            }
            AppKeyCode::Char('p') => {
                self.pretty_print = !self.pretty_print;
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    /// Render the raw SSE viewer onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let max_w = usize::from(area.width).saturating_sub(2).max(1);
        let snap = self.buffer.snapshot();

        let follow = if self.scroll.is_following_tail() {
            "follow:on"
        } else {
            "follow:off"
        };
        let pretty = if self.pretty_print {
            "pretty:on"
        } else {
            "pretty:off"
        };
        let summary = format!(
            "events {} | records {} | bytes {} | dropped {} | {follow} | {pretty} | redaction:active",
            snap.total_events,
            snap.records.len(),
            snap.retained_bytes,
            snap.dropped_records,
        );
        let header = vec![Line::from(Span::styled(
            truncate_to_width(&summary, max_w),
            Style::default().fg(Color::Cyan),
        ))];

        let mut body = Vec::new();
        if snap.records.is_empty() {
            body.push(Line::from(Span::styled(
                "No raw SSE frames captured yet.",
                Style::default().fg(Color::DarkGray),
            )));
        } else {
            if snap.dropped_records > 0 {
                body.push(Line::from(Span::styled(
                    truncate_to_width(
                        &format!(
                            ": oms-debug-dropped records={} bytes={}",
                            snap.dropped_records, snap.dropped_bytes
                        ),
                        max_w,
                    ),
                    Style::default().fg(Color::Yellow),
                )));
                body.push(Line::from(""));
            }
            for record in &snap.records {
                let raw = record.wire_lines();
                let expanded = if self.pretty_print {
                    expand_pretty_data_lines(&raw)
                } else {
                    raw
                };
                for line in expanded {
                    let style = if line.starts_with(": ") {
                        Style::default().fg(Color::Yellow)
                    } else if line.starts_with("event:") {
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::White)
                    };
                    body.push(Line::from(Span::styled(
                        truncate_to_width(&line, max_w),
                        style,
                    )));
                }
                if let RawSseRecord::Event {
                    truncated: true,
                    original_bytes,
                    ..
                } = record
                {
                    body.push(Line::from(Span::styled(
                        truncate_to_width(
                            &format!(": oms-debug-event-truncated original_bytes={original_bytes}"),
                            max_w,
                        ),
                        Style::default().fg(Color::Yellow),
                    )));
                }
                body.push(Line::from(""));
            }
        }

        let footer_text = self.status.as_ref().map_or_else(
            || {
                "Esc/q close | Ctrl+C copy redacted | j/k scroll | f follow | p pretty | End tail"
                    .to_owned()
            },
            |banner| banner.text.clone(),
        );
        let footer = vec![Line::from(truncate_to_width(&footer_text, max_w))];

        render_viewer_chrome(
            frame,
            area,
            "Raw Provider Stream",
            &header,
            &body,
            &mut self.scroll,
            &footer,
        );
    }

    fn estimate_body_lines(&self) -> usize {
        self.buffer
            .records
            .iter()
            .map(|(rec, _)| rec.wire_lines().len().saturating_add(1))
            .fold(0usize, usize::saturating_add)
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

impl Default for RawSseViewerApp {
    fn default() -> Self {
        Self::new()
    }
}

fn bound_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    if max_bytes == 0 {
        return String::new();
    }
    let ellipsis_len = '…'.len_utf8();
    if max_bytes <= ellipsis_len {
        return String::new();
    }
    let limit = max_bytes.saturating_sub(ellipsis_len);
    let mut out = String::with_capacity(max_bytes);
    for ch in input.chars() {
        if out.len().saturating_add(ch.len_utf8()) > limit {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Expand wide `data: <json>` SSE lines into indented multi-line `data:` rows.
fn expand_pretty_data_lines(raw_lines: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw_lines.len());
    for line in raw_lines {
        if line.len() <= PRETTY_PRINT_THRESHOLD {
            out.push(line.clone());
            continue;
        }
        let Some(body) = line.strip_prefix("data:").map(str::trim) else {
            out.push(line.clone());
            continue;
        };
        if !(body.starts_with('{') || body.starts_with('[')) {
            out.push(line.clone());
            continue;
        }
        match serde_json::from_str::<Value>(body) {
            Ok(parsed) => match serde_json::to_string_pretty(&parsed) {
                Ok(pretty) => {
                    for pretty_line in pretty.lines().take(256) {
                        out.push(format!("data: {}", sanitize_single_line(pretty_line)));
                    }
                }
                Err(_) => out.push(line.clone()),
            },
            Err(_) => out.push(line.clone()),
        }
    }
    out
}
