//! Integration tests for split-pane Git review, hunk staging, AI staging, and Ratatui rendering.

#![cfg(feature = "git-tui")]

use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

use oms_sdk::FixedClock;
use oms_tui_apps::{
    AiStageHook, AiStageOutcome, AiStageRequest, AppKeyCode, AppKeyEvent, AppOutcome, ChangedFile,
    CommitRequest, DiffPaneModel, DiffViewMode, DisabledAiStageHook, FileDiffContent,
    GitChangeArea, GitFileKind, GitFileMode, GitFileModes, GitFocusPane, GitRepoSnapshot,
    GitTuiApp, GitTuiDataSource, HunkStageAction, MAX_DIFF_BYTES, MAX_DIFF_LINES, TuiAppError,
    WhitespaceMode, render_to_test_string,
};
use tempfile::TempDir;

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
                modes: GitFileModes::unknown(),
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
                modes: GitFileModes::unknown(),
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
            modes: GitFileModes::unknown(),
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
            modes: GitFileModes::unknown(),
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
            modes: GitFileModes::unknown(),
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

    // Shift-selecting only the pure added row (index 1, between `build:` and `\t@echo done`)
    // anchors with surrounding context, preserves literal tabs, and applies cleanly through Git.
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
        patch.contains("@@ -41,2 +41,3 @@\n build:\n+\t$(CC) -O2 -o app main.c\n \t@echo done\n"),
        "unexpected selection patch: {patch}"
    );

    let makefile_repo = TempGitRepo::init();
    let mut makefile_base = String::new();
    for line_idx in 1..=40 {
        writeln!(makefile_base, "# header {line_idx}").unwrap();
    }
    makefile_base.push_str("build:\n\t@echo done\n");
    makefile_repo.write_file("Makefile", &makefile_base);
    makefile_repo.git(&["add", "Makefile"]);
    makefile_repo.git(&["commit", "-m", "seed Makefile"]);
    makefile_repo.apply_patch(&["--cached"], &patch);
    assert!(
        makefile_repo
            .index_blob("Makefile")
            .contains("build:\n\t$(CC) -O2 -o app main.c\n\t@echo done\n")
    );
    makefile_repo.apply_patch(&["--cached", "--reverse"], &patch);
    assert_eq!(makefile_repo.index_blob("Makefile"), makefile_base);

    // Pure deletion selection anchors with preceding context, preserves literal tabs, and applies
    // cleanly through real `git apply` in both directions.
    let del_diff = concat!("@@ -41,2 +41,1 @@\n", " keep\n", "-\told_tab_cmd\n",);
    pane.load_file(
        "Makefile",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "keep\n\told_tab_cmd\n".to_owned(),
            new_text: "keep\n".to_owned(),
            unified_diff: del_diff.to_owned(),
            modes: GitFileModes::unknown(),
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
        del_patch.contains("@@ -41,2 +41,1 @@\n keep\n-\told_tab_cmd\n"),
        "unexpected deletion selection patch: {del_patch}"
    );

    let mut del_base = String::new();
    for line_idx in 1..=40 {
        writeln!(del_base, "# header {line_idx}").unwrap();
    }
    del_base.push_str("keep\n\told_tab_cmd\n");
    makefile_repo.write_file("Makefile", &del_base);
    makefile_repo.git(&["add", "Makefile"]);
    makefile_repo.git(&["commit", "-m", "seed deletion Makefile"]);
    makefile_repo.apply_patch(&["--cached"], &del_patch);
    assert!(
        !makefile_repo
            .index_blob("Makefile")
            .contains("\told_tab_cmd")
    );
    makefile_repo.apply_patch(&["--cached", "--reverse"], &del_patch);
    assert_eq!(makefile_repo.index_blob("Makefile"), del_base);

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

struct TempGitRepo {
    dir: TempDir,
    _config_dir: TempDir,
    empty_gitconfig: PathBuf,
}

