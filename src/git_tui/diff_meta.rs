//! Authoritative Git file mode resolution, unified diff header parsing, and canonical patch
//! header formatting (`git_tui`).

use std::fmt::{self, Write as _};

use crate::git_tui::types::{DiffHunk, GitFileKind, GitFileMode, GitFileModes};

/// File existence, validated Git mode metadata, and patchability status preserved from unified
/// diff headers or authoritative caller [`GitFileModes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PatchFileMeta {
    /// Whether the file exists on the old (`---`) side.
    pub(super) old_exists: bool,
    /// Whether the file exists on the new (`+++`) side.
    pub(super) new_exists: bool,
    /// Authoritative validated Git file mode for `new file mode` / `deleted file mode` headers.
    pub(super) file_mode: Option<GitFileMode>,
    /// Authoritative old mode for existing files (`old mode <mode>` when paired with `new_mode`).
    pub(super) old_mode: Option<GitFileMode>,
    /// Authoritative new mode for existing files (`new mode <mode>` when paired with `old_mode`).
    pub(super) new_mode: Option<GitFileMode>,
    /// Set when headers or caller metadata are malformed, contradictory, or unsupported.
    pub(super) mode_error: bool,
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
            mode_error: false,
        }
    }

    /// Return `true` when this diff represents a newly created or untracked file.
    pub(super) const fn is_new_file(self) -> bool {
        !self.old_exists && self.new_exists
    }

    /// Return `true` when this diff represents a deleted file.
    pub(super) const fn is_deleted_file(self) -> bool {
        self.old_exists && !self.new_exists
    }

    /// Return `true` when any side of this diff is a symbolic link (`120000`).
    pub(super) const fn is_symlink(self) -> bool {
        matches!(self.file_mode, Some(GitFileMode::Symlink))
            || matches!(self.old_mode, Some(GitFileMode::Symlink))
            || matches!(self.new_mode, Some(GitFileMode::Symlink))
    }

    /// Return `true` when an existing regular file changes mode (`100644 <-> 100755`).
    pub(super) const fn has_valid_mode_change(self) -> bool {
        if self.mode_error || !self.old_exists || !self.new_exists {
            return false;
        }
        match (self.old_mode, self.new_mode) {
            (Some(old_mode), Some(new_mode)) => {
                old_mode.is_regular()
                    && new_mode.is_regular()
                    && !matches!(
                        (old_mode, new_mode),
                        (GitFileMode::Regular, GitFileMode::Regular)
                            | (GitFileMode::Executable, GitFileMode::Executable)
                    )
            }
            _ => false,
        }
    }

    /// Return `true` when authoritative mode metadata is valid and sufficient to emit a patch.
    ///
    /// Fails closed whenever create/delete lifecycle mode is unknown, headers are malformed or
    /// contradictory, or a regular-file/symlink typechange is requested.
    pub(super) const fn can_emit_patch(self) -> bool {
        if self.mode_error || (!self.old_exists && !self.new_exists) {
            return false;
        }
        if self.is_new_file() || self.is_deleted_file() {
            return self.file_mode.is_some();
        }
        match (self.old_mode, self.new_mode) {
            (None, None) => true,
            (Some(old_mode), Some(new_mode)) => old_mode.is_symlink() == new_mode.is_symlink(),
            _ => false,
        }
    }

    /// Return `true` when an empty-file create/delete patch can be emitted safely.
    ///
    /// Symlinks (`120000`) require a non-empty link target and never emit empty-file headers.
    pub(super) const fn can_emit_empty_lifecycle_patch(self) -> bool {
        if !self.can_emit_patch() || !(self.is_new_file() || self.is_deleted_file()) {
            return false;
        }
        matches!(
            self.file_mode,
            Some(GitFileMode::Regular | GitFileMode::Executable)
        )
    }
}

/// Parsed file-level headers from the leading section of a unified diff.
pub(super) struct ParsedHeaders {
    explicit_old_exists: Option<bool>,
    explicit_new_exists: Option<bool>,
    file_mode: Option<GitFileMode>,
    old_mode: Option<GitFileMode>,
    new_mode: Option<GitFileMode>,
    index_mode: Option<GitFileMode>,
    saw_new_file_mode: bool,
    saw_deleted_file_mode: bool,
    invalid_mode_header: bool,
}

