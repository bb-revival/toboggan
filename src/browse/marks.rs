// Marks: which commits the next export, integrate or squish picks or reverts, and the keys that set
// them.

use super::*;

impl App {
    /// Mark the selected commit and step on in the direction the cursor last moved (`mark_step`).
    /// Without a forced direction (Space) the commit is marked for the change it does not have
    /// yet: a commit not in the tree as a pick, a commit in
    /// the tree as a revert. A commit already marked keeps its mark, so holding Space over a
    /// stretch that holds marks extends the selection without inverting it; `u` unmarks the
    /// selected commit and `U` takes back the last change, where a run of Space presses (key
    /// repeat, `SPACE_RUN` apart at most) counts as one change. A forced direction (`r`) re-marks
    /// a commit marked the other way.
    pub(super) fn mark_current(&mut self, force: Option<Direction>) {
        let Some(r) = self.current() else { return };
        let sha = r.sha.clone();
        let present = r.present();
        let idx = self.current_index();
        // Reverting an import removes the tree it brought in, so Space leaves it alone; `r` still
        // marks it.
        if force.is_none() && present && r.whole && !self.marks.contains_key(&sha) {
            self.say("brings code in whole: not a commit to revert", false);
            self.step(self.mark_step);
            return;
        }
        // Neither does Space take a CVE's fix out of the tree (docs/verbs.md R1).
        let holds = idx.filter(|_| force.is_none() && !self.marks.contains_key(&sha));
        let holds = holds.map_or(Vec::new(), |i| self.cat.reopened_by_revert(i));
        if !holds.is_empty() {
            self.say(
                format!(
                    "in the tree, and {}: not marked",
                    crate::reopen::why(Direction::Revert, &holds)
                ),
                false,
            );
            self.step(self.mark_step);
            return;
        }
        // Whether this press continues a run of Space presses whose marks are the newest change.
        let joins = force.is_none()
            && self.space_run.is_some_and(|(at, depth)| {
                at.elapsed() <= SPACE_RUN && depth == self.mark_undo.len()
            });
        let dir = match force {
            Some(d) => d,
            None if self.marks.contains_key(&sha) => {
                if joins || self.space_run.is_none() {
                    self.space_run = Some((Instant::now(), self.mark_undo.len()));
                }
                self.step(self.mark_step);
                return;
            }
            None if present => Direction::Revert,
            None => Direction::Pick,
        };
        if force == Some(Direction::Revert) {
            self.may_reopen.insert(sha.clone());
        }
        if self.set_marks(vec![(sha, Some(dir))]) > 0 {
            if joins && self.mark_undo.len() >= 2 {
                let last = self.mark_undo.pop().unwrap_or_default();
                if let Some(run) = self.mark_undo.last_mut() {
                    run.extend(last);
                }
            }
            if idx.and_then(|i| self.cat.resolve_relevance(i)) == Some(false) {
                self.say(
                    "marked, but it touches no file this build compiles (no effect on the device)",
                    true,
                );
            } else if let Some(warning) = idx
                .filter(|_| dir == Direction::Revert)
                .and_then(|i| self.revert_warning(i))
            {
                self.say(warning, true);
            } else if dir == Direction::Revert {
                self.say("marked to REVERT: it is in the tree and comes out", false);
            }
        }
        self.space_run = force
            .is_none()
            .then(|| (Instant::now(), self.mark_undo.len()));
        self.step(self.mark_step);
    }

    /// What speaks against the revert just marked for row `idx`, if anything does.
    fn revert_warning(&self, idx: usize) -> Option<String> {
        let reopened = self.cat.reopened_by_revert(idx);
        if !reopened.is_empty() {
            return Some(format!(
                "marked to REVERT, but it holds the fix for {}: open again without it.  'u' unmarks",
                reopened.join(", ")
            ));
        }
        let files = self.cat.revert_conflict(&self.cat.rows[idx].sha)?;
        Some(format!(
            "marked to REVERT, but the last try conflicted in {}.  'u' unmarks",
            files.join(", ")
        ))
    }

    /// `u`: unmark the selected commit and step on the way the cursor last moved.
    pub(super) fn unmark_current(&mut self) {
        let Some(sha) = self.current().map(|r| r.sha.clone()) else {
            return;
        };
        self.set_marks(vec![(sha, None)]);
        self.step(self.mark_step);
    }

    /// Apply `changes` (each commit and its new mark, `None` to unmark) to the mark set as one
    /// change `U` can undo; returns how many marks actually changed. Every key that edits the
    /// marks goes through here.
    pub(super) fn set_marks(&mut self, changes: Vec<(String, Option<Direction>)>) -> usize {
        let mut undo = Vec::new();
        for (sha, dir) in changes {
            let before = self.marks.get(&sha).copied();
            if before == dir {
                continue;
            }
            match dir {
                Some(d) => self.marks.insert(sha.clone(), d),
                None => self.marks.remove(&sha),
            };
            undo.push((sha, before));
        }
        let n = undo.len();
        if n > 0 {
            self.mark_undo.push(undo);
            self.after_mark_change();
        }
        n
    }

    /// After a base move: take off the marks of `batch` (integrated, or dropped and reported) and
    /// those whose direction no longer fits the commit (a pick now in the tree, a revert of a
    /// change no longer there); the rest stay. With `onward` (the new base descends from the old) a
    /// change is only gone when a revert took it out: that the tree carries an upstream commit under
    /// another sha was known from the old base's sweep and survey, which the new one does not have
    /// yet. A commit without a row is one
    /// of the history not read yet: a revert of it stands, a pick of it is in the tree. Returns how
    /// many of the marks outside `batch` were taken off.
    pub(super) fn drop_settled_marks(&mut self, batch: &[String], onward: bool) -> usize {
        for sha in batch {
            self.marks.remove(sha);
        }
        let rows: HashMap<&str, (bool, bool)> = self
            .cat
            .rows
            .iter()
            .map(|r| {
                let gone = r.in_tree == Some(false);
                (r.sha.as_str(), (r.present(), gone))
            })
            .collect();
        let before = self.marks.len();
        self.marks.retain(|sha, dir| {
            let (present, gone) = rows.get(sha.as_str()).copied().unwrap_or((true, false));
            match dir {
                Direction::Pick => !present,
                Direction::Revert => present || onward && !gone,
            }
        });
        self.after_mark_change();
        before - self.marks.len()
    }

    /// `U`: undo the last mark change (one run of Space presses, one `r` or `u`, or an accepted
    /// secure offer), and put the cursor on the first commit it concerned.
    pub(super) fn undo_marks(&mut self) {
        let Some(undo) = self.mark_undo.pop() else {
            self.say("no mark change to undo", false);
            return;
        };
        let n = undo.len();
        let first = undo.first().map(|(sha, _)| sha.clone());
        for (sha, before) in undo {
            match before {
                Some(d) => self.marks.insert(sha, d),
                None => self.marks.remove(&sha),
            };
        }
        self.after_mark_change();
        if let Some(i) = first.and_then(|sha| self.cat.rows.iter().position(|r| r.sha == sha)) {
            self.land_on(i, String::new());
        }
        self.say(
            format!("undid {n} mark change(s); {} marked", self.marks.len()),
            false,
        );
    }

    /// The marked commits.
    pub fn marks(&self) -> &HashMap<String, Direction> {
        &self.marks
    }
}
