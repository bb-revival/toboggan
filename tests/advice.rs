// What the list advises for a commit in the tree that introduces a CVE: a published fix before a
// revert, and no revert that is known to conflict or that takes out the fix of another CVE.

use std::path::{Path, PathBuf};
use std::process::Command;

use toboggan::annotate::CveIndex;
use toboggan::catalog::{Catalog, State};
use toboggan::export;
use toboggan::git::Direction;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Commit `text` as the whole of `file`.
fn commit(dir: &Path, file: &str, text: &str, msg: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

struct Tree {
    tmp: tempfile::TempDir,
    repo: PathBuf,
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
        let version = "VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = 100\n";
        commit(&repo, "Makefile", version, "root");
        Tree { tmp, repo }
    }

    fn cve(&self, cve: &str, dyad: &str) {
        let dir = self.tmp.path().join("vulns/cve/published/2025");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{cve}.dyad")), dyad).unwrap();
    }

    fn catalog(&self) -> Catalog {
        let mut cat = Catalog::open(&self.repo, "HEAD", "HEAD", None).unwrap();
        cat.load_history(100).unwrap();
        let index = CveIndex::build(&self.tmp.path().join("vulns")).unwrap();
        cat.set_cve_index(index).unwrap();
        cat
    }

    fn revert(&self, sha: &str) -> export::Outcome {
        let e = export::run(&export::Config {
            repo: self.repo.clone(),
            base: "HEAD".into(),
            items: vec![export::Item {
                sha: sha.into(),
                direction: Direction::Revert,
                note: None,
            }],
            out_dir: self.tmp.path().join("out"),
            independent: false,
            branch: None,
            cves: None,
            may_reopen: Default::default(),
        })
        .unwrap();
        e.steps[0].outcome.clone()
    }
}

fn at(cat: &Catalog, sha: &str) -> usize {
    cat.rows.iter().position(|r| r.sha == sha).unwrap()
}

fn advice(cat: &Catalog, sha: &str) -> (String, String) {
    let a = toboggan::advice::of(cat, at(cat, sha)).unwrap();
    (a.what, a.why)
}

#[test]
fn a_fix_published_elsewhere_comes_before_a_revert() {
    let t = Tree::new();
    let own = commit(&t.repo, "a.c", "a\n", "a: fixed in a later 5.10.y");
    let newer = commit(&t.repo, "b.c", "b\n", "b: fixed in newer series only");
    let none = commit(&t.repo, "c.c", "c\n", "c: fixed nowhere");
    let (f1, f2, f3) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
    t.cve(
        "CVE-2025-0001",
        &format!("5.10:{own}:5.10.200:{f1}\n5.10:{own}:6.1.9:{f2}\n"),
    );
    t.cve(
        "CVE-2025-0002",
        &format!("5.10:{newer}:6.12.4:{f3}\n5.10:{newer}:6.1.191:{f2}\n5.10:{newer}:0:0\n"),
    );
    t.cve("CVE-2025-0003", &format!("5.10:{none}:0:0\n"));
    let cat = t.catalog();

    assert_eq!(cat.state(at(&cat, &own)), State::CveBackport);
    assert_eq!(cat.state(at(&cat, &newer)), State::CveBackport);
    assert_eq!(cat.state(at(&cat, &none)), State::CveToRevert);
    assert_eq!(
        advice(&cat, &own).0,
        "keep it, and take 111111111111 from 5.10.200"
    );
    // The closest newer series, not the first one named.
    assert_eq!(
        advice(&cat, &newer).0,
        "keep it, and backport 222222222222 (6.1.191)"
    );
    assert_eq!(advice(&cat, &none).0, "revert it");
    // The secure worker reverts only what no fix is published for.
    let picked: Vec<String> = toboggan::secure::select(&cat)
        .into_iter()
        .map(|i| i.sha)
        .collect();
    assert_eq!(picked, [none]);
}

#[test]
fn a_revert_that_conflicted_is_remembered_while_its_files_stay_the_same() {
    let t = Tree::new();
    let intro = commit(&t.repo, "a.c", "one\n", "a: hole");
    commit(&t.repo, "a.c", "one, reworked\n", "a: later work on it");
    t.cve("CVE-2025-0001", &format!("5.10:{intro}:0:0\n"));
    let cat = t.catalog();
    assert_eq!(cat.state(at(&cat, &intro)), State::CveToRevert);

    assert!(matches!(t.revert(&intro), export::Outcome::Conflict(_)));
    let cat = t.catalog();
    assert_eq!(cat.state(at(&cat, &intro)), State::CveKeep);
    assert_eq!(
        cat.tree_cves_open(),
        [("CVE-2025-0001".to_string(), intro.clone(), State::CveKeep)]
    );
    assert_eq!(
        advice(&cat, &intro),
        (
            "leave it as it is".to_string(),
            "no fix is published for CVE-2025-0001, and reverting it conflicts in a.c".to_string()
        )
    );
    assert!(toboggan::secure::select(&cat).is_empty());

    // A commit elsewhere changes nothing about it; one that puts the file back ends it.
    commit(&t.repo, "z.c", "z\n", "z: unrelated");
    let cat = t.catalog();
    assert_eq!(cat.state(at(&cat, &intro)), State::CveKeep);
    commit(&t.repo, "a.c", "one\n", "a: back to what it was");
    let cat = t.catalog();
    assert_eq!(cat.state(at(&cat, &intro)), State::CveToRevert);
    assert!(matches!(t.revert(&intro), export::Outcome::Written(_)));
    let cat = t.catalog();
    assert_eq!(cat.state(at(&cat, &intro)), State::CveToRevert);
}

#[test]
fn a_revert_that_takes_out_the_fix_of_another_cve_is_not_advised() {
    let t = Tree::new();
    let hole = commit(&t.repo, "a.c", "hole\n", "a: first hole");
    let both = commit(&t.repo, "a.c", "fixed\n", "a: close it and open another");
    t.cve("CVE-2025-0001", &format!("5.10:{hole}:5.10.96:{both}\n"));
    t.cve("CVE-2025-0002", &format!("5.10.96:{both}:0:0\n"));
    let cat = t.catalog();
    let i = at(&cat, &both);
    assert_eq!(cat.reopened_by_revert(i), ["CVE-2025-0001"]);
    assert_eq!(cat.state(i), State::CveKeep);
    assert_eq!(
        advice(&cat, &both).1,
        "no fix is published for CVE-2025-0002, and reverting it reopens CVE-2025-0001"
    );
    assert!(toboggan::secure::select(&cat).is_empty());

    // With a fix published for the second one, the advice is to take that fix.
    let fix = "4".repeat(40);
    t.cve("CVE-2025-0002", &format!("5.10.96:{both}:6.1.191:{fix}\n"));
    let cat = t.catalog();
    assert_eq!(cat.state(at(&cat, &both)), State::CveBackport);
    assert_eq!(
        advice(&cat, &both),
        (
            "keep it, and backport 444444444444 (6.1.191)".to_string(),
            "reverting it reopens CVE-2025-0001".to_string()
        )
    );
}