impl TempGitRepo {
    fn init() -> Self {
        let dir = TempDir::new().unwrap();
        let config_dir = TempDir::new().unwrap();
        let empty_gitconfig = config_dir.path().join("empty.gitconfig");
        fs::write(&empty_gitconfig, b"").unwrap();
        let repo = Self {
            dir,
            _config_dir: config_dir,
            empty_gitconfig,
        };
        repo.git(&["init"]);
        repo.git(&["config", "user.name", "OMS"]);
        repo.git(&[
            "config",
            "user.email",
            "25227303+pickpocket@users.noreply.github.com",
        ]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo.git(&["config", "core.eol", "lf"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git_cmd(&self) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(self.root())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.empty_gitconfig)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_PREFIX")
            .env_remove("GIT_EXTERNAL_DIFF")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_CONFIG_COUNT");
        cmd
    }

    fn write_file(&self, rel_path: &str, contents: &str) {
        let full_path = self.root().join(rel_path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full_path, contents.as_bytes()).unwrap();
    }

    fn read_file(&self, rel_path: &str) -> String {
        fs::read_to_string(self.root().join(rel_path)).unwrap()
    }

    fn remove_file(&self, rel_path: &str) {
        fs::remove_file(self.root().join(rel_path)).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.git_cmd().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed (status {:?}):\nstdout: {}\nstderr: {}",
            args,
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn git_diff_no_index_new(&self, rel_path: &str) -> String {
        let output = self
            .git_cmd()
            .args(["diff", "--no-index", "--", "/dev/null", rel_path])
            .output()
            .unwrap();
        assert!(
            output.status.code() == Some(1) || output.status.success(),
            "git diff --no-index failed (status {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr),
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn apply_patch(&self, args: &[&str], patch: &str) {
        let mut child = self
            .git_cmd()
            .arg("apply")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(patch.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "git apply {:?} failed (status {:?}):\nstderr: {}\npatch:\n{}",
            args,
            output.status.code(),
            String::from_utf8_lossy(&output.stderr),
            patch,
        );
    }

    fn apply_patch_strict(&self, args: &[&str], patch: &str) {
        let mut child = self
            .git_cmd()
            .arg("apply")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(patch.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.trim().is_empty(),
            "git apply {:?} failed or warned (status {:?}):\nstderr: {}\npatch:\n{}",
            args,
            output.status.code(),
            stderr,
            patch,
        );
    }

    fn index_blob(&self, rel_path: &str) -> String {
        self.git(&["show", &format!(":{rel_path}")])
    }

    fn index_entry(&self, rel_path: &str) -> Option<String> {
        let listing = self.git(&["ls-files", "-s", "--", rel_path]);
        let trimmed = listing.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }
}

#[test]
fn diff_pane_preserves_create_and_delete_headers_for_real_git_apply() {
    let repo = TempGitRepo::init();
    repo.write_file(
        "src/obsolete.rs",
        "fn old_a() {}\nfn old_b() {}\nfn old_c() {}\n",
    );
    repo.write_file("empty.txt", "");
    repo.git(&["add", "src/obsolete.rs", "empty.txt"]);
    repo.git(&["commit", "-m", "seed tracked files"]);

    // 1. Untracked file via real `git diff --no-index /dev/null <path>`.
    let untracked_body = "pub fn brand_new() {}\npub fn second() {}\n";
    repo.write_file("src/untracked.rs", untracked_body);
    let untracked_diff = repo.git_diff_no_index_new("src/untracked.rs");
    let mut pane = DiffPaneModel::new();
    pane.load_file(
        "src/untracked.rs",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: untracked_body.to_owned(),
            unified_diff: untracked_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: untracked_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for untracked file");
    };
    assert!(
        untracked_patch.contains("new file mode 100644\n--- /dev/null\n+++ b/src/untracked.rs\n")
    );
    repo.apply_patch(&["--cached"], &untracked_patch);
    assert_eq!(repo.index_blob("src/untracked.rs"), untracked_body);
    repo.apply_patch(&["--cached", "--reverse"], &untracked_patch);
    assert!(repo.index_entry("src/untracked.rs").is_none());

    // 2. Added executable file staged in index (`new file mode 100755`): unstage + re-stage.
    let script_body = "#!/bin/sh\necho ok\n";
    let exec_patch = concat!(
        "diff --git a/scripts/run.sh b/scripts/run.sh\n",
        "new file mode 100755\n",
        "--- /dev/null\n",
        "+++ b/scripts/run.sh\n",
        "@@ -0,0 +1,2 @@\n",
        "+#!/bin/sh\n",
        "+echo ok\n",
    );
    repo.apply_patch(&["--cached"], exec_patch);
    let staged_add_diff = repo.git(&["diff", "--cached", "--", "scripts/run.sh"]);
    pane.load_file_with_kind(
        "scripts/run.sh",
        GitChangeArea::Staged,
        GitFileKind::Added,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: script_body.to_owned(),
            unified_diff: staged_add_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::UnstageHunk {
        patch: unstage_added_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected UnstageHunk for staged added file");
    };
    assert!(
        unstage_added_patch.contains("new file mode 100755\n--- /dev/null\n+++ b/scripts/run.sh\n")
    );
    repo.apply_patch(&["--cached", "--reverse"], &unstage_added_patch);
    assert!(repo.index_entry("scripts/run.sh").is_none());
    repo.apply_patch(&["--cached"], &unstage_added_patch);
    assert!(
        repo.index_entry("scripts/run.sh")
            .unwrap()
            .starts_with("100755 ")
    );

    // Partial selection unstage on a staged newly added file removes only the selected line.
    let multi_new = "alpha\nbeta\ngamma\n";
    repo.write_file("src/added.txt", multi_new);
    repo.git(&["add", "src/added.txt"]);
    let added_diff = repo.git(&["diff", "--cached", "--", "src/added.txt"]);
    pane.load_file_with_kind(
        "src/added.txt",
        GitChangeArea::Staged,
        GitFileKind::Added,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: multi_new.to_owned(),
            unified_diff: added_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::UnstageSelection {
        patch: partial_unstage_new,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected UnstageSelection for partial staged new file");
    };
    repo.apply_patch(&["--cached", "--reverse"], &partial_unstage_new);
    assert_eq!(repo.index_blob("src/added.txt"), "beta\ngamma\n");
    repo.git(&["rm", "-f", "--cached", "src/added.txt"]);

    // 3. Deleted tracked file: `git apply --cached` must remove it from the index (not empty it).
    let deleted_body = "fn old_a() {}\nfn old_b() {}\nfn old_c() {}\n";
    repo.remove_file("src/obsolete.rs");
    let deleted_diff = repo.git(&["diff", "--", "src/obsolete.rs"]);
    pane.load_file_with_kind(
        "src/obsolete.rs",
        GitChangeArea::Unstaged,
        GitFileKind::Deleted,
        &FileDiffContent::Text {
            old_text: deleted_body.to_owned(),
            new_text: String::new(),
            unified_diff: deleted_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: delete_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for deleted file");
    };
    assert!(
        delete_patch.contains("deleted file mode 100644\n--- a/src/obsolete.rs\n+++ /dev/null\n")
    );
    repo.apply_patch(&["--cached"], &delete_patch);
    assert!(
        repo.index_entry("src/obsolete.rs").is_none(),
        "deleted file must be removed from index instead of staged as an empty tracked file"
    );
    let cached_status = repo.git(&["diff", "--cached", "--name-status", "--", "src/obsolete.rs"]);
    assert_eq!(cached_status.trim(), "D\tsrc/obsolete.rs");

    // Reversing the delete patch restores the file to the index and working tree.
    repo.apply_patch(&["--cached", "--reverse"], &delete_patch);
    assert_eq!(repo.index_blob("src/obsolete.rs"), deleted_body);

    // Partial selection stage on deleted file removes only row 0 from the index.
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: partial_del_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for partial deleted file");
    };
    repo.apply_patch(&["--cached"], &partial_del_stage);
    assert_eq!(
        repo.index_blob("src/obsolete.rs"),
        "fn old_b() {}\nfn old_c() {}\n"
    );
    repo.git(&["reset", "--", "src/obsolete.rs"]);

    // Discarding the whole deletion recreates the file in the working tree.
    pane.clear_selection();
    let HunkStageAction::DiscardHunk {
        patch: discard_delete_patch,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardHunk for deleted file");
    };
    repo.apply_patch(&["--reverse"], &discard_delete_patch);
    assert_eq!(repo.read_file("src/obsolete.rs"), deleted_body);

    // 4. Existing tracked empty file modified (NOT new/deleted): preserves `--- a/` and `+++ b/`.
    repo.write_file("empty.txt", "filled\n");
    let fill_diff = repo.git(&["diff", "--", "empty.txt"]);
    pane.load_file_with_kind(
        "empty.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Modified,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: "filled\n".to_owned(),
            unified_diff: fill_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: fill_patch, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for modified empty file");
    };
    assert!(fill_patch.contains("--- a/empty.txt\n+++ b/empty.txt\n"));
    assert!(!fill_patch.contains("/dev/null"));
    repo.apply_patch(&["--cached"], &fill_patch);
    assert_eq!(repo.index_blob("empty.txt"), "filled\n");
}

#[test]
fn diff_pane_anchors_top_of_file_selection_patches_for_forward_and_reverse_git_apply() {
    let repo = TempGitRepo::init();
    repo.write_file("top.txt", "first\nsecond\nthird\n");
    repo.git(&["add", "top.txt"]);
    repo.git(&["commit", "-m", "seed top.txt"]);

    // 1. Single pure addition at top of an existing file: stage, unstage, and discard via real Git.
    repo.write_file("top.txt", "inserted\nfirst\nsecond\nthird\n");
    let add_diff = repo.git(&["diff", "--", "top.txt"]);
    let mut pane = DiffPaneModel::new();
    pane.load_file(
        "top.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "first\nsecond\nthird\n".to_owned(),
            new_text: "inserted\nfirst\nsecond\nthird\n".to_owned(),
            unified_diff: add_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        from_row,
        to_row,
        patch: top_add_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for top-of-file pure addition");
    };
    assert_eq!((from_row, to_row), (0, 0));
    assert!(
        !top_add_stage.contains("@@ -0,0"),
        "must not emit line-zero hunk start on existing file: {top_add_stage}"
    );
    assert!(
        top_add_stage.contains("@@ -1,1 +1,2 @@\n+inserted\n first\n"),
        "unexpected anchored top-addition patch: {top_add_stage}"
    );
    repo.apply_patch(&["--cached"], &top_add_stage);
    assert_eq!(
        repo.index_blob("top.txt"),
        "inserted\nfirst\nsecond\nthird\n"
    );
    repo.apply_patch(&["--cached", "--reverse"], &top_add_stage);
    assert_eq!(repo.index_blob("top.txt"), "first\nsecond\nthird\n");

    let HunkStageAction::DiscardSelection {
        patch: top_add_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for top-of-file pure addition");
    };
    repo.apply_patch(&["--reverse"], &top_add_discard);
    assert_eq!(repo.read_file("top.txt"), "first\nsecond\nthird\n");

    // 2. Multiple pure additions at top of existing file: selecting only 1st or only 2nd line
    // works in BOTH forward (`--cached`) and reverse (`--reverse`) directions.
    repo.write_file("top.txt", "add1\nadd2\nfirst\nsecond\nthird\n");
    let multi_add_diff = repo.git(&["diff", "--", "top.txt"]);
    pane.load_file(
        "top.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "first\nsecond\nthird\n".to_owned(),
            new_text: "add1\nadd2\nfirst\nsecond\nthird\n".to_owned(),
            unified_diff: multi_add_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: add1_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for first top added line");
    };
    let HunkStageAction::DiscardSelection {
        patch: add1_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for first top added line");
    };
    repo.apply_patch(&["--cached"], &add1_stage);
    assert_eq!(repo.index_blob("top.txt"), "add1\nfirst\nsecond\nthird\n");
    repo.apply_patch(&["--cached", "--reverse"], &add1_stage);
    repo.apply_patch(&["--reverse"], &add1_discard);
    assert_eq!(repo.read_file("top.txt"), "add2\nfirst\nsecond\nthird\n");

    // Restore working tree and select only row 1 (`+add2`).
    repo.write_file("top.txt", "add1\nadd2\nfirst\nsecond\nthird\n");
    pane.clear_selection();
    pane.move_cursor(1, false);
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: add2_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for second top added line");
    };
    let HunkStageAction::DiscardSelection {
        patch: add2_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for second top added line");
    };
    assert!(!add2_stage.contains("@@ -0,0"));
    repo.apply_patch(&["--cached"], &add2_stage);
    assert_eq!(repo.index_blob("top.txt"), "add2\nfirst\nsecond\nthird\n");
    repo.apply_patch(&["--cached", "--reverse"], &add2_stage);
    repo.apply_patch(&["--reverse"], &add2_discard);
    assert_eq!(repo.read_file("top.txt"), "add1\nfirst\nsecond\nthird\n");

    // 3. Single pure deletion at top of an existing file: stage, unstage, and discard via real Git.
    repo.write_file("top.txt", "second\nthird\n");
    let del_diff = repo.git(&["diff", "--", "top.txt"]);
    pane.load_file(
        "top.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "first\nsecond\nthird\n".to_owned(),
            new_text: "second\nthird\n".to_owned(),
            unified_diff: del_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: top_del_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for top-of-file pure deletion");
    };
    assert!(
        !top_del_stage.contains("+0,0 @@"),
        "must not emit line-zero new hunk start on existing file: {top_del_stage}"
    );
    assert!(
        top_del_stage.contains("@@ -1,2 +1,1 @@\n-first\n second\n"),
        "unexpected anchored top-deletion patch: {top_del_stage}"
    );
    repo.apply_patch(&["--cached"], &top_del_stage);
    assert_eq!(repo.index_blob("top.txt"), "second\nthird\n");
    repo.apply_patch(&["--cached", "--reverse"], &top_del_stage);
    assert_eq!(repo.index_blob("top.txt"), "first\nsecond\nthird\n");

    let HunkStageAction::DiscardSelection {
        patch: top_del_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for top-of-file pure deletion");
    };
    repo.apply_patch(&["--reverse"], &top_del_discard);
    assert_eq!(repo.read_file("top.txt"), "first\nsecond\nthird\n");

    // 4. Multiple pure deletions at top of existing file: selecting only row 0 or only row 1.
    repo.write_file("top.txt", "third\n");
    let multi_del_diff = repo.git(&["diff", "--", "top.txt"]);
    pane.load_file(
        "top.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "first\nsecond\nthird\n".to_owned(),
            new_text: "third\n".to_owned(),
            unified_diff: multi_del_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: del1_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for first top deleted line");
    };
    let HunkStageAction::DiscardSelection {
        patch: del1_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for first top deleted line");
    };
    repo.apply_patch(&["--cached"], &del1_stage);
    assert_eq!(repo.index_blob("top.txt"), "second\nthird\n");
    repo.apply_patch(&["--cached", "--reverse"], &del1_stage);
    repo.apply_patch(&["--reverse"], &del1_discard);
    assert_eq!(repo.read_file("top.txt"), "first\nthird\n");

    // Restore working tree (`third\n`) and select only row 1 (`-second`).
    repo.write_file("top.txt", "third\n");
    pane.clear_selection();
    pane.move_cursor(1, false);
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: del2_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for second top deleted line");
    };
    let HunkStageAction::DiscardSelection {
        patch: del2_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for second top deleted line");
    };
    assert!(!del2_stage.contains("+0,0 @@"));
    repo.apply_patch(&["--cached"], &del2_stage);
    assert_eq!(repo.index_blob("top.txt"), "first\nthird\n");
    repo.apply_patch(&["--cached", "--reverse"], &del2_stage);
    repo.apply_patch(&["--reverse"], &del2_discard);
    assert_eq!(repo.read_file("top.txt"), "second\nthird\n");

    // 5. Multi-hunk boundary selection: selecting a pure addition at the top of hunk 2 must anchor
    // inside hunk 2 rather than leaking line numbers from hunk 1, and cross-hunk selection returns None.
    let mut base_lines = String::new();
    for line_idx in 1..=25 {
        writeln!(base_lines, "line-{line_idx}").unwrap();
    }
    repo.write_file("multi.txt", &base_lines);
    repo.git(&["add", "multi.txt"]);
    repo.git(&["commit", "-m", "seed multi.txt"]);

    let multi_hunk_diff = concat!(
        "diff --git a/multi.txt b/multi.txt\n",
        "--- a/multi.txt\n",
        "+++ b/multi.txt\n",
        "@@ -1,2 +1,2 @@\n",
        "-line-1\n",
        "+edited-1\n",
        " line-2\n",
        "@@ -20,2 +20,3 @@\n",
        "+inserted-before-20\n",
        " line-20\n",
        " line-21\n",
    );
    pane.load_file(
        "multi.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: base_lines.clone(),
            new_text: base_lines.clone(),
            unified_diff: multi_hunk_diff.to_owned(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    // Jump to hunk 2 (row 3: `+inserted-before-20`) and Shift-select just that row.
    assert!(pane.jump_hunk(1));
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: hunk2_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for second-hunk boundary addition");
    };
    assert!(
        hunk2_stage.contains("@@ -20,1 +20,2 @@\n+inserted-before-20\n line-20\n"),
        "unexpected second-hunk selection patch: {hunk2_stage}"
    );
    repo.apply_patch(&["--cached"], &hunk2_stage);
    assert!(
        repo.index_blob("multi.txt")
            .contains("line-19\ninserted-before-20\nline-20\n")
    );
    repo.apply_patch(&["--cached", "--reverse"], &hunk2_stage);
    assert_eq!(repo.index_blob("multi.txt"), base_lines);

    // Extending the selection across the hunk boundary into hunk 1 must refuse patching.
    pane.move_cursor(-2, true);
    assert!(pane.build_stage_action(false).is_none());

    // 6. Top-of-file replacement (`-first` / `+replaced` / ` second`): selecting only `-first`
    // or only `+replaced` anchors cleanly in both forward and reverse directions.
    repo.write_file("top.txt", "replaced\nsecond\nthird\n");
    let replace_diff = repo.git(&["diff", "--", "top.txt"]);
    pane.load_file(
        "top.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "first\nsecond\nthird\n".to_owned(),
            new_text: "replaced\nsecond\nthird\n".to_owned(),
            unified_diff: replace_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: rep_del_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for replacement deletion row");
    };
    let HunkStageAction::DiscardSelection {
        patch: rep_del_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for replacement deletion row");
    };
    repo.apply_patch(&["--cached"], &rep_del_stage);
    assert_eq!(repo.index_blob("top.txt"), "second\nthird\n");
    repo.apply_patch(&["--cached", "--reverse"], &rep_del_stage);
    repo.apply_patch(&["--reverse"], &rep_del_discard);
    assert_eq!(
        repo.read_file("top.txt"),
        "first\nreplaced\nsecond\nthird\n"
    );

    repo.write_file("top.txt", "replaced\nsecond\nthird\n");
    pane.clear_selection();
    pane.move_cursor(1, false);
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: rep_add_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for replacement addition row");
    };
    let HunkStageAction::DiscardSelection {
        patch: rep_add_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for replacement addition row");
    };
    repo.apply_patch(&["--cached"], &rep_add_stage);
    assert_eq!(
        repo.index_blob("top.txt"),
        "first\nreplaced\nsecond\nthird\n"
    );
    repo.apply_patch(&["--cached", "--reverse"], &rep_add_stage);
    assert_eq!(repo.index_blob("top.txt"), "first\nsecond\nthird\n");
    repo.apply_patch(&["--reverse"], &rep_add_discard);
    assert_eq!(repo.read_file("top.txt"), "second\nthird\n");
}

#[test]
fn diff_pane_and_git_tui_refuse_stage_and_discard_on_truncated_tail_change_diffs() {
    // 1. Synthesized diff with > MAX_DIFF_LINES lines containing both a head change and a tail
    // change past line 50,000 (total bytes well below MAX_DIFF_BYTES).
    let tail_lines = MAX_DIFF_LINES + 5;
    let mut old_text = String::with_capacity(tail_lines * 2);
    let mut new_text = String::with_capacity(tail_lines * 2 + 8);
    old_text.push_str("a\n");
    new_text.push_str("b\n");
    for _ in 1..tail_lines.saturating_sub(1) {
        old_text.push_str("x\n");
        new_text.push_str("x\n");
    }
    old_text.push_str("old-tail\n");
    new_text.push_str("new-tail\n");

    let payload = FileDiffContent::Text {
        old_text,
        new_text,
        unified_diff: String::new(),
        modes: GitFileModes::unknown(),
    };

    let mut pane = DiffPaneModel::new();
    pane.load_file("large.txt", GitChangeArea::Unstaged, &payload)
        .unwrap();
    assert!(pane.is_truncated());
    assert_eq!(pane.rows().len(), MAX_DIFF_LINES);
    assert_eq!(pane.hunks().len(), 1);
    assert!(
        pane.hunks()[0].patch.is_empty(),
        "truncated hunks must not expose an applyable partial patch"
    );

    // Refuse hunk stage & discard on truncated synthesized diff.
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());

    // Refuse Shift-selection stage & discard as well.
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());

    // Refuse unstage on truncated staged diff too.
    pane.load_file("large.txt", GitChangeArea::Staged, &payload)
        .unwrap();
    assert!(pane.is_truncated());
    assert!(pane.build_stage_action(false).is_none());
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());

    // 2. Precomputed unified diff exceeding MAX_DIFF_LINES with a tail change after line 50,000.
    let mut unified = String::with_capacity(tail_lines * 3 + 64);
    unified.push_str("diff --git a/large.txt b/large.txt\n--- a/large.txt\n+++ b/large.txt\n");
    writeln!(unified, "@@ -1,{tail_lines} +1,{tail_lines} @@").unwrap();
    unified.push_str("-a\n+b\n");
    for _ in 1..tail_lines.saturating_sub(1) {
        unified.push_str(" x\n");
    }
    unified.push_str("-old-tail\n+new-tail\n");

    let unified_payload = FileDiffContent::Text {
        old_text: String::new(),
        new_text: String::new(),
        unified_diff: unified,
        modes: GitFileModes::unknown(),
    };
    pane.load_file("large.txt", GitChangeArea::Unstaged, &unified_payload)
        .unwrap();
    assert!(pane.is_truncated());
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());

    // 3. End-to-end GitTuiApp refuses both 's' and 'x' on truncated files without calling source.
    let mut source = InMemoryGitSource {
        snapshot: GitRepoSnapshot {
            branch: Some("main".to_owned()),
            unstaged: vec![ChangedFile {
                path: "large.txt".to_owned(),
                area: GitChangeArea::Unstaged,
                kind: GitFileKind::Modified,
                additions: 2,
                deletions: 2,
            }],
            staged: Vec::new(),
            head_commit: None,
        },
        diff_content: payload,
        staged_calls: Vec::new(),
        unstaged_calls: Vec::new(),
        discarded_calls: Vec::new(),
        hunk_actions: Vec::new(),
        commits: Vec::new(),
    };
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();
    assert!(app.diff_pane().is_truncated());
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Tab), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('x'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.hunk_actions, []);
    assert!(
        app.status()
            .unwrap()
            .text
            .to_ascii_lowercase()
            .contains("truncated")
    );
}

