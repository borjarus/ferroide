//! `GitVcsService` on real repositories created with the git CLI.

mod common;

use std::{collections::HashMap, path::PathBuf, time::Instant};

use common::{Repo, block_on, git_in};
use ferro_services::{
    ChangeKind, CommitRequest, DEFAULT_CHANGELIST, LineChangeKind, LogFilter, PartialFile,
    PushOptions, RepositoryState, ResetMode, UNVERSIONED_CHANGELIST, VcsEvent, VcsService,
    apply_line_changes,
};
use ferro_vcs::{GitOptions, GitVcsService, NoRepository};

fn kinds(vcs: &GitVcsService) -> HashMap<String, ChangeKind> {
    block_on(vcs.changes())
        .unwrap()
        .into_iter()
        .map(|c| (c.relative, c.kind))
        .collect()
}

#[test]
fn a_folder_outside_a_repository_has_no_service() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        GitVcsService::open(&[dir.path().to_path_buf()])
            .unwrap()
            .is_none()
    );
    let none = NoRepository::default();
    assert_eq!(none.repository_root(), None);
    assert!(block_on(none.changes()).unwrap().is_empty());
    assert!(block_on(none.log(10)).unwrap().is_empty());
}

#[test]
fn status_reports_every_kind_of_change() {
    let repo = Repo::new();
    repo.write(".gitignore", "target/\n*.log\n");
    repo.write("src/main.rs", "fn main() {}\n");
    repo.write("src/lib.rs", "pub fn lib() {}\n");
    repo.write(
        "old_name.txt",
        "a file that will be renamed\nwith some lines\nof text\n",
    );
    repo.write("gone.txt", "deleted soon\n");
    repo.commit_all("initial");

    repo.write("src/main.rs", "fn main() { println!(); }\n");
    std::fs::remove_file(repo.path("gone.txt")).unwrap();
    repo.write("staged_new.rs", "// new\n");
    repo.git(&["add", "staged_new.rs"]);
    repo.git(&["mv", "old_name.txt", "new_name.txt"]);
    repo.write("notes/todo.md", "- one\n");
    repo.write("notes/deep/idea.md", "- two\n");
    repo.write("target/debug/out.bin", "ignored\n");
    repo.write("build.log", "ignored\n");

    let vcs = repo.service();
    let changes = block_on(vcs.changes()).unwrap();
    let by_rel: HashMap<&str, _> = changes.iter().map(|c| (c.relative.as_str(), c)).collect();
    assert_eq!(by_rel["src/main.rs"].kind, ChangeKind::Modified);
    assert_eq!(by_rel["gone.txt"].kind, ChangeKind::Deleted);
    assert_eq!(by_rel["staged_new.rs"].kind, ChangeKind::Added);
    assert_eq!(by_rel["new_name.txt"].kind, ChangeKind::Renamed);
    assert_eq!(
        by_rel["new_name.txt"].old_relative.as_deref(),
        Some("old_name.txt")
    );
    assert!(!by_rel.contains_key("old_name.txt"), "{changes:#?}");
    // Untracked files one by one, not their folder; ignored ones absent.
    assert_eq!(by_rel["notes/todo.md"].kind, ChangeKind::Untracked);
    assert_eq!(by_rel["notes/deep/idea.md"].kind, ChangeKind::Untracked);
    assert_eq!(by_rel["notes/todo.md"].changelist, UNVERSIONED_CHANGELIST);
    assert_eq!(by_rel["src/main.rs"].changelist, DEFAULT_CHANGELIST);
    assert!(
        !by_rel
            .keys()
            .any(|k| k.starts_with("target") || k.ends_with(".log"))
    );
    assert_eq!(changes.len(), 6, "{changes:#?}");
    // Absolute paths.
    assert_eq!(by_rel["src/main.rs"].path, repo.path("src/main.rs"));
    assert_eq!(vcs.repository_root().unwrap(), repo.root);
}

