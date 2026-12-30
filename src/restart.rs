// Restarting running toboggan processes on a new binary (`toboggan restart`, which `toboggan
// self-update` runs after a build).
//
// `cargo build` replaces the binary's file; a process started from the old one goes on running the
// old code until it ends, which for the secure worker is never. Each long-running command therefore
// takes a restart request, a real-time signal (`signal`): it stops as on an interrupt and then
// replaces itself by `exec` with its own arguments. The process keeps its pid, environment,
// directory, output files and, under a service manager, its unit, so it makes no difference who
// started it. What the arguments do not say (a pause in force, how far a redo sweep got, the marks
// of an open browser) is handed over in the environment (`Resume`).
//
// The secure worker and sweeps resume from their saved state. The browser waits until its list is
// in front and no job of its own runs. An integrate or squish cannot resume, so it is left to end on
// the version it was started with. An interrupt that follows a restart request wins: the process
// ends.
//
// A process takes requests when it catches the signal, read from its signal mask in /proc: one from
// a version without this module would be killed by it, and is named instead.

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::build;
use crate::git::Direction;

/// What a process hands over to itself across a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Resume {
    /// The base worked on: a ref given as `--base` may point elsewhere by now.
    pub base: Option<String>,
    /// A pause was in force (`build::pause`).
    pub paused: bool,
    /// The last candidate a sweep classified.
    pub after: Option<String>,
    pub browser: Option<Browser>,
}

/// The part of an open browser that is not saved anywhere else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    pub marks: Vec<(String, Direction)>,
    /// The selected commit.
    pub cursor: Option<String>,
    /// Whether the browser starts the secure worker (`W`).
    pub worker: bool,
    /// A background sweep was running.
    pub sweep: bool,
    /// Processes the browser started and has not waited for.
    pub children: Vec<u32>,
}

/// Longest hand-over the environment takes with room to spare (Linux limits one string to 128 KiB).
const RESUME_MAX: usize = 100_000;

static REQUESTED: AtomicBool = AtomicBool::new(false);
/// Whether a request interrupts the work in progress; the browser looks at `requested` itself.
static INTERRUPTS: AtomicBool = AtomicBool::new(false);
static RESUMED: OnceLock<Option<Resume>> = OnceLock::new();
static EXE: OnceLock<PathBuf> = OnceLock::new();
static REACHED: Mutex<Option<String>> = Mutex::new(None);

/// The restart request.
pub fn signal() -> libc::c_int {
    libc::SIGRTMIN() + 4
}

/// Take what the process handed over to itself, and note the binary's path, which can no longer be
/// read once its file is replaced. Called once at start, before any thread is spawned.
pub fn init() {
    let resume = crate::config::take_resume().and_then(|t| serde_json::from_str(&t).ok());
    let _ = RESUMED.set(resume);
    if let Ok(exe) = std::env::current_exe() {
        let _ = EXE.set(exe);
    }
}

/// What was handed over, when this process restarted itself.
pub fn resumed() -> Option<&'static Resume> {
    RESUMED.get()?.as_ref()
}

/// Take restart requests from now on. With `interrupts`, one stops the work in progress as an
/// interrupt does.
pub fn allow(interrupts: bool) {
    INTERRUPTS.store(interrupts, Ordering::SeqCst);
    unsafe {
        libc::signal(signal(), handle as *const () as libc::sighandler_t);
    }
}

extern "C" fn handle(_sig: libc::c_int) {
    // Only atomics and `killpg`, as in the interrupt handler.
    if INTERRUPTS.load(Ordering::SeqCst) {
        if build::interrupted() {
            return;
        }
        build::interrupt_paused();
    }
    REQUESTED.store(true, Ordering::SeqCst);
}

/// Whether a restart was asked for and not overruled by an interrupt.
pub fn requested() -> bool {
    REQUESTED.load(Ordering::SeqCst)
}

/// An interrupt from elsewhere ends the process instead of restarting it.
pub fn cancel() {
    REQUESTED.store(false, Ordering::SeqCst);
}

/// Note the last candidate the sweep classified, for `Resume::after`.
pub fn reached(sha: &str) {
    if let Ok(mut r) = REACHED.lock() {
        *r = Some(sha.to_string());
    }
}

/// Replace this process by the binary now at its path when a request stopped its work; otherwise
/// return. Called once everything the work held (work trees, sockets, registry entries) is released.
pub fn exec_if_stopped(base: &str) -> Result<()> {
    if !(requested() && build::interrupted()) {
        return Ok(());
    }
    let reached = REACHED.lock().ok().and_then(|r| r.clone());
    exec(&Resume {
        base: Some(base.to_string()),
        paused: build::paused(),
        after: reached.or_else(|| resumed().and_then(|r| r.after.clone())),
        browser: None,
    })
}