#[test]
fn git_tui_propagates_file_kind_headers_for_untracked_added_and_deleted_files() {
    let repo = TempGitRepo::init();
    repo.write_file("src/gone.rs", "fn gone() {}\n");
    repo.git(&["add", "src/gone.rs"]);
    repo.git(&["commit", "-m", "seed gone.rs"]);
    repo.remove_file("src/gone.rs");

    // Untracked synthesized file through GitTuiApp -> applies cleanly with `git apply --cached`.
    let untracked_text = "fn fresh() {}\n";
    let mut source = InMemoryGitSource {
        snapshot: GitRepoSnapshot {
            branch: Some("main".to_owned()),
            unstaged: vec![
                ChangedFile {
                    path: "src/fresh.rs".to_owned(),
                    area: GitChangeArea::Unstaged,
                    kind: GitFileKind::Untracked,
                    additions: 1,
                    deletions: 0,
                },
                ChangedFile {
                    path: "src/gone.rs".to_owned(),
                    area: GitChangeArea::Unstaged,
                    kind: GitFileKind::Deleted,
                    additions: 0,
                    deletions: 1,
                },
            ],
            staged: Vec::new(),
            head_commit: None,
        },
        diff_content: FileDiffContent::Text {
            old_text: String::new(),
            new_text: untracked_text.to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::new_file(GitFileMode::Regular),
        },
        staged_calls: Vec::new(),
        unstaged_calls: Vec::new(),
        discarded_calls: Vec::new(),
        hunk_actions: Vec::new(),
        commits: Vec::new(),
    };

    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Tab), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    let HunkStageAction::StageHunk {
        patch: fresh_patch, ..
    } = &source.hunk_actions[0]
    else {
        panic!("expected StageHunk for untracked file via GitTuiApp");
    };
    repo.apply_patch_strict(&["--cached"], fresh_patch);
    assert_eq!(repo.index_blob("src/fresh.rs"), untracked_text);

    // Switch to the deleted file with synthesized diff and authoritative deleted mode.
    source.diff_content = FileDiffContent::Text {
        old_text: "fn gone() {}\n".to_owned(),
        new_text: String::new(),
        unified_diff: String::new(),
        modes: GitFileModes::deleted_file(GitFileMode::Regular),
    };
    assert_eq!(
        app.handle_key(AppKeyEvent::char(']'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    let HunkStageAction::StageHunk {
        patch: gone_patch, ..
    } = &source.hunk_actions[1]
    else {
        panic!("expected StageHunk for deleted file via GitTuiApp");
    };
    repo.apply_patch_strict(&["--cached"], gone_patch);
    assert!(repo.index_entry("src/gone.rs").is_none());
}

#[test]
fn diff_pane_handles_middle_partial_selections_u0_bounds_no_newline_paths_and_modes() {
    let repo = TempGitRepo::init();

    // 1. Partial MIDDLE selections on newly added (reverse) and deleted (forward) files include
    // both leading and trailing context so standard `git apply` succeeds.
    let three_lines = "alpha\nbeta\ngamma\n";
    repo.write_file("src/added_mid.txt", three_lines);
    repo.git(&["add", "src/added_mid.txt"]);
    let added_mid_diff = repo.git(&["diff", "--cached", "--", "src/added_mid.txt"]);
    let mut pane = DiffPaneModel::new();
    pane.load_file_with_kind(
        "src/added_mid.txt",
        GitChangeArea::Staged,
        GitFileKind::Added,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: three_lines.to_owned(),
            unified_diff: added_mid_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(1, false);
    pane.move_cursor(0, true);
    let HunkStageAction::UnstageSelection {
        patch: unstage_mid_new,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected UnstageSelection for middle row of newly added file");
    };
    repo.apply_patch(&["--cached", "--reverse"], &unstage_mid_new);
    assert_eq!(repo.index_blob("src/added_mid.txt"), "alpha\ngamma\n");
    repo.git(&["rm", "-f", "--cached", "src/added_mid.txt"]);

    repo.write_file("src/deleted_mid.txt", three_lines);
    repo.git(&["add", "src/deleted_mid.txt"]);
    repo.git(&["commit", "-m", "seed deleted_mid.txt"]);
    repo.remove_file("src/deleted_mid.txt");
    let deleted_mid_diff = repo.git(&["diff", "--", "src/deleted_mid.txt"]);
    pane.load_file_with_kind(
        "src/deleted_mid.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Deleted,
        &FileDiffContent::Text {
            old_text: three_lines.to_owned(),
            new_text: String::new(),
            unified_diff: deleted_mid_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(1, false);
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: stage_mid_del,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for middle row of deleted file");
    };
    repo.apply_patch(&["--cached"], &stage_mid_del);
    assert_eq!(repo.index_blob("src/deleted_mid.txt"), "alpha\ngamma\n");
    repo.git(&["reset", "--", "src/deleted_mid.txt"]);

    // 2. Top-of-file 2-line replacement (`-first\n-second\n+new1\n+new2\n ctx3\n`), selecting ONLY
    // `+new2` applies cleanly in both forward and reverse directions (no silent EOF corruption).
    repo.write_file("rep2.txt", "first\nsecond\nctx3\n");
    repo.git(&["add", "rep2.txt"]);
    repo.git(&["commit", "-m", "seed rep2.txt"]);
    repo.write_file("rep2.txt", "new1\nnew2\nctx3\n");
    let rep2_diff = repo.git(&["diff", "--", "rep2.txt"]);
    pane.load_file(
        "rep2.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "first\nsecond\nctx3\n".to_owned(),
            new_text: "new1\nnew2\nctx3\n".to_owned(),
            unified_diff: rep2_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(3, false);
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: rep2_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for +new2 in top 2-line replacement");
    };
    let HunkStageAction::DiscardSelection {
        patch: rep2_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for +new2 in top 2-line replacement");
    };
    repo.apply_patch(&["--cached"], &rep2_stage);
    assert_eq!(repo.index_blob("rep2.txt"), "first\nsecond\nnew2\nctx3\n");
    repo.apply_patch(&["--cached", "--reverse"], &rep2_stage);
    assert_eq!(repo.index_blob("rep2.txt"), "first\nsecond\nctx3\n");
    repo.apply_patch(&["--reverse"], &rep2_discard);
    assert_eq!(repo.read_file("rep2.txt"), "new1\nctx3\n");

    // 3. Middle-of-file Change, pure addition, pure deletion, and bottom-of-file selections.
    repo.write_file("mid.txt", "line1\nold2\nold3\nline4\n");
    repo.git(&["add", "mid.txt"]);
    repo.git(&["commit", "-m", "seed mid.txt"]);
    repo.write_file("mid.txt", "line1\nnew2\nnew3\nline4\n");
    pane.load_file(
        "mid.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "line1\nold2\nold3\nline4\n".to_owned(),
            new_text: "line1\nnew2\nnew3\nline4\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: mid_change_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for middle Change row");
    };
    let HunkStageAction::DiscardSelection {
        patch: mid_change_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for middle Change row");
    };
    repo.apply_patch(&["--cached"], &mid_change_stage);
    assert_eq!(repo.index_blob("mid.txt"), "line1\nnew2\nold3\nline4\n");
    repo.apply_patch(&["--cached", "--reverse"], &mid_change_stage);
    assert_eq!(repo.index_blob("mid.txt"), "line1\nold2\nold3\nline4\n");
    repo.apply_patch(&["--reverse"], &mid_change_discard);
    assert_eq!(repo.read_file("mid.txt"), "line1\nold2\nnew3\nline4\n");

    // Bottom-of-file pure addition & pure deletion.
    repo.write_file("mid.txt", "line1\nold2\nold3\nline4\nbottom5\n");
    let bottom_add_diff = repo.git(&["diff", "--", "mid.txt"]);
    pane.load_file(
        "mid.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "line1\nold2\nold3\nline4\n".to_owned(),
            new_text: "line1\nold2\nold3\nline4\nbottom5\n".to_owned(),
            unified_diff: bottom_add_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: bottom_add_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for bottom pure addition");
    };
    repo.apply_patch(&["--cached"], &bottom_add_stage);
    assert_eq!(
        repo.index_blob("mid.txt"),
        "line1\nold2\nold3\nline4\nbottom5\n"
    );
    repo.apply_patch(&["--cached", "--reverse"], &bottom_add_stage);
    assert_eq!(repo.index_blob("mid.txt"), "line1\nold2\nold3\nline4\n");

    // 4. 1-line existing file vs contextless `-U0` hunk at line 20.
    repo.write_file("single.txt", "old_only\n");
    repo.git(&["add", "single.txt"]);
    repo.git(&["commit", "-m", "seed single.txt"]);
    repo.write_file("single.txt", "new_only\n");
    let single_diff = repo.git(&["diff", "--", "single.txt"]);
    pane.load_file(
        "single.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "old_only\n".to_owned(),
            new_text: "new_only\n".to_owned(),
            unified_diff: single_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: single_del_stage,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection on 1-line file");
    };
    repo.apply_patch(&["--cached"], &single_del_stage);
    assert_eq!(repo.index_blob("single.txt"), "");
    repo.apply_patch(&["--cached", "--reverse"], &single_del_stage);
    assert_eq!(repo.index_blob("single.txt"), "old_only\n");

    let u0_mid_diff = concat!(
        "diff --git a/big.txt b/big.txt\n",
        "--- a/big.txt\n",
        "+++ b/big.txt\n",
        "@@ -20,1 +20,1 @@\n",
        "-line-20\n",
        "+edited-20\n",
    );
    pane.load_file(
        "big.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: String::new(),
            unified_diff: u0_mid_diff.to_owned(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    // Row 0 (`-line-20`) forward has no old-side context and old_line == 20 != 1 -> must refuse.
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());
    // Row 1 (`+edited-20`) reverse has no new-side context and new_line == 20 != 1 -> must refuse.
    pane.clear_selection();
    pane.move_cursor(1, false);
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(true).is_none());

    // 5. `\ No newline at end of file`: synthesized grow, synthesized shrink, and selection anchor.
    repo.write_file("no_nl_grow.txt", "a\nb");
    repo.git(&["add", "no_nl_grow.txt"]);
    repo.git(&["commit", "-m", "seed no_nl_grow.txt"]);
    pane.load_file(
        "no_nl_grow.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "a\nb".to_owned(),
            new_text: "a\nb\nc\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: grow_patch, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized no-newline grow");
    };
    repo.apply_patch(&["--cached"], &grow_patch);
    assert_eq!(repo.index_blob("no_nl_grow.txt"), "a\nb\nc\n");
    repo.apply_patch(&["--cached", "--reverse"], &grow_patch);
    assert_eq!(repo.index_blob("no_nl_grow.txt"), "a\nb");

    // Selection of `+c` on unified diff of `"a\nb"` -> `"a\nb\nc\n"`.
    repo.write_file("no_nl_grow.txt", "a\nb\nc\n");
    let grow_unified = repo.git(&["diff", "--", "no_nl_grow.txt"]);
    pane.load_file(
        "no_nl_grow.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "a\nb".to_owned(),
            new_text: "a\nb\nc\n".to_owned(),
            unified_diff: grow_unified,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.jump_edge(true);
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: grow_sel_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for +c after no-newline EOF line");
    };
    repo.apply_patch(&["--cached"], &grow_sel_patch);
    assert_eq!(repo.index_blob("no_nl_grow.txt"), "a\nb\nc\n");
    repo.apply_patch(&["--cached", "--reverse"], &grow_sel_patch);
    assert_eq!(repo.index_blob("no_nl_grow.txt"), "a\nb");

    // Synthesized shrink: `"a\nb\nc\n"` -> `"a\nb"`.
    repo.write_file("no_nl_shrink.txt", "a\nb\nc\n");
    repo.git(&["add", "no_nl_shrink.txt"]);
    repo.git(&["commit", "-m", "seed no_nl_shrink.txt"]);
    pane.load_file(
        "no_nl_shrink.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "a\nb\nc\n".to_owned(),
            new_text: "a\nb".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: shrink_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized no-newline shrink");
    };
    repo.apply_patch(&["--cached"], &shrink_patch);
    assert_eq!(repo.index_blob("no_nl_shrink.txt"), "a\nb");
    repo.apply_patch(&["--cached", "--reverse"], &shrink_patch);
    assert_eq!(repo.index_blob("no_nl_shrink.txt"), "a\nb\nc\n");

    // 1-line no-newline file `"only"` -> `"inserted\nonly"`, selecting `+inserted`.
    repo.write_file("only_no_nl.txt", "only");
    repo.git(&["add", "only_no_nl.txt"]);
    repo.git(&["commit", "-m", "seed only_no_nl.txt"]);
    repo.write_file("only_no_nl.txt", "inserted\nonly");
    let only_diff = repo.git(&["diff", "--", "only_no_nl.txt"]);
    pane.load_file(
        "only_no_nl.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "only".to_owned(),
            new_text: "inserted\nonly".to_owned(),
            unified_diff: only_diff,
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: only_stage, ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for 1-line no-newline file");
    };
    let HunkStageAction::DiscardSelection {
        patch: only_discard,
        ..
    } = pane.build_stage_action(true).unwrap()
    else {
        panic!("expected DiscardSelection for 1-line no-newline file");
    };
    repo.apply_patch(&["--cached"], &only_stage);
    assert_eq!(repo.index_blob("only_no_nl.txt"), "inserted\nonly");
    repo.apply_patch(&["--cached", "--reverse"], &only_stage);
    assert_eq!(repo.index_blob("only_no_nl.txt"), "only");
    repo.apply_patch(&["--reverse"], &only_discard);
    assert_eq!(repo.read_file("only_no_nl.txt"), "only");

    // 6. Paths with spaces, non-ASCII characters, and quotes, empty path refusal, and invalid
    // octal mode refusal.
    pane.load_file_with_kind(
        "dir/my file.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: "spaced\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::new_file(GitFileMode::Regular),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: spaced_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for spaced path");
    };
    repo.apply_patch(&["--cached"], &spaced_patch);
    assert_eq!(repo.index_blob("dir/my file.txt"), "spaced\n");

    // Cross-platform C-quoted non-ASCII path (legal on NTFS, APFS, and ext4) exercises real
    // `git apply --cached` end-to-end with Git octal escapes on Linux, macOS, and Windows.
    pane.load_file_with_kind(
        "café notes.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: String::new(),
            unified_diff: String::new(),
            modes: GitFileModes::new_file(GitFileMode::Regular),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: empty_unicode_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for empty non-ASCII path file");
    };
    assert!(empty_unicode_patch.contains(
        "diff --git \"a/caf\\303\\251 notes.txt\" \"b/caf\\303\\251 notes.txt\"\nnew file mode 100644\n"
    ));
    repo.apply_patch(&["--cached"], &empty_unicode_patch);
    assert!(repo.index_entry("café notes.txt").is_some());
    repo.apply_patch(&["--cached", "--reverse"], &empty_unicode_patch);
    assert!(repo.index_entry("café notes.txt").is_none());

    pane.load_file_with_kind(
        "café notes.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: "unicode-body\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::new_file(GitFileMode::Regular),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: unicode_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for non-ASCII path file");
    };
    assert!(unicode_patch.contains(
        "diff --git \"a/caf\\303\\251 notes.txt\" \"b/caf\\303\\251 notes.txt\"\nnew file mode 100644\n--- /dev/null\n+++ \"b/caf\\303\\251 notes.txt\"\n"
    ));
    repo.apply_patch(&["--cached"], &unicode_patch);
    assert_eq!(repo.index_blob("café notes.txt"), "unicode-body\n");

    pane.load_file(
        "café notes.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "unicode-body\n".to_owned(),
            new_text: "unicode-updated\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: unicode_mod_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for modified non-ASCII path file");
    };
    assert!(unicode_mod_patch.contains(
        "diff --git \"a/caf\\303\\251 notes.txt\" \"b/caf\\303\\251 notes.txt\"\n--- \"a/caf\\303\\251 notes.txt\"\n+++ \"b/caf\\303\\251 notes.txt\"\n"
    ));
    repo.apply_patch(&["--cached"], &unicode_mod_patch);
    assert_eq!(repo.index_blob("café notes.txt"), "unicode-updated\n");
    repo.apply_patch(&["--cached", "--reverse"], &unicode_mod_patch);
    assert_eq!(repo.index_blob("café notes.txt"), "unicode-body\n");

    // Quoted paths containing `"` verify C-quoted patch headers on all platforms; Git for
    // Windows rejects `"` as an NTFS-illegal path character even under `git apply --cached`,
    // so the live index-apply checks for `"` paths are gated to Unix.
    pane.load_file_with_kind(
        "a\"b.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: String::new(),
            unified_diff: String::new(),
            modes: GitFileModes::new_file(GitFileMode::Regular),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: empty_quoted_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for empty quoted-path file");
    };
    assert!(
        empty_quoted_patch
            .contains("diff --git \"a/a\\\"b.txt\" \"b/a\\\"b.txt\"\nnew file mode 100644\n")
    );
    #[cfg(unix)]
    {
        repo.apply_patch(&["--cached"], &empty_quoted_patch);
        assert!(repo.index_entry("a\"b.txt").is_some());
    }

    pane.load_file_with_kind(
        "x\"y.txt",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: "quoted-body\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::new_file(GitFileMode::Regular),
        },
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: quoted_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for quoted-path file");
    };
    assert!(quoted_patch.contains(
        "diff --git \"a/x\\\"y.txt\" \"b/x\\\"y.txt\"\nnew file mode 100644\n--- /dev/null\n+++ \"b/x\\\"y.txt\"\n"
    ));
    #[cfg(unix)]
    {
        repo.apply_patch(&["--cached"], &quoted_patch);
        assert_eq!(repo.index_blob("x\"y.txt"), "quoted-body\n");
    }

    // Invalid octal mode (`755` instead of `100755`) must fail closed rather than silently staging
    // as `100644` and losing executable/symlink semantics.
    let bad_mode_diff = concat!(
        "diff --git a/mode_invalid.txt b/mode_invalid.txt\n",
        "new file mode 755\n",
        "--- /dev/null\n",
        "+++ b/mode_invalid.txt\n",
        "@@ -0,0 +1,1 @@\n",
        "+ok\n",
    );
    pane.load_file(
        "mode_invalid.txt",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: String::new(),
            new_text: "ok\n".to_owned(),
            unified_diff: bad_mode_diff.to_owned(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert_eq!(pane.hunks()[0].patch, "");
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());

    // Empty path must never emit a corrupt `diff --git a/ b/` patch.
    pane.load_file(
        "",
        GitChangeArea::Unstaged,
        &FileDiffContent::Text {
            old_text: "old\n".to_owned(),
            new_text: "new\n".to_owned(),
            unified_diff: String::new(),
            modes: GitFileModes::unknown(),
        },
    )
    .unwrap();
    assert!(pane.build_stage_action(false).is_none());
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());
}

