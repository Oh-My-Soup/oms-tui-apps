//! Integration tests for split-pane Git review, hunk staging, AI staging, and Ratatui rendering.

#![cfg(feature = "git-tui")]

use std::sync::Arc;

use oms_sdk::FixedClock;
use oms_tui_apps::{
    AiStageHook, AiStageOutcome, AiStageRequest, AppKeyCode, AppKeyEvent, AppOutcome, ChangedFile,
    CommitRequest, DiffPaneModel, DiffViewMode, DisabledAiStageHook, FileDiffContent,
    GitChangeArea, GitFileKind, GitFocusPane, GitRepoSnapshot, GitTuiApp, GitTuiDataSource,
    HunkStageAction, MAX_DIFF_BYTES, TuiAppError, WhitespaceMode, render_to_test_string,
};

struct InMemoryGitSource {
    snapshot: GitRepoSnapshot,
    diff_content: FileDiffContent,
    staged_calls: Vec<Vec<String>>,
    unstaged_calls: Vec<Vec<String>>,
    discarded_calls: Vec<Vec<String>>,
    hunk_actions: Vec<HunkStageAction>,
    commits: Vec<CommitRequest>,
}

impl InMemoryGitSource {
    fn sample() -> Self {
        Self {
            snapshot: GitRepoSnapshot {
                branch: Some("main\x1b[31m-injected\x1b[0m".to_owned()),
                unstaged: vec![ChangedFile {
                    path: "src/app.rs".to_owned(),
                    area: GitChangeArea::Unstaged,
                    kind: GitFileKind::Modified,
                    additions: 2,
                    deletions: 1,
                }],
                staged: vec![ChangedFile {
                    path: "README.md".to_owned(),
                    area: GitChangeArea::Staged,
                    kind: GitFileKind::Modified,
                    additions: 1,
                    deletions: 0,
                }],
                head_commit: None,
            },
            diff_content: FileDiffContent::Text {
                old_text: "fn main() {\n    old_line();\n}\n".to_owned(),
                new_text: "fn main() {\n    new_line();\n    extra_line();\n}\n".to_owned(),
                unified_diff: concat!(
                    "@@ -1,3 +1,4 @@\n",
                    " fn main() {\n",
                    "-    old_line();\x1b]52;c;ZXZpbA==\x07\n",
                    "+    new_line();\x1b[2J\n",
                    "+    extra_line();\u{202E}\n",
                    " }\n",
                )
                .to_owned(),
            },
            staged_calls: Vec::new(),
            unstaged_calls: Vec::new(),
            discarded_calls: Vec::new(),
            hunk_actions: Vec::new(),
            commits: Vec::new(),
        }
    }
}

impl GitTuiDataSource for InMemoryGitSource {
    fn load_snapshot(&self) -> Result<GitRepoSnapshot, TuiAppError> {
        Ok(self.snapshot.clone())
    }

    fn load_file_diff(&self, _file: &ChangedFile) -> Result<FileDiffContent, TuiAppError> {
        Ok(self.diff_content.clone())
    }

    fn stage_files(&mut self, paths: &[String]) -> Result<(), TuiAppError> {
        self.staged_calls.push(paths.to_vec());
        Ok(())
    }

    fn unstage_files(&mut self, paths: &[String]) -> Result<(), TuiAppError> {
        self.unstaged_calls.push(paths.to_vec());
        Ok(())
    }

    fn discard_files(&mut self, paths: &[String]) -> Result<(), TuiAppError> {
        self.discarded_calls.push(paths.to_vec());
        Ok(())
    }

    fn apply_hunk_action(&mut self, action: &HunkStageAction) -> Result<(), TuiAppError> {
        self.hunk_actions.push(action.clone());
        Ok(())
    }

    fn commit(&mut self, request: &CommitRequest) -> Result<(), TuiAppError> {
        self.commits.push(request.clone());
        Ok(())
    }
}

struct ReadOnlyGitSource;

impl GitTuiDataSource for ReadOnlyGitSource {
    fn load_snapshot(&self) -> Result<GitRepoSnapshot, TuiAppError> {
        Ok(GitRepoSnapshot::default())
    }

    fn load_file_diff(&self, _file: &ChangedFile) -> Result<FileDiffContent, TuiAppError> {
        Ok(FileDiffContent::Empty)
    }
}

struct StubAiStageHook {
    requests: Vec<AiStageRequest>,
}

impl AiStageHook for StubAiStageHook {
    fn stage_by_instruction(
        &mut self,
        request: &AiStageRequest,
    ) -> Result<AiStageOutcome, TuiAppError> {
        self.requests.push(request.clone());
        Ok(AiStageOutcome {
            matched_files: 1,
            total_files: request.unstaged_files.len(),
            staged_hunks: 1,
            total_hunks: 2,
            whole_files: 0,
        })
    }
}

