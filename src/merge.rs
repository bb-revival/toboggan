// Merge a tested side branch into the checked-out branch with a real merge commit (`git merge --no-ff`),
// keeping every merged commit with its own author, date and message.
//
// The merge commit itself carries the identity and date of whoever runs it. Its message names the
// branch and lists every commit merged, one per line as `<short sha> <subject>` (the subject
// abbreviated per `text::subject_line`), each followed by an indented link to the commit's source
// write-up when one is known (`provenance_link`). Forgejo also renders each short sha as a link to
// the commit in the repository.
//
// The repository write goes through `gate::merge_into_head`, which refuses a detached HEAD and an
// operation in progress, computes the merge from commits alone (the work tree has no say in it),
// carries uncommitted edits across, and changes nothing when the merge conflicts. Nothing is
// pushed; the merge is undone by `undo` until the user pushes it or commits on top.

use anyhow::{bail, Result};
use std::collections::HashSet;
use std::path::Path;

use crate::gate::{self, ns};
use crate::git;

/// The result of a merge.
#[derive(Debug, Clone)]
pub struct Merged {
    /// The branch merged into (the checked-out branch).
    pub into: String,
    /// The merge commit.
    pub head: String,
    /// Commits the merge brought in (`old HEAD..branch`, merges excluded).
    pub commits: usize,
    /// Whether the merged tree is one no build has passed (merged with `allow_untested`).
    pub untested: bool,
    /// Branches retired to the attic after the merge, because the checked-out branch now holds
    /// them (docs/verbs.md M4).
    pub retired: Vec<String>,
    /// What became of the user's own changes in the work tree.
    pub carried: gate::Carried,
}

impl Merged {
    /// One line on them for the user, `None` when there were none.
    pub fn carried_note(&self) -> Option<String> {
        carried_note(&self.carried)
    }
}

/// One line on what became of the user's own changes in the checkout, `None` when there were none.
pub fn carried_note(c: &gate::Carried) -> Option<String> {
    let few = |paths: &[String]| {
        let shown: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
        let more = if paths.len() > 5 { ", ..." } else { "" };
        format!("{}{more}", shown.join(", "))
    };
    let mut said = Vec::new();
    match &c.edits {
        gate::Edits::None => {}
        gate::Edits::Kept(n) => said.push(format!("{n} uncommitted edit(s) kept on top")),
        gate::Edits::SetAside { stash, paths } => said.push(format!(
            "uncommitted edits to {} clash with the changed files and were set aside as stash \
             \"{stash}\" (git stash pop brings them back)",
            few(paths)
        )),
    }
    if let Some(a) = &c.aside {
        said.push(format!(
            "{} was not tracked and the branch has a file of that name now: yours is kept in {}",
            few(&a.paths),
            a.dir.display()
        ));
    }
    (!said.is_empty()).then(|| said.join("; "))
}

/// The checked-out branch's short name, or an error when HEAD is detached.
pub fn current_branch(repo: &Path) -> Result<String> {
    match git::current_branch(repo)? {
        Some(b) => Ok(b),
        None => bail!("HEAD is detached; check out the branch to merge into first"),
    }
}

/// Why the repository cannot take a merge now, if it cannot (`gate::merge_blocker`).
pub fn blocker(repo: &Path) -> Result<Option<String>> {
    gate::merge_blocker(repo)
}

/// The web link to where `message`'s change was written up: its first `Link:` trailer (a mailing
/// list post, for upstream commits), else the upstream commit it was cherry-picked from
/// (`config::upstream_url`). `None` when neither is present.
pub fn provenance_link(message: &str) -> Option<String> {
    for line in message.lines() {
        if let Some(url) = line.trim().strip_prefix("Link:") {
            let url = url.trim();
            if url.starts_with("http") {
                return Some(url.to_string());
            }
        }
    }
    // The last recorded pick is the one toboggan appended: the upstream (ACK) commit itself.
    let sha = crate::annotate::from_message(message)
        .upstream_shas
        .into_iter()
        .last()?;
    Some(crate::config::upstream_url(&sha))
}

/// The merge commit message for bringing `commits` (oldest first) from `branch` into `into`.
pub fn merge_message(branch: &str, into: &str, commits: &[git::RangeCommit]) -> String {
    let mut m = format!("Merge {branch} into {into}\n\n");
    m.push_str(&format!(
        "{} commit{} merged:\n\n",
        commits.len(),
        if commits.len() == 1 { "" } else { "s" }
    ));
    for c in commits {
        m.push_str(&format!(
            "{} {}\n",
            git::short(&c.commit.sha),
            crate::text::subject_line(&c.commit.subject)
        ));
        if let Some(link) = provenance_link(&c.body) {
            m.push_str(&format!("    {link}\n"));
        }
    }
    m
}

