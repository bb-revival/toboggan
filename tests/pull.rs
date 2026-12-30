// `toboggan pull` (docs/verbs.md, Pull): commits fetched outside the tool are built with the stack
// on top, and the work branch, the chain and the verdicts move onto them only when that builds.

use std::path::{Path, PathBuf};
use std::process::Command;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toboggan::browse::App;
use toboggan::catalog::Catalog;
use toboggan::results::{self, Record, Status};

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
        .env_remove("BKT_BUILD_CMD")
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

struct Repo {
    dir: PathBuf,
    /// main as it was cloned.
    h1: String,
    u1: String,
    u2: String,
}

/// main: h1 (h.c, a.c); upstream: h1 + u1 (a.c) + u2 (b.c); batches one (u1) and two (u2).
fn repo(tmp: &Path) -> Repo {
    let dir = tmp.join("repo");
    std::fs::create_dir(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@example.com"]);
    git(&dir, &["config", "user.name", "test"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["remote", "add", "origin", "/nonexistent"]);
    commit(&dir, "h.c", "1\n", "history one");
    let h1 = commit(&dir, "a.c", "1\n2\n3\n", "history two");
    git(&dir, &["checkout", "-q", "-b", "upstream"]);
    let u1 = commit(&dir, "a.c", "1\n2\n3\nfix\n", "upstream one");
    let u2 = commit(&dir, "b.c", "1\n", "upstream two");
    git(&dir, &["checkout", "-q", "main"]);
    for (name, sha) in [("toboggan/one", &u1), ("toboggan/two", &u2)] {
        git(&dir, &["checkout", "-q", "-b", name, "main"]);
        git(&dir, &["cherry-pick", "-x", sha]);
        git(&dir, &["checkout", "-q", "main"]);
    }
    Repo { dir, h1, u1, u2 }
}

/// What a `git fetch` leaves: origin/main one commit ahead of `from`, main untouched.
fn fetch(r: &Repo, from: &str, file: &str, body: &str) -> String {
    git(&r.dir, &["checkout", "-q", "--detach", from]);
    let sha = commit(&r.dir, file, body, &format!("remote change to {file}"));
    git(&r.dir, &["update-ref", "refs/remotes/origin/main", &sha]);
    git(&r.dir, &["checkout", "-q", "main"]);
    sha
}

/// A built result holding both batches, with the chain on it, as `I` leaves them.
fn integrated(r: &Repo) -> String {
    let (ok, out) = toboggan(
        &r.dir,
        &[
            "squish",
            "--into",
            "toboggan/squish-20260101-000000",
            "--continue",
            "--build-cmd",
            "true",
        ],
    );
    assert!(ok, "{out}");
    let tip = rev(r, "toboggan/squish-20260101-000000");
    git(&r.dir, &["branch", "-f", "toboggan/integrated", &tip]);
    // Results are ordered by commit date, to the second.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    tip
}

fn rev(r: &Repo, name: &str) -> String {
    git(&r.dir, &["rev-parse", name])
}

/// Every branch with its tip.
fn heads(r: &Repo) -> String {
    git(
        &r.dir,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
        ],
    )
}

fn results_live(r: &Repo) -> Vec<String> {
    heads(r)
        .lines()
        .filter_map(|l| l.strip_prefix("refs/heads/toboggan/squish-"))
        .map(|l| format!("toboggan/squish-{}", l.split(' ').next().unwrap()))
        .collect()
}

fn holds(r: &Repo, a: &str, b: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(&r.dir)
        .args(["merge-base", "--is-ancestor", a, b])
        .status()
        .unwrap()
        .success()
}

fn pull(r: &Repo, build: &str) -> (bool, String) {
    toboggan(&r.dir, &["pull", "--build-cmd", build])
}

#[test]
fn the_branch_and_the_stack_move_onto_what_was_fetched() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let old = integrated(&r);
    let tip = fetch(&r, "main", "h.c", "1\nremote\n");
    let (_, out) = toboggan(&r.dir, &["overview"]);
    assert!(
        out.contains("origin/main has 1 commit(s) main lacks"),
        "{out}"
    );
    let before = heads(&r);
    let (ok, out) = toboggan(&r.dir, &["pull", "-n"]);
    assert!(ok && out.contains("nothing written"), "{out}");
    assert_eq!(heads(&r), before);

    std::fs::write(r.dir.join("a.c"), "0\n1\n2\n3\n").unwrap();
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert!(out.contains("OK: main moved to"), "{out}");
    assert_eq!(rev(&r, "main"), tip, "a plain fast-forward");
    assert_eq!(
        std::fs::read_to_string(r.dir.join("a.c")).unwrap(),
        "0\n1\n2\n3\n",
        "uncommitted edits stay"
    );
    let live = results_live(&r);
    assert_eq!(live.len(), 1, "the old result is retired: {live:?}");
    let new = rev(&r, &live[0]);
    assert_ne!(new, old);
    assert!(holds(&r, &tip, &new));
    assert_eq!(rev(&r, "toboggan/integrated"), new);
    assert_eq!(git(&r.dir, &["show", &format!("{new}:b.c")]), "1");
    assert!(heads(&r).contains("toboggan/one") && heads(&r).contains("toboggan/two"));

    // The result is a built one on the new branch: it merges without another build.
    git(&r.dir, &["checkout", "-q", "a.c"]);
    let (ok, out) = toboggan(&r.dir, &["merge", &live[0]]);
    assert!(ok, "{out}");
    let (ok, out) = pull(&r, "true");
    assert!(ok && out.contains("nothing to pull"), "{out}");
}

