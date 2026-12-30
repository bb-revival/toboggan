// The way back: a checked-out preview is a test and not the work branch, a dropped commit is never
// merged nor put back by a squish, and results, merges and retired branches can be undone.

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

/// Breaks the build on b.c (`upstream two`).
const NO_B: &str = "test ! -f b.c";

fn live(repo: &Path) -> String {
    git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/toboggan",
        ],
    )
}

fn row(text: &str, name: &str) -> String {
    text.lines()
        .find(|l| l.contains(name))
        .unwrap_or_default()
        .to_string()
}

/// `I` in the overview on every batch, run to its end and closed.
fn integrate_all(app: &mut App) {
    press(app, KeyCode::Char('V'));
    for _ in 0..4 {
        press(app, KeyCode::Char('k'));
    }
    for _ in 0..2 {
        press(app, KeyCode::Char(' '));
    }
    press(app, KeyCode::Char('I'));
    finish_integrate(app);
}

#[test]
fn a_checked_out_preview_is_a_test_not_the_work_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp.path(), &repo, "main");
    press(&mut app, KeyCode::Char('B'));
    press(&mut app, KeyCode::Enter);
    finish_job(&mut app);
    press(&mut app, KeyCode::Esc);
    git(&repo, &["checkout", "-q", "toboggan/squish-preview"]);
    press(&mut app, KeyCode::Char('j'));
    assert_eq!(app.catalog().base, h1, "the base stays on main");
    press(&mut app, KeyCode::Char('V'));
    let text = screen(&mut app);
    assert!(!text.contains("already merged"), "{text}");
    assert!(
        text.contains("squish-preview is checked out for a test")
            && text.contains("branch is main"),
        "{text}"
    );
    assert!(text.contains("M integrate strictly"), "{text}");
    // M refuses there, naming the branch it needs.
    press(&mut app, KeyCode::Char('M'));
    assert!(
        app.status_text().contains("check out main first"),
        "{}",
        app.status_text()
    );
    let (ok, out) = toboggan(&repo, &["merge", "toboggan/one", "--untested"]);
    assert!(!ok && out.contains("check out main first"), "{out}");
    let (_, out) = toboggan(&repo, &["overview"]);
    assert!(out.contains("work branch: main"), "{out}");
    git(&repo, &["checkout", "-q", "main"]);
    press(&mut app, KeyCode::Char('r'));
    let text = screen(&mut app);
    assert!(!text.contains("already merged"), "{text}");
    assert_eq!(app.catalog().base, h1);
}

#[test]
fn the_preview_leaves_out_what_integrate_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp.path(), &repo, "main");
    app.build_cmd = Some(NO_B.into());
    integrate_all(&mut app);
    let result = git(&repo, &["rev-parse", "toboggan/integrated^{tree}"]);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('B'));
    press(&mut app, KeyCode::Enter);
    finish_job(&mut app);
    // Only the dropped commit was left to add: the preview never takes it back, and is the result.
    let preview = git(
        &repo,
        &[
            "for-each-ref",
            "--format=%(tree)",
            "refs/heads/toboggan/squish-preview",
        ],
    );
    assert_eq!(preview, result);
    assert!(
        app.status_text().contains("holds everything staged"),
        "{}",
        app.status_text()
    );
    assert!(
        app.job_output().join("\n").contains("left out (1)"),
        "{:?}",
        app.job_output()
    );
}

#[test]
fn a_batch_with_a_dropped_commit_is_not_merged() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, u2) = repo(tmp.path());
    // The batch holds a commit main has a copy of, and one that breaks.
    git(&repo, &["checkout", "-q", "-b", "toboggan/both", "main"]);
    git(&repo, &["cherry-pick", "-x", &u1, &u2]);
    git(&repo, &["checkout", "-q", "main"]);
    commit(&repo, "z.c", "1\n", "local");
    git(&repo, &["cherry-pick", &u1]);
    let mut app = browser(tmp.path(), &repo, "main");
    app.build_cmd = Some(NO_B.into());
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Char('I'));
    finish_job(&mut app);
    press(&mut app, KeyCode::Esc);
    let text = screen(&mut app);
    assert!(text.contains(" Overview "), "{text}");
    assert!(!text.contains("already merged"), "{text}");
    assert!(text.contains("M integrate strictly"), "{text}");
    assert!(live(&repo).contains("toboggan/both"));
}

