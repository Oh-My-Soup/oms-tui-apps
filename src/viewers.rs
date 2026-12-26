//! Fullscreen diagnostic viewers built on bounded ring buffers (`viewers`).
//!
//! Includes:
//! - [`LogViewerApp`] — filtered, expandable session log viewer.
//! - [`RawSseViewerApp`] — raw provider SSE viewer with mandatory header and API-key redaction (`CS-55`).
//! - [`ShellVisualizerApp`] — interactive shell AST/timeline presentation inspector.
//! - [`AutoresearchDashboardApp`] — experiment run scoreboard and baseline/best tracker.
//! - [`ProtocolProbeApp`] — terminal protocol capability probe (SGR, OSC 8, OSC 66, images, notify).

mod autoresearch;
mod log_viewer;
mod protocol_probe;
mod raw_sse;
mod shell_visualizer;

pub use self::{
    autoresearch::{
        AutoresearchDashboardApp, ExperimentResult, ExperimentState, ExperimentStatus,
        MAX_AUTORESEARCH_RESULTS, MetricDef, MetricDirection, RunningExperimentInfo,
        SegmentSummary,
    },
    log_viewer::{
        BoundedLogRing, DEFAULT_MAX_LOG_ENTRIES, HARD_MAX_LOG_ENTRIES, LOG_PAGE_CHUNK, LogEntry,
        LogHistorySource, LogViewerApp, MAX_LOG_FILTER_BYTES, MAX_LOG_LINE_BYTES,
        SESSION_BOUNDARY_WARNING,
    },
    protocol_probe::{
        InlineImageSupport, NotifySupport, ProbeCapabilities, ProtocolProbeApp, SampleImageMeta,
        TRUECOLOR_SWEEP_CELLS,
    },
    raw_sse::{
        DEFAULT_MAX_SSE_BYTES, DEFAULT_MAX_SSE_RECORDS, MAX_SSE_EVENT_BYTES, MAX_SSE_HEADER_COUNT,
        MAX_SSE_HEADER_NAME_BYTES, MAX_SSE_HEADER_VALUE_BYTES, MAX_SSE_METADATA_FIELD_BYTES,
        RawSseHeader, RawSseRecord, RawSseRingBuffer, RawSseSnapshot, RawSseViewerApp,
    },
    shell_visualizer::{
        MAX_SHELL_VIZ_ROWS, PlaybackSpeed, ShellSegmentKind, ShellVisualizerApp, ShellVizLayer,
        ShellVizPreferences, ShellVizPresentation, ShellVizRow, ShellVizSegment, ShellVizView,
    },
};