#[test]
fn git_tui_renders_split_pane_and_sanitizes_terminal_escapes() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut source = InMemoryGitSource::sample();
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();

    let rendered = render_to_test_string(120, 28, |frame| {
        let area = frame.area();
        app.render(frame, area);
    })
    .unwrap();

    assert!(rendered.contains("main-injected"));
    assert!(rendered.contains("src/app.rs"));
    assert!(rendered.contains("new_line();"));
    assert!(!rendered.contains('\x1b'));
    assert!(!rendered.contains('\u{202E}'));

    // Narrow and tiny terminals must render cleanly without panicking.
    for (width, height) in [(48, 16), (12, 6), (4, 3)] {
        let small = render_to_test_string(width, height, |frame| {
            let area = frame.area();
            app.render(frame, area);
        })
        .unwrap();
        assert!(!small.contains('\x1b'));
    }

    // Exercise view mode cycling across Inline, Hunk, and File modes.
    for key_ch in ['3', '4', '1', '2'] {
        assert_eq!(
            app.handle_key(AppKeyEvent::char(key_ch), &mut source, None),
            AppOutcome::Continue
        );
        let frame_out = render_to_test_string(100, 24, |frame| {
            let area = frame.area();
            app.render(frame, area);
        })
        .unwrap();
        assert_ne!(frame_out, "");
    }
}

#[test]
fn git_tui_stages_hunks_and_requires_two_presses_to_discard() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut source = InMemoryGitSource::sample();
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();

    // Switch to diff pane and stage active hunk with 's'.
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Tab), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(app.focus(), GitFocusPane::Diff);
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.hunk_actions.len(), 1);
    assert!(matches!(
        source.hunk_actions[0],
        HunkStageAction::StageHunk { hunk_index: 0, .. }
    ));

    // First discard press asks for confirmation without mutating the repository.
    assert_eq!(
        app.handle_key(AppKeyEvent::char('x'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.hunk_actions.len(), 1);

    // Second discard press commits the DiscardHunk action.
    assert_eq!(
        app.handle_key(AppKeyEvent::char('x'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.hunk_actions.len(), 2);
    assert!(matches!(
        source.hunk_actions[1],
        HunkStageAction::DiscardHunk { hunk_index: 0, .. }
    ));
}

#[test]
fn git_tui_invokes_ai_stage_hook_and_submits_commit_message() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut source = InMemoryGitSource::sample();
    let mut ai_hook = StubAiStageHook {
        requests: Vec::new(),
    };
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();

    // Open AI staging prompt ('a'), type instruction, press Enter.
    assert_eq!(
        app.handle_key(AppKeyEvent::char('a'), &mut source, Some(&mut ai_hook)),
        AppOutcome::Continue
    );
    for ch in "stage refactor".chars() {
        assert_eq!(
            app.handle_key(AppKeyEvent::char(ch), &mut source, Some(&mut ai_hook)),
            AppOutcome::Continue
        );
    }
    assert_eq!(
        app.handle_key(
            AppKeyEvent::plain(AppKeyCode::Enter),
            &mut source,
            Some(&mut ai_hook)
        ),
        AppOutcome::Continue
    );
    assert_eq!(ai_hook.requests.len(), 1);
    assert_eq!(ai_hook.requests[0].instruction, "stage refactor");

    // Open commit composer ('c'), type summary, press Enter.
    assert_eq!(
        app.handle_key(AppKeyEvent::char('c'), &mut source, None),
        AppOutcome::Continue
    );
    for ch in "feat: update app".chars() {
        assert_eq!(
            app.handle_key(AppKeyEvent::char(ch), &mut source, None),
            AppOutcome::Continue
        );
    }
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Enter), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.commits.len(), 1);
    assert_eq!(source.commits[0].message, "feat: update app");
    assert!(!source.commits[0].amend);
}

#[test]
fn diff_pane_rejects_oversized_payload_and_disables_patches_when_ignoring_whitespace() {
    let mut pane = DiffPaneModel::new();
    let oversized = "a".repeat(MAX_DIFF_BYTES + 1);
    let err = pane
        .load_file(
            "huge.txt",
            GitChangeArea::Unstaged,
            &FileDiffContent::Text {
                old_text: String::new(),
                new_text: oversized,
                unified_diff: String::new(),
            },
        )
        .unwrap_err();
    assert!(matches!(err, TuiAppError::CapacityExceeded { .. }));

    pane.load_file(
        "small.rs",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "let x = 1;\n".to_owned(),
            new_text: "let x = 2;\n".to_owned(),
            unified_diff: String::new(),
        },
    )
    .unwrap();
    assert_eq!(pane.mode(), DiffViewMode::Split);
    assert!(pane.build_stage_action(false).is_some());

    assert_eq!(pane.cycle_whitespace(), WhitespaceMode::IgnoreWhitespace);
    assert!(pane.build_stage_action(false).is_none());
}

