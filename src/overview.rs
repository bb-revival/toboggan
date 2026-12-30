// The state of the work: what the checked-out branch carries beyond its starting point, the tool's
// branches waiting to be finalized, and what was last reported about each.
//
// `gather` reads everything from git and the tool's own directories; nothing is written. The
// browser's overview (`V`) and `toboggan overview` both draw from it, so the two never disagree.
// The intended flow it supports: integrate batches, consolidate them (squish), build the result
// outside the tool and test it on the device, then merge it into the production branch.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::git;

/// What the checked-out branch carries beyond the starting point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Carried {
    /// The starting point as given (a ref or sha).
    pub origin: String,
    /// Commits in `origin..<work branch>`.
    pub commits: usize,
    /// Of those, cherry-picks (a `cherry picked from commit` line), reverts (`This reverts
    /// commit`) and merges.
    pub picks: usize,
    pub reverts: usize,
    pub merges: usize,
}

/// One `toboggan/*` branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub tip: String,
    /// Commits the checked-out branch does not hold.
    pub unmerged: usize,
    /// The outcome line of the integrate or squish that wrote it, when one is on record.
    pub outcome: Option<String>,
    /// Whether the build that passed its tip still holds for the checked-out branch: `Some(true)`
    /// when HEAD is an ancestor of it, `Some(false)` when HEAD has moved since, so the merged tree
    /// has not been built as such; `None` when no build has passed it.
    pub on_head: Option<bool>,
    /// Where the branch stands: merged, inside a squish result, or waiting.
    pub standing: Standing,
    /// Unmerged commits the user left out of the stack (`leave_out`).
    pub left_out: usize,
    /// Each unmerged commit's source and direction, oldest first (`pending::Pending::marks`).
    pub marks: Vec<(Option<String>, git::Direction)>,
}

/// Where a `toboggan/*` branch stands on its way into the checked-out branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// The checked-out branch holds it already (`merge::held`).
    Merged,
    /// A batch whose commits the squish result `result` carries. `missing` of them it does not
    /// hold (exported or changed after it was made); `dropped` were left out by the newest
    /// integrate as breaks or conflicts. `built`: a build passed the result.
    Within {
        result: String,
        built: bool,
        missing: usize,
        dropped: usize,
    },
    /// Neither: a batch no result carries, or a result itself.
    Waiting,
}

/// The step that takes the work forward from the state of the branches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The checked-out branch holds these branches already: they belong in the attic.
    Retire(Vec<String>),
    /// Commits were fetched that the work branch lacks: taken in before anything is merged, so the
    /// merge is made, and built, on the branch as it is on the remote.
    Pull(crate::pull::Fetched),
    /// A built result holds every batch: merge it, or boot a preview of it first.
    Merge(String),
    /// Batches wait for an integrate. `stale`: the built result that no longer descends from the
    /// checked-out branch, when that is why.
    Integrate {
        batches: usize,
        stale: Option<String>,
    },
    /// The newest built result still holds `left_out` commits the user left out since: it is built
    /// again without them.
    Rebuild { result: String, left_out: usize },
    /// Nothing is staged, and the secure worker has this many commits ready to be.
    Secure(usize),
    /// Nothing is staged.
    Mark,
}

impl Next {
    /// One line naming the step and its key in the browser's overview; `into` is the checked-out
    /// branch.
    pub fn line(&self, into: &str) -> String {
        match self {
            Next::Retire(b) => format!(
                "{} branch(es) are already in {into}: 'y' moves them to the attic",
                b.len()
            ),
            Next::Pull(f) => format!(
                "{}: 'p' builds it with everything staged on top, then moves {into} and the base \
                 onto it",
                f.line()
            ),
            Next::Merge(r) => format!(
                "{r} is built and holds every batch: 'M' merges it into {into}, or check it out to \
                 boot it first"
            ),
            Next::Integrate {
                batches: 0,
                stale: Some(r),
            } => format!("{into} moved since {r} was built: 'I' on its row integrates it again"),
            Next::Integrate {
                batches,
                stale: Some(r),
            } => format!(
                "{into} moved since {r} was built: 'I' on its row integrates {batches} batch(es) \
                 again, or 'B' squishes them without a build"
            ),
            Next::Integrate {
                batches,
                stale: None,
            } => format!(
                "{batches} batch(es) are not in a built result: select them and 'I' integrates \
                 (builds), or 'B' squishes them into a preview to boot first"
            ),
            Next::Rebuild { result, left_out } => format!(
                "{left_out} commit(s) left out are still in {result}: 'I' on its row builds \
                 everything again without them"
            ),
            Next::Secure(n) => format!(
                "{n} CVE commit(s) the secure worker built are not staged: 'I' on the secure row \
                 stages and integrates them"
            ),
            Next::Mark => {
                "nothing is staged: 'Space' marks commits in the list, 'I' there stages and \
                           integrates them"
                    .to_string()
            }
        }
    }
}

