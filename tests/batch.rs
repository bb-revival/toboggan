// The integrate batch size (`BKT_BATCH`): marks past it stay for the next batch. In a test binary of
// its own, since the setting is read from the environment of the whole process.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toboggan::browse::App;
use toboggan::catalog::Catalog;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str, msg: &str) -> String {
    std::fs::write(dir.join(file), "1\n").unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// `I`, then wait for the integrate and the sweep that follows it.
fn integrate(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Char('I'), KeyModifiers::NONE));
    app.run_pending();
    let start = Instant::now();
    // The batches after the first start by themselves, each after a draw.
    while app.tick() {
        app.run_pending();
        assert!(start.elapsed().as_secs() < 60, "{:?}", app.job_output());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One `I` takes every mark through integrate, a batch at a time; a breaker of one batch is dropped
/// and the batches after it go on.
#[test]
fn one_integrate_runs_every_batch_of_the_marks() {
    std::env::set_var("BKT_BATCH", "2");
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    commit(&repo, "h.c", "history");
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let ups = [
        commit(&repo, "a.c", "first"),
        commit(&repo, "BREAK", "breaks the build"),
        commit(&repo, "c.c", "third"),
        commit(&repo, "d.c", "fourth"),
    ];
    git(&repo, &["checkout", "-q", "main"]);

    let cat = Catalog::open(&repo, "main", "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("test ! -e BREAK".into());
    for sha in &ups {
        let rows = &app.catalog().rows;
        let i = rows.iter().position(|r| r.sha == *sha).unwrap();
        app.select_catalog_index(i);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    }
    assert_eq!(app.marks().len(), 4);

    integrate(&mut app);
    assert!(app.marks().is_empty(), "{:?}", app.marks());
    let status = app.status_text();
    assert!(status.contains("4 marks, 2 batch(es)"), "{status}");
    assert!(status.contains("sweeping the next"), "{status}");
    let tip = git(&repo, &["rev-parse", "toboggan/integrated"]);
    let subjects = git(&repo, &["log", "--format=%s", &tip]);
    assert!(
        subjects.contains("first") && subjects.contains("third") && subjects.contains("fourth"),
        "{subjects}"
    );
}

/// Reverts are taken newest first: each commit here is built on the one before it, so a batch of the
/// oldest would conflict while the newer ones wait for the next batch.
#[test]
fn a_batch_of_reverts_starts_from_the_newest() {
    std::env::set_var("BKT_BATCH", "2");
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    commit(&repo, "h.c", "history");
    let change = |body: &str, msg: &str| {
        std::fs::write(repo.join("x.c"), body).unwrap();
        git(&repo, &["add", "x.c"]);
        git(&repo, &["commit", "-q", "-m", msg]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let made = [
        change("one\n", "adds x"),
        change("two\n", "changes x"),
        change("three\n", "changes x again"),
    ];
    git(&repo, &["branch", "upstream"]);

    let cat = Catalog::open(&repo, "main", "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    for sha in &made {
        let i = app.catalog().rows.iter().position(|r| r.sha == *sha);
        app.select_catalog_index(i.unwrap());
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    }
    assert_eq!(app.marks().len(), 3);

    integrate(&mut app);
    assert!(app.marks().is_empty(), "{}", app.status_text());
    let files = git(&repo, &["ls-tree", "--name-only", "toboggan/integrated"]);
    assert_eq!(files, "h.c", "all three are reverted");
}

/// Seven reverts, two at a time, one of them of a commit that a later unmarked one was built on: it
/// cannot be reverted, stays marked and is named; the other six are reverted from the base back to
/// the oldest. The upstream commit goes last, in the place of its copy in the tree.
#[test]
fn reverts_run_batch_after_batch_and_what_does_not_apply_stays_marked() {
    std::env::set_var("BKT_BATCH", "2");
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let root = commit(&repo, "h.c", "history");
    // Upstream has a commit the tree carries as a copy, the oldest change there.
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let up = commit(&repo, "up.c", "from upstream");
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["reset", "-q", "--hard", &root]);
    commit(
        &repo,
        "up.c",
        &format!("vendor copy\n\n(cherry picked from commit {up})"),
    );
    let mut made: Vec<String> = (0..5)
        .map(|i| commit(&repo, &format!("t{i}.c"), &format!("tree {i}")))
        .collect();
    std::fs::write(repo.join("t9.c"), "one\n").unwrap();
    git(&repo, &["add", "t9.c"]);
    git(&repo, &["commit", "-q", "-m", "stuck"]);
    let stuck = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("t9.c"), "two\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "built on stuck"]);
    made.extend([stuck.clone(), up.clone()]);

    let cat = Catalog::open(&repo, "main", "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    for sha in &made {
        let i = app.catalog().rows.iter().position(|r| r.sha == *sha);
        app.select_catalog_index(i.unwrap());
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    }
    assert_eq!(app.marks().len(), 7);
    integrate(&mut app);

    let left: Vec<&String> = app.marks().keys().collect();
    assert_eq!(left, [&stuck], "{}", app.status_text());
    let status = app.status_text();
    assert!(
        status.contains("7 marks, 4 batch(es); 1 did not apply"),
        "{status}"
    );
    let shown = app.job_output().join("\n");
    assert!(
        shown.contains("did not apply to the base, still marked (1):"),
        "{shown}"
    );
    assert!(
        shown.contains(&format!("revert {}", &stuck[..7])),
        "{shown}"
    );
    let subjects = git(&repo, &["log", "--format=%s", "main..toboggan/integrated"]);
    assert_eq!(
        subjects.lines().rev().collect::<Vec<_>>(),
        [
            "Revert \"tree 4\"",
            "Revert \"tree 3\"",
            "Revert \"tree 2\"",
            "Revert \"tree 1\"",
            "Revert \"tree 0\"",
            "Revert \"from upstream\"",
        ],
        "{shown}"
    );
}

/// Reverts of upstream commits the tree carries as copies that name no source: nothing on the new base
/// says they are in the tree, and the marks past the first batch have to outlive its base move.
#[test]
fn marks_on_unnamed_copies_outlive_the_base_move() {
    std::env::set_var("BKT_BATCH", "2");
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    commit(&repo, "h.c", "history");
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let ups: Vec<String> = (0..3)
        .map(|i| commit(&repo, &format!("u{i}.c"), &format!("up {i}")))
        .collect();
    git(&repo, &["checkout", "-q", "main"]);
    for i in 0..3 {
        commit(&repo, &format!("u{i}.c"), &format!("vendor {i}"));
    }
    let cat = Catalog::open(&repo, "main", "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    for sha in &ups {
        let i = app.catalog().rows.iter().position(|r| r.sha == *sha);
        app.select_catalog_index(i.unwrap());
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    }
    assert_eq!(app.marks().len(), 3);
    integrate(&mut app);
    assert!(app.marks().is_empty(), "{}", app.status_text());
    let files = git(&repo, &["ls-tree", "--name-only", "toboggan/integrated"]);
    assert_eq!(files, "h.c", "{}", app.job_output().join("\n"));
}

/// A batch of which every commit breaks the build does not hold up the batch after it, nor, as the
/// last one, the end of the run.
#[test]
fn a_batch_dropped_whole_does_not_stop_the_others() {
    for files in [
        ["BREAK1", "BREAK2", "c.c", "d.c"],
        ["c.c", "d.c", "BREAK1", "BREAK2"],
    ] {
        dropped_batch(files);
    }
}

fn dropped_batch(files: [&str; 4]) {
    std::env::set_var("BKT_BATCH", "2");
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    commit(&repo, "h.c", "history");
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let ups: Vec<String> = files
        .iter()
        .map(|f| commit(&repo, f, &format!("adds {f}")))
        .collect();
    git(&repo, &["checkout", "-q", "main"]);
    let cat = Catalog::open(&repo, "main", "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("test ! -e BREAK1 && test ! -e BREAK2".into());
    for sha in &ups {
        let i = app.catalog().rows.iter().position(|r| r.sha == *sha);
        app.select_catalog_index(i.unwrap());
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    }
    integrate(&mut app);
    let status = app.status_text();
    assert!(status.contains("4 marks, 2 batch(es)"), "{status}");
    assert!(status.to_lowercase().contains("base "), "{status}");
    assert!(status.contains("sweeping the next"), "{status}");
    let files = git(&repo, &["ls-tree", "--name-only", "toboggan/integrated"]);
    assert_eq!(files, "c.c\nd.c\nh.c", "{}", app.job_output().join("\n"));
}
