//! Interactive shell AST and timeline visualizer (`ShellVisualizerApp`).

use std::collections::BTreeSet;

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use serde::{Deserialize, Serialize};

use crate::{
    frame::ScrollState,
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard},
    sanitize::{sanitize_single_line, truncate_to_width},
};

/// Maximum presentation rows accepted by [`ShellVisualizerApp`] (`CS-37`).
pub const MAX_SHELL_VIZ_ROWS: usize = 4_096;

/// Presentation view style for shell commands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellVizView {
    /// Raw shell syntax tokens.
    #[default]
    Raw,
    /// Structured pseudo-code breakdown.
    Pseudo,
}

impl ShellVizView {
    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Pseudo => "pseudo",
        }
    }
}

/// Toggleable semantic overlay layer in [`ShellVisualizerApp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellVizLayer {
    /// Syntax coloring layer.
    Color,
    /// Inline value annotations.
    Inline,
    /// Idiomatic pattern simplifications.
    Idioms,
    /// Side-effect markers (file writes, network calls, env mutations).
    Effects,
    /// Subshell and quote unwrapping.
    Unwrap,
}

impl ShellVizLayer {
    /// All semantic layers in canonical display order.
    pub const ALL: [Self; 5] = [
        Self::Color,
        Self::Inline,
        Self::Idioms,
        Self::Effects,
        Self::Unwrap,
    ];

    /// Display name of the layer.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::Inline => "inline",
            Self::Idioms => "idioms",
            Self::Effects => "effects",
            Self::Unwrap => "unwrap",
        }
    }
}

/// Replay playback speed preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackSpeed {
    /// 0.5x speed.
    Half,
    /// 1x speed.
    #[default]
    Normal,
    /// 2x speed.
    Double,
    /// 4x speed.
    Quad,
}

impl PlaybackSpeed {
    /// Step up to the next faster speed.
    pub const fn faster(self) -> Self {
        match self {
            Self::Half => Self::Normal,
            Self::Normal => Self::Double,
            Self::Double | Self::Quad => Self::Quad,
        }
    }

    /// Step down to the next slower speed.
    pub const fn slower(self) -> Self {
        match self {
            Self::Half | Self::Normal => Self::Half,
            Self::Double => Self::Normal,
            Self::Quad => Self::Double,
        }
    }

    /// Display string (`0.5x`, `1x`, `2x`, `4x`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Half => "0.5x",
            Self::Normal => "1x",
            Self::Double => "2x",
            Self::Quad => "4x",
        }
    }
}

/// Visual kind of a shell presentation segment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellSegmentKind {
    /// Plain text or whitespace.
    #[default]
    Plain,
    /// Executable or shell builtin.
    Command,
    /// Command flag or argument.
    Argument,
    /// Pipe, redirect, or logical operator.
    Operator,
    /// Annotated side effect (write, exec, network).
    Effect,
}

/// One styled token segment inside a [`ShellVizRow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellVizSegment {
    /// Sanitized display text.
    pub text: String,
    /// Optional AST node ID selectable by cursor navigation.
    pub node_id: Option<String>,
    /// Semantic token kind.
    pub kind: ShellSegmentKind,
}

/// One row of a shell visualizer presentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellVizRow {
    /// Optional AST node ID attached to the whole row.
    pub node_id: Option<String>,
    /// Optional row gutter label (e.g. step or line marker).
    pub label: String,
    /// Ordered segments forming the row.
    pub segments: Vec<ShellVizSegment>,
    /// Optional detail explanation shown in the split detail pane when selected.
    pub detail: Option<String>,
}

/// Complete shell command presentation supplied by the host (`CS-29`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellVizPresentation {
    /// Title or command summary shown in the header.
    pub command_title: String,
    /// Ordered presentation rows.
    pub rows: Vec<ShellVizRow>,
    /// Total timeline step count for replay.
    pub timeline_length: usize,
    /// Current live execution timeline cursor.
    pub live_cursor: usize,
}

/// User-controlled display and replay preferences for [`ShellVisualizerApp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellVizPreferences {
    /// Active raw/pseudo presentation view.
    pub view: ShellVizView,
    /// Enabled semantic overlay layers (`CS-83` set instead of 5 separate bools).
    pub enabled_layers: BTreeSet<ShellVizLayer>,
    /// Whether the right-hand node-details split pane is visible.
    pub split_details: bool,
    /// Whether timeline replay is currently advancing.
    pub playing: bool,
    /// Active replay speed multiplier.
    pub speed: PlaybackSpeed,
    /// Explicit replay step cursor (`None` means following live execution).
    pub cursor: Option<usize>,
    /// Currently selected AST node identifier.
    pub selected_node: Option<String>,
    /// Expanded AST node identifiers.
    pub expanded_nodes: BTreeSet<String>,
}

