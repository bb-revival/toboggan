// Changes that open a CVE again, and reverts that close none (docs/verbs.md, R1-R7).
//
// A commit that fixes a CVE is in the tree to stay. Two changes take it out: its revert, and the pick
// of an upstream commit that is itself a revert of it (Android reverts stable fixes that change the
// kernel's ABI, sometimes to bring them back in another form later). Either is stacked only when the
// user asked for exactly that: `r` on the commit in the list, `toboggan export --reopen`, or putting
// the change back after it was left out. Every other one is stopped in two places:
//
//   - `export::run`, which makes the batches, does not write it (`Outcome::Reopens`);
//   - `guard` puts it on the leave-out list when a batch or result holds it already. Squish,
//     integrate, merge and pull then treat it as any change the user left out: it is not replayed,
//     and a built result that holds it is not merged.
//
// A CVE that another pick on the same side fixes does not count: the revert makes room for that fix.
// What the tree fixes a second time in its history is not looked for, so a change can be stopped
// that would have been harmless; it is named and can be put back.
//
// The other reason for a revert is a CVE that the commit brought in. When the code of the tree
// holds the fix of every such CVE, the revert closes nothing and only takes code out: `guard` leaves
// it out as well. When a fix is published that the tree lacks, the revert stays, and the report names the
// fix as the better way.
//
// The changes asked for are kept in `<git-common-dir>/benos-kernel-tool/reopen-ok`, one sha a line,
// a pick with a `+` before it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::annotate::{self, CveIndex};
use crate::code_check::{self, offer, Checked, Finding, Offer};
use crate::gate::ns;
use crate::git::{self, Direction};
use crate::leave_out::{self, Change};

/// What a change takes out of the tree: commits, by every sha known for them, and the CVEs whose fix
/// goes with them.
#[derive(Debug, Clone, Default)]
pub struct Loss {
    commits: Vec<String>,
    cves: Vec<String>,
}

impl Loss {
    /// The CVEs left open when the commits `picks`, given with the CVEs each fixes, are stacked too.
    pub fn open(&self, picks: &[(String, Vec<String>)]) -> Vec<String> {
        let closed = |c: &String| {
            picks
                .iter()
                .any(|(sha, fixes)| !self.commits.contains(sha) && fixes.contains(c))
        };
        self.cves.iter().filter(|c| !closed(c)).cloned().collect()
    }
}

/// What stacking `key` takes out of a tree of `series` (`[5, 10]`; empty when not known). An upstream
/// revert is judged only by the CVEs that concern the series: Android also reverts fixes of flaws an
/// older kernel never had.
pub fn loss(repo: &Path, key: &leave_out::Key, index: &CveIndex, series: &[u32]) -> Loss {
    let (sha, direction) = key;
    match direction {
        Direction::Revert => Loss {
            commits: vec![sha.clone()],
            cves: fixes(repo, sha, index),
        },
        Direction::Pick => {
            let commits = git::message(repo, sha).map_or(Vec::new(), |m| annotate::reverted(&m));
            let mut cves = index.fixes(&commits);
            cves.retain(|c| concerns(index, c, series));
            Loss { commits, cves }
        }
    }
}

fn concerns(index: &CveIndex, cve: &str, series: &[u32]) -> bool {
    series.is_empty()
        || index
            .dyad(cve)
            .is_none_or(|d| offer(d, series) != Offer::Unaffected)
}

/// The series of the kernel at `rev`, for `loss`.
pub fn series(repo: &Path, rev: &str) -> Vec<u32> {
    code_check::version_at(repo, rev).map_or(Vec::new(), |(s, _)| code_check::version(&s))
}

/// Why a change is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// It takes the fix of the CVEs out.
    Reopens,
    /// It was to close the CVEs, and the tree holds their fixes.
    Needless,
}

/// A change put on the leave-out list, and the CVEs it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub change: Change,
    pub reason: Reason,
    pub cves: Vec<String>,
}

