//! XSS-safe XML-escaped SVG card renderer and atomic file exporter (`wrapped`, `CS-49`, `CS-55`).

use std::{
    fmt::{self, Write as _},
    path::Path,
};

use oms_platform_user::replace_public_file;

use crate::{
    error::TuiAppError,
    sanitize::{escape_xml_text, truncate_to_width, wrap_to_width},
    wrapped::metrics::{WrappedCard, WrappedMetrics, WrappedVisual, build_wrapped_cards},
};

/// Standalone Wrapped SVG frame width in pixels.
pub const WRAPPED_SVG_WIDTH: u32 = 440;

/// Standalone Wrapped SVG frame height in pixels.
pub const WRAPPED_SVG_HEIGHT: u32 = 760;

/// Maximum emitted SVG document size in bytes (`CS-37`).
pub const MAX_SVG_BYTES: usize = 256 * 1024;

const CARD_WIDTH: u32 = 400;
const CARD_HEIGHT: u32 = 690;
const CARD_PAD: u32 = 24;
const INNER_WIDTH: u32 = CARD_WIDTH - 2 * CARD_PAD;
const INNER_MID: u32 = INNER_WIDTH / 2;

const SVG_DEFS: &str = r##"<defs>
<clipPath id="card"><rect width="400" height="690" rx="26"/></clipPath>
<radialGradient id="page" cx="50%" cy="0%" r="71%"><stop stop-color="#1b1530"/><stop offset=".6" stop-color="#0b0b10"/></radialGradient>
<radialGradient id="intro" cx="50%" cy="115%" r="163%"><stop stop-color="#5a0e7a"/><stop offset=".45" stop-color="#160b33"/><stop offset="1" stop-color="#05050d"/></radialGradient>
<linearGradient id="time" x1="0" y1="0" x2="400" y2="690" gradientUnits="userSpaceOnUse"><stop stop-color="#0f4c81"/><stop offset="1" stop-color="#1b1b3a"/></linearGradient>
<linearGradient id="voice" x1="0" y1="0" x2="400" y2="690" gradientUnits="userSpaceOnUse"><stop stop-color="#7b1fa2"/><stop offset="1" stop-color="#221036"/></linearGradient>
<linearGradient id="models" x1="0" y1="0" x2="400" y2="690" gradientUnits="userSpaceOnUse"><stop stop-color="#00695c"/><stop offset="1" stop-color="#0d262b"/></linearGradient>
<linearGradient id="agent" x1="0" y1="0" x2="400" y2="690" gradientUnits="userSpaceOnUse"><stop stop-color="#c62828"/><stop offset="1" stop-color="#2c0b1e"/></linearGradient>
<linearGradient id="projects" x1="0" y1="0" x2="400" y2="690" gradientUnits="userSpaceOnUse"><stop stop-color="#283593"/><stop offset="1" stop-color="#121330"/></linearGradient>
<linearGradient id="outro" x1="0" y1="0" x2="400" y2="690" gradientUnits="userSpaceOnUse"><stop stop-color="#ff8a3d"/><stop offset=".45" stop-color="#c2185b"/><stop offset="1" stop-color="#1a0630"/></linearGradient>
<linearGradient id="meter"><stop stop-color="#ffffff" stop-opacity=".75"/><stop offset="1" stop-color="#ffffff"/></linearGradient>
</defs>"##;

