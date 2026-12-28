//! Unified diff parsing, text synthesis, and canonical Git patch headers (`git_tui`).

use std::fmt::{self, Write as _};

use crate::{
    git_tui::{
        diff_pane::MAX_DIFF_LINES,
        types::{DiffHunk, DiffRow, DiffRowKind, GitFileKind, WhitespaceMode},
    },
    sanitize::sanitize_single_line,
};

/// Default regular file mode emitted when creating or deleting a file without an explicit mode header.
const DEFAULT_FILE_MODE: &str = "100644";

/// File existence and mode metadata preserved from unified diff headers or sidebar [`GitFileKind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PatchFileMeta {
    /// Whether the file exists on the old (`---`) side.
    pub(super) old_exists: bool,
    /// Whether the file exists on the new (`+++`) side.
    pub(super) new_exists: bool,
    /// Optional validated Git file mode for `new file mode` / `deleted file mode` headers.
    pub(super) file_mode: Option<String>,
    /// Optional explicit old mode for existing-file mode changes (`old mode <mode>`).
    pub(super) old_mode: Option<String>,
    /// Optional explicit new mode for existing-file mode changes (`new mode <mode>`).
    pub(super) new_mode: Option<String>,
}

impl PatchFileMeta {
    /// Metadata for an existing modified file present on both old and new sides.
    pub(super) const fn existing() -> Self {
        Self {
            old_exists: true,
            new_exists: true,
            file_mode: None,
            old_mode: None,
            new_mode: None,
        }
    }

    /// Infer old/new existence from a sidebar [`GitFileKind`].
    pub(super) const fn from_file_kind(kind: GitFileKind) -> Self {
        match kind {
            GitFileKind::Added | GitFileKind::Untracked => Self {
                old_exists: false,
                new_exists: true,
                file_mode: None,
                old_mode: None,
                new_mode: None,
            },
            GitFileKind::Deleted => Self {
                old_exists: true,
                new_exists: false,
                file_mode: None,
                old_mode: None,
                new_mode: None,
            },
            GitFileKind::Modified
            | GitFileKind::Renamed
            | GitFileKind::Conflicted
            | GitFileKind::Binary => Self::existing(),
        }
    }

    /// Infer old/new existence from raw file texts when neither headers nor [`GitFileKind`] exist.
    pub(super) const fn infer_from_texts(old_text: &str, new_text: &str) -> Self {
        if old_text.is_empty() && !new_text.is_empty() {
            Self {
                old_exists: false,
                new_exists: true,
                file_mode: None,
                old_mode: None,
                new_mode: None,
            }
        } else if !old_text.is_empty() && new_text.is_empty() {
            Self {
                old_exists: true,
                new_exists: false,
                file_mode: None,
                old_mode: None,
                new_mode: None,
            }
        } else {
            Self::existing()
        }
    }

    /// Return `true` when this diff represents a newly created or untracked file.
    pub(super) const fn is_new_file(&self) -> bool {
        !self.old_exists && self.new_exists
    }

    /// Return `true` when this diff represents a deleted file.
    pub(super) const fn is_deleted_file(&self) -> bool {
        self.old_exists && !self.new_exists
    }

    /// Validated Git mode string for create/delete headers (defaults to `100644`).
    pub(super) fn mode_str(&self) -> &str {
        self.file_mode.as_deref().unwrap_or(DEFAULT_FILE_MODE)
    }
}

/// Parsed or synthesized diff rows, hunks, hunk row ranges, file metadata, and truncation state.
pub(super) struct ParsedDiff {
    pub(super) rows: Vec<DiffRow>,
    pub(super) hunks: Vec<DiffHunk>,
    pub(super) hunk_ranges: Vec<(usize, usize)>,
    pub(super) file_meta: PatchFileMeta,
    pub(super) additions: usize,
    pub(super) deletions: usize,
    pub(super) truncated: bool,
}

struct ActiveHunkHeader {
    raw_header: String,
    header: String,
    old_start: usize,
    old_lines: usize,
    new_start: usize,
    new_lines: usize,
    start_row_idx: usize,
}