/// Whether `resume` fits the hand-over.
pub fn fits(resume: &Resume) -> bool {
    serde_json::to_string(resume).is_ok_and(|t| t.len() <= RESUME_MAX)
}

/// Replace this process by the binary now at its path, with the same arguments. Returns only on
/// failure.
pub fn exec(resume: &Resume) -> Result<()> {
    let exe = EXE.get().context("the binary's path is not known")?;
    eprintln!("toboggan: restarting on the new version");
    let mut args = std::env::args_os();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg0(args.next().unwrap_or_else(|| OsString::from("toboggan")))
        .args(args)
        .env(crate::config::RESUME, serde_json::to_string(resume)?);
    Err(cmd.exec()).with_context(|| format!("restarting {}", exe.display()))
}

/// Wait in the background for processes started before the restart, so that they do not stay behind
/// as zombies.
pub fn adopt(children: &[u32]) {
    for &pid in children {
        std::thread::spawn(move || unsafe {
            libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), 0);
        });
    }
}

/// A running toboggan process of this user, started from this binary's path.
struct Running {
    pid: i32,
    /// Its subcommand; `browse` when none was given.
    command: String,
    /// It runs the file now at that path.
    current: bool,
    /// It catches the restart signal.
    takes: bool,
}

impl Running {
    /// The process `pid`, when it is one.
    fn read(pid: i32, dir: &Path) -> Option<Running> {
        let proc = PathBuf::from(format!("/proc/{pid}"));
        // Reading another user's `exe` link fails, which leaves only this user's processes.
        let exe = std::fs::read_link(proc.join("exe")).ok()?;
        let exe = exe.to_string_lossy();
        let path = Path::new(exe.strip_suffix(" (deleted)").unwrap_or(&exe));
        let name = path.file_name()?.to_str()?;
        if path.parent() != Some(dir) || !matches!(name, "toboggan" | "benos-kt") {
            return None;
        }
        let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let cmdline = std::fs::read(proc.join("cmdline")).ok()?;
        let first = cmdline.split(|b| *b == 0).nth(1).unwrap_or_default();
        let first = String::from_utf8_lossy(first).into_owned();
        let status = std::fs::read_to_string(proc.join("status")).ok()?;
        let caught = status.lines().find_map(|l| l.strip_prefix("SigCgt:"))?;
        let caught = u64::from_str_radix(caught.trim(), 16).ok()?;
        Some(Running {
            pid,
            command: if first.is_empty() || first.starts_with('-') {
                "browse".into()
            } else {
                first
            },
            current: id(&proc.join("exe")) == id(path),
            takes: caught >> (signal() - 1) & 1 == 1,
        })
    }

    fn label(&self) -> String {
        let what = match self.command.as_str() {
            "secure" => "secure worker",
            "run" => "sweep",
            "browse" => "browser",
            other => other,
        };
        format!("{what} (pid {})", self.pid)
    }
}

/// How long `restart` waits for the processes it asked before it says which are still at it.
const PATIENCE: Duration = Duration::from_secs(15);

/// Ask every process of this user that runs an older version of this binary to restart, and print
/// what became of each.
pub fn restart_all() -> Result<()> {
    let exe = EXE.get().context("the binary's path is not known")?;
    let dir = exe.parent().context("the binary has no directory")?;
    let me = std::process::id() as i32;
    let old: Vec<Running> = std::fs::read_dir("/proc")?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|pid| *pid != me)
        .filter_map(|pid| Running::read(pid, dir))
        .filter(|r| !r.current)
        .collect();
    if old.is_empty() {
        println!("nothing to restart: no toboggan process runs an older version");
        return Ok(());
    }
    let (mut asked, left): (Vec<_>, Vec<_>) = old.into_iter().partition(|r| r.takes);
    for r in &left {
        match r.command.as_str() {
            "secure" | "run" | "browse" => println!(
                "{}: its version cannot restart itself; stop it and start it again",
                r.label()
            ),
            _ => println!(
                "{}: left to finish on the version it started with",
                r.label()
            ),
        }
    }
    for r in &asked {
        unsafe {
            libc::kill(r.pid, signal());
        }
    }
    let start = Instant::now();
    loop {
        asked.retain(|r| match Running::read(r.pid, dir) {
            Some(now) if !now.current => true,
            Some(_) => {
                println!("{}: restarted", r.label());
                false
            }
            None => {
                println!("{}: ended", r.label());
                false
            }
        });
        // A browser restarts when its user is back at the list, which is not waited for.
        let waiting = asked.iter().any(|r| r.command != "browse");
        let limit = if waiting { PATIENCE } else { PATIENCE / 5 };
        if asked.is_empty() || start.elapsed() >= limit {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for r in &asked {
        let when = match r.command.as_str() {
            "browse" => "once its list is in front and no job of its own runs",
            _ => "once its current step has stopped",
        };
        println!("{}: asked; restarts {when}", r.label());
    }
    Ok(())
}
