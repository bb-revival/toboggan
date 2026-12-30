// The SUSFS patch fitted to a tree (docs/verbs.md, SUSFS, U1 to U6).

use std::path::{Path, PathBuf};
use std::process::Command;

use toboggan::resolve::Finish;
use toboggan::susfs::{self, Fit};

fn git(dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    let out = c.arg("-C").arg(dir).args(args).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {err}");
    String::from_utf8_lossy(&out.stdout).to_string()
}

const FILE: &str = "fs/stat.c";

/// A function whose middle is `middle`, with enough around it to tell the place.
fn body(middle: &str) -> String {
    let mut o =
        String::from("#include <linux/fs.h>\n\nint look(struct path *path)\n{\n\tint error;\n\n");
    for l in ["first", "second", "third"] {
        o += &format!("\terror = {l}_step(path);\n");
    }
    o += middle;
    for l in ["fourth", "fifth", "sixth"] {
        o += &format!("\tthe_{l}_step(path);\n");
    }
    o + "\treturn 0;\n}\n"
}

const GUARD: &str = "#ifdef CONFIG_SUSFS\n\tif (path->hidden)\n\t\tgoto hide;\n#endif\n";

struct Tree {
    tmp: tempfile::TempDir,
    repo: PathBuf,
}

impl Tree {
    /// A repository with `made` as the file the patch was made for, `tree` as the tree's, and the
    /// patch, which makes `with` of it.
    fn new(made: &str, with: &str, tree: &str) -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(repo.join("fs")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        let t = Tree { tmp, repo };
        std::fs::create_dir_all(t.patches()).unwrap();
        let makefile = "VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = 1\n";
        std::fs::write(t.repo.join("Makefile"), makefile).unwrap();
        t.commit(made);
        std::fs::write(t.repo.join(FILE), with).unwrap();
        std::fs::write(t.patch(), git(&t.repo, &["diff", "--abbrev=9"])).unwrap();
        t.commit(tree);
        t
    }

    fn commit(&self, text: &str) {
        std::fs::write(self.repo.join(FILE), text).unwrap();
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "--allow-empty", "-m", "c"]);
    }

    fn patches(&self) -> PathBuf {
        self.tmp.path().join("susfs/kernel_patches")
    }

    fn patch(&self) -> PathBuf {
        self.patches().join("50_add_susfs_in_test.patch")
    }

    fn fit(&self) -> Fit {
        let patch = susfs::patch_in(&self.tmp.path().join("susfs")).unwrap();
        susfs::fit(&self.repo, "HEAD", &patch).unwrap()
    }

    /// The tree's file after the published patch and those of `fit`, as the build applies them.
    fn built(&self, fit: &Fit) -> String {
        let out = self.tmp.path().join("local");
        fit.write(&out).unwrap();
        let mut all = vec![self.patch()];
        all.extend(fit.patches.iter().map(|(name, _)| out.join(name)));
        for p in all {
            let mut c = Command::new("patch");
            c.args(["-p1", "--batch", "--forward", "--fuzz=0", "-d"]);
            c.arg(&self.repo).arg("-i").arg(p).output().unwrap();
        }
        std::fs::read_to_string(self.repo.join(FILE)).unwrap()
    }
}

#[test]
fn a_tree_the_patch_fits_needs_nothing_more() {
    let t = Tree::new(
        &body(""),
        &body(GUARD),
        &format!("/* moved */\n{}", body("")),
    );
    let fit = t.fit();
    assert!(fit.done() && fit.patches.is_empty() && fit.rejects.is_empty());
    assert!(
        fit.line().contains("fits 5.10.1 as published"),
        "{}",
        fit.line()
    );
    t.commit(&body(GUARD));
    assert!(t.fit().present);
}

#[test]
fn a_hunk_whose_neighbours_changed_is_put_where_it_belongs() {
    let changed = |s: String| s.replace("second_step(path)", "second_step(path, 0)");
    let t = Tree::new(&body(""), &body(GUARD), &changed(body("")));
    let head = git(&t.repo, &["rev-parse", "HEAD"]);
    let fit = t.fit();
    assert_eq!(fit.rejects, vec![(FILE.to_string(), 1)]);
    assert!(fit.done(), "{}", fit.text());
    assert_eq!(
        fit.changed,
        vec![(FILE.to_string(), vec!["look".to_string()])]
    );
    let text = &fit.patches[0].1;
    assert!(text.contains("Hunk 1 of 1") && text.contains("The lines it adds are the same"));
    let settings = fit.settings(Path::new("/x"));
    assert!(
        settings.contains("SUSFS_EXPECTED_REJECT=\"fs/stat.c.rej\""),
        "{settings}"
    );
    // Nothing of the repository changed.
    assert_eq!(git(&t.repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&t.repo, &["status", "--porcelain"]), "");
    assert_eq!(t.built(&fit), changed(body(GUARD)));
}