struct PendingHunk {
    raw_header: String,
    header: String,
    old_start: usize,
    old_lines: usize,
    new_start: usize,
    new_lines: usize,
    hunk_lines: Vec<String>,
    rows: Vec<DiffRow>,
    row_range: (usize, usize),
}

struct ParsedHeaders {
    explicit_old_exists: Option<bool>,
    explicit_new_exists: Option<bool>,
    file_mode: Option<String>,
    old_mode: Option<String>,
    new_mode: Option<String>,
}

/// Parse a precomputed unified diff while preserving file existence/mode headers and raw tabs.
pub(super) fn parse_unified_diff(
    path: &str,
    diff_text: &str,
    old_text: &str,
    new_text: &str,
    file_kind: Option<GitFileKind>,
    whitespace: WhitespaceMode,
) -> ParsedDiff {
    let parsed_headers = parse_file_headers(diff_text);

    let mut rows: Vec<DiffRow> = Vec::new();
    let mut pending_hunks: Vec<PendingHunk> = Vec::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut truncated = false;

    let mut current_header: Option<ActiveHunkHeader> = None;
    let mut current_hunk_lines: Vec<String> = Vec::new();
    let mut current_hunk_rows: Vec<DiffRow> = Vec::new();
    let mut last_line_prefix: Option<char> = None;
    let mut old_cursor = 1usize;
    let mut new_cursor = 1usize;

    let flush_hunk = |pending_hunks: &mut Vec<PendingHunk>,
                      current_header: &mut Option<ActiveHunkHeader>,
                      hunk_lines: &mut Vec<String>,
                      hunk_rows: &mut Vec<DiffRow>,
                      total_rows: usize| {
        if let Some(active) = current_header.take() {
            pending_hunks.push(PendingHunk {
                raw_header: active.raw_header,
                header: active.header,
                old_start: active.old_start,
                old_lines: active.old_lines,
                new_start: active.new_start,
                new_lines: active.new_lines,
                hunk_lines: std::mem::take(hunk_lines),
                rows: std::mem::take(hunk_rows),
                row_range: (active.start_row_idx, total_rows),
            });
        }
    };

    for raw_line in diff_text.lines() {
        if current_header.is_some() && raw_line.starts_with('\\') {
            current_hunk_lines.push(raw_line.to_owned());
            mark_no_newline_on_last_row(&mut rows, &mut current_hunk_rows, last_line_prefix);
            continue;
        }
        if rows.len() >= MAX_DIFF_LINES {
            truncated = true;
            break;
        }
        if raw_line.starts_with("@@ ") {
            flush_hunk(
                &mut pending_hunks,
                &mut current_header,
                &mut current_hunk_lines,
                &mut current_hunk_rows,
                rows.len(),
            );
            last_line_prefix = None;
            let safe_header = sanitize_single_line(raw_line);
            if let Some((old_start, old_lines, new_start, new_lines)) =
                parse_hunk_header(&safe_header)
            {
                old_cursor = old_start;
                new_cursor = new_start;
                current_header = Some(ActiveHunkHeader {
                    raw_header: raw_line.to_owned(),
                    header: safe_header,
                    old_start,
                    old_lines,
                    new_start,
                    new_lines,
                    start_row_idx: rows.len(),
                });
            }
            continue;
        }
        if current_header.is_none() {
            continue;
        }
        let Some(first_ch) = raw_line.chars().next() else {
            continue;
        };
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
                last_line_prefix = Some('+');
                DiffRow {
                    kind,
                    old_line: None,
                    new_line: Some(line_num),
                    old_text: String::new(),
                    new_text: clean_body,
                    old_raw: String::new(),
                    new_raw: raw_body.to_owned(),
                    old_no_newline: false,
                    new_no_newline: false,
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
                last_line_prefix = Some('-');
                DiffRow {
                    kind,
                    old_line: Some(line_num),
                    new_line: None,
                    old_text: clean_body,
                    new_text: String::new(),
                    old_raw: raw_body.to_owned(),
                    new_raw: String::new(),
                    old_no_newline: false,
                    new_no_newline: false,
                }
            }
            ' ' => {
                let old_num = old_cursor;
                let new_num = new_cursor;
                old_cursor = old_cursor.saturating_add(1);
                new_cursor = new_cursor.saturating_add(1);
                current_hunk_lines.push(format!(" {raw_body}"));
                last_line_prefix = Some(' ');
                DiffRow {
                    kind: DiffRowKind::Context,
                    old_line: Some(old_num),
                    new_line: Some(new_num),
                    old_text: clean_body.clone(),
                    new_text: clean_body,
                    old_raw: raw_body.to_owned(),
                    new_raw: raw_body.to_owned(),
                    old_no_newline: false,
                    new_no_newline: false,
                }
            }
            _ => continue,
        };
        rows.push(row.clone());
        current_hunk_rows.push(row);
    }

    flush_hunk(
        &mut pending_hunks,
        &mut current_header,
        &mut current_hunk_lines,
        &mut current_hunk_rows,
        rows.len(),
    );

    let file_meta = resolve_unified_file_meta(
        &parsed_headers,
        old_text,
        new_text,
        file_kind,
        &pending_hunks,
    );

    let mut hunks = Vec::with_capacity(pending_hunks.len());
    let mut hunk_ranges = Vec::with_capacity(pending_hunks.len());
    for pending in pending_hunks {
        let unified_patch = if truncated || path.is_empty() {
            String::new()
        } else {
            let mut hunk_patch = patch_file_header(path, &file_meta, true);
            hunk_patch.push_str(&pending.raw_header);
            hunk_patch.push('\n');
            for raw_line in pending.hunk_lines {
                hunk_patch.push_str(&raw_line);
                hunk_patch.push('\n');
            }
            hunk_patch
        };
        hunk_ranges.push(pending.row_range);
        hunks.push(DiffHunk {
            header: pending.header,
            old_start: pending.old_start,
            old_lines: pending.old_lines,
            new_start: pending.new_start,
            new_lines: pending.new_lines,
            patch: unified_patch,
            rows: pending.rows,
        });
    }

    if hunks.is_empty()
        && !truncated
        && !path.is_empty()
        && (file_meta.is_new_file() || file_meta.is_deleted_file())
    {
        hunks.push(build_empty_file_lifecycle_hunk(path, &file_meta));
        hunk_ranges.push((0, 0));
    }

    ParsedDiff {
        rows,
        hunks,
        hunk_ranges,
        file_meta,
        additions,
        deletions,
        truncated,
    }
}

