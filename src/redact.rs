//! HTTP header and API-key redaction for diagnostic stream viewers (`CS-54`, `CS-55`).
//!
//! Ensures sensitive headers, bearer tokens, provider API keys, and registered session
//! secrets are scrubbed before storage, rendering, or clipboard export.

use std::fmt;

use crate::sanitize::sanitize_terminal_text;

/// Replacement token substituted for redacted header values and secrets.
pub const REDACTED_PLACEHOLDER: &str = "[REDACTED]";

/// Minimum length in bytes for registered literal secrets (`CS-55`).
///
/// Values shorter than 8 bytes are skipped so ordinary words are not garbled.
pub const MIN_REDACTED_KEY_BYTES: usize = 8;

/// Maximum number of explicit session secrets tracked by a [`StreamRedactor`] (`CS-37`).
pub const MAX_REGISTERED_SECRETS: usize = 128;

/// Known secret prefixes scrubbed whenever found as token-like runs in stream text.
const SECRET_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-proj-",
    "sk-",
    "pk-",
    "rk-",
    "AIza",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "glpat-",
    "hf_",
    "npm_",
    "pypi-",
    "SG.",
    "whsec_",
];

/// JSON or `key=value` field names whose associated values are always redacted.
const SENSITIVE_FIELD_NAMES: &[&str] = &[
    "api_key",
    "api-key",
    "apikey",
    "access_token",
    "access-token",
    "accesstoken",
    "refresh_token",
    "refresh-token",
    "refreshtoken",
    "client_secret",
    "client-secret",
    "clientsecret",
    "id_token",
    "id-token",
    "idtoken",
    "session_token",
    "session-token",
    "sessiontoken",
    "authorization",
    "proxy_authorization",
    "proxy-authorization",
    "x-api-key",
    "x_api_key",
    "x-goog-api-key",
    "private_key",
    "private-key",
    "privatekey",
    "password",
    "passwd",
    "secret",
    "secret_key",
    "secret-key",
    "cookie",
    "set-cookie",
    "token",
    "bearer_token",
    "bearer-token",
];

/// Return `true` if an HTTP header name is known or likely to carry credentials or session secrets.
pub fn is_sensitive_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "api-key"
            | "x-goog-api-key"
            | "x-auth-token"
            | "x-access-token"
            | "x-session-token"
            | "x-csrf-token"
            | "x-xsrf-token"
            | "x-amz-security-token"
            | "x-amz-credential"
            | "x-amz-signature"
            | "x-openai-api-key"
            | "x-anthropic-api-key"
            | "anthropic-api-key"
            | "openai-api-key"
            | "x-secret"
    ) {
        return true;
    }
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("credential")
        || lower.contains("private-key")
        || lower.contains("cookie")
        || lower.contains("authorization")
}

/// Stateful secret and header redactor for raw SSE and diagnostic streams (`CS-54`, `CS-55`).
///
/// Implements a redacted [`fmt::Debug`] so registered secret literals are never printed.
#[derive(Clone, Default)]
pub struct StreamRedactor {
    registered_secrets: Vec<String>,
}

impl fmt::Debug for StreamRedactor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamRedactor")
            .field("registered_secret_count", &self.registered_secrets.len())
            .finish()
    }
}

impl StreamRedactor {
    /// Create a redactor with built-in HTTP header and token pattern rules.
    pub const fn new() -> Self {
        Self {
            registered_secrets: Vec::new(),
        }
    }

    /// Register an explicit secret literal to scrub from all stream text (`CS-55`).
    ///
    /// Ignores values shorter than [`MIN_REDACTED_KEY_BYTES`] and stops accepting new entries
    /// once [`MAX_REGISTERED_SECRETS`] is reached.
    pub fn register_secret(&mut self, secret: impl Into<String>) -> bool {
        let value = sanitize_terminal_text(&secret.into());
        if value.len() < MIN_REDACTED_KEY_BYTES
            || self.registered_secrets.len() >= MAX_REGISTERED_SECRETS
        {
            return false;
        }
        if !self
            .registered_secrets
            .iter()
            .any(|existing| existing == &value)
        {
            self.registered_secrets.push(value);
        }
        true
    }