/// Whether merging `branch` into `head` yields a tree a build has passed: a squish or integrate
/// run built its tip, and `head` is an ancestor of it, so the merge commit's tree is the tip's.
pub fn tested(repo: &Path, branch: &str, head: &str) -> Result<bool> {
    let tip = git::resolve(repo, branch)?;
    Ok(crate::squish::was_built(repo, &tip) && git::is_ancestor(repo, head, &tip)?)
}

/// Merge `branch` into the checked-out branch as a merge commit (`gate::merge_into_head`), then
/// retire what the checked-out branch now holds (`retire_merged`). A merge whose tree no build has
/// passed is refused unless `allow_untested` (docs/verbs.md M5).
pub fn merge(repo: &Path, branch: &str, allow_untested: bool) -> Result<Merged> {
    if let Some(why) = blocker(repo)? {
        bail!("not merging {branch}: {why}");
    }
    let into = current_branch(repo)?;
    let tip = git::resolve(repo, branch)?;
    let before = git::head(repo)?;
    if git::is_ancestor(repo, &tip, &before)? {
        bail!("{branch} is already merged into {into}");
    }
    let left = crate::leave_out::held_by(repo, &tip)?;
    if !left.is_empty() {
        let names: Vec<String> = left
            .iter()
            .take(5)
            .map(|c| format!("{} {}", git::short(&c.sha), c.subject))
            .collect();
        bail!(
            "not merging {branch}: it still holds {} commit(s) left out of the stack ({}{}). \
             Integrate again to build without them, or put them back",
            left.len(),
            names.join("; "),
            if left.len() > names.len() {
                "; ..."
            } else {
                ""
            }
        );
    }
    let untested = !tested(repo, branch, &before)?;
    if untested && !allow_untested {
        bail!(
            "not merging {branch}: no build has passed the tree the merge would make ({into} is \
             not an ancestor of a built {branch}); integrate first, or merge with --untested to \
             take it as it is"
        );
    }
    let mut commits = git::log_range(repo, &format!("{before}..{tip}"))?;
    commits.reverse();
    let message = merge_message(branch, &into, &commits);
    let done = gate::merge_into_head(repo, branch, &message)?;
    let retired = retire_merged(repo)?;
    Ok(Merged {
        into,
        head: done.head,
        commits: commits.len(),
        untested,
        retired,
        carried: done.carried,
    })
}

/// The changes the newest integrate pass dropped (breaks and conflicts), by the commit each
/// carries and its direction (`pending::change_of`): approved state, so a branch whose only
/// commits missing from the checked-out branch are these counts as merged. A dropped revert of a
/// commit approves only the revert, never a pick of the same commit. A record from before the
/// direction was kept counts as a revert when its subject is one.
pub fn approved_drops(repo: &Path) -> HashSet<(String, git::Direction)> {
    use crate::integrate::Outcome as O;
    let Ok(dir) = crate::integrate::browser_dir(repo) else {
        return HashSet::new();
    };
    crate::integrate::load_records(&dir)
        .into_iter()
        .filter(|r| matches!(r.outcome, O::Breaks | O::Conflict))
        .map(|r| {
            let dir = r
                .direction
                .unwrap_or(if r.subject.starts_with("Revert \"") {
                    git::Direction::Revert
                } else {
                    git::Direction::Pick
                });
            (r.source.unwrap_or(r.commit), dir)
        })
        .collect()
}

/// The changes a branch may lack and still count as merged or integrated: what the newest integrate
/// dropped (`approved_drops`) and what the user left out (`leave_out`).
pub fn settled(repo: &Path) -> Result<HashSet<(String, git::Direction)>> {
    let mut out = approved_drops(repo);
    out.extend(crate::leave_out::keys(repo)?);
    Ok(out)
}

/// The batches and results the work branch already holds though no merge of the tool's retired
/// them (a merge made with plain git, a branch fast-forwarded): every commit of the branch is in
/// it, as itself or a patch-identical copy. A batch with a commit the work branch lacks is never
/// among them, whatever the newest integrate dropped. Checked-out branches are left out, since
/// they cannot be retired. In name order.
pub fn held(repo: &Path) -> Result<Vec<String>> {
    let head = crate::work::head(repo)?;
    let checked_out = git::checked_out_branches(repo)?;
    let mut out = Vec::new();
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if (ns::is_batch(&b) || ns::is_result(&b))
            && !checked_out.contains(&ns::full(&b))
            && git::log_unmerged(repo, &head, &b)?.is_empty()
        {
            out.push(b);
        }
    }
    Ok(out)
}

