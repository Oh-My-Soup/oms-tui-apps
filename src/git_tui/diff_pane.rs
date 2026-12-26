//! Diff document model, unified diff parser, navigation, and hunk/line patch builder (`git_tui`).

use std::fmt::{self, Write as _};

use crate::{
    error::TuiAppError,
    frame::ScrollState,
    git_tui::types::{
        DiffHunk, DiffRow, DiffRowKind, DiffViewMode, FileDiffContent, GitChangeArea,
        HunkStageAction, WhitespaceMode,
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
    content: DiffPaneContent,
    mode: DiffViewMode,
    whitespace: WhitespaceMode,
    wrap: bool,
    rows: Vec<DiffRow>,
    hunks: Vec<DiffHunk>,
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
            content: DiffPaneContent::Empty(String::new()),
            mode: DiffViewMode::Split,
            whitespace: WhitespaceMode::Exact,
            wrap: false,
            rows: Vec::new(),
            hunks: Vec::new(),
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
        self.content = DiffPaneContent::Empty(sanitize_single_line(&message.into()));
        self.rows.clear();
        self.hunks.clear();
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
        let safe_path = sanitize_single_line(file_path);
        self.file_path = Some(safe_path.clone());
        self.patch_area = Some(area);
        self.rows.clear();
        self.hunks.clear();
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
                    synthesize_diff_from_texts(&safe_path, old_text, new_text, self.whitespace)
                } else {
                    parse_unified_diff(&safe_path, unified_diff, self.whitespace)
                };

                self.rows = parsed.rows;
                self.hunks = parsed.hunks;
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
    /// Returns `None` when patching is disallowed (for example, [`DiffViewMode::File`],
    /// `WhitespaceMode::IgnoreWhitespace`, clean `HEAD` commit diffs, or when no changed lines
    /// are selected).
    pub fn build_stage_action(&self, discard: bool) -> Option<HunkStageAction> {
        if self.mode == DiffViewMode::File || self.whitespace != WhitespaceMode::Exact {
            return None;
        }
        let path = self.file_path.as_ref()?.clone();
        let area = self.patch_area?;
        if area == GitChangeArea::Commit {
            return None;
        }
        if discard && area != GitChangeArea::Unstaged {
            return None;
        }

        if let Some((from_row, to_row, true)) = self.selection() {
            let unified_patch = build_selection_patch(&path, &self.rows, from_row, to_row)?;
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

struct ParsedDiff {
    rows: Vec<DiffRow>,
    hunks: Vec<DiffHunk>,
    additions: usize,
    deletions: usize,
    truncated: bool,
}

fn patch_file_header(path: &str) -> String {
    format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n")
}

fn parse_hunk_header(header: &str) -> Option<(usize, usize, usize, usize)> {
    let trimmed = header.strip_prefix("@@ ")?;
    let (ranges, _context) = trimmed.split_once(" @@")?;
    let (old_part, new_part) = ranges.split_once(' ')?;
    let (old_start, old_count) = parse_range(old_part.strip_prefix('-')?)?;
    let (new_start, new_count) = parse_range(new_part.strip_prefix('+')?)?;
    Some((old_start, old_count, new_start, new_count))
}

fn parse_range(part: &str) -> Option<(usize, usize)> {
    if let Some((start_str, count_str)) = part.split_once(',') {
        Some((start_str.parse().ok()?, count_str.parse().ok()?))
    } else {
        Some((part.parse().ok()?, 1))
    }
}

fn parse_unified_diff(path: &str, diff_text: &str, whitespace: WhitespaceMode) -> ParsedDiff {
    let mut rows = Vec::new();
    let mut hunks = Vec::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut truncated = false;

    let mut current_header: Option<(String, String, usize, usize, usize, usize)> = None;
    let mut current_hunk_lines: Vec<String> = Vec::new();
    let mut current_hunk_rows: Vec<DiffRow> = Vec::new();
    let mut old_cursor = 1usize;
    let mut new_cursor = 1usize;

    let flush_hunk = |hunks: &mut Vec<DiffHunk>,
                      current_header: &mut Option<(String, String, usize, usize, usize, usize)>,
                      hunk_lines: &mut Vec<String>,
                      hunk_rows: &mut Vec<DiffRow>| {
        if let Some((raw_header, header, old_start, old_lines, new_start, new_lines)) =
            current_header.take()
        {
            let mut hunk_patch = patch_file_header(path);
            hunk_patch.push_str(&raw_header);
            hunk_patch.push('\n');
            for raw_line in hunk_lines.drain(..) {
                hunk_patch.push_str(&raw_line);
                hunk_patch.push('\n');
            }
            hunks.push(DiffHunk {
                header,
                old_start,
                old_lines,
                new_start,
                new_lines,
                patch: hunk_patch,
                rows: std::mem::take(hunk_rows),
            });
        }
    };

    for raw_line in diff_text.lines() {
        if rows.len() >= MAX_DIFF_LINES {
            truncated = true;
            break;
        }
        if raw_line.starts_with("@@ ") {
            flush_hunk(
                &mut hunks,
                &mut current_header,
                &mut current_hunk_lines,
                &mut current_hunk_rows,
            );
            let safe_header = sanitize_single_line(raw_line);
            if let Some((old_start, old_lines, new_start, new_lines)) =
                parse_hunk_header(&safe_header)
            {
                old_cursor = old_start;
                new_cursor = new_start;
                current_header = Some((
                    raw_line.to_owned(),
                    safe_header,
                    old_start,
                    old_lines,
                    new_start,
                    new_lines,
                ));
            }
            continue;
        }
        if current_header.is_none() {
            continue;
        }
        let Some(first_ch) = raw_line.chars().next() else {
            continue;
        };
        if first_ch == '\\' {
            current_hunk_lines.push(raw_line.to_owned());
            continue;
        }
        let raw_body = raw_line.get(first_ch.len_utf8()..).unwrap_or("");
        let clean_body = sanitize_single_line(raw_body);

        let row = match first_ch {
            '+' => {
                let kind = if whitespace == WhitespaceMode::IgnoreFormatting
                    && raw_body.trim().is_empty()
                {
                    DiffRowKind::Context
                } else {
                    additions = additions.saturating_add(1);
                    DiffRowKind::Add
                };
                let line_num = new_cursor;
                new_cursor = new_cursor.saturating_add(1);
                current_hunk_lines.push(format!("+{raw_body}"));
                DiffRow {
                    kind,
                    old_line: None,
                    new_line: Some(line_num),
                    old_text: String::new(),
                    new_text: clean_body,
                    old_raw: String::new(),
                    new_raw: raw_body.to_owned(),
                }
            }
            '-' => {
                let kind = if whitespace == WhitespaceMode::IgnoreFormatting
                    && raw_body.trim().is_empty()
                {
                    DiffRowKind::Context
                } else {
                    deletions = deletions.saturating_add(1);
                    DiffRowKind::Delete
                };
                let line_num = old_cursor;
                old_cursor = old_cursor.saturating_add(1);
                current_hunk_lines.push(format!("-{raw_body}"));
                DiffRow {
                    kind,
                    old_line: Some(line_num),
                    new_line: None,
                    old_text: clean_body,
                    new_text: String::new(),
                    old_raw: raw_body.to_owned(),
                    new_raw: String::new(),
                }
            }
            ' ' => {
                let old_num = old_cursor;
                let new_num = new_cursor;
                old_cursor = old_cursor.saturating_add(1);
                new_cursor = new_cursor.saturating_add(1);
                current_hunk_lines.push(format!(" {raw_body}"));
                DiffRow {
                    kind: DiffRowKind::Context,
                    old_line: Some(old_num),
                    new_line: Some(new_num),
                    old_text: clean_body.clone(),
                    new_text: clean_body,
                    old_raw: raw_body.to_owned(),
                    new_raw: raw_body.to_owned(),
                }
            }
            _ => continue,
        };
        rows.push(row.clone());
        current_hunk_rows.push(row);
    }

    flush_hunk(
        &mut hunks,
        &mut current_header,
        &mut current_hunk_lines,
        &mut current_hunk_rows,
    );

    ParsedDiff {
        rows,
        hunks,
        additions,
        deletions,
        truncated,
    }
}

fn synthesize_diff_from_texts(
    path: &str,
    old_text: &str,
    new_text: &str,
    whitespace: WhitespaceMode,
) -> ParsedDiff {
    let old_lines: Vec<&str> = old_text.lines().take(MAX_DIFF_LINES).collect();
    let new_lines: Vec<&str> = new_text.lines().take(MAX_DIFF_LINES).collect();
    let total = old_lines.len().max(new_lines.len());
    let truncated =
        old_text.lines().count() > MAX_DIFF_LINES || new_text.lines().count() > MAX_DIFF_LINES;

    let mut rows = Vec::with_capacity(total);
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut patch_body = String::new();
    let mut has_changes = false;

    for idx in 0..total {
        let old_opt = old_lines.get(idx).copied();
        let new_opt = new_lines.get(idx).copied();
        let line_num = idx.saturating_add(1);
        match (old_opt, new_opt) {
            (Some(old_raw), Some(new_raw)) => {
                let equal = match whitespace {
                    WhitespaceMode::Exact => old_raw == new_raw,
                    WhitespaceMode::IgnoreWhitespace | WhitespaceMode::IgnoreFormatting => {
                        old_raw.trim() == new_raw.trim()
                    }
                };
                if equal {
                    patch_body.push(' ');
                    patch_body.push_str(new_raw);
                    patch_body.push('\n');
                    rows.push(DiffRow {
                        kind: DiffRowKind::Context,
                        old_line: Some(line_num),
                        new_line: Some(line_num),
                        old_text: sanitize_single_line(old_raw),
                        new_text: sanitize_single_line(new_raw),
                        old_raw: old_raw.to_owned(),
                        new_raw: new_raw.to_owned(),
                    });
                } else {
                    has_changes = true;
                    additions = additions.saturating_add(1);
                    deletions = deletions.saturating_add(1);
                    patch_body.push('-');
                    patch_body.push_str(old_raw);
                    patch_body.push('\n');
                    patch_body.push('+');
                    patch_body.push_str(new_raw);
                    patch_body.push('\n');
                    rows.push(DiffRow {
                        kind: DiffRowKind::Change,
                        old_line: Some(line_num),
                        new_line: Some(line_num),
                        old_text: sanitize_single_line(old_raw),
                        new_text: sanitize_single_line(new_raw),
                        old_raw: old_raw.to_owned(),
                        new_raw: new_raw.to_owned(),
                    });
                }
            }
            (Some(old_raw), None) => {
                has_changes = true;
                deletions = deletions.saturating_add(1);
                patch_body.push('-');
                patch_body.push_str(old_raw);
                patch_body.push('\n');
                rows.push(DiffRow {
                    kind: DiffRowKind::Delete,
                    old_line: Some(line_num),
                    new_line: None,
                    old_text: sanitize_single_line(old_raw),
                    new_text: String::new(),
                    old_raw: old_raw.to_owned(),
                    new_raw: String::new(),
                });
            }
            (None, Some(new_raw)) => {
                has_changes = true;
                additions = additions.saturating_add(1);
                patch_body.push('+');
                patch_body.push_str(new_raw);
                patch_body.push('\n');
                rows.push(DiffRow {
                    kind: DiffRowKind::Add,
                    old_line: None,
                    new_line: Some(line_num),
                    old_text: String::new(),
                    new_text: sanitize_single_line(new_raw),
                    old_raw: String::new(),
                    new_raw: new_raw.to_owned(),
                });
            }
            (None, None) => {}
        }
    }

    let mut hunks = Vec::new();
    if has_changes {
        let old_count = old_lines.len();
        let new_count = new_lines.len();
        let old_start = usize::from(old_count > 0);
        let new_start = usize::from(new_count > 0);
        let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
        let mut hunk_patch = patch_file_header(path);
        hunk_patch.push_str(&header);
        hunk_patch.push('\n');
        hunk_patch.push_str(&patch_body);
        hunks.push(DiffHunk {
            header,
            old_start,
            old_lines: old_count,
            new_start,
            new_lines: new_count,
            patch: hunk_patch,
            rows: rows.clone(),
        });
    }

    ParsedDiff {
        rows,
        hunks,
        additions,
        deletions,
        truncated,
    }
}

fn build_selection_patch(
    path: &str,
    rows: &[DiffRow],
    from_row: usize,
    to_row: usize,
) -> Option<String> {
    let slice = rows.get(from_row..=to_row)?;
    let has_change = slice.iter().any(|row| row.kind != DiffRowKind::Context);
    if !has_change {
        return None;
    }
    let old_start = slice
        .iter()
        .find_map(|row| row.old_line)
        .unwrap_or_else(|| {
            rows.get(..from_row)
                .and_then(|before| before.iter().rev().find_map(|row| row.old_line))
                .or_else(|| {
                    rows.get(to_row.saturating_add(1)..)
                        .and_then(|after| after.iter().find_map(|row| row.old_line))
                        .map(|next| next.saturating_sub(1))
                })
                .unwrap_or(0)
        });
    let new_start = slice
        .iter()
        .find_map(|row| row.new_line)
        .unwrap_or_else(|| {
            rows.get(..from_row)
                .and_then(|before| before.iter().rev().find_map(|row| row.new_line))
                .or_else(|| {
                    rows.get(to_row.saturating_add(1)..)
                        .and_then(|after| after.iter().find_map(|row| row.new_line))
                        .map(|next| next.saturating_sub(1))
                })
                .unwrap_or(0)
        });
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    let mut body = String::new();

    for row in slice {
        match row.kind {
            DiffRowKind::Context => {
                old_count = old_count.saturating_add(1);
                new_count = new_count.saturating_add(1);
                body.push(' ');
                body.push_str(&row.old_raw);
                body.push('\n');
            }
            DiffRowKind::Delete => {
                old_count = old_count.saturating_add(1);
                body.push('-');
                body.push_str(&row.old_raw);
                body.push('\n');
            }
            DiffRowKind::Add => {
                new_count = new_count.saturating_add(1);
                body.push('+');
                body.push_str(&row.new_raw);
                body.push('\n');
            }
            DiffRowKind::Change => {
                old_count = old_count.saturating_add(1);
                new_count = new_count.saturating_add(1);
                body.push('-');
                body.push_str(&row.old_raw);
                body.push('\n');
                body.push('+');
                body.push_str(&row.new_raw);
                body.push('\n');
            }
        }
    }

    let mut selection_patch = patch_file_header(path);
    push_fmt(
        &mut selection_patch,
        format_args!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"),
    );
    selection_patch.push_str(&body);
    Some(selection_patch)
}

fn push_fmt(buf: &mut String, args: fmt::Arguments<'_>) {
    if buf.write_fmt(args).is_err() {
        // Formatting into an in-memory String is infallible.
    }
}