/// Synthesize a line-by-line unified diff from old and new texts when no precomputed diff is given.
pub(super) fn synthesize_diff_from_texts(
    path: &str,
    old_text: &str,
    new_text: &str,
    file_kind: Option<GitFileKind>,
    whitespace: WhitespaceMode,
) -> ParsedDiff {
    let file_meta = match file_kind {
        Some(kind) => PatchFileMeta::from_file_kind(kind),
        None => PatchFileMeta::infer_from_texts(old_text, new_text),
    };

    let mut old_iter = old_text.lines();
    let old_lines: Vec<&str> = old_iter.by_ref().take(MAX_DIFF_LINES).collect();
    let old_truncated = old_iter.next().is_some();

    let mut new_iter = new_text.lines();
    let new_lines: Vec<&str> = new_iter.by_ref().take(MAX_DIFF_LINES).collect();
    let new_truncated = new_iter.next().is_some();

    let total = old_lines.len().max(new_lines.len());
    let truncated = old_truncated || new_truncated;
    let old_missing_eof_nl = !old_text.is_empty() && !old_text.ends_with('\n');
    let new_missing_eof_nl = !new_text.is_empty() && !new_text.ends_with('\n');

    let mut rows = Vec::with_capacity(total);
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut patch_body = String::new();
    let mut has_changes = false;

    for idx in 0..total {
        let old_opt = old_lines.get(idx).copied();
        let new_opt = new_lines.get(idx).copied();
        let line_num = idx.saturating_add(1);
        let old_lacks_nl = line_num == old_lines.len() && old_missing_eof_nl;
        let new_lacks_nl = line_num == new_lines.len() && new_missing_eof_nl;
        match (old_opt, new_opt) {
            (Some(old_raw), Some(new_raw)) => {
                let text_equal = match whitespace {
                    WhitespaceMode::Exact => old_raw == new_raw,
                    WhitespaceMode::IgnoreWhitespace | WhitespaceMode::IgnoreFormatting => {
                        old_raw.trim() == new_raw.trim()
                    }
                };
                let eof_differs =
                    whitespace == WhitespaceMode::Exact && old_lacks_nl != new_lacks_nl;
                let equal = text_equal && !eof_differs;
                if equal {
                    patch_body.push(' ');
                    patch_body.push_str(new_raw);
                    patch_body.push('\n');
                    if old_lacks_nl && new_lacks_nl {
                        patch_body.push_str("\\ No newline at end of file\n");
                    }
                    rows.push(DiffRow {
                        kind: DiffRowKind::Context,
                        old_line: Some(line_num),
                        new_line: Some(line_num),
                        old_text: sanitize_single_line(old_raw),
                        new_text: sanitize_single_line(new_raw),
                        old_raw: old_raw.to_owned(),
                        new_raw: new_raw.to_owned(),
                        old_no_newline: old_lacks_nl,
                        new_no_newline: new_lacks_nl,
                    });
                } else {
                    has_changes = true;
                    additions = additions.saturating_add(1);
                    deletions = deletions.saturating_add(1);
                    patch_body.push('-');
                    patch_body.push_str(old_raw);
                    patch_body.push('\n');
                    if old_lacks_nl {
                        patch_body.push_str("\\ No newline at end of file\n");
                    }
                    patch_body.push('+');
                    patch_body.push_str(new_raw);
                    patch_body.push('\n');
                    if new_lacks_nl {
                        patch_body.push_str("\\ No newline at end of file\n");
                    }
                    rows.push(DiffRow {
                        kind: DiffRowKind::Change,
                        old_line: Some(line_num),
                        new_line: Some(line_num),
                        old_text: sanitize_single_line(old_raw),
                        new_text: sanitize_single_line(new_raw),
                        old_raw: old_raw.to_owned(),
                        new_raw: new_raw.to_owned(),
                        old_no_newline: old_lacks_nl,
                        new_no_newline: new_lacks_nl,
                    });
                }
            }
            (Some(old_raw), None) => {
                has_changes = true;
                deletions = deletions.saturating_add(1);
                patch_body.push('-');
                patch_body.push_str(old_raw);
                patch_body.push('\n');
                if old_lacks_nl {
                    patch_body.push_str("\\ No newline at end of file\n");
                }
                rows.push(DiffRow {
                    kind: DiffRowKind::Delete,
                    old_line: Some(line_num),
                    new_line: None,
                    old_text: sanitize_single_line(old_raw),
                    new_text: String::new(),
                    old_raw: old_raw.to_owned(),
                    new_raw: String::new(),
                    old_no_newline: old_lacks_nl,
                    new_no_newline: false,
                });
            }
            (None, Some(new_raw)) => {
                has_changes = true;
                additions = additions.saturating_add(1);
                patch_body.push('+');
                patch_body.push_str(new_raw);
                patch_body.push('\n');
                if new_lacks_nl {
                    patch_body.push_str("\\ No newline at end of file\n");
                }
                rows.push(DiffRow {
                    kind: DiffRowKind::Add,
                    old_line: None,
                    new_line: Some(line_num),
                    old_text: String::new(),
                    new_text: sanitize_single_line(new_raw),
                    old_raw: String::new(),
                    new_raw: new_raw.to_owned(),
                    old_no_newline: false,
                    new_no_newline: new_lacks_nl,
                });
            }
            (None, None) => {}
        }
    }

    let mut hunks = Vec::new();
    let mut hunk_ranges = Vec::new();
    if has_changes {
        let old_count = old_lines.len();
        let new_count = new_lines.len();
        let old_start = usize::from(old_count > 0);
        let new_start = usize::from(new_count > 0);
        let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
        let unified_patch = if truncated || path.is_empty() {
            String::new()
        } else {
            let mut hunk_patch = patch_file_header(path, &file_meta, false);
            hunk_patch.push_str(&header);
            hunk_patch.push('\n');
            hunk_patch.push_str(&patch_body);
            hunk_patch
        };
        hunk_ranges.push((0, rows.len()));
        hunks.push(DiffHunk {
            header,
            old_start,
            old_lines: old_count,
            new_start,
            new_lines: new_count,
            patch: unified_patch,
            rows: rows.clone(),
        });
    } else if !truncated
        && !path.is_empty()
        && (file_meta.is_new_file() || file_meta.is_deleted_file())
    {
        hunks.push(build_empty_file_lifecycle_hunk(path, &file_meta));
        hunk_ranges.push((0, 0));
    }

    ParsedDiff {
        rows,
        hunks,
        hunk_ranges,
        file_meta,
        additions,
        deletions,
        truncated,
    }
}

