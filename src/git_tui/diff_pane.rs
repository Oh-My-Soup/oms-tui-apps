//! Diff document model, unified diff parser, navigation, and hunk/line patch builder (`git_tui`).

use crate::{
    error::TuiAppError,
    frame::ScrollState,
    git_tui::{
        diff_meta::PatchFileMeta,
        diff_patch::{parse_unified_diff, synthesize_diff_from_texts},
        diff_selection::build_selection_patch,
        types::{
            DiffHunk, DiffRow, DiffRowKind, DiffViewMode, FileDiffContent, GitChangeArea,
            GitFileKind, HunkStageAction, WhitespaceMode,
        },
    },
    sanitize::sanitize_single_line,
};

/// Maximum raw diff payload bytes parsed into a [`DiffPaneModel`] (`CS-37`).
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// Maximum aligned diff rows stored per file (`CS-37`).
pub const MAX_DIFF_LINES: usize = 50_000;

/// Current loaded content state of [`DiffPaneModel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffPaneContent {
    /// No file selected or no changes to show.
    Empty(String),
    /// Binary or media comparison summary.
    Binary {
        /// Sanitized file path.
        path: String,
        /// Sanitized binary summary.
        summary: String,
    },
    /// Parsed text diff ready for split, inline, hunk, or file rendering.
    Ready,
}

/// Stateful diff pane model owning view modes, cursor/selection, hunks, and scroll position.
#[derive(Debug, Clone)]
pub struct DiffPaneModel {
    file_path: Option<String>,
    patch_area: Option<GitChangeArea>,
    file_meta: PatchFileMeta,
    content: DiffPaneContent,
    mode: DiffViewMode,
    whitespace: WhitespaceMode,
    wrap: bool,
    rows: Vec<DiffRow>,
    hunks: Vec<DiffHunk>,
    hunk_ranges: Vec<(usize, usize)>,
    file_lines: Vec<String>,
    additions: usize,
    deletions: usize,
    cursor: usize,
    selection_anchor: Option<usize>,
    selected_hunk: usize,
    scroll: ScrollState,
    horizontal_offset: usize,
    truncated: bool,
}

impl Default for DiffPaneModel {
    fn default() -> Self {
        Self::new()
    }
}

impl DiffPaneModel {
    /// Construct an empty diff pane in split view mode.
    pub const fn new() -> Self {
        Self {
            file_path: None,
            patch_area: None,
            file_meta: PatchFileMeta::existing(),
            content: DiffPaneContent::Empty(String::new()),
            mode: DiffViewMode::Split,
            whitespace: WhitespaceMode::Exact,
            wrap: false,
            rows: Vec::new(),
            hunks: Vec::new(),
            hunk_ranges: Vec::new(),
            file_lines: Vec::new(),
            additions: 0,
            deletions: 0,
            cursor: 0,
            selection_anchor: None,
            selected_hunk: 0,
            scroll: ScrollState::new(false),
            horizontal_offset: 0,
            truncated: false,
        }
    }

    /// Currently loaded sanitized file path, if any.
    pub fn file_path(&self) -> Option<&str> {
        self.file_path.as_deref()
    }

    /// Active view mode (`Split`, `Inline`, `Hunk`, or `File`).
    pub const fn mode(&self) -> DiffViewMode {
        self.mode
    }

    /// Active whitespace comparison mode.
    pub const fn whitespace(&self) -> WhitespaceMode {
        self.whitespace
    }

    /// Whether long lines wrap instead of scrolling horizontally.
    pub const fn wrap(&self) -> bool {
        self.wrap
    }

    /// Whether the loaded diff hit [`MAX_DIFF_LINES`] and was truncated.
    pub const fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Whether patch generation is blocked because the file's Git mode is missing, contradictory,
    /// or unsupported (for example, an unknown-mode synthesized create/delete, malformed mode, or
    /// regular-file/symlink typechange).
    pub const fn is_mode_unpatchable(&self) -> bool {
        !self.file_meta.can_emit_patch()
    }

    /// Current pane content state.
    pub const fn content_state(&self) -> &DiffPaneContent {
        &self.content
    }

