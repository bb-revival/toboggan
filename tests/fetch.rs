// The upstream branch is fetched from its remote (`fetch.rs`): by name or through the local branch
// that tracks it, by the browser and by the worker, and nothing else in the repository moves.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toboggan::browse::App;
use toboggan::catalog::Catalog;
use toboggan::fetch::{due, refresh, Fetched};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {err}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), "1\n").unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

fn identity(dir: &Path) {
    git(dir, &["config", "user.email", "t@example.com"]);
    git(dir, &["config", "user.name", "test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
}

struct Repos {
    _tmp: tempfile::TempDir,
    server: PathBuf,
    repo: PathBuf,
}

/// A server with `main` and `lts` (one commit above it, checked out there), and a clone of it as
/// remote `aosp` on `main`, with a local `lts` tracking `aosp/lts`.
fn repos() -> Repos {
    let tmp = tempfile::tempdir().unwrap();
    let server = tmp.path().join("server");
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&server).unwrap();
    git(&server, &["init", "-q", "-b", "main"]);
    identity(&server);
    commit(&server, "h.c");
    git(&server, &["checkout", "-q", "-b", "lts"]);
    commit(&server, "a.c");
    let (from, to) = (server.to_str().unwrap(), repo.to_str().unwrap());
    let clone = ["clone", "-q", "-o", "aosp", "-b", "main", from, to];
    git(tmp.path(), &clone);
    identity(&repo);
    git(&repo, &["branch", "-q", "--track", "lts", "aosp/lts"]);
    Repos {
        _tmp: tmp,
        server,
        repo,
    }
}

fn fetch(repo: &Path, name: &str) -> Result<Fetched, String> {
    refresh(repo, name, &|| false)
}

#[test]
fn a_local_upstream_branch_follows_its_remote_and_nothing_else_moves() {
    let r = repos();
    let old = git(&r.repo, &["rev-parse", "lts"]);
    let main = git(&r.repo, &["rev-parse", "aosp/main"]);
    let hour = Duration::from_secs(3600);
    assert!(due(&r.repo, "lts", hour));
    assert!(!due(&r.repo, "lts", Duration::ZERO));

    let new = commit(&r.server, "b.c");
    git(&r.server, &["checkout", "-q", "main"]);
    commit(&r.server, "m.c");
    git(&r.server, &["tag", "v1"]);
    let moved = Fetched::Moved {
        old,
        new: new.clone(),
    };
    assert_eq!(fetch(&r.repo, "lts"), Ok(moved));
    assert_eq!(git(&r.repo, &["rev-parse", "lts"]), new);
    assert_eq!(git(&r.repo, &["rev-parse", "aosp/lts"]), new);
    assert_eq!(git(&r.repo, &["rev-parse", "aosp/main"]), main);
    assert_eq!(git(&r.repo, &["tag"]), "");
    assert!(!r.repo.join(".git/FETCH_HEAD").exists());
    assert!(!due(&r.repo, "lts", hour));
    assert_eq!(fetch(&r.repo, "lts"), Ok(Fetched::Current));

    // The branch by its remote name; a branch without a remote; a commit.
    assert_eq!(fetch(&r.repo, "aosp/lts"), Ok(Fetched::Current));
    git(&r.repo, &["branch", "-q", "--no-track", "own", "lts"]);
    assert_eq!(fetch(&r.repo, "own"), Ok(Fetched::NoRemote));
    assert_eq!(fetch(&r.repo, &new), Ok(Fetched::NoRemote));
}

#[test]
fn a_branch_in_use_or_with_commits_of_its_own_is_left_alone() {
    let r = repos();
    commit(&r.server, "b.c");
    git(&r.repo, &["checkout", "-q", "lts"]);
    let at = git(&r.repo, &["rev-parse", "lts"]);
    let e = fetch(&r.repo, "lts").unwrap_err();
    assert!(e.contains("checked out"), "{e}");
    assert_eq!(git(&r.repo, &["rev-parse", "lts"]), at);

    let own = commit(&r.repo, "own.c");
    git(&r.repo, &["checkout", "-q", "main"]);
    let e = fetch(&r.repo, "lts").unwrap_err();
    assert!(e.contains("holds commits"), "{e}");
    assert_eq!(git(&r.repo, &["rev-parse", "lts"]), own);

    // An unreachable server: one line, and no second try before the interval.
    git(&r.repo, &["remote", "set-url", "aosp", "/nonexistent"]);
    let e = fetch(&r.repo, "aosp/lts").unwrap_err();
    assert!(e.contains("/nonexistent") && !e.contains('\n'), "{e}");
    assert!(!due(&r.repo, "aosp/lts", Duration::from_secs(3600)));
}

#[test]
fn the_browser_fetches_and_keeps_marks_and_cursor() {
    let r = repos();
    let old = git(&r.repo, &["rev-parse", "lts"]);
    let new = commit(&r.server, "b.c");
    let cat = Catalog::open(&r.repo, "main", "lts", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    let at = app.catalog().rows.iter().position(|x| x.sha == old);
    app.select_catalog_index(at.unwrap());
    app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    app.select_catalog_index(at.unwrap());
    assert!(app.marks().contains_key(&old));

    app.fetch_every(Duration::from_secs(3600));
    let start = Instant::now();
    while app.catalog().upstream != new {
        assert!(start.elapsed() < Duration::from_secs(20), "not followed");
        app.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.catalog().base_index, 2);
    assert!(app.marks().contains_key(&old));
    let row = app.current().map(|r| r.sha.clone());
    assert_eq!(row, Some(old));
}