/// One branch retired to the attic (`refs/toboggan/attic/<leaf>-<stamp>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attic {
    /// The full ref name.
    pub ref_name: String,
    pub tip: String,
    /// The branch it was retired from (`toboggan/<leaf>`).
    pub branch: String,
    /// The squish / integrate run directory of that branch, when it exists: its report, build logs
    /// and any work tree or build output left by versions that built per run.
    pub dir: Option<PathBuf>,
}

impl Attic {
    /// The branch name without the `toboggan/` prefix.
    pub fn leaf(&self) -> &str {
        self.branch
            .strip_prefix(crate::gate::ns::BRANCH_PREFIX)
            .unwrap_or(&self.branch)
    }

    /// Bytes its run directory holds (`reset::du`); 0 without one. Walks the directory, so a
    /// caller drawing a screen reads it off the drawing thread.
    pub fn size(&self) -> u64 {
        self.dir.as_deref().map_or(0, crate::reset::du)
    }
}

#[derive(Debug, Clone)]
pub struct Overview {
    /// The work branch (`work::branch`), `None` when HEAD is detached; `head` is its commit.
    pub head_branch: Option<String>,
    pub head: String,
    pub carried: Option<Carried>,
    /// Newest first by tip date.
    pub branches: Vec<Branch>,
    /// Branches retired to the attic (kept under `refs/toboggan/attic/`), oldest retirement first.
    pub attic: Vec<Attic>,
    /// The newest archived reports' lines (`archive::Entry::label`), newest first.
    pub reports: Vec<String>,
    /// Bytes free where the repository's git directory lives.
    pub free: Option<u64>,
    /// The next step.
    pub next: Next,
    /// The tool's own branch checked out for a test instead of the work branch.
    pub testing: Option<String>,
    /// Whether `M` has anything to merge (`merge::way`).
    pub mergeable: bool,
    /// The last merge, when it can be taken back (`merge::undoable`).
    pub undo: Option<crate::merge::Undoable>,
    /// The work branch against its fetched counterpart (`pull::fetched`).
    pub fetched: Option<crate::pull::Fetched>,
    /// The changes the user left out of the stack (`leave_out::load`).
    pub left_out: Vec<crate::leave_out::Entry>,
    /// The secure worker's stack (`secure::stack`).
    pub secure: Option<crate::secure::Stack>,
}

/// Read the state of `repo`; `origin` is the starting point to count carried commits from.
pub fn gather(repo: &Path, origin: Option<&str>) -> Result<Overview> {
    let head = crate::work::head(repo)?;
    let head_branch = crate::work::branch(repo);
    let carried = match origin {
        Some(o) if git::resolve(repo, o).is_ok() => Some(carried(repo, o, &head)?),
        _ => None,
    };
    let pending = crate::pending::scan(repo, &head, &[])?;
    let held = crate::merge::held(repo)?;
    let results = Results::read(repo, &head)?;
    let mut branches = Vec::new();
    for ((name, unmerged), marks) in pending.branches.into_iter().zip(pending.marks) {
        let Ok(tip) = git::resolve(repo, &format!("refs/heads/{name}")) else {
            continue;
        };
        let dir = crate::squish::run_dir(repo, &name).ok();
        let outcome = dir
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.join("report.txt")).ok())
            .and_then(|t| crate::squish::verdict_line(&t).map(str::to_string));
        let on_head = if crate::squish::was_built(repo, &tip) {
            Some(git::is_ancestor(repo, &head, &tip)?)
        } else {
            None
        };
        let standing = if held.contains(&name) || git::is_ancestor(repo, &tip, &head)? {
            Standing::Merged
        } else if crate::gate::ns::is_batch(&name) {
            results.standing(repo, &name)?
        } else {
            Standing::Waiting
        };
        let left_out = if results.left.is_empty() {
            0
        } else {
            crate::leave_out::commits(repo, &name)?
                .iter()
                .filter(|c| results.left.contains(&c.key))
                .count()
        };
        branches.push(Branch {
            left_out,
            name,
            tip,
            unmerged,
            outcome,
            on_head,
            standing,
            marks,
        });
    }
    let fetched = crate::pull::fetched(repo, None)?;
    let next = match &fetched {
        Some(f) if f.new > 0 && held.is_empty() => Next::Pull(f.clone()),
        _ => next(repo, &branches, &results, held)?,
    };
    let secure = crate::secure::stack(repo)?;
    let next = match &secure {
        Some(s) if next == Next::Mark && !s.ready.is_empty() => Next::Secure(s.ready.len()),
        _ => next,
    };
    // Newest first: the branch most recently written is the one most likely to finalize.
    let date = |sha: &str| {
        git::git_out(repo, &["log", "-n1", "--format=%ct", sha])
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0)
    };
    let mut dated: Vec<(i64, Branch)> = branches.into_iter().map(|b| (date(&b.tip), b)).collect();
    dated.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let attic = attic(repo);
    let reports = crate::archive::list(repo)
        .iter()
        .take(3)
        .map(|e| e.label())
        .collect();
    let free = git::common_dir(repo)
        .ok()
        .and_then(|d| crate::config::disk_free(&d));
    Ok(Overview {
        head_branch,
        head,
        carried,
        branches: dated.into_iter().map(|(_, b)| b).collect(),
        attic,
        reports,
        free,
        next,
        testing: crate::work::testing(repo),
        mergeable: crate::merge::way(repo)?.is_some(),
        undo: crate::merge::undoable(repo)?,
        fetched,
        left_out: crate::leave_out::load(repo)?,
        secure,
    })
}

