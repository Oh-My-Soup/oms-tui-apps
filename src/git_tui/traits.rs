//! Dependency-injection traits for `git_tui` (`CS-29`, `CS-34`).
//!
//! Host applications (such as `oms-next`) provide concrete Git and AI-staging adapters
//! implementing these traits so `oms-tui-apps` stays decoupled from `oms-engine` and
//! sibling tool crates.

use crate::{
    error::TuiAppError,
    git_tui::types::{
        AiStageOutcome, AiStageRequest, ChangedFile, CommitRequest, FileDiffContent,
        GitRepoSnapshot, HunkStageAction,
    },
};

/// Injected repository data source and mutation port for [`crate::git_tui::GitTuiApp`].
///
/// Read methods are required; mutating methods default to fail-closed rejection (`CS-34`)
/// so read-only review hosts do not accidentally permit staging, discarding, or commits.
pub trait GitTuiDataSource: Send {
    /// Load the current branch, staged/unstaged files, and optional `HEAD` commit summary.
    fn load_snapshot(&self) -> Result<GitRepoSnapshot, TuiAppError>;

    /// Load the diff content for a single selected file.
    fn load_file_diff(&self, file: &ChangedFile) -> Result<FileDiffContent, TuiAppError>;

    /// Stage the specified repository-relative paths (empty slice means stage all).
    fn stage_files(&mut self, _paths: &[String]) -> Result<(), TuiAppError> {
        Err(TuiAppError::Rejected(
            "staging is disabled on this read-only GitTuiDataSource".to_owned(),
        ))
    }

    /// Unstage the specified repository-relative paths (empty slice means unstage all).
    fn unstage_files(&mut self, _paths: &[String]) -> Result<(), TuiAppError> {
        Err(TuiAppError::Rejected(
            "unstaging is disabled on this read-only GitTuiDataSource".to_owned(),
        ))
    }

    /// Discard working-tree changes for the specified paths.
    fn discard_files(&mut self, _paths: &[String]) -> Result<(), TuiAppError> {
        Err(TuiAppError::Rejected(
            "discarding changes is disabled on this read-only GitTuiDataSource".to_owned(),
        ))
    }

    /// Apply a hunk-level or line-selection staging/unstaging/discard patch.
    fn apply_hunk_action(&mut self, _action: &HunkStageAction) -> Result<(), TuiAppError> {
        Err(TuiAppError::Rejected(
            "hunk staging is disabled on this read-only GitTuiDataSource".to_owned(),
        ))
    }

    /// Create or amend a Git commit using the prepared commit message.
    fn commit(&mut self, _request: &CommitRequest) -> Result<(), TuiAppError> {
        Err(TuiAppError::Rejected(
            "committing is disabled on this read-only GitTuiDataSource".to_owned(),
        ))
    }
}

/// Optional AI-assisted selective staging hook injected by the host (`CS-29`).
pub trait AiStageHook: Send {
    /// Filter unstaged working-tree changes matching `request.instruction` and stage them.
    fn stage_by_instruction(
        &mut self,
        request: &AiStageRequest,
    ) -> Result<AiStageOutcome, TuiAppError>;
}

/// Fail-closed default [`AiStageHook`] used when AI staging is not configured (`CS-34`).
#[derive(Debug, Default, Clone, Copy)]
pub struct DisabledAiStageHook;

impl AiStageHook for DisabledAiStageHook {
    fn stage_by_instruction(
        &mut self,
        _request: &AiStageRequest,
    ) -> Result<AiStageOutcome, TuiAppError> {
        Err(TuiAppError::Rejected(
            "AI selective staging hook is not configured".to_owned(),
        ))
    }
}
