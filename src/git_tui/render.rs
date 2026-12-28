//! Ratatui rendering for the split-pane Git review application (`git_tui`).

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

use crate::{
    git_tui::{
        app::GitTuiApp,
        diff_pane::DiffPaneContent,
        types::{
            ChangedFile, DiffRow, DiffRowKind, DiffViewMode, GitChangeArea, GitFocusPane,
            GitSidebarEditField,
        },
    },
    input::NoticeTone,
    sanitize::truncate_to_width,
};

/// Width threshold below which the diff and sidebar stack vertically instead of side-by-side.
const NARROW_STACK_WIDTH: u16 = 64;

/// Render the split-pane [`GitTuiApp`] onto a Ratatui [`Frame`].
pub(super) fn render_git_tui(app: &mut GitTuiApp, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    if let Some(&header_area) = outer.first() {
        render_header(app, frame, header_area);
    }

    if let Some(&body_area) = outer.get(1) {
        if body_area.width < NARROW_STACK_WIDTH {
            let stacked = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
                .split(body_area);
            if let Some(&top) = stacked.first() {
                render_sidebar(app, frame, top);
            }
            if let Some(&bottom) = stacked.get(1) {
                render_diff_pane(app, frame, bottom);
            }
        } else {
            let sidebar_width = (body_area.width / 3).clamp(24, 44);
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(sidebar_width), Constraint::Min(10)])
                .split(body_area);
            if let Some(&left) = split.first() {
                render_sidebar(app, frame, left);
            }
            if let Some(&right) = split.get(1) {
                render_diff_pane(app, frame, right);
            }
        }
    }

    if let Some(&footer_area) = outer.get(2) {
        render_footer(frame, footer_area);
    }

    if app.help_open() && area.width >= 20 && area.height >= 8 {
        render_help_overlay(frame, area);
    }
}

fn render_header(app: &GitTuiApp, frame: &mut Frame<'_>, area: Rect) {
    let branch = app.snapshot().branch.as_deref().unwrap_or("HEAD");
    let file_label = app
        .selected_file()
        .map_or("clean", |file| file.path.as_str());
    let status_part = app
        .status()
        .map_or_else(String::new, |banner| format!(" | {}", banner.text));
    let line_text = format!(
        "oms git [{branch}] {file_label} (+{} -{}) [{} | {}]{status_part}",
        app.diff_pane().additions(),
        app.diff_pane().deletions(),
        app.diff_pane().mode().label(),
        app.diff_pane().whitespace().label(),
    );
    let safe = truncate_to_width(&line_text, usize::from(area.width));
    let style = match app.status().map(|banner| banner.tone) {
        Some(NoticeTone::Error) => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        Some(NoticeTone::Warning) => Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
        Some(NoticeTone::Success) => Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
        _ => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    };
    frame.render_widget(Paragraph::new(Line::from(Span::styled(safe, style))), area);
}