#[test]
fn a_bad_result_is_discarded_and_everything_is_built_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp.path(), &repo, "main");
    integrate_all(&mut app);
    press(&mut app, KeyCode::Esc);
    let text = screen(&mut app);
    assert_eq!(text.matches("built in squish-").count(), 2, "{text}");
    assert_ne!(app.catalog().base, h1);
    // Everything is in the result; I on it builds the whole again from main, and this time the
    // build finds the breaker.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    app.build_cmd = Some(NO_B.into());
    for _ in 0..6 {
        press(&mut app, KeyCode::Char('j'));
    }
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    press(&mut app, KeyCode::Esc);
    let text = screen(&mut app);
    assert!(
        row(&text, "toboggan/two").contains("without 1 dropped commit(s)"),
        "{text}"
    );
    // D on the result: the chain and the list go back to main.
    for _ in 0..6 {
        press(&mut app, KeyCode::Char('j'));
    }
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(app.catalog().base, h1, "{}", app.status_text());
    assert_eq!(git(&repo, &["rev-parse", "toboggan/integrated"]), h1);
}

#[test]
fn a_merge_is_undone_and_its_batches_are_live_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp.path(), &repo, "main");
    integrate_all(&mut app);
    press(&mut app, KeyCode::Esc);
    let before = live(&repo);
    press(&mut app, KeyCode::Char('M'));
    press(&mut app, KeyCode::Char('y'));
    assert_ne!(git(&repo, &["rev-parse", "main"]), h1);
    assert!(!live(&repo).contains("toboggan/one"));
    std::fs::write(repo.join("h.c"), "edited\n").unwrap();
    // The overview, where M was pressed, is open again.
    let text = screen(&mut app);
    assert!(text.contains("u undo the last merge"), "{text}");
    // n leaves the merge alone.
    press(&mut app, KeyCode::Char('u'));
    press(&mut app, KeyCode::Char('n'));
    assert_ne!(git(&repo, &["rev-parse", "main"]), h1);
    press(&mut app, KeyCode::Char('u'));
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(
        git(&repo, &["rev-parse", "main"]),
        h1,
        "{}",
        app.status_text()
    );
    assert_eq!(live(&repo), before);
    assert!(!repo.join("a.c").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("h.c")).unwrap(),
        "edited\n"
    );
    let text = screen(&mut app);
    assert!(text.contains("M merge the built result"), "{text}");
    assert!(git(&repo, &["for-each-ref", "refs/toboggan/attic/"]).is_empty());
}

#[test]
fn only_an_unpushed_merge_at_the_tip_is_undone() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2) = repo(tmp.path());
    let (ok, out) = toboggan(&repo, &["undo"]);
    assert!(!ok && out.contains("no merge to undo"), "{out}");
    batch(&repo, "toboggan/one", &u1);
    let (ok, out) = toboggan(&repo, &["merge", "toboggan/one", "--untested"]);
    assert!(ok, "{out}");
    let merged = git(&repo, &["rev-parse", "main"]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", &merged]);
    let (ok, _) = toboggan(&repo, &["undo"]);
    assert!(!ok, "a pushed merge stays");
    git(&repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    commit(&repo, "z.c", "1\n", "on top");
    let (ok, _) = toboggan(&repo, &["undo"]);
    assert!(!ok, "commits on top of it stay");
    git(&repo, &["reset", "-q", "--hard", &merged]);
    let (ok, out) = toboggan(&repo, &["undo"]);
    assert!(ok && out.contains("toboggan/one is live again"), "{out}");
}

#[test]
fn retired_branches_come_back_from_the_attic() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _h1, u1, _u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    let tip = git(&repo, &["rev-parse", "toboggan/one"]);
    let mut app = browser(tmp.path(), &repo, "main");
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('y'));
    assert!(live(&repo).is_empty());
    // Merging says what is missing instead of claiming main holds the batch.
    press(&mut app, KeyCode::Char('M'));
    assert!(
        app.status_text().contains("no live batch"),
        "{}",
        app.status_text()
    );
    assert!(screen(&mut app).contains("R restore this branch"));
    press(&mut app, KeyCode::Char('R'));
    assert_eq!(git(&repo, &["rev-parse", "toboggan/one"]), tip);
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('y'));
    let (ok, out) = toboggan(&repo, &["restore", "toboggan/one"]);
    assert!(ok, "{out}");
    assert_eq!(git(&repo, &["rev-parse", "toboggan/one"]), tip);
}