#[test]
fn diff_pane_synthesizes_executable_and_symlink_lifecycle_patches_for_real_git_apply() {
    let repo = TempGitRepo::init();
    let mut pane = DiffPaneModel::new();

    // 1. Synthesized new executable (`100755`): full create, partial selection create, and reverse.
    let script_body = "#!/bin/sh\necho deploy\n";
    pane.load_file_with_kind(
        "scripts/deploy.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes(
            "",
            script_body,
            "",
            GitFileModes::new_file(GitFileMode::Executable),
        ),
    )
    .unwrap();
    assert!(!pane.is_mode_unpatchable());
    let HunkStageAction::StageHunk {
        patch: new_exec_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized executable creation");
    };
    assert!(
        new_exec_patch.contains("new file mode 100755\n--- /dev/null\n+++ b/scripts/deploy.sh\n"),
        "unexpected executable create patch: {new_exec_patch}"
    );
    repo.apply_patch_strict(&["--cached"], &new_exec_patch);
    assert!(
        repo.index_entry("scripts/deploy.sh")
            .unwrap()
            .starts_with("100755 ")
    );
    assert_eq!(repo.index_blob("scripts/deploy.sh"), script_body);
    repo.apply_patch_strict(&["--cached", "--reverse"], &new_exec_patch);
    assert!(repo.index_entry("scripts/deploy.sh").is_none());

    // Partial selection on synthesized untracked executable preserves `100755`.
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: partial_exec_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for partial synthesized executable");
    };
    assert!(partial_exec_patch.contains("new file mode 100755\n"));
    repo.apply_patch_strict(&["--cached"], &partial_exec_patch);
    assert!(
        repo.index_entry("scripts/deploy.sh")
            .unwrap()
            .starts_with("100755 ")
    );
    assert_eq!(repo.index_blob("scripts/deploy.sh"), "#!/bin/sh\n");
    repo.apply_patch_strict(&["--cached", "--reverse"], &partial_exec_patch);
    assert!(repo.index_entry("scripts/deploy.sh").is_none());

    // 2. Synthesized empty executable (`100755`) create & delete.
    pane.load_file_with_kind(
        "scripts/empty_exec.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes(
            "",
            "",
            "",
            GitFileModes::new_file(GitFileMode::Executable),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: empty_exec_create,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for empty executable creation");
    };
    assert_eq!(
        empty_exec_create,
        "diff --git a/scripts/empty_exec.sh b/scripts/empty_exec.sh\nnew file mode 100755\n"
    );
    repo.apply_patch_strict(&["--cached"], &empty_exec_create);
    assert!(
        repo.index_entry("scripts/empty_exec.sh")
            .unwrap()
            .starts_with("100755 ")
    );

    // Seed both executables into HEAD so we can verify synthesized deletion + reverse restore.
    repo.apply_patch_strict(&["--cached"], &new_exec_patch);
    repo.git(&["commit", "-m", "seed executables"]);

    // 3. Synthesized non-empty executable (`100755`) delete & reverse restore.
    pane.load_file_with_kind(
        "scripts/deploy.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Deleted,
        &FileDiffContent::text_with_modes(
            script_body,
            "",
            "",
            GitFileModes::deleted_file(GitFileMode::Executable),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: del_exec_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized executable deletion");
    };
    assert!(
        del_exec_patch
            .contains("deleted file mode 100755\n--- a/scripts/deploy.sh\n+++ /dev/null\n"),
        "unexpected executable delete patch: {del_exec_patch}"
    );
    repo.apply_patch_strict(&["--cached"], &del_exec_patch);
    assert!(repo.index_entry("scripts/deploy.sh").is_none());
    assert_eq!(
        repo.git(&[
            "diff",
            "--cached",
            "--name-status",
            "--",
            "scripts/deploy.sh"
        ])
        .trim(),
        "D\tscripts/deploy.sh"
    );
    repo.apply_patch_strict(&["--cached", "--reverse"], &del_exec_patch);
    assert!(
        repo.index_entry("scripts/deploy.sh")
            .unwrap()
            .starts_with("100755 ")
    );
    assert_eq!(repo.index_blob("scripts/deploy.sh"), script_body);

    // Synthesized empty executable (`100755`) delete & reverse restore.
    pane.load_file_with_kind(
        "scripts/empty_exec.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Deleted,
        &FileDiffContent::text_with_modes(
            "",
            "",
            "",
            GitFileModes::deleted_file(GitFileMode::Executable),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: del_empty_exec,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized empty executable deletion");
    };
    assert_eq!(
        del_empty_exec,
        "diff --git a/scripts/empty_exec.sh b/scripts/empty_exec.sh\ndeleted file mode 100755\n"
    );
    repo.apply_patch_strict(&["--cached"], &del_empty_exec);
    assert!(repo.index_entry("scripts/empty_exec.sh").is_none());
    repo.apply_patch_strict(&["--cached", "--reverse"], &del_empty_exec);
    assert!(
        repo.index_entry("scripts/empty_exec.sh")
            .unwrap()
            .starts_with("100755 ")
    );

    // 4. Synthesized symlink (`120000`) create, modify, and delete (no trailing newline on target).
    let link_target = "../scripts/deploy.sh";
    pane.load_file_with_kind(
        "bin/current_tool",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes(
            "",
            link_target,
            "",
            GitFileModes::new_file(GitFileMode::Symlink),
        ),
    )
    .unwrap();
    assert!(!pane.is_mode_unpatchable());
    let HunkStageAction::StageHunk {
        patch: new_link_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized symlink creation");
    };
    assert!(
        new_link_patch.contains(
            "new file mode 120000\n--- /dev/null\n+++ b/bin/current_tool\n@@ -0,0 +1,1 @@\n+../scripts/deploy.sh\n\\ No newline at end of file\n"
        ),
        "unexpected symlink create patch: {new_link_patch}"
    );
    repo.apply_patch_strict(&["--cached"], &new_link_patch);
    assert!(
        repo.index_entry("bin/current_tool")
            .unwrap()
            .starts_with("120000 ")
    );
    assert_eq!(repo.index_blob("bin/current_tool"), link_target);
    repo.apply_patch_strict(&["--cached", "--reverse"], &new_link_patch);
    assert!(repo.index_entry("bin/current_tool").is_none());

    // Whole-file selection on a synthesized symlink also emits canonical `new file mode 120000`.
    pane.move_cursor(0, true);
    let HunkStageAction::StageSelection {
        patch: sel_link_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageSelection for whole-file symlink creation");
    };
    repo.apply_patch_strict(&["--cached"], &sel_link_patch);
    assert!(
        repo.index_entry("bin/current_tool")
            .unwrap()
            .starts_with("120000 ")
    );
    repo.git(&["commit", "-m", "seed symlink"]);

    // Synthesized symlink target modification keeps `120000` in both directions.
    let updated_target = "../scripts/deploy_v2.sh";
    pane.load_file_with_kind(
        "bin/current_tool",
        GitChangeArea::Unstaged,
        GitFileKind::Modified,
        &FileDiffContent::text_with_modes(
            link_target,
            updated_target,
            "",
            GitFileModes::existing(GitFileMode::Symlink, GitFileMode::Symlink),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: mod_link_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized symlink target update");
    };
    repo.apply_patch_strict(&["--cached"], &mod_link_patch);
    assert!(
        repo.index_entry("bin/current_tool")
            .unwrap()
            .starts_with("120000 ")
    );
    assert_eq!(repo.index_blob("bin/current_tool"), updated_target);
    repo.apply_patch_strict(&["--cached", "--reverse"], &mod_link_patch);
    assert!(
        repo.index_entry("bin/current_tool")
            .unwrap()
            .starts_with("120000 ")
    );
    assert_eq!(repo.index_blob("bin/current_tool"), link_target);

    // Partial-line selection on a modified symlink unified diff (2 rows: `-old`, `+new`) is refused.
    let mod_link_unified = concat!(
        "diff --git a/bin/current_tool b/bin/current_tool\n",
        "index 1111111..2222222 120000\n",
        "--- a/bin/current_tool\n",
        "+++ b/bin/current_tool\n",
        "@@ -1 +1 @@\n",
        "-../scripts/deploy.sh\n",
        "\\ No newline at end of file\n",
        "+../scripts/deploy_v2.sh\n",
        "\\ No newline at end of file\n",
    );
    pane.load_file(
        "bin/current_tool",
        GitChangeArea::Unstaged,
        &FileDiffContent::text(link_target, updated_target, mod_link_unified),
    )
    .unwrap();
    pane.move_cursor(0, true);
    assert!(pane.build_stage_action(false).is_none());

    // Synthesized symlink (`120000`) delete & reverse restore.
    pane.load_file_with_kind(
        "bin/current_tool",
        GitChangeArea::Unstaged,
        GitFileKind::Deleted,
        &FileDiffContent::text_with_modes(
            link_target,
            "",
            "",
            GitFileModes::deleted_file(GitFileMode::Symlink),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: del_link_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized symlink deletion");
    };
    assert!(
        del_link_patch.contains(
            "deleted file mode 120000\n--- a/bin/current_tool\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-../scripts/deploy.sh\n\\ No newline at end of file\n"
        ),
        "unexpected symlink delete patch: {del_link_patch}"
    );
    repo.apply_patch_strict(&["--cached"], &del_link_patch);
    assert!(repo.index_entry("bin/current_tool").is_none());
    assert_eq!(
        repo.git(&[
            "diff",
            "--cached",
            "--name-status",
            "--",
            "bin/current_tool"
        ])
        .trim(),
        "D\tbin/current_tool"
    );
    repo.apply_patch_strict(&["--cached", "--reverse"], &del_link_patch);
    assert!(
        repo.index_entry("bin/current_tool")
            .unwrap()
            .starts_with("120000 ")
    );
    assert_eq!(repo.index_blob("bin/current_tool"), link_target);

    // 5. Synthesized mode-only change (`100755 -> 100644`) and mode+content change (`100644 -> 100755`).
    pane.load_file_with_kind(
        "scripts/deploy.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Modified,
        &FileDiffContent::text_with_modes(
            script_body,
            script_body,
            "",
            GitFileModes::existing(GitFileMode::Executable, GitFileMode::Regular),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: chmod_only_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized mode-only change");
    };
    repo.apply_patch_strict(&["--cached"], &chmod_only_patch);
    assert!(
        repo.index_entry("scripts/deploy.sh")
            .unwrap()
            .starts_with("100644 ")
    );
    let updated_script = "#!/bin/sh\necho deploy v2\n";
    pane.load_file_with_kind(
        "scripts/deploy.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Modified,
        &FileDiffContent::text_with_modes(
            script_body,
            updated_script,
            "",
            GitFileModes::existing(GitFileMode::Regular, GitFileMode::Executable),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: chmod_and_edit_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for synthesized mode+content change");
    };
    repo.apply_patch_strict(&["--cached"], &chmod_and_edit_patch);
    assert!(
        repo.index_entry("scripts/deploy.sh")
            .unwrap()
            .starts_with("100755 ")
    );
    assert_eq!(repo.index_blob("scripts/deploy.sh"), updated_script);
    repo.apply_patch_strict(&["--cached", "--reverse"], &chmod_and_edit_patch);
    repo.apply_patch_strict(&["--cached", "--reverse"], &chmod_only_patch);
    assert!(
        repo.index_entry("scripts/deploy.sh")
            .unwrap()
            .starts_with("100755 ")
    );

    // 6. Headerless unified diff (`--- /dev/null`) paired with authoritative caller `Executable`.
    let headerless_new =
        "--- /dev/null\n+++ b/scripts/headerless.sh\n@@ -0,0 +1,2 @@\n+#!/bin/sh\n+echo ok\n";
    pane.load_file_with_kind(
        "scripts/headerless.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes(
            "",
            "#!/bin/sh\necho ok\n",
            headerless_new,
            GitFileModes::new_file(GitFileMode::Executable),
        ),
    )
    .unwrap();
    let HunkStageAction::StageHunk {
        patch: headerless_patch,
        ..
    } = pane.build_stage_action(false).unwrap()
    else {
        panic!("expected StageHunk for headerless unified diff with authoritative mode");
    };
    assert!(headerless_patch.contains("new file mode 100755\n"));
    repo.apply_patch_strict(&["--cached"], &headerless_patch);
    assert!(
        repo.index_entry("scripts/headerless.sh")
            .unwrap()
            .starts_with("100755 ")
    );
    repo.apply_patch_strict(&["--cached", "--reverse"], &headerless_patch);

    // 7. End-to-end GitTuiApp stages synthesized executable and symlink creates/deletes cleanly.
    let mut source = InMemoryGitSource {
        snapshot: GitRepoSnapshot {
            branch: Some("main".to_owned()),
            unstaged: vec![
                ChangedFile {
                    path: "scripts/app_exec.sh".to_owned(),
                    area: GitChangeArea::Unstaged,
                    kind: GitFileKind::Untracked,
                    additions: 2,
                    deletions: 0,
                },
                ChangedFile {
                    path: "bin/app_link".to_owned(),
                    area: GitChangeArea::Unstaged,
                    kind: GitFileKind::Untracked,
                    additions: 1,
                    deletions: 0,
                },
                ChangedFile {
                    path: "bin/current_tool".to_owned(),
                    area: GitChangeArea::Unstaged,
                    kind: GitFileKind::Deleted,
                    additions: 0,
                    deletions: 1,
                },
            ],
            staged: Vec::new(),
            head_commit: None,
        },
        diff_content: FileDiffContent::text_with_modes(
            "",
            "#!/bin/sh\necho app\n",
            "",
            GitFileModes::new_file(GitFileMode::Executable),
        ),
        staged_calls: Vec::new(),
        unstaged_calls: Vec::new(),
        discarded_calls: Vec::new(),
        hunk_actions: Vec::new(),
        commits: Vec::new(),
    };
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Tab), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    source.diff_content = FileDiffContent::text_with_modes(
        "",
        "../scripts/app_exec.sh",
        "",
        GitFileModes::new_file(GitFileMode::Symlink),
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char(']'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    source.diff_content = FileDiffContent::text_with_modes(
        link_target,
        "",
        "",
        GitFileModes::deleted_file(GitFileMode::Symlink),
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char(']'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.hunk_actions.len(), 3);
    for action in &source.hunk_actions {
        let HunkStageAction::StageHunk { patch, .. } = action else {
            panic!("expected StageHunk from GitTuiApp");
        };
        repo.apply_patch_strict(&["--cached"], patch);
    }
    assert!(
        repo.index_entry("scripts/app_exec.sh")
            .unwrap()
            .starts_with("100755 ")
    );
    assert!(
        repo.index_entry("bin/app_link")
            .unwrap()
            .starts_with("120000 ")
    );
    assert_eq!(repo.index_blob("bin/app_link"), "../scripts/app_exec.sh");
    assert!(repo.index_entry("bin/current_tool").is_none());
}

#[test]
fn diff_pane_and_git_tui_refuse_unknown_invalid_and_typechange_lifecycle_modes() {
    let mut pane = DiffPaneModel::new();

    // 1. Synthesized Added / Untracked / Deleted without authoritative modes fail closed (never
    // silently default to `100644`), while still rendering diff rows for read-only inspection.
    for (path, area, kind, old_text, new_text) in [
        (
            "scripts/unknown_untracked.sh",
            GitChangeArea::Unstaged,
            GitFileKind::Untracked,
            "",
            "#!/bin/sh\necho hi\n",
        ),
        (
            "scripts/unknown_added.sh",
            GitChangeArea::Staged,
            GitFileKind::Added,
            "",
            "#!/bin/sh\necho hi\n",
        ),
        (
            "bin/unknown_deleted",
            GitChangeArea::Unstaged,
            GitFileKind::Deleted,
            "../scripts/deploy.sh",
            "",
        ),
        (
            "scripts/unknown_empty_new.sh",
            GitChangeArea::Unstaged,
            GitFileKind::Untracked,
            "",
            "",
        ),
        (
            "scripts/unknown_empty_del.sh",
            GitChangeArea::Unstaged,
            GitFileKind::Deleted,
            "",
            "",
        ),
    ] {
        pane.load_file_with_kind(
            path,
            area,
            kind,
            &FileDiffContent::text(old_text, new_text, ""),
        )
        .unwrap();
        assert!(
            pane.is_mode_unpatchable(),
            "expected unknown-mode {path} to be unpatchable"
        );
        for hunk in pane.hunks() {
            assert!(
                hunk.patch.is_empty(),
                "unknown-mode {path} must never expose an applyable patch: {}",
                hunk.patch
            );
        }
        assert!(pane.build_stage_action(false).is_none());
        assert!(pane.build_stage_action(true).is_none());
        if !pane.rows().is_empty() {
            pane.move_cursor(0, true);
            assert!(pane.build_stage_action(false).is_none());
            assert!(pane.build_stage_action(true).is_none());
        }
    }

    // 2. Kind-less `load_file` inferring create/delete from one-sided empty text without modes
    // also fails closed.
    pane.load_file(
        "inferred_new.sh",
        GitChangeArea::Unstaged,
        &FileDiffContent::text("", "#!/bin/sh\n", ""),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    pane.load_file(
        "inferred_del.sh",
        GitChangeArea::Unstaged,
        &FileDiffContent::text("#!/bin/sh\n", "", ""),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    // 3. Headerless unified create/delete diffs without caller modes fail closed.
    let headerless_create = "--- /dev/null\n+++ b/x.sh\n@@ -0,0 +1,1 @@\n+echo hi\n";
    pane.load_file(
        "x.sh",
        GitChangeArea::Unstaged,
        &FileDiffContent::text("", "echo hi\n", headerless_create),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    let headerless_delete = "--- a/x.sh\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-echo hi\n";
    pane.load_file(
        "x.sh",
        GitChangeArea::Unstaged,
        &FileDiffContent::text("echo hi\n", "", headerless_delete),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    // 4. Submodule / gitlink (`160000`), trailing-garbage mode, and binary-diff headers fail closed.
    assert_eq!(
        GitFileMode::parse_octal("100755"),
        Some(GitFileMode::Executable)
    );
    assert_eq!(GitFileMode::parse_octal("100755 extra"), None);
    for unsupported_diff in [
        "diff --git a/sub b/sub\nnew file mode 160000\n--- /dev/null\n+++ b/sub\n@@ -0,0 +1 @@\n+Subproject commit 1111111\n",
        "diff --git a/sub b/sub\ndeleted file mode 160000\n--- a/sub\n+++ /dev/null\n@@ -1 +0,0 @@\n-Subproject commit 1111111\n",
        "diff --git a/sub b/sub\nindex 1111111..2222222 160000\n--- a/sub\n+++ b/sub\n@@ -1 +1 @@\n-Subproject commit 1111111\n+Subproject commit 2222222\n",
        "diff --git a/img.png b/img.png\nnew file mode 100644\nindex 0000000..1234567\nBinary files /dev/null and b/img.png differ\n",
    ] {
        pane.load_file(
            "sub",
            GitChangeArea::Unstaged,
            &FileDiffContent::text("", "", unsupported_diff),
        )
        .unwrap();
        assert!(pane.is_mode_unpatchable());
        assert!(pane.build_stage_action(false).is_none());
        assert!(pane.build_stage_action(true).is_none());
    }

    // 5. Empty symlink create/delete fails closed (symlinks require a non-empty target).
    pane.load_file_with_kind(
        "bin/empty_link",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes("", "", "", GitFileModes::new_file(GitFileMode::Symlink)),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    pane.load_file(
        "bin/empty_link",
        GitChangeArea::Unstaged,
        &FileDiffContent::text(
            "",
            "",
            "diff --git a/bin/empty_link b/bin/empty_link\nnew file mode 120000\n",
        ),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    // 6. Regular <-> symlink typechanges (synthesized, single-header, and real 2-section Git diff)
    // fail closed, and real 2-section diffs parse cleanly without `-- /dev/null` garbage rows.
    pane.load_file_with_kind(
        "item",
        GitChangeArea::Unstaged,
        GitFileKind::Modified,
        &FileDiffContent::text_with_modes(
            "regular\n",
            "target.txt",
            "",
            GitFileModes::existing(GitFileMode::Regular, GitFileMode::Symlink),
        ),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    let two_section_typechange = concat!(
        "diff --git a/item b/item\n",
        "deleted file mode 100644\n",
        "index fa4665e..0000000\n",
        "--- a/item\n",
        "+++ /dev/null\n",
        "@@ -1 +0,0 @@\n",
        "-regular file\n",
        "diff --git a/item b/item\n",
        "new file mode 120000\n",
        "index 0000000..4cbb553\n",
        "--- /dev/null\n",
        "+++ b/item\n",
        "@@ -0,0 +1 @@\n",
        "+target.txt\n",
        "\\ No newline at end of file\n",
    );
    pane.load_file(
        "item",
        GitChangeArea::Unstaged,
        &FileDiffContent::text("regular file\n", "target.txt", two_section_typechange),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert_eq!(pane.rows().len(), 2);
    assert_eq!(pane.rows()[0].old_text, "regular file");
    assert_eq!(pane.rows()[1].new_text, "target.txt");
    assert!(pane.build_stage_action(false).is_none());
    assert!(pane.build_stage_action(true).is_none());

    // 7. Contradictory caller modes vs GitFileKind or unified headers fail closed.
    pane.load_file_with_kind(
        "scripts/bad_kind.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes(
            "",
            "#!/bin/sh\n",
            "",
            GitFileModes::deleted_file(GitFileMode::Executable),
        ),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    let exec_header_diff = concat!(
        "diff --git a/scripts/conflict.sh b/scripts/conflict.sh\n",
        "new file mode 100755\n",
        "--- /dev/null\n",
        "+++ b/scripts/conflict.sh\n",
        "@@ -0,0 +1,1 @@\n",
        "+#!/bin/sh\n",
    );
    pane.load_file_with_kind(
        "scripts/conflict.sh",
        GitChangeArea::Unstaged,
        GitFileKind::Untracked,
        &FileDiffContent::text_with_modes(
            "",
            "#!/bin/sh\n",
            exec_header_diff,
            GitFileModes::new_file(GitFileMode::Regular),
        ),
    )
    .unwrap();
    assert!(pane.is_mode_unpatchable());
    assert!(pane.build_stage_action(false).is_none());

    // 8. End-to-end GitTuiApp refuses 's' and 'x' on unknown-mode synthesized untracked files
    // without invoking apply_hunk_action, and reports a warning banner.
    let mut source = InMemoryGitSource {
        snapshot: GitRepoSnapshot {
            branch: Some("main".to_owned()),
            unstaged: vec![ChangedFile {
                path: "scripts/no_mode.sh".to_owned(),
                area: GitChangeArea::Unstaged,
                kind: GitFileKind::Untracked,
                additions: 1,
                deletions: 0,
            }],
            staged: Vec::new(),
            head_commit: None,
        },
        diff_content: FileDiffContent::text("", "#!/bin/sh\n", ""),
        staged_calls: Vec::new(),
        unstaged_calls: Vec::new(),
        discarded_calls: Vec::new(),
        hunk_actions: Vec::new(),
        commits: Vec::new(),
    };
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let mut app = GitTuiApp::with_clock(clock);
    app.refresh(&source).unwrap();
    assert!(app.diff_pane().is_mode_unpatchable());
    assert_eq!(
        app.handle_key(AppKeyEvent::plain(AppKeyCode::Tab), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('s'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(
        app.handle_key(AppKeyEvent::char('x'), &mut source, None),
        AppOutcome::Continue
    );
    assert_eq!(source.hunk_actions, []);
    assert!(
        app.status()
            .unwrap()
            .text
            .to_ascii_lowercase()
            .contains("file mode")
    );
}
