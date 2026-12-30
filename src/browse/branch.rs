// The checked-out branch as the browser shows it, and what happens when the list works on another
// one (docs/verbs.md, Terms).
//
// The list's base decides what counts as in the tree, and with it the advice and the direction of
// every mark. `I`, `B` and `M` work on the checked-out branch. With BKT_BASE naming one branch and
// another checked out, marks judged on the first would be built on the second.

use super::*;

/// How the list's base stands to the work branch.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Stand {
    /// On its newest commit, or on a result built on top of it.
    #[default]
    On,
    /// On an older commit of it.
    Behind,
    /// On a commit it does not hold, and that does not hold it.
    Apart,
}

/// The work branch, as last looked at.
#[derive(Default)]
pub(super) struct OnBranch {
    /// Its name; `None` when HEAD is detached.
    name: Option<String>,
    pub(super) stand: Stand,
    /// What the list works on: a branch at the base, else the base's short id.
    list: String,
    /// The work branch's commit and the base `stand` and `list` were found for.
    of: Option<(String, String)>,
}

impl OnBranch {
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("(detached HEAD)")
    }

    /// The branch for a title, with what the list works on where that is something else.
    pub(super) fn title(&self) -> String {
        match self.stand {
            Stand::On => self.name().to_string(),
            Stand::Behind | Stand::Apart => format!("{} (list on {})", self.name(), self.list),
        }
    }
}

impl App {
    /// Look at the work branch again. Its name is read each time, the rest only when its commit or
    /// the base has changed.
    pub(super) fn look_at_branch(&mut self) {
        let repo = &self.cat.repo;
        self.on_branch.name = crate::work::branch(repo);
        let Ok(head) = crate::work::head(repo) else {
            return;
        };
        let base = self.cat.base.clone();
        let of = Some((head.clone(), base.clone()));
        if self.on_branch.of == of {
            return;
        }
        let holds = |a: &str, b: &str| crate::git::is_ancestor(repo, a, b).unwrap_or(false);
        let newest = crate::work::base_of(repo, &head).unwrap_or_else(|_| head.clone());
        self.on_branch.stand = if newest == base || holds(&newest, &base) {
            Stand::On
        } else if holds(&base, &head) {
            Stand::Behind
        } else {
            Stand::Apart
        };
        let at = format!("--points-at={base}");
        self.on_branch.list =
            crate::git::for_each_ref(repo, "%(refname:short)", &[at.as_str(), "refs/heads/"])
                .unwrap_or_default()
                .into_iter()
                .find(|b| !crate::gate::ns::is_tool_ref(&crate::gate::ns::full(b)))
                .unwrap_or_else(|| crate::git::short(&base).to_string());
        self.on_branch.of = of;
    }

    /// Say on opening that the list works on another branch than the one checked out.
    pub(super) fn note_other_branch(&mut self) {
        self.look_at_branch();
        if self.on_branch.stand == Stand::Apart {
            self.say(
                format!(
                    "{} is checked out, the list works on {} (--base / BKT_BASE): 'I' offers to \
                     move it",
                    self.on_branch.name(),
                    self.on_branch.list
                ),
                true,
            );
        }
    }

    /// Whether `I` has to wait: the list works on a branch that is not the one it would build on.
    /// The question whether to move the list is then on the screen.
    pub(super) fn ask_other_branch(&mut self) -> bool {
        self.look_at_branch();
        if self.on_branch.stand != Stand::Apart {
            return false;
        }
        self.confirm_other_branch = true;
        self.say(
            format!(
                "'I' builds on {}, the branch checked out, but the list and its marks are for {}. \
                 'y' moves the list to {}, any other key leaves it",
                self.on_branch.name(),
                self.on_branch.list,
                self.on_branch.name()
            ),
            true,
        );
        true
    }

    /// The answer to `ask_other_branch`. Nothing is built: the marks are to be looked at again on
    /// the new base first.
    pub(super) fn answer_other_branch(&mut self, yes: bool) {
        self.confirm_other_branch = false;
        if !yes {
            self.say("nothing integrated: the list stays where it is", false);
            return;
        }
        let repo = &self.cat.repo;
        let head = crate::work::head(repo).and_then(|h| crate::work::base_of(repo, &h));
        let old = self.cat.base.clone();
        let was = self.current().map(|r| r.sha.clone());
        match head.and_then(|h| self.move_base(&h)) {
            Ok(name) => {
                self.after_base_moved(was);
                self.base_moved_from(old);
                let dropped = self.drop_settled_marks(&[], false);
                self.look_at_branch();
                let waiting = self.live_batches();
                let mut text = format!("the list is on {} now (run {name})", self.on_branch.name());
                if dropped > 0 {
                    text += &format!("; {dropped} mark(s) no longer apply and were cleared");
                }
                if waiting > 0 {
                    text += &format!(
                        "; 'I' also takes the {waiting} toboggan/* branch(es) in 'V', where 'D' \
                         sets aside those made for another branch"
                    );
                }
                self.say(text, false);
            }
            Err(e) => self.say(format!("could not move the list: {e:#}"), true),
        }
    }

    /// The batches and results an `I` would combine.
    fn live_batches(&self) -> usize {
        use crate::gate::ns;
        crate::git::branches_under(&self.cat.repo, ns::BRANCH_PREFIX)
            .unwrap_or_default()
            .iter()
            .filter(|b| ns::is_batch(b) || ns::is_result(b))
            .count()
    }
}
