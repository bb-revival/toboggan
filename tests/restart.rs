// `toboggan restart`: processes started from a binary that was replaced since restart themselves on
// the new one, keeping their pid, and go on where they were.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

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

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(40), "no {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Kills the child when a test ends early.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    tmp: tempfile::TempDir,
    repo: PathBuf,
    /// The binary under test, copied to a path of its own so that it can be replaced.
    exe: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        let exe = tmp.path().canonicalize().unwrap().join("toboggan");
        let fx = Fixture { tmp, repo, exe };
        fx.install();
        fx
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// Put a new file in the binary's place, as a build does.
    fn install(&self) {
        let new = self.path("new");
        std::fs::copy(env!("CARGO_BIN_EXE_toboggan"), &new).unwrap();
        std::fs::rename(&new, &self.exe).unwrap();
    }

    fn start(&self, args: &[&str]) -> Reaped {
        let log = std::fs::File::create(self.path("log")).unwrap();
        Reaped(
            Command::new(&self.exe)
                .args(args)
                .env("BKT_EVENTS", self.path("events"))
                .stdin(Stdio::null())
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        )
    }

    fn restart(&self) -> String {
        let out = Command::new(&self.exe).arg("restart").output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Whether `pid` runs the file now at the binary's path.
    fn current(&self, pid: u32) -> bool {
        let ino = |p: &Path| std::fs::metadata(p).map(|m| m.ino()).ok();
        ino(Path::new(&format!("/proc/{pid}/exe"))) == ino(&self.exe)
    }

    fn lines(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.path(name)).unwrap_or_default();
        text.lines().map(String::from).collect()
    }
}

#[test]
fn a_paused_worker_restarts_paused_and_finishes_once_resumed() {
    let fx = Fixture::new();
    let repo = &fx.repo;
    write_commit(repo, "r.c", "root\n", "root");
    let intro = write_commit(repo, "a.c", "hole\n", "a: hole");
    git(repo, &["checkout", "-q", "-b", "upstream"]);
    let fix = write_commit(repo, "a.c", "fixed\n", "a: fix");
    git(repo, &["checkout", "-q", "-b", "tree", &intro]);
    let base = write_commit(repo, "t.c", "1\n", "tree one");
    let vulns = fx.path("vulns/cve/published/2025");
    std::fs::create_dir_all(&vulns).unwrap();
    std::fs::write(
        vulns.join("CVE-2025-0300.dyad"),
        format!("5.10:{intro}:5.10.1:{fix}\n"),
    )
    .unwrap();

    // A build lasts until `go` exists.
    let (go, builds) = (fx.path("go"), fx.path("builds"));
    let cmd = format!(
        "echo x >> {}; while ! test -e {}; do sleep 0.1; done",
        builds.display(),
        go.display()
    );
    let dir = fx.path("vulns");
    let worker = fx.start(&[
        "secure",
        "--repo",
        repo.to_str().unwrap(),
        "--base",
        &base,
        "--upstream",
        "upstream",
        "--vulns-dir",
        dir.to_str().unwrap(),
        "--build-cmd",
        &cmd,
        "--follow",
        "tree",
        "--no-first-scan",
        "--vulns-pull",
        "0",
    ]);
    let pid = worker.0.id();
    wait_for("build", || !fx.lines("builds").is_empty());
    assert!(fx.restart().contains("nothing to restart"));

    toboggan::control::send(repo, "pause").unwrap();
    fx.install();
    let said = fx.restart();
    assert!(
        said.contains(&format!("secure worker (pid {pid}): restarted")),
        "{said}"
    );
    assert!(fx.current(pid));
    let mut paused = false;
    wait_for("answer", || {
        toboggan::control::status(repo).is_some_and(|s| {
            paused = s.paused;
            s.pid == pid
        })
    });
    assert!(paused);

    std::fs::write(&go, "").unwrap();
    toboggan::control::send(repo, "resume").unwrap();
    wait_for("outcome", || {
        toboggan::secure::load(repo, &base).is_some_and(|p| p.secured().any(|i| i.sha == fix))
    });
    // A stop is not a restart.
    toboggan::control::send(repo, "stop").unwrap();
    let mut worker = worker;
    wait_for("end", || worker.0.try_wait().unwrap().is_some());
}

#[test]
fn a_redo_sweep_restarts_at_the_commit_it_was_on() {
    let fx = Fixture::new();
    let repo = &fx.repo;
    write_commit(repo, "r.c", "root\n", "root");
    git(repo, &["checkout", "-q", "-b", "upstream"]);
    let shas: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|n| write_commit(repo, &format!("{n}.c"), "x\n", n))
        .collect();
    git(repo, &["checkout", "-q", "main"]);
    std::fs::write(fx.path("list"), shas.join("\n") + "\n").unwrap();

    // The build of the second commit waits for `go`.
    let cmd = format!(
        "echo $BKT_CANDIDATE >> {}; if test $BKT_CANDIDATE = {}; then \
         while ! test -e {}; do sleep 0.1; done; fi",
        fx.path("builds").display(),
        shas[1],
        fx.path("go").display()
    );
    let (list, run_dir) = (fx.path("list"), fx.path("run"));
    let mut sweep = fx.start(&[
        "run",
        "--repo",
        repo.to_str().unwrap(),
        "--base",
        "main",
        "--candidates",
        list.to_str().unwrap(),
        "--run-dir",
        run_dir.to_str().unwrap(),
        "--build-cmd",
        &cmd,
        "--skip-baseline",
        "--redo",
    ]);
    let pid = sweep.0.id();
    wait_for("second build", || fx.lines("builds").len() == 2);
    // The branch given as the base moves; the sweep stays on the commit it started from.
    write_commit(repo, "t.c", "1\n", "tree one");
    fx.install();
    let said = fx.restart();
    assert!(
        said.contains(&format!("sweep (pid {pid}): restarted")),
        "{said}"
    );
    std::fs::write(fx.path("go"), "").unwrap();
    wait_for("end", || sweep.0.try_wait().unwrap().is_some());
    assert!(sweep.0.wait().unwrap().success());

    let want = [&shas[0], &shas[1], &shas[1], &shas[2]].map(String::clone);
    assert_eq!(fx.lines("builds"), want);
    // Whoever follows the events sees one sweep that ends once.
    let ended = |l: &String| l.contains("\"finished\"");
    assert_eq!(fx.lines("events").iter().filter(|l| ended(l)).count(), 1);
    let results = std::fs::read_to_string(run_dir.join("results.jsonl")).unwrap();
    assert_eq!(results.matches("\"builds\"").count(), 3, "{results}");
}