impl Stopped {
    /// `revert <short sha> <subject>  (the commit holds the fix for ...)`.
    pub fn line(&self) -> String {
        let (sha, direction) = &self.change.key;
        let what = match direction {
            Direction::Revert => "revert",
            Direction::Pick => "pick",
        };
        let why = match self.reason {
            Reason::Reopens => why(*direction, &self.cves),
            Reason::Needless => format!("the tree has the fix for {}", self.cves.join(", ")),
        };
        format!(
            "{what} {} {}  ({why})",
            git::short(sha),
            self.change.subject
        )
    }
}

/// A revert that stays although a fix is published for each CVE it is to close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixable {
    pub change: Change,
    /// The CVEs the tree is open to, each with its fix.
    pub open: Vec<Checked>,
}

impl Fixable {
    fn line(&self) -> String {
        let fix = |c: &Checked| match &c.fix {
            Some((version, sha)) => format!("{}: {} ({version})", c.cve, git::short(sha)),
            None => c.cve.clone(),
        };
        format!(
            "{} {}  {}",
            git::short(&self.change.key.0),
            self.change.subject,
            self.open.iter().map(fix).collect::<Vec<_>>().join(", ")
        )
    }
}

/// What `guard` found on the live batches and results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Guarded {
    /// Newly put on the leave-out list.
    pub stopped: Vec<Stopped>,
    /// Reverts that stay, and could be a fix instead.
    pub fixable: Vec<Fixable>,
}

impl Guarded {
    /// What was left out, in a line: how many reverts, for which reason.
    pub fn title(&self) -> String {
        let count = |r: Reason| self.stopped.iter().filter(|s| s.reason == r).count();
        let mut why = Vec::new();
        for (n, what) in [
            (count(Reason::Reopens), "would open a CVE again"),
            (count(Reason::Needless), "are for a CVE the tree has fixed"),
        ] {
            if n > 0 {
                why.push(format!("{n} {what}"));
            }
        }
        format!(
            "{} revert(s) left out: {}",
            self.stopped.len(),
            why.join(", ")
        )
    }

    /// Both, as lines for a report.
    pub fn notes(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .stopped
            .iter()
            .map(|s| format!("left out: {}", s.line()))
            .collect();
        if !self.fixable.is_empty() {
            out.push(format!(
                "a published fix closes the CVE without the revert ({}): leave the revert out and \
                 take the fix",
                self.fixable.len()
            ));
            out.extend(self.fixable.iter().map(|f| format!("  {}", f.line())));
        }
        out
    }
}

/// Why a change in `direction` is stopped, in words.
pub fn why(direction: Direction, cves: &[String]) -> String {
    let what = match direction {
        Direction::Revert => "the commit holds",
        Direction::Pick => "it takes out",
    };
    format!("{what} the fix for {}", cves.join(", "))
}

fn path(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("reopen-ok"))
}

/// The changes that were asked for although they open a CVE again.
pub fn allowed(repo: &Path) -> Result<HashSet<leave_out::Key>> {
    let path = path(repo)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let key = |l: &str| match l.strip_prefix('+') {
        Some(sha) => (sha.to_string(), Direction::Pick),
        None => (l.to_string(), Direction::Revert),
    };
    Ok(text.lines().map(key).collect())
}

/// Allow the changes `keys`.
pub fn allow(repo: &Path, keys: &[leave_out::Key]) -> Result<()> {
    let mut all = allowed(repo)?;
    let before = all.len();
    all.extend(keys.iter().cloned());
    if all.len() == before {
        return Ok(());
    }
    let line = |(sha, d): leave_out::Key| match d {
        Direction::Pick => format!("+{sha}\n"),
        Direction::Revert => format!("{sha}\n"),
    };
    let mut all: Vec<String> = all.into_iter().map(line).collect();
    all.sort();
    let path = path(repo)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&path, all.concat()).with_context(|| format!("writing {}", path.display()))
}

/// The CVEs that commit `sha` fixes, by its own sha and the upstream commits its message names.
/// A commit the repository does not have fixes none that is known.
pub fn fixes(repo: &Path, sha: &str, index: &CveIndex) -> Vec<String> {
    annotate::annotate_commit(repo, sha, Some(index)).map_or(Vec::new(), |a| a.cve_fixes)
}

