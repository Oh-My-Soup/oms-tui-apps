//! Integration tests for diagnostic viewers (`LogViewerApp`, `RawSseViewerApp`,
//! `ShellVisualizerApp`, `AutoresearchDashboardApp`, and `ProtocolProbeApp`).

#![cfg(feature = "viewers")]

use std::{collections::BTreeMap, sync::Arc};

use oms_sdk::FixedClock;
use oms_tui_apps::{
    AppKeyCode, AppKeyEvent, AppOutcome, AutoresearchDashboardApp, ExperimentResult,
    ExperimentState, ExperimentStatus, InlineImageSupport, LogHistorySource, LogViewerApp,
    MetricDef, MetricDirection, NotifySupport, PlaybackSpeed, ProbeCapabilities, ProtocolProbeApp,
    REDACTED_PLACEHOLDER, RawSseRingBuffer, RawSseViewerApp, RunningExperimentInfo,
    SESSION_BOUNDARY_WARNING, SampleImageMeta, ShellSegmentKind, ShellVisualizerApp, ShellVizLayer,
    ShellVizPresentation, ShellVizRow, ShellVizSegment, ShellVizView, TuiAppError,
    render_to_test_string,
};

struct StubLogHistory {
    chunks: Vec<Vec<String>>,
}

impl LogHistorySource for StubLogHistory {
    fn has_older_logs(&self) -> bool {
        !self.chunks.is_empty()
    }

    fn load_older_logs(&mut self, _max_lines: usize) -> Result<Vec<String>, TuiAppError> {
        Ok(self.chunks.pop().unwrap_or_default())
    }
}