    /// All aligned diff rows of the active file.
    pub fn rows(&self) -> &[DiffRow] {
        &self.rows
    }

    /// All parsed hunks of the active file.
    pub fn hunks(&self) -> &[DiffHunk] {
        &self.hunks
    }

    /// Sanitized lines of the updated file for `File` mode.
    pub fn file_lines(&self) -> &[String] {
        &self.file_lines
    }

    /// Total added lines in the loaded diff.
    pub const fn additions(&self) -> usize {
        self.additions
    }

    /// Total deleted lines in the loaded diff.
    pub const fn deletions(&self) -> usize {
        self.deletions
    }

    /// Current cursor row index.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Currently selected hunk index.
    pub const fn selected_hunk_index(&self) -> usize {
        self.selected_hunk
    }

    /// Reference to the currently selected hunk, if any.
    pub fn current_hunk(&self) -> Option<&DiffHunk> {
        self.hunks.get(self.selected_hunk)
    }

    /// Horizontal scroll column offset (always `0` when wrap is enabled).
    pub const fn horizontal_offset(&self) -> usize {
        self.horizontal_offset
    }

    /// Mutable reference to the vertical scroll state used during Ratatui rendering.
    pub fn scroll_mut(&mut self) -> &mut ScrollState {
        &mut self.scroll
    }

    /// Return the inclusive `(from_row, to_row)` selection range when diff rows are active.
    ///
    /// Returns `None` in [`DiffViewMode::File`] where the cursor indexes `file_lines` rather
    /// than `rows`. The boolean indicates whether an explicit Shift-selection is active.
    pub fn selection(&self) -> Option<(usize, usize, bool)> {
        if self.mode == DiffViewMode::File || self.rows.is_empty() {
            return None;
        }
        let clamped_cursor = self.cursor.min(self.rows.len().saturating_sub(1));
        match self.selection_anchor {
            Some(anchor) => {
                let clamped_anchor = anchor.min(self.rows.len().saturating_sub(1));
                Some((
                    clamped_anchor.min(clamped_cursor),
                    clamped_anchor.max(clamped_cursor),
                    true,
                ))
            }
            None => Some((clamped_cursor, clamped_cursor, false)),
        }
    }

    /// Switch diff presentation mode and reset viewport scroll cleanly.
    pub fn set_mode(&mut self, mode: DiffViewMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.cursor = 0;
        self.selection_anchor = None;
        self.selected_hunk = 0;
        self.horizontal_offset = 0;
        self.scroll.jump_top();
    }

    /// Cycle through `Split -> Inline -> Hunk -> File`.
    pub fn cycle_mode(&mut self) {
        self.set_mode(self.mode.next());
    }

    /// Cycle whitespace comparison mode.
    pub fn cycle_whitespace(&mut self) -> WhitespaceMode {
        self.whitespace = self.whitespace.next();
        self.whitespace
    }

