// What a person decided in a release merge: checked, flipped when it does not build, and decided
// again (docs/verbs.md, Point release, T16 to T19).

use std::path::{Path, PathBuf};
use std::process::Command;

use toboggan::peek::Has;
use toboggan::picks::{self, Judge, Pick};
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

const DRV: &str = "drv/pin.c";
const HEAD: &str = "int pin_get(struct pin *p)\n{\n\tint err;\n\n\tprepare_the_pin(p);\n";
const TAIL: &str = "\tfinish_the_pin(p);\n\treturn err;\n}\n";
const BASE: &str = "\tif (p->drive_get)\n\t\terr = p->drive_get(p);\n";
const TREE: &str = "\tif (p->flags & FLAG_RAW_DRIVE)\n\t\terr = read_raw(p, REG_DRIVE);\n\
                    \telse if (p->drive_get)\n\t\terr = p->drive_get(p);\n";
const RELEASE: &str = "\tif (!p->drive_get)\n\t\tbreak;\n\terr = p->drive_get(p);\n";

fn file(middle: &str) -> String {
    format!("{HEAD}{middle}{TAIL}")
}

fn marked(ours: &str, base: &str, theirs: &str) -> String {
    file(&format!(
        "<<<<<<< a\n{ours}||||||| b\n{base}=======\n{theirs}>>>>>>> c\n"
    ))
}

/// `main`, the tree, and `upstream` at 5.10.2 part at 5.10.1 with a conflict in the driver.
struct Tree {
    tmp: tempfile::TempDir,
    repo: PathBuf,
}

impl Tree {
    fn new(base: &str, ours: &str, theirs: &str) -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        let t = Tree { tmp, repo };
        t.commit(&[(DRV, &file(base)), ("Makefile", &makefile(1))], "start");
        git(&t.repo, &["checkout", "-q", "-b", "upstream"]);
        t.commit(&[(DRV, &file(theirs))], "pin: rework the drive");
        t.commit(&[("Makefile", &makefile(2))], "Linux 5.10.2");
        git(&t.repo, &["checkout", "-q", "main"]);
        let board = "int flags = FLAG_RAW_DRIVE;\n";
        t.commit(&[(DRV, &file(ours)), ("drv/board.c", board)], "own");
        t
    }

    fn commit(&self, files: &[(&str, &str)], message: &str) {
        for (f, text) in files {
            let at = self.repo.join(f);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", message]);
    }

    /// The pick `middle` recorded as a person makes it on the resolve screen, and the merge with it.
    fn decide(&self, middle: &str) -> String {
        let given = Given::default();
        let all = release::list(&self.repo, "main", "upstream", given).unwrap();
        let one = all.find("5.10.2").unwrap();
        assert_eq!(one.conflicts.len(), 1, "{one:?}");
        let done = self.merge(Wish::default(), middle).unwrap();
        let kept = release::ref_name("5.10.2");
        assert_eq!(done, Merged::Kept(kept.clone()));
        kept
    }

    /// Merge the release, with `middle` picked where the resolve screen would open.
    fn merge(&self, wish: Wish, middle: &str) -> anyhow::Result<Merged> {
        let given = Given::default();
        let all = release::list(&self.repo, "main", "upstream", given)?;
        let one = all.find("5.10.2")?;
        release::merge_with(&self.repo, &all, one, given, wish, |s, _| {
            assert_eq!(s.files, [DRV]);
            std::fs::write(s.path().join(DRV), file(middle)).unwrap();
            resolve::finish(s)
        })
    }

    fn picks(&self, rev: &str) -> Vec<Pick> {
        let past = release::past(&self.repo, rev).unwrap().unwrap();
        assert_eq!((past.version.as_str(), past.files.len()), ("5.10.2", 1));
        past.picks(&self.repo, rev, None).unwrap()
    }

    fn judged(&self, ours: &str, base: &str, theirs: &str, result: &str) -> Pick {
        let judge = Judge {
            repo: &self.repo,
            work: "main",
            from: "main",
            release: "upstream",
            cves: None,
        };
        let content = marked(ours, base, theirs);
        let mut all = judge.picks(DRV, content.as_bytes(), file(result).as_bytes());
        assert_eq!(all.len(), 1);
        all.remove(0)
    }
}