#[test]
fn d_moves_every_selected_branch_to_the_attic() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp.path(), &repo, "main");
    integrate_all(&mut app);
    press(&mut app, KeyCode::Esc);
    assert_ne!(app.catalog().base, h1);
    // Every row, the result the list works on included.
    for _ in 0..6 {
        press(&mut app, KeyCode::Char('k'));
    }
    let rows = live(&repo)
        .lines()
        .filter(|l| !l.contains("integrated"))
        .count();
    assert_eq!(rows, 3, "{}", live(&repo));
    for _ in 0..3 {
        press(&mut app, KeyCode::Char(' '));
    }
    let text = screen(&mut app);
    assert!(text.contains("D retire 3 selected to the attic"), "{text}");
    let before = live(&repo);
    press(&mut app, KeyCode::Char('D'));
    let asked = app.status_text().to_string();
    assert!(asked.contains("retire 3 branches to the attic"), "{asked}");
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(live(&repo), before);
    assert!(screen(&mut app).contains("3 selected"));
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('y'));
    let said = app.status_text().to_string();
    assert!(said.contains("3 branches moved to the attic"), "{said}");
    assert!(!live(&repo).contains("toboggan/one"));
    assert!(!live(&repo).contains("toboggan/squish-"));
    assert_eq!(app.catalog().base, h1, "{said}");
    assert_eq!(git(&repo, &["rev-parse", "toboggan/integrated"]), h1);

    // A checked-out branch stays, and the message says why.
    batch(&repo, "toboggan/three", &u1);
    batch(&repo, "toboggan/four", &u2);
    git(&repo, &["checkout", "-q", "toboggan/three"]);
    let mut app = browser(tmp.path(), &repo, "main");
    press(&mut app, KeyCode::Char('V'));
    for _ in 0..6 {
        press(&mut app, KeyCode::Char('k'));
    }
    for _ in 0..12 {
        if screen(&mut app).contains("D retire 2 selected") {
            break;
        }
        let on_attic = screen(&mut app).contains("G reclaim");
        press(&mut app, KeyCode::Char(if on_attic { 'j' } else { ' ' }));
    }
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('y'));
    let said = app.status_text().to_string();
    assert!(said.contains("toboggan/four moved to the attic"), "{said}");
    assert!(said.contains("toboggan/three kept"), "{said}");
    assert!(live(&repo).contains("toboggan/three"));
    assert!(!live(&repo).contains("toboggan/four"));
}

