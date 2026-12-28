//! Terminal protocol capability probe viewer (`ProtocolProbeApp`).

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use serde::{Deserialize, Serialize};

use crate::{
    frame::{ScrollState, render_viewer_chrome},
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard},
    sanitize::{sanitize_single_line, truncate_to_width},
};

/// Number of cells rendered in the 24-bit RGB truecolor gradient sweep.
pub const TRUECOLOR_SWEEP_CELLS: usize = 32;

/// Inline terminal graphics protocol reported by capability probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InlineImageSupport {
    /// Kitty Graphics Protocol.
    Kitty,
    /// iTerm2 Inline Images Protocol (OSC 1337).
    ITerm2,
    /// DEC Sixel graphics.
    Sixel,
}

impl InlineImageSupport {
    /// Human-readable protocol description.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Kitty => "Kitty graphics",
            Self::ITerm2 => "iTerm2 inline images",
            Self::Sixel => "Sixel",
        }
    }
}

/// Terminal desktop notification channel reported by capability probing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifySupport {
    /// Kitty OSC 99 notification protocol.
    Osc99,
    /// iTerm2 / `WezTerm` OSC 9 notification protocol.
    Osc9,
    /// Classic terminal BEL (`0x07`) fallback.
    #[default]
    Bel,
}

impl NotifySupport {
    /// Human-readable notification protocol label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Osc99 => "OSC 99 (kitty)",
            Self::Osc9 => "OSC 9 (iTerm2/WezTerm)",
            Self::Bel => "BEL",
        }
    }
}

/// Terminal capability probe snapshot supplied by the host (`CS-29`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeCapabilities {
    /// Whether OSC 8 clickable hyperlinks are supported.
    pub hyperlinks: bool,
    /// Whether OSC 66 text sizing is supported.
    pub text_sizing: bool,
    /// Whether 24-bit RGB truecolor SGR is supported.
    pub true_color: bool,
    /// Inline image protocol (`None` falls back to textual alt description).
    pub images: Option<InlineImageSupport>,
    /// Desktop notification protocol.
    pub notify: NotifySupport,
}

/// Metadata for the sample probe image shown in the Graphics section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleImageMeta {
    /// MIME type (e.g. `image/png`).
    pub mime_type: String,
    /// Pixel width.
    pub width_px: u32,
    /// Pixel height.
    pub height_px: u32,
    /// Descriptive label.
    pub label: String,
}

impl Default for SampleImageMeta {
    fn default() -> Self {
        Self {
            mime_type: "image/png".to_owned(),
            width_px: 128,
            height_px: 128,
            label: "OMS probe sample".to_owned(),
        }
    }
}

/// Fullscreen terminal protocol capability diagnostic viewer (`/debug protocols`).
pub struct ProtocolProbeApp {
    guard: AuxiliarySurfaceGuard,
    capabilities: ProbeCapabilities,
    sample_image: SampleImageMeta,
    notification_suppressed: bool,
    scroll: ScrollState,
}

impl ProtocolProbeApp {
    /// Create a new [`ProtocolProbeApp`] with probed terminal capabilities.
    pub fn new(
        capabilities: ProbeCapabilities,
        sample_image: &SampleImageMeta,
        notification_suppressed: bool,
    ) -> Self {
        let clean_image = SampleImageMeta {
            mime_type: sanitize_single_line(&sample_image.mime_type),
            width_px: sample_image.width_px,
            height_px: sample_image.height_px,
            label: sanitize_single_line(&sample_image.label),
        };
        Self {
            guard: AuxiliarySurfaceGuard::new(),
            capabilities,
            sample_image: clean_image,
            notification_suppressed,
            scroll: ScrollState::new(false),
        }
    }

    /// Return the `R16` surface guard confirming this probe viewer cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Probed terminal capabilities.
    pub const fn capabilities(&self) -> &ProbeCapabilities {
        &self.capabilities
    }

    /// Whether desktop notifications are suppressed.
    pub const fn notification_suppressed(&self) -> bool {
        self.notification_suppressed
    }