/// Range summary of the sole hunk in a single-hunk unified diff, used for fallback inference.
#[derive(Clone, Copy)]
pub(super) struct SingleHunkShape {
    pub(super) old_start: usize,
    pub(super) old_lines: usize,
    pub(super) new_start: usize,
    pub(super) new_lines: usize,
}

/// Inputs required to resolve authoritative file metadata for a precomputed unified diff.
pub(super) struct UnifiedMetaContext<'a> {
    pub(super) parsed_headers: &'a ParsedHeaders,
    pub(super) old_text: &'a str,
    pub(super) new_text: &'a str,
    pub(super) file_kind: Option<GitFileKind>,
    pub(super) caller_modes: GitFileModes,
    pub(super) hunk_count: usize,
    pub(super) only_hunk: Option<SingleHunkShape>,
    pub(super) multi_section: bool,
}

/// Parse leading file-level Git headers (`new file mode`, `deleted file mode`, `old mode`,
/// `new mode`, `index`, `---`, `+++`) before the first hunk header.
pub(super) fn parse_file_headers(diff_text: &str) -> ParsedHeaders {
    let mut explicit_old_exists = None;
    let mut explicit_new_exists = None;
    let mut file_mode = None;
    let mut old_mode = None;
    let mut new_mode = None;
    let mut index_mode = None;
    let mut saw_new_file_mode = false;
    let mut saw_deleted_file_mode = false;
    let mut invalid_mode_header = false;
    let mut seen_diff_git = false;

    for raw_line in diff_text.lines() {
        if raw_line.starts_with("@@ ") {
            break;
        }
        if raw_line.starts_with("diff --git ") {
            if seen_diff_git {
                invalid_mode_header = true;
                break;
            }
            seen_diff_git = true;
        } else if let Some(rest) = raw_line.strip_prefix("new file mode ") {
            saw_new_file_mode = true;
            explicit_old_exists = Some(false);
            explicit_new_exists = Some(true);
            match GitFileMode::parse_octal(rest) {
                Some(mode) => file_mode = Some(mode),
                None => invalid_mode_header = true,
            }
        } else if let Some(rest) = raw_line.strip_prefix("deleted file mode ") {
            saw_deleted_file_mode = true;
            explicit_old_exists = Some(true);
            explicit_new_exists = Some(false);
            match GitFileMode::parse_octal(rest) {
                Some(mode) => file_mode = Some(mode),
                None => invalid_mode_header = true,
            }
        } else if let Some(rest) = raw_line.strip_prefix("old mode ") {
            match GitFileMode::parse_octal(rest) {
                Some(mode) => old_mode = Some(mode),
                None => invalid_mode_header = true,
            }
        } else if let Some(rest) = raw_line.strip_prefix("new mode ") {
            match GitFileMode::parse_octal(rest) {
                Some(mode) => new_mode = Some(mode),
                None => invalid_mode_header = true,
            }
        } else if let Some(rest) = raw_line.strip_prefix("index ") {
            let mut parts = rest.split_whitespace();
            let _hashes = parts.next();
            if let Some(mode_token) = parts.next() {
                if parts.next().is_some() {
                    invalid_mode_header = true;
                } else {
                    match GitFileMode::parse_octal(mode_token) {
                        Some(mode) => index_mode = Some(mode),
                        None => invalid_mode_header = true,
                    }
                }
            }
        } else if raw_line.starts_with("Binary files ") || raw_line.trim() == "GIT binary patch" {
            invalid_mode_header = true;
        } else if let Some(rest) = raw_line.strip_prefix("--- ") {
            explicit_old_exists = Some(!is_dev_null_header(rest));
        } else if let Some(rest) = raw_line.strip_prefix("+++ ") {
            explicit_new_exists = Some(!is_dev_null_header(rest));
        }
    }

    let saw_existing_mode_header = old_mode.is_some() || new_mode.is_some() || index_mode.is_some();
    if saw_existing_mode_header {
        if explicit_old_exists == Some(false) || explicit_new_exists == Some(false) {
            invalid_mode_header = true;
        } else {
            if explicit_old_exists.is_none() {
                explicit_old_exists = Some(true);
            }
            if explicit_new_exists.is_none() {
                explicit_new_exists = Some(true);
            }
        }
    }

    if (saw_new_file_mode && (saw_deleted_file_mode || explicit_old_exists == Some(true)))
        || (saw_deleted_file_mode && explicit_new_exists == Some(true))
    {
        invalid_mode_header = true;
    }

    ParsedHeaders {
        explicit_old_exists,
        explicit_new_exists,
        file_mode,
        old_mode,
        new_mode,
        index_mode,
        saw_new_file_mode,
        saw_deleted_file_mode,
        invalid_mode_header,
    }
}

