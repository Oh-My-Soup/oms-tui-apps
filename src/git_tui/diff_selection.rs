//! Line-selection unified patch builder with surrounding context anchoring (`git_tui`).

use crate::git_tui::{
    diff_meta::{PatchFileMeta, patch_file_header, push_fmt},
    types::{DiffRow, DiffRowKind},
};

const NO_NEWLINE_MARKER: &str = "\\ No newline at end of file\n";

#[derive(Clone, Copy)]
struct ContextAnchor<'a> {
    line_num: usize,
    raw: &'a str,
    no_newline: bool,
}

/// Build an applyable unified patch for an explicit row selection within a single hunk.
///
/// Anchors selections on existing files (and partial selections on new/deleted files) with
/// surrounding context from the target file so standard `git apply` (forward and `--reverse`,
/// without `--unidiff-zero`) applies cleanly and never receives invalid line-zero headers on
/// non-empty files.
pub(super) fn build_selection_patch(
    path: &str,
    file_meta: PatchFileMeta,
    rows: &[DiffRow],
    hunk_ranges: &[(usize, usize)],
    from_row: usize,
    to_row: usize,
    reverse: bool,
) -> Option<String> {
    if path.is_empty() || !file_meta.can_emit_patch() || from_row > to_row || to_row >= rows.len() {
        return None;
    }
    let (hunk_start, hunk_end) = if hunk_ranges.is_empty() {
        (0, rows.len())
    } else {
        hunk_ranges
            .iter()
            .copied()
            .find(|&(start, end)| from_row >= start && to_row < end)?
    };
    let hunk_rows = rows.get(hunk_start..hunk_end)?;
    let rel_from = from_row.checked_sub(hunk_start)?;
    let rel_to = to_row.checked_sub(hunk_start)?;
    let slice = hunk_rows.get(rel_from..=rel_to)?;
    let has_change = slice.iter().any(|row| row.kind != DiffRowKind::Context);
    if !has_change {
        return None;
    }

    let covers_whole_file = from_row == 0 && to_row.saturating_add(1) == rows.len();
    let single_hunk = hunk_ranges.len() <= 1;
    if file_meta.is_symlink() && (!covers_whole_file || !single_hunk) {
        return None;
    }

    if file_meta.is_new_file() {
        return build_new_file_selection_patch(
            path,
            file_meta,
            hunk_rows,
            rel_from,
            rel_to,
            covers_whole_file,
            reverse,
        );
    }

    if file_meta.is_deleted_file() {
        return build_deleted_file_selection_patch(
            path,
            file_meta,
            hunk_rows,
            rel_from,
            rel_to,
            covers_whole_file,
            reverse,
        );
    }

    build_existing_file_selection_patch(path, hunk_rows, rel_from, rel_to, single_hunk, reverse)
}

