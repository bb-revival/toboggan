// What a point release leaves to the rules (docs/verbs.md, Point release, T7 to T11): conflicts
// that follow from the history of the two sides, and errors of the build that follows.

use std::path::{Path, PathBuf};
use std::process::Command;

use toboggan::release::{self, Given, Merged, Wish};
use toboggan::resolve::Finish;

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

/// A repository whose branches `upstream` and `main` part at 5.10.1.
struct Tree {
    tmp: tempfile::TempDir,
    repo: PathBuf,
}

const DRIVER: &str = "drv/own.c";

impl Tree {
    fn new(files: &[(&str, &str)]) -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        let t = Tree { tmp, repo };
        t.commit(files, "start");
        t.release(1);
        git(&t.repo, &["branch", "upstream"]);
        t
    }

    fn on(&self, branch: &str) {
        git(&self.repo, &["checkout", "-q", branch]);
    }

    fn commit(&self, files: &[(&str, &str)], message: &str) -> String {
        for (f, text) in files {
            let at = self.repo.join(f);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", message]);
        git(&self.repo, &["rev-parse", "HEAD"])
    }

    fn release(&self, sub: u32) -> String {
        let text = format!("VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = {sub}\n");
        self.commit(&[("Makefile", &text)], &format!("Linux 5.10.{sub}"))
    }

    fn merge(&self, version: &str, take_in: bool) -> (release::Release, Merged) {
        self.on("main");
        let given = Given::default();
        let all = release::list(&self.repo, "main", "upstream", given).unwrap();
        let one = all.find(version).unwrap().clone();
        let done = release::merge(
            &self.repo,
            &all,
            &one,
            given,
            Wish {
                take_in,
                afresh: false,
            },
        )
        .unwrap();
        (one, done)
    }

    /// The file in the kept merge.
    fn kept(&self, version: &str, path: &str) -> String {
        let name = format!("{}:{path}", release::ref_name(version));
        git(&self.repo, &["show", &name])
    }

    fn report(&self, version: &str) -> String {
        std::fs::read_to_string(release::report_path(&self.repo, version).unwrap()).unwrap()
    }

    fn mend(&self, version: &str, log: &str) -> Vec<String> {
        let name = release::ref_name(version);
        let done = release::mend(&self.repo, &name, log).unwrap();
        done.map(|d| d.1).unwrap_or_default()
    }
}

/// Lines `a` to `h` with the third one replaced.
fn body(third: &str) -> String {
    let line = |c: &str| format!("\tset_register_{c}(dev);\n");
    let mut out = String::from("void f(void)\n{\n");
    for c in ["a", "b", "c", "d", "e"] {
        out += &if c == "c" { third.to_string() } else { line(c) };
    }
    out + "}\n"
}

#[test]
fn picks_the_release_holds_come_with_the_release() {
    let old = body("\tset_register_c(dev);\n");
    let t = Tree::new(&[("a.c", &old), ("b.c", &old)]);
    t.on("upstream");
    let fixed = body("\tif (dev)\n\t\tset_register_c(dev);\n");
    let fix = t.commit(&[("a.c", &fixed), ("b.c", &fixed)], "check dev");
    let more = body("\tif (dev && dev->ready)\n\t\tset_register_c(dev);\n");
    t.commit(&[("a.c", &more)], "check ready");
    t.release(2);
    t.on("main");
    // The pick was adapted, so git sees two different changes.
    let adapted = body("\tif (dev != NULL)\n\t\tset_register_c(dev);\n");
    let message = format!("check dev\n\n(cherry picked from commit {fix})");
    t.commit(&[("a.c", &adapted), ("b.c", &adapted)], &message);
    t.commit(&[("own.c", "int own;\n")], "own");

    let (one, done) = t.merge("5.10.2", false);
    assert_eq!((one.conflicts.len(), one.settled.files), (0, 2));
    assert!(matches!(done, Merged::Kept(_)));
    assert_eq!(t.kept("5.10.2", "a.c") + "\n", more);
    assert_eq!(t.kept("5.10.2", "b.c") + "\n", fixed);
    assert!(t.report("5.10.2").contains("are picks of commits"));

    // The next release starts at this one, whatever later commit is closer by content.
    git(
        &t.repo,
        &["reset", "-q", "--hard", &release::ref_name("5.10.2")],
    );
    t.on("upstream");
    t.commit(&[("c.c", "int c;\n")], "c");
    t.commit(&[("d.c", "int d;\n")], "d");
    t.release(3);
    t.on("main");
    t.commit(&[("d.c", "int d;\n")], "d, picked early");
    let all = release::list(&t.repo, "main", "upstream", Given::default()).unwrap();
    assert_eq!(all.from_version, "5.10.2");
    t.merge("5.10.3", false);
    assert_eq!(t.kept("5.10.3", "c.c"), "int c;");
}