/// Format the canonical `diff --git` file header including create/delete modes and `/dev/null`.
pub(super) fn patch_file_header(
    path: &str,
    file_meta: &PatchFileMeta,
    include_mode_change: bool,
) -> String {
    let old_path = format_git_patch_path("a", path);
    let new_path = format_git_patch_path("b", path);
    let mut header = format!("diff --git {old_path} {new_path}\n");
    if file_meta.is_new_file() {
        push_fmt(
            &mut header,
            format_args!(
                "new file mode {}\n--- /dev/null\n+++ {new_path}\n",
                file_meta.mode_str()
            ),
        );
    } else if file_meta.is_deleted_file() {
        push_fmt(
            &mut header,
            format_args!(
                "deleted file mode {}\n--- {old_path}\n+++ /dev/null\n",
                file_meta.mode_str()
            ),
        );
    } else {
        if include_mode_change {
            if let (Some(old_mode), Some(new_mode)) =
                (file_meta.old_mode.as_deref(), file_meta.new_mode.as_deref())
            {
                push_fmt(
                    &mut header,
                    format_args!("old mode {old_mode}\nnew mode {new_mode}\n"),
                );
            }
        }
        push_fmt(
            &mut header,
            format_args!("--- {old_path}\n+++ {new_path}\n"),
        );
    }
    header
}