#[test]
fn an_untracked_file_in_the_way_is_kept_and_the_branch_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let read = |p: &str| std::fs::read_to_string(r.dir.join(p)).unwrap();
    fetch(&r, "main", ".gitignore", "*.o\n");
    fetch(&r, "origin/main", "same.c", "same\n");
    git(&r.dir, &["checkout", "-q", "--detach", "origin/main"]);
    std::fs::create_dir_all(r.dir.join("tools")).unwrap();
    let tip = commit(&r.dir, "tools/t.c", "t\n", "remote change to tools");
    git(&r.dir, &["update-ref", "refs/remotes/origin/main", &tip]);
    git(&r.dir, &["checkout", "-q", "main"]);

    // `tools` is a file here and a directory there; the ignore file hides itself.
    std::fs::write(r.dir.join(".gitignore"), "KernelSU/\n.gitignore\n").unwrap();
    std::fs::write(r.dir.join("same.c"), "same\n").unwrap();
    std::fs::write(r.dir.join("tools"), "a file\n").unwrap();
    std::fs::write(r.dir.join("mine.txt"), "mine\n").unwrap();
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert!(out.contains("OK: main moved to"), "{out}");
    assert_eq!(rev(&r, "main"), tip);
    assert_eq!(read(".gitignore"), "*.o\n");
    assert_eq!(read("tools/t.c"), "t\n");
    assert_eq!(read("mine.txt"), "mine\n");
    assert!(out.contains(".gitignore, tools was not tracked"), "{out}");
    let status = ["status", "--porcelain", "--untracked-files=no"];
    assert_eq!(git(&r.dir, &status), "");
    // The user's own versions, without the one that was equal.
    let kept = r.dir.join(".git/toboggan-untracked");
    let kept = std::fs::read_dir(kept).unwrap().next().unwrap().unwrap();
    let kept = |p: &str| std::fs::read_to_string(kept.path().join(p));
    assert_eq!(kept(".gitignore").unwrap(), "KernelSU/\n.gitignore\n");
    assert_eq!(kept("tools").unwrap(), "a file\n");
    assert!(kept("same.c").is_err());
}

