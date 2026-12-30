// The refresh: after the base moved, the staged picks without a verdict on it are swept again in
// the background, on opening the browser, on a move it follows (`follow_head`), and on `r` in the
// overview.

use super::*;

/// Why the staged picks are being checked.
#[derive(Debug, Clone)]
enum Why {
    /// `r` in the overview.
    Asked,
    /// The base is not the one they were last checked on (`None`: never checked).
    Moved(Option<String>),
}

/// The check's state.
#[derive(Default)]
pub(super) struct Refresh {
    /// A check to start at the next tick.
    due: Option<Why>,
    /// The background read of what is staged (`crate::refresh::staged`), for this base.
    scan: Option<(String, Why, Receiver<Result<crate::refresh::Staged>>)>,
    /// The staged picks found, and the base they were read for.
    found: Option<(String, HashSet<String>)>,
    /// Picks are to be swept once the running job ends.
    waiting: Option<Why>,
    /// The check was asked for: staged picks that failed on this base are swept again too.
    again: bool,
}

/// Whether a verdict says the pick does not go onto its base.
fn failed(status: &crate::results::Status) -> bool {
    use crate::results::Status;
    matches!(
        status,
        Status::Conflict | Status::BuildBreaks | Status::BuildTimeout
    )
}

impl App {
    /// On opening the browser: check the staged picks when the base is not the one they were last
    /// found accurate for.
    pub fn check_base_on_open(&mut self) {
        let was = crate::refresh::checked_base(&self.cat.repo);
        if was.as_deref() != Some(self.cat.base.as_str()) {
            self.refresh.due = Some(Why::Moved(was));
        }
    }

    /// The base moved from `old` under the open browser: check at the next tick.
    pub(super) fn base_moved_from(&mut self, old: String) {
        self.refresh.due = Some(Why::Moved(Some(old)));
    }

    /// `r` in the overview: put the list back on the checked-out branch when the integrated chain
    /// it works on no longer descends from it, then check the staged picks.
    pub(super) fn request_refresh(&mut self) {
        let was = self.current().map(|r| r.sha.clone());
        if let Some(head) = self.chain_left_behind() {
            match self.move_base(&head) {
                Ok(_) => self.after_base_moved(was),
                Err(e) => {
                    self.say(
                        format!("could not move to the checked-out branch: {e:#}"),
                        true,
                    );
                    return;
                }
            }
        }
        self.refresh.due = Some(Why::Asked);
        self.refresh.again = true;
        // The next integrate builds remembered breaks again as well.
        self.retry_known = true;
        self.say(
            "state read again; checking the staged picks, failed ones included...",
            false,
        );
    }

    /// The checked-out commit, when the list works on the integrated chain and the two have parted:
    /// neither descends from the other, as after a reset.
    pub(super) fn chain_left_behind(&self) -> Option<String> {
        let repo = &self.cat.repo;
        let head = crate::work::head(repo).ok()?;
        let base = &self.cat.base;
        let chain =
            crate::git::ref_value(repo, &crate::gate::ns::full(crate::gate::ns::CHAIN)).ok()??;
        let apart = chain == *base
            && !crate::git::is_ancestor(repo, &head, base).ok()?
            && !crate::git::is_ancestor(repo, base, &head).ok()?;
        apart.then_some(head)
    }

    /// The staged picks to sweep: those read for this base that the tree lacks and that have no
    /// verdict on it, or a failed one when the check was asked for (`redo`: whatever their
    /// verdict).
    pub(super) fn staged_set(&self, redo: bool) -> Vec<usize> {
        let Some((base, picks)) = &self.refresh.found else {
            return Vec::new();
        };
        if *base != self.cat.base {
            return Vec::new();
        }
        (0..self.cat.base_index)
            .filter(|&i| {
                let r = &self.cat.rows[i];
                picks.contains(&r.sha)
                    && !r.present()
                    && (redo
                        || r.record.as_ref().is_none_or(|rec| {
                            rec.base != *base || self.refresh.again && failed(&rec.status)
                        }))
            })
            .collect()
    }

