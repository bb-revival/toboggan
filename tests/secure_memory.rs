// What the secure worker carries from one base to the next: the order of its queue, remembered
// breaks tried once more after everything else, and a break forgotten once the commit builds.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use toboggan::git::Direction;
use toboggan::memo;
use toboggan::secure::{self, Band, Batch, Item, Stage, Verdict, Way};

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

fn write_commit(dir: &Path, file: &str, body: &str, msg: &str) -> String {
    std::fs::write(dir.join(file), body).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn a_new_base_queues_what_built_then_the_untried_then_what_failed() {
    let order: Vec<String> = ["t2", "t1", "a3", "a2", "a1", "b3", "b2", "b1"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let items: Vec<Item> = order
        .iter()
        .map(|s| {
            let (way, band) = match &s[..1] {
                "t" => (Way::Revert, Band::Tree),
                "a" => (Way::Pick, Band::Above),
                _ => (Way::Pick, Band::Below),
            };
            Item {
                sha: s.clone(),
                subject: String::new(),
                way,
                band,
                cves: Vec::new(),
            }
        })
        .collect();
    let before: HashMap<String, Verdict> = [
        ("a1", Verdict::Secured),
        ("b2", Verdict::Secured),
        ("t1", Verdict::Secured),
        ("b1", Verdict::Breaks),
        ("a2", Verdict::Conflict),
    ]
    .into_iter()
    .map(|(s, v)| (s.to_string(), v))
    .collect();
    let got: Vec<(Stage, String)> = secure::queue(&items, &order, 2, &before)
        .iter()
        .map(|Batch { stage, items }| {
            let shas: Vec<&str> = items.iter().map(|i| i.sha.as_str()).collect();
            (*stage, shas.join(","))
        })
        .collect();
    let want = [
        (Stage::Built, "t1,b2"),
        (Stage::Built, "a1"),
        (Stage::Untried, "t2"),
        (Stage::Untried, "b3"),
        (Stage::Untried, "a3"),
        (Stage::Failed, "b1"),
        (Stage::Failed, "a2"),
    ];
    assert_eq!(got, want.map(|(s, v)| (s, v.to_string())));
}

#[test]
fn a_break_is_carried_to_the_next_base_and_ends_when_it_is_cured() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    write_commit(&repo, "foo.h", "int a;\n", "root");
    let intro_a = write_commit(&repo, "a.c", "hole a\n", "a: hole");
    let intro_b = write_commit(&repo, "b.c", "hole b\n", "b: hole");
    let intro_c = write_commit(&repo, "c.c", "hole c\n", "c: hole");
    git(&repo, &["checkout", "-q", "-b", "upstream"]);
    let fix_a = write_commit(&repo, "a.c", "uses bar\n", "a: fix that needs bar");
    let fix_b = write_commit(&repo, "b.c", "fixed b\n", "b: fix");
    let fix_c = write_commit(&repo, "c.c", "uses config\n", "c: fix that needs a tool");
    git(&repo, &["checkout", "-q", "-b", "tree", &intro_c]);
    let first = write_commit(&repo, "t.c", "1\n", "tree one");

    let vulns = tmp.path().join("vulns");
    let dir = vulns.join("cve/published/2025");
    std::fs::create_dir_all(&dir).unwrap();
    for (n, intro, fix) in [
        (1, &intro_a, &fix_a),
        (2, &intro_b, &fix_b),
        (3, &intro_c, &fix_c),
    ] {
        std::fs::write(
            dir.join(format!("CVE-2025-040{n}.dyad")),
            format!("5.10:{intro}:5.10.1:{fix}\n"),
        )
        .unwrap();
    }

    // a.c needs `bar` from foo.h; c.c needs a file outside the tree, which no memory can see.
    let tool = tmp.path().join("tool");
    let builds = tmp.path().join("builds");
    let script = tmp.path().join("build.sh");
    std::fs::write(
        &script,
        format!(
            "echo x >> {}\n\
             if grep -q uses a.c && ! grep -q bar foo.h; then\n\
             echo \"a.c:1:5: error: use of undeclared identifier 'bar'\"; exit 1; fi\n\
             if grep -q uses c.c && ! test -e {}; then\n\
             echo \"c.c:1:5: error: tool failed\"; exit 1; fi\n",
            builds.display(),
            tool.display()
        ),
    )
    .unwrap();
    let run = |base: &str| {
        let _ = std::fs::remove_file(&builds);
        secure::run(&secure::Config {
            repo: repo.clone(),
            base_rev: base.to_string(),
            upstream: "upstream".into(),
            vulns_dir: vulns.clone(),
            compiled_set: None,
            build_cmd: format!("sh {}", script.display()),
            build_dir: None,
            chunk: 25,
            cores: Some(1),
            timeout: Duration::from_secs(60),
            follow: None,
            once: true,
            first_scan: false,
            disk_min: None,
            vulns_pull: Duration::ZERO,
            upstream_fetch: Duration::ZERO,
        })
        .unwrap();
        let p = secure::load(&repo, base).unwrap();
        let count = std::fs::read_to_string(&builds).unwrap().lines().count();
        let got: Vec<(String, Verdict, bool)> = p
            .outcomes
            .iter()
            .map(|o| (o.item.sha.clone(), o.verdict, o.again))
            .collect();
        (got, p.fail_streak(), count)
    };
    let outcome = |sha: &str, v, again| (sha.to_string(), v, again);

    let (got, _, _) = run(&first);
    assert!(
        got.contains(&outcome(&fix_a, Verdict::Breaks, false)),
        "{got:?}"
    );
    assert!(
        got.contains(&outcome(&fix_b, Verdict::Secured, false)),
        "{got:?}"
    );
    assert!(
        got.contains(&outcome(&fix_c, Verdict::Breaks, false)),
        "{got:?}"
    );

    // An unrelated move: what built goes first, and each break is built once, alone, at the end.
    // Failing again does not count towards the streak that stops the builds.
    let second = write_commit(&repo, "t.c", "2\n", "tree two");
    let (got, streak, count) = run(&second);
    assert_eq!(
        got,
        [
            outcome(&fix_b, Verdict::Secured, false),
            outcome(&fix_a, Verdict::Breaks, true),
            outcome(&fix_c, Verdict::Breaks, true),
        ]
    );
    assert_eq!((streak, count), (0, 3));
    assert!(memo::recall(&repo, &fix_a, Direction::Pick, &second).is_some());

    // The header provides `bar`: the break is no longer known to hold. The other one still is, is
    // built last all the same, and passes, so it is forgotten.
    std::fs::write(&tool, "").unwrap();
    let third = write_commit(&repo, "foo.h", "int a;\nint bar;\n", "foo: add bar");
    assert!(memo::recall(&repo, &fix_a, Direction::Pick, &third).is_none());
    assert!(memo::recall(&repo, &fix_c, Direction::Pick, &third).is_some());
    let (got, _, count) = run(&third);
    assert_eq!(
        got,
        [
            outcome(&fix_b, Verdict::Secured, false),
            outcome(&fix_a, Verdict::Secured, true),
            outcome(&fix_c, Verdict::Secured, true),
        ]
    );
    assert_eq!(count, 3);
    assert!(memo::recall(&repo, &fix_c, Direction::Pick, &third).is_none());
}