/// The squish results batches are looked up in: the newest built one, and the preview.
struct Results {
    /// The work branch's commit.
    head: String,
    /// (branch, tip, whether HEAD is an ancestor of it).
    built: Option<(String, String, bool)>,
    preview: Option<(String, String)>,
    approved: std::collections::HashSet<(String, git::Direction)>,
    /// What the user left out: counted neither as staged nor as missing.
    left: std::collections::HashSet<(String, git::Direction)>,
}

impl Results {
    fn read(repo: &Path, head: &str) -> Result<Results> {
        let built = match crate::merge::newest_result(repo)? {
            Some((b, tip)) => {
                let on = git::is_ancestor(repo, head, &tip)?;
                Some((b, tip, on))
            }
            None => None,
        };
        let preview = crate::gate::ns::PREVIEW;
        let preview = git::ref_value(repo, &crate::gate::ns::full(preview))?
            .map(|tip| (preview.to_string(), tip));
        Ok(Results {
            head: head.to_string(),
            built,
            preview,
            approved: crate::merge::approved_drops(repo),
            left: crate::leave_out::keys(repo)?,
        })
    }

    /// Where `batch` stands against the built result, else against the preview.
    fn standing(&self, repo: &Path, batch: &str) -> Result<Standing> {
        // The keys of the batch commits `into` lacks, less those left out.
        let lacks = |into: &str| -> Result<Vec<(String, git::Direction)>> {
            Ok(git::log_unmerged(repo, into, batch)?
                .iter()
                .map(|c| crate::pending::change_of(&c.body, &c.commit.sha))
                .filter(|k| !self.left.contains(k))
                .collect())
        };
        let total = lacks(&self.head)?.len();
        let candidates = self
            .built
            .iter()
            .map(|(b, t, _)| (b, t, true))
            .chain(self.preview.iter().map(|(b, t)| (b, t, false)));
        for (result, tip, built) in candidates {
            let left = lacks(tip)?;
            let dropped = left
                .iter()
                .filter(|k| built && self.approved.contains(k))
                .count();
            if left.len() < total || dropped > 0 {
                return Ok(Standing::Within {
                    result: result.clone(),
                    built,
                    missing: left.len() - dropped,
                    dropped,
                });
            }
        }
        Ok(Standing::Waiting)
    }
}

/// The next step for `branches` (`Next`).
fn next(repo: &Path, branches: &[Branch], results: &Results, held: Vec<String>) -> Result<Next> {
    if !held.is_empty() {
        return Ok(Next::Retire(held));
    }
    if let Some(r) = crate::merge::ready_result(repo)? {
        return Ok(Next::Merge(r));
    }
    // A batch whose every commit was left out has nothing to integrate.
    let staged = |b: &&Branch| crate::gate::ns::is_batch(&b.name) && b.unmerged > b.left_out;
    let batches = branches.iter().filter(staged).count();
    let stale = match &results.built {
        Some((b, _, false)) => Some(b.clone()),
        _ => None,
    };
    if stale.is_some() {
        return Ok(Next::Integrate { batches, stale });
    }
    if let Some((result, tip, _)) = &results.built {
        let held = crate::leave_out::held_by(repo, tip)?.len();
        let rest = branches
            .iter()
            .any(|b| b.name == *result && b.unmerged > b.left_out);
        if held > 0 && rest {
            return Ok(Next::Rebuild {
                result: result.clone(),
                left_out: held,
            });
        }
    }
    let open = branches
        .iter()
        .filter(staged)
        .filter(|b| {
            !matches!(
                b.standing,
                Standing::Within {
                    built: true,
                    missing: 0,
                    ..
                }
            )
        })
        .count();
    Ok(if open > 0 {
        Next::Integrate {
            batches: open,
            stale: None,
        }
    } else {
        Next::Mark
    })
}

