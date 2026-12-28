//! Fullscreen split-pane Git review and hunk-staging TUI application (`git_tui`).
//!
//! All repository I/O and AI staging operations are injected through [`GitTuiDataSource`]
//! and [`AiStageHook`] so this crate maintains zero dependencies on `oms-engine` or sibling
//! tool repositories (`CS-29`).

mod app;
mod diff_meta;
mod diff_pane;
mod diff_patch;
mod diff_selection;
mod render;
mod traits;
mod types;

pub use self::{
    app::GitTuiApp,
    diff_pane::{DiffPaneModel, MAX_DIFF_BYTES, MAX_DIFF_LINES},
    traits::{AiStageHook, DisabledAiStageHook, GitTuiDataSource},
    types::{
        AiStageOutcome, AiStageRequest, ChangedFile, CommitRequest, DiffHunk, DiffRow, DiffRowKind,
        DiffViewMode, FileDiffContent, GitChangeArea, GitFileKind, GitFileMode, GitFileModes,
        GitFocusPane, GitRepoSnapshot, GitSidebarEditField, HeadCommitSummary, HunkStageAction,
        MAX_CHANGED_FILES, MAX_COMMIT_BODY_BYTES, MAX_COMMIT_SUMMARY_BYTES, WhitespaceMode,
    },
};
