// The secure stack taken into the user's work (docs/verbs.md, Secure): its row in the overview, the
// secure report's list, and the batch both make of it.

use std::path::{Path, PathBuf};
use std::process::Command;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toboggan::browse::App;
use toboggan::catalog::Catalog;
use toboggan::secure::{self, Band, Item, Outcome, Progress, Verdict, Way};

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

struct Fx {
    tmp: tempfile::TempDir,
    repo: PathBuf,
    base: String,
    fix_a: String,
    fix_c: String,
    fix_d: String,
    hole_e: String,
}

fn outcome(repo: &Path, sha: &str, way: Way, cve: &str) -> Outcome {
    Outcome {
        item: Item {
            sha: sha.into(),
            subject: git(repo, &["log", "-n1", "--format=%s", sha]),
            way,
            band: match way {
                Way::Pick => Band::Above,
                Way::Revert => Band::Tree,
            },
            cves: vec![cve.into()],
        },
        verdict: Verdict::Secured,
        files: Vec::new(),
        excerpt: String::new(),
        note: String::new(),
        again: false,
    }
}

/// Record `outcomes` as the worker's state on `base`, with the branch at `tip`.
fn record(repo: &Path, base: &str, tip: &str, outcomes: Vec<Outcome>) {
    let path = secure::state_path(repo, base).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let p = Progress {
        base: base.into(),
        tip: tip.into(),
        outcomes,
        builds_stopped: false,
    };
    std::fs::write(path, serde_json::to_string(&p).unwrap()).unwrap();
    git(repo, &["branch", "-f", secure::BRANCH, tip]);
}

/// A stack as an earlier worker left it: the fixes of a and c, then the revert of e. The upstream
/// fix of d is not on it. `older` commits lie under the holes.
fn fixture(older: usize) -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    for f in ["a.c", "c.c", "d.c"] {
        commit(&repo, f, "hole\n", &format!("{f}: hole"));
    }
    let hole_e = commit(&repo, "e.c", "hole\n", "e: hole without a fix");
    for i in 0..older {
        git(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", &format!("later {i}")],
        );
    }
    let base = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let fix_a = commit(&repo, "a.c", "fixed\n", "a: fix");
    let fix_c = commit(&repo, "c.c", "fixed\n", "c: fix");
    let fix_d = commit(&repo, "d.c", "fixed\n", "d: fix");
    git(&repo, &["checkout", "-q", "-b", "stack", "main"]);
    git(&repo, &["cherry-pick", "-x", &fix_a, &fix_c]);
    git(&repo, &["revert", "--no-edit", &hole_e]);
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["branch", "-D", "stack"]);
    let secured = vec![
        outcome(&repo, &fix_a, Way::Pick, "CVE-2025-0101"),
        outcome(&repo, &fix_c, Way::Pick, "CVE-2025-0103"),
        outcome(&repo, &hole_e, Way::Revert, "CVE-2025-0105"),
    ];
    record(&repo, &base, &tip, secured);
    Fx {
        tmp,
        repo,
        base,
        fix_a,
        fix_c,
        fix_d,
        hole_e,
    }
}

fn subjects(repo: &Path, range: &str) -> String {
    git(repo, &["log", "--reverse", "--format=%s", range]).replace('\n', " | ")
}

/// Write the worker's report: the stack's commits secured, the fix of d not.
fn report(fx: &Fx) {
    let mut secured = secure::load(&fx.repo, &fx.base).unwrap();
    let mut d = outcome(&fx.repo, &fx.fix_d, Way::Pick, "CVE-2025-0104");
    d.verdict = Verdict::Conflict;
    secured.outcomes.push(d);
    let items: Vec<Item> = secured.outcomes.iter().map(|o| o.item.clone()).collect();
    let r = secure::report(&items, &secured);
    let path = secure::dir(&fx.repo).unwrap().join("report.json");
    std::fs::write(path, serde_json::to_string(&r).unwrap()).unwrap();
}

/// The shas the list shows, sorted.
fn listed(app: &App) -> Vec<String> {
    let mut v = app.visible_shas();
    v.sort();
    v
}

