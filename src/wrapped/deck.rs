//! Interactive fullscreen `/wrapped` card deck Ratatui application (`WrappedDeckApp`).

use std::{collections::BTreeSet, sync::Arc};

use oms_sdk::{Clock, SystemClock};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use crate::{
    error::TuiAppError,
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard, NoticeTone, StatusBanner},
    sanitize::{sanitize_single_line, truncate_to_width, wrap_to_width},
    wrapped::{
        metrics::{
            MAX_WRAPPED_CARDS, WrappedCard, WrappedCategory, WrappedMetrics, WrappedVisual,
            build_wrapped_cards,
        },
        svg::render_wrapped_card_svg,
    },
};

/// Fullscreen interactive `/wrapped` slide deck application (`WrappedDeckApp`).
pub struct WrappedDeckApp {
    clock: Arc<dyn Clock>,
    guard: AuxiliarySurfaceGuard,
    cards: Vec<WrappedCard>,
    index: usize,
    paused: bool,
    muted: bool,
    starred_ids: BTreeSet<String>,
    notice: Option<StatusBanner>,
}

impl WrappedDeckApp {
    /// Construct a [`WrappedDeckApp`] from [`WrappedMetrics`] using the system clock.
    pub fn from_metrics(metrics: &WrappedMetrics) -> Self {
        Self::from_metrics_with_clock(metrics, Arc::new(SystemClock))
    }

    /// Construct a [`WrappedDeckApp`] from [`WrappedMetrics`] with an injectable [`Clock`].
    pub fn from_metrics_with_clock(metrics: &WrappedMetrics, clock: Arc<dyn Clock>) -> Self {
        Self::from_cards(build_wrapped_cards(metrics), clock)
    }

    /// Construct a [`WrappedDeckApp`] directly from custom cards (bounded by [`MAX_WRAPPED_CARDS`]).
    pub fn from_cards(mut cards: Vec<WrappedCard>, clock: Arc<dyn Clock>) -> Self {
        cards.truncate(MAX_WRAPPED_CARDS);
        Self {
            clock,
            guard: AuxiliarySurfaceGuard::new(),
            cards,
            index: 0,
            paused: false,
            muted: false,
            starred_ids: BTreeSet::new(),
            notice: None,
        }
    }

    /// Return the `R16` surface guard confirming this deck cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// All cards in the deck.
    pub fn cards(&self) -> &[WrappedCard] {
        &self.cards
    }

    /// 0-based active card index.
    pub const fn current_index(&self) -> usize {
        self.index
    }

    /// Reference to the currently displayed card, if any.
    pub fn current_card(&self) -> Option<&WrappedCard> {
        self.cards.get(self.index)
    }

    /// Whether auto-advance playback is paused.
    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    /// Whether chiptune playback is muted.
    pub const fn is_muted(&self) -> bool {
        self.muted
    }

    /// Set of starred card IDs.
    pub const fn starred_ids(&self) -> &BTreeSet<String> {
        &self.starred_ids
    }

    /// Return `true` if the active card is starred.
    pub fn is_current_starred(&self) -> bool {
        self.current_card()
            .is_some_and(|card| self.starred_ids.contains(&card.id))
    }

    /// Advance to the next card (clamped at the final card).
    pub fn next_card(&mut self) {
        if self.index.saturating_add(1) < self.cards.len() {
            self.index = self.index.saturating_add(1);
        }
    }

    /// Step back to the previous card (clamped at `0`).
    pub fn prev_card(&mut self) {
        self.index = self.index.saturating_sub(1);
    }

    /// Toggle the star mark on the currently visible card.
    pub fn toggle_star_current(&mut self) -> bool {
        let Some(card_id) = self.current_card().map(|card| card.id.clone()) else {
            return false;
        };
        if self.starred_ids.remove(&card_id) {
            self.set_notice(NoticeTone::Info, "Unstarred card");
            false
        } else {
            self.starred_ids.insert(card_id);
            self.set_notice(NoticeTone::Success, "Starred card");
            true
        }
    }

    /// Render the currently visible card into an XSS-safe standalone SVG document.
    pub fn export_current_card_svg(&self) -> Result<String, TuiAppError> {
        let Some(card) = self.current_card() else {
            return Err(TuiAppError::InvalidInput(
                "Wrapped deck is empty".to_owned(),
            ));
        };
        let footer = format!(
            "Card {} / {} - OMS Wrapped",
            self.index.saturating_add(1),
            self.cards.len()
        );
        render_wrapped_card_svg(card, self.index, self.cards.len(), &footer)
    }