#[test]
fn a_file_whose_changes_were_all_picked_stays() {
    let old = body("\tset_register_c(dev);\n");
    let t = Tree::new(&[("a.c", &old)]);
    t.on("upstream");
    let fix = t.commit(&[("a.c", &body("\tset_checked_c(dev);\n"))], "check c");
    t.release(2);
    t.on("main");
    let message = format!("check c\n\n(cherry picked from commit {fix})");
    t.commit(&[("a.c", &body("\tset_vendor_c(dev);\n"))], &message);
    // Changed since: the pick does not come out again.
    let now = body("\tset_vendor_c(dev, 1);\n");
    t.commit(&[("a.c", &now)], "vendor");
    let (one, _) = t.merge("5.10.2", false);
    assert!(one.conflicts.is_empty());
    assert_eq!(t.kept("5.10.2", "a.c") + "\n", now);
}

#[test]
fn a_revert_the_release_holds_too_is_the_upstreams_own() {
    let old = body("\tset_register_c(dev);\n");
    let t = Tree::new(&[("a.c", &old)]);
    let first = t.commit(&[("a.c", &body("\tset_checked_c(dev);\n"))], "check c");
    let message = format!("Revert \"check c\"\n\nThis reverts commit {first}.");
    t.commit(&[("a.c", &old)], &message);
    git(&t.repo, &["branch", "-f", "upstream"]);
    // The reverted change came back later.
    let theirs = body("\tset_ready(dev);\n\tset_checked_c(dev);\n");
    let own = body("\tprepare(dev);\n\tset_register_c(dev);\n\tfinish(dev);\n");
    t.on("upstream");
    t.commit(&[("a.c", &theirs)], "count");
    t.release(2);
    t.on("main");
    t.commit(&[("a.c", &own)], "vendor");
    let all = release::list(&t.repo, "main", "upstream", Given::default()).unwrap();
    let one = all.find("5.10.2").unwrap();
    assert_eq!((one.reverts.len(), one.conflicts.len()), (0, 1), "{one:?}");
}

#[test]
fn a_change_to_lines_the_tree_moved_is_made_where_they_are() {
    let rule = "as-option = $(call try-run, $(CC) $(CFLAGS) $(1))\n";
    let before = format!("# helpers\n\n{rule}\n# end of helpers\n");
    let t = Tree::new(&[("scripts/Kbuild.include", &before)]);
    t.on("upstream");
    let new = rule.replace("$(CC)", "$(CC) -Werror");
    let after = before.replace(rule, &new);
    t.commit(&[("scripts/Kbuild.include", &after)], "as-option: -Werror");
    t.release(2);
    t.on("main");
    let files = [
        (
            "scripts/Kbuild.include",
            "# helpers\n\n\n# end of helpers\n",
        ),
        ("scripts/Makefile.compiler", &format!("# moved\n{rule}")),
    ];
    t.commit(&files, "vendor drop");
    let (one, _) = t.merge("5.10.2", false);
    assert!(one.conflicts.is_empty(), "{one:?}");
    let moved = t.kept("5.10.2", "scripts/Makefile.compiler");
    assert_eq!(moved + "\n", format!("# moved\n{new}"));
    assert!(!t
        .kept("5.10.2", "scripts/Kbuild.include")
        .contains("as-option"));
}