fn build_new_file_selection_patch(
    path: &str,
    file_meta: PatchFileMeta,
    hunk_rows: &[DiffRow],
    rel_from: usize,
    rel_to: usize,
    covers_whole_file: bool,
    reverse: bool,
) -> Option<String> {
    let slice = hunk_rows.get(rel_from..=rel_to)?;
    let mut new_count = 0usize;
    let mut body = String::new();
    let mut last_added_no_nl = false;
    for row in slice {
        if matches!(row.kind, DiffRowKind::Add | DiffRowKind::Change) {
            new_count = new_count.saturating_add(1);
            body.push('+');
            body.push_str(&row.new_raw);
            body.push('\n');
            last_added_no_nl = row.new_no_newline;
        }
    }
    if new_count == 0 {
        return None;
    }

    if !reverse || covers_whole_file {
        if last_added_no_nl {
            body.push_str(NO_NEWLINE_MARKER);
        }
        let mut unified_patch = patch_file_header(path, file_meta, false)?;
        push_fmt(
            &mut unified_patch,
            format_args!("@@ -0,0 +1,{new_count} @@\n"),
        );
        unified_patch.push_str(&body);
        return Some(unified_patch);
    }

    // Partial reverse (unstage/discard) on a new file that already exists in the index or working
    // tree: include both preceding and following lines when present so `git apply` locates middle
    // selections without anchoring to EOF.
    let before_anchor = hunk_rows
        .get(..rel_from)
        .and_then(|before| before.iter().rev().find(|row| row.new_line.is_some()))
        .map(|row| ContextAnchor {
            line_num: row.new_line.unwrap_or(1).max(1),
            raw: row.new_raw.as_str(),
            no_newline: row.new_no_newline,
        });
    let after_anchor = hunk_rows
        .get(rel_to.saturating_add(1)..)
        .and_then(|after| after.iter().find(|row| row.new_line.is_some()))
        .map(|row| ContextAnchor {
            line_num: row.new_line.unwrap_or(1).max(1),
            raw: row.new_raw.as_str(),
            no_newline: row.new_no_newline,
        });

    if before_anchor.is_none() && after_anchor.is_none() {
        if last_added_no_nl {
            body.push_str(NO_NEWLINE_MARKER);
        }
        let mut unified_patch = patch_file_header(path, file_meta, false)?;
        push_fmt(
            &mut unified_patch,
            format_args!("@@ -0,0 +1,{new_count} @@\n"),
        );
        unified_patch.push_str(&body);
        return Some(unified_patch);
    }

    let start_line = before_anchor.map_or(1, |ctx| ctx.line_num);
    let context_count =
        usize::from(before_anchor.is_some()).saturating_add(usize::from(after_anchor.is_some()));
    let total_new = new_count.saturating_add(context_count);

    let mut unified_patch = patch_file_header(path, PatchFileMeta::existing(), false)?;
    push_fmt(
        &mut unified_patch,
        format_args!("@@ -{start_line},{context_count} +{start_line},{total_new} @@\n"),
    );
    if let Some(ctx) = before_anchor {
        unified_patch.push(' ');
        unified_patch.push_str(ctx.raw);
        unified_patch.push('\n');
    }
    unified_patch.push_str(&body);
    if let Some(ctx) = after_anchor {
        unified_patch.push(' ');
        unified_patch.push_str(ctx.raw);
        unified_patch.push('\n');
        if ctx.no_newline {
            unified_patch.push_str(NO_NEWLINE_MARKER);
        }
    } else if last_added_no_nl {
        unified_patch.push_str(NO_NEWLINE_MARKER);
    }
    Some(unified_patch)
}

