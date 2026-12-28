//! Data model types for the split-pane Git review TUI (`git_tui`).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Maximum changed files retained per snapshot section (`CS-37`).
pub const MAX_CHANGED_FILES: usize = 4_096;

/// Maximum bytes accepted in the commit summary input (`CS-37`).
pub const MAX_COMMIT_SUMMARY_BYTES: usize = 256;

/// Maximum bytes accepted in the commit description input (`CS-37`).
pub const MAX_COMMIT_BODY_BYTES: usize = 16_384;

/// Working-tree section to which a changed file belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitChangeArea {
    /// Modified or untracked in the working tree.
    Unstaged,
    /// Staged in the Git index.
    Staged,
    /// File touched by the `HEAD` commit (displayed when the working tree is clean).
    Commit,
}

/// Classification of a file change shown in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitFileKind {
    /// Existing tracked file modified.
    Modified,
    /// Newly added file.
    Added,
    /// Deleted tracked file.
    Deleted,
    /// Renamed file.
    Renamed,
    /// Untracked file not yet added to the index.
    Untracked,
    /// File with unresolved merge conflicts.
    Conflicted,
    /// Binary or media asset file.
    Binary,
}

impl GitFileKind {
    /// Single-character status badge shown beside the file path.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "?",
            Self::Conflicted => "U",
            Self::Binary => "B",
        }
    }
}

/// Authoritative Git tree/index file mode (`CS-83`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GitFileMode {
    /// Regular non-executable file (`100644`).
    #[serde(rename = "100644")]
    Regular,
    /// Regular executable file (`100755`).
    #[serde(rename = "100755")]
    Executable,
    /// Symbolic link whose blob content is the raw link target path (`120000`).
    #[serde(rename = "120000")]
    Symlink,
}

impl GitFileMode {
    /// Canonical 6-digit octal mode string used in Git unified diff headers.
    pub const fn as_octal_str(self) -> &'static str {
        match self {
            Self::Regular => "100644",
            Self::Executable => "100755",
            Self::Symlink => "120000",
        }
    }

    /// Parse a canonical Git file mode string (`100644`, `100755`, or `120000`).
    pub fn parse_octal(raw: &str) -> Option<Self> {
        match raw.trim() {
            "100644" => Some(Self::Regular),
            "100755" => Some(Self::Executable),
            "120000" => Some(Self::Symlink),
            _ => None,
        }
    }

    /// Return `true` for regular files (`100644` or `100755`).
    pub const fn is_regular(self) -> bool {
        matches!(self, Self::Regular | Self::Executable)
    }

    /// Return `true` for symbolic links (`120000`).
    pub const fn is_symlink(self) -> bool {
        matches!(self, Self::Symlink)
    }
}

impl fmt::Display for GitFileMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_octal_str())
    }
}

/// Authoritative old/new Git file modes supplied by a repository adapter.
///
/// Synthesized lifecycle patches (`Added`, `Untracked`, `Deleted`) require an authoritative mode
/// here whenever `unified_diff` does not already include canonical Git mode headers so
/// executables (`100755`) and symlinks (`120000`) are never silently staged as `100644`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GitFileModes {
    /// Authoritative mode on the old (`a/`) side (`None` if absent or unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_mode: Option<GitFileMode>,
    /// Authoritative mode on the new (`b/`) side (`None` if absent or unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_mode: Option<GitFileMode>,
}

impl GitFileModes {
    /// Unknown file modes (disables synthesized create/delete patching fail-closed).
    pub const fn unknown() -> Self {
        Self {
            old_mode: None,
            new_mode: None,
        }
    }

    /// Authoritative mode for a newly created or untracked file (`old_mode = None`).
    pub const fn new_file(mode: GitFileMode) -> Self {
        Self {
            old_mode: None,
            new_mode: Some(mode),
        }
    }

