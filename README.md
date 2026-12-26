# oms-tui-apps

Standalone, opt-in fullscreen auxiliary [Ratatui](https://ratatui.rs/) applications for [OMS](https://github.com/Oh-My-Soup/oms-next).

## Applications

- **`git_tui`**: Split-pane repository review (`GitTuiApp`, `DiffPaneModel`) with staged/unstaged file lists, split/inline/hunk/file diff modes, hunk and line-selection staging (`HunkStageAction`), two-press discard confirmation, commit composer, and trait-injected AI selective staging (`AiStageHook`).
- **`ps_top`**: Live process monitor (`PsTopApp`) over a trait-injected `ProcessSnapshotSource`, with scoped unit tables, detail inspection, bounded process log streaming, and explicit kill confirmation.
- **`viewers`**: Fullscreen diagnostic viewers built on bounded ring buffers:
  - `LogViewerApp` — filtered, expandable session log viewer with process-ID filtering and session boundary markers.
  - `RawSseViewerApp` — bounded raw provider SSE frame viewer with mandatory HTTP header and API key redaction plus JSON pretty-printing.
  - `ShellVisualizerApp` — interactive shell AST/timeline presentation inspector with semantic layer toggles and replay controls.
  - `AutoresearchDashboardApp` — experiment run scoreboard tracking baselines, kept/discarded/crash tallies, deltas, and confidence scores.
  - `ProtocolProbeApp` — terminal capability probe displaying SGR truecolor sweeps, OSC 8 links, OSC 66 text sizing, inline graphics, and notification modes.
- **`wrapped`**: Interactive `/wrapped` retrospective deck (`WrappedDeckApp`, `WrappedMetrics`) and XSS-safe XML-escaped SVG card renderer (`render_wrapped_card_svg`) with atomic export via `oms-platform-user`.

## Security Invariants

- **`#![forbid(unsafe_code)]`** across the crate (RFC-0002 `CS-15`).
- **Strict Dependency Direction (`CS-29`)**: Zero dependency on `oms-engine` or sibling tool repositories; all git, process, log, SSE, and metrics feeds are injected via Rust traits.
- **Approval Isolation (`RFC-0001 R16`)**: Auxiliary apps emit only non-authoritative UI outcomes and never construct or resolve `ApprovalDecision` values or access `TrustedApprovalChannel`.
- **Universal Escape Sanitization & Redaction (`CS-55`)**: All untrusted diff, process, log, SSE, shell, experiment, and wrapped strings are filtered through `oms_sdk::sanitize_terminal_text`; `RawSseViewerApp` redacts sensitive headers and tokens before storage, display, or clipboard export.
- **Bounded Memory (`CS-37`)**: Explicit capacity caps govern log rings, SSE rings, diff documents, process logs, and SVG output.

## Development

Requires Rust 1.100.1. Clone `oms-contracts` and `oms-platform` alongside this repository.

```bash
cargo test --workspace --all-features
```

## License

[MIT](LICENSE)