pub(super) fn push_fmt(buf: &mut String, args: fmt::Arguments<'_>) {
    if buf.write_fmt(args).is_err() {
        // Formatting into an in-memory String is infallible.
    }
}

fn mark_no_newline_on_last_row(
    rows: &mut [DiffRow],
    hunk_rows: &mut [DiffRow],
    prefix: Option<char>,
) {
    let apply_flag = |row: &mut DiffRow| match prefix {
        Some('-') => row.old_no_newline = true,
        Some('+') => row.new_no_newline = true,
        Some(' ') => {
            row.old_no_newline = true;
            row.new_no_newline = true;
        }
        _ => {}
    };
    if let Some(row) = rows.last_mut() {
        apply_flag(row);
    }
    if let Some(row) = hunk_rows.last_mut() {
        apply_flag(row);
    }
}

fn format_git_patch_path(side: &str, path: &str) -> String {
    let needs_quoting = path.chars().any(|ch| {
        ch == '"' || ch == '\\' || ch.is_whitespace() || ch.is_control() || !ch.is_ascii()
    });
    if !needs_quoting {
        return format!("{side}/{path}");
    }
    let mut quoted = String::with_capacity(path.len().saturating_add(6));
    quoted.push('"');
    quoted.push_str(side);
    quoted.push('/');
    for byte in path.bytes() {
        match byte {
            b'"' => quoted.push_str("\\\""),
            b'\\' => quoted.push_str("\\\\"),
            b'\t' => quoted.push_str("\\t"),
            b'\n' => quoted.push_str("\\n"),
            b'\r' => quoted.push_str("\\r"),
            0x20..=0x7E => quoted.push(char::from(byte)),
            other => push_fmt(&mut quoted, format_args!("\\{other:03o}")),
        }
    }
    quoted.push('"');
    quoted
}

