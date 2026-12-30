// A revert that takes the fix of a CVE out of the tree is not stacked unless it was asked for.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use toboggan::annotate::CveIndex;
use toboggan::export::{self, Outcome};
use toboggan::git::Direction;
use toboggan::{leave_out, reopen};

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

fn commit(dir: &Path, file: &str, text: &str, msg: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A tree with the fix of a CVE and another commit, and a second fix of the CVE on `upstream`.
struct Tree {
    tmp: tempfile::TempDir,
    repo: PathBuf,
    fix: String,
    plain: String,
    better: String,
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
        commit(&repo, "a.c", "flaw\n", "root");
        git(&repo, &["checkout", "-q", "-b", "upstream"]);
        let better = commit(&repo, "c.c", "checked elsewhere\n", "c: better fix");
        git(&repo, &["checkout", "-q", "main"]);
        let fix = commit(&repo, "a.c", "checked\n", "a: fix the flaw");
        let plain = commit(&repo, "b.c", "b\n", "b: something else");
        let dir = tmp.path().join("vulns/cve/published/2025");
        std::fs::create_dir_all(&dir).unwrap();
        let dyad = format!("4.9:0:5.10.9:{fix}\n4.9:0:5.10.50:{better}\n");
        std::fs::write(dir.join("CVE-2025-0001.dyad"), dyad).unwrap();
        Tree {
            tmp,
            repo,
            fix,
            plain,
            better,
        }
    }

    fn index(&self) -> CveIndex {
        CveIndex::build(&self.tmp.path().join("vulns")).unwrap()
    }

    /// Export `items` as the batch `name`.
    fn export(
        &self,
        name: &str,
        items: &[(&str, Direction)],
        known: bool,
        ask: bool,
    ) -> Vec<Outcome> {
        let e = export::run(&export::Config {
            repo: self.repo.clone(),
            base: "HEAD".into(),
            items: items
                .iter()
                .map(|(sha, direction)| export::Item {
                    sha: sha.to_string(),
                    direction: *direction,
                    note: None,
                })
                .collect(),
            out_dir: self.tmp.path().join(name),
            independent: false,
            branch: Some(format!("toboggan/{name}")),
            cves: known.then(|| self.index()),
            may_reopen: if ask {
                HashSet::from([self.fix.clone()])
            } else {
                HashSet::new()
            },
        })
        .unwrap();
        let sha = |s: &str| e.steps.iter().find(|x| x.item.sha == s).unwrap();
        items.iter().map(|(s, _)| sha(s).outcome.clone()).collect()
    }
}

const REVERT: Direction = Direction::Revert;

#[test]
fn a_batch_is_made_without_the_revert_of_a_fix() {
    let t = Tree::new();
    let out = t.export(
        "20251201-000001",
        &[(&t.fix, REVERT), (&t.plain, REVERT)],
        true,
        false,
    );
    assert_eq!(out[0], Outcome::Reopens(vec!["CVE-2025-0001".into()]));
    assert!(matches!(out[1], Outcome::Written(_)), "{out:?}");
    // A pick that fixes the same CVE makes room for the revert.
    let out = t.export(
        "20251201-000002",
        &[(&t.fix, REVERT), (&t.better, Direction::Pick)],
        true,
        false,
    );
    assert!(matches!(out[0], Outcome::Written(_)), "{out:?}");
}

#[test]
fn a_revert_of_a_fix_that_was_asked_for_is_made_and_stays() {
    let t = Tree::new();
    let out = t.export("20251201-000001", &[(&t.fix, REVERT)], true, true);
    assert!(matches!(out[0], Outcome::Written(_)), "{out:?}");
    assert_eq!(
        reopen::guard(&t.repo, &t.index()).unwrap(),
        Default::default()
    );
    assert_eq!(leave_out::keys(&t.repo).unwrap(), HashSet::new());
}

