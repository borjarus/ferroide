//! The log of a 100k-commit repository (plan §8, Stage 9 Definition of
//! Done). Builds the repository with `git fast-import`, then times the
//! service. Run with:
//!
//! ```text
//! cargo test -p ferro_vcs --profile spike --test bench_log -- --ignored --nocapture
//! ```

mod common;

use std::{
    io::Write as _,
    process::{Command, Stdio},
    time::Instant,
};

use common::{Repo, block_on};
use ferro_services::{LogFilter, VcsService};

const COMMITS: usize = 100_000;

/// A mostly linear history with a two-commit side branch merged every 100
/// commits, and a tag every 1000.
fn fast_import_stream() -> Vec<u8> {
    let mut s = String::with_capacity(COMMITS * 200);
    let mut mark = 0usize;
    let mut main_tip = 0usize;
    let mut time = 1_600_000_000i64;
    let mut n = 0usize;
    let mut commit = |s: &mut String,
                      branch: &str,
                      from: usize,
                      merge: Option<usize>,
                      n: usize|
     -> usize {
        mark += 1;
        time += 30;
        let msg = format!("Commit {n}: change file {}", n % 97);
        s.push_str(&format!(
            "commit refs/heads/{branch}\nmark :{mark}\nauthor Dev {a} <dev{a}@example.com> {time} +0000\ncommitter Dev {a} <dev{a}@example.com> {time} +0000\ndata {}\n{msg}\n",
            msg.len() + 1,
            a = n % 7,
        ));
        if from != 0 {
            s.push_str(&format!("from :{from}\n"));
        }
        if let Some(m) = merge {
            s.push_str(&format!("merge :{m}\n"));
        }
        let content = format!("line {n}\n");
        s.push_str(&format!(
            "M 100644 inline src/file{}.txt\ndata {}\n{content}\n",
            n % 97,
            content.len()
        ));
        mark
    };
    while n < COMMITS {
        if n % 100 == 99 && n + 3 <= COMMITS {
            let a = commit(&mut s, "side", main_tip, None, n);
            let b = commit(&mut s, "side", a, None, n + 1);
            main_tip = commit(&mut s, "main", main_tip, Some(b), n + 2);
            n += 3;
        } else {
            main_tip = commit(&mut s, "main", main_tip, None, n);
            n += 1;
        }
        if n.is_multiple_of(1000) {
            s.push_str(&format!(
                "reset refs/tags/v{}\nfrom :{main_tip}\n\n",
                n / 1000
            ));
        }
    }
    s.into_bytes()
}

#[test]
#[ignore = "builds a 100k-commit repository; run explicitly"]
fn log_of_100k_commits() {
    let repo = Repo::new();
    let start = Instant::now();
    let mut child = Command::new("git")
        .current_dir(&repo.root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&fast_import_stream())
        .unwrap();
    assert!(child.wait().unwrap().success());
    repo.git(&["reset", "-q", "--hard", "main"]);
    println!("built {COMMITS} commits in {:?}", start.elapsed());

    let vcs = repo.service();
    let start = Instant::now();
    let first_page = block_on(vcs.log_filtered(LogFilter::default(), 0, 200)).unwrap();
    println!("first page (200), cold: {:?}", start.elapsed());
    assert_eq!(first_page.len(), 200);

    let start = Instant::now();
    let page = block_on(vcs.log_filtered(LogFilter::default(), 50_000, 200)).unwrap();
    println!("page at 50k (200), warm graph: {:?}", start.elapsed());
    assert_eq!(page.len(), 200);

    let start = Instant::now();
    let all = block_on(vcs.log(COMMITS)).unwrap();
    println!("log({COMMITS}), warm graph: {:?}", start.elapsed());
    let total = all.len();

    let vcs = repo.service();
    let start = Instant::now();
    let all = block_on(vcs.log(COMMITS)).unwrap();
    println!("log({COMMITS}), cold (new service): {:?}", start.elapsed());
    assert_eq!(all.len(), total);
    assert!(total >= COMMITS, "{total}");
    assert!(all[0].refs.iter().any(|r| r == "HEAD -> main"));

    let start = Instant::now();
    let filtered = block_on(vcs.log_filtered(
        LogFilter {
            text: "file 13".into(),
            ..Default::default()
        },
        0,
        100,
    ))
    .unwrap();
    println!("text filter, first 100 matches: {:?}", start.elapsed());
    assert_eq!(filtered.len(), 100);

    let start = Instant::now();
    let by_path = block_on(vcs.log_filtered(
        LogFilter {
            path: Some("src/file13.txt".into()),
            ..Default::default()
        },
        0,
        100,
    ))
    .unwrap();
    println!("path filter, first 100 matches: {:?}", start.elapsed());
    assert_eq!(by_path.len(), 100);

    // With a commit-graph file (written by `git gc` / `git maintenance`).
    repo.git(&["commit-graph", "write", "--reachable"]);
    let vcs = repo.service();
    let start = Instant::now();
    let first_page = block_on(vcs.log_filtered(LogFilter::default(), 0, 200)).unwrap();
    println!(
        "with commit-graph: first page (200), cold: {:?}",
        start.elapsed()
    );
    assert_eq!(first_page.len(), 200);
    let vcs = repo.service();
    let start = Instant::now();
    let all = block_on(vcs.log(COMMITS)).unwrap();
    println!(
        "with commit-graph: log({COMMITS}), cold: {:?}",
        start.elapsed()
    );
    assert_eq!(all.len(), total);
}