/// How `M` would merge now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// This built result holds every batch: merged as it is (docs/verbs.md M1).
    Result(String),
    /// Batches, or a result the work branch does not descend into, are integrated strictly first
    /// (M2).
    Integrate,
}

/// What there is to merge into the work branch, `None` when nothing is: no live batch has a
/// commit it lacks and no built result is ahead of it.
pub fn way(repo: &Path) -> Result<Option<Way>> {
    if let Some(r) = ready_result(repo)? {
        return Ok(Some(Way::Result(r)));
    }
    let head = crate::work::head(repo)?;
    let left = crate::leave_out::keys(repo)?;
    // Whether `rev` has a commit to bring in besides those left out.
    let brings = |rev: &str| -> Result<bool> {
        Ok(git::log_unmerged(repo, &head, rev)?
            .iter()
            .any(|c| !left.contains(&crate::pending::change_of(&c.body, &c.commit.sha))))
    };
    if let Some((_, tip)) = newest_result(repo)? {
        if !git::is_ancestor(repo, &tip, &head)? && (left.is_empty() || brings(&tip)?) {
            return Ok(Some(Way::Integrate));
        }
    }
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if ns::is_batch(&b) && brings(&b)? {
            return Ok(Some(Way::Integrate));
        }
    }
    Ok(None)
}

/// Retire `branches` to the attic through the gate. Returns those retired; a refused one is left.
pub fn retire(repo: &Path, branches: &[String]) -> Result<Vec<String>> {
    let stamp = crate::export::stamped_dir(Path::new(""))
        .to_string_lossy()
        .into_owned();
    let mut retired = Vec::new();
    for b in branches {
        if let gate::Outcome::Applied { .. } = gate::retire_branch(repo, b, &stamp)? {
            retired.push(b.clone());
        }
    }
    Ok(retired)
}

/// The result `M` merges without building again (docs/verbs.md M1): the newest built one, when it
/// holds every live batch (approved drops and left-out commits aside), holds nothing left out, and
/// descends from the checked-out branch.
pub fn ready_result(repo: &Path) -> Result<Option<String>> {
    let head = crate::work::head(repo)?;
    let Some((branch, tip)) = newest_result(repo)? else {
        return Ok(None);
    };
    let ready = tip != head
        && git::is_ancestor(repo, &head, &tip)?
        && crate::leave_out::held_by(repo, &tip)?.is_empty()
        && unintegrated(repo, &tip)? == 0;
    Ok(ready.then_some(branch))
}

/// Retire to the attic every batch and result the checked-out branch holds: each commit of it is
/// in HEAD (as itself or a patch-identical copy), was dropped by the newest integrate or was left out
/// by the user; a batch left out whole stays live. The chain, the preview and checked-out branches are left alone. Returns the branches retired.
pub fn retire_merged(repo: &Path) -> Result<Vec<String>> {
    let head = crate::work::head(repo)?;
    let left_out = crate::leave_out::keys(repo)?;
    let approved = settled(repo)?;
    let stamp = crate::export::stamped_dir(Path::new(""))
        .to_string_lossy()
        .into_owned();
    let mut retired = Vec::new();
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if !(ns::is_batch(&b) || ns::is_result(&b)) {
            continue;
        }
        let left = git::log_unmerged(repo, &head, &b)?;
        let held = left
            .iter()
            .all(|c| approved.contains(&crate::pending::change_of(&c.body, &c.commit.sha)));
        // A batch left out whole was not merged: it stays live, to be put back.
        let untouched = !left.is_empty()
            && left
                .iter()
                .all(|c| left_out.contains(&crate::pending::change_of(&c.body, &c.commit.sha)))
            && git::log_range(repo, &format!("{head}..{b}"))?.len() == left.len();
        if !held || untouched {
            continue;
        }
        if let gate::Outcome::Applied { .. } = gate::retire_branch(repo, &b, &stamp)? {
            retired.push(b);
        }
    }
    Ok(retired)
}

/// A merge of the tool's that can be taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undoable {
    /// The work branch, and the merge commit at its tip.
    pub into: String,
    pub merge: String,
    /// The branch the merge brought in, and the commits it did (merges excluded).
    pub branch: String,
    pub commits: usize,
}