/// The attic refs, oldest retirement first (the stamp ends the ref name).
pub fn attic(repo: &Path) -> Vec<Attic> {
    let prefix = format!("{}attic/", crate::gate::ns::PRIVATE_PREFIX);
    let mut out: Vec<Attic> = git::for_each_ref(repo, "%(objectname) %(refname)", &[&prefix])
        .unwrap_or_default()
        .iter()
        .filter_map(|l| l.split_once(' '))
        .map(|(tip, name)| {
            let named = name.strip_prefix(&prefix).unwrap_or(name);
            let branch = crate::gate::ns::branch(strip_stamp(named));
            let dir = crate::squish::run_dir(repo, &branch)
                .ok()
                .filter(|d| d.is_dir());
            Attic {
                ref_name: name.to_string(),
                tip: tip.to_string(),
                branch,
                dir,
            }
        })
        .collect();
    out.sort_by(|a, b| stamp_of(&a.ref_name).cmp(stamp_of(&b.ref_name)));
    out
}

/// `<leaf>-YYYYMMDD-HHMMSS` without the trailing stamp (`export::stamped_dir`'s format); the name
/// unchanged when it does not end in one.
fn strip_stamp(name: &str) -> &str {
    let stamp = stamp_of(name);
    if stamp.is_empty() {
        name
    } else {
        &name[..name.len() - stamp.len() - 1]
    }
}

/// The trailing `YYYYMMDD-HHMMSS` of `name`, empty when there is none.
fn stamp_of(name: &str) -> &str {
    let b = name.as_bytes();
    if b.len() < 16 || b[b.len() - 16] != b'-' {
        return "";
    }
    let tail = &name[name.len() - 15..];
    let ok = tail.bytes().enumerate().all(|(i, c)| {
        if i == 8 {
            c == b'-'
        } else {
            c.is_ascii_digit()
        }
    });
    if ok {
        tail
    } else {
        ""
    }
}

fn carried(repo: &Path, origin: &str, head: &str) -> Result<Carried> {
    let range = format!("{origin}..{head}");
    let count = |extra: &[&str]| -> Result<usize> {
        let mut args = vec!["rev-list", "--count"];
        args.extend_from_slice(extra);
        args.push(&range);
        Ok(git::git_out(repo, &args)?.trim().parse().unwrap_or(0))
    };
    Ok(Carried {
        origin: origin.to_string(),
        commits: count(&[])?,
        picks: count(&["--no-merges", "--grep=(cherry picked from commit "])?,
        reverts: count(&["--no-merges", "--grep=This reverts commit "])?,
        merges: count(&["--merges"])?,
    })
}

impl Branch {
    /// Where the branch stands, in a few words: merged, built (on HEAD or before it moved), or
    /// which result carries it.
    pub fn state(&self) -> String {
        match self.left_out {
            0 => self.standing_words(),
            n if n == self.unmerged => "every commit left out".to_string(),
            n if crate::gate::ns::is_batch(&self.name) => {
                format!("{}, {n} left out", self.standing_words())
            }
            // A result (or the preview) made before the commits were left out.
            n => format!("holds {n} left out: integrate again"),
        }
    }

    fn standing_words(&self) -> String {
        match (&self.standing, self.on_head) {
            (Standing::Merged, _) => "already merged".to_string(),
            (
                Standing::Within {
                    result,
                    built,
                    missing,
                    dropped,
                },
                _,
            ) => {
                let leaf = result
                    .strip_prefix(crate::gate::ns::BRANCH_PREFIX)
                    .unwrap_or(result);
                let mut s = match (built, missing) {
                    (true, 0) => format!("built in {leaf}"),
                    (false, 0) => format!("in {leaf}, not built"),
                    (_, n) => format!("{n} commit(s) not in {leaf}"),
                };
                if *dropped > 0 {
                    s.push_str(&format!(" without {dropped} dropped commit(s)"));
                }
                s
            }
            (Standing::Waiting, Some(true)) => "built, not merged".to_string(),
            (Standing::Waiting, Some(false)) => "work branch moved since".to_string(),
            (Standing::Waiting, None) if crate::gate::ns::is_batch(&self.name) => {
                "not integrated yet".to_string()
            }
            (Standing::Waiting, None) => "not built".to_string(),
        }
    }