#[test]
fn a_refused_move_puts_untracked_files_back() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let old = rev(&r, "main");
    fetch(&r, "main", ".gitignore", "*.o\n");
    fetch(&r, "origin/main", "d", "a file there\n");
    std::fs::write(r.dir.join(".gitignore"), "mine\n").unwrap();
    // A directory with files stands where the target has a file.
    std::fs::create_dir(r.dir.join("d")).unwrap();
    std::fs::write(r.dir.join("d/x"), "x\n").unwrap();
    let (ok, out) = pull(&r, "true");
    assert!(!ok && out.contains("was not moved onto it"), "{out}");
    assert_eq!(rev(&r, "main"), old);
    let read = |p: &str| std::fs::read_to_string(r.dir.join(p)).unwrap();
    assert_eq!(read(".gitignore"), "mine\n");
    assert_eq!(read("d/x"), "x\n");
}

#[test]
fn fetched_commits_that_do_not_build_move_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    integrated(&r);
    fetch(&r, "main", "bad.c", "1\n");
    let before = heads(&r);
    let (ok, out) = pull(&r, "test ! -f \"$BKT_WORKTREE/bad.c\"");
    assert!(!ok);
    assert!(
        out.contains("HALTED: origin/main does not build at"),
        "{out}"
    );
    assert_eq!(heads(&r), before);
}

#[test]
fn a_staged_commit_that_breaks_on_the_fetched_ones_is_dropped_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let old = integrated(&r);
    let tip = fetch(&r, "main", "new.c", "1\n");
    let (ok, out) = pull(&r, "! { test -f new.c && test -f b.c; }");
    assert!(ok, "{out}");
    assert!(out.contains(", 1 dropped"), "{out}");
    assert_eq!(rev(&r, "main"), tip);
    let chain = rev(&r, "toboggan/integrated");
    assert!(git(&r.dir, &["show", &format!("{chain}:a.c")]).contains("fix"));
    assert!(!git(&r.dir, &["ls-tree", "--name-only", &chain]).contains("b.c"));
    // The dropped commit was replayed from the old result, which stays live with it.
    assert!(heads(&r).contains(&old));
    assert!(heads(&r).contains("toboggan/two"));
}

#[test]
fn a_stack_that_goes_nowhere_leaves_the_branch_and_the_drops_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    integrated(&r);
    let records = r
        .dir
        .join(".git/benos-kernel-tool/integrate/browser/integrate.jsonl");
    std::fs::create_dir_all(records.parent().unwrap()).unwrap();
    std::fs::write(&records, "{\"kept\":1}\n").unwrap();
    fetch(&r, "main", "new.c", "1\n");
    let before = heads(&r);
    let (ok, out) = pull(
        &r,
        "! { test -f new.c && { test -f b.c || grep -q fix a.c; }; }",
    );
    assert!(!ok);
    assert!(out.contains("nothing staged goes onto it"), "{out}");
    assert_eq!(heads(&r), before);
    assert_eq!(std::fs::read_to_string(&records).unwrap(), "{\"kept\":1}\n");
}

#[test]
fn parted_branches_are_joined_and_a_clash_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let own = commit(&r.dir, "own.c", "1\n", "local work");
    let tip = fetch(&r, &r.h1, "h.c", "1\nremote\n");
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert_eq!(
        git(&r.dir, &["log", "-n1", "--format=%P", "main"]),
        format!("{own} {tip}")
    );
    assert!(holds(&r, "main", "toboggan/integrated"));
    assert_eq!(git(&r.dir, &["status", "--porcelain"]), "");

    commit(&r.dir, "h.c", "1\nlocal\n", "local clash");
    fetch(&r, &tip, "h.c", "1\nremote again\n");
    let before = heads(&r);
    let (ok, out) = pull(&r, "true");
    assert!(!ok);
    assert!(out.contains("change the same lines in h.c"), "{out}");
    assert_eq!(heads(&r), before);
}

