// The leave-out list: changes the user took out of the stack after exporting or integrating them
// (docs/verbs.md, Leave out).
//
// A commit cannot be taken out of a result by rewriting its branch: the batches still carry the
// commit, so the next combine replays it. The list names the change instead, by the commit it
// carries and its direction (`pending::change_of`), and `squish::plan`, the one place the content of
// every squish, integrate, merge and pull comes from, leaves those changes out. No branch is
// rewritten, so putting a change back is only its removal from the list.
//
// A built result that holds a change on the list no longer stands for what is staged:
// `merge::combine_base` replays it from the work branch without the change instead of building on it,
// and `merge::merge` refuses it. The build that passed it says nothing about the tree without the
// change, so an integrate has to pass again before a merge.
//
// Stored as `<git-common-dir>/benos-kernel-tool/left-out`, one change per line: `pick <sha>
// <subject>` or `revert <sha> <subject>`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::gate::ns;
use crate::git::{self, Direction, RangeCommit};

/// What identifies a change on every branch that carries a copy of it (`pending::change_of`).
pub type Key = (String, Direction);

/// One change on the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: Key,
    pub subject: String,
}

impl Entry {
    /// `pick <short sha> <subject>`, for a listing.
    pub fn line(&self) -> String {
        format!(
            "{:<6} {} {}",
            word(self.key.1),
            git::short(&self.key.0),
            self.subject
        )
    }
}

/// One commit of a `toboggan/*` branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The commit on the branch.
    pub sha: String,
    pub key: Key,
    pub subject: String,
}

impl Change {
    fn of(c: RangeCommit) -> Change {
        Change {
            key: crate::pending::change_of(&c.body, &c.commit.sha),
            sha: c.commit.sha,
            subject: c.commit.subject,
        }
    }

    /// Whether the commit records no source, so that its key is its own sha.
    fn unsourced(&self) -> bool {
        self.key.0 == self.sha
    }
}

fn path(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("left-out"))
}

/// The list, in the order the changes were left out. An absent file is an empty list; one that
/// cannot be read is an error, since a merge must not proceed as if nothing were left out.
pub fn load(repo: &Path) -> Result<Vec<Entry>> {
    let path = path(repo)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, ' ');
            let direction = match f.next()? {
                "pick" => Direction::Pick,
                "revert" => Direction::Revert,
                _ => return None,
            };
            Some(Entry {
                key: (f.next()?.to_string(), direction),
                subject: f.next().unwrap_or_default().to_string(),
            })
        })
        .collect())
}

/// The changes on the list.
pub fn keys(repo: &Path) -> Result<HashSet<Key>> {
    Ok(load(repo)?.into_iter().map(|e| e.key).collect())
}

fn save(repo: &Path, entries: &[Entry]) -> Result<()> {
    let path = path(repo)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let text: String = entries
        .iter()
        .map(|e| format!("{} {} {}\n", word(e.key.1), e.key.0, e.subject))
        .collect();
    // Replaced in one step: a run that reads the list meanwhile sees the old one or the new one.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
}

/// `pick` or `revert`.
pub fn word(d: Direction) -> &'static str {
    match d {
        Direction::Pick => "pick",
        Direction::Revert => "revert",
    }
}

/// Put `changes` on the list. Returns how many were not on it.
pub fn leave_out(repo: &Path, changes: &[Change]) -> Result<usize> {
    let mut entries = load(repo)?;
    let mut have: HashSet<Key> = entries.iter().map(|e| e.key.clone()).collect();
    let mut n = 0;
    for c in changes {
        let mut keys = vec![c.key.clone()];
        if c.unsourced() {
            keys.extend(copies(repo, &c.sha)?);
        }
        let mut fresh = false;
        for key in keys {
            if have.insert(key.clone()) {
                fresh = true;
                entries.push(Entry {
                    key,
                    subject: c.subject.clone(),
                });
            }
        }
        n += usize::from(fresh);
    }
    if n > 0 {
        save(repo, &entries)?;
    }
    Ok(n)
}