fn makefile(sub: u32) -> String {
    format!("VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = {sub}\n")
}

#[test]
fn a_pick_that_loses_the_trees_own_code_is_doubted_and_the_other_is_not() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let kept = t.decide(RELEASE);
    let picks = t.picks(&kept);
    assert_eq!(picks[0].has, Has::B);
    assert!(picks[0].doubtful());
    assert_eq!(picks[0].place.better(), Some(Has::A));
    let text = picks::report(&picks).join("\n");
    assert!(text.starts_with("LOOK AGAIN  drv/pin.c:6: B"), "{text}");
    for part in [
        "loses lines the tree has of its own",
        "FLAG_RAW_DRIVE is used in board.c as well",
        "A, the tree's lines, is the better pick",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }

    // The release only words it differently, which is said and not held against the pick.
    let fine = t.judged(TREE, BASE, RELEASE, TREE);
    assert_eq!(fine.has, Has::A);
    assert!(!fine.doubtful(), "{fine:?}");
    let text = fine.report().join("\n");
    assert!(text.starts_with("ok"), "{text}");
    assert!(text.contains("pin: rework the drive"), "{text}");
}

#[test]
fn a_line_the_tree_moved_away_must_not_come_back() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let (base, theirs) = ("\tpower_put(p->ctx->dev);\n", "\tpower_put(p->dev);\n");
    let back = t.judged("", base, theirs, theirs);
    assert!(back.doubtful());
    assert_eq!(back.place.better(), Some(Has::A));
    assert!(back.against[0].text[0].contains("had taken out"));
    // The release only changed the line that is gone, so nothing of it is missing.
    let gone = t.judged("", base, theirs, "");
    assert_eq!((gone.has.clone(), gone.against.len()), (Has::A, 0));
}

#[test]
fn a_pick_without_what_the_release_adds_is_doubted_whichever_side_it_is() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let (base, ours) = ("\tread_type(p, 2);\n", "\tread_all_types(p);\n");
    let theirs = "\tread_type(p, 2);\n\tnode_put(p);\n";
    let a = t.judged(ours, base, theirs, ours);
    assert!(a.doubtful());
    assert_eq!(a.place.better(), None);
    assert!(a.report().join("\n").contains("neither side is enough"));
    // Both changes, put together by hand.
    let both = format!("{ours}\tnode_put(p);\n");
    let own = t.judged(ours, base, theirs, &both);
    assert!(matches!(own.has, Has::Own(_)), "{own:?}");
    assert!(!own.doubtful(), "{own:?}");
}