    /// Dispatch a keyboard input event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(&mut self, key: AppKeyEvent) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            return AppOutcome::Exit;
        }
        match key.code {
            AppKeyCode::Esc | AppKeyCode::Char('q') => AppOutcome::Exit,
            AppKeyCode::Right | AppKeyCode::Char('l') | AppKeyCode::Space | AppKeyCode::Enter => {
                self.next_card();
                AppOutcome::Continue
            }
            AppKeyCode::Left | AppKeyCode::Char('h') => {
                self.prev_card();
                AppOutcome::Continue
            }
            AppKeyCode::Home => {
                self.index = 0;
                AppOutcome::Continue
            }
            AppKeyCode::End => {
                self.index = self.cards.len().saturating_sub(1);
                AppOutcome::Continue
            }
            AppKeyCode::Char('p') => {
                self.paused = !self.paused;
                self.set_notice(
                    NoticeTone::Info,
                    if self.paused { "Paused" } else { "Playing" },
                );
                AppOutcome::Continue
            }
            AppKeyCode::Char('m') => {
                self.muted = !self.muted;
                self.set_notice(
                    NoticeTone::Info,
                    if self.muted { "Muted" } else { "Unmuted" },
                );
                AppOutcome::Continue
            }
            AppKeyCode::Char('s') => {
                self.toggle_star_current();
                AppOutcome::Continue
            }
            AppKeyCode::Char('e') => match self.export_current_card_svg() {
                Ok(svg) => {
                    self.set_notice(NoticeTone::Success, "Exported card SVG to clipboard");
                    AppOutcome::CopyToClipboard(svg)
                }
                Err(err) => {
                    self.set_notice(NoticeTone::Error, err.to_string());
                    AppOutcome::Continue
                }
            },
            _ => AppOutcome::Ignored,
        }
    }

    /// Render the interactive Wrapped deck onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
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

        if let Some(&bar_area) = outer.first() {
            let progress =
                render_progress_bar(self.index, self.cards.len(), usize::from(bar_area.width));
            frame.render_widget(Paragraph::new(progress), bar_area);
        }

        if let Some(&card_area) = outer.get(1) {
            self.render_card(frame, card_area);
        }

        if let Some(&footer_area) = outer.get(2) {
            let max_w = usize::from(footer_area.width);
            let pause_lbl = if self.paused { "p play" } else { "p pause" };
            let mute_lbl = if self.muted { "m unmute" } else { "m mute" };
            let star_lbl = if self.is_current_starred() {
                "s unstar"
            } else {
                "s star"
            };
            let pos = if self.cards.is_empty() {
                "0/0".to_owned()
            } else {
                format!("{}/{}", self.index.saturating_add(1), self.cards.len())
            };
            let footer_text = self.notice.as_ref().map_or_else(
                || format!("<-/-> step | {pause_lbl} | {mute_lbl} | {star_lbl} | e svg | Esc close | {pos}"),
                |banner| format!("{}  ({pos})", banner.text),
            );
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_to_width(&footer_text, max_w),
                    Style::default().fg(Color::DarkGray),
                ))),
                footer_area,
            );
        }
    }

    fn render_card(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(card) = self.current_card() else {
            frame.render_widget(Paragraph::new("No Wrapped cards available"), area);
            return;
        };
        let accent = category_color(card.category);
        let star_mark = if self.is_current_starred() {
            " * "
        } else {
            " "
        };
        let title = format!(
            "{star_mark}{} {} ",
            sanitize_single_line(&card.kicker),
            sanitize_single_line(&card.ord)
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .title(truncate_to_width(
                &title,
                usize::from(area.width).saturating_sub(2),
            ))
            .border_style(Style::default().fg(accent));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let max_w = usize::from(inner.width);
        let mut lines = vec![
            Line::from(Span::styled(
                truncate_to_width(&card.hero, max_w),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                truncate_to_width(&card.unit, max_w),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
        ];

        for wrapped_line in wrap_to_width(&card.copy, max_w, 4) {
            lines.push(Line::from(Span::styled(
                wrapped_line,
                Style::default().fg(Color::Gray),
            )));
        }
        lines.push(Line::from(""));

        append_terminal_visual(&mut lines, &card.visual, max_w, accent);

        if let Some(foot) = &card.foot {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                truncate_to_width(foot, max_w),
                Style::default().fg(Color::DarkGray),
            )));
        }

        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn set_notice(&mut self, tone: NoticeTone, text: impl Into<String>) {
        self.notice = Some(StatusBanner {
            tone,
            text: sanitize_single_line(&text.into()),
            emitted_at_ms: self.clock.now_unix_ms(),
            sticky: false,
        });
    }
}

