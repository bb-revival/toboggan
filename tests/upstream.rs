// The upstream branch: found by its short name, explained when it is missing, and kept across
// browser sessions; and the stop of an integrate that is still making its batches.

use std::path::Path;
use std::process::Command;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toboggan::browse::App;
use toboggan::catalog::Catalog;
use toboggan::config::UpstreamOpts;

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

fn commit(dir: &Path, file: &str, msg: &str) -> String {
    std::fs::write(dir.join(file), "1\n").unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// `main` with one commit; `android12-5.10` one and `aosp/android12-5.10-lts` three above it, the
/// latter as a remote-tracking branch only.
fn repo(tmp: &Path) -> (std::path::PathBuf, Vec<String>) {
    let repo = tmp.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    commit(&repo, "h.c", "history");
    git(&repo, &["checkout", "-q", "-b", "android12-5.10"]);
    let mut ups = vec![commit(&repo, "a.c", "first")];
    git(&repo, &["checkout", "-q", "--detach"]);
    ups.push(commit(&repo, "b.c", "second"));
    ups.push(commit(&repo, "c.c", "third"));
    let lts = "refs/remotes/aosp/android12-5.10-lts";
    git(&repo, &["update-ref", lts, "HEAD"]);
    git(&repo, &["checkout", "-q", "main"]);
    (repo, ups)
}

#[test]
fn a_fetched_branch_is_found_without_its_remote() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, ups) = repo(tmp.path());
    let cat = Catalog::open(&repo, "main", "android12-5.10-lts", None).unwrap();
    assert_eq!(cat.upstream_name, "aosp/android12-5.10-lts");
    assert_eq!(cat.upstream, ups[2]);

    // A second remote with another commit: named, not guessed between.
    let other = "refs/remotes/mirror/android12-5.10-lts";
    git(&repo, &["update-ref", other, &ups[1]]);
    let e = Catalog::open(&repo, "main", "android12-5.10-lts", None)
        .err()
        .unwrap();
    let e = format!("{e:#}");
    assert!(
        e.contains("aosp/android12-5.10-lts, mirror/android12-5.10-lts"),
        "{e}"
    );

    let e = Catalog::open(&repo, "main", "android13-5.10", None)
        .err()
        .unwrap();
    let e = format!("{e:#}");
    assert!(
        e.contains("no upstream branch 'android13-5.10'") && e.contains("aosp/android12-5.10-lts"),
        "{e}"
    );
    assert!(!e.contains("rev-parse") && !e.contains("fatal"), "{e}");
}

#[test]
fn the_upstream_chosen_in_the_browser_is_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo(tmp.path());
    let opts = |name: &str| UpstreamOpts {
        upstream: name.into(),
    };
    let configured = opts("android12-5.10");
    assert_eq!(configured.for_browser(&repo), "android12-5.10");

    let cat = Catalog::open(&repo, "main", "android12-5.10", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.switch_upstream("aosp/android12-5.10-lts");
    assert_eq!(configured.for_browser(&repo), "aosp/android12-5.10-lts");
    // Another name given on the command line, or set since, wins over the choice.
    assert_eq!(opts("main").for_browser(&repo), "main");
    // The branch is gone: the configured one again.
    git(
        &repo,
        &["update-ref", "-d", "refs/remotes/aosp/android12-5.10-lts"],
    );
    assert_eq!(configured.for_browser(&repo), "android12-5.10");
}

#[test]
fn an_integrate_still_making_its_batch_can_be_stopped() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, ups) = repo(tmp.path());
    let cat = Catalog::open(&repo, "main", "android12-5.10-lts", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    for sha in &ups {
        let rows = &app.catalog().rows;
        let i = rows.iter().position(|r| r.sha == *sha).unwrap();
        app.select_catalog_index(i);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    }
    // Esc arrives while the second commit is about to be applied.
    let mut asked = 0;
    app.stop_probe = Some(Box::new(move || {
        asked += 1;
        asked == 2
    }));
    app.handle_key(KeyEvent::new(KeyCode::Char('I'), KeyModifiers::NONE));
    app.run_pending();
    let status = app.status_text();
    assert!(status.contains("integrate stopped"), "{status}");
    assert_eq!(app.marks().len(), 3);
    assert!(!app.tick());
    let branches = git(&repo, &["for-each-ref", "refs/heads/toboggan"]);
    assert!(branches.is_empty(), "{branches}");
    let trees = git(&repo, &["worktree", "list"]);
    assert_eq!(trees.lines().count(), 1, "{trees}");

    // The marks go through when `I` is pressed again.
    app.stop_probe = None;
    app.handle_key(KeyEvent::new(KeyCode::Char('I'), KeyModifiers::NONE));
    app.run_pending();
    let start = std::time::Instant::now();
    while app.tick() {
        app.run_pending();
        assert!(start.elapsed().as_secs() < 60, "{:?}", app.job_output());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(app.marks().is_empty(), "{:?}", app.marks());
}
