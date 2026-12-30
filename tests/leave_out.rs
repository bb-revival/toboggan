// The leave-out list (docs/verbs.md, Leave out): a commit is taken out of the stack after an
// integrate without rewriting a branch, an integrate has to pass again before a merge, and the
// commit can be put back.

use std::path::Path;
use std::process::Command;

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

fn commit(dir: &Path, file: &str, body: &str, msg: &str) -> String {
    std::fs::write(dir.join(file), body).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// main: h1 (base); upstream: h1 + u1 (a.c) + u2 (b.c).
fn repo(tmp: &Path) -> (std::path::PathBuf, String, String, String) {
    let repo = tmp.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let h1 = commit(&repo, "h.c", "1\n", "history one");
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let u1 = commit(&repo, "a.c", "1\n", "upstream one");
    let u2 = commit(&repo, "b.c", "1\n", "upstream two");
    git(&repo, &["checkout", "-q", "main"]);
    (repo, h1, u1, u2)
}

fn toboggan(repo: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .current_dir(repo)
        .env_remove("BKT_BASE")
        .env_remove("BKT_REPO")
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// The browser drawn on a 160x40 test terminal, as text.
fn screen(app: &mut App) -> String {
    use ratatui::{backend::TestBackend, Terminal};
    let mut term = Terminal::new(TestBackend::new(160, 40)).unwrap();
    term.draw(|f| app.render(f)).unwrap();
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

/// Run the browser's job to its end.
fn finish_job(app: &mut App) {
    let start = std::time::Instant::now();
    while app.tick() {
        assert!(start.elapsed().as_secs() < 60, "{:?}", app.job_output());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Run a green integrate to its end: the browser keeps working on its branch at once and sweeps
/// the next commits against it; that sweep is run to its end too and its view closed.
fn finish_integrate(app: &mut App) {
    finish_job(app);
    let st = app.status_text();
    assert!(
        st.contains("Base moved onto it") || st.contains("base is now"),
        "{} {:?}",
        app.status_text(),
        app.job_output()
    );
    assert!(
        !app.status_text().contains("M merge"),
        "{}",
        app.status_text()
    );
    if app.job_running() {
        finish_job(app);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    }
    assert!(!app.job_running());
}

/// A browser on `main` with a build command that passes.
fn browser(tmp: &Path, repo: &Path, base: &str) -> App {
    let cat = Catalog::open(repo, base, "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    app
}

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.follow_head();
}

/// A batch branch `name` off main that picks `sha`.
fn batch(repo: &Path, name: &str, sha: &str) {
    git(repo, &["checkout", "-q", "-b", name, "main"]);
    git(repo, &["cherry-pick", "-x", sha]);
    git(repo, &["checkout", "-q", "main"]);
}

fn live(repo: &Path) -> String {
    git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads/toboggan",
        ],
    )
}

/// The files of `rev`'s tree.
fn files(repo: &Path, rev: &str) -> String {
    git(repo, &["ls-tree", "--name-only", rev]).replace('\n', " ")
}

/// Both batches integrated with `I` in the overview, which is open again with the cursor on the
/// result.
fn integrated(tmp: &Path) -> (std::path::PathBuf, String, String, String, App) {
    let (repo, h1, u1, u2) = repo(tmp);
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp, &repo, "main");
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Char('k'));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    press(&mut app, KeyCode::Esc);
    to_result(&mut app);
    assert_eq!(files(&repo, "toboggan/integrated"), "a.c b.c h.c");
    // Results are ordered by commit date, to the second.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    (repo, h1, u1, u2, app)
}

/// Move the overview's cursor to its last row, the newest result.
fn to_result(app: &mut App) {
    for _ in 0..8 {
        press(app, KeyCode::Char('j'));
    }
}

/// Toggle the commit named by `find` in the open commit picker.
fn toggle(app: &mut App, find: &str) {
    press(app, KeyCode::Char('/'));
    for c in find.chars() {
        press(app, KeyCode::Char(c));
    }
    press(app, KeyCode::Enter);
    press(app, KeyCode::Char(' '));
}

#[test]
fn a_commit_is_left_out_of_a_result_and_the_rest_is_built_and_merged() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2, mut app) = integrated(tmp.path());
    let before = live(&repo);
    let old = git(&repo, &["rev-parse", "toboggan/integrated"]);
    press(&mut app, KeyCode::Enter);
    let text = screen(&mut app);
    assert!(text.contains("0 of 2 left out"), "{text}");
    assert!(
        text.contains(&format!("[x] pick   {}", &u1[..12])),
        "{text}"
    );
    // Esc changes nothing.
    toggle(&mut app, "upstream one");
    assert!(screen(&mut app).contains("1 of 2 left out"));
    press(&mut app, KeyCode::Esc);
    let (_, out) = toboggan(&repo, &["leave-out"]);
    assert!(out.contains("nothing is left out"), "{out}");
    press(&mut app, KeyCode::Enter);
    toggle(&mut app, "upstream one");
    press(&mut app, KeyCode::Enter);
    assert!(
        app.status_text().contains("1 commit(s) left out"),
        "{}",
        app.status_text()
    );
    assert_eq!(live(&repo), before, "no branch is rewritten");
    let text = screen(&mut app);
    assert!(text.contains("1 commit(s) left out are still in"), "{text}");
    assert!(text.contains("holds 1 left out: integrate again"), "{text}");
    assert!(text.contains("every commit left out"), "{text}");
    // The old result was built with the commit: it is not merged any more.
    let result = before
        .lines()
        .find(|l| l.starts_with("toboggan/squish-"))
        .and_then(|l| l.split(' ').next())
        .unwrap()
        .to_string();
    let (ok, out) = toboggan(&repo, &["merge", &result, "--untested"]);
    assert!(!ok && out.contains("left out of the stack"), "{out}");
    assert!(text.contains("M integrate strictly"), "{text}");

    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    assert!(
        app.job_output()
            .join("\n")
            .contains("left out of every stack (1"),
        "{:?}",
        app.job_output()
    );
    press(&mut app, KeyCode::Esc);
    assert_eq!(files(&repo, "toboggan/integrated"), "b.c h.c");
    assert!(!live(&repo).contains(&old), "the old result is retired");
    let now = live(&repo);
    for b in ["toboggan/one", "toboggan/two"] {
        let line = |t: &str| t.lines().find(|l| l.starts_with(b)).unwrap().to_string();
        assert_eq!(line(&now), line(&before), "batches stay as they are");
    }
    // The build passed without the commit, so the result merges as it is.
    let text = screen(&mut app);
    assert!(text.contains("M merge the built result"), "{text}");
    press(&mut app, KeyCode::Char('M'));
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(files(&repo, "main"), "b.c h.c", "{}", app.status_text());
    // What was merged is retired; the batch left out whole was not merged and stays.
    assert!(!live(&repo).contains("toboggan/two"), "{}", live(&repo));
    assert!(live(&repo).contains("toboggan/one"), "{}", live(&repo));
    // Undoing the merge brings the batches back with the commit still left out.
    press(&mut app, KeyCode::Char('u'));
    press(&mut app, KeyCode::Char('y'));
    assert!(live(&repo).contains("toboggan/two"), "{}", live(&repo));
    let (_, out) = toboggan(&repo, &["leave-out"]);
    assert!(out.contains("upstream one"), "{out}");
}

