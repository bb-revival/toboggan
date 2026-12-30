// The work branch: the user's branch that batches are combined onto and merged into
// (docs/verbs.md, Terms).
//
// It is the checked-out branch, except while one of the tool's own branches is checked out: a
// preview or a result built and booted outside the tool. Such a checkout is a test, not a move of
// the work branch. The work branch is then the user's branch HEAD was last on, read from HEAD's
// reflog, so nothing the preview holds counts as merged and the list's base stays where it was.

use std::path::Path;

use anyhow::Result;

use crate::gate::ns;
use crate::git;

/// The tool's branch that is checked out, `None` when HEAD is on a branch of the user's or
/// detached.
pub fn testing(repo: &Path) -> Option<String> {
    git::current_branch(repo)
        .ok()
        .flatten()
        .filter(|b| ns::is_tool_ref(&ns::full(b)))
}

/// The work branch's short name. `None` when HEAD is detached, or when a tool branch is checked
/// out and the reflog names no branch of the user's that still exists.
pub fn branch(repo: &Path) -> Option<String> {
    if testing(repo).is_none() {
        return git::current_branch(repo).ok().flatten();
    }
    git::left_branches(repo).into_iter().find(|b| {
        let full = ns::full(b);
        !ns::is_tool_ref(&full) && git::ref_value(repo, &full).ok().flatten().is_some()
    })
}

/// The revision that names the work branch: `HEAD` while it is checked out (or cannot be told),
/// its full ref name while a tool branch is.
pub fn rev(repo: &Path) -> String {
    match testing(repo).and_then(|_| branch(repo)) {
        Some(b) => ns::full(&b),
        None => "HEAD".to_string(),
    }
}

/// The work branch's commit.
pub fn head(repo: &Path) -> Result<String> {
    git::resolve(repo, &rev(repo))
}

/// The base the tool works on when `sha` is the tip: `sha`, or, when it is a merge that adds nothing
/// to the branch it brought in, that branch's newest commit (docs/verbs.md, Terms). Such a merge
/// (every `M` makes one) has the same tree as that parent and holds no commit of its own, so what
/// was built and swept on the parent stands; taken as a base of its own it would start every
/// verdict over. A merge that joins two sides with commits of their own is its own base.
pub fn base_of(repo: &Path, sha: &str) -> Result<String> {
    let mut at = sha.to_string();
    'merge: loop {
        let parents = git::parents(repo, &at)?;
        if parents.len() != 2 {
            return Ok(at);
        }
        let tree = git::tree(repo, &at)?;
        for (p, other) in [(&parents[1], &parents[0]), (&parents[0], &parents[1])] {
            if git::tree(repo, p)? == tree && git::is_ancestor(repo, other, p)? {
                at = p.clone();
                continue 'merge;
            }
        }
        return Ok(at);
    }
}

/// `name` as the base to work on: `resolve`, then `base_of`.
pub fn resolve_base(repo: &Path, name: &str) -> Result<String> {
    base_of(repo, &resolve(repo, name)?)
}

/// `name` as a commit, `HEAD` meaning the work branch.
pub fn resolve(repo: &Path, name: &str) -> Result<String> {
    if name == "HEAD" {
        head(repo)
    } else {
        git::resolve(repo, name)
    }
}

/// The work branch's name for a message.
pub fn label(repo: &Path) -> String {
    branch(repo).unwrap_or_else(|| "(detached HEAD)".to_string())
}