/// Resolve authoritative file existence and modes for a diff synthesized from raw texts.
pub(super) fn resolve_synthesized_file_meta(
    old_text: &str,
    new_text: &str,
    file_kind: Option<GitFileKind>,
    caller_modes: GitFileModes,
) -> PatchFileMeta {
    let (old_exists, new_exists) = if let Some(kind) = file_kind {
        existence_from_kind(kind)
    } else {
        match (caller_modes.old_mode, caller_modes.new_mode) {
            (None, Some(_)) => (false, true),
            (Some(_), None) => (true, false),
            (Some(_), Some(_)) => (true, true),
            (None, None) => existence_from_texts(old_text, new_text),
        }
    };

    if !old_exists && new_exists {
        let file_mode = caller_modes.new_mode;
        let mode_error = caller_modes.old_mode.is_some()
            || !old_text.is_empty()
            || (file_mode == Some(GitFileMode::Symlink) && new_text.is_empty());
        return PatchFileMeta {
            old_exists: false,
            new_exists: true,
            file_mode,
            old_mode: None,
            new_mode: None,
            mode_error,
        };
    }

    if old_exists && !new_exists {
        let file_mode = caller_modes.old_mode;
        let mode_error = caller_modes.new_mode.is_some()
            || !new_text.is_empty()
            || (file_mode == Some(GitFileMode::Symlink) && old_text.is_empty());
        return PatchFileMeta {
            old_exists: true,
            new_exists: false,
            file_mode,
            old_mode: None,
            new_mode: None,
            mode_error,
        };
    }

    let (old_mode, new_mode) = (caller_modes.old_mode, caller_modes.new_mode);
    let mode_error = match (old_mode, new_mode) {
        (None, None) => false,
        (Some(old_val), Some(new_val)) => {
            old_val.is_symlink() != new_val.is_symlink()
                || (old_val.is_symlink() && (old_text.is_empty() || new_text.is_empty()))
        }
        _ => true,
    };
    PatchFileMeta {
        old_exists: true,
        new_exists: true,
        file_mode: None,
        old_mode,
        new_mode,
        mode_error,
    }
}