#[test]
fn a_commit_put_back_is_in_the_next_result() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2, mut app) = integrated(tmp.path());
    let (ok, out) = toboggan(&repo, &["leave-out", &u1]);
    assert!(ok && out.contains("1 commit(s) newly left out"), "{out}");
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    press(&mut app, KeyCode::Esc);
    assert_eq!(files(&repo, "toboggan/integrated"), "b.c h.c");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // The new result does not carry the commit; its row still offers it.
    to_result(&mut app);
    press(&mut app, KeyCode::Enter);
    let text = screen(&mut app);
    assert!(
        text.contains(&format!("[ ] pick   {}", &u1[..12])),
        "{text}"
    );
    toggle(&mut app, "upstream one");
    press(&mut app, KeyCode::Enter);
    assert!(
        app.status_text().contains("1 put back"),
        "{}",
        app.status_text()
    );
    to_result(&mut app);
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    assert_eq!(files(&repo, "toboggan/integrated"), "a.c b.c h.c");
}

#[test]
fn leaving_everything_out_returns_to_the_work_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, u2, mut app) = integrated(tmp.path());
    let (ok, out) = toboggan(&repo, &["leave-out", &u1, &u2]);
    assert!(ok, "{out}");
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    assert_eq!(app.catalog().base, h1, "{}", app.status_text());
    assert_eq!(git(&repo, &["rev-parse", "toboggan/integrated"]), h1);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('M'));
    assert!(
        app.status_text().contains("nothing to merge"),
        "{}",
        app.status_text()
    );
    let (ok, out) = toboggan(&repo, &["put-back", "--all"]);
    assert!(ok, "{out}");
    let (_, out) = toboggan(&repo, &["leave-out"]);
    assert!(out.contains("nothing is left out"), "{out}");
}