    /// Dispatch a keyboard input event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(&mut self, key: AppKeyEvent) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            return AppOutcome::Exit;
        }
        match key.code {
            AppKeyCode::Esc | AppKeyCode::Char('q') => AppOutcome::Exit,
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.scroll.scroll_by(-1, 20);
                AppOutcome::Continue
            }
            AppKeyCode::Down | AppKeyCode::Char('j') => {
                self.scroll.scroll_by(1, 20);
                AppOutcome::Continue
            }
            AppKeyCode::Home => {
                self.scroll.jump_top();
                AppOutcome::Continue
            }
            AppKeyCode::End => {
                self.scroll.jump_bottom(20, false);
                AppOutcome::Continue
            }
            AppKeyCode::Char('n') => {
                self.notification_suppressed = !self.notification_suppressed;
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    /// Render the terminal protocol probe onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let max_w = usize::from(area.width).saturating_sub(2).max(1);

        let header = vec![Line::from(Span::styled(
            truncate_to_width("Terminal Protocol Capability Probe", max_w),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))];

        let mut sweep_spans = vec![Span::raw("  truecolor: ")];
        for step in 0..TRUECOLOR_SWEEP_CELLS {
            let red =
                u8::try_from((step.saturating_mul(255)) / TRUECOLOR_SWEEP_CELLS).unwrap_or(255);
            let blue = 255u8.saturating_sub(red);
            let green = if step < TRUECOLOR_SWEEP_CELLS / 2 {
                red
            } else {
                blue
            };
            sweep_spans.push(Span::styled(
                "█",
                Style::default().fg(Color::Rgb(red, green, blue)),
            ));
        }
        sweep_spans.push(Span::styled(
            format!(
                " (24-bit {})",
                if self.capabilities.true_color {
                    "on"
                } else {
                    "off"
                }
            ),
            Style::default().fg(Color::DarkGray),
        ));

        let img_label = self
            .capabilities
            .images
            .map_or("none — text fallback", InlineImageSupport::label);
        let alt_text = format!(
            "  [Image: {} [{}] {}x{}]",
            self.sample_image.label,
            self.sample_image.mime_type,
            self.sample_image.width_px,
            self.sample_image.height_px,
        );

        let notify_status = if self.notification_suppressed {
            Span::styled("suppressed", Style::default().fg(Color::Yellow))
        } else {
            Span::styled("ready", Style::default().fg(Color::Green))
        };

        let body = vec![
            Line::from(Span::styled(
                "Styling (SGR)",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(vec![
                Span::raw("  "),
                Span::styled("bold", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw("  "),
                Span::styled("italic", Style::default().add_modifier(Modifier::ITALIC)),
                Span::raw("  "),
                Span::styled(
                    "underline",
                    Style::default().add_modifier(Modifier::UNDERLINED),
                ),
                Span::raw("  "),
                Span::styled(
                    "strike",
                    Style::default().add_modifier(Modifier::CROSSED_OUT),
                ),
                Span::raw("  "),
                Span::styled(
                    " inverse ",
                    Style::default().add_modifier(Modifier::REVERSED),
                ),
                Span::raw("  "),
                Span::styled("dim", Style::default().add_modifier(Modifier::DIM)),
            ]),
            Line::from(vec![
                Span::raw("  "),
                Span::styled("accent", Style::default().fg(Color::Cyan)),
                Span::raw("  "),
                Span::styled("success", Style::default().fg(Color::Green)),
                Span::raw("  "),
                Span::styled("warning", Style::default().fg(Color::Yellow)),
                Span::raw("  "),
                Span::styled("error", Style::default().fg(Color::Red)),
            ]),
            Line::from(sweep_spans),
            Line::from(""),
            Line::from(vec![
                Span::styled("Hyperlinks (OSC 8)", Style::default().fg(Color::DarkGray)),
                Span::raw(" — "),
                support_span(self.capabilities.hyperlinks),
            ]),
            Line::from(truncate_to_width(
                "  https://github.com/Oh-My-Soup/oms-next",
                max_w,
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("Text sizing (OSC 66)", Style::default().fg(Color::DarkGray)),
                Span::raw(" — "),
                support_span(self.capabilities.text_sizing),
            ]),
            Line::from(truncate_to_width("  Aa Bb 123 (2x / 3x sample)", max_w)),
            Line::from(""),
            Line::from(vec![
                Span::styled("Graphics", Style::default().fg(Color::DarkGray)),
                Span::raw(format!(" — {img_label}")),
            ]),
            Line::from(truncate_to_width(&alt_text, max_w)),
            Line::from(""),
            Line::from(vec![
                Span::styled("Notification", Style::default().fg(Color::DarkGray)),
                Span::raw(format!(" ({}) — ", self.capabilities.notify.label())),
                notify_status,
            ]),
        ];

        let footer = vec![Line::from(truncate_to_width(
            "Esc/q close | j/k scroll | n toggle notification preview",
            max_w,
        ))];

        render_viewer_chrome(
            frame,
            area,
            "Protocol Probe",
            &header,
            &body,
            &mut self.scroll,
            &footer,
        );
    }
}

fn support_span(supported: bool) -> Span<'static> {
    if supported {
        Span::styled("supported", Style::default().fg(Color::Green))
    } else {
        Span::styled("unsupported", Style::default().fg(Color::DarkGray))
    }
}