/// Resolve authoritative file existence and modes for a precomputed unified diff.
pub(super) fn resolve_unified_file_meta(ctx: &UnifiedMetaContext<'_>) -> PatchFileMeta {
    let parsed_headers = ctx.parsed_headers;
    let caller_modes = ctx.caller_modes;
    let has_explicit_header = parsed_headers.explicit_old_exists.is_some()
        || parsed_headers.explicit_new_exists.is_some();

    let (old_exists, new_exists) = if has_explicit_header {
        (
            parsed_headers.explicit_old_exists.unwrap_or(true),
            parsed_headers.explicit_new_exists.unwrap_or(true),
        )
    } else if let Some(kind) = ctx.file_kind {
        existence_from_kind(kind)
    } else if caller_modes.old_mode.is_none() && caller_modes.new_mode.is_some() {
        (false, true)
    } else if caller_modes.old_mode.is_some() && caller_modes.new_mode.is_none() {
        (true, false)
    } else if caller_modes.old_mode.is_some() && caller_modes.new_mode.is_some() {
        (true, true)
    } else if !ctx.old_text.is_empty() || !ctx.new_text.is_empty() {
        existence_from_texts(ctx.old_text, ctx.new_text)
    } else if let Some(shape) = ctx.only_hunk {
        if shape.old_start == 0 && shape.old_lines == 0 && shape.new_lines > 0 {
            (false, true)
        } else if shape.old_lines > 0 && shape.new_start == 0 && shape.new_lines == 0 {
            (true, false)
        } else {
            (true, true)
        }
    } else {
        (true, true)
    };

    let mut mode_error = ctx.multi_section || parsed_headers.invalid_mode_header;

    if !old_exists && new_exists {
        if caller_modes.old_mode.is_some()
            || parsed_headers.old_mode.is_some()
            || parsed_headers.new_mode.is_some()
            || parsed_headers.saw_deleted_file_mode
        {
            mode_error = true;
        }
        let file_mode = match (parsed_headers.file_mode, caller_modes.new_mode) {
            (Some(header_mode), Some(caller_mode)) if header_mode != caller_mode => {
                mode_error = true;
                None
            }
            (Some(header_mode), _) => Some(header_mode),
            (None, caller_mode) => caller_mode,
        };
        if file_mode == Some(GitFileMode::Symlink) && ctx.hunk_count == 0 {
            mode_error = true;
        }
        return PatchFileMeta {
            old_exists: false,
            new_exists: true,
            file_mode,
            old_mode: None,
            new_mode: None,
            mode_error,
        };
    }

    if old_exists && !new_exists {
        if caller_modes.new_mode.is_some()
            || parsed_headers.old_mode.is_some()
            || parsed_headers.new_mode.is_some()
            || parsed_headers.saw_new_file_mode
        {
            mode_error = true;
        }
        let file_mode = match (parsed_headers.file_mode, caller_modes.old_mode) {
            (Some(header_mode), Some(caller_mode)) if header_mode != caller_mode => {
                mode_error = true;
                None
            }
            (Some(header_mode), _) => Some(header_mode),
            (None, caller_mode) => caller_mode,
        };
        if file_mode == Some(GitFileMode::Symlink) && ctx.hunk_count == 0 {
            mode_error = true;
        }
        return PatchFileMeta {
            old_exists: true,
            new_exists: false,
            file_mode,
            old_mode: None,
            new_mode: None,
            mode_error,
        };
    }

    if !old_exists && !new_exists {
        return PatchFileMeta {
            old_exists: false,
            new_exists: false,
            file_mode: None,
            old_mode: None,
            new_mode: None,
            mode_error: true,
        };
    }

    if parsed_headers.saw_new_file_mode
        || parsed_headers.saw_deleted_file_mode
        || parsed_headers.old_mode.is_some() != parsed_headers.new_mode.is_some()
    {
        mode_error = true;
    }
    let header_old = parsed_headers.old_mode.or(parsed_headers.index_mode);
    let header_new = parsed_headers.new_mode.or(parsed_headers.index_mode);
    if matches!(
        (header_old, caller_modes.old_mode),
        (Some(header_mode), Some(caller_mode)) if header_mode != caller_mode
    ) || matches!(
        (header_new, caller_modes.new_mode),
        (Some(header_mode), Some(caller_mode)) if header_mode != caller_mode
    ) {
        mode_error = true;
    }
    let old_mode = header_old.or(caller_modes.old_mode);
    let new_mode = header_new.or(caller_modes.new_mode);
    match (old_mode, new_mode) {
        (None, None) => {}
        (Some(old_val), Some(new_val)) if old_val.is_symlink() == new_val.is_symlink() => {}
        _ => mode_error = true,
    }
    PatchFileMeta {
        old_exists: true,
        new_exists: true,
        file_mode: None,
        old_mode,
        new_mode,
        mode_error,
    }
}