#[test]
fn an_upstream_revert_of_a_fix_is_not_picked() {
    let t = Tree::new();
    git(&t.repo, &["checkout", "-q", "-b", "android", "main"]);
    let undo = |of: &str| {
        let msg = format!(
            "Revert \"a: fix\"\n\nThis reverts commit {of} which is\ncommit {} upstream.",
            "9".repeat(40)
        );
        commit(&t.repo, "a.c", "flaw\n", &msg)
    };
    let revert = undo(&t.fix);
    git(&t.repo, &["checkout", "-q", "main"]);
    let index = t.index();
    // It names the fix, and is none.
    assert_eq!(
        reopen::fixes(&t.repo, &revert, &index),
        Vec::<String>::new()
    );

    const PICK: Direction = Direction::Pick;
    let out = t.export("20251201-000001", &[(&revert, PICK)], true, false);
    assert_eq!(out[0], Outcome::Reopens(vec!["CVE-2025-0001".into()]));
    // Another fix makes room for it.
    let both = [(revert.as_str(), PICK), (t.better.as_str(), PICK)];
    let out = t.export("20251201-000002", &both, true, false);
    assert!(matches!(out[0], Outcome::Written(_)), "{out:?}");
    assert_eq!(reopen::guard(&t.repo, &index).unwrap(), Default::default());

    // A batch made before the rule, without the other fix.
    git(&t.repo, &["branch", "-D", "toboggan/20251201-000002"]);
    t.export("20251201-000003", &[(&revert, PICK)], false, false);
    let stopped = reopen::guard(&t.repo, &index).unwrap().stopped;
    assert_eq!(stopped.len(), 1);
    assert!(
        stopped[0].line().starts_with("pick "),
        "{}",
        stopped[0].line()
    );
    assert_eq!(
        leave_out::keys(&t.repo).unwrap(),
        HashSet::from([(revert.clone(), PICK)])
    );
    // Asking for it is not asking for the revert of the same commit.
    reopen::allow(&t.repo, &[(revert.clone(), PICK)]).unwrap();
    assert_eq!(
        reopen::allowed(&t.repo).unwrap(),
        HashSet::from([(revert, PICK)])
    );
}

#[test]
fn an_older_batch_loses_the_revert_until_it_is_put_back() {
    let t = Tree::new();
    let name = "20251201-000001";
    // Made without CVE records, as the batches before the rule were.
    let items = [(t.fix.as_str(), REVERT), (t.plain.as_str(), REVERT)];
    t.export(name, &items, false, false);
    let tip = git(&t.repo, &["rev-parse", &format!("toboggan/{name}")]);

    let squish = |into: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
            .env("BKT_CONFIG", "none")
            .args(["squish", "--no-build", "--into", into, "--repo"])
            .arg(&t.repo)
            .arg("--vulns-dir")
            .arg(t.tmp.path().join("vulns"))
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        let tree = git(&t.repo, &["show", &format!("{into}:a.c")]);
        (String::from_utf8_lossy(&out.stdout).into_owned(), tree)
    };
    let (text, tree) = squish("toboggan/squish-20251201-000002");
    assert!(text.contains("left out: revert"), "{text}");
    assert!(text.contains("the fix for CVE-2025-0001"), "{text}");
    assert_eq!(tree, "checked");
    // The other revert is in, and the batch is as it was.
    let files = git(
        &t.repo,
        &["ls-tree", "--name-only", "toboggan/squish-20251201-000002"],
    );
    assert_eq!(files, "a.c");
    assert_eq!(
        git(&t.repo, &["rev-parse", &format!("toboggan/{name}")]),
        tip
    );

    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .env("BKT_CONFIG", "none")
        .args(["put-back", "--repo"])
        .arg(&t.repo)
        .arg(&t.fix)
        .output()
        .unwrap();
    assert!(out.status.success());
    let (text, tree) = squish("toboggan/squish-20251201-000003");
    assert!(!text.contains("left out: revert"), "{text}");
    assert_eq!(tree, "flaw");
}

