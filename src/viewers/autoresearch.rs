//! Autoresearch experiment scoreboard dashboard (`AutoresearchDashboardApp`).

use std::{collections::BTreeMap, sync::Arc};

use oms_sdk::{Clock, SystemClock};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use serde::{Deserialize, Serialize};

use crate::{
    frame::{ScrollState, render_viewer_chrome},
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard},
    sanitize::{sanitize_single_line, truncate_to_width},
};

/// Maximum experiment results retained in [`ExperimentState`] (`CS-37`).
pub const MAX_AUTORESEARCH_RESULTS: usize = 10_000;

/// Optimization direction for a numeric experiment metric.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricDirection {
    /// Lower numeric values are better (e.g., latency, error rate, loss).
    #[default]
    LowerIsBetter,
    /// Higher numeric values are better (e.g., throughput, accuracy, score).
    HigherIsBetter,
}

impl MetricDirection {
    /// Return `true` if `candidate` strictly improves on `reference`.
    pub fn is_better(self, candidate: f64, reference: f64) -> bool {
        if !candidate.is_finite() || !reference.is_finite() {
            return false;
        }
        match self {
            Self::LowerIsBetter => candidate < reference,
            Self::HigherIsBetter => candidate > reference,
        }
    }
}

/// Outcome classification of one autoresearch experiment run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperimentStatus {
    /// Improvement accepted and kept.
    Keep,
    /// Candidate rejected and discarded.
    Discard,
    /// Experiment command crashed or timed out.
    Crash,
    /// Verification checks failed.
    ChecksFailed,
}

impl ExperimentStatus {
    /// Short badge rendered in the scoreboard table.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Keep => "KEEP",
            Self::Discard => "DISC",
            Self::Crash => "CRSH",
            Self::ChecksFailed => "FAIL",
        }
    }
}

/// Secondary metric definition tracked alongside the primary metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricDef {
    /// Metric identifier.
    pub name: String,
    /// Optional display unit (`ms`, `MB`, `%`).
    pub unit: String,
    /// Optimization direction.
    pub direction: MetricDirection,
}

/// Result record for one completed experiment iteration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExperimentResult {
    /// 1-based run number.
    pub run_number: u64,
    /// Segment identifier grouping experiments under one baseline.
    pub segment: u32,
    /// Final run status.
    pub status: ExperimentStatus,
    /// Primary metric value.
    pub primary_metric: f64,
    /// Measured secondary metrics keyed by name.
    pub secondary_metrics: BTreeMap<String, f64>,
    /// Optional statistical confidence multiple (e.g. `>= 2.0` strong, `>= 1.0` moderate).
    pub confidence: Option<f64>,
    /// Whether the result is flagged as noisy/anomalous (excluded from baseline).
    pub flagged: bool,
    /// Short sanitized change description.
    pub description: String,
    /// Run duration in milliseconds.
    pub duration_ms: u64,
}

/// Currently executing experiment metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningExperimentInfo {
    /// Run number in flight.
    pub run_number: u64,
    /// Start timestamp in Unix milliseconds.
    pub started_at_ms: u64,
    /// Benchmark/experiment command line.
    pub command: String,
}

/// Experiment session state rendered by [`AutoresearchDashboardApp`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExperimentState {
    /// Optional optimization goal description.
    pub goal: Option<String>,
    /// Primary metric display name.
    pub primary_metric_name: String,
    /// Primary metric display unit.
    pub primary_metric_unit: String,
    /// Primary metric optimization direction.
    pub best_direction: MetricDirection,
    /// Active segment number.
    pub current_segment: u32,
    /// Optional experiment budget cap for the active segment.
    pub max_experiments: Option<usize>,
    /// Tracked secondary metrics.
    pub secondary_metrics: Vec<MetricDef>,
    /// Recorded experiment results.
    pub results: Vec<ExperimentResult>,
}