const CHECK: &str = "\tif (error)\n\t\tgoto out;\n";

#[test]
fn lines_go_after_a_check_the_tree_gained_there() {
    let t = Tree::new(&body(""), &body(GUARD), &body(CHECK));
    let fit = t.fit();
    assert!(fit.done(), "{}", fit.text());
    assert!(fit.patches[0].1.contains("come after the check"));
    assert_eq!(t.built(&fit), body(&format!("{CHECK}{GUARD}")));
}

#[test]
fn what_the_text_does_not_tell_is_left_to_a_person() {
    // The added lines look at the same variable: they may be there to handle the failure.
    let handles = "\tif (error == -2)\n\t\tpath->hidden = 1;\n";
    let t = Tree::new(&body(""), &body(handles), &body(CHECK));
    let fit = t.fit();
    assert_eq!(
        (fit.open.as_slice(), fit.done()),
        (&[FILE.to_string()][..], false)
    );
    assert!(fit.patches.is_empty() && fit.line().contains("1 place(s) to decide"));

    let before = body(&format!("{handles}{CHECK}"));
    let patch = susfs::patch_in(&t.patch()).unwrap();
    let decide = |s: &toboggan::resolve::Session| {
        std::fs::write(s.path().join(FILE), &before).unwrap();
        toboggan::resolve::finish(s)
    };
    let fit = susfs::fit_with(&t.repo, "HEAD", &patch, Some(&decide)).unwrap();
    assert!(fit.done(), "{}", fit.text());
    assert_eq!(t.built(&fit), before);
    git(&t.repo, &["checkout", "-q", "--", "."]);
    // Decided once, it is not asked for again; giving up leaves it open.
    let never = |_: &toboggan::resolve::Session| panic!("asked again");
    assert!(susfs::fit_with(&t.repo, "HEAD", &patch, Some(&never))
        .unwrap()
        .done());
    let t = Tree::new(&body(""), &body(handles), &body(CHECK));
    let leave = |_: &toboggan::resolve::Session| Ok(Finish::Abandoned);
    let fit = susfs::fit_with(&t.repo, "HEAD", &t.patch(), Some(&leave)).unwrap();
    assert!(!fit.done());
}

#[test]
fn a_copied_line_reads_as_the_trees_own() {
    let made = body("\tend = PAD_START(path);\n");
    let copy = |l: &str| format!("#ifdef CONFIG_SUSFS\n\tif (path->other) {{\n\t{l}\t}}\n#endif\n");
    let with = made.replace(
        "\treturn 0;\n",
        &(copy("\tend = PAD_START(path);\n") + "\treturn 0;\n"),
    );
    let own = body("\tend = path->end;\n");
    let t = Tree::new(&made, &with, &own);
    let fit = t.fit();
    assert!(fit.done() && fit.rejects.is_empty(), "{}", fit.text());
    assert!(fit.patches[0].1.contains("This tree has no PAD_START"));
    let want = own.replace(
        "\treturn 0;\n",
        &(copy("\tend = path->end;\n") + "\treturn 0;\n"),
    );
    assert_eq!(t.built(&fit), want);

    // Without a line of the tree to follow, the name is only told.
    let t = Tree::new(&body(""), &body("\tnew_helper(path);\n"), &body(""));
    let fit = t.fit();
    assert!(!fit.done() && fit.patches.is_empty());
    assert_eq!(fit.unknown[0].name, "new_helper");
    // One that comes with SUSFS is known.
    std::fs::create_dir_all(t.patches().join("include")).unwrap();
    std::fs::write(
        t.patches().join("include/s.h"),
        "void new_helper(void *);\n",
    )
    .unwrap();
    assert!(t.fit().done());
}

#[test]
fn a_version_that_is_not_there_and_a_patch_of_someone_else_are_told() {
    let t = Tree::new(&body(""), &body(GUARD), &body(CHECK));
    let text = std::fs::read_to_string(t.patch()).unwrap();
    let line = text.lines().find(|l| l.starts_with("index ")).unwrap();
    std::fs::write(
        t.patch(),
        text.replace(line, "index 123456789..987654321 100644"),
    )
    .unwrap();
    let fit = t.fit();
    assert!(
        !fit.done() && fit.text().contains("fetch the upstream"),
        "{}",
        fit.text()
    );

    let out = t.tmp.path().join("own");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("01-mine.patch"), "Mine\n").unwrap();
    let e = fit.write(&out).unwrap_err().to_string();
    assert!(e.contains("not one of toboggan's"), "{e}");
}