impl Default for ShellVizPreferences {
    fn default() -> Self {
        let mut enabled_layers = BTreeSet::new();
        enabled_layers.insert(ShellVizLayer::Color);
        enabled_layers.insert(ShellVizLayer::Effects);
        Self {
            view: ShellVizView::Raw,
            enabled_layers,
            split_details: true,
            playing: false,
            speed: PlaybackSpeed::Normal,
            cursor: None,
            selected_node: None,
            expanded_nodes: BTreeSet::new(),
        }
    }
}

/// Fullscreen shell command AST & replay visualizer (`ShellVisualizerApp`).
pub struct ShellVisualizerApp {
    guard: AuxiliarySurfaceGuard,
    presentation: ShellVizPresentation,
    preferences: ShellVizPreferences,
    body_scroll: ScrollState,
    detail_scroll: ScrollState,
}

impl ShellVisualizerApp {
    /// Construct a new [`ShellVisualizerApp`] with a sanitized and bounded presentation.
    pub fn new(presentation: ShellVizPresentation) -> Self {
        let sanitized = sanitize_presentation(presentation);
        let preferences = ShellVizPreferences {
            selected_node: selectable_nodes(&sanitized).into_iter().next(),
            ..ShellVizPreferences::default()
        };
        Self {
            guard: AuxiliarySurfaceGuard::new(),
            presentation: sanitized,
            preferences,
            body_scroll: ScrollState::new(false),
            detail_scroll: ScrollState::new(false),
        }
    }

    /// Return the `R16` surface guard confirming this visualizer cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Current sanitized presentation.
    pub const fn presentation(&self) -> &ShellVizPresentation {
        &self.presentation
    }

    /// Current visualizer preferences and replay state.
    pub const fn preferences(&self) -> &ShellVizPreferences {
        &self.preferences
    }

    /// Replace the presentation snapshot (sanitizing and bounding all rows).
    pub fn set_presentation(&mut self, presentation: ShellVizPresentation) {
        self.presentation = sanitize_presentation(presentation);
        let nodes = selectable_nodes(&self.presentation);
        if self
            .preferences
            .selected_node
            .as_ref()
            .is_none_or(|sel| !nodes.contains(sel))
        {
            self.preferences.selected_node = nodes.into_iter().next();
        }
    }