/// main: c1 – c2 ───── merge – c5
///          \– f1 – f2 –/
fn history(repo: &Repo) -> HashMap<&'static str, String> {
    let mut ids = HashMap::new();
    repo.write("a.txt", "one\n");
    ids.insert("c1", repo.commit_all("c1: start"));
    repo.write("a.txt", "one\ntwo\n");
    ids.insert("c2", repo.commit_all("c2: second line"));
    repo.git(&["switch", "-q", "-c", "feature"]);
    repo.write("b.txt", "feature\n");
    ids.insert("f1", repo.commit_all("f1: feature file"));
    repo.write("b.txt", "feature\nmore\n");
    repo.git(&[
        "-c",
        "user.name=Grace Hopper",
        "-c",
        "user.email=grace@example.com",
        "add",
        "-A",
    ]);
    repo.git(&[
        "-c",
        "user.name=Grace Hopper",
        "-c",
        "user.email=grace@example.com",
        "commit",
        "-q",
        "-m",
        "f2: more feature\n\nWith a body mentioning PARSER.",
    ]);
    ids.insert("f2", repo.head());
    repo.git(&["switch", "-q", "main"]);
    repo.write("c.txt", "main only\n");
    ids.insert("c3", repo.commit_all("c3: main only"));
    repo.git(&["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);
    ids.insert("merge", repo.head());
    repo.write("a.txt", "one\ntwo\nthree\n");
    ids.insert("c5", repo.commit_all("c5: third line"));
    repo.git(&["tag", "v1", &ids["c2"]]);
    ids
}

#[test]
fn the_log_is_a_decorated_topological_graph() {
    let repo = Repo::new();
    let ids = history(&repo);
    let vcs = repo.service();
    let log = block_on(vcs.log(100)).unwrap();
    assert_eq!(log.len(), 7);
    assert_eq!(log[0].id, ids["c5"]);
    assert_eq!(log[0].refs, vec!["HEAD -> main"]);
    assert_eq!(log[0].subject, "c5: third line");
    assert_eq!(log[0].author, "Ada Lovelace");
    // Parents always after their children.
    let pos: HashMap<&str, usize> = log
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();
    for (i, c) in log.iter().enumerate() {
        for p in &c.parents {
            assert!(pos[p.as_str()] > i, "parent {p} before child {}", c.id);
        }
    }
    let merge = log.iter().find(|c| c.id == ids["merge"]).unwrap();
    assert_eq!(merge.parents, vec![ids["c3"].clone(), ids["f2"].clone()]);
    let f2 = log.iter().find(|c| c.id == ids["f2"]).unwrap();
    assert_eq!(f2.refs, vec!["feature"]);
    assert_eq!(f2.author, "Grace Hopper");
    assert_eq!(f2.body, "With a body mentioning PARSER.");
    assert!(
        log.iter()
            .find(|c| c.id == ids["c2"])
            .unwrap()
            .refs
            .contains(&"tag: v1".to_string())
    );
    assert!(log.iter().all(|c| c.files.is_empty()));
    // Newest first by time (commit dates increase here).
    assert!(log.windows(2).all(|w| w[0].timestamp >= w[1].timestamp));

    // Detached HEAD.
    repo.git(&["switch", "-q", "--detach", &ids["c3"]]);
    let log = block_on(vcs.log(100)).unwrap();
    let c3 = log.iter().find(|c| c.id == ids["c3"]).unwrap();
    assert_eq!(c3.refs, vec!["HEAD"]);
    assert_eq!(log[0].refs, vec!["main"]);
    let current = block_on(vcs.current_branch()).unwrap();
    assert_eq!(current.name, ids["c3"][..8]);
}

#[test]
fn log_filters_by_text_author_time_branch_and_path() {
    let repo = Repo::new();
    let ids = history(&repo);
    let vcs = repo.service();
    let page = |filter: LogFilter, skip, limit| -> Vec<String> {
        block_on(vcs.log_filtered(filter, skip, limit))
            .unwrap()
            .into_iter()
            .map(|c| c.subject)
            .collect()
    };
    assert_eq!(
        page(
            LogFilter {
                text: "parser".into(),
                ..Default::default()
            },
            0,
            10
        ),
        vec!["f2: more feature"]
    );
    assert_eq!(
        page(
            LogFilter {
                text: ids["c3"][..7].to_string(),
                ..Default::default()
            },
            0,
            10
        ),
        vec!["c3: main only"]
    );
    assert_eq!(
        page(
            LogFilter {
                author: "grace".into(),
                ..Default::default()
            },
            0,
            10
        ),
        vec!["f2: more feature"]
    );
    assert_eq!(
        page(
            LogFilter {
                branch: Some("feature".into()),
                ..Default::default()
            },
            0,
            10
        ),
        vec![
            "f2: more feature",
            "f1: feature file",
            "c2: second line",
            "c1: start"
        ]
    );
    assert_eq!(
        page(
            LogFilter {
                path: Some("a.txt".into()),
                ..Default::default()
            },
            0,
            10
        ),
        vec!["c5: third line", "c2: second line", "c1: start"]
    );
    assert_eq!(
        page(
            LogFilter {
                path: Some("b.txt".into()),
                ..Default::default()
            },
            0,
            10
        ),
        vec!["f2: more feature", "f1: feature file"]
    );
    // Skip and limit page through the filtered list.
    assert_eq!(
        page(
            LogFilter {
                path: Some("a.txt".into()),
                ..Default::default()
            },
            1,
            1
        ),
        vec!["c2: second line"]
    );
    let all = block_on(vcs.log(100)).unwrap();
    let c2_time = all.iter().find(|c| c.id == ids["c2"]).unwrap().timestamp;
    let f1_time = all.iter().find(|c| c.id == ids["f1"]).unwrap().timestamp;
    assert_eq!(
        page(
            LogFilter {
                since: Some(c2_time),
                until: Some(f1_time),
                ..Default::default()
            },
            0,
            10
        ),
        vec!["f1: feature file", "c2: second line"]
    );
    // File history follows HEAD.
    let history: Vec<String> = block_on(vcs.file_history(&repo.path("b.txt"), 10))
        .unwrap()
        .into_iter()
        .map(|c| c.subject)
        .collect();
    assert_eq!(history, vec!["f2: more feature", "f1: feature file"]);
}

#[test]
fn commit_details_diffs_and_old_revisions() {
    let repo = Repo::new();
    let ids = history(&repo);
    repo.git(&["mv", "c.txt", "renamed.txt"]);
    let renamed = repo.commit_all("rename c");
    let vcs = repo.service();

    let details = block_on(vcs.commit_details(&ids["f2"])).unwrap();
    assert_eq!(details.author_email, "grace@example.com");
    assert_eq!(details.files.len(), 1);
    assert_eq!(details.files[0].relative, "b.txt");
    assert_eq!(details.files[0].kind, ChangeKind::Modified);
    assert!(details.branches.contains(&"main".to_string()));
    assert!(details.branches.contains(&"feature".to_string()));
    let c3 = block_on(vcs.commit_details(&ids["c3"])).unwrap();
    assert_eq!(c3.branches, vec!["main"]);
    assert_eq!(c3.files[0].kind, ChangeKind::Added);
    let r = block_on(vcs.commit_details(&renamed)).unwrap();
    assert_eq!(r.files[0].kind, ChangeKind::Renamed);
    assert_eq!(r.files[0].old_relative.as_deref(), Some("c.txt"));

    let diff = block_on(vcs.commit_diff(&ids["c5"], "a.txt")).unwrap();
    assert_eq!(diff.old_text, "one\ntwo\n");
    assert_eq!(diff.new_text, "one\ntwo\nthree\n");
    assert!(diff.patch.contains("+three\n"), "{}", diff.patch);
    // The root commit against nothing.
    let root = block_on(vcs.commit_diff(&ids["c1"], "a.txt")).unwrap();
    assert!(root.patch.contains("--- /dev/null"));
    assert_eq!(root.old_text, "");

    assert_eq!(
        block_on(vcs.file_at(&ids["c1"], "a.txt"))
            .unwrap()
            .as_deref(),
        Some("one\n")
    );
    assert_eq!(block_on(vcs.file_at(&ids["c1"], "b.txt")).unwrap(), None);
    assert_eq!(
        block_on(vcs.file_at("v1", "a.txt")).unwrap().as_deref(),
        Some("one\ntwo\n")
    );
}

#[test]
fn diffs_patches_and_base_texts_against_head() {
    let repo = Repo::new();
    let text: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    repo.write("f.txt", &text);
    repo.commit_all("initial");
    repo.write("f.txt", &text.replace("line 15\n", "line fifteen\n"));
    repo.write("new.txt", "brand new\n");
    let vcs = repo.service();

    let diff = block_on(vcs.diff(&repo.path("f.txt"))).unwrap();
    assert_eq!(diff.relative, "f.txt");
    assert_eq!(diff.old_text, text);
    let git_patch = repo.git(&["diff", "HEAD", "--", "f.txt"]);
    let hunks = |p: &str| p[p.find("@@").unwrap()..].to_string();
    assert_eq!(hunks(&diff.patch), hunks(&git_patch));
    assert!(
        diff.patch
            .starts_with("diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n")
    );

    let new = block_on(vcs.diff(&repo.path("new.txt"))).unwrap();
    assert!(
        new.patch
            .contains("--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+brand new\n"),
        "{}",
        new.patch
    );
    assert_eq!(
        block_on(vcs.base_text(&repo.path("f.txt"))).unwrap(),
        Some(text)
    );
    assert_eq!(
        block_on(vcs.base_text(&repo.path("new.txt"))).unwrap(),
        None
    );
}

#[test]
fn gutter_line_changes_are_cached_and_fast() {
    let repo = Repo::new();
    let base: String = (0..10_000)
        .map(|i| format!("let line_{i} = {i};\n"))
        .collect();
    repo.write("big.rs", &base);
    repo.write("small.txt", "a\nb\nc\nd\ne\n");
    repo.commit_all("initial");
    let vcs = repo.service();

    let changes = vcs.line_changes(&repo.path("small.txt"), "a\nX\nc\nnew\nd\n");
    let got: Vec<_> = changes
        .iter()
        .map(|c| (c.lines.clone(), c.kind, c.old_lines.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (1..2, LineChangeKind::Modified, 1..2),
            (3..4, LineChangeKind::Added, 3..3),
            (5..5, LineChangeKind::Deleted, 4..5),
        ]
    );
    // Not in HEAD: no markers.
    assert!(
        vcs.line_changes(&repo.path("untracked.txt"), "x\n")
            .is_empty()
    );

    let edited = base.replace(
        "let line_5000 = 5000;\n",
        "let line_5000 = 0;\nlet extra = 1;\n",
    );
    let first = vcs.line_changes(&repo.path("big.rs"), &edited);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].lines, 5000..5002);
    assert_eq!(first[0].old_lines, 5000..5001);
    let runs = 50;
    let start = Instant::now();
    for _ in 0..runs {
        assert_eq!(vcs.line_changes(&repo.path("big.rs"), &edited).len(), 1);
    }
    let each = start.elapsed() / runs;
    println!("line_changes on 10k lines (cached HEAD text): {each:?}");
    let budget = if cfg!(debug_assertions) { 10 } else { 1 };
    assert!(each.as_millis() < budget, "{each:?}");

    // A commit outside the service is seen after a change notification
    // (here: the service's own write invalidates the cache).
    repo.write("small.txt", "a\nX\nc\nnew\nd\n");
    block_on(vcs.commit("edit", &[repo.path("small.txt")])).unwrap();
    assert!(
        vcs.line_changes(&repo.path("small.txt"), "a\nX\nc\nnew\nd\n")
            .is_empty()
    );
}

