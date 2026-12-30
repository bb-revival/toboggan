// `point-release` over a tree that took upstream releases in one bulk commit, from a release branch.

use std::path::Path;
use std::process::Command;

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
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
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

fn plan(repo: &Path, more: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .env("BKT_CONFIG", "none")
        .args(["point-release", "--upstream", "upstream", "--repo"])
        .arg(repo)
        .args(more)
        .output()
        .unwrap()
}

#[test]
fn the_move_starts_where_the_code_stands_and_names_what_is_lacking() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let mut start: Vec<(String, String)> = ["one", "two", "three", "lost", "undone", "both"]
        .iter()
        .map(|n| (format!("drivers/{n}.c"), code(n, 0)))
        .collect();
    start.push(("Makefile".into(), makefile(1)));
    let start: Vec<(&str, &str)> = start
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let joined = commit(&repo, &start, "start");

    // The upstream: release 2 with four changes, a release branch from it, then release 3, which
    // takes the release branch in.
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    commit(&repo, &[("drivers/one.c", &code("one", 2))], "one: step 2");
    let lost = commit(
        &repo,
        &[("drivers/lost.c", &code("lost", 2))],
        "lost: step 2",
    );
    let undone = commit(
        &repo,
        &[("drivers/undone.c", &code("undone", 2))],
        "undone: step 2",
    );
    commit(&repo, &[("Makefile", &makefile(2))], "Linux 5.10.2");
    git(&repo, &["checkout", "-q", "-b", "release"]);
    let more = [
        ("drivers/two.c", code("two", 2)),
        ("drivers/three.c", code("three", 2)),
    ];
    let more: Vec<(&str, &str)> = more.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let release = commit(&repo, &more, "two and three: step 2");
    git(&repo, &["checkout", "-q", "upstream"]);
    commit(
        &repo,
        &[("drivers/both.c", &code("both", 3))],
        "both: step 3",
    );
    commit(&repo, &[("Makefile", &makefile(3))], "Linux 5.10.3");
    git(&repo, &["merge", "-q", "-m", "take release", "release"]);
    // The branch goes on after the merge of the release, without a new version.
    let third = commit(&repo, &[("drivers/new.c", &code("new", 3))], "new");

    // The vendor tree: the release branch's files in one commit, without one of the changes and
    // with one of its own, and a revert of another.
    git(&repo, &["checkout", "-q", "main"]);
    let bulk = [
        ("drivers/one.c", code("one", 2)),
        ("drivers/two.c", code("two", 2)),
        ("drivers/three.c", code("three", 2)),
        ("drivers/undone.c", code("undone", 2)),
        ("drivers/both.c", code("both", 9)),
        ("Makefile", makefile(2)),
    ];
    let bulk: Vec<(&str, &str)> = bulk.iter().map(|(a, b)| (*a, b.as_str())).collect();
    commit(&repo, &bulk, "vendor drop");
    let by = commit(
        &repo,
        &[("drivers/undone.c", &code("undone", 0))],
        &format!("Revert \"undone\"\n\nThis reverts commit {undone}."),
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let refs = git(&repo, &["for-each-ref"]);

    let list = tmp.path().join("lacking");
    let out = plan(&repo, &["--lacking", list.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    let s = |sha: &str| sha[..12].to_string();
    let has = |want: &str| assert!(text.contains(want), "no '{want}' in\n{text}");
    has(&format!("history joins  {}", s(&joined)));
    has(&format!("code stands at 5.10.2 ({})", s(&release)));
    has("== lacking: 2 ==");
    has(&format!("{}  lost: step 2\n", s(&lost)));
    let undone_line = format!("{}  undone: step 2  (reverted by {})", s(&undone), s(&by));
    has(&undone_line);
    has("== conflicts: 1 ==\n   1 place  drivers/both.c\n");
    let list = std::fs::read_to_string(list).unwrap();
    let want = format!("pick {lost} # lost: step 2\npick {undone} # undone: step 2\n");
    assert_eq!(list, want);

    // A version names the last commit that has it.
    let out = plan(&repo, &["--to", "5.10.3"]);
    let text = String::from_utf8_lossy(&out.stdout);
    let want = format!("to 5.10.3 ({})", s(&third));
    assert!(text.contains(&want), "{text}");
    let out = plan(&repo, &["--to", "5.10.9"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("ends at 5.10.3, below 5.10.9"), "{err}");

    // Nothing moved.
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repo, &["for-each-ref"]), refs);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}