/// Derived summary metrics for the active autoresearch segment.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentSummary {
    /// Runs in the current segment.
    pub total_runs: usize,
    /// Kept runs count.
    pub keep_count: usize,
    /// Discarded runs count.
    pub discard_count: usize,
    /// Crashed runs count.
    pub crash_count: usize,
    /// Checks-failed runs count.
    pub checks_failed_count: usize,
    /// Baseline primary metric (first unflagged kept run in segment).
    pub baseline_metric: Option<f64>,
    /// Run number of the baseline.
    pub baseline_run: Option<u64>,
    /// Best kept primary metric in segment.
    pub best_metric: Option<f64>,
    /// Run number of the best kept result.
    pub best_run: Option<u64>,
    /// Percentage delta from baseline to best metric.
    pub best_delta_pct: Option<f64>,
}

/// Fullscreen autoresearch experiment monitor (`AutoresearchDashboardApp`).
pub struct AutoresearchDashboardApp {
    clock: Arc<dyn Clock>,
    guard: AuxiliarySurfaceGuard,
    autoresearch_mode: bool,
    expanded: bool,
    kept_only: bool,
    state: ExperimentState,
    running: Option<RunningExperimentInfo>,
    scroll: ScrollState,
}

impl AutoresearchDashboardApp {
    /// Create a new [`AutoresearchDashboardApp`] with the system clock.
    pub fn new(state: ExperimentState) -> Self {
        Self::with_clock(state, Arc::new(SystemClock))
    }