    /// Toggle line wrapping (resets horizontal scroll when enabling wrap).
    pub fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        if self.wrap {
            self.horizontal_offset = 0;
        }
    }

    /// Reset pane to an empty message.
    pub fn clear(&mut self, message: impl Into<String>) {
        self.file_path = None;
        self.patch_area = None;
        self.file_meta = PatchFileMeta::existing();
        self.content = DiffPaneContent::Empty(sanitize_single_line(&message.into()));
        self.rows.clear();
        self.hunks.clear();
        self.hunk_ranges.clear();
        self.file_lines.clear();
        self.additions = 0;
        self.deletions = 0;
        self.cursor = 0;
        self.selection_anchor = None;
        self.selected_hunk = 0;
        self.horizontal_offset = 0;
        self.truncated = false;
        self.scroll.jump_top();
    }

    /// Load a file diff payload with strict `CS-37` byte and line bounds and `CS-55` sanitization.
    pub fn load_file(
        &mut self,
        file_path: &str,
        area: GitChangeArea,
        payload: &FileDiffContent,
    ) -> Result<(), TuiAppError> {
        self.load_file_inner(file_path, area, None, payload)
    }

    /// Load a file diff payload together with its sidebar [`GitFileKind`] so synthesized or
    /// headerless diffs preserve create/delete file semantics accurately.
    pub fn load_file_with_kind(
        &mut self,
        file_path: &str,
        area: GitChangeArea,
        kind: GitFileKind,
        payload: &FileDiffContent,
    ) -> Result<(), TuiAppError> {
        self.load_file_inner(file_path, area, Some(kind), payload)
    }

    fn load_file_inner(
        &mut self,
        file_path: &str,
        area: GitChangeArea,
        file_kind: Option<GitFileKind>,
        payload: &FileDiffContent,
    ) -> Result<(), TuiAppError> {
        let safe_path = sanitize_single_line(file_path);
        self.file_path = Some(safe_path.clone());
        self.patch_area = Some(area);
        self.file_meta = PatchFileMeta::existing();
        self.rows.clear();
        self.hunks.clear();
        self.hunk_ranges.clear();
        self.file_lines.clear();
        self.additions = 0;
        self.deletions = 0;
        self.cursor = 0;
        self.selection_anchor = None;
        self.selected_hunk = 0;
        self.horizontal_offset = 0;
        self.truncated = false;
        self.scroll.jump_top();

        match payload {
            FileDiffContent::Empty => {
                self.content = DiffPaneContent::Empty("No diff changes".to_owned());
                Ok(())
            }
            FileDiffContent::Binary { summary } => {
                self.content = DiffPaneContent::Binary {
                    path: safe_path,
                    summary: sanitize_single_line(summary),
                };
                Ok(())
            }
            FileDiffContent::Text {
                old_text,
                new_text,
                unified_diff,
                modes,
            } => {
                let total_bytes = old_text
                    .len()
                    .saturating_add(new_text.len())
                    .saturating_add(unified_diff.len());
                if total_bytes > MAX_DIFF_BYTES {
                    return Err(TuiAppError::CapacityExceeded {
                        resource: "diff payload bytes",
                        actual: total_bytes,
                        limit: MAX_DIFF_BYTES,
                    });
                }

                for line in new_text.lines().take(MAX_DIFF_LINES) {
                    self.file_lines.push(sanitize_single_line(line));
                }

                let parsed = if unified_diff.trim().is_empty() {
                    synthesize_diff_from_texts(
                        &safe_path,
                        old_text,
                        new_text,
                        file_kind,
                        *modes,
                        self.whitespace,
                    )
                } else {
                    parse_unified_diff(
                        &safe_path,
                        unified_diff,
                        old_text,
                        new_text,
                        file_kind,
                        *modes,
                        self.whitespace,
                    )
                };

                self.rows = parsed.rows;
                self.hunks = parsed.hunks;
                self.hunk_ranges = parsed.hunk_ranges;
                self.file_meta = parsed.file_meta;
                self.additions = parsed.additions;
                self.deletions = parsed.deletions;
                self.truncated = parsed.truncated;
                self.content = DiffPaneContent::Ready;

                if let Some(first_change) = self
                    .rows
                    .iter()
                    .position(|row| row.kind != DiffRowKind::Context)
                {
                    self.cursor = first_change;
                }
                Ok(())
            }
        }
    }

    /// Move the cursor by `delta` rows, optionally extending a Shift-selection.
    pub fn move_cursor(&mut self, delta: isize, extend_selection: bool) {
        let total = self.total_navigable_rows();
        if total == 0 {
            return;
        }
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        let max_idx = total.saturating_sub(1);
        let next = if delta < 0 {
            self.cursor.saturating_sub(delta.unsigned_abs())
        } else {
            self.cursor.saturating_add(delta.unsigned_abs())
        };
        self.cursor = next.min(max_idx);
        self.scroll.ensure_visible(self.cursor, total);
    }

    /// Jump to the first or last row.
    pub fn jump_edge(&mut self, to_end: bool) {
        let total = self.total_navigable_rows();
        if total == 0 {
            return;
        }
        self.selection_anchor = None;
        self.cursor = if to_end { total.saturating_sub(1) } else { 0 };
        self.scroll.ensure_visible(self.cursor, total);
    }

    /// Scroll horizontally by `delta` columns when line wrapping is off.
    pub fn scroll_horizontal(&mut self, delta: isize) {
        if self.wrap {
            return;
        }
        self.horizontal_offset = if delta < 0 {
            self.horizontal_offset.saturating_sub(delta.unsigned_abs())
        } else {
            self.horizontal_offset.saturating_add(delta.unsigned_abs())
        };
    }

    /// Clear any active Shift-selection; returns `true` if a selection existed.
    pub fn clear_selection(&mut self) -> bool {
        self.selection_anchor.take().is_some()
    }

    /// Jump to the next (`delta > 0`) or previous (`delta < 0`) hunk; returns `false` at edges.
    pub fn jump_hunk(&mut self, delta: isize) -> bool {
        if self.hunks.is_empty() || delta == 0 {
            return false;
        }
        if delta > 0 {
            let next = self.selected_hunk.saturating_add(delta.unsigned_abs());
            if next >= self.hunks.len() {
                return false;
            }
            self.selected_hunk = next;
        } else {
            let step = delta.unsigned_abs();
            if step > self.selected_hunk {
                return false;
            }
            self.selected_hunk = self.selected_hunk.saturating_sub(step);
        }
        if let Some(hunk) = self.hunks.get(self.selected_hunk) {
            if let Some(first_row) = hunk.rows.first() {
                if let Some(pos) = self.rows.iter().position(|candidate| {
                    candidate.old_line == first_row.old_line
                        && candidate.new_line == first_row.new_line
                }) {
                    self.cursor = pos;
                    self.selection_anchor = None;
                    self.scroll.ensure_visible(pos, self.rows.len());
                }
            }
        }
        true
    }

    /// Build a [`HunkStageAction`] for the selected lines (if an explicit selection exists) or
    /// the currently focused hunk.
    ///
    /// Returns `None` when patching is disallowed (for example, diffs truncated beyond
    /// [`MAX_DIFF_LINES`], [`DiffViewMode::File`], `WhitespaceMode::IgnoreWhitespace`, clean
    /// `HEAD` commit diffs, or when no changed lines are selected).
    pub fn build_stage_action(&self, discard: bool) -> Option<HunkStageAction> {
        if self.truncated
            || !self.file_meta.can_emit_patch()
            || self.mode == DiffViewMode::File
            || self.whitespace != WhitespaceMode::Exact
        {
            return None;
        }
        let path = self.file_path.as_ref()?.clone();
        if path.is_empty() {
            return None;
        }
        let area = self.patch_area?;
        if area == GitChangeArea::Commit {
            return None;
        }
        if discard && area != GitChangeArea::Unstaged {
            return None;
        }
        let reverse = discard || area == GitChangeArea::Staged;

        if let Some((from_row, to_row, true)) = self.selection() {
            let unified_patch = build_selection_patch(
                &path,
                self.file_meta,
                &self.rows,
                &self.hunk_ranges,
                from_row,
                to_row,
                reverse,
            )?;
            return Some(if discard {
                HunkStageAction::DiscardSelection {
                    path,
                    from_row,
                    to_row,
                    patch: unified_patch,
                }
            } else if area == GitChangeArea::Unstaged {
                HunkStageAction::StageSelection {
                    path,
                    from_row,
                    to_row,
                    patch: unified_patch,
                }
            } else {
                HunkStageAction::UnstageSelection {
                    path,
                    from_row,
                    to_row,
                    patch: unified_patch,
                }
            });
        }

        let hunk = self.hunks.get(self.selected_hunk)?;
        if hunk.patch.is_empty() {
            return None;
        }
        let hunk_patch = hunk.patch.clone();
        let hunk_index = self.selected_hunk;
        Some(if discard {
            HunkStageAction::DiscardHunk {
                path,
                hunk_index,
                patch: hunk_patch,
            }
        } else if area == GitChangeArea::Unstaged {
            HunkStageAction::StageHunk {
                path,
                hunk_index,
                patch: hunk_patch,
            }
        } else {
            HunkStageAction::UnstageHunk {
                path,
                hunk_index,
                patch: hunk_patch,
            }
        })
    }

    fn total_navigable_rows(&self) -> usize {
        match self.mode {
            DiffViewMode::File => self.file_lines.len(),
            DiffViewMode::Split | DiffViewMode::Inline | DiffViewMode::Hunk => self.rows.len(),
        }
    }
}