    /// Authoritative mode for a deleted file (`new_mode = None`).
    pub const fn deleted_file(mode: GitFileMode) -> Self {
        Self {
            old_mode: Some(mode),
            new_mode: None,
        }
    }

    /// Authoritative old and new modes for an existing file present on both sides.
    pub const fn existing(old_mode: GitFileMode, new_mode: GitFileMode) -> Self {
        Self {
            old_mode: Some(old_mode),
            new_mode: Some(new_mode),
        }
    }

    /// Return `true` when neither old nor new mode was supplied.
    pub const fn is_unknown(self) -> bool {
        self.old_mode.is_none() && self.new_mode.is_none()
    }
}

/// A single entry in the unstaged, staged, or `HEAD` commit file list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Repository-relative path of the file.
    pub path: String,
    /// Whether the file is unstaged, staged, or part of `HEAD`.
    pub area: GitChangeArea,
    /// Change classification.
    pub kind: GitFileKind,
    /// Added line count (`0` when unknown or binary).
    pub additions: usize,
    /// Deleted line count (`0` when unknown or binary).
    pub deletions: usize,
}

/// Summary of the `HEAD` commit shown when the working tree is clean or when amending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadCommitSummary {
    /// Short or full commit hash.
    pub sha: String,
    /// Commit subject line.
    pub subject: String,
    /// Optional commit body text.
    pub body: String,
    /// Author name.
    pub author: String,
    /// Files modified in `HEAD`.
    pub files: Vec<ChangedFile>,
}

/// Complete repository state snapshot rendered by [`crate::git_tui::GitTuiApp`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoSnapshot {
    /// Active branch name (`None` for detached `HEAD`).
    pub branch: Option<String>,
    /// Unstaged working-tree files.
    pub unstaged: Vec<ChangedFile>,
    /// Index-staged files.
    pub staged: Vec<ChangedFile>,
    /// Optional `HEAD` commit summary.
    pub head_commit: Option<HeadCommitSummary>,
}

impl GitRepoSnapshot {
    /// Return `true` when neither unstaged nor staged changes are present.
    pub fn is_clean(&self) -> bool {
        self.unstaged.is_empty() && self.staged.is_empty()
    }
}

/// File diff payload loaded from [`crate::git_tui::GitTuiDataSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDiffContent {
    /// Unified text diff alongside optional old/new file texts for full-file view.
    Text {
        /// Original file contents (empty for added/untracked files).
        old_text: String,
        /// Updated file contents (empty for deleted files).
        new_text: String,
        /// Optional precomputed unified diff (computed from old/new when empty).
        unified_diff: String,
        /// Optional authoritative old/new Git file modes (from index, `HEAD`, or working tree).
        ///
        /// Synthesized create/delete patches (`Added`, `Untracked`, `Deleted`) require an
        /// authoritative mode here when `unified_diff` does not already supply canonical Git
        /// mode headers; unknown or unsupported modes fail closed and disable patching.
        modes: GitFileModes,
    },
    /// Non-text binary or media change description.
    Binary {
        /// Human-readable binary delta description.
        summary: String,
    },
    /// No diff content available.
    Empty,
}

impl FileDiffContent {
    /// Construct a text diff payload without explicit caller file modes.
    pub fn text(
        old_text: impl Into<String>,
        new_text: impl Into<String>,
        unified_diff: impl Into<String>,
    ) -> Self {
        Self::Text {
            old_text: old_text.into(),
            new_text: new_text.into(),
            unified_diff: unified_diff.into(),
            modes: GitFileModes::unknown(),
        }
    }

    /// Construct a text diff payload carrying authoritative old/new Git file modes.
    pub fn text_with_modes(
        old_text: impl Into<String>,
        new_text: impl Into<String>,
        unified_diff: impl Into<String>,
        modes: GitFileModes,
    ) -> Self {
        Self::Text {
            old_text: old_text.into(),
            new_text: new_text.into(),
            unified_diff: unified_diff.into(),
            modes,
        }
    }
}