#[test]
fn what_builds_on_a_left_out_commit_is_dropped_and_named() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2) = repo(tmp.path());
    git(&repo, &["checkout", "-q", "upstream"]);
    let u3 = commit(&repo, "a.c", "1\n2\n", "upstream three, on one");
    git(&repo, &["checkout", "-q", "-b", "toboggan/one", "main"]);
    git(&repo, &["cherry-pick", "-x", &u1, &u3]);
    git(&repo, &["checkout", "-q", "main"]);
    let (ok, out) = toboggan(&repo, &["leave-out", "toboggan/one~1"]);
    assert!(ok && out.contains("upstream one"), "{out}");
    let args = ["squish", "--into", "toboggan/squish-20260101-000000"];
    // Strict, as `M` runs it: nothing is written.
    let (ok, out) = toboggan(&repo, &[&args[..], &["--build-cmd", "true"]].concat());
    assert!(!ok && out.contains("HALTED"), "{out}");
    let (_, out) = toboggan(
        &repo,
        &[&args[..], &["--continue", "--build-cmd", "true"]].concat(),
    );
    assert!(out.contains("dropped (1)"), "{out}");
    assert!(out.contains("upstream three, on one"), "{out}");
}

#[test]
fn a_commit_without_a_source_is_left_out_of_every_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    git(&repo, &["checkout", "-q", "toboggan/one"]);
    commit(&repo, "fix.c", "1\n", "own fix");
    git(&repo, &["checkout", "-q", "main"]);
    commit(&repo, "z.c", "1\n", "local");
    let name = "toboggan/squish-20260101-000000";
    let (ok, out) = toboggan(
        &repo,
        &[
            "squish",
            "--into",
            name,
            "--continue",
            "--build-cmd",
            "true",
        ],
    );
    assert!(ok, "{out}");
    assert_eq!(files(&repo, name), "a.c fix.c h.c z.c");
    // Named by the result's copy, which has another sha than the batch's.
    let (ok, out) = toboggan(&repo, &["leave-out", name]);
    assert!(ok && out.contains("own fix"), "{out}");
    let (ok, out) = toboggan(&repo, &["squish", "--into", "toboggan/squish-preview"]);
    assert!(ok, "{out}");
    assert_eq!(files(&repo, "toboggan/squish-preview"), "a.c h.c z.c");
    let (ok, out) = toboggan(&repo, &["put-back", "toboggan/one"]);
    assert!(ok, "{out}");
    let (_, out) = toboggan(&repo, &["leave-out"]);
    assert!(out.contains("nothing is left out"), "{out}");
}

#[test]
fn picking_a_left_out_commit_again_puts_it_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    let (ok, _) = toboggan(&repo, &["leave-out", &u1]);
    assert!(ok);
    let out_dir = tmp.path().join("patches/20260102-000000");
    let (ok, out) = toboggan(
        &repo,
        &[
            "export",
            &u1,
            "--base",
            "main",
            "-o",
            out_dir.to_str().unwrap(),
        ],
    );
    assert!(ok, "{out}");
    let (_, out) = toboggan(&repo, &["leave-out"]);
    assert!(out.contains("nothing is left out"), "{out}");
    // A name nothing carries changes nothing.
    let (ok, out) = toboggan(&repo, &["leave-out", "main"]);
    assert!(!ok && out.contains("nothing was changed"), "{out}");
}

#[test]
fn a_commit_left_out_for_a_merge_request_arrives_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2, _app) = integrated(tmp.path());
    git(&repo, &["remote", "add", "origin", "/nonexistent"]);
    let (ok, _) = toboggan(&repo, &["leave-out", &u1]);
    assert!(ok);
    // The merge request lands the commit on the fetched branch.
    git(&repo, &["checkout", "-q", "--detach", "main"]);
    git(&repo, &["cherry-pick", &u1]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&repo, &["checkout", "-q", "main"]);
    let (ok, out) = toboggan(&repo, &["pull", "--build-cmd", "true"]);
    assert!(ok, "{out}");
    assert_eq!(files(&repo, "main"), "a.c h.c");
    assert_eq!(files(&repo, "toboggan/integrated"), "a.c b.c h.c");
    let log = git(&repo, &["log", "--format=%s", "toboggan/integrated"]);
    assert_eq!(log.matches("upstream one").count(), 1, "{log}");
}