fn render_sidebar(app: &GitTuiApp, frame: &mut Frame<'_>, area: Rect) {
    let border_color = if app.focus() == GitFocusPane::Sidebar {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Changes ")
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let max_w = usize::from(inner.width);
    let selected_idx = app.selected_file_index();
    let snapshot = app.snapshot();
    let mut lines = Vec::new();
    let mut cursor_idx = 0usize;

    if snapshot.is_clean() {
        if let Some(head) = &snapshot.head_commit {
            lines.push(Line::from(Span::styled(
                truncate_to_width(&format!("HEAD {} {}", head.sha, head.subject), max_w),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            )));
            for file in &head.files {
                let selected = cursor_idx == selected_idx;
                lines.push(format_sidebar_file(file, selected, max_w));
                cursor_idx = cursor_idx.saturating_add(1);
            }
        } else {
            lines.push(Line::from(Span::styled(
                "Clean working tree",
                Style::default().fg(Color::DarkGray),
            )));
        }
    } else {
        lines.push(Line::from(Span::styled(
            format!("Unstaged ({})", snapshot.unstaged.len()),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )));
        for file in &snapshot.unstaged {
            let selected = cursor_idx == selected_idx;
            lines.push(format_sidebar_file(file, selected, max_w));
            cursor_idx = cursor_idx.saturating_add(1);
        }
        lines.push(Line::from(Span::styled(
            format!("Staged ({})", snapshot.staged.len()),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )));
        for file in &snapshot.staged {
            let selected = cursor_idx == selected_idx;
            lines.push(format_sidebar_file(file, selected, max_w));
            cursor_idx = cursor_idx.saturating_add(1);
        }

        lines.push(Line::from(""));
        let ai_active = app.edit_field() == GitSidebarEditField::AiStagePrompt;
        let ai_label = if ai_active {
            format!("AI stage> {}_", app.ai_prompt())
        } else {
            "AI stage (a): filter hunks".to_owned()
        };
        lines.push(Line::from(Span::styled(
            truncate_to_width(&ai_label, max_w),
            Style::default().fg(if ai_active {
                Color::Magenta
            } else {
                Color::DarkGray
            }),
        )));

        let sum_active = app.edit_field() == GitSidebarEditField::CommitSummary;
        let amend_tag = if app.amend() { " [amend]" } else { "" };
        let sum_label = if sum_active {
            format!("Commit{amend_tag}> {}_", app.commit_summary())
        } else if app.commit_summary().is_empty() {
            format!("Commit{amend_tag} (c): <summary>")
        } else {
            format!("Commit{amend_tag}: {}", app.commit_summary())
        };
        lines.push(Line::from(Span::styled(
            truncate_to_width(&sum_label, max_w),
            Style::default().fg(if sum_active {
                Color::Cyan
            } else {
                Color::White
            }),
        )));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_diff_pane(app: &mut GitTuiApp, frame: &mut Frame<'_>, area: Rect) {
    let border_color = if app.focus() == GitFocusPane::Diff {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let title = match app.diff_pane().file_path() {
        Some(path) => format!(" {} ({}) ", path, app.diff_pane().mode().label()),
        None => format!(" Diff ({}) ", app.diff_pane().mode().label()),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(truncate_to_width(
            &title,
            usize::from(area.width).saturating_sub(2),
        ))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let max_w = usize::from(inner.width);
    let lines: Vec<Line<'static>> = match app.diff_pane().content_state() {
        DiffPaneContent::Empty(msg) => vec![Line::from(Span::styled(
            truncate_to_width(msg, max_w),
            Style::default().fg(Color::DarkGray),
        ))],
        DiffPaneContent::Binary { path, summary } => vec![
            Line::from(Span::styled(
                truncate_to_width(&format!("Binary file: {path}"), max_w),
                Style::default().fg(Color::Yellow),
            )),
            Line::from(truncate_to_width(summary, max_w)),
        ],
        DiffPaneContent::Ready => build_diff_lines(app, max_w),
    };

    let viewport_h = usize::from(inner.height).max(1);
    let top = app
        .diff_pane_mut()
        .scroll_mut()
        .resolve_for_render(lines.len(), viewport_h);
    let end = top.saturating_add(viewport_h).min(lines.len());
    let visible = lines.get(top..end).unwrap_or(&[]).to_vec();
    frame.render_widget(Paragraph::new(visible), inner);
}

fn build_diff_lines(app: &GitTuiApp, max_width: usize) -> Vec<Line<'static>> {
    let pane = app.diff_pane();
    let selection = pane.selection();
    match pane.mode() {
        DiffViewMode::File => pane
            .file_lines()
            .iter()
            .enumerate()
            .map(|(idx, text)| {
                let row_str = format!("{:>4}  {text}", idx.saturating_add(1));
                Line::from(truncate_to_width(&row_str, max_width))
            })
            .collect(),
        DiffViewMode::Hunk => {
            let mut out = Vec::new();
            for (hunk_idx, hunk) in pane.hunks().iter().enumerate() {
                let focused = hunk_idx == pane.selected_hunk_index();
                let marker = if focused { ">" } else { " " };
                out.push(Line::from(Span::styled(
                    truncate_to_width(&format!("{marker} {}", hunk.header), max_width),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )));
                for row in &hunk.rows {
                    out.push(render_inline_diff_row(row, false, max_width));
                }
                out.push(Line::from(""));
            }
            if out.is_empty() {
                out.push(Line::from("No hunks"));
            }
            out
        }
        DiffViewMode::Inline => pane
            .rows()
            .iter()
            .enumerate()
            .map(|(idx, row)| {
                let in_sel = selection.is_some_and(|(from, to, _)| idx >= from && idx <= to);
                render_inline_diff_row(row, in_sel, max_width)
            })
            .collect(),
        DiffViewMode::Split => {
            let col_w = max_width.saturating_sub(3) / 2;
            pane.rows()
                .iter()
                .enumerate()
                .map(|(idx, row)| {
                    let in_sel = selection.is_some_and(|(from, to, _)| idx >= from && idx <= to);
                    let old_num = row
                        .old_line
                        .map_or_else(|| "   ".to_owned(), |num| format!("{num:>3}"));
                    let new_num = row
                        .new_line
                        .map_or_else(|| "   ".to_owned(), |num| format!("{num:>3}"));
                    let left_cell =
                        truncate_to_width(&format!("{old_num} {}", row.old_text), col_w);
                    let right_cell =
                        truncate_to_width(&format!("{new_num} {}", row.new_text), col_w);
                    let padded_left = format!("{left_cell:<col_w$}");
                    let style = row_style(row.kind, in_sel);
                    Line::from(Span::styled(
                        truncate_to_width(&format!("{padded_left} | {right_cell}"), max_width),
                        style,
                    ))
                })
                .collect()
        }
    }
}

fn render_footer(frame: &mut Frame<'_>, area: Rect) {
    let hints = "Tab pane | s/Space stage | x discard | v/1-4 view | b ws | w wrap | a AI stage | c commit | ? help | q quit";
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_to_width(hints, usize::from(area.width)),
            Style::default().fg(Color::DarkGray),
        ))),
        area,
    );
}