/// Presentation mode of [`crate::git_tui::DiffPaneModel`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffViewMode {
    /// Side-by-side old/new columns.
    #[default]
    Split,
    /// Unified single-column interleaved diff.
    Inline,
    /// Hunk-focused cards with per-hunk headers and stage actions.
    Hunk,
    /// Full updated file preview with change markers.
    File,
}

impl DiffViewMode {
    /// Cycle to the next view mode in `Split -> Inline -> Hunk -> File -> Split` order.
    pub const fn next(self) -> Self {
        match self {
            Self::Split => Self::Inline,
            Self::Inline => Self::Hunk,
            Self::Hunk => Self::File,
            Self::File => Self::Split,
        }
    }

    /// Human-readable label shown in the toolbar.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Split => "Split",
            Self::Inline => "Inline",
            Self::Hunk => "Hunk",
            Self::File => "File",
        }
    }
}

/// Whitespace comparison mode for diff rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhitespaceMode {
    /// Exact byte-level line comparison (enables hunk and line patch staging).
    #[default]
    Exact,
    /// Ignore leading/trailing whitespace differences (disables patch staging).
    IgnoreWhitespace,
    /// Demote whitespace-only changes to context.
    IgnoreFormatting,
}

impl WhitespaceMode {
    /// Cycle to the next whitespace display mode.
    pub const fn next(self) -> Self {
        match self {
            Self::Exact => Self::IgnoreWhitespace,
            Self::IgnoreWhitespace => Self::IgnoreFormatting,
            Self::IgnoreFormatting => Self::Exact,
        }
    }

    /// Short label shown in the toolbar.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Exact => "WS:exact",
            Self::IgnoreWhitespace => "WS:ignore",
            Self::IgnoreFormatting => "WS:fmt",
        }
    }
}

/// Semantic kind of one aligned diff row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffRowKind {
    /// Unchanged context line present on both sides.
    Context,
    /// Modified line present on both old and new sides.
    Change,
    /// Newly inserted line.
    Add,
    /// Removed line.
    Delete,
}

/// One aligned row inside a diff document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    /// Kind of line change.
    pub kind: DiffRowKind,
    /// 1-based line number on the old side, if present.
    pub old_line: Option<usize>,
    /// 1-based line number on the new side, if present.
    pub new_line: Option<usize>,
    /// Sanitized display text on the old side (never used to emit patches).
    pub old_text: String,
    /// Sanitized display text on the new side (never used to emit patches).
    pub new_text: String,
    /// Unmodified raw old line preserving tabs for exact unified patch generation.
    pub(crate) old_raw: String,
    /// Unmodified raw new line preserving tabs for exact unified patch generation.
    pub(crate) new_raw: String,
    /// Whether the old side of this row lacked a trailing newline at EOF.
    pub(crate) old_no_newline: bool,
    /// Whether the new side of this row lacked a trailing newline at EOF.
    pub(crate) new_no_newline: bool,
}

/// One unified diff hunk with its standalone applyable patch text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// Sanitized `@@ -a,b +c,d @@` hunk header.
    pub header: String,
    /// 1-based old starting line.
    pub old_start: usize,
    /// Number of old lines covered by this hunk.
    pub old_lines: usize,
    /// 1-based new starting line.
    pub new_start: usize,
    /// Number of new lines covered by this hunk.
    pub new_lines: usize,
    /// Standalone unified patch for staging, unstaging, or discarding this hunk.
    pub patch: String,
    /// Aligned diff rows within this hunk.
    pub rows: Vec<DiffRow>,
}