#[test]
fn diff_pane_shift_selection_builds_line_selection_stage_and_discard_patches() {
    let mut pane = DiffPaneModel::new();
    pane.load_file(
        "src/lib.rs",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "line1\nold2\nold3\n".to_owned(),
            new_text: "line1\nnew2\nnew3\n".to_owned(),
            unified_diff: String::new(),
        },
    )
    .unwrap();

    // Extend Shift-selection from row 1 to row 2.
    pane.move_cursor(1, true);
    let stage = pane.build_stage_action(false).unwrap();
    assert!(matches!(
        stage,
        HunkStageAction::StageSelection {
            from_row: 1,
            to_row: 2,
            ..
        }
    ));
    let discard = pane.build_stage_action(true).unwrap();
    assert!(matches!(
        discard,
        HunkStageAction::DiscardSelection {
            from_row: 1,
            to_row: 2,
            ..
        }
    ));
    assert!(pane.clear_selection());
    assert!(!pane.clear_selection());
}

#[test]
fn diff_pane_preserves_tabs_in_patches_anchors_pure_additions_and_disables_file_mode_staging() {
    let mut pane = DiffPaneModel::new();
    let tab_diff = concat!(
        "@@ -41,2 +41,3 @@\n",
        " build:\n",
        "+\t$(CC) -O2 -o app main.c\n",
        " \t@echo done\n",
    );
    pane.load_file(
        "Makefile",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "build:\n\t@echo done\n".to_owned(),
            new_text: "build:\n\t$(CC) -O2 -o app main.c\n\t@echo done\n".to_owned(),
            unified_diff: tab_diff.to_owned(),
        },
    )
    .unwrap();

    // Display rows expand tabs for terminal alignment, while hunk patch preserves literal tabs.
    assert_eq!(pane.rows()[1].new_text, "    $(CC) -O2 -o app main.c");
    assert!(
        pane.hunks()[0]
            .patch
            .contains("+\t$(CC) -O2 -o app main.c\n")
    );
    assert!(pane.hunks()[0].patch.contains(" \t@echo done\n"));

    // Shift-selecting only the pure added row (index 1, after old line 41) emits `@@ -41,0 +42,1 @@`
    // and preserves the literal tab inside the synthesized selection patch.
    pane.move_cursor(0, true);
    let action = pane.build_stage_action(false).unwrap();
    let HunkStageAction::StageSelection {
        from_row,
        to_row,
        patch,
        ..
    } = action
    else {
        panic!("expected StageSelection for single Shift-selected added line");
    };
    assert_eq!((from_row, to_row), (1, 1));
    assert!(
        patch.contains("@@ -41,0 +42,1 @@\n+\t$(CC) -O2 -o app main.c\n"),
        "unexpected selection patch: {patch}"
    );

    // Pure deletion selection derives the new-side anchor from the preceding row as well.
    let del_diff = concat!("@@ -41,2 +41,1 @@\n", " keep\n", "-\told_tab_cmd\n",);
    pane.load_file(
        "Makefile",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "keep\n\told_tab_cmd\n".to_owned(),
            new_text: "keep\n".to_owned(),
            unified_diff: del_diff.to_owned(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let del_action = pane.build_stage_action(false).unwrap();
    let HunkStageAction::StageSelection {
        patch: del_patch, ..
    } = del_action
    else {
        panic!("expected StageSelection for pure deleted line");
    };
    assert!(
        del_patch.contains("@@ -42,1 +41,0 @@\n-\told_tab_cmd\n"),
        "unexpected deletion selection patch: {del_patch}"
    );

    // Switching to File mode disables row-based selection and hunk staging so file_lines cursor
    // never indexes into diff rows.
    pane.set_mode(DiffViewMode::File);
    assert!(pane.selection().is_none());
    assert!(pane.build_stage_action(false).is_none());
}

#[test]
fn read_only_git_source_and_disabled_ai_hook_fail_closed() {
    let mut ro = ReadOnlyGitSource;
    assert!(matches!(
        ro.stage_files(&["a.rs".to_owned()]),
        Err(TuiAppError::Rejected(_))
    ));
    assert!(matches!(
        ro.discard_files(&["a.rs".to_owned()]),
        Err(TuiAppError::Rejected(_))
    ));

    let mut disabled = DisabledAiStageHook;
    let err = disabled
        .stage_by_instruction(&AiStageRequest {
            instruction: "everything".to_owned(),
            unstaged_files: Vec::new(),
        })
        .unwrap_err();
    assert!(matches!(err, TuiAppError::Rejected(_)));
}
