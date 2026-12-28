//! Split-pane Git review, hunk staging, and commit composer Ratatui application (`git_tui`).

use std::sync::Arc;

use oms_sdk::{Clock, SystemClock};
use ratatui::{Frame, layout::Rect};

use crate::{
    error::TuiAppError,
    git_tui::{
        diff_pane::DiffPaneModel,
        render::render_git_tui,
        traits::{AiStageHook, GitTuiDataSource},
        types::{
            AiStageOutcome, AiStageRequest, ChangedFile, CommitRequest, DiffViewMode,
            GitChangeArea, GitFileKind, GitFocusPane, GitRepoSnapshot, GitSidebarEditField,
            HunkStageAction, MAX_CHANGED_FILES, MAX_COMMIT_BODY_BYTES, MAX_COMMIT_SUMMARY_BYTES,
        },
    },
    input::{AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard, NoticeTone, StatusBanner},
    sanitize::sanitize_single_line,
};

/// Maximum AI staging instruction length in bytes (`CS-37`).
const MAX_AI_PROMPT_BYTES: usize = 512;

/// Fullscreen auxiliary Git review application (`oms git`).
///
/// Combines a sidebar (unstaged/staged file lists, commit composer, AI staging prompt)
/// with a multi-mode [`DiffPaneModel`] supporting hunk and line-selection staging.
/// Enforces RFC-0001 `R16` via [`AuxiliarySurfaceGuard`].
pub struct GitTuiApp {
    clock: Arc<dyn Clock>,
    guard: AuxiliarySurfaceGuard,
    snapshot: GitRepoSnapshot,
    selected_file_index: usize,
    diff_pane: DiffPaneModel,
    focus: GitFocusPane,
    edit_field: GitSidebarEditField,
    commit_summary: String,
    commit_description: String,
    ai_prompt: String,
    amend: bool,
    pending_discard_key: Option<String>,
    status: Option<StatusBanner>,
    help_open: bool,
}