    /// Dispatch a keyboard input event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(&mut self, key: AppKeyEvent) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            return AppOutcome::Exit;
        }
        let length = self.presentation.timeline_length;
        match key.code {
            AppKeyCode::Esc | AppKeyCode::Char('q') => return AppOutcome::Exit,
            AppKeyCode::Char('v') => {
                self.preferences.view = match self.preferences.view {
                    ShellVizView::Raw => ShellVizView::Pseudo,
                    ShellVizView::Pseudo => ShellVizView::Raw,
                };
                self.body_scroll.jump_top();
            }
            AppKeyCode::Char('1') => {
                self.preferences.view = ShellVizView::Raw;
                self.body_scroll.jump_top();
            }
            AppKeyCode::Char('2') => {
                self.preferences.view = ShellVizView::Pseudo;
                self.body_scroll.jump_top();
            }
            AppKeyCode::Char('c') => {
                toggle_layer(&mut self.preferences.enabled_layers, ShellVizLayer::Color);
            }
            AppKeyCode::Char('i') => {
                toggle_layer(&mut self.preferences.enabled_layers, ShellVizLayer::Inline);
            }
            AppKeyCode::Char('d') => {
                toggle_layer(&mut self.preferences.enabled_layers, ShellVizLayer::Idioms);
            }
            AppKeyCode::Char('e') => {
                toggle_layer(&mut self.preferences.enabled_layers, ShellVizLayer::Effects);
            }
            AppKeyCode::Char('u') => {
                toggle_layer(&mut self.preferences.enabled_layers, ShellVizLayer::Unwrap);
            }
            AppKeyCode::Char('s') => {
                self.preferences.split_details = !self.preferences.split_details;
            }
            AppKeyCode::Space => {
                if self.preferences.playing {
                    self.preferences.playing = false;
                } else {
                    self.preferences.playing = length > 0;
                    if self.preferences.cursor.is_none_or(|pos| pos >= length) {
                        self.preferences.cursor = Some(0);
                    }
                }
            }
            AppKeyCode::Char('.') | AppKeyCode::Right => {
                self.preferences.playing = false;
                let current = self
                    .preferences
                    .cursor
                    .unwrap_or(self.presentation.live_cursor);
                self.preferences.cursor = Some(current.saturating_add(1).min(length));
            }
            AppKeyCode::Left => {
                self.preferences.playing = false;
                let current = self
                    .preferences
                    .cursor
                    .unwrap_or(self.presentation.live_cursor);
                self.preferences.cursor = Some(current.saturating_sub(1));
            }
            AppKeyCode::Char('r') | AppKeyCode::Home => {
                self.preferences.playing = false;
                self.preferences.cursor = Some(0);
            }
            AppKeyCode::Char('l') => {
                self.preferences.playing = false;
                self.preferences.cursor = None;
            }
            AppKeyCode::Char('+' | '=') => {
                self.preferences.speed = self.preferences.speed.faster();
            }
            AppKeyCode::Char('-') => {
                self.preferences.speed = self.preferences.speed.slower();
            }
            AppKeyCode::End => {
                self.preferences.playing = false;
                self.preferences.cursor = Some(length);
            }
            AppKeyCode::Char('[') => {
                self.detail_scroll
                    .scroll_by(-1, self.presentation.rows.len());
            }
            AppKeyCode::Char(']') => {
                self.detail_scroll
                    .scroll_by(1, self.presentation.rows.len());
            }
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.cycle_selected_node(-1);
            }
            AppKeyCode::Down | AppKeyCode::Char('j') | AppKeyCode::Tab => {
                self.cycle_selected_node(1);
            }
            AppKeyCode::Enter => {
                if let Some(node) = self.preferences.selected_node.clone() {
                    if !self.preferences.expanded_nodes.remove(&node) {
                        self.preferences.expanded_nodes.insert(node);
                    }
                    self.detail_scroll.jump_top();
                }
            }
            _ => return AppOutcome::Ignored,
        }
        AppOutcome::Continue
    }

    /// Render the shell visualizer onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let outer = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(area);

        if let Some(&header_area) = outer.first() {
            let max_w = usize::from(header_area.width);
            let cursor_label = match self.preferences.cursor {
                Some(pos) => format!("step {pos}/{}", self.presentation.timeline_length),
                None => format!(
                    "live {}/{}",
                    self.presentation.live_cursor, self.presentation.timeline_length
                ),
            };
            let play_label = if self.preferences.playing {
                "PLAY"
            } else {
                "PAUSE"
            };
            let layers_str: String = ShellVizLayer::ALL
                .iter()
                .map(|layer| {
                    let mark = if self.preferences.enabled_layers.contains(layer) {
                        "+"
                    } else {
                        "-"
                    };
                    format!("{mark}{}", layer.label())
                })
                .collect::<Vec<_>>()
                .join(" ");

            let lines = vec![
                Line::from(Span::styled(
                    truncate_to_width(
                        &format!(
                            "Shell Visualizer | {} | view:{} | {play_label} {} | {cursor_label}",
                            self.presentation.command_title,
                            self.preferences.view.label(),
                            self.preferences.speed.label(),
                        ),
                        max_w,
                    ),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    truncate_to_width(&format!("layers: {layers_str}"), max_w),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), header_area);
        }

        if let Some(&body_area) = outer.get(1) {
            let show_split = self.preferences.split_details && body_area.width >= 50;
            if show_split {
                let panes = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(65), Constraint::Percentage(35)])
                    .split(body_area);
                if let Some(&left) = panes.first() {
                    self.render_rows_pane(frame, left);
                }
                if let Some(&right) = panes.get(1) {
                    self.render_detail_pane(frame, right);
                }
            } else {
                self.render_rows_pane(frame, body_area);
            }
        }

        if let Some(&footer_area) = outer.get(2) {
            let hint = "v/1-2 view | c/i/d/e/u layers | s split | Space play | Left/Right step | j/k node | Enter expand | q quit";
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_to_width(hint, usize::from(footer_area.width)),
                    Style::default().fg(Color::DarkGray),
                ))),
                footer_area,
            );
        }
    }

    fn cycle_selected_node(&mut self, step: isize) {
        let nodes = selectable_nodes(&self.presentation);
        if nodes.is_empty() {
            return;
        }
        let current_idx = self
            .preferences
            .selected_node
            .as_ref()
            .and_then(|sel| nodes.iter().position(|item| item == sel))
            .unwrap_or(0);
        let len = nodes.len();
        let next_idx = if step < 0 {
            if current_idx == 0 {
                len.saturating_sub(1)
            } else {
                current_idx.saturating_sub(1)
            }
        } else {
            current_idx.saturating_add(1) % len
        };
        if let Some(next_node) = nodes.get(next_idx) {
            self.preferences.selected_node = Some(next_node.clone());
            self.detail_scroll.jump_top();
        }
    }

    fn render_rows_pane(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" AST ({}) ", self.preferences.view.label()))
            .border_style(Style::default().fg(Color::Cyan));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let max_w = usize::from(inner.width);
        let color_on = self
            .preferences
            .enabled_layers
            .contains(&ShellVizLayer::Color);
        let effects_on = self
            .preferences
            .enabled_layers
            .contains(&ShellVizLayer::Effects);

        let lines: Vec<Line<'static>> = self
            .presentation
            .rows
            .iter()
            .map(|row| {
                let is_selected = row.node_id.as_deref().is_some()
                    && row.node_id.as_deref() == self.preferences.selected_node.as_deref();
                let is_expanded = row
                    .node_id
                    .as_deref()
                    .is_some_and(|node| self.preferences.expanded_nodes.contains(node));
                let marker = if is_selected {
                    if is_expanded { ">v " } else { ">> " }
                } else {
                    "   "
                };
                let mut spans = vec![Span::styled(
                    format!("{marker}{} ", row.label),
                    Style::default().fg(Color::DarkGray),
                )];
                for seg in &row.segments {
                    if seg.kind == ShellSegmentKind::Effect && !effects_on {
                        continue;
                    }
                    let mut style = if color_on {
                        segment_style(seg.kind)
                    } else {
                        Style::default().fg(Color::White)
                    };
                    if is_selected
                        || (seg.node_id.as_deref().is_some()
                            && seg.node_id.as_deref() == self.preferences.selected_node.as_deref())
                    {
                        style = style.add_modifier(Modifier::REVERSED);
                    }
                    spans.push(Span::styled(truncate_to_width(&seg.text, max_w), style));
                }
                Line::from(spans)
            })
            .collect();

        let vh = usize::from(inner.height).max(1);
        let top = self.body_scroll.resolve_for_render(lines.len(), vh);
        let end = top.saturating_add(vh).min(lines.len());
        frame.render_widget(
            Paragraph::new(lines.get(top..end).unwrap_or(&[]).to_vec()),
            inner,
        );
    }

    fn render_detail_pane(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Node Details ")
            .border_style(Style::default().fg(Color::DarkGray));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let max_w = usize::from(inner.width);
        let selected_id = self.preferences.selected_node.as_deref();
        let detail_lines: Vec<Line<'static>> = match selected_id {
            Some(node_id) => {
                let mut out = vec![Line::from(Span::styled(
                    truncate_to_width(&format!("Node: {node_id}"), max_w),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))];
                let expanded = self.preferences.expanded_nodes.contains(node_id);
                out.push(Line::from(format!(
                    "State: {}",
                    if expanded { "expanded" } else { "collapsed" }
                )));
                if let Some(row) = self
                    .presentation
                    .rows
                    .iter()
                    .find(|row| row.node_id.as_deref() == Some(node_id))
                {
                    if let Some(detail) = &row.detail {
                        out.push(Line::from(truncate_to_width(detail, max_w)));
                    }
                }
                out
            }
            None => vec![Line::from("No node selected")],
        };

        let vh = usize::from(inner.height).max(1);
        let top = self
            .detail_scroll
            .resolve_for_render(detail_lines.len(), vh);
        let end = top.saturating_add(vh).min(detail_lines.len());
        frame.render_widget(
            Paragraph::new(detail_lines.get(top..end).unwrap_or(&[]).to_vec()),
            inner,
        );
    }
}

