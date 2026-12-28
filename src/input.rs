//! Keyboard input abstractions and `R16`-isolated auxiliary app outcomes.
//!
//! Fullscreen auxiliary apps emit only non-authoritative UI outcomes ([`AppOutcome`]).
//! Per RFC-0001 `R16`, they never construct or resolve `ApprovalDecision` values or
//! touch `TrustedApprovalChannel`.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::{Deserialize, Serialize};

/// Compile-time invariant reflecting RFC-0001 `R16`: auxiliary fullscreen apps can never
/// synthesize or resolve host approval decisions.
pub const AUXILIARY_APP_CAN_APPROVE: bool = false;

/// Marker proving an auxiliary app surface is isolated from trusted approval channels (`R16`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuxiliarySurfaceGuard;

impl AuxiliarySurfaceGuard {
    /// Create a new auxiliary surface isolation marker.
    pub const fn new() -> Self {
        Self
    }

    /// Always returns `false`; auxiliary fullscreen apps never carry approval authority.
    pub const fn can_approve(self) -> bool {
        AUXILIARY_APP_CAN_APPROVE
    }
}

/// Logical key code understood by auxiliary fullscreen apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppKeyCode {
    /// Printable character key.
    Char(char),
    /// Space bar.
    Space,
    /// Return / Enter key.
    Enter,
    /// Escape key.
    Esc,
    /// Forward Tab key.
    Tab,
    /// Shift-Tab / `BackTab` key.
    BackTab,
    /// Backspace key.
    Backspace,
    /// Forward Delete key.
    Delete,
    /// Up arrow key.
    Up,
    /// Down arrow key.
    Down,
    /// Left arrow key.
    Left,
    /// Right arrow key.
    Right,
    /// Home key.
    Home,
    /// End key.
    End,
    /// Page Up key.
    PageUp,
    /// Page Down key.
    PageDown,
}

/// Modifier flags accompanying an [`AppKeyEvent`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AppKeyModifiers {
    /// Control modifier active.
    pub ctrl: bool,
    /// Alt / Option modifier active.
    pub alt: bool,
    /// Shift modifier active.
    pub shift: bool,
}

impl AppKeyModifiers {
    /// Only Alt pressed.
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
    };
    /// Only Control pressed.
    pub const CTRL: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
    };
    /// No modifiers pressed.
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
    };
    /// Only Shift pressed.
    pub const SHIFT: Self = Self {
        ctrl: false,
        alt: false,
        shift: true,
    };
}

/// Normalized keyboard input event dispatched to fullscreen auxiliary apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AppKeyEvent {
    /// Logical key pressed.
    pub code: AppKeyCode,
    /// Active modifier flags.
    pub modifiers: AppKeyModifiers,
}

impl AppKeyEvent {
    /// Construct a key event with no modifiers.
    pub const fn plain(code: AppKeyCode) -> Self {
        Self {
            code,
            modifiers: AppKeyModifiers::NONE,
        }
    }

    /// Construct a plain printable character event (maps `' '` to [`AppKeyCode::Space`]).
    pub const fn char(ch: char) -> Self {
        let code = if ch == ' ' {
            AppKeyCode::Space
        } else {
            AppKeyCode::Char(ch)
        };
        Self::plain(code)
    }

    /// Construct a `Ctrl+<char>` event.
    pub const fn ctrl(ch: char) -> Self {
        Self {
            code: AppKeyCode::Char(ch),
            modifiers: AppKeyModifiers::CTRL,
        }
    }

    /// Construct an `Alt+<code`> event.
    pub const fn alt(code: AppKeyCode) -> Self {
        Self {
            code,
            modifiers: AppKeyModifiers::ALT,
        }
    }

    /// Construct a `Shift+<code>` event.
    pub const fn shift(code: AppKeyCode) -> Self {
        Self {
            code,
            modifiers: AppKeyModifiers::SHIFT,
        }
    }

    /// Convert a `crossterm` [`KeyEvent`] into an [`AppKeyEvent`], dropping key-release
    /// events and unsupported key codes.
    pub fn from_crossterm(event: KeyEvent) -> Option<Self> {
        if event.kind == KeyEventKind::Release {
            return None;
        }
        let modifiers = AppKeyModifiers {
            ctrl: event.modifiers.contains(KeyModifiers::CONTROL),
            alt: event.modifiers.contains(KeyModifiers::ALT),
            shift: event.modifiers.contains(KeyModifiers::SHIFT),
        };
        let code = match event.code {
            KeyCode::Char(' ') => AppKeyCode::Space,
            KeyCode::Char(ch) => AppKeyCode::Char(ch),
            KeyCode::Enter => AppKeyCode::Enter,
            KeyCode::Esc => AppKeyCode::Esc,
            KeyCode::Tab => AppKeyCode::Tab,
            KeyCode::BackTab => AppKeyCode::BackTab,
            KeyCode::Backspace => AppKeyCode::Backspace,
            KeyCode::Delete => AppKeyCode::Delete,
            KeyCode::Up => AppKeyCode::Up,
            KeyCode::Down => AppKeyCode::Down,
            KeyCode::Left => AppKeyCode::Left,
            KeyCode::Right => AppKeyCode::Right,
            KeyCode::Home => AppKeyCode::Home,
            KeyCode::End => AppKeyCode::End,
            KeyCode::PageUp => AppKeyCode::PageUp,
            KeyCode::PageDown => AppKeyCode::PageDown,
            _ => return None,
        };
        Some(Self { code, modifiers })
    }
}

/// Visual tone for transient status messages displayed in an auxiliary app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeTone {
    /// Neutral informational notice.
    #[default]
    Info,
    /// Action succeeded.
    Success,
    /// Confirmation required or non-fatal warning.
    Warning,
    /// Action failed.
    Error,
}

/// Status banner shown in an auxiliary app header or footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBanner {
    /// Severity / color tone.
    pub tone: NoticeTone,
    /// Sanitized single-line status text.
    pub text: String,
    /// Timestamp in Unix milliseconds when this status was emitted.
    pub emitted_at_ms: u64,
    /// Whether the banner persists until replaced rather than expiring.
    pub sticky: bool,
}

/// Non-authoritative outcome returned by handling an input event in an auxiliary app.
///
/// Per RFC-0001 `R16`, this enum intentionally contains no approval or capability
/// grant variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppOutcome {
    /// Input was handled and the auxiliary app remains active.
    Continue,
    /// Input was not handled by this auxiliary app.
    Ignored,
    /// User requested exiting the auxiliary fullscreen app.
    Exit,
    /// User requested copying sanitized (and redacted where applicable) text to the clipboard.
    CopyToClipboard(String),
    /// App surfaced a sanitized status notification for the host.
    StatusNotice {
        /// Semantic tone of the message.
        tone: NoticeTone,
        /// Sanitized single-line status message.
        message: String,
    },
}