fn format_sidebar_file(file: &ChangedFile, selected: bool, max_width: usize) -> Line<'static> {
    let prefix = if selected { "> " } else { "  " };
    let text = format!(
        "{prefix}{} {} (+{}/-{})",
        file.kind.badge(),
        file.path,
        file.additions,
        file.deletions
    );
    let style = if selected {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        match file.area {
            GitChangeArea::Staged => Style::default().fg(Color::Green),
            GitChangeArea::Unstaged => Style::default().fg(Color::Yellow),
            GitChangeArea::Commit => Style::default().fg(Color::White),
        }
    };
    Line::from(Span::styled(truncate_to_width(&text, max_width), style))
}

fn render_inline_diff_row(row: &DiffRow, selected: bool, max_width: usize) -> Line<'static> {
    let (prefix, text) = match row.kind {
        DiffRowKind::Add => ('+', row.new_text.as_str()),
        DiffRowKind::Delete => ('-', row.old_text.as_str()),
        DiffRowKind::Change => ('~', row.new_text.as_str()),
        DiffRowKind::Context => (' ', row.old_text.as_str()),
    };
    let rendered = format!("{prefix} {text}");
    Line::from(Span::styled(
        truncate_to_width(&rendered, max_width),
        row_style(row.kind, selected),
    ))
}

fn row_style(kind: DiffRowKind, selected: bool) -> Style {
    let base = match kind {
        DiffRowKind::Add => Style::default().fg(Color::Green),
        DiffRowKind::Delete => Style::default().fg(Color::Red),
        DiffRowKind::Change => Style::default().fg(Color::Yellow),
        DiffRowKind::Context => Style::default().fg(Color::White),
    };
    if selected {
        base.add_modifier(Modifier::REVERSED)
    } else {
        base
    }
}

fn render_help_overlay(frame: &mut Frame<'_>, area: Rect) {
    let width = area.width.min(60);
    let height = area.height.min(12);
    let x = area.x.saturating_add(area.width.saturating_sub(width) / 2);
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(height) / 2);
    let popup = Rect::new(x, y, width, height);
    frame.render_widget(Clear, popup);
    let help_lines = vec![
        Line::from("Tab / Shift+Tab : Switch sidebar / diff focus"),
        Line::from("j/k or Arrows   : Move selection (Shift extends)"),
        Line::from("s / Space       : Stage or unstage file / hunk"),
        Line::from("x / Delete      : Discard (press twice to confirm)"),
        Line::from("v / 1-4         : Switch File / Split / Inline / Hunk"),
        Line::from("b / w           : Cycle whitespace / toggle wrap"),
        Line::from("a / c / A       : AI stage / commit / toggle amend"),
        Line::from("Esc / q         : Close help or quit"),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Git TUI Shortcuts ")
        .border_style(Style::default().fg(Color::Yellow));
    frame.render_widget(Paragraph::new(help_lines).block(block), popup);
}
