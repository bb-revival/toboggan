// `cves --code` over a tree that took upstream fixes in one bulk commit and says in its Makefile that
// it took them all.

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

fn code(name: &str, fixed: bool) -> String {
    let line = if fixed {
        "checked_copy"
    } else {
        "copy_blindly"
    };
    format!("int {name}_probe(void)\n{{\n\treturn {line}({name}_buffer);\n}}\n")
}

fn makefile(sub: u32) -> String {
    format!("VERSION = 5\nPATCHLEVEL = 10\nSUBLEVEL = {sub}\n")
}

#[test]
fn fixes_are_found_and_missed_by_the_code_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let names = ["taken", "lost", "unbuilt", "newer"];
    let mut start: Vec<(String, String)> = names
        .iter()
        .map(|n| (format!("drivers/{n}.c"), code(n, false)))
        .collect();
    start.push(("Makefile".into(), makefile(1)));
    let start: Vec<(&str, &str)> = start
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let root = commit(&repo, &start, "start");

    let fix = |n: &str| commit(&repo, &[(&format!("drivers/{n}.c"), &code(n, true))], n);
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let (taken, lost, unbuilt) = (fix("taken"), fix("lost"), fix("unbuilt"));
    commit(&repo, &[("Makefile", &makefile(9))], "5.10.9");
    git(&repo, &["checkout", "-q", "-b", "other-line", "main"]);
    let newer = fix("newer");

    // The bulk commit: one of the fixes, no names, and the version of all of them.
    git(&repo, &["checkout", "-q", "main"]);
    let bulk = [
        ("drivers/taken.c", code("taken", true)),
        ("Makefile", makefile(9)),
    ];
    let bulk: Vec<(&str, &str)> = bulk.iter().map(|(a, b)| (*a, b.as_str())).collect();
    commit(&repo, &bulk, "picking up to 5.10.9");

    let cves = tmp.path().join("vulns/cve/published/2025");
    std::fs::create_dir_all(&cves).unwrap();
    let record = |id: &str, text: String| {
        std::fs::write(cves.join(format!("CVE-2025-{id}.dyad")), text).unwrap();
    };
    record("0001", format!("4.9:{root}:5.10.4:{taken}\n"));
    record("0002", format!("4.9:{root}:5.10.5:{lost}\n"));
    record("0003", format!("4.9:{root}:5.10.6:{unbuilt}\n"));
    record("0004", format!("4.9:{root}:6.1.20:{newer}\n"));
    record("0005", format!("4.9:{root}:5.10.7:{}\n", "a".repeat(40)));
    record("0006", format!("4.9:{root}:0:0\n"));
    record("0007", format!("6.1:{root}:6.2:{lost}\n"));
    let compiled = tmp.path().join("compiled.txt");
    std::fs::write(
        &compiled,
        "drivers/taken.c\ndrivers/lost.c\ndrivers/newer.c\n",
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_toboggan"))
        .env("BKT_CONFIG", "none")
        .args(["cves", "--code", "--upstream", "upstream", "--repo"])
        .arg(&repo)
        .arg("--vulns-dir")
        .arg(tmp.path().join("vulns"))
        .arg("--compiled-set")
        .arg(&compiled)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    // The section a CVE is listed in.
    let under = |id: &str| {
        let mut section = None;
        for l in text.lines() {
            if let Some(name) = l.strip_prefix("== ").and_then(|l| l.strip_suffix(" ==")) {
                section = Some(name.to_string());
            } else if l.starts_with(&format!("CVE-2025-{id}")) {
                return section;
            }
        }
        None
    };
    assert_eq!(under("0002").as_deref(), Some("missing"), "{text}");
    assert_eq!(under("0004").as_deref(), Some("backport"), "{text}");
    assert_eq!(under("0005").as_deref(), Some("no commit"), "{text}");
    assert_eq!(under("0006").as_deref(), Some("no fix"), "{text}");
    for settled in ["0001", "0003", "0007"] {
        assert_eq!(under(settled), None, "{text}");
    }
    assert!(text.contains("     1  present"), "{text}");
    assert!(text.contains("     1  not built"), "{text}");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}