    /// Create a new [`AutoresearchDashboardApp`] with an injectable [`Clock`] (`CS-20`, `CS-52`).
    pub fn with_clock(state: ExperimentState, clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            guard: AuxiliarySurfaceGuard::new(),
            autoresearch_mode: true,
            expanded: true,
            kept_only: false,
            state: sanitize_experiment_state(state),
            running: None,
            scroll: ScrollState::new(true),
        }
    }

    /// Return the `R16` surface guard confirming this dashboard cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Current sanitized experiment state.
    pub const fn state(&self) -> &ExperimentState {
        &self.state
    }

    /// Whether autoresearch mode is active.
    pub const fn autoresearch_mode(&self) -> bool {
        self.autoresearch_mode
    }

    /// Set autoresearch mode active/inactive.
    pub fn set_autoresearch_mode(&mut self, active: bool) {
        self.autoresearch_mode = active;
    }

    /// Update the in-flight running experiment banner.
    pub fn set_running_experiment(&mut self, running: Option<RunningExperimentInfo>) {
        self.running = running.map(|mut info| {
            info.command = sanitize_single_line(&info.command);
            info
        });
    }

    /// Append a completed experiment result (bounded by [`MAX_AUTORESEARCH_RESULTS`]).
    pub fn push_result(&mut self, mut result: ExperimentResult) {
        result.description = sanitize_single_line(&result.description);
        if self.state.results.len() >= MAX_AUTORESEARCH_RESULTS {
            self.state.results.remove(0);
        }
        self.state.results.push(result);
    }

    /// Return `true` when the dashboard has meaningful state to display.
    pub fn should_show(&self) -> bool {
        self.autoresearch_mode || !self.state.results.is_empty() || self.running.is_some()
    }

    /// Derive the mode status badge (`mode on`, `baseline pending`, `segment complete`, `mode off`).
    pub fn mode_status(&self) -> &'static str {
        if self.autoresearch_mode {
            if self.state.results.is_empty() {
                return "baseline pending";
            }
            return "mode on";
        }
        let seg_count = self
            .state
            .results
            .iter()
            .filter(|res| res.segment == self.state.current_segment)
            .count();
        if self
            .state
            .max_experiments
            .is_some_and(|cap| seg_count >= cap)
        {
            return "segment complete";
        }
        "mode off"
    }

    /// Compute current-segment tallies, baseline, best kept run, and percentage delta.
    pub fn segment_summary(&self) -> SegmentSummary {
        let mut total_runs = 0usize;
        let mut keep_count = 0usize;
        let mut discard_count = 0usize;
        let mut crash_count = 0usize;
        let mut checks_failed_count = 0usize;
        let mut baseline_metric: Option<f64> = None;
        let mut baseline_run: Option<u64> = None;
        let mut best_metric: Option<f64> = None;
        let mut best_run: Option<u64> = None;

        for result in &self.state.results {
            if result.segment != self.state.current_segment {
                continue;
            }
            total_runs = total_runs.saturating_add(1);
            match result.status {
                ExperimentStatus::Keep => keep_count = keep_count.saturating_add(1),
                ExperimentStatus::Discard => discard_count = discard_count.saturating_add(1),
                ExperimentStatus::Crash => crash_count = crash_count.saturating_add(1),
                ExperimentStatus::ChecksFailed => {
                    checks_failed_count = checks_failed_count.saturating_add(1);
                }
            }
            if result.status == ExperimentStatus::Keep
                && !result.flagged
                && result.primary_metric.is_finite()
                && baseline_metric.is_none()
            {
                baseline_metric = Some(result.primary_metric);
                baseline_run = Some(result.run_number);
            }
            if result.status == ExperimentStatus::Keep
                && result.primary_metric.is_finite()
                && best_metric.is_none_or(|cur| {
                    self.state
                        .best_direction
                        .is_better(result.primary_metric, cur)
                })
            {
                best_metric = Some(result.primary_metric);
                best_run = Some(result.run_number);
            }
        }

        let best_delta_pct = match (baseline_metric, best_metric) {
            (Some(base), Some(best)) if base.is_finite() && base != 0.0 && best.is_finite() => {
                Some(((best - base) / base) * 100.0)
            }
            _ => None,
        };

        SegmentSummary {
            total_runs,
            keep_count,
            discard_count,
            crash_count,
            checks_failed_count,
            baseline_metric,
            baseline_run,
            best_metric,
            best_run,
            best_delta_pct,
        }
    }

    /// Dispatch a keyboard event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(&mut self, key: AppKeyEvent) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            return AppOutcome::Exit;
        }
        let total = self.state.results.len();
        match key.code {
            AppKeyCode::Esc | AppKeyCode::Char('q') => AppOutcome::Exit,
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.scroll.scroll_by(-1, total);
                AppOutcome::Continue
            }
            AppKeyCode::Down | AppKeyCode::Char('j') => {
                self.scroll.scroll_by(1, total);
                AppOutcome::Continue
            }
            AppKeyCode::Home | AppKeyCode::Char('g') => {
                self.scroll.jump_top();
                AppOutcome::Continue
            }
            AppKeyCode::End | AppKeyCode::Char('G') => {
                self.scroll.jump_bottom(total, true);
                AppOutcome::Continue
            }
            AppKeyCode::Char('e') => {
                self.expanded = !self.expanded;
                AppOutcome::Continue
            }
            AppKeyCode::Char('f') => {
                self.kept_only = !self.kept_only;
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    /// Render the autoresearch scoreboard dashboard onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let max_w = usize::from(area.width).saturating_sub(2).max(1);
        let summary = self.segment_summary();
        let unit = self.state.primary_metric_unit.as_str();
        let metric_name = if self.state.primary_metric_name.is_empty() {
            "metric"
        } else {
            self.state.primary_metric_name.as_str()
        };

        let base_str = summary
            .baseline_metric
            .map_or_else(|| "-".to_owned(), |val| format_metric(val, unit));
        let best_str = summary
            .best_metric
            .map_or_else(|| "-".to_owned(), |val| format_metric(val, unit));
        let delta_str = summary
            .best_delta_pct
            .map_or_else(String::new, |pct| format!(" ({pct:+.1}%)"));

        let mut header = vec![
            Line::from(Span::styled(
                truncate_to_width(
                    &format!(
                        "{} | seg {} | {} runs (keep {} / disc {} / crash {} / fail {})",
                        self.mode_status(),
                        self.state.current_segment,
                        summary.total_runs,
                        summary.keep_count,
                        summary.discard_count,
                        summary.crash_count,
                        summary.checks_failed_count,
                    ),
                    max_w,
                ),
                Style::default().fg(Color::Cyan),
            )),
            Line::from(Span::styled(
                truncate_to_width(
                    &format!("{metric_name}: baseline {base_str} -> best {best_str}{delta_str}"),
                    max_w,
                ),
                Style::default().fg(Color::Green),
            )),
        ];

        if let Some(running) = &self.running {
            let elapsed_secs = self
                .clock
                .now_unix_ms()
                .saturating_sub(running.started_at_ms)
                / 1_000;
            header.push(Line::from(Span::styled(
                truncate_to_width(
                    &format!(
                        "RUNNING #{} ({elapsed_secs}s): {}",
                        running.run_number, running.command
                    ),
                    max_w,
                ),
                Style::default().fg(Color::Yellow),
            )));
        }

        let mut body = Vec::new();
        if let Some(goal) = &self.state.goal {
            body.push(Line::from(Span::styled(
                truncate_to_width(&format!("Goal: {goal}"), max_w),
                Style::default().fg(Color::Magenta),
            )));
        }

        for result in &self.state.results {
            if result.segment != self.state.current_segment {
                continue;
            }
            if self.kept_only && result.status != ExperimentStatus::Keep {
                continue;
            }
            let conf_str = result
                .confidence
                .map_or_else(|| "-".to_owned(), |val| format!("{val:.1}x"));
            let row_text = format!(
                "#{:<4} {:<4} {:<12} conf:{:<6} {:>4}s  {}",
                result.run_number,
                result.status.badge(),
                format_metric(result.primary_metric, unit),
                conf_str,
                result.duration_ms / 1_000,
                result.description,
            );
            let style = match result.status {
                ExperimentStatus::Keep => Style::default().fg(Color::Green),
                ExperimentStatus::Discard => Style::default().fg(Color::DarkGray),
                ExperimentStatus::Crash | ExperimentStatus::ChecksFailed => {
                    Style::default().fg(Color::Red)
                }
            };
            body.push(Line::from(Span::styled(
                truncate_to_width(&row_text, max_w),
                style,
            )));
            if self.expanded && !result.secondary_metrics.is_empty() {
                let sec: Vec<String> = result
                    .secondary_metrics
                    .iter()
                    .map(|(name, val)| format!("{name}={val:.2}"))
                    .collect();
                body.push(Line::from(Span::styled(
                    truncate_to_width(&format!("       {}", sec.join(" | ")), max_w),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )));
            }
        }

        if body.is_empty() {
            body.push(Line::from(Span::styled(
                "No experiment results recorded in this segment.",
                Style::default().fg(Color::DarkGray),
            )));
        }

        let filter_label = if self.kept_only { "kept-only" } else { "all" };
        let footer = vec![Line::from(truncate_to_width(
            &format!("Esc/q close | j/k scroll | e details | f filter ({filter_label})"),
            max_w,
        ))];

        render_viewer_chrome(
            frame,
            area,
            "Autoresearch Dashboard",
            &header,
            &body,
            &mut self.scroll,
            &footer,
        );
    }
}