#[test]
fn a_revert_in_the_way_is_named_and_undone_only_when_agreed_to() {
    let old = body("\tset_register_c(dev);\n");
    let t = Tree::new(&[("a.c", &old), ("a.h", "int plain;\n")]);
    let counted = body("\tget_counted_c(dev);\n");
    let files = [("a.c", &counted[..]), ("a.h", "int counted;\n")];
    t.commit(&files, "count the users of c");
    let fix = git(&t.repo, &["rev-parse", "HEAD"]);
    git(&t.repo, &["branch", "-f", "upstream"]);
    t.on("upstream");
    let more = body("\tif (dev)\n\t\tget_counted_c(dev);\n");
    t.commit(&[("a.c", &more)], "check dev");
    t.release(2);
    t.on("main");
    let message = format!("Revert \"count the users of c\"\n\nThis reverts commit {fix}.");
    let revert = t.commit(&[("a.c", &old), ("a.h", "int plain;\n")], &message);
    // Another revert in the file, not in the way.
    t.commit(&[("own.c", "int own;\n")], "own");

    let given = Given::default();
    let all = release::list(&t.repo, "main", "upstream", given).unwrap();
    let one = all.find("5.10.2").unwrap();
    assert_eq!((one.reverts.len(), one.conflicts.len()), (1, 0));
    assert_eq!(one.reverts[0].sha, revert);
    assert!(one.reverted().contains("count the users of c"));
    let toboggan = |more: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
            .current_dir(&t.repo)
            .env("BKT_CONFIG", "none")
            .args([
                "point-release",
                "--upstream",
                "upstream",
                "--to",
                "5.10.2",
                more,
            ])
            .args(if more == "--merge" {
                &[][..]
            } else {
                &["--merge"]
            })
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let text = toboggan("--merge");
    assert!(
        text.contains("--take-in") && text.contains("Nothing was merged"),
        "{text}"
    );
    let text = toboggan("--take-in");
    assert!(text.contains("is merged as"), "{text}");
    assert_eq!(t.kept("5.10.2", "a.c") + "\n", more);
    // The whole commit comes back, not only the file with the conflict.
    assert_eq!(t.kept("5.10.2", "a.h"), "int counted;");
    let name = release::ref_name("5.10.2");
    let subject = git(&t.repo, &["log", "-1", "--format=%s", &format!("{name}^1")]);
    assert_eq!(subject, "Revert \"Revert \"count the users of c\"\"");
}

#[test]
fn a_rule_is_not_recorded_as_a_decision() {
    let t = Tree::new(&[("a.h", "#include <a.h>\n\nint a_function(void);\n")]);
    t.on("upstream");
    let text = "#include <a.h>\n#include <up.h>\n\nint a_function(void);\n";
    t.commit(&[("a.h", text)], "up");
    t.release(2);
    t.on("main");
    t.commit(&[("a.h", &text.replace("up", "own"))], "own");
    let (_, done) = t.merge("5.10.2", false);
    assert!(matches!(done, Merged::Kept(_)) && !matches!(done, Merged::Open(Finish::Clean)));
    assert!(t
        .kept("5.10.2", "a.h")
        .contains("#include <own.h>\n#include <up.h>"));
    let cache = t.repo.join(".git/rr-cache");
    let recorded = std::fs::read_dir(cache).map_or(0, |d| {
        d.filter(|e| e.as_ref().unwrap().path().join("postimage").exists())
            .count()
    });
    assert_eq!(recorded, 0);
}

/// `path` as a compiler names it from a build somewhere else.
fn at(path: &str, line: usize, text: &str) -> String {
    format!("/build/tree/{path}:{line}:9: {text}\n")
}

