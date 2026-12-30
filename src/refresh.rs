// Whether the staged work still stands on the base the list works on.
//
// A verdict holds only for the base it was made on. When the checked-out branch moves outside the
// tool (a reset, a pull, production commits) the picks waiting on `toboggan/*` batches have no
// verdict for the tree they will be merged into. `staged` names those picks; the browser sweeps
// the ones without a verdict on the present base, on opening it after such a move and on `r` in
// the overview (`browse/refresh.rs`). `checked_base` remembers the base the staged work was last
// found accurate for, so a browser opened on an unmoved base does nothing.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::git::{self, Direction};

/// The staged commits no valid result carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Staged {
    /// Upstream commits staged as picks, each once.
    pub picks: Vec<String>,
    /// Staged reverts. A sweep classifies picks only; an integrate tests these.
    pub reverts: usize,
    /// Commits with no upstream source: fixes written on a batch, or commits of a base the
    /// checked-out branch has since dropped.
    pub unsourced: usize,
}

/// What is staged on the batches and has to be settled against `base`. A batch commit held by the
/// newest built result counts as settled while the checked-out branch is an ancestor of that
/// result: the build that passed it is then still the one a merge would take (docs/verbs.md M1).
/// With `every`, no result settles anything and no dropped commit is approved: all that `base` lacks
/// is returned (`r` in the overview). A commit the user left out is never staged.
pub fn staged(repo: &Path, base: &str, every: bool) -> Result<Staged> {
    use crate::gate::ns;
    let head = crate::work::head(repo)?;
    let valid = match crate::merge::newest_result(repo)? {
        Some((_, tip)) if !every && git::is_ancestor(repo, &head, &tip)? => Some(tip),
        _ => None,
    };
    let approved = crate::merge::approved_drops(repo);
    let left = crate::leave_out::keys(repo)?;
    let mut out = Staged::default();
    let mut seen = std::collections::HashSet::new();
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if !ns::is_batch(&b) {
            continue;
        }
        for c in git::log_unmerged(repo, valid.as_deref().unwrap_or(base), &b)? {
            let key = crate::pending::change_of(&c.body, &c.commit.sha);
            if left.contains(&key)
                || valid.is_some() && approved.contains(&key)
                || !seen.insert(key.clone())
            {
                continue;
            }
            match crate::pending::provenance(&c.body) {
                Some((sha, Direction::Pick)) => out.picks.push(sha),
                Some((_, Direction::Revert)) => out.reverts += 1,
                None => out.unsourced += 1,
            }
        }
    }
    Ok(out)
}

/// `<git-common-dir>/benos-kernel-tool/checked-base`.
fn record_path(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("checked-base"))
}

/// The base the staged work was last found accurate for, if one was recorded.
pub fn checked_base(repo: &Path) -> Option<String> {
    let text = std::fs::read_to_string(record_path(repo).ok()?).ok()?;
    let sha = text.trim();
    (!sha.is_empty()).then(|| sha.to_string())
}

/// Record `base` as the base the staged work is accurate for.
pub fn set_checked_base(repo: &Path, base: &str) -> Result<()> {
    let path = record_path(repo)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    Ok(std::fs::write(path, format!("{base}\n"))?)
}