    /// One line: name, unmerged count, where it stands, and its outcome.
    pub fn line(&self, width: usize) -> String {
        format!(
            "{:<width$}  {:>4} unmerged  {:<18}  {}",
            self.name,
            self.unmerged,
            self.state(),
            self.outcome.as_deref().unwrap_or("-")
        )
    }
}

impl Overview {
    /// The next step in one line, led by the test checkout when there is one.
    pub fn next_line(&self) -> String {
        let into = self.head_branch.as_deref().unwrap_or("(detached HEAD)");
        let step = self.next.line(into);
        match &self.testing {
            Some(t) => format!(
                "{t} is checked out for a test; the work branch is {into}, and 'M' needs it \
                 checked out. {step}"
            ),
            None => step,
        }
    }

    /// The summary lines above the branch list.
    pub fn header(&self) -> Vec<String> {
        let into = self.head_branch.as_deref().unwrap_or("(detached HEAD)");
        let mut out = vec![match &self.testing {
            Some(t) => format!(
                "work branch: {into} at {}; checked out for a test: {t}",
                git::short(&self.head)
            ),
            None => format!("checked out: {into} at {}", git::short(&self.head)),
        }];
        if let Some(c) = &self.carried {
            out.push(format!(
                "carried since {}: {} commit(s): {} pick(s), {} revert(s), {} merge(s), {} other",
                c.origin,
                c.commits,
                c.picks,
                c.reverts,
                c.merges,
                c.commits.saturating_sub(c.picks + c.reverts + c.merges)
            ));
        }
        out.push(format!(
            "{} toboggan branch(es) waiting, {} retired to the attic{}",
            self.branches.len(),
            self.attic.len(),
            self.free
                .map(|f| format!("; {} free", crate::text::bytes(f)))
                .unwrap_or_default()
        ));
        for r in &self.reports {
            out.push(format!("report: {r}"));
        }
        out
    }

    /// The branch lines, aligned.
    pub fn branch_lines(&self) -> Vec<String> {
        let width = self
            .branches
            .iter()
            .map(|b| b.name.len())
            .max()
            .unwrap_or(0);
        self.branches.iter().map(|b| b.line(width)).collect()
    }

    /// The whole overview as text (`toboggan overview`).
    pub fn render(&self) -> String {
        let mut s = self.header().join("\n");
        s.push_str(&format!(
            "\nnext (keys of the browser's V): {}\n",
            self.next_line()
        ));
        if let Some(u) = &self.undo {
            s.push_str(&format!(
                "undo: `toboggan undo` takes back the merge of {} ({} commit(s), merge {})\n",
                u.branch,
                u.commits,
                git::short(&u.merge)
            ));
        }
        if let Some(f) = self.fetched.as_ref().filter(|f| f.new > 0) {
            s.push_str(&format!("fetched: {} (`toboggan pull`)\n", f.line()));
        }
        if let Some(sec) = &self.secure {
            s.push_str(&format!(
                "secure: {} commit(s) ready, {} (`toboggan secure --stage` makes them a batch)\n",
                sec.ready.len(),
                sec.state()
            ));
        }
        if self.branches.is_empty() {
            s.push_str("\nno toboggan/* branches\n");
        } else {
            s.push('\n');
            for l in self.branch_lines() {
                s.push_str(&l);
                s.push('\n');
            }
        }
        if !self.left_out.is_empty() {
            s.push_str("\nleft out (`toboggan put-back <sha>` takes one in again)\n");
            for e in &self.left_out {
                s.push_str(&format!("{}\n", e.line()));
            }
        }
        if !self.attic.is_empty() {
            s.push_str("\nattic (reclaimable: the run directory of each)\n");
            for a in &self.attic {
                s.push_str(&format!(
                    "{:>6}  {}\n",
                    crate::text::bytes(a.size()),
                    a.ref_name
                ));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attic_names_lose_their_retire_stamp() {
        assert_eq!(
            strip_stamp("squish-20261209-170201-20261209-180000"),
            "squish-20261209-170201"
        );
        assert_eq!(
            strip_stamp("20261209-170201-20261210-010203"),
            "20261209-170201"
        );
        assert_eq!(strip_stamp("plain"), "plain");
        assert_eq!(stamp_of("x-2026120-170201"), "");
    }
}