impl GitTuiApp {
    /// Create a new [`GitTuiApp`] backed by the system wall clock.
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// Create a new [`GitTuiApp`] with a deterministic injectable [`Clock`] (`CS-20`, `CS-52`).
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            guard: AuxiliarySurfaceGuard::new(),
            snapshot: GitRepoSnapshot::default(),
            selected_file_index: 0,
            diff_pane: DiffPaneModel::new(),
            focus: GitFocusPane::Sidebar,
            edit_field: GitSidebarEditField::None,
            commit_summary: String::new(),
            commit_description: String::new(),
            ai_prompt: String::new(),
            amend: false,
            pending_discard_key: None,
            status: None,
            help_open: false,
        }
    }

    /// Return the `R16` surface guard confirming this app cannot synthesize approvals.
    pub const fn surface_guard(&self) -> AuxiliarySurfaceGuard {
        self.guard
    }

    /// Current repository snapshot.
    pub const fn snapshot(&self) -> &GitRepoSnapshot {
        &self.snapshot
    }

    /// Active diff pane model.
    pub const fn diff_pane(&self) -> &DiffPaneModel {
        &self.diff_pane
    }

    /// Mutable reference to the diff pane model.
    pub fn diff_pane_mut(&mut self) -> &mut DiffPaneModel {
        &mut self.diff_pane
    }

    /// Active keyboard focus pane.
    pub const fn focus(&self) -> GitFocusPane {
        self.focus
    }

    /// Active sidebar text edit field.
    pub const fn edit_field(&self) -> GitSidebarEditField {
        self.edit_field
    }

    /// Current commit summary draft.
    pub fn commit_summary(&self) -> &str {
        &self.commit_summary
    }

    /// Current commit description draft.
    pub fn commit_description(&self) -> &str {
        &self.commit_description
    }

    /// Current AI staging instruction draft.
    pub fn ai_prompt(&self) -> &str {
        &self.ai_prompt
    }

    /// Whether amend mode is enabled on the commit composer.
    pub const fn amend(&self) -> bool {
        self.amend
    }

    /// Latest status banner, if any.
    pub const fn status(&self) -> Option<&StatusBanner> {
        self.status.as_ref()
    }

    /// Whether the help overlay is open.
    pub const fn help_open(&self) -> bool {
        self.help_open
    }

    /// Return the currently selected file across unstaged, staged, or `HEAD` lists.
    pub fn selected_file(&self) -> Option<&ChangedFile> {
        self.all_files().get(self.selected_file_index).copied()
    }

    /// Refresh repository state from `source` and load the diff for the selected file.
    pub fn refresh(&mut self, source: &dyn GitTuiDataSource) -> Result<(), TuiAppError> {
        let mut loaded = source.load_snapshot()?;
        loaded.branch = loaded.branch.map(|name| sanitize_single_line(&name));
        loaded.unstaged.truncate(MAX_CHANGED_FILES);
        loaded.staged.truncate(MAX_CHANGED_FILES);
        for file in &mut loaded.unstaged {
            file.path = sanitize_single_line(&file.path);
        }
        for file in &mut loaded.staged {
            file.path = sanitize_single_line(&file.path);
        }
        if let Some(head) = loaded.head_commit.as_mut() {
            head.sha = sanitize_single_line(&head.sha);
            head.subject = sanitize_single_line(&head.subject);
            head.body = sanitize_single_line(&head.body);
            head.author = sanitize_single_line(&head.author);
            head.files.truncate(MAX_CHANGED_FILES);
            for file in &mut head.files {
                file.path = sanitize_single_line(&file.path);
            }
        }

        let previous_key = self
            .selected_file()
            .map(|file| (file.area, file.path.clone()));
        self.snapshot = loaded;
        let files = self.all_files();
        if let Some((prev_area, prev_path)) = previous_key {
            if let Some(pos) = files
                .iter()
                .position(|file| file.area == prev_area && file.path == prev_path)
            {
                self.selected_file_index = pos;
            } else {
                self.selected_file_index =
                    self.selected_file_index.min(files.len().saturating_sub(1));
            }
        } else {
            self.selected_file_index = 0;
        }
        self.load_selected_diff(source)
    }

    /// Execute AI-assisted selective staging via `ai_hook` and refresh from `source`.
    pub fn trigger_ai_stage(
        &mut self,
        instruction: &str,
        source: &mut dyn GitTuiDataSource,
        ai_hook: &mut dyn AiStageHook,
    ) -> Result<AiStageOutcome, TuiAppError> {
        let clean_instruction = sanitize_single_line(instruction).trim().to_owned();
        if clean_instruction.is_empty() {
            return Err(TuiAppError::InvalidInput(
                "AI stage instruction must not be empty".to_owned(),
            ));
        }
        let candidates: Vec<ChangedFile> = self
            .snapshot
            .unstaged
            .iter()
            .filter(|file| file.kind != GitFileKind::Conflicted)
            .cloned()
            .collect();
        let request = AiStageRequest {
            instruction: clean_instruction.clone(),
            unstaged_files: candidates,
        };
        let outcome = ai_hook.stage_by_instruction(&request)?;
        if outcome.staged_hunks == 0 && outcome.whole_files == 0 {
            self.set_status(
                NoticeTone::Warning,
                format!("No changes matched \"{clean_instruction}\""),
            );
        } else {
            self.set_status(
                NoticeTone::Success,
                format!(
                    "AI staged {} hunks + {} whole files ({}/{} files)",
                    outcome.staged_hunks,
                    outcome.whole_files,
                    outcome.matched_files,
                    outcome.total_files
                ),
            );
        }
        self.refresh(source)?;
        Ok(outcome)
    }

    /// Apply the currently selected hunk or line-selection patch action (`stage`/`unstage`/`discard`).
    ///
    /// Discards require two consecutive confirmations for safety.
    pub fn apply_current_hunk_action(
        &mut self,
        discard: bool,
        source: &mut dyn GitTuiDataSource,
    ) -> Result<Option<HunkStageAction>, TuiAppError> {
        let Some(action) = self.diff_pane.build_stage_action(discard) else {
            let reason = if self.diff_pane.is_truncated() {
                "Diff is truncated; hunk staging and discard are disabled"
            } else if self.diff_pane.is_mode_unpatchable() {
                "Authoritative file mode is missing or unsupported; hunk staging and discard are disabled"
            } else {
                "No patchable hunk or selection active"
            };
            self.set_status(NoticeTone::Warning, reason);
            return Ok(None);
        };
        if let Some(confirm_key) = action.discard_confirmation_key() {
            if self.pending_discard_key.as_deref() != Some(confirm_key) {
                self.pending_discard_key = Some(confirm_key.to_owned());
                self.set_status(
                    NoticeTone::Warning,
                    "Discard hunk/selection? Press x again to confirm",
                );
                return Ok(None);
            }
            self.pending_discard_key = None;
        }
        source.apply_hunk_action(&action)?;
        self.diff_pane.clear_selection();
        let label = match &action {
            HunkStageAction::StageHunk { .. } => "Staged hunk",
            HunkStageAction::UnstageHunk { .. } => "Unstaged hunk",
            HunkStageAction::DiscardHunk { .. } => "Discarded hunk",
            HunkStageAction::StageSelection { .. } => "Staged selection",
            HunkStageAction::UnstageSelection { .. } => "Unstaged selection",
            HunkStageAction::DiscardSelection { .. } => "Discarded selection",
        };
        self.set_status(NoticeTone::Success, label);
        self.refresh(source)?;
        Ok(Some(action))
    }

    /// Dispatch a keyboard event and return a non-authoritative [`AppOutcome`] (`R16`).
    pub fn handle_key(
        &mut self,
        key: AppKeyEvent,
        source: &mut dyn GitTuiDataSource,
        ai_hook: Option<&mut dyn AiStageHook>,
    ) -> AppOutcome {
        if key.modifiers.ctrl && key.code == AppKeyCode::Char('c') {
            return AppOutcome::Exit;
        }

        if self.help_open {
            if matches!(key.code, AppKeyCode::Esc | AppKeyCode::Char('?' | 'q')) {
                self.help_open = false;
                return AppOutcome::Continue;
            }
            return AppOutcome::Continue;
        }

        if self.focus == GitFocusPane::Sidebar && self.edit_field != GitSidebarEditField::None {
            return self.handle_sidebar_text_key(key, source, ai_hook);
        }

        match key.code {
            AppKeyCode::Tab | AppKeyCode::BackTab => {
                self.focus = match self.focus {
                    GitFocusPane::Sidebar => GitFocusPane::Diff,
                    GitFocusPane::Diff => GitFocusPane::Sidebar,
                };
                return AppOutcome::Continue;
            }
            AppKeyCode::Esc => {
                if self.focus == GitFocusPane::Diff && self.diff_pane.clear_selection() {
                    return AppOutcome::Continue;
                }
                if self.pending_discard_key.take().is_some() {
                    self.set_status(NoticeTone::Info, "Discard cancelled");
                    return AppOutcome::Continue;
                }
                return AppOutcome::Exit;
            }
            AppKeyCode::Char('q') => return AppOutcome::Exit,
            AppKeyCode::Char('?') => {
                self.help_open = !self.help_open;
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('1') => {
                self.diff_pane.set_mode(DiffViewMode::File);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('2') => {
                self.diff_pane.set_mode(DiffViewMode::Split);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('3') => {
                self.diff_pane.set_mode(DiffViewMode::Inline);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('4') => {
                self.diff_pane.set_mode(DiffViewMode::Hunk);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('v') => {
                self.diff_pane.cycle_mode();
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('w') => {
                self.diff_pane.toggle_wrap();
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('b') => {
                let mode = self.diff_pane.cycle_whitespace();
                self.set_status(
                    NoticeTone::Info,
                    format!("Whitespace mode: {}", mode.label()),
                );
                self.reload_diff_or_status(source);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('r') => {
                if let Err(err) = self.refresh(source) {
                    self.set_error(&err);
                } else {
                    self.set_status(NoticeTone::Info, "Refreshed repository");
                }
                return AppOutcome::Continue;
            }
            AppKeyCode::Char(']') => {
                self.select_relative_file(1, source);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('[') => {
                self.select_relative_file(-1, source);
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('c') => {
                self.focus = GitFocusPane::Sidebar;
                self.edit_field = GitSidebarEditField::CommitSummary;
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('a') => {
                self.focus = GitFocusPane::Sidebar;
                self.edit_field = GitSidebarEditField::AiStagePrompt;
                return AppOutcome::Continue;
            }
            AppKeyCode::Char('A') => {
                self.amend = !self.amend;
                self.set_status(
                    NoticeTone::Info,
                    if self.amend {
                        "Amend mode enabled"
                    } else {
                        "Amend mode disabled"
                    },
                );
                return AppOutcome::Continue;
            }
            AppKeyCode::Down if key.modifiers.alt => {
                if !self.diff_pane.jump_hunk(1) {
                    self.select_relative_file(1, source);
                }
                return AppOutcome::Continue;
            }
            AppKeyCode::Up if key.modifiers.alt => {
                if !self.diff_pane.jump_hunk(-1) {
                    self.select_relative_file(-1, source);
                }
                return AppOutcome::Continue;
            }
            _ => {}
        }

        match self.focus {
            GitFocusPane::Sidebar => self.handle_sidebar_nav_key(key, source),
            GitFocusPane::Diff => self.handle_diff_nav_key(key, source),
        }
    }

    /// Render the split-pane Git review TUI onto a Ratatui [`Frame`].
    pub fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        render_git_tui(self, frame, area);
    }

    pub(super) const fn selected_file_index(&self) -> usize {
        self.selected_file_index
    }

    fn all_files(&self) -> Vec<&ChangedFile> {
        if self.snapshot.is_clean() {
            return self
                .snapshot
                .head_commit
                .as_ref()
                .map_or_default(|head| head.files.iter().collect());
        }
        let mut files =
            Vec::with_capacity(self.snapshot.unstaged.len() + self.snapshot.staged.len());
        files.extend(self.snapshot.unstaged.iter());
        files.extend(self.snapshot.staged.iter());
        files
    }

    fn load_selected_diff(&mut self, source: &dyn GitTuiDataSource) -> Result<(), TuiAppError> {
        let Some(file) = self.selected_file().cloned() else {
            let empty_msg = if self.snapshot.is_clean() && self.snapshot.head_commit.is_none() {
                "No commits yet"
            } else {
                "No changes"
            };
            self.diff_pane.clear(empty_msg);
            return Ok(());
        };
        let payload = source.load_file_diff(&file)?;
        self.diff_pane
            .load_file_with_kind(&file.path, file.area, file.kind, &payload)
    }

    fn reload_diff_or_status(&mut self, source: &dyn GitTuiDataSource) {
        if let Err(err) = self.load_selected_diff(source) {
            self.set_error(&err);
        }
    }

    fn select_relative_file(&mut self, delta: isize, source: &dyn GitTuiDataSource) {
        let total = self.all_files().len();
        if total == 0 {
            return;
        }
        let max_idx = total.saturating_sub(1);
        let next = if delta < 0 {
            self.selected_file_index
                .saturating_sub(delta.unsigned_abs())
        } else {
            self.selected_file_index
                .saturating_add(delta.unsigned_abs())
        }
        .min(max_idx);
        if next != self.selected_file_index {
            self.selected_file_index = next;
            self.pending_discard_key = None;
            self.reload_diff_or_status(source);
        }
    }

    fn handle_sidebar_nav_key(
        &mut self,
        key: AppKeyEvent,
        source: &mut dyn GitTuiDataSource,
    ) -> AppOutcome {
        match key.code {
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.select_relative_file(-1, source);
                AppOutcome::Continue
            }
            AppKeyCode::Down | AppKeyCode::Char('j') => {
                self.select_relative_file(1, source);
                AppOutcome::Continue
            }
            AppKeyCode::Enter | AppKeyCode::Right | AppKeyCode::Char('l') => {
                self.focus = GitFocusPane::Diff;
                AppOutcome::Continue
            }
            AppKeyCode::Space | AppKeyCode::Char('s' | 'u') => {
                self.toggle_stage_selected_file(source);
                AppOutcome::Continue
            }
            AppKeyCode::Delete | AppKeyCode::Char('x') => {
                self.discard_selected_file(source);
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    fn handle_diff_nav_key(
        &mut self,
        key: AppKeyEvent,
        source: &mut dyn GitTuiDataSource,
    ) -> AppOutcome {
        match key.code {
            AppKeyCode::Up | AppKeyCode::Char('k') => {
                self.diff_pane.move_cursor(-1, key.modifiers.shift);
                AppOutcome::Continue
            }
            AppKeyCode::Down | AppKeyCode::Char('j') => {
                self.diff_pane.move_cursor(1, key.modifiers.shift);
                AppOutcome::Continue
            }
            AppKeyCode::PageUp => {
                let page = isize::try_from(self.diff_pane.scroll_mut().viewport_height())
                    .unwrap_or(10)
                    .max(1);
                self.diff_pane.move_cursor(-page, false);
                AppOutcome::Continue
            }
            AppKeyCode::PageDown => {
                let page = isize::try_from(self.diff_pane.scroll_mut().viewport_height())
                    .unwrap_or(10)
                    .max(1);
                self.diff_pane.move_cursor(page, false);
                AppOutcome::Continue
            }
            AppKeyCode::Home | AppKeyCode::Char('g') => {
                self.diff_pane.jump_edge(false);
                AppOutcome::Continue
            }
            AppKeyCode::End | AppKeyCode::Char('G') => {
                self.diff_pane.jump_edge(true);
                AppOutcome::Continue
            }
            AppKeyCode::Left | AppKeyCode::Char('h') => {
                self.diff_pane.scroll_horizontal(-8);
                AppOutcome::Continue
            }
            AppKeyCode::Right | AppKeyCode::Char('l') => {
                self.diff_pane.scroll_horizontal(8);
                AppOutcome::Continue
            }
            AppKeyCode::Enter => {
                if !self.diff_pane.jump_hunk(1) {
                    self.select_relative_file(1, source);
                }
                AppOutcome::Continue
            }
            AppKeyCode::Space | AppKeyCode::Char('s' | 'u') => {
                if let Err(err) = self.apply_current_hunk_action(false, source) {
                    self.set_error(&err);
                }
                AppOutcome::Continue
            }
            AppKeyCode::Char('x') => {
                if let Err(err) = self.apply_current_hunk_action(true, source) {
                    self.set_error(&err);
                }
                AppOutcome::Continue
            }
            AppKeyCode::Delete => {
                self.discard_selected_file(source);
                AppOutcome::Continue
            }
            _ => AppOutcome::Ignored,
        }
    }

    fn handle_sidebar_text_key(
        &mut self,
        key: AppKeyEvent,
        source: &mut dyn GitTuiDataSource,
        ai_hook: Option<&mut dyn AiStageHook>,
    ) -> AppOutcome {
        match key.code {
            AppKeyCode::Esc => {
                self.edit_field = GitSidebarEditField::None;
                return AppOutcome::Continue;
            }
            AppKeyCode::Tab => {
                self.edit_field = match self.edit_field {
                    GitSidebarEditField::CommitSummary => GitSidebarEditField::CommitDescription,
                    GitSidebarEditField::CommitDescription
                    | GitSidebarEditField::AiStagePrompt
                    | GitSidebarEditField::None => GitSidebarEditField::None,
                };
                return AppOutcome::Continue;
            }
            AppKeyCode::Enter => {
                match self.edit_field {
                    GitSidebarEditField::CommitSummary | GitSidebarEditField::CommitDescription => {
                        self.submit_commit(source);
                        self.edit_field = GitSidebarEditField::None;
                    }
                    GitSidebarEditField::AiStagePrompt => {
                        let prompt = self.ai_prompt.clone();
                        self.ai_prompt.clear();
                        self.edit_field = GitSidebarEditField::None;
                        if let Some(hook) = ai_hook {
                            if let Err(err) = self.trigger_ai_stage(&prompt, source, hook) {
                                self.set_error(&err);
                            }
                        } else {
                            self.set_status(
                                NoticeTone::Warning,
                                "AI selective staging hook is not configured",
                            );
                        }
                    }
                    GitSidebarEditField::None => {}
                }
                return AppOutcome::Continue;
            }
            AppKeyCode::Backspace => {
                let target = self.active_text_buffer_mut();
                if let Some(buf) = target {
                    buf.pop();
                }
                return AppOutcome::Continue;
            }
            AppKeyCode::Space => {
                self.push_edit_char(' ');
                return AppOutcome::Continue;
            }
            AppKeyCode::Char(ch) if !key.modifiers.ctrl && !key.modifiers.alt => {
                self.push_edit_char(ch);
                return AppOutcome::Continue;
            }
            _ => {}
        }
        AppOutcome::Continue
    }

    fn active_text_buffer_mut(&mut self) -> Option<&mut String> {
        match self.edit_field {
            GitSidebarEditField::CommitSummary => Some(&mut self.commit_summary),
            GitSidebarEditField::CommitDescription => Some(&mut self.commit_description),
            GitSidebarEditField::AiStagePrompt => Some(&mut self.ai_prompt),
            GitSidebarEditField::None => None,
        }
    }

    fn push_edit_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let (buf, limit) = match self.edit_field {
            GitSidebarEditField::CommitSummary => {
                (&mut self.commit_summary, MAX_COMMIT_SUMMARY_BYTES)
            }
            GitSidebarEditField::CommitDescription => {
                (&mut self.commit_description, MAX_COMMIT_BODY_BYTES)
            }
            GitSidebarEditField::AiStagePrompt => (&mut self.ai_prompt, MAX_AI_PROMPT_BYTES),
            GitSidebarEditField::None => return,
        };
        if buf.len().saturating_add(ch.len_utf8()) <= limit {
            buf.push(ch);
        }
    }

    fn toggle_stage_selected_file(&mut self, source: &mut dyn GitTuiDataSource) {
        let Some(file) = self.selected_file().cloned() else {
            return;
        };
        let paths = vec![file.path.clone()];
        let result = match file.area {
            GitChangeArea::Unstaged => source.stage_files(&paths).map(|()| "Staged"),
            GitChangeArea::Staged => source.unstage_files(&paths).map(|()| "Unstaged"),
            GitChangeArea::Commit => return,
        };
        match result {
            Ok(verb) => {
                self.set_status(NoticeTone::Success, format!("{verb} {}", file.path));
                if let Err(err) = self.refresh(source) {
                    self.set_error(&err);
                }
            }
            Err(err) => self.set_error(&err),
        }
    }

    fn discard_selected_file(&mut self, source: &mut dyn GitTuiDataSource) {
        let Some(file) = self.selected_file().cloned() else {
            return;
        };
        if file.area == GitChangeArea::Commit {
            return;
        }
        let key = format!("file:{:?}:{}", file.area, file.path);
        if self.pending_discard_key.as_deref() != Some(key.as_str()) {
            self.pending_discard_key = Some(key);
            self.set_status(
                NoticeTone::Warning,
                format!("Discard {}? Press Delete/x again to confirm", file.path),
            );
            return;
        }
        self.pending_discard_key = None;
        match source.discard_files(std::slice::from_ref(&file.path)) {
            Ok(()) => {
                self.set_status(NoticeTone::Success, format!("Discarded {}", file.path));
                if let Err(err) = self.refresh(source) {
                    self.set_error(&err);
                }
            }
            Err(err) => self.set_error(&err),
        }
    }

    fn submit_commit(&mut self, source: &mut dyn GitTuiDataSource) {
        let summary = sanitize_single_line(&self.commit_summary).trim().to_owned();
        if summary.is_empty() {
            self.set_status(NoticeTone::Warning, "Commit summary is required");
            return;
        }
        let body = sanitize_single_line(&self.commit_description)
            .trim()
            .to_owned();
        let message = if body.is_empty() {
            summary
        } else {
            format!("{summary}\n\n{body}")
        };
        let stage_all = self.snapshot.staged.is_empty();
        let request = CommitRequest {
            message,
            amend: self.amend,
            stage_all,
        };
        match source.commit(&request) {
            Ok(()) => {
                self.commit_summary.clear();
                self.commit_description.clear();
                let verb = if self.amend {
                    "Amended commit"
                } else {
                    "Created commit"
                };
                self.amend = false;
                self.set_status(NoticeTone::Success, verb);
                if let Err(err) = self.refresh(source) {
                    self.set_error(&err);
                }
            }
            Err(err) => self.set_error(&err),
        }
    }

    fn set_status(&mut self, tone: NoticeTone, text: impl Into<String>) {
        self.status = Some(StatusBanner {
            tone,
            text: sanitize_single_line(&text.into()),
            emitted_at_ms: self.clock.now_unix_ms(),
            sticky: tone == NoticeTone::Error,
        });
    }

    fn set_error(&mut self, err: &TuiAppError) {
        self.set_status(NoticeTone::Error, err.to_string());
    }
}

impl Default for GitTuiApp {
    fn default() -> Self {
        Self::new()
    }
}
