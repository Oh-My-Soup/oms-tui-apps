//! Shared Ratatui viewer chrome, bounded scroll state, and headless rendering utilities.

use ratatui::{
    Frame, Terminal,
    backend::TestBackend,
    buffer::Buffer,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph},
};

use crate::{error::TuiAppError, sanitize::sanitize_single_line};

/// Bounded scroll and tail-following state shared across fullscreen diagnostic viewers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollState {
    offset: usize,
    follow_tail: bool,
    last_viewport_height: usize,
}

impl Default for ScrollState {
    fn default() -> Self {
        Self::new(false)
    }
}

impl ScrollState {
    /// Construct a new scroll state with optional tail following.
    pub const fn new(follow_tail: bool) -> Self {
        Self {
            offset: 0,
            follow_tail,
            last_viewport_height: 1,
        }
    }

    /// Current top row index.
    pub const fn offset(self) -> usize {
        self.offset
    }

    /// Whether the viewport automatically tracks the newest lines.
    pub const fn is_following_tail(self) -> bool {
        self.follow_tail
    }

    /// Last observed body viewport height (at least `1`).
    pub const fn viewport_height(self) -> usize {
        self.last_viewport_height
    }

    /// Enable or disable tail following.
    pub fn set_follow_tail(&mut self, follow: bool) {
        self.follow_tail = follow;
    }

    /// Scroll vertically by a signed row delta (disables tail following).
    pub fn scroll_by(&mut self, delta: isize, total_lines: usize) {
        self.follow_tail = false;
        let next = if delta < 0 {
            self.offset.saturating_sub(delta.unsigned_abs())
        } else {
            self.offset.saturating_add(delta.unsigned_abs())
        };
        self.offset = clamp_scroll_offset(next, total_lines, self.last_viewport_height);
    }

    /// Jump directly to the first row and disable tail following.
    pub fn jump_top(&mut self) {
        self.follow_tail = false;
        self.offset = 0;
    }

    /// Jump to the end of the body and optionally re-enable tail following.
    pub fn jump_bottom(&mut self, total_lines: usize, enable_follow: bool) {
        self.follow_tail = enable_follow;
        self.offset = max_scroll_offset(total_lines, self.last_viewport_height);
    }

    /// Resolve and clamp the scroll offset for a render pass with `total_lines` and `viewport_height`.
    pub fn resolve_for_render(&mut self, total_lines: usize, viewport_height: usize) -> usize {
        let height = viewport_height.max(1);
        self.last_viewport_height = height;
        let max_top = max_scroll_offset(total_lines, height);
        self.offset = if self.follow_tail {
            max_top
        } else {
            self.offset.min(max_top)
        };
        self.offset
    }

    /// Ensure row `target_row` is visible inside the viewport.
    pub fn ensure_visible(&mut self, target_row: usize, total_lines: usize) {
        let height = self.last_viewport_height.max(1);
        if target_row < self.offset {
            self.offset = target_row;
        } else if target_row >= self.offset.saturating_add(height) {
            self.offset = target_row.saturating_add(1).saturating_sub(height);
        }
        self.offset = clamp_scroll_offset(self.offset, total_lines, height);
    }
}

/// Compute the maximum valid top-row offset for `total_lines` inside `viewport_height`.
pub const fn max_scroll_offset(total_lines: usize, viewport_height: usize) -> usize {
    total_lines.saturating_sub(viewport_height)
}

/// Clamp `offset` to the valid scroll range for `total_lines` and `viewport_height`.
pub const fn clamp_scroll_offset(
    offset: usize,
    total_lines: usize,
    viewport_height: usize,
) -> usize {
    let max_top = max_scroll_offset(total_lines, viewport_height);
    if offset > max_top { max_top } else { offset }
}

/// Render a framed fullscreen viewer with header, scrollable body, and footer.
///
/// Gracefully degrades on very small terminal areas without panicking (`CS-35`).
pub fn render_viewer_chrome(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    header_lines: &[Line<'_>],
    body_lines: &[Line<'_>],
    scroll: &mut ScrollState,
    footer_lines: &[Line<'_>],
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let safe_title = sanitize_single_line(title);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {safe_title} "))
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let header_height = u16::try_from(header_lines.len())
        .unwrap_or(u16::MAX)
        .min(inner.height);
    let remaining_after_header = inner.height.saturating_sub(header_height);
    let footer_height = u16::try_from(footer_lines.len())
        .unwrap_or(u16::MAX)
        .min(remaining_after_header);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(0),
            Constraint::Length(footer_height),
        ])
        .split(inner);

    if let Some(&header_area) = chunks.first() {
        if header_area.height > 0 {
            let header = Paragraph::new(header_lines.to_vec())
                .style(Style::default().add_modifier(Modifier::BOLD));
            frame.render_widget(header, header_area);
        }
    }

    if let Some(&body_area) = chunks.get(1) {
        let viewport_height = usize::from(body_area.height).max(1);
        let top = scroll.resolve_for_render(body_lines.len(), viewport_height);
        if body_area.height > 0 {
            let end = top.saturating_add(viewport_height).min(body_lines.len());
            let visible = body_lines.get(top..end).unwrap_or(&[]).to_vec();
            let body = Paragraph::new(visible);
            frame.render_widget(body, body_area);
        }
    }

    if let Some(&footer_area) = chunks.get(2) {
        if footer_area.height > 0 {
            let footer =
                Paragraph::new(footer_lines.to_vec()).style(Style::default().fg(Color::DarkGray));
            frame.render_widget(footer, footer_area);
        }
    }
}

/// Convert a Ratatui [`Buffer`] into a deterministic newline-delimited string for assertions.
pub fn buffer_to_string(buffer: &Buffer) -> String {
    let area = buffer.area;
    let mut lines = Vec::with_capacity(usize::from(area.height));
    for row in area.top()..area.bottom() {
        let mut line = String::with_capacity(usize::from(area.width));
        for col in area.left()..area.right() {
            if let Some(cell) = buffer.cell((col, row)) {
                line.push_str(cell.symbol());
            }
        }
        lines.push(line.trim_end().to_owned());
    }
    lines.join("\n")
}

/// Render any Ratatui draw closure onto a headless [`TestBackend`] and return the buffer text.
pub fn render_to_test_string(
    width: u16,
    height: u16,
    draw_fn: impl FnOnce(&mut Frame<'_>),
) -> Result<String, TuiAppError> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend)?;
    terminal.draw(draw_fn)?;
    Ok(buffer_to_string(terminal.backend().buffer()))
}