/// The last merge, when it can be undone: the work branch's newest commit is a merge the tool made
/// (`merge_message`) and no remote-tracking branch holds it.
pub fn undoable(repo: &Path) -> Result<Option<Undoable>> {
    let Some(into) = crate::work::branch(repo) else {
        return Ok(None);
    };
    let merge = crate::work::head(repo)?;
    let parents = git::parents(repo, &merge)?;
    if parents.len() != 2 || !git::remotes_with(repo, &merge)?.is_empty() {
        return Ok(None);
    }
    let subject = git::describe(repo, &merge)?.subject;
    let Some(branch) = subject
        .strip_prefix("Merge ")
        .and_then(|s| s.split_once(" into "))
        .map(|(b, _)| b.to_string())
        .filter(|b| b.starts_with(ns::BRANCH_PREFIX))
    else {
        return Ok(None);
    };
    let commits = git::log_range(repo, &format!("{}..{merge}", parents[0]))?.len();
    Ok(Some(Undoable {
        into,
        merge,
        branch,
        commits,
    }))
}

/// What an undo did.
#[derive(Debug, Clone)]
pub struct Undone {
    pub was: Undoable,
    /// The commit the work branch is back on.
    pub head: String,
    /// Branches brought back from the attic.
    pub restored: Vec<String>,
    pub carried: gate::Carried,
}

/// Take the last merge back (docs/verbs.md M6): the work branch returns to the commit before it
/// and the branches the merge retired are live again, so `M` can be run once the bad ones are
/// dropped.
pub fn undo(repo: &Path) -> Result<Undone> {
    let Some(was) = undoable(repo)? else {
        bail!(
            "no merge to undo: the newest commit of {} is not an unpushed toboggan merge. To take \
             out commits merged earlier, mark them for revert in the list, integrate and merge",
            crate::work::label(repo)
        );
    };
    // The merge retired the branch it merged and the batches it held. Of several attic copies of a
    // branch the newest is the one, and one the earlier commit holds too was retired before.
    let approved = settled(repo)?;
    let parents = git::parents(repo, &was.merge)?;
    let (before, brought) = (parents[0].clone(), parents[1].clone());
    let mut back: Vec<crate::overview::Attic> = Vec::new();
    for a in crate::overview::attic(repo).into_iter().rev() {
        if back.iter().any(|b| b.branch == a.branch) {
            continue;
        }
        let merged = a.branch == was.branch && a.tip == brought;
        let batch = ns::is_batch(&a.branch) && {
            let lacked = git::log_unmerged(repo, &before, &a.tip)?;
            let still = git::log_unmerged(repo, &was.merge, &a.tip)?;
            still.len() < lacked.len()
                && still
                    .iter()
                    .all(|c| approved.contains(&crate::pending::change_of(&c.body, &c.commit.sha)))
        };
        if merged || batch {
            back.push(a);
        }
    }
    let done = gate::undo_head_merge(repo, &was.merge)?;
    let restored = restore(repo, &back)?;
    Ok(Undone {
        was,
        head: done.head,
        restored,
        carried: done.carried,
    })
}

/// Bring `entries` back from the attic as live branches. Returns the branches restored; an entry
/// whose branch name is live again already is left in the attic.
pub fn restore(repo: &Path, entries: &[crate::overview::Attic]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for a in entries {
        if let gate::Outcome::Applied { .. } =
            gate::restore_branch(repo, &a.branch, &a.ref_name, &a.tip)?
        {
            out.push(a.branch.clone());
        }
    }
    Ok(out)
}

/// Retire the result `branch` as bad: it goes to the attic and, when the integrated chain stands on
/// it, the chain returns to the work branch, so the next combine starts from there and takes every
/// batch again. Any other branch is only retired.
pub fn discard(repo: &Path, branch: &str) -> Result<gate::Outcome> {
    let tip = git::resolve(repo, &ns::full(branch))?;
    let stamp = crate::export::stamped_dir(Path::new(""))
        .to_string_lossy()
        .into_owned();
    let out = gate::retire_branch(repo, branch, &stamp)?;
    let chain = ns::full(CHAIN);
    if ns::is_result(branch)
        && matches!(
            out,
            gate::Outcome::Applied { .. } | gate::Outcome::NothingToDo
        )
        && git::ref_value(repo, &chain)?.as_deref() == Some(tip.as_str())
    {
        let head = crate::work::head(repo)?;
        gate::move_tool_ref(repo, &chain, &head, Some(&tip), "result discarded")?.ok()?;
    }
    Ok(out)
}