    /// Return how many explicit secrets are currently registered.
    pub fn registered_secret_count(&self) -> usize {
        self.registered_secrets.len()
    }

    /// Redact an HTTP header value, replacing the entire value when the header is sensitive.
    pub fn redact_header_value(&self, header_name: &str, header_value: &str) -> String {
        if is_sensitive_header(header_name) {
            return REDACTED_PLACEHOLDER.to_owned();
        }
        self.redact_text(header_value)
    }

    /// Sanitize terminal escape codes first (so escapes cannot split a secret signature),
    /// then redact explicit session secrets, HTTP header lines, auth schemes, key-value fields,
    /// JWTs, and known API key prefixes.
    pub fn redact_text(&self, input: &str) -> String {
        let mut text = sanitize_terminal_text(input);
        for secret in &self.registered_secrets {
            if !secret.is_empty() && text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), REDACTED_PLACEHOLDER);
            }
        }
        let mut lines = Vec::new();
        for line in text.split('\n') {
            lines.push(redact_single_line_patterns(line));
        }
        lines.join("\n")
    }
}

/// Redact sensitive text using the default built-in rules (no custom registered secrets).
pub fn redact_sensitive_text(input: &str) -> String {
    StreamRedactor::new().redact_text(input)
}

/// Redact an HTTP header value using the default built-in rules.
pub fn redact_header_value(header_name: &str, header_value: &str) -> String {
    StreamRedactor::new().redact_header_value(header_name, header_value)
}

fn redact_single_line_patterns(line: &str) -> String {
    if let Some((raw_name, _raw_value)) = line.split_once(':') {
        let trimmed_name = raw_name.trim();
        if !trimmed_name.is_empty()
            && !trimmed_name.contains(' ')
            && !trimmed_name.starts_with('"')
            && is_sensitive_header(trimmed_name)
        {
            return format!("{trimmed_name}: {REDACTED_PLACEHOLDER}");
        }
    }
    let after_schemes = redact_auth_schemes(line);
    let after_fields = redact_sensitive_fields(&after_schemes);
    redact_token_prefixes_and_jwts(&after_fields)
}

fn is_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+' | '/' | '=' | '~')
}

fn redact_auth_schemes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut idx = 0usize;
    while let Some(&(byte_pos, ch)) = chars.get(idx) {
        if let Some((scheme_len, next_idx)) = match_auth_scheme(&chars, idx) {
            let prefix_end = byte_pos.saturating_add(scheme_len);
            if let Some(prefix) = input.get(byte_pos..prefix_end) {
                out.push_str(prefix);
            }
            let mut scan = next_idx;
            while let Some(&(_, space_ch)) = chars.get(scan) {
                if space_ch == ' ' || space_ch == '\t' {
                    out.push(space_ch);
                    scan = scan.saturating_add(1);
                } else {
                    break;
                }
            }
            let token_start = scan;
            while let Some(&(_, tok_ch)) = chars.get(scan) {
                if is_token_char(tok_ch) {
                    scan = scan.saturating_add(1);
                } else {
                    break;
                }
            }
            let token_chars = scan.saturating_sub(token_start);
            if token_chars >= 6 {
                out.push_str(REDACTED_PLACEHOLDER);
                idx = scan;
                continue;
            }
            for &(_, literal_ch) in chars.get(token_start..scan).unwrap_or(&[]) {
                out.push(literal_ch);
            }
            idx = scan;
            continue;
        }
        out.push(ch);
        idx = idx.saturating_add(1);
    }
    out
}