fn build_deleted_file_selection_patch(
    path: &str,
    file_meta: PatchFileMeta,
    hunk_rows: &[DiffRow],
    rel_from: usize,
    rel_to: usize,
    covers_whole_file: bool,
    reverse: bool,
) -> Option<String> {
    let slice = hunk_rows.get(rel_from..=rel_to)?;
    let mut old_count = 0usize;
    let mut body = String::new();
    let mut last_deleted_no_nl = false;
    for row in slice {
        if matches!(row.kind, DiffRowKind::Delete | DiffRowKind::Change) {
            old_count = old_count.saturating_add(1);
            body.push('-');
            body.push_str(&row.old_raw);
            body.push('\n');
            last_deleted_no_nl = row.old_no_newline;
        }
    }
    if old_count == 0 {
        return None;
    }

    if reverse || covers_whole_file {
        if last_deleted_no_nl {
            body.push_str(NO_NEWLINE_MARKER);
        }
        let mut unified_patch = patch_file_header(path, file_meta, false)?;
        push_fmt(
            &mut unified_patch,
            format_args!("@@ -1,{old_count} +0,0 @@\n"),
        );
        unified_patch.push_str(&body);
        return Some(unified_patch);
    }

    // Partial forward stage of a deleted file: the file still exists in the index, so include both
    // preceding and following lines when present so `git apply` locates middle selections cleanly.
    let before_anchor = hunk_rows
        .get(..rel_from)
        .and_then(|before| before.iter().rev().find(|row| row.old_line.is_some()))
        .map(|row| ContextAnchor {
            line_num: row.old_line.unwrap_or(1).max(1),
            raw: row.old_raw.as_str(),
            no_newline: row.old_no_newline,
        });
    let after_anchor = hunk_rows
        .get(rel_to.saturating_add(1)..)
        .and_then(|after| after.iter().find(|row| row.old_line.is_some()))
        .map(|row| ContextAnchor {
            line_num: row.old_line.unwrap_or(1).max(1),
            raw: row.old_raw.as_str(),
            no_newline: row.old_no_newline,
        });

    if before_anchor.is_none() && after_anchor.is_none() {
        if last_deleted_no_nl {
            body.push_str(NO_NEWLINE_MARKER);
        }
        let mut unified_patch = patch_file_header(path, file_meta, false)?;
        push_fmt(
            &mut unified_patch,
            format_args!("@@ -1,{old_count} +0,0 @@\n"),
        );
        unified_patch.push_str(&body);
        return Some(unified_patch);
    }

    let start_line = before_anchor.map_or(1, |ctx| ctx.line_num);
    let context_count =
        usize::from(before_anchor.is_some()).saturating_add(usize::from(after_anchor.is_some()));
    let total_old = old_count.saturating_add(context_count);

    let mut unified_patch = patch_file_header(path, PatchFileMeta::existing(), false)?;
    push_fmt(
        &mut unified_patch,
        format_args!("@@ -{start_line},{total_old} +{start_line},{context_count} @@\n"),
    );
    if let Some(ctx) = before_anchor {
        unified_patch.push(' ');
        unified_patch.push_str(ctx.raw);
        unified_patch.push('\n');
    }
    unified_patch.push_str(&body);
    if let Some(ctx) = after_anchor {
        unified_patch.push(' ');
        unified_patch.push_str(ctx.raw);
        unified_patch.push('\n');
        if ctx.no_newline {
            unified_patch.push_str(NO_NEWLINE_MARKER);
        }
    } else if last_deleted_no_nl {
        unified_patch.push_str(NO_NEWLINE_MARKER);
    }
    Some(unified_patch)
}