/// The newest integrate result a build has passed: a live `toboggan/squish-<stamp>` branch
/// (not the preview) whose tip a squish run built, newest by commit date; as (branch, tip).
pub fn newest_result(repo: &Path) -> Result<Option<(String, String)>> {
    let mut best: Option<(i64, String, String)> = None;
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if !ns::is_result(&b) {
            continue;
        }
        let tip = git::resolve(repo, &b)?;
        if !crate::squish::was_built(repo, &tip) {
            continue;
        }
        let date = git::git_out(repo, &["log", "-n1", "--format=%ct", &tip])?
            .trim()
            .parse::<i64>()
            .unwrap_or(0);
        if best.as_ref().is_none_or(|(d, _, _)| date > *d) {
            best = Some((date, b, tip));
        }
    }
    Ok(best.map(|(_, b, t)| (b, t)))
}

/// Where the combine steps (squish, integrate, a merge's integrate) start: the newest built result
/// when the checked-out branch is an ancestor of it (integrate advanced the base there,
/// docs/verbs.md I3), else the checked-out branch, with that result as an extra first layer when
/// the checked-out branch does not hold it (the work branch moved since) or a commit of it was left
/// out, which only a replay takes out of it (L2). As (base, extra layer).
pub fn combine_base(repo: &Path) -> Result<(String, Option<String>)> {
    let head = crate::work::head(repo)?;
    let Some((branch, tip)) = newest_result(repo)? else {
        return Ok((crate::work::rev(repo), None));
    };
    if git::is_ancestor(repo, &head, &tip)? && crate::leave_out::held_by(repo, &tip)?.is_empty() {
        Ok((branch, None))
    } else if git::is_ancestor(repo, &tip, &head)? {
        Ok((crate::work::rev(repo), None))
    } else {
        Ok((crate::work::rev(repo), Some(branch)))
    }
}

/// Batch commits the result at `tip` does not hold, but the newest integrate's approved drops and
/// what the user left out: what a merge would have to integrate first (docs/verbs.md M1, M2).
pub fn unintegrated(repo: &Path, tip: &str) -> Result<usize> {
    let approved = settled(repo)?;
    let mut n = 0;
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if !ns::is_batch(&b) {
            continue;
        }
        n += git::log_unmerged(repo, tip, &b)?
            .iter()
            .filter(|c| !approved.contains(&crate::pending::change_of(&c.body, &c.commit.sha)))
            .count();
    }
    Ok(n)
}

/// The run name for verdicts against `base` (`base-<first 12 hex>`): a moved base wants a fresh run.
pub fn run_name_for(base: &str) -> String {
    format!("base-{}", git::short(base))
}

/// The branch that records the integrated chain (`gate::ns::CHAIN`): each `K` (keep working) after
/// a green integrate moves it to the integrated head, so it holds every batch integrated so far,
/// stacked in order, and nothing that was not integrated.
pub const CHAIN: &str = ns::CHAIN;

/// The chain head, when the chain branch exists and is strictly ahead of `base` (that is, `base` is
/// an ancestor of it and not the same commit). A chain that `base` already contains, or that does
/// not descend from it, is not returned.
pub fn chain_head(repo: &Path, base: &str) -> Result<Option<String>> {
    let Ok(tip) = git::resolve(repo, &ns::full(CHAIN)) else {
        return Ok(None);
    };
    let base = git::resolve(repo, base)?;
    if tip != base && git::is_ancestor(repo, &base, &tip)? {
        Ok(Some(tip))
    } else {
        Ok(None)
    }
}

/// Move the chain branch to `sha`, creating it when absent.
pub fn set_chain(repo: &Path, sha: &str) -> Result<()> {
    gate::place_branch(repo, CHAIN, sha, "keep working")?.ok()?;
    Ok(())
}

/// The state of the chain against the checked-out branch: its tip and the commits it holds that
/// HEAD does not (merges excluded), or `None` when there is no chain branch.
pub fn chain_pending(repo: &Path) -> Result<Option<(String, usize)>> {
    let Ok(tip) = git::resolve(repo, &ns::full(CHAIN)) else {
        return Ok(None);
    };
    let head = crate::work::head(repo)?;
    let n = git::log_range(repo, &format!("{head}..{tip}"))?.len();
    Ok(Some((tip, n)))
}