#[test]
fn blame_marks_uncommitted_lines() {
    let repo = Repo::new();
    repo.write("f.txt", "one\ntwo\nthree\n");
    let first = repo.commit_all("first");
    repo.write("f.txt", "one\nTWO\nthree\nfour\n");
    repo.git(&["add", "-A"]);
    repo.git(&[
        "-c",
        "user.name=Grace Hopper",
        "commit",
        "-q",
        "-m",
        "second",
    ]);
    let second = repo.head();
    let vcs = repo.service();

    let text = "one\nTWO\nthree (edited)\nfour\nfive\n";
    let blame = block_on(vcs.blame(&repo.path("f.txt"), text)).unwrap();
    assert_eq!(blame.len(), 5);
    assert_eq!(blame[0].commit, first);
    assert_eq!(blame[0].author, "Ada Lovelace");
    assert_eq!(blame[0].subject, "first");
    assert_eq!(blame[1].commit, second);
    assert_eq!(blame[1].author, "Grace Hopper");
    assert!(blame[2].is_uncommitted());
    assert_eq!(blame[3].commit, second);
    assert_eq!(blame[3].original_line, 3);
    assert!(blame[4].is_uncommitted());
    // A new file is all uncommitted.
    let new = block_on(vcs.blame(&repo.path("new.txt"), "a\nb\n")).unwrap();
    assert!(new.len() == 2 && new.iter().all(|b| b.is_uncommitted()));
}

