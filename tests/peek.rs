// What reference trees have where a release conflicts (docs/verbs.md, Point release, T14).

use std::path::Path;
use std::process::Command;

use toboggan::config::parse_references;
use toboggan::peek::{look_in, Has};
use toboggan::reference;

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

fn commit(dir: &Path, files: &[(&str, &str)], message: &str) -> String {
    for (f, text) in files {
        let at = dir.join(f);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

fn makefile(sub: u32) -> String {
    format!("VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = {sub}\n")
}

fn driver(line: &str) -> String {
    format!("int probe_first(void);\n\t{line}\nint remove_last(void);\n")
}

#[test]
fn trees_are_read_at_their_folder_and_told_from_the_release() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    git(d, &["config", "user.email", "t@example.com"]);
    git(d, &["config", "user.name", "test"]);
    let old = driver("old(dev);");
    commit(d, &[("Makefile", &makefile(1)), ("drv/a.c", &old)], "start");
    let fix = commit(d, &[("drv/a.c", &driver("fixed(dev);"))], "a: fix it");
    git(d, &["branch", "up"]);
    git(d, &["reset", "-q", "--hard", "HEAD^"]);
    // One tree keeps the kernel in a folder, one has not taken the release yet.
    git(d, &["checkout", "-q", "--orphan", "folder"]);
    git(d, &["rm", "-rqf", "."]);
    let files = [
        ("kernel-5.10/Makefile", &makefile(2)[..]),
        ("kernel-5.10/drv/a.c", &old),
        ("README", "x\n"),
    ];
    commit(d, &files, "import");
    let copy = commit(
        d,
        &[("kernel-5.10/drv/a.c", &driver("fixed(dev);"))],
        "a: fix it",
    );
    git(d, &["checkout", "-q", "main"]);
    git(d, &["checkout", "-q", "-b", "behind"]);
    commit(d, &[("drv/a.c", &driver("own(dev);"))], "own");
    git(d, &["checkout", "-q", "main"]);
    commit(d, &[("drv/a.c", &driver("vendor(dev);"))], "vendor");

    let refs = parse_references("s=folder:kernel-5.10 b=behind gone=folder:no-such lost=nowhere");
    let block =
        "<<<<<<< a\n\tvendor(dev);\n||||||| b\n\told(dev);\n=======\n\tfixed(dev);\n>>>>>>> c";
    let content = driver("@").replace("\t@", block).into_bytes();
    let files = [("drv/a.c".to_string(), content)];
    let found = look_in(d, &files, Some("5.10.2"), &refs);
    let place = &found["drv/a.c"][0];
    assert_eq!(place.len(), 2, "{place:?}");
    assert_eq!((place[0].before, &place[0].has), (false, &Has::B));
    let own = Has::Own(vec!["\town(dev);".to_string()]);
    assert_eq!((place[1].before, &place[1].has), (true, &own));
    assert_eq!(place[0].text(), ["s (5.10.2) has B, the new lines"]);
    // A folder that is not there is said, not passed over.
    let tips = reference::tips(d, &refs);
    assert!(tips[2].1.as_ref().unwrap_err().contains("no folder"));

    // A commit is found in the folder too, and its diff fits this tree.
    let hits = reference::lookup_in(d, &fix, &refs).unwrap();
    assert_eq!((hits.len(), hits[0].sha.as_str()), (1, copy.as_str()));
    assert_eq!(hits[0].found, reference::Found::Verbatim);
    let diff = String::from_utf8(reference::patch(d, &hits[0]).unwrap()).unwrap();
    assert!(diff.contains("diff --git a/drv/a.c b/drv/a.c"), "{diff}");
}