fn build_existing_file_selection_patch(
    path: &str,
    hunk_rows: &[DiffRow],
    rel_from: usize,
    rel_to: usize,
    single_hunk: bool,
    reverse: bool,
) -> Option<String> {
    let slice = hunk_rows.get(rel_from..=rel_to)?;
    let before = hunk_rows.get(..rel_from).unwrap_or(&[]);
    let after = hunk_rows.get(rel_to.saturating_add(1)..).unwrap_or(&[]);

    let need_leading = slice
        .first()
        .is_some_and(|row| row.kind != DiffRowKind::Context);
    let need_trailing = slice
        .last()
        .is_some_and(|row| row.kind != DiffRowKind::Context);

    let leading_ctx = if need_leading {
        find_preceding_target_anchor(before, reverse)
    } else {
        None
    };
    let trailing_ctx = if need_trailing {
        find_following_target_anchor(after, reverse)
    } else {
        None
    };

    let mut old_count = 0usize;
    let mut new_count = 0usize;
    let mut body = String::new();
    let mut deferred_reverse_no_nl_ctx: Option<&str> = None;

    if let Some(ctx) = leading_ctx {
        old_count = old_count.saturating_add(1);
        new_count = new_count.saturating_add(1);
        if ctx.no_newline && !reverse {
            // Appending lines after a target EOF line that lacked a trailing newline requires
            // replacing that line so it gains a newline before the inserted lines.
            body.push('-');
            body.push_str(ctx.raw);
            body.push('\n');
            body.push_str(NO_NEWLINE_MARKER);
            body.push('+');
            body.push_str(ctx.raw);
            body.push('\n');
        } else if ctx.no_newline && reverse {
            // Restoring deleted lines after a new-side EOF line that lacked a trailing newline
            // emits `-ctx` before the deleted rows and `+ctx\n\ No newline...` after them.
            body.push('-');
            body.push_str(ctx.raw);
            body.push('\n');
            deferred_reverse_no_nl_ctx = Some(ctx.raw);
        } else {
            body.push(' ');
            body.push_str(ctx.raw);
            body.push('\n');
        }
    }

    for row in slice {
        match row.kind {
            DiffRowKind::Context => {
                old_count = old_count.saturating_add(1);
                new_count = new_count.saturating_add(1);
                if row.old_no_newline == row.new_no_newline {
                    body.push(' ');
                    body.push_str(&row.old_raw);
                    body.push('\n');
                    if row.old_no_newline {
                        body.push_str(NO_NEWLINE_MARKER);
                    }
                } else {
                    body.push('-');
                    body.push_str(&row.old_raw);
                    body.push('\n');
                    if row.old_no_newline {
                        body.push_str(NO_NEWLINE_MARKER);
                    }
                    body.push('+');
                    body.push_str(&row.new_raw);
                    body.push('\n');
                    if row.new_no_newline {
                        body.push_str(NO_NEWLINE_MARKER);
                    }
                }
            }
            DiffRowKind::Delete => {
                old_count = old_count.saturating_add(1);
                body.push('-');
                body.push_str(&row.old_raw);
                body.push('\n');
                if row.old_no_newline {
                    body.push_str(NO_NEWLINE_MARKER);
                }
            }
            DiffRowKind::Add => {
                new_count = new_count.saturating_add(1);
                body.push('+');
                body.push_str(&row.new_raw);
                body.push('\n');
                if row.new_no_newline {
                    body.push_str(NO_NEWLINE_MARKER);
                }
            }
            DiffRowKind::Change => {
                old_count = old_count.saturating_add(1);
                new_count = new_count.saturating_add(1);
                body.push('-');
                body.push_str(&row.old_raw);
                body.push('\n');
                if row.old_no_newline {
                    body.push_str(NO_NEWLINE_MARKER);
                }
                body.push('+');
                body.push_str(&row.new_raw);
                body.push('\n');
                if row.new_no_newline {
                    body.push_str(NO_NEWLINE_MARKER);
                }
            }
        }
    }

    if let Some(raw) = deferred_reverse_no_nl_ctx {
        body.push('+');
        body.push_str(raw);
        body.push('\n');
        body.push_str(NO_NEWLINE_MARKER);
    }

    if let Some(ctx) = trailing_ctx {
        old_count = old_count.saturating_add(1);
        new_count = new_count.saturating_add(1);
        body.push(' ');
        body.push_str(ctx.raw);
        body.push('\n');
        if ctx.no_newline {
            body.push_str(NO_NEWLINE_MARKER);
        }
    }

    let (old_start, new_start) = resolve_existing_hunk_starts(HunkStartContext {
        hunk_rows,
        before,
        slice,
        after,
        leading_ctx,
        trailing_ctx,
        old_count,
        new_count,
        single_hunk,
        reverse,
    })?;

    let mut selection_patch = patch_file_header(path, PatchFileMeta::existing(), false)?;
    push_fmt(
        &mut selection_patch,
        format_args!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"),
    );
    selection_patch.push_str(&body);
    Some(selection_patch)
}

#[derive(Clone, Copy)]
struct HunkStartContext<'a> {
    hunk_rows: &'a [DiffRow],
    before: &'a [DiffRow],
    slice: &'a [DiffRow],
    after: &'a [DiffRow],
    leading_ctx: Option<ContextAnchor<'a>>,
    trailing_ctx: Option<ContextAnchor<'a>>,
    old_count: usize,
    new_count: usize,
    single_hunk: bool,
    reverse: bool,
}

