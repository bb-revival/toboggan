// Taking the secure stack into the user's work: which of the commits the worker secured are not in
// it yet, and the batch that brings them in.
//
// Staging points a batch branch (`toboggan/secure-<stamp>`) at the stack's tip and does nothing
// else. Squish, integrate, merge and leave-out then treat it as any other batch (docs/verbs.md,
// Secure), and the worker goes on with its own branch.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{bail, Result};

use super::{other_bases, Outcome, Verdict, BRANCH};
use crate::gate::{self, ns};
use crate::git::{self, Direction};

/// The stack on the worker's branch, against the user's work.
#[derive(Debug, Clone)]
pub struct Stack {
    /// The base it was built on, and its tip.
    pub base: String,
    pub tip: String,
    /// The commits secured, in stack order, that neither the work branch, the newest built result
    /// nor a live batch carries, and that were neither left out nor dropped by the newest integrate.
    pub ready: Vec<Outcome>,
    /// All commits secured.
    pub secured: usize,
    /// The next integrate starts from another commit than the one the stack was built on.
    pub older: bool,
}

impl Stack {
    /// Each ready commit's source and direction, in stack order.
    pub fn marks(&self) -> Vec<(Option<String>, Direction)> {
        self.ready
            .iter()
            .map(|o| (Some(o.item.sha.clone()), o.item.way))
            .collect()
    }

    /// Where the stack stands, in a few words.
    pub fn state(&self) -> String {
        let n = self.ready.len();
        if n == 0 {
            return format!(
                "nothing new: all {} are staged, in or left out",
                self.secured
            );
        }
        let on = if self.older {
            format!("built on an older base ({})", git::short(&self.base))
        } else {
            "built on this base".to_string()
        };
        match self.secured - n {
            0 => format!("{on}, not staged"),
            m => format!("{on}, not staged ({m} others are staged, in or left out)"),
        }
    }
}

/// The stack on the worker's branch, `None` when there is none or no saved state records it.
pub fn stack(repo: &Path) -> Result<Option<Stack>> {
    let Some(tip) = git::ref_value(repo, &ns::full(BRANCH))? else {
        return Ok(None);
    };
    // The branch keeps the last stack built, which can be an earlier base's.
    let Some(p) = other_bases(repo, "").into_iter().find(|p| p.tip == tip) else {
        return Ok(None);
    };
    let head = crate::work::head(repo)?;
    let mut held = crate::merge::settled(repo)?;
    let mut carries = |spec: String| -> Result<()> {
        held.extend(
            git::log_range(repo, &spec)?
                .iter()
                .filter_map(|c| crate::pending::provenance(&c.body)),
        );
        Ok(())
    };
    if git::resolve(repo, &p.base).is_ok() {
        carries(format!("{}..{head}", p.base))?;
    }
    if let Some((_, result)) = crate::merge::newest_result(repo)? {
        carries(format!("{head}..{result}"))?;
    }
    for b in git::branches_under(repo, ns::BRANCH_PREFIX)? {
        if ns::is_batch(&b) {
            carries(format!("{head}..{b}"))?;
        }
    }
    // Neither in the work branch as a patch-identical copy.
    let lacks: HashSet<(String, Direction)> = git::log_unmerged(repo, &head, &tip)?
        .iter()
        .map(|c| crate::pending::change_of(&c.body, &c.commit.sha))
        .collect();
    let secured: Vec<Outcome> = p
        .outcomes
        .into_iter()
        .filter(|o| o.verdict == Verdict::Secured)
        .collect();
    let next = git::resolve(repo, &crate::merge::combine_base(repo)?.0)?;
    Ok(Some(Stack {
        older: crate::work::base_of(repo, &next)? != p.base,
        base: p.base,
        tip,
        secured: secured.len(),
        ready: secured
            .into_iter()
            .filter(|o| {
                let key = (o.item.sha.clone(), o.item.way);
                lacks.contains(&key) && !held.contains(&key)
            })
            .collect(),
    }))
}

/// Make the stack a batch. Returns the branch and how many commits it brings.
pub fn stage(repo: &Path) -> Result<(String, usize)> {
    let Some(s) = stack(repo)? else {
        bail!("the secure worker has built nothing yet ('W' starts it, or toboggan -d)");
    };
    if s.ready.is_empty() {
        bail!("{}", s.state());
    }
    // Names are stamped to the second; two stacks can be staged within one.
    let name = loop {
        let stamp = crate::export::stamped_dir(Path::new(""));
        let name = ns::branch(&format!("{}{}", ns::SECURE_LEAF, stamp.to_string_lossy()));
        if git::ref_value(repo, &ns::full(&name))?.is_none() {
            break name;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    gate::create_branch(repo, &name, &s.tip, "stage secure stack")?.ok()?;
    Ok((name, s.ready.len()))
}