fn sorted(shas: &[&String]) -> Vec<String> {
    let mut v: Vec<String> = shas.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

#[test]
fn staging_makes_a_batch_whose_reverts_run_first() {
    let fx = fixture(0);
    let s = secure::stack(&fx.repo).unwrap().unwrap();
    assert_eq!((s.ready.len(), s.older), (3, false));
    let tip = git(&fx.repo, &["rev-parse", secure::BRANCH]);
    let (ok, text) = toboggan(&fx.repo, &["secure", "--stage"]);
    assert!(ok && text.contains("3 commit(s) staged"), "{text}");
    let branches = live(&fx.repo);
    assert!(
        branches.starts_with("toboggan/secure-") && branches.ends_with(&tip),
        "{branches}"
    );
    // The worker's branch stays; nothing is left to stage.
    assert_eq!(git(&fx.repo, &["rev-parse", secure::BRANCH]), tip);
    let (ok, text) = toboggan(&fx.repo, &["secure", "--stage"]);
    assert!(!ok && text.contains("nothing new"), "{text}");

    let (ok, text) = toboggan(
        &fx.repo,
        &["squish", "--into", "toboggan/squish-1", "--no-build"],
    );
    assert!(ok, "{text}");
    assert_eq!(
        subjects(&fx.repo, "main..toboggan/squish-1"),
        "Revert \"e: hole without a fix\" | a: fix | c: fix"
    );
}

#[test]
fn the_overview_row_integrates_the_stack_and_m_merges_it() {
    let fx = fixture(0);
    let mut app = browser(fx.tmp.path(), &fx.repo, "main");
    press(&mut app, KeyCode::Char('V'));
    let text = screen(&mut app);
    assert!(
        text.contains("secure (CVE commits the worker built)"),
        "{text}"
    );
    assert!(text.contains("built on this base, not staged"), "{text}");
    assert!(
        text.contains("3 CVE commit(s) the secure worker built"),
        "{text}"
    );
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    assert_eq!(files(&fx.repo, "toboggan/integrated"), "a.c c.c d.c");
    assert_eq!(
        subjects(&fx.repo, "main..toboggan/integrated"),
        "Revert \"e: hole without a fix\" | a: fix | c: fix"
    );
    press(&mut app, KeyCode::Esc);
    let text = screen(&mut app);
    assert!(text.contains("nothing new: all 3"), "{text}");
    press(&mut app, KeyCode::Char('M'));
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(files(&fx.repo, "main"), "a.c c.c d.c");
    assert!(!live(&fx.repo).contains("toboggan/secure-"));
    assert!(secure::stack(&fx.repo).unwrap().unwrap().ready.is_empty());
}

#[test]
fn b_on_the_row_writes_the_preview_with_the_users_batch() {
    let fx = fixture(0);
    git(&fx.repo, &["checkout", "-q", "-b", "toboggan/mine", "main"]);
    git(&fx.repo, &["cherry-pick", "-x", &fx.fix_d]);
    git(&fx.repo, &["checkout", "-q", "main"]);
    let mut app = browser(fx.tmp.path(), &fx.repo, "main");
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Char('k'));
    press(&mut app, KeyCode::Char('B'));
    finish_job(&mut app);
    let log = subjects(&fx.repo, "main..toboggan/squish-preview");
    assert!(log.starts_with("Revert \"e:"), "{log}");
    assert!(
        log.contains("a: fix | c: fix") && log.contains("d: fix"),
        "{log}"
    );
}

#[test]
fn a_stack_on_an_older_base_and_one_that_grew_are_taken_in() {
    let fx = fixture(0);
    commit(&fx.repo, "own.c", "1\n", "own change");
    let s = secure::stack(&fx.repo).unwrap().unwrap();
    assert!(s.older && s.state().contains("older base"), "{}", s.state());
    let mut app = browser(fx.tmp.path(), &fx.repo, "main");
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    assert_eq!(files(&fx.repo, "toboggan/integrated"), "a.c c.c d.c own.c");

    // The worker goes on: only what it added is new.
    let old = secure::load(&fx.repo, &fx.base).unwrap();
    git(&fx.repo, &["checkout", "-q", "--detach", &old.tip]);
    git(&fx.repo, &["cherry-pick", "-x", &fx.fix_d]);
    let tip = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["checkout", "-q", "main"]);
    let mut outcomes = old.outcomes;
    outcomes.push(outcome(&fx.repo, &fx.fix_d, Way::Pick, "CVE-2025-0104"));
    record(&fx.repo, &fx.base, &tip, outcomes);
    let s = secure::stack(&fx.repo).unwrap().unwrap();
    let ready: Vec<&str> = s.ready.iter().map(|o| o.item.sha.as_str()).collect();
    assert_eq!(ready, vec![fx.fix_d.as_str()]);
    let (_, n) = secure::stage(&fx.repo).unwrap();
    assert_eq!(n, 1);
    let into = "toboggan/squish-grown";
    let (ok, text) = toboggan(
        &fx.repo,
        &[
            "squish",
            "--base",
            "toboggan/integrated",
            "--into",
            into,
            "--no-build",
        ],
    );
    assert!(ok, "{text}");
    assert_eq!(
        subjects(&fx.repo, "toboggan/integrated..toboggan/squish-grown"),
        "d: fix"
    );
}

