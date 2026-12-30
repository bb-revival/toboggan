// Moves to point releases (docs/verbs.md, Point release): the list, the merge of one release, the
// build of it by `pull`, and the row in the overview.

use std::path::{Path, PathBuf};
use std::process::Command;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toboggan::annotate::CveIndex;
use toboggan::browse::App;
use toboggan::catalog::Catalog;
use toboggan::release::{self, Given, Merged, Wish};
use toboggan::resolve;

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

fn commit(dir: &Path, files: &[(&str, &str)], msg: &str) -> String {
    for (f, text) in files {
        std::fs::write(dir.join(f), text).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

fn code(name: &str, step: u32) -> String {
    format!("int {name}_probe(void)\n{{\n\treturn {name}_setup_number_{step}(dev);\n}}\n")
}

fn makefile(sub: u32) -> String {
    format!("VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = {sub}\n")
}

/// The upstream has the releases 5.10.1 to 5.10.4; the vendor tree took 5.10.2 in a bulk commit that
/// names none of it and changed `both.c`, as release 4 does. Release 3 fixes a CVE.
struct Tree {
    tmp: tempfile::TempDir,
    repo: PathBuf,
    work: String,
    third: String,
}

impl Tree {
    fn new() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        let names = ["one", "two", "both"];
        let start: Vec<(String, String)> = names
            .iter()
            .map(|n| (format!("{n}.c"), code(n, 0)))
            .collect();
        let mut start: Vec<(&str, &str)> = start.iter().map(|(a, b)| (&a[..], &b[..])).collect();
        let first = makefile(1);
        start.push(("Makefile", &first));
        commit(&repo, &start, "Linux 5.10.1");
        git(&repo, &["checkout", "-q", "-b", "upstream"]);
        commit(&repo, &[("one.c", &code("one", 2))], "one: step 2");
        commit(&repo, &[("Makefile", &makefile(2))], "Linux 5.10.2");
        let fix = commit(&repo, &[("two.c", &code("two", 3))], "two: step 3");
        commit(&repo, &[("Makefile", &makefile(3))], "Linux 5.10.3");
        // The branch mends a release after taking it.
        let third = commit(&repo, &[("mend.c", &code("mend", 3))], "mend 5.10.3");
        let four = [("both.c", &code("both", 4)[..]), ("Makefile", &makefile(4))];
        commit(&repo, &four, "Linux 5.10.4");
        commit(&repo, &[("new.c", &code("new", 4))], "new");
        git(&repo, &["checkout", "-q", "main"]);
        let work = commit(
            &repo,
            &[
                ("one.c", &code("one", 2)),
                ("both.c", &code("both", 9)),
                ("Makefile", &makefile(2)),
            ],
            "vendor drop",
        );
        let dir = tmp.path().join("vulns/cve/published/2025");
        std::fs::create_dir_all(&dir).unwrap();
        let dyad = format!("4.9:0:5.10.3:{fix}\n");
        std::fs::write(dir.join("CVE-2025-0001.dyad"), dyad).unwrap();
        Tree {
            tmp,
            repo,
            work,
            third,
        }
    }

    fn index(&self) -> CveIndex {
        CveIndex::build(&self.tmp.path().join("vulns")).unwrap()
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
            .current_dir(&self.repo)
            .env("BKT_CONFIG", "none")
            .args(args)
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }

    fn rev(&self, name: &str) -> String {
        git(&self.repo, &["rev-parse", name])
    }
}

#[test]
fn a_release_is_merged_from_where_the_code_stands_and_built_before_the_branch_moves() {
    let t = Tree::new();
    let index = t.index();
    let given = Given {
        cves: Some(&index),
        compiled: None,
    };
    let all = release::list(&t.repo, "main", "upstream", given).unwrap();
    assert_eq!(all.from_version, "5.10.2");
    let got: Vec<(&str, String)> = all
        .list
        .iter()
        .map(|r| (&r.version[..], r.line()))
        .collect();
    let want = [
        ("5.10.3", "no conflicts, closes 1 CVEs".to_string()),
        (
            "5.10.4",
            "1 file to decide (1 place(s)), closes 1 CVEs".to_string(),
        ),
    ];
    assert_eq!(got, want);
    assert_eq!(all.list[0].sha, t.third);
    // Read from the file the second time, and not for another commit.
    assert_eq!(
        release::known(&t.repo, &all.work, &all.upstream, given),
        Some(all.clone())
    );
    assert!(release::known(&t.repo, &t.third, &all.upstream, given).is_none());

    let pick = ["point-release", "--upstream", "upstream", "--to", "5.10.3"];
    let (ok, text) = t.run(&[&pick[..], &["--merge"]].concat());
    assert!(ok, "{text}");
    let kept = release::ref_name("5.10.3");
    assert!(text.contains(&format!("toboggan pull {kept}")), "{text}");
    assert_eq!(t.rev("main"), t.work);
    assert_eq!(t.rev(&format!("{kept}^1")), t.work);
    assert_eq!(t.rev(&format!("{kept}^2")), t.third);

    // A merge that does not build moves nothing, and says how to go on.
    let (ok, text) = t.run(&["pull", &kept, "--build-cmd", "grep -q mended two.c"]);
    assert!(!ok);
    assert!(text.contains("--with mend-5.10.3"), "{text}");
    assert_eq!(t.rev("main"), t.work);
    let (ok, text) = t.run(&[&pick[..], &["--with", "main"]].concat());
    assert!(!ok && text.contains("does not hold 5.10.3"), "{text}");
    git(&t.repo, &["switch", "-q", "-c", "mend-5.10.3", &kept]);
    let mended = commit(&t.repo, &[("two.c", "mended\n")], "two: mend the build");
    git(&t.repo, &["switch", "-q", "main"]);
    let (ok, text) = t.run(&[&pick[..], &["--with", "mend-5.10.3"]].concat());
    assert!(ok, "{text}");
    let (ok, text) = t.run(&["pull", &kept, "--build-cmd", "grep -q mended two.c"]);
    assert!(ok, "{text}");
    assert_eq!(t.rev("main"), mended);

    // The next step starts from the release just taken.
    let all = release::list(&t.repo, "main", "upstream", Given::default()).unwrap();
    let left: Vec<&str> = all.list.iter().map(|r| &r.version[..]).collect();
    assert_eq!((&all.from_version[..], left), ("5.10.3", vec!["5.10.4"]));
}

#[test]
fn a_conflict_decided_once_is_not_asked_for_again() {
    let t = Tree::new();
    let all = release::list(&t.repo, "main", "upstream", Given::default()).unwrap();
    let fourth = all.find("5.10.4").unwrap();
    assert!(all.find("5.10.9").is_err());
    let tree = format!("{}^{{tree}}", all.work);
    let stand_in = git(
        &t.repo,
        &["commit-tree", &tree, "-p", &all.from, "-m", "stand-in"],
    );
    let s = resolve::start_merge(&t.repo, &fourth.sha, &stand_in).unwrap();
    assert_eq!(s.files, ["both.c"]);
    std::fs::write(s.path().join("both.c"), code("both", 13)).unwrap();
    resolve::finish(&s).unwrap();
    drop(s);

    let done = release::merge(&t.repo, &all, fourth, Given::default(), Wish::default()).unwrap();
    let kept = release::ref_name("5.10.4");
    assert_eq!(done, Merged::Kept(kept.clone()));
    let show = |f: &str| git(&t.repo, &["show", &format!("{kept}:{f}")]) + "\n";
    assert_eq!(show("both.c"), code("both", 13));
    assert_eq!(show("two.c"), code("two", 3));
    let message = git(&t.repo, &["log", "-1", "--format=%B", &kept]);
    assert!(
        message.contains("Conflicts decided in:\n  both.c"),
        "{message}"
    );
    // Nothing else changed hands, and a second call takes the merge as it is.
    assert_eq!(t.rev("main"), t.work);
    assert_eq!(git(&t.repo, &["status", "--porcelain"]), "");
    let before = t.rev(&kept);
    release::merge(&t.repo, &all, fourth, Given::default(), Wish::default()).unwrap();
    assert_eq!(t.rev(&kept), before);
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

fn browser(t: &Tree) -> App {
    let cat = Catalog::open(&t.repo, "main", "upstream", None).unwrap();
    let mut app = App::new(cat, "test".into()).unwrap();
    app.patch_dir = t.tmp.path().join("patches");
    app.exe = env!("CARGO_BIN_EXE_toboggan").into();
    app.build_cmd = Some("true".into());
    app
}

#[test]
fn the_overview_lists_the_releases_and_moves_onto_the_one_chosen() {
    let t = Tree::new();
    let mut app = browser(&t);
    press(&mut app, KeyCode::Char('V'));
    let mut text = screen(&mut app);
    for _ in 0..200 {
        if text.contains("next 5.10.3") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.pump();
        text = screen(&mut app);
    }
    assert!(
        text.contains("code at 5.10.2 · next 5.10.3: no conflicts"),
        "{text}"
    );
    // The row is the only one to stand on.
    press(&mut app, KeyCode::Enter);
    let text = screen(&mut app);
    assert!(text.contains("Point releases above 5.10.2"), "{text}");
    assert!(text.contains("5.10.4    1 file to decide"), "{text}");
    press(&mut app, KeyCode::Enter);
    let text = screen(&mut app);
    assert!(text.contains("Merge 5.10.3, build it"), "{text}");
    press(&mut app, KeyCode::Char('n'));
    assert!(app.take_release_request().is_none());
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('y'));
    // The event loop makes the merge, with the terminal released.
    let (all, one, afresh) = app.take_release_request().unwrap();
    let done = app.merge_release(&all, &one, afresh);
    app.release_merged(&one.version, done);
    finish_job(&mut app);
    let kept = t.rev(&release::ref_name("5.10.3"));
    assert_eq!(t.rev("main"), kept, "{:?}", app.job_output());
}

/// 5.10.4 merged and kept, with a pick by hand; no branch moved.
fn merged_by_hand(t: &Tree) {
    let all = release::list(&t.repo, "main", "upstream", Given::default()).unwrap();
    let fourth = all.find("5.10.4").unwrap();
    let tree = format!("{}^{{tree}}", all.work);
    let args = ["commit-tree", &tree, "-p", &all.from, "-m", "stand-in"];
    let s = resolve::start_merge(&t.repo, &fourth.sha, &git(&t.repo, &args)).unwrap();
    std::fs::write(s.path().join("both.c"), code("both", 13)).unwrap();
    resolve::finish(&s).unwrap();
    drop(s);
    release::merge(&t.repo, &all, fourth, Given::default(), Wish::default()).unwrap();
}

/// The list of releases, opened in `V`.
fn open_list(t: &Tree) -> App {
    let mut app = browser(t);
    press(&mut app, KeyCode::Char('V'));
    for _ in 0..200 {
        if screen(&mut app).contains("code at") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.pump();
    }
    press(&mut app, KeyCode::Enter);
    app
}

#[test]
fn a_release_merged_before_asks_whether_to_make_it_anew() {
    let t = Tree::new();
    merged_by_hand(&t);
    let mut app = open_list(&t);
    for (key, afresh) in [('k', false), ('y', true)] {
        // 5.10.4 is the second line; the list opens on the first.
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        let text = screen(&mut app);
        assert!(
            text.contains("5.10.4 was merged onto this commit before"),
            "{text}"
        );
        assert!(text.contains("use the earlier merge"), "{text}");
        press(&mut app, KeyCode::Char(key));
        assert_eq!(app.take_release_request().unwrap().2, afresh);
        app = open_list(&t);
    }
}

#[test]
fn the_list_offers_to_decide_the_last_release_again() {
    let t = Tree::new();
    merged_by_hand(&t);
    git(
        &t.repo,
        &["reset", "-q", "--hard", &release::ref_name("5.10.4")],
    );

    let mut app = open_list(&t);
    let text = screen(&mut app);
    assert!(
        text.contains("5.10.4    is in: decide again what was picked by hand in 1 file(s)"),
        "{text}"
    );
    press(&mut app, KeyCode::Enter);
    let text = screen(&mut app);
    assert!(text.contains("Check what was picked by hand"), "{text}");
    press(&mut app, KeyCode::Char('y'));
    assert!(app.take_release_request().is_none());
    assert_eq!(app.take_again_request().unwrap().files, ["both.c"]);
    assert!(app.take_again_request().is_none());
}