fn resolve_existing_hunk_starts(ctx: HunkStartContext<'_>) -> Option<(usize, usize)> {
    if ctx.old_count > 0 && ctx.new_count > 0 {
        let target_start = if ctx.reverse {
            ctx.leading_ctx
                .map(|anchor| anchor.line_num)
                .or_else(|| {
                    ctx.slice
                        .iter()
                        .find_map(|row| row.new_line)
                        .filter(|&line_num| line_num > 0)
                })
                .or_else(|| ctx.trailing_ctx.map(|anchor| anchor.line_num))?
        } else {
            ctx.leading_ctx
                .map(|anchor| anchor.line_num)
                .or_else(|| {
                    ctx.slice
                        .iter()
                        .find_map(|row| row.old_line)
                        .filter(|&line_num| line_num > 0)
                })
                .or_else(|| ctx.trailing_ctx.map(|anchor| anchor.line_num))?
        };
        return Some((target_start, target_start));
    }

    if !ctx.single_hunk {
        return None;
    }

    if ctx.old_count == 0 && ctx.new_count > 0 {
        if !ctx.reverse {
            let old_file_is_empty = ctx
                .hunk_rows
                .iter()
                .all(|row| row.old_line.is_none_or(|line_num| line_num == 0));
            return old_file_is_empty.then_some((0, 1));
        }
        let first_new = ctx
            .slice
            .iter()
            .find_map(|row| row.new_line)
            .filter(|&line_num| line_num > 0);
        let no_other_new_lines = ctx
            .before
            .iter()
            .chain(ctx.after.iter())
            .all(|row| row.new_line.is_none_or(|line_num| line_num == 0));
        return (first_new == Some(1) && no_other_new_lines).then_some((0, 1));
    }

    if ctx.old_count > 0 && ctx.new_count == 0 {
        if !ctx.reverse {
            let first_old = ctx
                .slice
                .iter()
                .find_map(|row| row.old_line)
                .filter(|&line_num| line_num > 0);
            let no_other_old_lines = ctx
                .before
                .iter()
                .chain(ctx.after.iter())
                .all(|row| row.old_line.is_none_or(|line_num| line_num == 0));
            return (first_old == Some(1) && no_other_old_lines).then_some((1, 0));
        }
        let new_file_is_empty = ctx
            .hunk_rows
            .iter()
            .all(|row| row.new_line.is_none_or(|line_num| line_num == 0));
        return new_file_is_empty.then_some((1, 0));
    }

    None
}

fn find_preceding_target_anchor(before: &[DiffRow], reverse: bool) -> Option<ContextAnchor<'_>> {
    if reverse {
        before
            .iter()
            .rev()
            .find(|row| row.new_line.is_some_and(|line_num| line_num > 0))
            .map(|row| ContextAnchor {
                line_num: row.new_line.unwrap_or(1),
                raw: row.new_raw.as_str(),
                no_newline: row.new_no_newline,
            })
    } else {
        before
            .iter()
            .rev()
            .find(|row| row.old_line.is_some_and(|line_num| line_num > 0))
            .map(|row| ContextAnchor {
                line_num: row.old_line.unwrap_or(1),
                raw: row.old_raw.as_str(),
                no_newline: row.old_no_newline,
            })
    }
}

fn find_following_target_anchor(after: &[DiffRow], reverse: bool) -> Option<ContextAnchor<'_>> {
    if reverse {
        after
            .iter()
            .find(|row| row.new_line.is_some_and(|line_num| line_num > 0))
            .map(|row| ContextAnchor {
                line_num: row.new_line.unwrap_or(1),
                raw: row.new_raw.as_str(),
                no_newline: row.new_no_newline,
            })
    } else {
        after
            .iter()
            .find(|row| row.old_line.is_some_and(|line_num| line_num > 0))
            .map(|row| ContextAnchor {
                line_num: row.old_line.unwrap_or(1),
                raw: row.old_raw.as_str(),
                no_newline: row.old_no_newline,
            })
    }
}