/// Format the canonical `diff --git` file header including create/delete modes and `/dev/null`.
///
/// Returns `None` when `path` is empty or authoritative mode metadata is missing or invalid.
pub(super) fn patch_file_header(
    path: &str,
    file_meta: PatchFileMeta,
    include_mode_change: bool,
) -> Option<String> {
    if path.is_empty() || !file_meta.can_emit_patch() {
        return None;
    }
    let old_path = format_git_patch_path("a", path);
    let new_path = format_git_patch_path("b", path);
    let mut header = format!("diff --git {old_path} {new_path}\n");
    if file_meta.is_new_file() {
        let mode = file_meta.file_mode?;
        push_fmt(
            &mut header,
            format_args!(
                "new file mode {}\n--- /dev/null\n+++ {new_path}\n",
                mode.as_octal_str()
            ),
        );
    } else if file_meta.is_deleted_file() {
        let mode = file_meta.file_mode?;
        push_fmt(
            &mut header,
            format_args!(
                "deleted file mode {}\n--- {old_path}\n+++ /dev/null\n",
                mode.as_octal_str()
            ),
        );
    } else {
        if include_mode_change && file_meta.has_valid_mode_change() {
            if let (Some(old_mode), Some(new_mode)) = (file_meta.old_mode, file_meta.new_mode) {
                push_fmt(
                    &mut header,
                    format_args!(
                        "old mode {}\nnew mode {}\n",
                        old_mode.as_octal_str(),
                        new_mode.as_octal_str()
                    ),
                );
            }
        }
        push_fmt(
            &mut header,
            format_args!("--- {old_path}\n+++ {new_path}\n"),
        );
    }
    Some(header)
}

/// Build an applyable hunk for creating or deleting an empty regular or executable file.
pub(super) fn build_empty_file_lifecycle_hunk(
    path: &str,
    file_meta: PatchFileMeta,
) -> Option<DiffHunk> {
    if path.is_empty() || !file_meta.can_emit_empty_lifecycle_patch() {
        return None;
    }
    let mode = file_meta.file_mode?.as_octal_str();
    let old_path = format_git_patch_path("a", path);
    let new_path = format_git_patch_path("b", path);
    let mode_line = if file_meta.is_new_file() {
        format!("new file mode {mode}")
    } else {
        format!("deleted file mode {mode}")
    };
    let unified_patch = format!("diff --git {old_path} {new_path}\n{mode_line}\n");
    Some(DiffHunk {
        header: mode_line,
        old_start: 0,
        old_lines: 0,
        new_start: 0,
        new_lines: 0,
        patch: unified_patch,
        rows: Vec::new(),
    })
}

/// Build an applyable hunk for an existing regular file whose executable bit changed without text
/// edits (`100644 <-> 100755`).
pub(super) fn build_mode_change_hunk(path: &str, file_meta: PatchFileMeta) -> Option<DiffHunk> {
    if path.is_empty() || !file_meta.has_valid_mode_change() {
        return None;
    }
    let old_mode = file_meta.old_mode?.as_octal_str();
    let new_mode = file_meta.new_mode?.as_octal_str();
    let old_path = format_git_patch_path("a", path);
    let new_path = format_git_patch_path("b", path);
    let header = format!("mode {old_mode} -> {new_mode}");
    let unified_patch =
        format!("diff --git {old_path} {new_path}\nold mode {old_mode}\nnew mode {new_mode}\n");
    Some(DiffHunk {
        header,
        old_start: 0,
        old_lines: 0,
        new_start: 0,
        new_lines: 0,
        patch: unified_patch,
        rows: Vec::new(),
    })
}

/// Append formatted arguments into an in-memory `String` buffer without panicking.
pub(super) fn push_fmt(buf: &mut String, args: fmt::Arguments<'_>) {
    if buf.write_fmt(args).is_err() {
        // Formatting into an in-memory String is infallible.
    }
}

const fn existence_from_kind(kind: GitFileKind) -> (bool, bool) {
    match kind {
        GitFileKind::Added | GitFileKind::Untracked => (false, true),
        GitFileKind::Deleted => (true, false),
        GitFileKind::Modified
        | GitFileKind::Renamed
        | GitFileKind::Conflicted
        | GitFileKind::Binary => (true, true),
    }
}

const fn existence_from_texts(old_text: &str, new_text: &str) -> (bool, bool) {
    if old_text.is_empty() && !new_text.is_empty() {
        (false, true)
    } else if !old_text.is_empty() && new_text.is_empty() {
        (true, false)
    } else {
        (true, true)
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

fn is_dev_null_header(raw_target: &str) -> bool {
    let target = raw_target.split('\t').next().unwrap_or(raw_target).trim();
    target == "/dev/null"
}