fn sanitize_experiment_state(mut state: ExperimentState) -> ExperimentState {
    state.goal = state.goal.as_deref().map(sanitize_single_line);
    state.primary_metric_name = sanitize_single_line(&state.primary_metric_name);
    state.primary_metric_unit = sanitize_single_line(&state.primary_metric_unit);
    for metric in &mut state.secondary_metrics {
        metric.name = sanitize_single_line(&metric.name);
        metric.unit = sanitize_single_line(&metric.unit);
    }
    if state.results.len() > MAX_AUTORESEARCH_RESULTS {
        let excess = state.results.len().saturating_sub(MAX_AUTORESEARCH_RESULTS);
        state.results.drain(0..excess);
    }
    for result in &mut state.results {
        result.description = sanitize_single_line(&result.description);
        let clean_secondary = std::mem::take(&mut result.secondary_metrics)
            .into_iter()
            .map(|(name, val)| (sanitize_single_line(&name), val))
            .collect();
        result.secondary_metrics = clean_secondary;
    }
    state
}

fn format_metric(value: f64, unit: &str) -> String {
    if !value.is_finite() {
        return "NaN".to_owned();
    }
    if unit.is_empty() {
        format!("{value:.2}")
    } else {
        format!("{value:.2}{unit}")
    }
}
