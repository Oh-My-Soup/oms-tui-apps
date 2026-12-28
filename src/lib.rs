#![forbid(unsafe_code)]
//! Fullscreen auxiliary Ratatui applications for OMS (RFC-0001 §4.4 Slot 6, `R16`).
//!
//! This standalone, opt-in crate provides trait-injected fullscreen TUI applications
//! with zero dependencies on `oms-engine` or sibling tool repositories (`CS-29`):
//! - [`git_tui`]: Split-pane repository review, diff viewer, hunk/line staging, commit composer,
//!   and AI selective staging (`GitTuiApp`, `GitTuiDataSource`, `DiffPaneModel`,
//!   `HunkStageAction`, `AiStageHook`).
//! - [`ps_top`]: Live process monitor with scoped unit tables, detail inspection, bounded
//!   sanitized logs, and explicit kill confirmation (`PsTopApp`, `ProcessSnapshotSource`).
//! - [`viewers`]: Bounded diagnostic viewers (`LogViewerApp`, `RawSseViewerApp` with
//!   mandatory header/key redaction, `ShellVisualizerApp`, `AutoresearchDashboardApp`,
//!   and `ProtocolProbeApp`).
//! - [`wrapped`]: Interactive `/wrapped` deck (`WrappedDeckApp`, `WrappedMetrics`) and
//!   XSS-safe XML-escaped SVG card renderer (`render_wrapped_card_svg`) with atomic export
//!   via `oms-platform-user`.
//!
//! # Security Invariants
//! - `#![forbid(unsafe_code)]` across the entire crate (`CS-15`).
//! - `R16`: Auxiliary apps emit only non-authoritative [`AppOutcome`] values and never
//!   synthesize or resolve host `ApprovalDecision` grants.
//! - `CS-55`: All untrusted diff, process, log, SSE, shell, experiment, and wrapped strings
//!   are sanitized via [`oms_sdk::sanitize_terminal_text`]; sensitive headers and API keys
//!   are redacted in [`viewers::RawSseViewerApp`] prior to storage, rendering, or copy.
//! - `CS-37`: Bounded ring buffers and explicit byte/row limits govern every viewer.

pub mod error;
pub mod frame;
#[cfg(feature = "git-tui")]
pub mod git_tui;
pub mod input;
#[cfg(feature = "ps-top")]
pub mod ps_top;
pub mod redact;
pub mod sanitize;
#[cfg(feature = "viewers")]
pub mod viewers;
#[cfg(feature = "wrapped")]
pub mod wrapped;

#[cfg(feature = "git-tui")]
pub use crate::git_tui::{
    AiStageHook, AiStageOutcome, AiStageRequest, ChangedFile, CommitRequest, DiffHunk,
    DiffPaneModel, DiffRow, DiffRowKind, DiffViewMode, DisabledAiStageHook, FileDiffContent,
    GitChangeArea, GitFileKind, GitFileMode, GitFileModes, GitFocusPane, GitRepoSnapshot,
    GitSidebarEditField, GitTuiApp, GitTuiDataSource, HeadCommitSummary, HunkStageAction,
    MAX_CHANGED_FILES, MAX_DIFF_BYTES, MAX_DIFF_LINES, WhitespaceMode,
};
#[cfg(feature = "ps-top")]
pub use crate::ps_top::{
    DaemonSummary, MAX_PROCESS_LOG_LINES, MAX_PROCESS_UNITS, ProcessBoardSnapshot,
    ProcessControlVerb, ProcessScope, ProcessSnapshotSource, ProcessState, ProcessUnit,
    ProcessUnitDetail, PsTopApp, PsTopView,
};
#[cfg(feature = "viewers")]
pub use crate::viewers::{
    AutoresearchDashboardApp, BoundedLogRing, DEFAULT_MAX_LOG_ENTRIES, DEFAULT_MAX_SSE_BYTES,
    DEFAULT_MAX_SSE_RECORDS, ExperimentResult, ExperimentState, ExperimentStatus,
    InlineImageSupport, LogEntry, LogHistorySource, LogViewerApp, MAX_SSE_EVENT_BYTES,
    MAX_SSE_HEADER_COUNT, MAX_SSE_HEADER_NAME_BYTES, MAX_SSE_HEADER_VALUE_BYTES,
    MAX_SSE_METADATA_FIELD_BYTES, MetricDef, MetricDirection, NotifySupport, PlaybackSpeed,
    ProbeCapabilities, ProtocolProbeApp, RawSseHeader, RawSseRecord, RawSseRingBuffer,
    RawSseSnapshot, RawSseViewerApp, RunningExperimentInfo, SESSION_BOUNDARY_WARNING,
    SampleImageMeta, SegmentSummary, ShellSegmentKind, ShellVisualizerApp, ShellVizLayer,
    ShellVizPreferences, ShellVizPresentation, ShellVizRow, ShellVizSegment, ShellVizView,
};
#[cfg(feature = "wrapped")]
pub use crate::wrapped::{
    MAX_SVG_BYTES, WRAPPED_SVG_HEIGHT, WRAPPED_SVG_WIDTH, WrappedCard, WrappedCategory,
    WrappedDeckApp, WrappedMeterRow, WrappedMetrics, WrappedRankedItem, WrappedVisual,
    build_wrapped_cards, render_wrapped_card_svg, render_wrapped_metrics_summary_svg,
    write_wrapped_card_svg,
};
pub use crate::{
    error::TuiAppError,
    frame::{ScrollState, buffer_to_string, render_to_test_string, render_viewer_chrome},
    input::{
        AUXILIARY_APP_CAN_APPROVE, AppKeyCode, AppKeyEvent, AppKeyModifiers, AppOutcome,
        AuxiliarySurfaceGuard, NoticeTone, StatusBanner,
    },
    redact::{
        MAX_REGISTERED_SECRETS, MIN_REDACTED_KEY_BYTES, REDACTED_PLACEHOLDER, StreamRedactor,
        is_sensitive_header, redact_header_value, redact_sensitive_text,
    },
    sanitize::{
        MAX_WRAPPED_LINES, display_width, escape_xml_text, is_bidi_control, sanitize_multiline,
        sanitize_single_line, sanitize_terminal_text, truncate_to_width, wrap_to_width,
    },
};