/// Take `keys` off the list, with the other copies of a change that records no source. Returns
/// how many of `keys` were on it.
pub fn put_back(repo: &Path, keys: &[Key]) -> Result<usize> {
    let mut entries = load(repo)?;
    let mut gone: HashSet<Key> = HashSet::new();
    let mut n = 0;
    for key in keys {
        if gone.contains(key) || !entries.iter().any(|e| e.key == *key) {
            continue;
        }
        n += 1;
        gone.insert(key.clone());
        if key.1 == Direction::Pick {
            gone.extend(copies(repo, &key.0)?);
        }
    }
    if n > 0 {
        entries.retain(|e| !gone.contains(&e.key));
        save(repo, &entries)?;
    }
    Ok(n)
}

/// The other copies on the tool's live branches of `sha`, a commit that records no source: a replay
/// keeps author, author date and subject, and gives the copy a sha of its own. Empty when `sha` is
/// not a commit of such a branch or is gone.
fn copies(repo: &Path, sha: &str) -> Result<Vec<Key>> {
    const FMT: &str = "--format=%H%x1f%ae %at %s";
    let Ok(own) = git::git_out(repo, &["log", "-n1", FMT, sha]) else {
        return Ok(Vec::new());
    };
    let Some((_, id)) = own.trim_end().split_once('\u{1f}') else {
        return Ok(Vec::new());
    };
    let head = crate::work::head(repo)?;
    let mut out = Vec::new();
    for b in branches(repo)? {
        let log = git::git_out(repo, &["log", "--no-merges", FMT, &format!("{head}..{b}")])?;
        for (s, i) in log.lines().filter_map(|l| l.split_once('\u{1f}')) {
            if i == id && s != sha {
                out.push((s.to_string(), Direction::Pick));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup();
    Ok(out)
}

/// The live batches and results: the branches whose commits a combine takes.
fn branches(repo: &Path) -> Result<Vec<String>> {
    Ok(git::branches_under(repo, ns::BRANCH_PREFIX)?
        .into_iter()
        .filter(|b| ns::is_batch(b) || ns::is_result(b))
        .collect())
}

/// The commits `branch` carries that the work branch does not hold, oldest first.
pub fn commits(repo: &Path, branch: &str) -> Result<Vec<Change>> {
    let head = crate::work::head(repo)?;
    let mut out: Vec<Change> = git::log_unmerged(repo, &head, branch)?
        .into_iter()
        .map(Change::of)
        .collect();
    out.reverse();
    Ok(out)
}

/// The changes on the list that the tree at `tip` still holds as commits past the work branch:
/// what makes a built result out of date.
pub fn held_by(repo: &Path, tip: &str) -> Result<Vec<Change>> {
    let left = keys(repo)?;
    if left.is_empty() {
        return Ok(Vec::new());
    }
    let head = crate::work::head(repo)?;
    Ok(git::log_range(repo, &format!("{head}..{tip}"))?
        .into_iter()
        .map(Change::of)
        .filter(|c| left.contains(&c.key))
        .collect())
}

/// The changes that `names` (each a revision) stand for: a commit of a live batch or result, or the
/// commit such a commit was picked from or reverts. A name no branch carries is an error.
pub fn find(repo: &Path, names: &[String]) -> Result<Vec<Change>> {
    let mut all: Vec<Change> = Vec::new();
    for b in branches(repo)? {
        all.extend(commits(repo, &b)?);
    }
    let mut out: Vec<Change> = Vec::new();
    for name in names {
        let sha = git::resolve(repo, name)?;
        let found: Vec<&Change> = all
            .iter()
            .filter(|c| c.sha == sha || c.key.0 == sha)
            .collect();
        if found.is_empty() {
            bail!("no live toboggan/* batch or result carries {name}; nothing was changed");
        }
        for c in found {
            if !out.iter().any(|o| o.key == c.key) {
                out.push(c.clone());
            }
        }
    }
    Ok(out)
}