fn parse_file_headers(diff_text: &str) -> ParsedHeaders {
    let mut explicit_old_exists = None;
    let mut explicit_new_exists = None;
    let mut file_mode = None;
    let mut old_mode = None;
    let mut new_mode = None;

    for raw_line in diff_text.lines() {
        if raw_line.starts_with("@@ ") {
            break;
        }
        if let Some(rest) = raw_line.strip_prefix("new file mode ") {
            explicit_old_exists = Some(false);
            explicit_new_exists = Some(true);
            file_mode = parse_git_file_mode(rest);
        } else if let Some(rest) = raw_line.strip_prefix("deleted file mode ") {
            explicit_old_exists = Some(true);
            explicit_new_exists = Some(false);
            file_mode = parse_git_file_mode(rest);
        } else if let Some(rest) = raw_line.strip_prefix("old mode ") {
            old_mode = parse_git_file_mode(rest);
        } else if let Some(rest) = raw_line.strip_prefix("new mode ") {
            new_mode = parse_git_file_mode(rest);
        } else if let Some(rest) = raw_line.strip_prefix("--- ") {
            explicit_old_exists = Some(!is_dev_null_header(rest));
        } else if let Some(rest) = raw_line.strip_prefix("+++ ") {
            explicit_new_exists = Some(!is_dev_null_header(rest));
        }
    }

    ParsedHeaders {
        explicit_old_exists,
        explicit_new_exists,
        file_mode,
        old_mode,
        new_mode,
    }
}

fn resolve_unified_file_meta(
    parsed_headers: &ParsedHeaders,
    old_text: &str,
    new_text: &str,
    file_kind: Option<GitFileKind>,
    pending_hunks: &[PendingHunk],
) -> PatchFileMeta {
    let has_explicit_header = parsed_headers.explicit_old_exists.is_some()
        || parsed_headers.explicit_new_exists.is_some();

    let (old_exists, new_exists) = if has_explicit_header {
        (
            parsed_headers.explicit_old_exists.unwrap_or(true),
            parsed_headers.explicit_new_exists.unwrap_or(true),
        )
    } else if let Some(kind) = file_kind {
        let meta = PatchFileMeta::from_file_kind(kind);
        (meta.old_exists, meta.new_exists)
    } else if !old_text.is_empty() || !new_text.is_empty() {
        let meta = PatchFileMeta::infer_from_texts(old_text, new_text);
        (meta.old_exists, meta.new_exists)
    } else if let [only_hunk] = pending_hunks {
        if only_hunk.old_start == 0 && only_hunk.old_lines == 0 && only_hunk.new_lines > 0 {
            (false, true)
        } else if only_hunk.old_lines > 0 && only_hunk.new_start == 0 && only_hunk.new_lines == 0 {
            (true, false)
        } else {
            (true, true)
        }
    } else {
        (true, true)
    };

    PatchFileMeta {
        old_exists,
        new_exists,
        file_mode: parsed_headers.file_mode.clone(),
        old_mode: parsed_headers.old_mode.clone(),
        new_mode: parsed_headers.new_mode.clone(),
    }
}

fn build_empty_file_lifecycle_hunk(path: &str, file_meta: &PatchFileMeta) -> DiffHunk {
    let old_path = format_git_patch_path("a", path);
    let new_path = format_git_patch_path("b", path);
    let mode_line = if file_meta.is_new_file() {
        format!("new file mode {}", file_meta.mode_str())
    } else {
        format!("deleted file mode {}", file_meta.mode_str())
    };
    let unified_patch = format!("diff --git {old_path} {new_path}\n{mode_line}\n");
    DiffHunk {
        header: mode_line,
        old_start: 0,
        old_lines: 0,
        new_start: 0,
        new_lines: 0,
        patch: unified_patch,
        rows: Vec::new(),
    }
}

fn parse_git_file_mode(raw: &str) -> Option<String> {
    let token = raw.split_whitespace().next()?;
    match token {
        "100644" | "100755" | "120000" => Some(token.to_owned()),
        _ => None,
    }
}

fn is_dev_null_header(raw_target: &str) -> bool {
    let target = raw_target.split('\t').next().unwrap_or(raw_target).trim();
    target == "/dev/null"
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