#[test]
fn a_name_the_release_defines_as_well_is_mended_in_the_trees_file() {
    let own = "#include <linux/minmax.h>\n\n#define MIN(a, b) (((a) < (b)) ? (a) : (b))\n\n\
               #define array_size(x) (sizeof(x) / sizeof((x)[0]))\n\n\
               static bool in_range(int a, int b, int c, int d)\n{\n\treturn a < b && c < d;\n}\n\n\
               int run(void)\n{\n\treturn MIN(1, array_size(all)) + in_range(1, 2, 3, 4);\n}\n";
    let t = Tree::new(&[("include/linux/minmax.h", "#define min(a, b) x\n")]);
    t.on("upstream");
    let header = "#define min(a, b) x\n#define MIN(a, b) __cmp(min, a, b)\n\
                  #define array_size(a, b) size_mul(a, b)\n#define in_range(v, s, l) \\\n\tother(v)\n";
    t.commit(&[("include/linux/minmax.h", header)], "minmax: more");
    t.release(2);
    t.on("main");
    t.commit(&[(DRIVER, own)], "own driver");
    t.merge("5.10.2", false);
    let h = "include/linux/minmax.h";
    let macros = "error: 'MIN' macro redefined [-Werror,-Wmacro-redefined]";
    let log = [
        at(DRIVER, 3, macros),
        "#define MIN(a, b)\n        ^\n".to_string(),
        at(h, 2, "note: previous definition is here"),
        // The other way round, for a file that includes the header later.
        at(h, 3, "error: 'array_size' macro redefined [-Werror]"),
        at(DRIVER, 5, "note: previous definition is here"),
        at(
            DRIVER,
            7,
            "error: too many arguments provided to function-like macro invocation",
        ),
        at(h, 4, "note: macro 'in_range' defined here"),
        at(DRIVER, 3, macros),
        at(h, 2, "note: previous definition is here"),
    ]
    .concat();
    let done = t.mend("5.10.2", &log);
    assert_eq!(done.len(), 3, "{done:?}");
    let want = "#include <linux/minmax.h>\n\n\
                static bool local_in_range(int a, int b, int c, int d)\n{\n\treturn a < b && c < d;\n}\n\n\
                int run(void)\n{\n\treturn MIN(1, ARRAY_SIZE(all)) + local_in_range(1, 2, 3, 4);\n}\n";
    assert_eq!(t.kept("5.10.2", DRIVER) + "\n", want);
    // The release's side is left alone, and the lines are in the report.
    assert_eq!(t.kept("5.10.2", h) + "\n", header);
    assert!(t.report("5.10.2").contains("-#define MIN(a, b)"));
    // What is mended is not mended again.
    assert!(t.mend("5.10.2", &log).is_empty());
}

#[test]
fn a_copy_of_a_function_follows_the_one_it_was_copied_from() {
    let first = "static void set_weight(struct task *p, bool update)\n{\n\tint prio = p->prio;\n\n\
                 \tif (update)\n\t\treweight(p, prio);\n}\n";
    let t = Tree::new(&[("kernel/sched.c", first)]);
    t.on("upstream");
    // The parameter goes in one release, what it calls changes in the next.
    let second = first
        .replace("struct task *p, bool update", "struct task *p")
        .replace("{\n\tint", "{\n\tbool update = !p->is_new;\n\tint");
    t.commit(&[("kernel/sched.c", &second)], "sched: no parameter");
    t.release(2);
    let third = second.replace("reweight(p, prio)", "reweight(p, &lw)");
    let third = third.replace("p->prio;\n", "p->prio;\n\tstruct load lw = weight(prio);\n");
    t.commit(&[("kernel/sched.c", &third)], "sched: pass the weight");
    t.release(3);
    t.on("main");
    let own = format!("int own;\n\n{first}\nint other(void)\n{{\n\treturn 1;\n}}\n");
    t.commit(&[(DRIVER, &own)], "turbo: a copy of set_weight()");
    t.merge("5.10.3", false);
    let error =
        "error: incompatible integer to pointer conversion passing 'int' to parameter of type";
    let done = t.mend("5.10.3", &at(DRIVER, 8, error));
    assert_eq!(done.len(), 1, "{done:?}");
    let want = third
        .replace("\tbool update = !p->is_new;\n", "")
        .replace("struct task *p", "struct task *p, bool update");
    let want = format!("int own;\n\n{want}\nint other(void)\n{{\n\treturn 1;\n}}\n");
    assert_eq!(t.kept("5.10.3", DRIVER) + "\n", want);
    // One the tree changed is no copy any more.
    let t2 = t.mend("5.10.3", &at(DRIVER, 14, error));
    assert!(t2.is_empty(), "{t2:?}");
}

