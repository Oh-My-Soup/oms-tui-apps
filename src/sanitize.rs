//! Universal terminal escape sanitization, width-safe text layout, and XML escaping (`CS-55`, `CS-85`).
//!
//! Reuses [`oms_sdk::sanitize_terminal_text`] as the single canonical control-sequence
//! sanitizer across OMS (`CS-85`).

pub use oms_sdk::{is_bidi_control, sanitize_terminal_text};
use unicode_width::UnicodeWidthChar;

/// Maximum lines emitted by [`wrap_to_width`] to guard against allocation amplification (`CS-37`).
pub const MAX_WRAPPED_LINES: usize = 4_096;

/// Spaces expanded for each horizontal tab character during terminal rendering.
const TAB_SPACES: &str = "    ";

/// Sanitize untrusted text for single-line terminal cells, headers, and status bars.
///
/// Strips all ANSI CSI/OSC/APC/DCS/PM/SOS escapes, C0/C1 controls, and Unicode
/// bidirectional controls via [`sanitize_terminal_text`], expands tabs, and collapses
/// newlines so untrusted text cannot forge additional rows.
pub fn sanitize_single_line(input: &str) -> String {
    let cleaned = sanitize_terminal_text(input);
    let mut out = String::with_capacity(cleaned.len());
    for ch in cleaned.chars() {
        match ch {
            '\n' => out.push(' '),
            '\t' => out.push_str(TAB_SPACES),
            other => out.push(other),
        }
    }
    out
}

/// Sanitize untrusted text while preserving explicit line breaks and expanding tabs.
pub fn sanitize_multiline(input: &str) -> String {
    let cleaned = sanitize_terminal_text(input);
    let mut out = String::with_capacity(cleaned.len());
    for ch in cleaned.chars() {
        if ch == '\t' {
            out.push_str(TAB_SPACES);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Compute the terminal display width of a sanitized string without slicing by byte indices.
pub fn display_width(input: &str) -> usize {
    input
        .chars()
        .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(0))
        .fold(0usize, usize::saturating_add)
}

/// Truncate text cleanly to at most `max_width` terminal columns without byte-slicing (`CS-35`).
///
/// Appends `…` when truncation occurs and `max_width > 1`.
pub fn truncate_to_width(input: &str, max_width: usize) -> String {
    let sanitized = sanitize_single_line(input);
    if max_width == 0 {
        return String::new();
    }
    if display_width(&sanitized) <= max_width {
        return sanitized;
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let budget = max_width.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in sanitized.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used.saturating_add(width) > budget {
            break;
        }
        out.push(ch);
        used = used.saturating_add(width);
    }
    out.push('…');
    out
}

/// Wrap sanitized text to lines of at most `max_width` terminal columns, capped at `max_lines`.
pub fn wrap_to_width(input: &str, max_width: usize, max_lines: usize) -> Vec<String> {
    let sanitized = sanitize_multiline(input);
    let line_cap = max_lines.min(MAX_WRAPPED_LINES);
    if max_width == 0 || line_cap == 0 {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for raw_line in sanitized.split('\n') {
        if rows.len() >= line_cap {
            break;
        }
        if raw_line.is_empty() {
            rows.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut width_used = 0usize;
        for ch in raw_line.chars() {
            let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if !current.is_empty() && width_used.saturating_add(char_width) > max_width {
                rows.push(current);
                if rows.len() >= line_cap {
                    return rows;
                }
                current = String::new();
                width_used = 0;
            }
            current.push(ch);
            width_used = width_used.saturating_add(char_width);
        }
        rows.push(current);
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

/// Sanitize and XML-escape untrusted text for safe SVG element bodies and attributes.
///
/// Strips terminal control sequences and XML-illegal control codepoints before escaping
/// `&`, `<`, `>`, `"`, and `'`, preventing SVG script injection and attribute breakouts.
pub fn escape_xml_text(input: &str) -> String {
    let cleaned = sanitize_single_line(input);
    let mut out = String::with_capacity(cleaned.len());
    for ch in cleaned.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_sanitization_strips_escapes_and_collapses_newlines() {
        let dirty = "ok\x1b[31mred\x1b[0m\nline2\t\x1b]52;c;AAAA\x07\u{202E}bidi";
        assert_eq!(sanitize_single_line(dirty), "okred line2    bidi");
    }

    #[test]
    fn truncate_to_width_handles_multibyte_utf8_without_panicking() {
        let emoji = "🦀🦀🦀🦀";
        assert_eq!(truncate_to_width(emoji, 5), "🦀🦀…");
        assert_eq!(truncate_to_width(emoji, 1), "…");
        assert_eq!(truncate_to_width(emoji, 0), "");
    }

    #[test]
    fn xml_escape_neutralizes_script_and_attribute_breakout() {
        let payload = "\" onload=\"alert(1)\"><script>evil()</script>&'test'\x1b[31m";
        assert_eq!(
            escape_xml_text(payload),
            "&quot; onload=&quot;alert(1)&quot;&gt;&lt;script&gt;evil()&lt;/script&gt;&amp;&apos;test&apos;"
        );
    }
}