    /// Advance the check: start its read, take the result, and start the sweep once no other job
    /// runs.
    pub(super) fn pump_refresh(&mut self) {
        if let Some((_, _, rx)) = &self.refresh.scan {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => self.refresh.scan = None,
                Ok(got) => {
                    if let Some((base, why, _)) = self.refresh.scan.take() {
                        self.refresh_read(base, why, got);
                    }
                }
            }
        }
        if self.job_running() || self.welcome.is_some() {
            return;
        }
        if let Some(why) = self.refresh.waiting.take() {
            self.sweep_staged(why);
        } else if let Some(why) = self.refresh.due.take() {
            let (tx, rx) = mpsc::channel();
            let (repo, base) = (self.cat.repo.clone(), self.cat.base.clone());
            let b = base.clone();
            let every = matches!(why, Why::Asked);
            thread::spawn(move || {
                let _ = tx.send(crate::refresh::staged(&repo, &b, every));
            });
            self.refresh.scan = Some((base, why, rx));
        }
    }

    /// Take the read of what is staged: nothing to sweep settles the base, else the sweep is due.
    fn refresh_read(&mut self, base: String, why: Why, got: Result<crate::refresh::Staged>) {
        if base != self.cat.base {
            self.refresh.due = Some(why);
            return;
        }
        let staged = match got {
            Ok(s) => s,
            Err(e) => {
                self.say(format!("could not read the staged picks: {e:#}"), true);
                return;
            }
        };
        let n = staged.picks.len();
        self.refresh.found = Some((base.clone(), staged.picks.into_iter().collect()));
        if !self.staged_set(false).is_empty() {
            self.refresh.waiting = Some(why);
            return;
        }
        let _ = crate::refresh::set_checked_base(&self.cat.repo, &base);
        let at = crate::git::short(&base);
        if let Why::Asked = why {
            let rest = if staged.reverts + staged.unsourced > 0 {
                format!(
                    "; {} revert(s) and {} commit(s) with no upstream source are tested by 'I' only",
                    staged.reverts, staged.unsourced
                )
            } else {
                String::new()
            };
            self.say(
                if n == 0 {
                    format!("up to date: no staged pick is waiting for a verdict on {at}{rest}")
                } else {
                    format!("up to date: all {n} staged pick(s) have a verdict on {at}{rest}")
                },
                false,
            );
        }
    }

    /// Sweep the staged picks without a verdict on this base, in the background.
    fn sweep_staged(&mut self, why: Why) {
        let n = self.staged_set(false).len();
        if n == 0 {
            // The base moved on, or another sweep settled them meanwhile.
            return;
        }
        let at = crate::git::short(&self.cat.base).to_string();
        let lead = match &why {
            Why::Moved(Some(old)) => format!("base moved {} -> {at}", crate::git::short(old)),
            Why::Moved(None) | Why::Asked => format!("base is {at}"),
        };
        if self.build_cmd.is_none() {
            self.say(
                format!(
                    "{lead}: {n} staged pick(s) have no verdict on it, and there is no build \
                     command to check them with (BKT_BUILD_CMD)"
                ),
                true,
            );
            return;
        }
        if let Err(e) = self
            .join_base_run()
            .and_then(|()| self.start_sweep_with(SweepScope::Staged, self.refresh.again))
        {
            self.say(format!("could not re-check the staged picks: {e:#}"), true);
            return;
        }
        self.refresh.again = false;
        if self.sweep_running() {
            self.say(
                format!(
                    "{lead}: re-checking {n} staged pick(s) against it in the background. 'J' shows \
                     it, 'x' in 'S' stops it"
                ),
                false,
            );
        }
    }

    /// Join the run kept for this base, unless the joined one already holds verdicts on it or none
    /// at all. A run made against another base would be refused by the sweep (`base_moved`).
    fn join_base_run(&mut self) -> Result<()> {
        let base = self.cat.base.clone();
        let fits = self
            .cat
            .rows
            .iter()
            .any(|r| r.record.as_ref().is_some_and(|rec| rec.base == base));
        let empty = self.cat.results_path().is_some_and(|p| !p.exists());
        if fits || empty {
            return Ok(());
        }
        let was = self.current().map(|r| r.sha.clone());
        self.move_base(&base)?;
        self.after_base_moved(was);
        Ok(())
    }

    /// The staged picks that did not go onto this base in the check: conflicts and build breaks.
    fn staged_failures(&self) -> Vec<&Row> {
        self.staged_set(true)
            .into_iter()
            .map(|i| &self.cat.rows[i])
            .filter(|r| {
                r.record
                    .as_ref()
                    .is_some_and(|rec| rec.base == self.cat.base && failed(&rec.status))
            })
            .collect()
    }

    /// The staged sweep ended with every pick classified: settle the base and say what was found.
    pub(super) fn refresh_done(&mut self) -> String {
        let _ = crate::refresh::set_checked_base(&self.cat.repo, &self.cat.base);
        let all = self.staged_set(true).len();
        let bad = self.staged_failures().len();
        let at = crate::git::short(&self.cat.base);
        if bad == 0 {
            format!("staged picks re-checked: all {all} still go onto {at}.  'J' shows the report")
        } else {
            format!(
                "staged picks re-checked: {bad} of {all} do not go onto {at} alone.  'V' names them, \
                 'J' shows the report"
            )
        }
    }

    /// Whether the staged picks are being read (nothing to show yet).
    pub(super) fn refresh_reading(&self) -> bool {
        self.refresh.scan.is_some()
    }

    /// The overview's line on the check: running, waiting, or the picks that failed it.
    pub(super) fn refresh_line(&self) -> Option<String> {
        let at = crate::git::short(&self.cat.base);
        if self.refresh.scan.is_some() || self.refresh.due.is_some() {
            return Some(format!("checking what is staged against {at}..."));
        }
        if self.refresh.waiting.is_some() {
            return Some(format!(
                "staged picks have no verdict on {at}: re-checked once the running job ends"
            ));
        }
        if let Some(j) = self
            .sweep
            .as_ref()
            .filter(|j| j.status.is_none() && matches!(j.scope, Some((SweepScope::Staged, _))))
        {
            let (i, n) = j.progress.unwrap_or((0, self.staged_set(true).len()));
            return Some(format!(
                "re-checking staged picks against {at} in the background, {i}/{n}: best to wait \
                 before 'I' or 'M' ('x' in 'S' stops it)"
            ));
        }
        let bad = self.staged_failures();
        if bad.is_empty() {
            return None;
        }
        let names: Vec<&str> = bad.iter().take(4).map(|r| r.short()).collect();
        let more = if bad.len() > names.len() { ", ..." } else { "" };
        Some(format!(
            "{} staged pick(s) do not go onto {at} alone: {}{more}. 'X' on a conflicting row in the \
             list resolves it; 'I' tries them all together and drops what still fails",
            bad.len(),
            names.join(", ")
        ))
    }
}