#[test]
fn a_pull_mends_a_release_until_it_builds() {
    let t = Tree::new(&[("include/m.h", "int m;\n")]);
    t.on("upstream");
    let header = "int m;\n#define MAX(a, b) __cmp(max, a, b)\n#define use_flow(f) ((f)->l3mdev)\n";
    t.commit(&[("include/m.h", header)], "m: MAX() and l3mdev");
    t.release(2);
    // The upstream broke its own build and says so only after the next release.
    t.release(3);
    let revert = header.replace("->l3mdev", "->oif");
    let later = t.commit(&[("include/m.h", &revert)], "Revert \"l3mdev\"");
    t.release(4);
    t.on("main");
    t.commit(
        &[(
            DRIVER,
            "#define MAX(x, y) ((x) < (y) ? (y) : (x))\nint own;\n",
        )],
        "own",
    );
    t.merge("5.10.2", false);
    let kept = release::ref_name("5.10.2");
    let script = t.tmp.path().join("build.sh");
    let text = format!(
        "if grep -q l3mdev include/m.h; then\n\
         echo \"$PWD/include/m.h:3:30: error: no member named 'l3mdev' in 'struct flow'\"; exit 1; fi\n\
         if grep -q MAX {DRIVER}; then\n\
         echo \"$PWD/{DRIVER}:1:9: error: 'MAX' macro redefined [-Werror]\"\n\
         echo \"$PWD/include/m.h:2:9: note: previous definition is here\"; exit 1; fi\n"
    );
    std::fs::write(&script, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .current_dir(&t.repo)
        .env("BKT_CONFIG", "none")
        .args([
            "pull",
            &kept,
            "--build-cmd",
            &format!("sh {}", script.display()),
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{text}{err}");
    assert!(text.contains("mended to make the release build"), "{text}");
    assert_eq!(
        git(&t.repo, &["show", &format!("main:{DRIVER}")]),
        "int own;"
    );
    let log = git(&t.repo, &["log", "--format=%b", "main"]);
    assert!(log.contains(&format!("(cherry picked from commit {later})")));
    assert_eq!(
        git(&t.repo, &["rev-parse", "main"]),
        git(&t.repo, &["rev-parse", &kept])
    );
}

/// A driver for the device `device`, whose name is `chip`.
fn driver(chip: &str, device: &str, middle: &str) -> String {
    format!(
        "static int {chip}_probe(struct platform_device *pdev)\n{{\n{middle}}}\n\
         static const struct of_device_id ids[] = {{\n\t{{ .compatible = \"{device}\", }},\n\t{{}}\n}};\n\
         MODULE_DEVICE_TABLE(of, ids);\n\
         static struct platform_driver drv = {{\n\t.driver = {{\n\t\t.name = \"{chip}\",\n\
         \t\t.of_match_table = ids,\n\t}},\n}};\nmodule_platform_driver(drv);\n"
    )
}

#[test]
fn a_driver_without_a_device_keeps_the_trees_lines_and_is_listed() {
    let both = |middle: &str| {
        let middle = format!("\tstart_the_chip(pdev);\n{middle}\tfinish_the_chip(pdev);\n");
        ["phone", "other"].map(|c| driver(c, &format!("v,{c}"), &middle))
    };
    let start = both("\tset_the_level(pdev, 1);\n");
    let t = Tree::new(&[
        ("drv/phone.c", &start[0]),
        ("drv/other.c", &start[1]),
        ("dts/phone.dts", "/ { x { compatible = \"v,phone\"; }; };\n"),
    ]);
    t.on("upstream");
    let theirs = both("\tif (!pdev->ready)\n\t\treturn check_the_level(pdev);\n");
    t.commit(
        &[("drv/phone.c", &theirs[0]), ("drv/other.c", &theirs[1])],
        "check",
    );
    t.release(2);
    t.on("main");
    let mine = both("\tread_the_level_from_board(pdev);\n");
    t.commit(
        &[("drv/phone.c", &mine[0]), ("drv/other.c", &mine[1])],
        "own",
    );

    let files = |dts: &str| ["drv/phone.c", "drv/other.c", dts].map(String::from).into();
    let left = |compiled: &std::collections::HashSet<String>| {
        let given = Given {
            cves: None,
            compiled: Some(compiled),
        };
        let all = release::list(&t.repo, "main", "upstream", given).unwrap();
        let one = all.find("5.10.2").unwrap().clone();
        let text = release::preview(&t.repo, &all, &one, given).unwrap();
        let open: Vec<String> = one.conflicts.iter().map(|c| c.path.clone()).collect();
        (open, text)
    };
    let (open, text) = left(&files("dts/phone.dts"));
    assert_eq!(open, ["drv/phone.c"]);
    assert!(
        text.contains("drv/other.c:4: no device tree of the last build has"),
        "{text}"
    );
    assert!(
        text.contains("-\t\treturn check_the_level(pdev);"),
        "{text}"
    );
    // Without a device tree nothing says so.
    assert_eq!(left(&files("drv/none.c")).0.len(), 2);

    // Another file of the build that makes the device puts it in use.
    let board = "void add(void)\n{\n\tregister_the_device(\"other\");\n}\n";
    t.commit(&[("drv/board.c", board)], "board");
    let mut with: std::collections::HashSet<String> = files("dts/phone.dts");
    with.insert("drv/board.c".to_string());
    assert_eq!(left(&with).0.len(), 2);
}

#[test]
fn a_release_that_builds_says_how_susfs_fits_it() {
    let old = body("\tset_register_c(dev);\n");
    let t = Tree::new(&[("a.c", &old)]);
    let guard = "\tif (dev->hidden)\n\t\treturn;\n\tset_register_c(dev);\n";
    std::fs::write(t.repo.join("a.c"), body(guard)).unwrap();
    let patches = t.tmp.path().join("susfs/kernel_patches");
    std::fs::create_dir_all(&patches).unwrap();
    let text = git(&t.repo, &["diff"]) + "\n";
    std::fs::write(patches.join("50_add_susfs_in_test.patch"), text).unwrap();
    git(&t.repo, &["checkout", "-q", "--", "a.c"]);
    t.on("upstream");
    let changed = |s: String| s.replace("register_a(dev)", "register_a(dev, 1)");
    t.commit(&[("a.c", &changed(old))], "a takes a value");
    t.release(2);
    t.on("main");
    t.commit(&[("own.c", "int own;\n")], "own");
    t.merge("5.10.2", false);
    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .current_dir(&t.repo)
        .env("BKT_CONFIG", "none")
        .env("BKT_SUSFS_DIR", t.tmp.path().join("susfs"))
        .args(["pull", &release::ref_name("5.10.2"), "--build-cmd", "true"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{text}{err}");
    let fits = "SUSFS fits 5.10.2 with 1 small patch(es)";
    assert!(text.contains(fits), "{text}");
    assert!(text.contains("SUSFS_EXPECTED_REJECT=\"a.c.rej\""), "{text}");
    let at = toboggan::susfs::out_dir(&t.repo, "5.10.2").unwrap();
    assert!(at.join("01-a.patch").exists() && at.join("README.txt").exists());
}