/// Render a standalone, XSS-safe XML-escaped SVG card for a [`WrappedCard`].
///
/// Every untrusted text field is sanitized through `sanitize_terminal_text` and XML-escaped
/// (`&`, `<`, `>`, `"`, `'`), and all SVG elements, gradient references, and coordinates are
/// strictly typed so raw markup, `<script>` tags, and event-handler attributes cannot be injected.
pub fn render_wrapped_card_svg(
    card: &WrappedCard,
    progress_index: usize,
    progress_count: usize,
    footer: &str,
) -> Result<String, TuiAppError> {
    let safe_count = progress_count.clamp(1, 64);
    let safe_index = progress_index.min(safe_count.saturating_sub(1));

    let mut svg = String::with_capacity(4_096);
    push_fmt(
        &mut svg,
        format_args!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{WRAPPED_SVG_WIDTH}\" height=\"{WRAPPED_SVG_HEIGHT}\" viewBox=\"0 0 {WRAPPED_SVG_WIDTH} {WRAPPED_SVG_HEIGHT}\" font-family=\"ui-monospace, SF Mono, Menlo, DejaVu Sans Mono, Consolas, monospace\" fill=\"#ffffff\">"
        ),
    );
    svg.push_str(SVG_DEFS);
    push_fmt(
        &mut svg,
        format_args!(
            "<rect x=\"0\" y=\"0\" width=\"{WRAPPED_SVG_WIDTH}\" height=\"{WRAPPED_SVG_HEIGHT}\" fill=\"url(#page)\"/>"
        ),
    );

    // Segmented progress bar across the top edge.
    let seg_count_u32 = u32::try_from(safe_count).unwrap_or(1);
    let gap = 3u32;
    let total_gap = gap.saturating_mul(seg_count_u32.saturating_sub(1));
    let seg_width = CARD_WIDTH.saturating_sub(total_gap) / seg_count_u32.max(1);
    for idx in 0..safe_count {
        let idx_u32 = u32::try_from(idx).unwrap_or(0);
        let x_pos = 20u32.saturating_add(idx_u32.saturating_mul(seg_width.saturating_add(gap)));
        let opacity = if idx <= safe_index { "1" } else { "0.25" };
        push_fmt(
            &mut svg,
            format_args!(
                "<rect x=\"{x_pos}\" y=\"18\" width=\"{seg_width}\" height=\"3\" rx=\"1\" fill=\"#ffffff\" opacity=\"{opacity}\"/>"
            ),
        );
    }

    let gradient = card.category.gradient_id();
    svg.push_str("<g transform=\"translate(20 33)\">");
    push_fmt(
        &mut svg,
        format_args!(
            "<g clip-path=\"url(#card)\"><rect x=\"0\" y=\"0\" width=\"{CARD_WIDTH}\" height=\"{CARD_HEIGHT}\" fill=\"url(#{gradient})\"/>"
        ),
    );
    push_fmt(
        &mut svg,
        format_args!("<g transform=\"translate({CARD_PAD} 0)\">"),
    );

    // Kicker + optional ordinal badge.
    let kicker = escape_xml_text(&truncate_to_width(&card.kicker.to_uppercase(), 38));
    push_fmt(
        &mut svg,
        format_args!(
            "<text x=\"0\" y=\"36\" font-size=\"11\" font-weight=\"800\" letter-spacing=\"2\" opacity=\"0.85\">{kicker}</text>"
        ),
    );
    if !card.ord.is_empty() {
        let ord = escape_xml_text(&truncate_to_width(&card.ord, 12));
        push_fmt(
            &mut svg,
            format_args!(
                "<text x=\"{INNER_WIDTH}\" y=\"36\" font-size=\"11\" font-weight=\"700\" text-anchor=\"end\" opacity=\"0.75\">{ord}</text>"
            ),
        );
    }

    // Hero headline sized cleanly to card width.
    let hero_len = card.hero.chars().count();
    let hero_size = if hero_len <= 8 {
        56u32
    } else if hero_len <= 14 {
        38u32
    } else {
        26u32
    };
    let hero_text = escape_xml_text(&truncate_to_width(&card.hero, 24));
    let hero_y = 54u32.saturating_add(hero_size);
    push_fmt(
        &mut svg,
        format_args!(
            "<text x=\"0\" y=\"{hero_y}\" font-size=\"{hero_size}\" font-weight=\"900\">{hero_text}</text>"
        ),
    );

    let mut cursor_y = hero_y.saturating_add(28);
    if !card.unit.is_empty() {
        let unit_text = escape_xml_text(&truncate_to_width(&card.unit, 32));
        push_fmt(
            &mut svg,
            format_args!(
                "<text x=\"0\" y=\"{cursor_y}\" font-size=\"16\" font-weight=\"800\" opacity=\"0.95\">{unit_text}</text>"
            ),
        );
        cursor_y = cursor_y.saturating_add(28);
    }

    // Wrapped narrative copy (bounded to 4 lines).
    for line in wrap_to_width(&card.copy, 36, 4) {
        let escaped = escape_xml_text(&line);
        push_fmt(
            &mut svg,
            format_args!(
                "<text x=\"0\" y=\"{cursor_y}\" font-size=\"14\" opacity=\"0.92\">{escaped}</text>"
            ),
        );
        cursor_y = cursor_y.saturating_add(22);
    }

    // Embedded card graphic anchored cleanly in the lower half.
    let visual_top = cursor_y.max(290);
    push_fmt(
        &mut svg,
        format_args!("<g transform=\"translate(0 {visual_top})\">"),
    );
    render_visual_svg(&mut svg, &card.visual);
    svg.push_str("</g>");

    if let Some(foot) = &card.foot {
        let escaped_foot = escape_xml_text(&truncate_to_width(foot, 48));
        push_fmt(
            &mut svg,
            format_args!(
                "<text x=\"0\" y=\"664\" font-size=\"10\" opacity=\"0.65\">{escaped_foot}</text>"
            ),
        );
    }

    svg.push_str("</g></g></g>");

    let escaped_footer = escape_xml_text(&truncate_to_width(footer, 54));
    let footer_x = WRAPPED_SVG_WIDTH / 2;
    push_fmt(
        &mut svg,
        format_args!(
            "<text x=\"{footer_x}\" y=\"746\" font-size=\"12\" text-anchor=\"middle\" opacity=\"0.65\">{escaped_footer}</text>"
        ),
    );
    svg.push_str("</svg>");

    if svg.len() > MAX_SVG_BYTES {
        return Err(TuiAppError::CapacityExceeded {
            resource: "rendered SVG bytes",
            actual: svg.len(),
            limit: MAX_SVG_BYTES,
        });
    }
    Ok(svg)
}