fn category_color(category: WrappedCategory) -> Color {
    match category {
        WrappedCategory::Intro => Color::Magenta,
        WrappedCategory::Time => Color::Cyan,
        WrappedCategory::Voice => Color::LightMagenta,
        WrappedCategory::Models => Color::Green,
        WrappedCategory::Agent => Color::LightRed,
        WrappedCategory::Projects => Color::LightBlue,
        WrappedCategory::Outro => Color::Yellow,
    }
}

fn render_progress_bar(index: usize, count: usize, width: usize) -> Line<'static> {
    if count == 0 || width == 0 {
        return Line::from("");
    }
    let seg_len = (width / count).max(1);
    let mut spans = Vec::with_capacity(count);
    for idx in 0..count {
        let ch = if idx <= index { "━" } else { "─" };
        let style = if idx <= index {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let seg = ch.repeat(seg_len.saturating_sub(1).max(1));
        spans.push(Span::styled(format!("{seg} "), style));
    }
    Line::from(spans)
}

fn append_terminal_visual(
    lines: &mut Vec<Line<'static>>,
    visual: &WrappedVisual,
    max_w: usize,
    accent: Color,
) {
    match visual {
        WrappedVisual::None => {}
        WrappedVisual::Stars { scroller } => {
            lines.push(Line::from(Span::styled(
                truncate_to_width(&format!("*** {scroller} ***"), max_w),
                Style::default().fg(Color::Cyan),
            )));
        }
        WrappedVisual::Ring {
            percent,
            label,
            caption,
        } => {
            let filled = usize::from((*percent).min(100)) / 5;
            let bar = format!(
                "[{}{}] {} ({})",
                "#".repeat(filled),
                "-".repeat(20usize.saturating_sub(filled)),
                label,
                caption
            );
            lines.push(Line::from(Span::styled(
                truncate_to_width(&bar, max_w),
                Style::default().fg(accent),
            )));
        }
        WrappedVisual::Bars {
            values,
            labels,
            peak_label,
        } => {
            let max_val = values.iter().copied().max().unwrap_or(1).max(1);
            let mut chart = String::new();
            let blocks = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
            for &val in values.iter().take(24) {
                let bucket =
                    usize::try_from((u64::from(val).saturating_mul(7)) / u64::from(max_val))
                        .unwrap_or(7)
                        .min(7);
                let glyph = blocks.get(bucket).copied().unwrap_or('▁');
                chart.push(glyph);
                chart.push(' ');
            }
            if let Some(peak) = peak_label {
                chart.push_str(" peak:");
                chart.push_str(peak);
            }
            lines.push(Line::from(Span::styled(
                truncate_to_width(&chart, max_w),
                Style::default().fg(accent),
            )));
            let mut axis = String::new();
            for lbl in labels.iter().take(24) {
                axis.push_str(&truncate_to_width(lbl, 1));
                axis.push(' ');
            }
            lines.push(Line::from(Span::styled(
                truncate_to_width(&axis, max_w),
                Style::default().fg(Color::DarkGray),
            )));
        }
        WrappedVisual::Meters { rows } => {
            for row in rows.iter().take(6) {
                let filled = usize::from(row.percent.min(100)) / 5;
                let text = format!(
                    "{:<14} [{}{}] {}",
                    truncate_to_width(&row.label, 14),
                    "=".repeat(filled),
                    " ".repeat(20usize.saturating_sub(filled)),
                    row.text
                );
                lines.push(Line::from(Span::styled(
                    truncate_to_width(&text, max_w),
                    Style::default().fg(accent),
                )));
            }
        }
        WrappedVisual::Summary { rows } => {
            for (label, value) in rows.iter().take(8) {
                lines.push(Line::from(truncate_to_width(
                    &format!("{label:<14}: {value}"),
                    max_w,
                )));
            }
        }
    }
}