#[test]
fn what_is_left_out_is_not_ready() {
    let fx = fixture(0);
    let mut app = browser(fx.tmp.path(), &fx.repo, "main");
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Enter);
    let text = screen(&mut app);
    assert!(text.contains("toboggan-secure: 0 of 3 left out"), "{text}");
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    let s = secure::stack(&fx.repo).unwrap().unwrap();
    assert_eq!(s.ready.len(), 2);
    assert!(s.state().contains("1 others"), "{}", s.state());
}

#[test]
fn the_secure_report_lists_the_commits_of_the_part_shown() {
    let fx = fixture(0);
    report(&fx);
    let mut app = browser(fx.tmp.path(), &fx.repo, "main");
    // A filter that hides them all outside the report.
    press(&mut app, KeyCode::Char('/'));
    for c in "own".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Enter);
    let outside = listed(&app);
    press(&mut app, KeyCode::Char('w'));
    let ready = sorted(&[&fx.fix_a, &fx.fix_c, &fx.hole_e]);
    assert_eq!(listed(&app), ready);
    let text = screen(&mut app);
    assert!(
        text.contains("READY TO INCLUDE") && !text.contains("NOT SECURED"),
        "{text}"
    );
    press(&mut app, KeyCode::Char('s'));
    assert_eq!(listed(&app), vec![fx.fix_d.clone()]);
    press(&mut app, KeyCode::Char('s'));
    assert_eq!(listed(&app).len(), 4);
    press(&mut app, KeyCode::Char('s'));
    assert_eq!(listed(&app), ready);
    press(&mut app, KeyCode::Char('w'));
    assert_eq!(listed(&app), outside);

    // I with nothing marked takes in what is ready.
    press(&mut app, KeyCode::Char('w'));
    press(&mut app, KeyCode::Char('I'));
    finish_integrate(&mut app);
    assert_eq!(files(&fx.repo, "toboggan/integrated"), "a.c c.c d.c");
}

#[test]
fn a_commit_older_than_the_history_read_joins_the_reports_list() {
    let fx = fixture(3 * toboggan::catalog::HISTORY_CHUNK / 2);
    report(&fx);
    let mut app = browser(fx.tmp.path(), &fx.repo, "main");
    press(&mut app, KeyCode::Char('w'));
    assert!(!listed(&app).contains(&fx.hole_e));
    for _ in 0..20 {
        app.pump();
    }
    assert!(listed(&app).contains(&fx.hole_e));
    assert_eq!(listed(&app).len(), 3);
}

#[test]
fn two_stages_within_a_second_get_names_of_their_own() {
    let fx = fixture(0);
    let (first, _) = secure::stage(&fx.repo).unwrap();
    let old = secure::load(&fx.repo, &fx.base).unwrap();
    git(&fx.repo, &["checkout", "-q", "--detach", &old.tip]);
    git(&fx.repo, &["cherry-pick", "-x", &fx.fix_d]);
    let tip = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["checkout", "-q", "main"]);
    let mut outcomes = old.outcomes;
    outcomes.push(outcome(&fx.repo, &fx.fix_d, Way::Pick, "CVE-2025-0104"));
    record(&fx.repo, &fx.base, &tip, outcomes);
    let (second, n) = secure::stage(&fx.repo).unwrap();
    assert_eq!(n, 1);
    assert_ne!(first, second);
}