#[test]
fn a_pick_that_does_not_build_is_flipped_and_the_report_has_every_pick() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let kept = t.decide(RELEASE);
    let script = t.tmp.path().join("build.sh");
    let text = format!(
        "if grep -q break {DRV}; then\n\
         echo \"$PWD/{DRV}:7:3: error: 'break' statement not in loop or switch\"; exit 1; fi\n"
    );
    std::fs::write(&script, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .current_dir(&t.repo)
        .env("BKT_CONFIG", "none")
        .args(["pull", &kept, "--build-cmd"])
        .arg(format!("sh {}", script.display()))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{text}{err}");
    let shown = |rev: &str| git(&t.repo, &["show", &format!("{rev}:{DRV}")]) + "\n";
    assert_eq!(shown("main"), file(TREE), "{text}");
    for part in [
        "a pick is the cause and was flipped",
        "drv/pin.c:6: what was picked here does not build; the tree's lines are there now",
        "ok  drv/pin.c:6: A, the tree's lines",
        "to decide again",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn a_recorded_pick_is_dropped_when_the_merge_is_decided_again() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let kept = t.decide(RELEASE);
    let from = git(&t.repo, &["merge-base", "main", "upstream"]);
    let args = ["commit-tree", "main^{tree}", "-p", &from, "-m", "stand-in"];
    let onto = git(&t.repo, &args);
    let release = git(&t.repo, &["rev-parse", "upstream"]);
    let files = [DRV.to_string()];
    let s = resolve::reopen_merge(&t.repo, &release, &onto, &files).unwrap();
    std::fs::write(s.path().join(DRV), file(TREE)).unwrap();
    resolve::finish(&s).unwrap();
    drop(s);
    // The same merge made anew has the new pick.
    git(&t.repo, &["update-ref", "-d", &kept]);
    let all = release::list(&t.repo, "main", "upstream", Given::default()).unwrap();
    let one = all.find("5.10.2").unwrap();
    release::merge(&t.repo, &all, one, Given::default(), Wish::default()).unwrap();
    assert_eq!(t.picks(&kept)[0].has, Has::A);
}

#[test]
fn deciding_again_puts_a_commit_on_the_branch_and_keeps_what_came_after() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let kept = t.decide(RELEASE);
    git(&t.repo, &["reset", "-q", "--hard", &kept]);
    // The driver was changed after the merge, in another place.
    let later = |middle: &str| format!("{}int later;\n", file(middle));
    t.commit(&[(DRV, &later(RELEASE))], "later");
    let head = git(&t.repo, &["rev-parse", "main"]);
    let past = release::past(&t.repo, &head).unwrap().unwrap();
    let again = |middle: &str| {
        release::again_with(&t.repo, &past, &head, None, |s, merging| {
            assert!(merging.before[0].doubtful());
            assert_eq!(s.files, [DRV]);
            std::fs::write(s.path().join(DRV), file(middle)).unwrap();
            resolve::finish(s)
        })
    };
    let same = again(RELEASE).unwrap_err().to_string();
    assert!(same.contains("the same as before"), "{same}");
    assert_eq!(again(TREE).unwrap(), Merged::Kept(kept.clone()));
    let shown = git(&t.repo, &["show", &format!("{kept}:{DRV}")]) + "\n";
    assert_eq!(shown, later(TREE));
    let of = |f: &str| git(&t.repo, &["log", "-1", &format!("--format={f}"), &kept]);
    assert_eq!(of("%P"), head);
    assert!(of("%b").contains(DRV), "{}", of("%b"));
    // No branch moved.
    assert_eq!(git(&t.repo, &["rev-parse", "main"]), head);
}

#[test]
fn a_release_merged_before_is_used_or_made_anew_with_every_question() {
    let t = Tree::new(BASE, TREE, RELEASE);
    let kept = t.decide(TREE);
    let first = git(&t.repo, &["rev-parse", &kept]);
    let shown = || git(&t.repo, &["show", &format!("{kept}:{DRV}")]) + "\n";
    // As it is: nothing is asked.
    t.merge(Wish::default(), RELEASE).unwrap();
    assert_eq!(git(&t.repo, &["rev-parse", &kept]), first);
    // Without the kept merge a good pick is still remembered.
    git(&t.repo, &["update-ref", "-d", &kept]);
    t.merge(Wish::default(), RELEASE).unwrap();
    assert_eq!(shown(), file(TREE));
    // Anew: asked again, and the new pick is the one that is remembered.
    let afresh = Wish {
        afresh: true,
        ..Wish::default()
    };
    t.merge(afresh, RELEASE).unwrap();
    assert_eq!(shown(), file(RELEASE));
    // A remembered pick the check finds the worse one is asked for again by itself.
    git(&t.repo, &["update-ref", "-d", &kept]);
    t.merge(Wish::default(), TREE).unwrap();
    assert_eq!(shown(), file(TREE));
}