#[test]
fn the_base_after_a_merge_is_the_newest_commit_merged() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, u2) = repo(tmp.path());
    batch(&repo, "toboggan/one", &u1);
    batch(&repo, "toboggan/two", &u2);
    let mut app = browser(tmp.path(), &repo, "main");
    // M with nothing integrated yet: the list is on main and follows the merge.
    press(&mut app, KeyCode::Char('M'));
    press(&mut app, KeyCode::Char('y'));
    finish_job(&mut app);
    press(&mut app, KeyCode::Esc);
    let merge = git(&repo, &["rev-parse", "main"]);
    let newest = git(&repo, &["rev-parse", "main^2"]);
    assert_eq!(git(&repo, &["rev-parse", "main^1"]), h1);
    assert_eq!(app.catalog().base, newest, "{}", app.status_text());
    // The same after a restart, for the list and for whatever names the branch.
    let app2 = browser(tmp.path(), &repo, "main");
    assert_eq!(app2.catalog().base, newest);
    assert_eq!(
        toboggan::work::resolve_base(&repo, "HEAD").unwrap(),
        newest,
        "the secure worker's base"
    );

    // Verdicts an earlier version swept against the merge hold for that commit as they are.
    let runs = repo.join(".git/benos-kernel-tool/runs");
    let run = |sha: &str| runs.join(format!("base-{}/results.jsonl", &sha[..12]));
    std::fs::create_dir_all(run(&merge).parent().unwrap()).unwrap();
    let rec = serde_json::json!({
        "base": merge, "candidate": u1, "short": &u1[..7], "subject": "s",
        "status": "build_breaks", "changed_paths": ["a.c"],
    });
    std::fs::write(run(&merge), format!("{rec}\n")).unwrap();
    toboggan::pull::adopt_run(&repo, &merge, &newest).unwrap();
    let got = toboggan::results::load(&run(&newest)).unwrap();
    assert_eq!(got[&u1].status, toboggan::results::Status::BuildBreaks);
    assert_eq!(got[&u1].base, newest);

    // A commit made on the merge is a real one: the list follows it.
    let c = commit(&repo, "z.c", "1\n", "local work");
    press(&mut app, KeyCode::Char('j'));
    assert_eq!(app.catalog().base, c, "{}", app.status_text());

    // A merge of two sides with commits of their own is its own base.
    git(&repo, &["checkout", "-q", "-b", "side", "HEAD~1"]);
    commit(&repo, "y.c", "1\n", "side work");
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["merge", "-q", "--no-edit", "side"]);
    let joined = git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(toboggan::work::resolve_base(&repo, "HEAD").unwrap(), joined);
}

#[test]
fn integrate_waits_while_the_list_is_on_another_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, h1, u1, _) = repo(tmp.path());
    git(&repo, &["branch", "vendor", "main"]);
    // next and vendor each have a commit the other lacks.
    git(&repo, &["checkout", "-q", "-b", "next", "main"]);
    let next = commit(&repo, "n.c", "1\n", "next: its own");
    git(&repo, &["checkout", "-q", "vendor"]);
    let vendor = commit(&repo, "v.c", "1\n", "vendor: its own");
    git(&repo, &["checkout", "-q", "vendor"]);
    let mut app = browser(tmp.path(), &repo, "vendor");
    let text = screen(&mut app);
    assert!(text.contains(" vendor  test"), "{text}");
    assert!(!text.contains("list on"), "{text}");

    // Opened with BKT_BASE on a branch that is no longer the one checked out.
    git(&repo, &["checkout", "-q", "next"]);
    let mut app = browser(tmp.path(), &repo, "vendor");
    let text = screen(&mut app);
    assert!(text.contains(" next (list on vendor)  test"), "{text}");
    batch(&repo, "toboggan/one", &u1);
    git(&repo, &["checkout", "-q", "next"]);
    let row = app.catalog().rows.iter().position(|r| r.sha == u1).unwrap();
    app.select_catalog_index(row);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Char('I'));
    assert!(
        app.status_text().contains("'I' builds on next"),
        "{}",
        app.status_text()
    );
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.catalog().base, vendor);
    press(&mut app, KeyCode::Char('V'));
    let text = screen(&mut app);
    assert!(text.contains(" Overview  next (list on vendor)"), "{text}");
    press(&mut app, KeyCode::Char('I'));
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(app.catalog().base, next);
    assert!(
        app.status_text()
            .contains("also takes the 1 toboggan/* branch(es)"),
        "{}",
        app.status_text()
    );
    assert!(!live(&repo).contains("squish"), "nothing was built");

    // On an older commit of the branch the title says so, and `I` is not held up.
    let mut app = browser(tmp.path(), &repo, &h1);
    let text = screen(&mut app);
    assert!(text.contains(" next (list on main)"), "{text}");
}