fn match_auth_scheme(chars: &[(usize, char)], idx: usize) -> Option<(usize, usize)> {
    if idx > 0 {
        if let Some(&(_, prev)) = chars.get(idx.saturating_sub(1)) {
            if prev.is_ascii_alphanumeric() || prev == '_' || prev == '-' {
                return None;
            }
        }
    }
    for scheme in ["bearer", "basic", "token"] {
        let len = scheme.len();
        let end = idx.saturating_add(len);
        let slice = chars.get(idx..end)?;
        let matches = slice
            .iter()
            .zip(scheme.chars())
            .all(|(&(_, ch), expected)| ch.to_ascii_lowercase() == expected);
        if matches {
            if let Some(&(_, sep)) = chars.get(end) {
                if sep == ' ' || sep == '\t' {
                    return Some((len, end));
                }
            }
        }
    }
    None
}

fn redact_sensitive_fields(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut idx = 0usize;
    while let Some(&(_, ch)) = chars.get(idx) {
        if let Some((consumed_prefix, next_idx, quoted_value)) =
            match_sensitive_field(&chars, input, idx)
        {
            out.push_str(consumed_prefix);
            if quoted_value {
                out.push('"');
                out.push_str(REDACTED_PLACEHOLDER);
                out.push('"');
            } else {
                out.push_str(REDACTED_PLACEHOLDER);
            }
            idx = next_idx;
            continue;
        }
        out.push(ch);
        idx = idx.saturating_add(1);
    }
    out
}

fn match_sensitive_field<'a>(
    chars: &[(usize, char)],
    input: &'a str,
    idx: usize,
) -> Option<(&'a str, usize, bool)> {
    let &(start_byte, first_ch) = chars.get(idx)?;
    let (key_start_idx, expect_closing_quote) = if first_ch == '"' {
        (idx.saturating_add(1), true)
    } else if first_ch.is_ascii_alphabetic() {
        if idx > 0 {
            if let Some(&(_, prev)) = chars.get(idx.saturating_sub(1)) {
                if prev.is_ascii_alphanumeric() || prev == '_' || prev == '-' {
                    return None;
                }
            }
        }
        (idx, false)
    } else {
        return None;
    };

    let mut key_end_idx = key_start_idx;
    while let Some(&(_, key_ch)) = chars.get(key_end_idx) {
        if key_ch.is_ascii_alphanumeric() || key_ch == '_' || key_ch == '-' {
            key_end_idx = key_end_idx.saturating_add(1);
        } else {
            break;
        }
    }
    if key_end_idx == key_start_idx {
        return None;
    }

    let key_start_byte = chars.get(key_start_idx)?.0;
    let key_end_byte = chars.get(key_end_idx).map_or(input.len(), |&(pos, _)| pos);
    let key_slice = input.get(key_start_byte..key_end_byte)?;
    let key_lower = key_slice.to_ascii_lowercase();
    if !SENSITIVE_FIELD_NAMES.contains(&key_lower.as_str()) {
        return None;
    }

    let mut scan = key_end_idx;
    if expect_closing_quote {
        let &(_, closing) = chars.get(scan)?;
        if closing != '"' {
            return None;
        }
        scan = scan.saturating_add(1);
    }
    while let Some(&(_, space_ch)) = chars.get(scan) {
        if space_ch == ' ' || space_ch == '\t' {
            scan = scan.saturating_add(1);
        } else {
            break;
        }
    }
    let &(_, sep_ch) = chars.get(scan)?;
    if sep_ch != ':' && sep_ch != '=' {
        return None;
    }
    scan = scan.saturating_add(1);
    while let Some(&(_, space_ch)) = chars.get(scan) {
        if space_ch == ' ' || space_ch == '\t' {
            scan = scan.saturating_add(1);
        } else {
            break;
        }
    }

    let value_start_byte = chars.get(scan)?.0;
    let prefix = input.get(start_byte..value_start_byte)?;
    let &(_, val_first) = chars.get(scan)?;
    if val_first == '"' {
        scan = scan.saturating_add(1);
        let mut escaped = false;
        while let Some(&(_, val_ch)) = chars.get(scan) {
            scan = scan.saturating_add(1);
            if escaped {
                escaped = false;
            } else if val_ch == '\\' {
                escaped = true;
            } else if val_ch == '"' {
                return Some((prefix, scan, true));
            }
        }
        return Some((prefix, scan, true));
    }

    let value_start = scan;
    while let Some(&(_, val_ch)) = chars.get(scan) {
        if val_ch.is_whitespace() || matches!(val_ch, ',' | '}' | ']' | '&' | ';' | '"' | '\'') {
            break;
        }
        scan = scan.saturating_add(1);
    }
    if scan == value_start {
        return None;
    }
    Some((prefix, scan, false))
}