#[test]
fn a_branch_moved_outside_the_tool_gets_its_stack_back() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let old = integrated(&r);
    let tip = fetch(&r, "main", "h.c", "1\nremote\n");
    git(&r.dir, &["merge", "-q", "--ff-only", "origin/main"]);
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert_eq!(rev(&r, "main"), tip);
    let chain = rev(&r, "toboggan/integrated");
    assert_ne!(chain, old);
    assert!(holds(&r, &tip, &chain));
}

#[test]
fn staged_work_the_fetched_commits_hold_already_is_not_stacked_again() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    git(&r.dir, &["checkout", "-q", "--detach", "main"]);
    git(&r.dir, &["cherry-pick", "-x", &r.u1, &r.u2]);
    commit(&r.dir, "h.c", "1\nremote\n", "remote");
    git(&r.dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&r.dir, &["checkout", "-q", "main"]);
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert!(out.contains("it holds everything that was staged"), "{out}");
    assert_eq!(rev(&r, "main"), rev(&r, "origin/main"));
    assert!(results_live(&r).is_empty());
}

#[test]
fn the_results_version_of_a_commit_wins_over_the_batchs() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    // The result carries u1 resolved another way than batch one does.
    integrated(&r);
    let name = "toboggan/squish-20260101-000000";
    git(&r.dir, &["checkout", "-q", "--detach", "main"]);
    std::fs::write(r.dir.join("a.c"), "1\n2\n3\nresolved\n").unwrap();
    let msg = format!("upstream one\n\n(cherry picked from commit {})", r.u1);
    git(&r.dir, &["commit", "-qam", &msg]);
    let tip = rev(&r, "HEAD");
    git(&r.dir, &["checkout", "-q", "main"]);
    git(&r.dir, &["branch", "-f", name, &tip]);
    let run = r
        .dir
        .join(".git/benos-kernel-tool/squish/toboggan_squish-20260101-000000/built");
    std::fs::write(run, format!("{tip}\n")).unwrap();
    fetch(&r, "main", "h.c", "1\nremote\n");
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert_eq!(
        git(&r.dir, &["show", "toboggan/integrated:a.c"]),
        "1\n2\n3\nresolved"
    );
    assert!(!out.contains("dropped ("), "{out}");
}

fn record(base: &str, sha: &str, status: Status, path: &str) -> Record {
    serde_json::from_value(serde_json::json!({
        "base": base, "candidate": sha, "short": &sha[..7], "subject": "s",
        "status": status, "changed_paths": [path],
    }))
    .unwrap()
}

#[test]
fn verdicts_that_still_hold_are_carried_to_the_new_base() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let runs = r.dir.join(".git/benos-kernel-tool/runs");
    let run = |base: &str| runs.join(format!("base-{}/results.jsonl", &base[..12]));
    let from = run(&r.h1);
    std::fs::create_dir_all(from.parent().unwrap()).unwrap();
    let id = |c: char| c.to_string().repeat(40);
    for (c, status, path) in [
        ('1', Status::Conflict, "far.c"),
        ('2', Status::Conflict, "h.c"),
        ('3', Status::Builds, "far.c"),
        ('4', Status::Builds, "h.c"),
        ('5', Status::BuildBreaks, "far.c"),
        ('6', Status::Irrelevant, "h.c"),
    ] {
        results::append(&from, &record(&r.h1, &id(c), status, path)).unwrap();
    }
    git(&r.dir, &["branch", "-D", "toboggan/one", "toboggan/two"]);
    let tip = fetch(&r, "main", "h.c", "1\nremote\n");
    let (ok, out) = pull(&r, "true");
    assert!(ok, "{out}");
    assert!(
        out.contains("2 still hold, 1 that built still apply"),
        "{out}"
    );
    let got = results::load(&run(&tip)).unwrap();
    let of = |c| got.get(&id(c)).map(|r| r.status.clone());
    assert_eq!(of('1'), Some(Status::Conflict));
    assert_eq!(of('3'), Some(Status::Applies), "to be built again");
    assert_eq!(of('6'), Some(Status::Irrelevant));
    assert_eq!((of('2'), of('4'), of('5')), (None, None, None));
    assert!(got.values().all(|r| r.base == tip));
    assert_eq!(results::load(&from).unwrap().len(), 6, "the old run stays");
}