/// A 5.10 tree in which `a.c` brought a CVE in and a batch reverts that commit; `more` is the file
/// as the tree has it now. `record` gives the CVE's lines from the introducer and the fix.
fn introduced(more: &str, record: impl Fn(&str, &str) -> String) -> (Tree, String) {
    let t = Tree::new();
    let make = "VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = 60\n";
    commit(&t.repo, "Makefile", make, "Linux 5.10.60");
    let flaw = commit(&t.repo, "d.c", FLAW, "d: a feature with a flaw");
    git(&t.repo, &["checkout", "-q", "-b", "fixes"]);
    let fix = commit(&t.repo, "d.c", FIXED, "d: check the length");
    git(&t.repo, &["checkout", "-q", "main"]);
    let file = "vulns/cve/published/2025/CVE-2025-0002.dyad";
    std::fs::write(t.tmp.path().join(file), record(&flaw, &fix)).unwrap();
    t.export("20251201-000001", &[(&flaw, REVERT)], false, false);
    // The tree goes on after the batch was made.
    commit(&t.repo, "d.c", more, "d: later");
    (t, flaw)
}

const FLAW: &str = "int feature(int length)\n{\n\treturn copy_bytes(length);\n}\n";
const FIXED: &str =
    "int feature(int length)\n{\n\tif (length > LIMIT_OF_FEATURE)\n\t\treturn -EINVAL;\n\
                     \treturn copy_bytes(length);\n}\n";

#[test]
fn a_revert_for_a_cve_the_tree_has_fixed_is_left_out() {
    let record = |flaw: &str, fix: &str| format!("5.10.20:{flaw}:5.10.50:{fix}\n");
    // The commit that fixed it here is not the one of the record, and no message names that.
    let fixed = format!("{FIXED}\nint other_feature(void);\n");
    let (t, flaw) = introduced(&fixed, record);
    let found = reopen::guard(&t.repo, &t.index()).unwrap();
    assert_eq!(found.stopped.len(), 1, "{found:?}");
    assert_eq!(found.stopped[0].reason, reopen::Reason::Needless);
    let line = found.stopped[0].line();
    assert!(
        line.contains("the tree has the fix for CVE-2025-0002"),
        "{line}"
    );
    assert_eq!(
        leave_out::keys(&t.repo).unwrap(),
        HashSet::from([(flaw.clone(), REVERT)])
    );
    // A second CVE of the commit, that the record gives to newer series only: the fix is not known.
    leave_out::put_back(&t.repo, &[(flaw.clone(), REVERT)]).unwrap();
    let file = t
        .tmp
        .path()
        .join("vulns/cve/published/2025/CVE-2025-0003.dyad");
    std::fs::write(&file, format!("5.13:{flaw}:6.1.9:{}\n", "8".repeat(40))).unwrap();
    assert_eq!(
        reopen::guard(&t.repo, &t.index()).unwrap(),
        Default::default()
    );
    std::fs::remove_file(&file).unwrap();
    assert_eq!(reopen::guard(&t.repo, &t.index()).unwrap().stopped.len(), 1);
    // Put back, it stays.
    reopen::allow(&t.repo, &[(flaw.clone(), REVERT)]).unwrap();
    leave_out::put_back(&t.repo, &[(flaw, REVERT)]).unwrap();
    assert_eq!(
        reopen::guard(&t.repo, &t.index()).unwrap(),
        Default::default()
    );
}

#[test]
fn a_revert_with_a_published_fix_stays_and_names_it() {
    let newer = |flaw: &str, fix: &str| format!("5.10.20:{flaw}:6.1.7:{fix}\n");
    let later = format!("{FLAW}\nint other_feature(void);\n");
    let (t, _) = introduced(&later, newer);
    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .env("BKT_CONFIG", "none")
        .args(["squish", "--no-build", "--into"])
        .args(["toboggan/squish-20251201-000002", "--repo"])
        .arg(&t.repo)
        .arg("--vulns-dir")
        .arg(t.tmp.path().join("vulns"))
        .output()
        .unwrap();
    // The revert itself conflicts with what came later; the report is made all the same.
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("closes the CVE without the revert (1)"),
        "{text}"
    );
    assert!(text.contains("CVE-2025-0002: "), "{text}");
    assert!(text.contains("(6.1.7)"), "{text}");
    assert_eq!(leave_out::keys(&t.repo).unwrap(), HashSet::new());

    // Nothing published: the revert is the only way, and nothing is said of it.
    let none = |flaw: &str, _: &str| format!("5.10.20:{flaw}:0:0\n");
    let (t, _) = introduced(&later, none);
    assert_eq!(
        reopen::guard(&t.repo, &t.index()).unwrap(),
        Default::default()
    );
}