#[test]
fn partial_commits_leave_the_rest_unstaged() {
    let repo = Repo::new();
    let base = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
    repo.write("f.txt", base);
    repo.commit_all("initial");
    let current = "a\nB\nc\nd\ne\nf\ng\nh\nI\nj\n";
    repo.write("f.txt", current);
    let vcs = repo.service();
    let changes = vcs.line_changes(&repo.path("f.txt"), current);
    assert_eq!(changes.len(), 2);
    let partial = apply_line_changes(base, current, &changes, &[true, false]);
    assert_eq!(partial, "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\n");

    let id = block_on(vcs.commit_with(CommitRequest {
        message: "first hunk".into(),
        partial: vec![PartialFile {
            path: repo.path("f.txt"),
            content: partial.clone(),
        }],
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(id, repo.head());
    assert_eq!(repo.git(&["show", "HEAD:f.txt"]), partial);
    assert_eq!(repo.read("f.txt"), current);
    // Nothing staged; the second hunk is an unstaged change.
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
    let rest = repo.git(&["diff"]);
    assert!(rest.contains("-i\n+I\n") && !rest.contains("+B"), "{rest}");
    assert_eq!(kinds(&vcs)["f.txt"], ChangeKind::Modified);
    let left = vcs.line_changes(&repo.path("f.txt"), current);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].lines, 8..9);
}

#[test]
fn commits_of_whole_files_deletions_untracked_and_renames() {
    let repo = Repo::new();
    repo.write("keep.txt", "keep\n");
    repo.write("del.txt", "delete me\n");
    repo.write("other.txt", "other\n");
    repo.write("ren.txt", "a file\nwith enough\ncontent to rename\n");
    repo.commit_all("initial");
    std::fs::remove_file(repo.path("del.txt")).unwrap();
    repo.write("new.txt", "new\n");
    repo.write("other.txt", "other changed\n");
    repo.git(&["mv", "ren.txt", "moved.txt"]);
    // Something staged that is not selected stays out of the commit.
    repo.write("keep.txt", "keep staged\n");
    repo.git(&["add", "keep.txt"]);
    let vcs = repo.service();

    assert!(
        block_on(vcs.commit("  ", &[repo.path("new.txt")]))
            .unwrap_err()
            .to_string()
            .contains("empty")
    );
    let paths: Vec<PathBuf> = ["del.txt", "new.txt", "moved.txt"]
        .iter()
        .map(|r| repo.path(r))
        .collect();
    block_on(vcs.commit("add, delete, rename", &paths)).unwrap();
    let files = repo.git(&["show", "--name-status", "--format=", "-M", "HEAD"]);
    assert!(files.contains("D\tdel.txt"), "{files}");
    assert!(files.contains("A\tnew.txt"), "{files}");
    assert!(files.contains("R100\tren.txt\tmoved.txt"), "{files}");
    assert!(
        !files.contains("keep.txt") && !files.contains("other.txt"),
        "{files}"
    );
    let left = kinds(&vcs);
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(left["keep.txt"], ChangeKind::Modified);
    assert_eq!(left["other.txt"], ChangeKind::Modified);
    // The staged change of keep.txt is still staged.
    assert_eq!(
        repo.git(&["diff", "--cached", "--name-only"]).trim(),
        "keep.txt"
    );
}

#[test]
fn amend_replaces_the_last_commit() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    let first = repo.commit_all("first");
    repo.write("a.txt", "b\n");
    repo.commit_all("second (typo)");
    let vcs = repo.service();
    assert_eq!(
        block_on(vcs.last_commit_message()).unwrap(),
        "second (typo)"
    );

    block_on(vcs.commit_with(CommitRequest {
        message: "second\n\nwith a body".into(),
        amend: true,
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(
        block_on(vcs.last_commit_message()).unwrap(),
        "second\n\nwith a body"
    );
    assert_eq!(repo.git(&["rev-parse", "HEAD~1"]).trim(), first);

    repo.write("b.txt", "added later\n");
    block_on(vcs.commit_with(CommitRequest {
        message: "second".into(),
        paths: vec![repo.path("b.txt")],
        amend: true,
        author: Some("Grace Hopper <grace@example.com>".into()),
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(repo.git(&["rev-parse", "HEAD~1"]).trim(), first);
    assert_eq!(repo.git(&["show", "HEAD:b.txt"]), "added later\n");
    assert_eq!(
        repo.git(&["log", "-1", "--format=%an"]).trim(),
        "Grace Hopper"
    );
    assert!(kinds(&vcs).is_empty());
}

#[test]
fn rollback_restores_every_kind_of_change() {
    let repo = Repo::new();
    repo.write("mod.txt", "original\n");
    repo.write("del.txt", "deleted\n");
    repo.write("ren.txt", "renamed file\nwith some\ncontent\n");
    repo.commit_all("initial");
    repo.write("mod.txt", "changed\n");
    repo.git(&["add", "mod.txt"]);
    repo.write("mod.txt", "changed again\n");
    std::fs::remove_file(repo.path("del.txt")).unwrap();
    repo.write("added.txt", "added\n");
    repo.git(&["add", "added.txt"]);
    repo.write("untracked/u.txt", "untracked\n");
    repo.git(&["mv", "ren.txt", "moved.txt"]);
    let vcs = repo.service();
    assert_eq!(kinds(&vcs).len(), 5);

    let paths: Vec<PathBuf> = [
        "mod.txt",
        "del.txt",
        "added.txt",
        "untracked/u.txt",
        "moved.txt",
    ]
    .iter()
    .map(|r| repo.path(r))
    .collect();
    block_on(vcs.rollback(&paths)).unwrap();
    assert!(kinds(&vcs).is_empty(), "{:?}", kinds(&vcs));
    assert_eq!(repo.read("mod.txt"), "original\n");
    assert_eq!(repo.read("del.txt"), "deleted\n");
    assert!(repo.exists("ren.txt") && !repo.exists("moved.txt"));
    assert!(!repo.exists("added.txt") && !repo.exists("untracked/u.txt"));
}

#[test]
fn changelists_persist_and_prune() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    repo.write("b.txt", "b\n");
    repo.commit_all("initial");
    repo.write("a.txt", "a2\n");
    repo.write("b.txt", "b2\n");
    {
        let vcs = repo.service();
        assert_eq!(
            vcs.changelists(),
            vec![DEFAULT_CHANGELIST, UNVERSIONED_CHANGELIST]
        );
        vcs.move_to_changelist(&[repo.path("b.txt")], "Feature")
            .unwrap();
        vcs.create_changelist("Empty").unwrap();
    }
    let vcs = repo.service();
    assert_eq!(
        vcs.changelists(),
        vec![
            DEFAULT_CHANGELIST,
            UNVERSIONED_CHANGELIST,
            "Feature",
            "Empty"
        ]
    );
    let lists: HashMap<String, String> = block_on(vcs.changes())
        .unwrap()
        .into_iter()
        .map(|c| (c.relative, c.changelist))
        .collect();
    assert_eq!(lists["a.txt"], DEFAULT_CHANGELIST);
    assert_eq!(lists["b.txt"], "Feature");
    // Committed files leave their list.
    block_on(vcs.commit("b", &[repo.path("b.txt")])).unwrap();
    repo.write("b.txt", "b3\n");
    let lists: HashMap<String, String> = block_on(vcs.changes())
        .unwrap()
        .into_iter()
        .map(|c| (c.relative, c.changelist))
        .collect();
    assert_eq!(lists["b.txt"], DEFAULT_CHANGELIST);
    vcs.delete_changelist("Feature").unwrap();
    assert_eq!(
        vcs.changelists(),
        vec![DEFAULT_CHANGELIST, UNVERSIONED_CHANGELIST, "Empty"]
    );
    assert!(vcs.delete_changelist(DEFAULT_CHANGELIST).is_err());
}

#[test]
fn branches_tags_and_checkouts() {
    let repo = Repo::new();
    let ids = history(&repo);
    let vcs = repo.service();
    block_on(vcs.create_branch("topic", Some(&ids["c2"]), false)).unwrap();
    block_on(vcs.create_branch("work", None, true)).unwrap();
    assert_eq!(block_on(vcs.current_branch()).unwrap().name, "work");
    block_on(vcs.rename_branch("work", "work2")).unwrap();
    let names: Vec<String> = block_on(vcs.branches())
        .unwrap()
        .into_iter()
        .map(|b| b.name)
        .collect();
    assert_eq!(names, vec!["feature", "main", "topic", "work2"]);
    let topic = block_on(vcs.branches())
        .unwrap()
        .into_iter()
        .find(|b| b.name == "topic")
        .unwrap();
    assert_eq!(topic.target, ids["c2"]);
    block_on(vcs.checkout("main")).unwrap();
    // Not merged: needs force.
    block_on(vcs.create_branch("unmerged", Some(&ids["c1"]), true)).unwrap();
    repo.write("u.txt", "u\n");
    repo.commit_all("unmerged work");
    block_on(vcs.checkout("main")).unwrap();
    assert!(block_on(vcs.delete_branch("unmerged", false)).is_err());
    block_on(vcs.delete_branch("unmerged", true)).unwrap();
    block_on(vcs.create_tag("v2", &ids["c3"])).unwrap();
    assert_eq!(repo.git(&["rev-parse", "v2"]).trim(), ids["c3"]);
    block_on(vcs.checkout_revision(&ids["f1"])).unwrap();
    assert_eq!(repo.head(), ids["f1"]);
    assert_eq!(block_on(vcs.current_branch()).unwrap().target, ids["f1"]);
    assert!(block_on(vcs.checkout("nope")).is_err());
}

#[test]
fn remotes_fetch_pull_push_and_clone() {
    let repo = Repo::new();
    let bare = repo.sibling("remote.git");
    git_in(
        repo.root.parent().unwrap(),
        &[
            "-c",
            "init.defaultBranch=main",
            "init",
            "-q",
            "--bare",
            "remote.git",
        ],
    );
    repo.write("a.txt", "a\n");
    repo.commit_all("initial");
    repo.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    let vcs = repo.service();
    assert_eq!(block_on(vcs.remotes()).unwrap()[0].name, "origin");

    // No upstream yet: push sets it.
    let events = vcs.subscribe().unwrap();
    let out = block_on(vcs.push(PushOptions::default())).unwrap();
    assert!(!out.conflicts, "{out:?}");
    let main = block_on(vcs.current_branch()).unwrap();
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));
    assert_eq!((main.ahead, main.behind), (0, 0));
    let mut saw_done = false;
    while let Ok(e) = events.try_recv() {
        if let VcsEvent::Progress { done: true, .. } = e {
            saw_done = true;
        }
    }
    assert!(saw_done);

    // A clone from the bare remote.
    let clones = repo.sibling("clones");
    let cloned = block_on(vcs.clone_repository(bare.to_str().unwrap(), &clones)).unwrap();
    assert_eq!(cloned, clones.join("remote"));
    assert!(cloned.join("a.txt").exists());
    common::configure(&cloned);
    std::fs::write(cloned.join("b.txt"), "from the clone\n").unwrap();
    git_in(&cloned, &["add", "-A"]);
    git_in(&cloned, &["commit", "-q", "-m", "from the clone"]);
    git_in(&cloned, &["push", "-q"]);
    git_in(&cloned, &["switch", "-q", "-c", "side"]);
    git_in(&cloned, &["push", "-q", "-u", "origin", "side"]);

    block_on(vcs.fetch()).unwrap();
    let branches = block_on(vcs.branches()).unwrap();
    let main = branches.iter().find(|b| b.name == "main").unwrap();
    assert_eq!((main.ahead, main.behind), (0, 1));
    assert!(
        branches
            .iter()
            .any(|b| b.name == "origin/side" && b.is_remote)
    );

    // A local commit: diverged, push is rejected.
    repo.write("c.txt", "local\n");
    repo.commit_all("local");
    let main = block_on(vcs.current_branch()).unwrap();
    assert_eq!((main.ahead, main.behind), (1, 1));
    let err = block_on(vcs.push(PushOptions::default()))
        .unwrap_err()
        .to_string();
    assert!(err.contains("rejected"), "{err}");

    let out = block_on(vcs.pull(false)).unwrap();
    assert!(!out.conflicts && out.summary.contains("Pulled"), "{out:?}");
    assert!(repo.exists("b.txt"));
    let out = block_on(vcs.push(PushOptions::default())).unwrap();
    assert!(out.summary.contains("origin/main"), "{out:?}");
    assert_eq!(
        block_on(vcs.pull(true)).unwrap().summary,
        "Already up to date"
    );

    // A remote branch checks out a local tracking branch.
    block_on(vcs.checkout("origin/side")).unwrap();
    let side = block_on(vcs.current_branch()).unwrap();
    assert_eq!(side.name, "side");
    assert_eq!(side.upstream.as_deref(), Some("origin/side"));
}

#[test]
fn authentication_failures_are_reported_without_prompting() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    repo.commit_all("initial");
    // A remote that would ask for credentials.
    repo.git(&["remote", "add", "origin", "http://127.0.0.1:9/nothing.git"]);
    let vcs = repo.service();
    let start = Instant::now();
    assert!(block_on(vcs.fetch()).is_err());
    assert!(start.elapsed().as_secs() < 30);
}

/// A conflicting change on `feature` and on `main`.
fn conflicting(repo: &Repo) {
    repo.write("f.txt", "one\ntwo\nthree\n");
    repo.commit_all("base");
    repo.git(&["switch", "-q", "-c", "feature"]);
    repo.write("f.txt", "one\nTHEIRS\nthree\n");
    repo.commit_all("theirs");
    repo.git(&["switch", "-q", "main"]);
    repo.write("f.txt", "one\nOURS\nthree\n");
    repo.commit_all("ours");
}

#[test]
fn merge_conflicts_resolve_and_continue() {
    let repo = Repo::new();
    conflicting(&repo);
    let vcs = repo.service();
    let out = block_on(vcs.merge("feature")).unwrap();
    assert!(out.conflicts, "{out:?}");
    assert_eq!(
        block_on(vcs.repository_state()).unwrap(),
        RepositoryState::Merging
    );
    assert_eq!(kinds(&vcs)["f.txt"], ChangeKind::Conflicted);
    let conflicts = block_on(vcs.conflicts()).unwrap();
    assert_eq!(conflicts.len(), 1);
    let c = &conflicts[0];
    assert_eq!(c.relative, "f.txt");
    assert_eq!(c.base, "one\ntwo\nthree\n");
    assert_eq!(c.ours, "one\nOURS\nthree\n");
    assert_eq!(c.theirs, "one\nTHEIRS\nthree\n");
    assert_eq!(c.ours_label, "HEAD");
    assert_eq!(c.theirs_label, "feature");
    assert!(block_on(vcs.continue_operation()).is_err());
    assert!(block_on(vcs.resolve_conflict(&c.path, &repo.read("f.txt"))).is_err());
    block_on(vcs.resolve_conflict(&c.path, "one\nBOTH\nthree\n")).unwrap();
    assert!(block_on(vcs.conflicts()).unwrap().is_empty());
    let out = block_on(vcs.continue_operation()).unwrap();
    assert!(!out.conflicts);
    assert_eq!(
        block_on(vcs.repository_state()).unwrap(),
        RepositoryState::Clean
    );
    assert_eq!(
        repo.git(&["rev-list", "--parents", "-n1", "HEAD"])
            .split_whitespace()
            .count(),
        3
    );
    assert_eq!(repo.git(&["show", "HEAD:f.txt"]), "one\nBOTH\nthree\n");
}

#[test]
fn rebase_conflicts_report_their_step_and_abort() {
    let repo = Repo::new();
    conflicting(&repo);
    let before = repo.head();
    let vcs = repo.service();
    let out = block_on(vcs.rebase("feature")).unwrap();
    assert!(out.conflicts);
    assert_eq!(
        block_on(vcs.repository_state()).unwrap(),
        RepositoryState::Rebasing { step: 1, total: 1 }
    );
    let conflicts = block_on(vcs.conflicts()).unwrap();
    assert_eq!(conflicts.len(), 1);
    assert!(
        conflicts[0].theirs_label.contains("ours"),
        "{:?}",
        conflicts[0].theirs_label
    );
    block_on(vcs.abort_operation()).unwrap();
    assert_eq!(
        block_on(vcs.repository_state()).unwrap(),
        RepositoryState::Clean
    );
    assert_eq!(repo.head(), before);
    assert!(block_on(vcs.abort_operation()).is_err());
}

#[test]
fn cherry_pick_revert_and_reset() {
    let repo = Repo::new();
    let ids = history(&repo);
    let vcs = repo.service();
    // Cherry-pick two feature commits onto a branch from c2, newest given first.
    block_on(vcs.create_branch("pick", Some(&ids["c2"]), true)).unwrap();
    let out = block_on(vcs.cherry_pick(&[ids["f2"].clone(), ids["f1"].clone()])).unwrap();
    assert!(!out.conflicts, "{out:?}");
    assert_eq!(repo.read("b.txt"), "feature\nmore\n");
    let msg = repo.git(&["log", "-1", "--format=%B"]);
    assert!(
        msg.contains("f2: more feature") && msg.contains("cherry picked from commit"),
        "{msg}"
    );

    let picked = repo.head();
    block_on(vcs.revert_commits(std::slice::from_ref(&picked))).unwrap();
    assert_eq!(repo.read("b.txt"), "feature\n");
    assert!(
        repo.git(&["log", "-1", "--format=%s"])
            .starts_with("Revert")
    );

    // Reset modes.
    repo.write("b.txt", "dirty\n");
    block_on(vcs.reset(&picked, ResetMode::Soft)).unwrap();
    assert_eq!(repo.head(), picked);
    assert_eq!(repo.read("b.txt"), "dirty\n");
    assert!(!repo.git(&["diff", "--cached"]).is_empty());
    block_on(vcs.reset(&ids["c2"], ResetMode::Mixed)).unwrap();
    assert_eq!(repo.git(&["diff", "--cached"]), "");
    assert_eq!(repo.read("b.txt"), "dirty\n");
    block_on(vcs.reset(&picked, ResetMode::Hard)).unwrap();
    assert_eq!(repo.read("b.txt"), "feature\nmore\n");
    repo.write("a.txt", "one\ntwo\nlocal\n");
    block_on(vcs.reset(&ids["f1"], ResetMode::Keep)).unwrap();
    assert_eq!(repo.head(), ids["f1"]);
    assert_eq!(repo.read("a.txt"), "one\ntwo\nlocal\n");
}

#[test]
fn stash_save_list_apply_pop_and_drop() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    repo.commit_all("initial");
    let vcs = repo.service();
    assert!(block_on(vcs.stash("", false)).is_err());
    repo.write("a.txt", "changed\n");
    repo.write("new.txt", "untracked\n");
    block_on(vcs.stash("first", true)).unwrap();
    assert!(kinds(&vcs).is_empty(), "{:?}", kinds(&vcs));
    repo.write("a.txt", "second\n");
    block_on(vcs.stash("", false)).unwrap();
    let stashes = block_on(vcs.stashes()).unwrap();
    assert_eq!(stashes.len(), 2);
    assert_eq!(stashes[0].index, 0);
    assert!(
        stashes[0].message.starts_with("WIP on main"),
        "{:?}",
        stashes[0]
    );
    assert_eq!(stashes[1].message, "On main: first");
    assert_eq!(stashes[1].branch, "main");

    block_on(vcs.unstash(1, false)).unwrap();
    assert_eq!(repo.read("a.txt"), "changed\n");
    assert!(repo.exists("new.txt"));
    assert_eq!(block_on(vcs.stashes()).unwrap().len(), 2);
    block_on(vcs.rollback(&[repo.path("a.txt"), repo.path("new.txt")])).unwrap();
    let out = block_on(vcs.unstash(0, true)).unwrap();
    assert!(!out.conflicts);
    assert_eq!(repo.read("a.txt"), "second\n");
    assert_eq!(block_on(vcs.stashes()).unwrap().len(), 1);
    block_on(vcs.drop_stash(0)).unwrap();
    assert!(block_on(vcs.stashes()).unwrap().is_empty());
}

#[test]
fn shelf_round_trip() {
    let repo = Repo::new();
    repo.write("a.txt", "a\nb\nc\n");
    repo.write("keep.txt", "keep\n");
    repo.commit_all("initial");
    repo.write("a.txt", "a\nB\nc\n");
    repo.write("dir/new.txt", "new file\n");
    repo.write("keep.txt", "not shelved\n");
    let vcs = repo.service();

    let shelf =
        block_on(vcs.shelve("my work", &[repo.path("a.txt"), repo.path("dir/new.txt")])).unwrap();
    assert_eq!(shelf.name, "my work");
    assert_eq!(shelf.files, vec!["a.txt", "dir/new.txt"]);
    assert_eq!(repo.read("a.txt"), "a\nb\nc\n");
    assert!(!repo.exists("dir/new.txt"));
    assert_eq!(repo.read("keep.txt"), "not shelved\n");
    let shelves = block_on(vcs.shelves()).unwrap();
    assert_eq!(shelves, vec![shelf.clone()]);
    let patch = block_on(vcs.shelf_patch(&shelf.id)).unwrap();
    assert!(
        patch.contains("diff --git a/a.txt b/a.txt") && patch.contains("+B"),
        "{patch}"
    );
    assert!(patch.contains("new file mode"), "{patch}");

    let out = block_on(vcs.unshelve(&shelf.id, true)).unwrap();
    assert!(!out.conflicts, "{out:?}");
    assert_eq!(repo.read("a.txt"), "a\nB\nc\n");
    assert_eq!(repo.read("dir/new.txt"), "new file\n");
    let k = kinds(&vcs);
    assert_eq!(k["a.txt"], ChangeKind::Modified);
    assert_eq!(k["dir/new.txt"], ChangeKind::Added);
    assert!(block_on(vcs.shelves()).unwrap().is_empty());

    // A shelf that conflicts with later work.
    let shelf = block_on(vcs.shelve("again", &[repo.path("a.txt")])).unwrap();
    repo.write("a.txt", "a\nX\nc\n");
    repo.commit_all("conflicting");
    let out = block_on(vcs.unshelve(&shelf.id, true)).unwrap();
    assert!(out.conflicts, "{out:?}");
    assert_eq!(block_on(vcs.shelves()).unwrap().len(), 1);
    block_on(vcs.delete_shelf(&shelf.id)).unwrap();
    assert!(block_on(vcs.shelves()).unwrap().is_empty());
}

#[test]
fn events_fire_after_an_external_commit() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    repo.commit_all("initial");
    let vcs = GitVcsService::open_with(std::slice::from_ref(&repo.root), GitOptions::default())
        .unwrap()
        .unwrap();
    let events = vcs.subscribe().unwrap();
    // Let the watcher settle, then drop anything it saw so far.
    std::thread::sleep(std::time::Duration::from_millis(300));
    while events.try_recv().is_ok() {}

    repo.write("a.txt", "b\n");
    repo.commit_all("outside the IDE");
    let got = block_on(async {
        futures::future::select(
            Box::pin(events.recv()),
            Box::pin(smol::Timer::after(std::time::Duration::from_secs(5))),
        )
        .await
    });
    match got {
        futures::future::Either::Left((Ok(VcsEvent::Changed), _)) => {}
        _ => panic!("no change event after an external commit"),
    }
    // The gutter sees the new HEAD.
    assert!(vcs.line_changes(&repo.path("a.txt"), "b\n").is_empty());
}