#[test]
fn log_viewer_enforces_ring_capacity_filters_pid_and_sanitizes_escapes() {
    let clock = Arc::new(FixedClock::new(1_700_000_050_000));
    let mut app = LogViewerApp::with_capacity_and_clock(4, 1_700_000_020_000, 777, clock);

    // Push 6 lines into capacity-4 ring: oldest 2 must be evicted.
    for idx in 0..6u64 {
        let ts = 1_700_000_000_000 + idx * 10_000;
        let pid = if idx % 2 == 0 { 777 } else { 888 };
        let line = format!(
            "{{\"timestamp_ms\":{ts},\"pid\":{pid},\"level\":\"info\",\"msg\":\"entry-{idx}\\u001b[31m\"}}"
        );
        app.push_line(&line);
    }
    assert_eq!(app.ring().len(), 4);
    assert_eq!(app.ring().dropped_entries(), 2);

    // Render and confirm session boundary warning appears when older+newer entries coexist.
    app.push_line(
        "{\"timestamp_ms\":1700000005000,\"pid\":777,\"level\":\"warn\",\"msg\":\"old\"}",
    );
    let mut history = StubLogHistory {
        chunks: vec![vec!["older-entry".to_owned()]],
    };
    assert_eq!(app.load_older_from(&mut history).unwrap(), 0); // Ring already at capacity 4.

    let full = render_to_test_string(100, 20, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(!full.contains('\x1b'));
    assert!(full.contains("Recent Logs"));

    // Toggle PID filter with Ctrl+P and verify only pid 777 rows remain visible.
    assert_eq!(
        app.handle_key(AppKeyEvent::ctrl('p'), None),
        AppOutcome::Continue
    );
    assert!(app.process_only());
    assert!(app.visible_count() < app.ring().len());

    // Copy selected line via Ctrl+C returns sanitized payload.
    let copy_outcome = app.handle_key(AppKeyEvent::ctrl('c'), None);
    assert!(
        matches!(copy_outcome, AppOutcome::CopyToClipboard(ref text) if !text.contains('\x1b'))
    );
}

#[test]
fn log_viewer_shows_session_boundary_warning_between_old_and_new_entries() {
    let clock = Arc::new(FixedClock::new(1_700_000_050_000));
    let mut app = LogViewerApp::with_capacity_and_clock(10, 1_700_000_020_000, 100, clock);
    app.push_line("{\"timestamp_ms\":1700000010000,\"pid\":100,\"msg\":\"before-start\"}");
    app.push_line("{\"timestamp_ms\":1700000030000,\"pid\":100,\"msg\":\"after-start\"}");

    let rendered = render_to_test_string(100, 16, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(rendered.contains(SESSION_BOUNDARY_WARNING));
}

#[test]
fn raw_sse_viewer_redacts_headers_and_keys_and_enforces_ring_bounds() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let ring = RawSseRingBuffer::new(3, 4_096, 512);
    let mut app = RawSseViewerApp::with_buffer_and_clock(ring, clock);
    assert!(app.register_secret("custom-session-secret-xyz987"));

    let fake_bearer = "Bearer sk-test-fake-0123456789abcdef";
    let fake_api_key = "sk-ant-fake-9876543210fedcba";
    let fake_cookie = "session_id=topsecretcookievalue";
    app.push_response(
        "anthropic",
        "claude-sonnet",
        200,
        Some("req-123"),
        &[
            ("Authorization".to_owned(), fake_bearer.to_owned()),
            ("x-api-key".to_owned(), fake_api_key.to_owned()),
            ("Set-Cookie".to_owned(), fake_cookie.to_owned()),
            ("content-type".to_owned(), "text/event-stream".to_owned()),
        ],
    );

    // Push an SSE event containing embedded escapes + keys + registered secret.
    app.push_event(
        "anthropic",
        "claude-sonnet",
        Some("content_block_delta"),
        &[
            "event: content_block_delta".to_owned(),
            "data: {\"api_key\":\"sk-test-embed-0123456789\",\"secret\":\"custom-session-secret-xyz987\",\"text\":\"hi\\u001b[2J\"}".to_owned(),
        ],
    );

    let wire = app.to_redacted_wire_text();
    assert!(!wire.contains("sk-test-fake-0123456789abcdef"));
    assert!(!wire.contains(fake_api_key));
    assert!(!wire.contains("topsecretcookievalue"));
    assert!(!wire.contains("sk-test-embed-0123456789"));
    assert!(!wire.contains("custom-session-secret-xyz987"));
    assert!(wire.contains("content-type: text/event-stream"));
    assert!(wire.contains(REDACTED_PLACEHOLDER));

    // Render headless Ratatui frame and confirm zero secrets or raw ESC appear.
    let rendered = render_to_test_string(120, 24, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(rendered.contains("Raw Provider Stream"));
    assert!(rendered.contains(REDACTED_PLACEHOLDER));
    assert!(!rendered.contains("sk-test-fake"));
    assert!(!rendered.contains("custom-session-secret-xyz987"));
    assert!(!rendered.contains('\x1b'));

    // Push more events to trigger bounded ring eviction (max_records = 3).
    for idx in 0..4 {
        app.push_event(
            "anthropic",
            "claude-sonnet",
            Some("ping"),
            &[format!("data: {{\"ping\":{idx}}}")],
        );
    }
    let snap = app.snapshot();
    assert!(snap.records.len() <= 3);
    assert!(snap.dropped_records >= 3);

    // Ctrl+C returns redacted clipboard text.
    let outcome = app.handle_key(AppKeyEvent::ctrl('c'));
    assert!(
        matches!(outcome, AppOutcome::CopyToClipboard(ref text) if !text.contains(fake_api_key))
    );
}

#[test]
fn shell_visualizer_toggles_views_layers_replay_and_renders_cleanly() {
    let presentation = ShellVizPresentation {
        command_title: "cargo test --workspace\x1b[31m".to_owned(),
        rows: vec![
            ShellVizRow {
                node_id: Some("cmd-1".to_owned()),
                label: "01".to_owned(),
                segments: vec![
                    ShellVizSegment {
                        text: "cargo ".to_owned(),
                        node_id: Some("cmd-1".to_owned()),
                        kind: ShellSegmentKind::Command,
                    },
                    ShellVizSegment {
                        text: "test".to_owned(),
                        node_id: None,
                        kind: ShellSegmentKind::Argument,
                    },
                ],
                detail: Some("Executes workspace test binary".to_owned()),
            },
            ShellVizRow {
                node_id: Some("cmd-2".to_owned()),
                label: "02".to_owned(),
                segments: vec![ShellVizSegment {
                    text: "writes target/".to_owned(),
                    node_id: Some("cmd-2".to_owned()),
                    kind: ShellSegmentKind::Effect,
                }],
                detail: Some("Filesystem write effect".to_owned()),
            },
        ],
        timeline_length: 4,
        live_cursor: 4,
    };

    let mut app = ShellVisualizerApp::new(presentation);
    assert_eq!(app.preferences().view, ShellVizView::Raw);
    assert_eq!(app.preferences().speed, PlaybackSpeed::Normal);

    assert_eq!(app.handle_key(AppKeyEvent::char('v')), AppOutcome::Continue);
    assert_eq!(app.preferences().view, ShellVizView::Pseudo);

    assert_eq!(app.handle_key(AppKeyEvent::char('+')), AppOutcome::Continue);
    assert_eq!(app.preferences().speed, PlaybackSpeed::Double);

    assert_eq!(app.handle_key(AppKeyEvent::char('e')), AppOutcome::Continue);
    assert!(
        !app.preferences()
            .enabled_layers
            .contains(&ShellVizLayer::Effects)
    );

    assert_eq!(app.handle_key(AppKeyEvent::char('j')), AppOutcome::Continue);
    assert_eq!(app.preferences().selected_node.as_deref(), Some("cmd-2"));

    let rendered = render_to_test_string(100, 20, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(rendered.contains("Shell Visualizer"));
    assert!(rendered.contains("Node: cmd-2"));
    assert!(!rendered.contains('\x1b'));
}

#[test]
fn autoresearch_dashboard_computes_segment_summary_and_renders() {
    let clock = Arc::new(FixedClock::new(1_700_000_045_000));
    let mut secondary = BTreeMap::new();
    secondary.insert("mem_mb".to_owned(), 128.5);
    let state = ExperimentState {
        goal: Some("Minimize p95 latency\x1b[2J".to_owned()),
        primary_metric_name: "p95_ms".to_owned(),
        primary_metric_unit: "ms".to_owned(),
        best_direction: MetricDirection::LowerIsBetter,
        current_segment: 1,
        max_experiments: Some(10),
        secondary_metrics: vec![MetricDef {
            name: "mem_mb".to_owned(),
            unit: "MB".to_owned(),
            direction: MetricDirection::LowerIsBetter,
        }],
        results: vec![
            ExperimentResult {
                run_number: 1,
                segment: 1,
                status: ExperimentStatus::Keep,
                primary_metric: 100.0,
                secondary_metrics: secondary.clone(),
                confidence: Some(2.5),
                flagged: false,
                description: "baseline".to_owned(),
                duration_ms: 12_000,
            },
            ExperimentResult {
                run_number: 2,
                segment: 1,
                status: ExperimentStatus::Keep,
                primary_metric: 80.0,
                secondary_metrics: secondary,
                confidence: Some(3.1),
                flagged: false,
                description: "batch index lookup".to_owned(),
                duration_ms: 11_000,
            },
            ExperimentResult {
                run_number: 3,
                segment: 1,
                status: ExperimentStatus::Discard,
                primary_metric: 110.0,
                secondary_metrics: BTreeMap::new(),
                confidence: Some(0.4),
                flagged: false,
                description: "regression".to_owned(),
                duration_ms: 9_000,
            },
        ],
    };

    let mut app = AutoresearchDashboardApp::with_clock(state, clock);
    app.set_running_experiment(Some(RunningExperimentInfo {
        run_number: 4,
        started_at_ms: 1_700_000_030_000,
        command: "cargo bench --bench parse".to_owned(),
    }));

    let summary = app.segment_summary();
    assert_eq!(summary.total_runs, 3);
    assert_eq!(summary.keep_count, 2);
    assert_eq!(summary.discard_count, 1);
    assert_eq!(summary.baseline_metric, Some(100.0));
    assert_eq!(summary.best_metric, Some(80.0));
    assert_eq!(summary.best_run, Some(2));
    assert!((summary.best_delta_pct.unwrap() - (-20.0)).abs() < 0.01);

    let rendered = render_to_test_string(110, 22, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(rendered.contains("Autoresearch Dashboard"));
    assert!(rendered.contains("80.00ms"));
    assert!(rendered.contains("RUNNING #4 (15s)"));
    assert!(!rendered.contains('\x1b'));
}

#[test]
fn protocol_probe_renders_all_capabilities_and_toggles_notification_preview() {
    let caps = ProbeCapabilities {
        hyperlinks: true,
        text_sizing: false,
        true_color: true,
        images: Some(InlineImageSupport::Kitty),
        notify: NotifySupport::Osc99,
    };
    let mut app = ProtocolProbeApp::new(caps, &SampleImageMeta::default(), false);
    assert!(!app.notification_suppressed());

    let rendered = render_to_test_string(100, 26, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();
    assert!(rendered.contains("Protocol Probe"));
    assert!(rendered.contains("Kitty graphics"));
    assert!(rendered.contains("OSC 99 (kitty)"));
    assert!(rendered.contains("24-bit on"));

    assert_eq!(app.handle_key(AppKeyEvent::char('n')), AppOutcome::Continue);
    assert!(app.notification_suppressed());
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Esc)),
        AppOutcome::Exit
    );
}

#[test]
fn raw_sse_ring_enforces_strict_max_bytes_and_redacts_metadata_and_hyphenated_keys() {
    let mut ring = RawSseRingBuffer::new(8, 300, 10_000);
    let huge_headers: Vec<(String, String)> = (0..10)
        .map(|idx| (format!("x-custom-{idx}"), "v".repeat(200)))
        .collect();
    ring.push_response(
        1_700_000_000_000,
        "provider-sk-test-0123456789abcdef",
        "model token=supersecretvalue123",
        200,
        Some("req api-key=secretkey987654"),
        &huge_headers,
    );
    let after_resp = ring.snapshot();
    assert!(
        after_resp.retained_bytes <= 300,
        "retained_bytes {} exceeded max_bytes 300",
        after_resp.retained_bytes
    );
    let resp_wire = ring.to_redacted_wire_text();
    assert!(!resp_wire.contains("sk-test-0123456789abcdef"));
    assert!(!resp_wire.contains("supersecretvalue123"));
    assert!(!resp_wire.contains("secretkey987654"));

    // Event metadata (provider/model/event_name) and `token` / `api-key` JSON fields are redacted,
    // and oversized single events never breach `max_bytes`.
    ring.push_event(
        1_700_000_000_100,
        "openai sk-test-provider987654",
        "gpt-5 api-key=modelSecret9876",
        Some("evt token=leakedEventSecret123"),
        &[
            "data: {\"token\":\"tokVal987654\",\"api-key\":\"keyVal123456\"}".to_owned(),
            format!("data: {}", "z".repeat(1_000)),
        ],
    );
    let after_evt = ring.snapshot();
    assert!(
        after_evt.retained_bytes <= 300,
        "retained_bytes {} exceeded max_bytes 300",
        after_evt.retained_bytes
    );
    let last_event = after_evt
        .records
        .iter()
        .rev()
        .find_map(|rec| match rec {
            oms_tui_apps::RawSseRecord::Event {
                provider,
                model,
                event_name,
                ..
            } => Some((provider, model, event_name)),
            oms_tui_apps::RawSseRecord::Response { .. } => None,
        })
        .expect("expected stored SSE event");
    assert!(!last_event.0.contains("sk-test-provider987654"));
    assert!(!last_event.1.contains("modelSecret9876"));
    assert!(
        !last_event
            .2
            .as_deref()
            .unwrap_or("")
            .contains("leakedEventSecret123")
    );
    let wire = ring.to_redacted_wire_text();
    assert!(!wire.contains("tokVal987654"));
    assert!(!wire.contains("keyVal123456"));
    assert!(wire.contains(REDACTED_PLACEHOLDER));
}

#[test]
fn autoresearch_summary_accepts_zero_and_negative_best_metrics_and_skips_nan_baseline() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let state = ExperimentState {
        goal: Some("Reach zero error rate".to_owned()),
        primary_metric_name: "error_pct".to_owned(),
        primary_metric_unit: "%".to_owned(),
        best_direction: MetricDirection::LowerIsBetter,
        current_segment: 1,
        max_experiments: None,
        secondary_metrics: Vec::new(),
        results: vec![
            ExperimentResult {
                run_number: 1,
                segment: 1,
                status: ExperimentStatus::Keep,
                primary_metric: f64::NAN,
                secondary_metrics: BTreeMap::new(),
                confidence: None,
                flagged: false,
                description: "corrupt nan sample".to_owned(),
                duration_ms: 1_000,
            },
            ExperimentResult {
                run_number: 2,
                segment: 1,
                status: ExperimentStatus::Keep,
                primary_metric: 5.0,
                secondary_metrics: BTreeMap::new(),
                confidence: Some(2.0),
                flagged: false,
                description: "valid baseline".to_owned(),
                duration_ms: 1_000,
            },
            ExperimentResult {
                run_number: 3,
                segment: 1,
                status: ExperimentStatus::Keep,
                primary_metric: 0.0,
                secondary_metrics: BTreeMap::new(),
                confidence: Some(3.0),
                flagged: false,
                description: "zero errors achieved".to_owned(),
                duration_ms: 1_000,
            },
            ExperimentResult {
                run_number: 4,
                segment: 1,
                status: ExperimentStatus::Keep,
                primary_metric: -1.5,
                secondary_metrics: BTreeMap::new(),
                confidence: Some(2.5),
                flagged: false,
                description: "negative signed score".to_owned(),
                duration_ms: 1_000,
            },
        ],
    };

    let app = AutoresearchDashboardApp::with_clock(state, clock);
    let summary = app.segment_summary();
    assert_eq!(summary.baseline_run, Some(2));
    assert_eq!(summary.baseline_metric, Some(5.0));
    assert_eq!(summary.best_run, Some(4));
    assert_eq!(summary.best_metric, Some(-1.5));
}

#[test]
fn raw_sse_viewer_truncates_oversized_events_and_viewers_render_tiny_terminals_without_panicking() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let ring = RawSseRingBuffer::new(8, 2_048, 128);
    let mut sse =
        RawSseViewerApp::with_buffer_and_clock(ring, Arc::clone(&clock) as Arc<dyn oms_sdk::Clock>);
    let huge_line = format!("data: {{\"chunk\":\"{}\"}}", "x".repeat(400));
    sse.push_event("openai", "gpt-5", Some("delta"), &[huge_line]);
    let snap = sse.snapshot();
    assert_eq!(snap.records.len(), 1);
    assert!(matches!(
        &snap.records[0],
        oms_tui_apps::RawSseRecord::Event {
            truncated: true,
            ..
        }
    ));

    let mut logs = LogViewerApp::with_capacity_and_clock(
        8,
        1_700_000_000_000,
        1,
        Arc::clone(&clock) as Arc<dyn oms_sdk::Clock>,
    );
    logs.push_line("plain log line");
    let mut shell = ShellVisualizerApp::new(ShellVizPresentation::default());
    let mut research = AutoresearchDashboardApp::with_clock(ExperimentState::default(), clock);
    let mut probe = ProtocolProbeApp::new(
        ProbeCapabilities::default(),
        &SampleImageMeta::default(),
        true,
    );

    for (width, height) in [(0, 0), (3, 2), (10, 4)] {
        let _ = render_to_test_string(width, height, |frame| {
            let area = frame.area();
            sse.render(frame, area);
        })
        .unwrap();
        let _ = render_to_test_string(width, height, |frame| {
            let area = frame.area();
            logs.render(frame, area);
        })
        .unwrap();
        let _ = render_to_test_string(width, height, |frame| {
            let area = frame.area();
            shell.render(frame, area);
        })
        .unwrap();
        let _ = render_to_test_string(width, height, |frame| {
            let area = frame.area();
            research.render(frame, area);
        })
        .unwrap();
        let _ = render_to_test_string(width, height, |frame| {
            let area = frame.area();
            probe.render(frame, area);
        })
        .unwrap();
    }
}