fn screen(app: &mut App) -> String {
    screen_of(app, 160, 40)
}

fn screen_of(app: &mut App, width: u16, height: u16) -> String {
    use ratatui::{backend::TestBackend, Terminal};
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|f| app.render(f)).unwrap();
    let buf = term.backend().buffer().clone();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                + "\n"
        })
        .collect()
}

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.follow_head();
}

fn finish_job(app: &mut App) {
    let start = std::time::Instant::now();
    while app.tick() {
        assert!(start.elapsed().as_secs() < 60, "{:?}", app.job_output());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn browser(tmp: &Path, r: &Repo, base: &str) -> App {
    let cat = Catalog::open(&r.dir, base, "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = tmp.join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    app
}

#[test]
fn p_in_the_overview_pulls_and_the_list_goes_on_from_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let old = integrated(&r);
    let mut app = browser(tmp.path(), &r, &old);
    press(&mut app, KeyCode::Char('V'));
    let text = screen(&mut app);
    assert!(!text.contains("fetched"), "{text}");
    press(&mut app, KeyCode::Char('p'));
    assert!(app.status_text().contains("nothing to pull"));

    let tip = fetch(&r, "main", "h.c", "1\nremote\n");
    press(&mut app, KeyCode::Char('r'));
    let text = screen(&mut app);
    assert!(text.contains("p pull 1 fetched"), "{text}");
    press(&mut app, KeyCode::Char('p'));
    // The question stands above its keys.
    let text = screen(&mut app);
    let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s}: {text}"));
    assert!(at("Build that, then everything") < at("y build, then move the base"));
    assert_eq!(text.matches("Build that, then").count(), 1, "{text}");
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(rev(&r, "main"), r.h1);
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Char('y'));
    finish_job(&mut app);
    assert_eq!(rev(&r, "main"), tip, "{:?}", app.job_output());
    // The closing message is longer than a terminal row: all of it is on the screen.
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(app.status_text().chars().count() > 80);
    let text = words(&screen_of(&mut app, 80, 40));
    assert!(text.contains(&words(app.status_text())), "{text}");
    // So is the end of the report, whose lines are longer than its pane.
    let report = app.job_output().join("\n");
    let next = report.lines().rfind(|l| l.trim().len() > 60).unwrap();
    let pane: String = screen_of(&mut app, 100, 40)
        .lines()
        .filter_map(|l| l.split('│').nth_back(1))
        .collect::<Vec<_>>()
        .join(" ");
    let bare = |s: &str| s.split_whitespace().collect::<String>();
    assert!(bare(&pane).contains(&bare(next)), "{next}\n{pane}");
    // On a low screen it takes half the rows at most and says that it goes on.
    let text = screen_of(&mut app, 40, 6);
    assert!(text.contains('…') && text.contains("? all keys"), "{text}");
    let chain = rev(&r, "toboggan/integrated");
    assert_eq!(app.catalog().base, chain);
    press(&mut app, KeyCode::Esc);
    let text = screen(&mut app);
    assert!(text.contains(" Overview "), "{text}");
    assert!(text.contains("M merge the built result"), "{text}");
    assert_eq!(app.catalog().base, chain, "the list stays on the stack");
}

#[test]
fn a_pull_with_nothing_staged_moves_the_list_with_the_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    git(&r.dir, &["branch", "-D", "toboggan/one", "toboggan/two"]);
    let tip = fetch(&r, "main", "h.c", "1\nremote\n");
    let mut app = browser(tmp.path(), &r, "main");
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Char('y'));
    finish_job(&mut app);
    press(&mut app, KeyCode::Esc);
    assert_eq!(rev(&r, "main"), tip);
    assert_eq!(app.catalog().base, tip, "{}", app.status_text());
}