/// Sort the reverts among `changes` that were made for a CVE by what the code at `base` says of it:
/// those whose every CVE is fixed there, and those left with CVEs that all have a published fix.
fn answered(
    repo: &Path,
    base: &str,
    index: &CveIndex,
    changes: Vec<Change>,
) -> Result<(Vec<Stopped>, Vec<Fixable>)> {
    let mut brought: Vec<(Change, Vec<String>)> = Vec::new();
    for c in changes {
        if c.key.1 != Direction::Revert {
            continue;
        }
        let cves = annotate::annotate_commit(repo, &c.key.0, Some(index))
            .map_or(Vec::new(), |a| a.cve_introduces);
        if !cves.is_empty() {
            brought.push((c, cves));
        }
    }
    let (mut needless, mut fixable) = (Vec::new(), Vec::new());
    if brought.is_empty() || code_check::version_at(repo, base).is_err() {
        return Ok((needless, fixable));
    }
    let ids: BTreeSet<&String> = brought.iter().flat_map(|(_, c)| c).collect();
    let dyads = ids
        .iter()
        .filter_map(|c| Some((c.as_str(), index.dyad(c)?)));
    // No control: a fix the tree changed since counts as not found, and the revert stays.
    let checked: HashMap<String, Checked> = code_check::check(repo, base, None, dyads, None)?
        .into_iter()
        .map(|c| (c.cve.clone(), c))
        .collect();
    for (change, cves) in brought {
        let found: Vec<&Checked> = cves.iter().filter_map(|c| checked.get(c)).collect();
        let open: Vec<Checked> = found
            .iter()
            .filter(|c| c.finding != Finding::Present)
            .map(|c| (*c).clone())
            .collect();
        // A CVE the record does not count for this series still came in with a picked commit:
        // nothing is known of its fix, so the revert stays.
        if found.len() < cves.len() {
            continue;
        }
        if open.is_empty() {
            needless.push(Stopped {
                change,
                reason: Reason::Needless,
                cves: found.iter().map(|c| c.cve.clone()).collect(),
            });
        } else if open.iter().all(|c| c.fix.is_some()) {
            fixable.push(Fixable { change, open });
        }
    }
    Ok((needless, fixable))
}

/// Put the changes that open a CVE again, and the reverts of commits whose CVEs the tree has the
/// fixes of, on the leave-out list, for any live batch or result, unless they were allowed.
pub fn guard(repo: &Path, index: &CveIndex) -> Result<Guarded> {
    let ok = allowed(repo)?;
    let head = crate::work::head(repo)?;
    let series = series(repo, &head);
    let mut changes: HashMap<leave_out::Key, Change> = HashMap::new();
    let left = leave_out::keys(repo)?;
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if !ns::is_batch(&b) && !ns::is_result(&b) {
            continue;
        }
        for c in leave_out::commits(repo, &b)? {
            if !left.contains(&c.key) {
                changes.entry(c.key.clone()).or_insert(c);
            }
        }
    }
    let picks: Vec<(String, Vec<String>)> = changes
        .keys()
        .filter(|(_, d)| *d == Direction::Pick)
        .map(|(sha, _)| (sha.clone(), fixes(repo, sha, index)))
        .collect();
    let (mut stopped, mut rest) = (Vec::new(), Vec::new());
    for change in changes.into_values().filter(|c| !ok.contains(&c.key)) {
        let cves = loss(repo, &change.key, index, &series).open(&picks);
        if cves.is_empty() {
            rest.push(change);
        } else {
            stopped.push(Stopped {
                change,
                reason: Reason::Reopens,
                cves,
            });
        }
    }
    let (needless, mut fixable) = answered(repo, &head, index, rest)?;
    stopped.extend(needless);
    stopped.sort_by(|a, b| a.change.key.0.cmp(&b.change.key.0));
    fixable.sort_by(|a, b| a.change.key.0.cmp(&b.change.key.0));
    let changes: Vec<Change> = stopped.iter().map(|s| s.change.clone()).collect();
    leave_out::leave_out(repo, &changes)?;
    Ok(Guarded { stopped, fixable })
}
