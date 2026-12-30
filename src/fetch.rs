// Keeping the upstream branch current.
//
// The list and the secure worker read the upstream from a branch of the kernel repository: a
// remote-tracking branch (`aosp/android12-5.10-lts`), or a local branch that tracks one. `refresh`
// fetches that one branch from its remote and fast-forwards the local branch, so new stable and
// CVE commits arrive without a `git fetch` by hand, as the CVE records do. Nothing else in the
// repository is fetched or moved: work branches still change by the user's hand and by `M` / `p`.
//
// The browser and the worker both call it. `<git-common-dir>/benos-kernel-tool/fetch/` holds the
// time of the last attempt per upstream, and a lock that keeps the two from fetching at once.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;

use crate::git;

/// Default interval between fetches of an upstream branch.
pub const DEFAULT_EVERY: Duration = Duration::from_secs(6 * 3600);

/// The longest a fetch may take before it is given up until the next interval.
const LIMIT: Duration = Duration::from_secs(30 * 60);

/// What a fetch did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The name is a commit, a tag, or a local branch that tracks no remote.
    NoRemote,
    /// Another process is fetching.
    Busy,
    /// The upstream is where it was.
    Current,
    /// The upstream moved.
    Moved { old: String, new: String },
}

/// Where an upstream name gets its commits from.
#[derive(Debug, PartialEq, Eq)]
struct Source {
    remote: String,
    branch: String,
    /// The remote-tracking ref, in full.
    tracking: String,
    /// The local branch that tracks it, when the name is one.
    local: Option<String>,
}

/// The remote branch behind `name` (as `git::resolve_upstream` returns it), if there is one.
fn source(repo: &Path, name: &str) -> Result<Option<Source>> {
    let Ok(full) = git::git_out(repo, &["rev-parse", "--symbolic-full-name", name]) else {
        return Ok(None);
    };
    let full = full.trim().to_string();
    let (tracking, local) = match full.strip_prefix("refs/heads/") {
        Some(short) => {
            let up = git::git_out(repo, &["for-each-ref", "--format=%(upstream)", &full])?;
            (up.trim().to_string(), Some(short.to_string()))
        }
        None => (full, None),
    };
    let Some(rest) = tracking.strip_prefix("refs/remotes/") else {
        return Ok(None);
    };
    // A remote's name may hold a slash itself: the longest one that fits is meant.
    let remotes = git::git_out(repo, &["remote"])?;
    let found = remotes
        .lines()
        .filter_map(|r| Some((r, rest.strip_prefix(r)?.strip_prefix('/')?)))
        .max_by_key(|(r, _)| r.len());
    Ok(found.map(|(remote, branch)| Source {
        remote: remote.to_string(),
        branch: branch.to_string(),
        tracking: tracking.clone(),
        local,
    }))
}

fn dir(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("fetch"))
}

/// The file whose modification time is the last attempt to fetch `name`.
fn stamp(repo: &Path, name: &str) -> Result<PathBuf> {
    Ok(dir(repo)?.join(name.replace('/', "_")))
}

/// Whether `name` was last fetched `every` or longer ago. Zero never fetches.
pub fn due(repo: &Path, name: &str, every: Duration) -> bool {
    if every.is_zero() {
        return false;
    }
    let last = stamp(repo, name)
        .and_then(|p| Ok(std::fs::metadata(p)?.modified()?))
        .ok();
    // A time in the future (the clock was set back) counts as long ago.
    last.is_none_or(|t| t.elapsed().map_or(true, |e| e >= every))
}

/// Fetch the branch behind the upstream `name` and fast-forward the local branch of that name.
/// `stop` is asked while git runs; true ends the fetch. An error is one line for the user; the
/// upstream is then as it was.
pub fn refresh(
    repo: &Path,
    name: &str,
    stop: &dyn Fn() -> bool,
) -> std::result::Result<Fetched, String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    let (name, old) = git::resolve_upstream(repo, name).map_err(text)?;
    let Some(src) = source(repo, &name).map_err(text)? else {
        return Ok(Fetched::NoRemote);
    };
    let dir = dir(repo).map_err(text)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = std::fs::File::create(dir.join(".lock")).map_err(|e| e.to_string())?;
    {
        use std::os::unix::io::AsRawFd;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Ok(Fetched::Busy);
        }
    }
    let got = crate::gate::fetch_branch(repo, &src.remote, &src.branch, &src.tracking, LIMIT, stop);
    // A failed attempt counts too: an unreachable server is tried again after the interval.
    if let Ok(p) = stamp(repo, &name) {
        let _ = std::fs::write(p, "");
    }
    got?;
    if let Some(local) = &src.local {
        let tip = git::resolve(repo, &src.tracking).map_err(text)?;
        crate::gate::follow_tracking(repo, local, &tip)
            .and_then(crate::gate::Outcome::ok)
            .map_err(text)?;
    }
    let new = git::resolve(repo, &name).map_err(text)?;
    Ok(if new == old {
        Fetched::Current
    } else {
        Fetched::Moved { old, new }
    })
}