fn redact_token_prefixes_and_jwts(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut idx = 0usize;
    while let Some(&(byte_pos, ch)) = chars.get(idx) {
        let prev_is_token = idx > 0
            && chars
                .get(idx.saturating_sub(1))
                .is_some_and(|&(_, prev)| prev.is_ascii_alphanumeric() || prev == '_');
        if !prev_is_token {
            if let Some(tail) = input.get(byte_pos..) {
                if let Some(skip_chars) = match_secret_token(&chars, idx, tail) {
                    out.push_str(REDACTED_PLACEHOLDER);
                    idx = idx.saturating_add(skip_chars);
                    continue;
                }
            }
        }
        out.push(ch);
        idx = idx.saturating_add(1);
    }
    out
}

fn match_secret_token(chars: &[(usize, char)], idx: usize, tail: &str) -> Option<usize> {
    for prefix in SECRET_PREFIXES {
        if tail.starts_with(prefix) {
            let mut scan = idx.saturating_add(prefix.len());
            while let Some(&(_, tok_ch)) = chars.get(scan) {
                if is_token_char(tok_ch) {
                    scan = scan.saturating_add(1);
                } else {
                    break;
                }
            }
            let total = scan.saturating_sub(idx);
            let suffix_len = total.saturating_sub(prefix.len());
            if suffix_len >= 6 {
                return Some(total);
            }
        }
    }

    if tail.starts_with("eyJ") {
        let mut scan = idx;
        let mut dots = 0usize;
        while let Some(&(_, tok_ch)) = chars.get(scan) {
            if tok_ch == '.' {
                dots = dots.saturating_add(1);
                scan = scan.saturating_add(1);
            } else if tok_ch.is_ascii_alphanumeric() || matches!(tok_ch, '-' | '_' | '=') {
                scan = scan.saturating_add(1);
            } else {
                break;
            }
        }
        let total = scan.saturating_sub(idx);
        if dots >= 2 && total >= 24 {
            return Some(total);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_headers_and_inline_keys_are_redacted() {
        let mut redactor = StreamRedactor::new();
        assert!(redactor.register_secret("custom-secret-value-999"));
        assert!(!redactor.register_secret("short"));

        assert_eq!(
            redactor.redact_header_value("Authorization", "Bearer fake-token-12345678"),
            REDACTED_PLACEHOLDER
        );
        assert_eq!(
            redactor.redact_header_value("x-api-key", "sk-test-fake-0123456789"),
            REDACTED_PLACEHOLDER
        );
        assert_eq!(
            redactor.redact_header_value("content-type", "text/event-stream"),
            "text/event-stream"
        );

        let payload = "data: {\"api_key\":\"sk-test-0123456789abcdef\",\"note\":\"Bearer tok_abcdef12345\",\"extra\":\"custom-secret-value-999\"}";
        let scrubbed = redactor.redact_text(payload);
        assert!(!scrubbed.contains("sk-test-0123456789abcdef"));
        assert!(!scrubbed.contains("tok_abcdef12345"));
        assert!(!scrubbed.contains("custom-secret-value-999"));
        assert!(scrubbed.contains(REDACTED_PLACEHOLDER));
    }

    #[test]
    fn debug_format_never_exposes_registered_secrets() {
        let mut redactor = StreamRedactor::new();
        let secret = "super-secret-fake-credential-012345";
        assert!(redactor.register_secret(secret));
        let rendered = format!("{redactor:?}");
        assert!(!rendered.contains(secret));
        assert!(rendered.contains("registered_secret_count: 1"));
    }
}