fn toggle_layer(layers: &mut BTreeSet<ShellVizLayer>, layer: ShellVizLayer) {
    if !layers.remove(&layer) {
        layers.insert(layer);
    }
}

fn selectable_nodes(presentation: &ShellVizPresentation) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    for row in &presentation.rows {
        if let Some(node) = &row.node_id {
            if seen.insert(node.clone()) {
                ordered.push(node.clone());
            }
        }
        for seg in &row.segments {
            if let Some(node) = &seg.node_id {
                if seen.insert(node.clone()) {
                    ordered.push(node.clone());
                }
            }
        }
    }
    ordered
}

fn sanitize_presentation(mut pres: ShellVizPresentation) -> ShellVizPresentation {
    pres.command_title = sanitize_single_line(&pres.command_title);
    pres.rows.truncate(MAX_SHELL_VIZ_ROWS);
    for row in &mut pres.rows {
        row.node_id = row.node_id.as_deref().map(sanitize_single_line);
        row.label = sanitize_single_line(&row.label);
        row.detail = row.detail.as_deref().map(sanitize_single_line);
        for seg in &mut row.segments {
            seg.text = sanitize_single_line(&seg.text);
            seg.node_id = seg.node_id.as_deref().map(sanitize_single_line);
        }
    }
    pres
}

fn segment_style(kind: ShellSegmentKind) -> Style {
    match kind {
        ShellSegmentKind::Plain => Style::default().fg(Color::White),
        ShellSegmentKind::Command => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        ShellSegmentKind::Argument => Style::default().fg(Color::Green),
        ShellSegmentKind::Operator => Style::default().fg(Color::Yellow),
        ShellSegmentKind::Effect => Style::default().fg(Color::Magenta),
    }
}