/// Fine-grained hunk or line-selection patch operation emitted to [`crate::git_tui::GitTuiDataSource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum HunkStageAction {
    /// Stage one hunk into the Git index (`git apply --cached`).
    StageHunk {
        /// Repository-relative file path.
        path: String,
        /// 0-based hunk index.
        hunk_index: usize,
        /// Unified patch text for the hunk.
        patch: String,
    },
    /// Unstage one hunk from the Git index (`git apply --cached --reverse`).
    UnstageHunk {
        /// Repository-relative file path.
        path: String,
        /// 0-based hunk index.
        hunk_index: usize,
        /// Unified patch text for the hunk.
        patch: String,
    },
    /// Discard one unstaged hunk from the working tree (`git apply --reverse`).
    DiscardHunk {
        /// Repository-relative file path.
        path: String,
        /// 0-based hunk index.
        hunk_index: usize,
        /// Unified patch text for the hunk.
        patch: String,
    },
    /// Stage an explicit range of diff rows into the index.
    StageSelection {
        /// Repository-relative file path.
        path: String,
        /// Inclusive start row index.
        from_row: usize,
        /// Inclusive end row index.
        to_row: usize,
        /// Synthesized unified patch covering the selection.
        patch: String,
    },
    /// Unstage an explicit range of diff rows from the index.
    UnstageSelection {
        /// Repository-relative file path.
        path: String,
        /// Inclusive start row index.
        from_row: usize,
        /// Inclusive end row index.
        to_row: usize,
        /// Synthesized unified patch covering the selection.
        patch: String,
    },
    /// Discard an explicit range of unstaged diff rows from the working tree.
    DiscardSelection {
        /// Repository-relative file path.
        path: String,
        /// Inclusive start row index.
        from_row: usize,
        /// Inclusive end row index.
        to_row: usize,
        /// Synthesized unified patch covering the selection.
        patch: String,
    },
}

impl HunkStageAction {
    /// Return a short confirmation key uniquely identifying destructive discard actions.
    pub fn discard_confirmation_key(&self) -> Option<&str> {
        match self {
            Self::DiscardHunk { patch, .. } | Self::DiscardSelection { patch, .. } => {
                Some(patch.as_str())
            }
            Self::StageHunk { .. }
            | Self::UnstageHunk { .. }
            | Self::StageSelection { .. }
            | Self::UnstageSelection { .. } => None,
        }
    }
}

/// Request passed to [`crate::git_tui::AiStageHook`] for natural-language selective staging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiStageRequest {
    /// User's natural-language description of what to stage.
    pub instruction: String,
    /// Candidate unstaged files (conflicted entries excluded by the caller).
    pub unstaged_files: Vec<ChangedFile>,
}

/// Result summary returned by [`crate::git_tui::AiStageHook`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiStageOutcome {
    /// Distinct files with at least one staged unit.
    pub matched_files: usize,
    /// Total candidate files inspected.
    pub total_files: usize,
    /// Number of hunks staged.
    pub staged_hunks: usize,
    /// Total candidate hunks evaluated.
    pub total_hunks: usize,
    /// Whole untracked or binary files staged.
    pub whole_files: usize,
}

/// Commit submission parameters forwarded to [`crate::git_tui::GitTuiDataSource::commit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRequest {
    /// Full commit message (`summary` or `summary\n\nbody`).
    pub message: String,
    /// Amend the `HEAD` commit instead of creating a new one.
    pub amend: bool,
    /// Stage all unstaged files before committing when the index is empty.
    pub stage_all: bool,
}

/// Active keyboard focus pane in [`crate::git_tui::GitTuiApp`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GitFocusPane {
    /// Left sidebar (file list, commit form, AI staging prompt).
    #[default]
    Sidebar,
    /// Right diff viewer pane.
    Diff,
}

/// Active sidebar text input field, if any (`CS-83`: mutually exclusive states as an enum).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GitSidebarEditField {
    /// Navigating lists and controls (no active text field).
    #[default]
    None,
    /// Editing the commit summary line.
    CommitSummary,
    /// Editing the commit description text.
    CommitDescription,
    /// Editing the AI selective-staging prompt.
    AiStagePrompt,
}