/// Convenience helper rendering the closing summary card SVG directly from [`WrappedMetrics`].
pub fn render_wrapped_metrics_summary_svg(metrics: &WrappedMetrics) -> Result<String, TuiAppError> {
    let cards = build_wrapped_cards(metrics);
    let total = cards.len().max(1);
    let last_idx = total.saturating_sub(1);
    let card = cards.last().ok_or_else(|| {
        TuiAppError::InvalidInput("cannot render SVG from empty Wrapped deck".to_owned())
    })?;
    render_wrapped_card_svg(card, last_idx, total, "OMS Wrapped")
}

/// Render an XSS-safe Wrapped SVG card and write it atomically via `oms-platform-user` (`CS-49`).
///
/// Refuses symlink targets and writes via a temporary file before atomically renaming into place.
pub fn write_wrapped_card_svg(
    path: &Path,
    card: &WrappedCard,
    progress_index: usize,
    progress_count: usize,
    footer: &str,
) -> Result<(), TuiAppError> {
    let svg = render_wrapped_card_svg(card, progress_index, progress_count, footer)?;
    replace_public_file(path, svg.as_bytes())?;
    Ok(())
}

fn render_visual_svg(svg: &mut String, visual: &WrappedVisual) {
    match visual {
        WrappedVisual::None => {}
        WrappedVisual::Stars { scroller } => {
            push_fmt(
                svg,
                format_args!(
                    "<rect x=\"0\" y=\"8\" width=\"{INNER_WIDTH}\" height=\"4\" fill=\"#ff2bd6\" opacity=\"0.85\"/>"
                ),
            );
            let text = escape_xml_text(&truncate_to_width(scroller, 36));
            push_fmt(
                svg,
                format_args!(
                    "<text x=\"{INNER_MID}\" y=\"36\" font-size=\"13\" font-weight=\"700\" text-anchor=\"middle\" fill=\"#7ee0ff\">{text}</text>"
                ),
            );
            push_fmt(
                svg,
                format_args!(
                    "<rect x=\"0\" y=\"48\" width=\"{INNER_WIDTH}\" height=\"4\" fill=\"#00e5ff\" opacity=\"0.85\"/>"
                ),
            );
        }
        WrappedVisual::Ring {
            percent,
            label,
            caption,
        } => {
            let clamped = u32::from((*percent).min(100));
            let circumference = 452u32;
            let dash = (circumference.saturating_mul(clamped)) / 100;
            push_fmt(
                svg,
                format_args!(
                    "<g transform=\"rotate(-90 {INNER_MID} 84)\" stroke=\"#ffffff\" stroke-width=\"14\" fill=\"none\">"
                ),
            );
            push_fmt(
                svg,
                format_args!("<circle cx=\"{INNER_MID}\" cy=\"84\" r=\"72\" opacity=\"0.2\"/>"),
            );
            push_fmt(
                svg,
                format_args!(
                    "<circle cx=\"{INNER_MID}\" cy=\"84\" r=\"72\" stroke-dasharray=\"{dash} {circumference}\"/>"
                ),
            );
            svg.push_str("</g>");
            let safe_label = escape_xml_text(&truncate_to_width(label, 12));
            let safe_caption = escape_xml_text(&truncate_to_width(caption, 28));
            push_fmt(
                svg,
                format_args!(
                    "<text x=\"{INNER_MID}\" y=\"88\" font-size=\"28\" font-weight=\"900\" text-anchor=\"middle\">{safe_label}</text>"
                ),
            );
            push_fmt(
                svg,
                format_args!(
                    "<text x=\"{INNER_MID}\" y=\"108\" font-size=\"11\" text-anchor=\"middle\" opacity=\"0.8\">{safe_caption}</text>"
                ),
            );
        }
        WrappedVisual::Bars {
            values,
            labels,
            peak_label,
        } => {
            let count = values.len().clamp(1, 24);
            let count_u32 = u32::try_from(count).unwrap_or(1);
            let slot = INNER_WIDTH / count_u32.max(1);
            let bar_w = slot.saturating_sub(3).max(2);
            let max_val = values.iter().take(count).copied().max().unwrap_or(1).max(1);
            for idx in 0..count {
                let value = values.get(idx).copied().unwrap_or(0);
                let idx_u32 = u32::try_from(idx).unwrap_or(0);
                let x_pos = idx_u32.saturating_mul(slot);
                let height =
                    u32::try_from((u64::from(value).saturating_mul(120)) / u64::from(max_val))
                        .unwrap_or(120)
                        .max(3);
                let y_pos = 140u32.saturating_sub(height);
                let is_peak = value == max_val && value > 0;
                let opacity = if is_peak { "1" } else { "0.5" };
                push_fmt(
                    svg,
                    format_args!(
                        "<rect x=\"{x_pos}\" y=\"{y_pos}\" width=\"{bar_w}\" height=\"{height}\" rx=\"3\" fill=\"#ffffff\" opacity=\"{opacity}\"/>"
                    ),
                );
                if is_peak {
                    if let Some(peak) = peak_label {
                        let safe_peak = escape_xml_text(&truncate_to_width(peak, 8));
                        let label_x = x_pos.saturating_add(bar_w / 2);
                        push_fmt(
                            svg,
                            format_args!(
                                "<text x=\"{label_x}\" y=\"14\" font-size=\"10\" font-weight=\"800\" text-anchor=\"middle\">{safe_peak}</text>"
                            ),
                        );
                    }
                }
                if let Some(axis_lbl) = labels.get(idx) {
                    let safe_lbl = escape_xml_text(&truncate_to_width(axis_lbl, 4));
                    let label_x = x_pos.saturating_add(bar_w / 2);
                    push_fmt(
                        svg,
                        format_args!(
                            "<text x=\"{label_x}\" y=\"156\" font-size=\"9\" text-anchor=\"middle\" opacity=\"0.75\">{safe_lbl}</text>"
                        ),
                    );
                }
            }
        }
        WrappedVisual::Meters { rows } => {
            for (idx, row) in rows.iter().take(8).enumerate() {
                let y_pos = u32::try_from(idx).unwrap_or(0).saturating_mul(26);
                let fill_w = (200u32.saturating_mul(u32::from(row.percent.min(100)))) / 100;
                let safe_label = escape_xml_text(&truncate_to_width(&row.label, 14));
                let safe_val = escape_xml_text(&truncate_to_width(&row.text, 10));
                let text_y = y_pos.saturating_add(12);
                push_fmt(
                    svg,
                    format_args!(
                        "<text x=\"0\" y=\"{text_y}\" font-size=\"11\" font-weight=\"700\">{safe_label}</text>"
                    ),
                );
                push_fmt(
                    svg,
                    format_args!(
                        "<rect x=\"102\" y=\"{y_pos}\" width=\"186\" height=\"14\" rx=\"7\" fill=\"#ffffff\" opacity=\"0.16\"/>"
                    ),
                );
                let clamped_fill = fill_w.min(186);
                push_fmt(
                    svg,
                    format_args!(
                        "<rect x=\"102\" y=\"{y_pos}\" width=\"{clamped_fill}\" height=\"14\" rx=\"7\" fill=\"url(#meter)\"/>"
                    ),
                );
                push_fmt(
                    svg,
                    format_args!(
                        "<text x=\"{INNER_WIDTH}\" y=\"{text_y}\" font-size=\"10\" text-anchor=\"end\" opacity=\"0.85\">{safe_val}</text>"
                    ),
                );
            }
        }
        WrappedVisual::Summary { rows } => {
            let count = rows.len().min(8);
            let box_h = u32::try_from(count)
                .unwrap_or(0)
                .saturating_mul(32)
                .saturating_add(16);
            push_fmt(
                svg,
                format_args!(
                    "<rect x=\"0\" y=\"0\" width=\"{INNER_WIDTH}\" height=\"{box_h}\" rx=\"12\" fill=\"#000000\" opacity=\"0.24\"/>"
                ),
            );
            for (idx, (label, value)) in rows.iter().take(count).enumerate() {
                let y_pos =
                    28u32.saturating_add(u32::try_from(idx).unwrap_or(0).saturating_mul(32));
                let safe_label = escape_xml_text(&truncate_to_width(label, 18));
                let safe_val = escape_xml_text(&truncate_to_width(value, 20));
                let right_x = INNER_WIDTH.saturating_sub(14);
                push_fmt(
                    svg,
                    format_args!(
                        "<text x=\"14\" y=\"{y_pos}\" font-size=\"13\" opacity=\"0.88\">{safe_label}</text>"
                    ),
                );
                push_fmt(
                    svg,
                    format_args!(
                        "<text x=\"{right_x}\" y=\"{y_pos}\" font-size=\"13\" font-weight=\"800\" text-anchor=\"end\">{safe_val}</text>"
                    ),
                );
            }
        }
    }
}

fn push_fmt(buf: &mut String, args: fmt::Arguments<'_>) {
    if buf.write_fmt(args).is_err() {
        // Formatting into an in-memory String is infallible.
    }
}
