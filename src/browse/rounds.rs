// The batches of one `I`: every marked commit goes through integrate, at most `config::batch()` at a
// time, from the base outwards. Each batch is exported on the base the one before it built, so the
// next starts once that result is the base; the sweep of the new base waits for the last.

use super::integrate::Combine;
use super::*;

/// What is left of the marks `I` was pressed on, and what became of the rest.
pub(super) struct Rounds {
    /// Marks not exported yet. One unmarked meanwhile is passed over.
    left: HashSet<String>,
    /// The marks at the start, and the batches they make.
    total: usize,
    of: usize,
    /// The batch being integrated, from 1.
    n: usize,
    /// Every batch builds remembered breaks again (`App::retry_known`).
    retry: bool,
    /// Whether an integrate was started for any batch.
    ran: bool,
    /// The result the base moved onto last, and whether its build stands in for the baseline.
    moved: Option<(String, bool)>,
    /// One line per batch: how it ended.
    lines: Vec<String>,
    /// Commits left out of a batch branch, which stay marked.
    conflicts: Vec<String>,
    empty_reverts: Vec<String>,
    reopens: Vec<String>,
    /// The same, a line each for the report.
    kept: Vec<String>,
    /// Picks the base turned out to hold.
    settled: usize,
}

impl App {
    /// `I`: integrate the marks, a batch at a time (docs/verbs.md I7).
    pub(super) fn start_integrate(&mut self) -> Result<()> {
        let left: HashSet<String> = self.marks.keys().cloned().collect();
        self.rounds = Some(Rounds {
            total: left.len(),
            of: left.len().div_ceil(crate::config::batch()),
            left,
            n: 0,
            retry: self.retry_known,
            ran: false,
            moved: None,
            lines: Vec::new(),
            conflicts: Vec::new(),
            empty_reverts: Vec::new(),
            reopens: Vec::new(),
            kept: Vec::new(),
            settled: 0,
        });
        self.next_round()
    }

    /// Whether the next batch is about to start.
    pub(super) fn round_due(&self) -> bool {
        self.pending == Some(Pending::NextRound)
    }

    /// Start the next batch after the next draw, when marks of this `I` are left. Returns whether
    /// it will.
    pub(super) fn queue_round(&mut self) -> bool {
        let Some(r) = &self.rounds else { return false };
        if !r.left.iter().any(|s| self.marks.contains_key(s)) {
            return false;
        }
        let msg = format!(
            "{}.  Batch {} of {} next...",
            r.lines.last().cloned().unwrap_or_default(),
            r.n + 1,
            r.of
        );
        self.pending = Some(Pending::NextRound);
        self.say(msg, false);
        true
    }

    /// Export the next batch as a side branch and replay every pending `toboggan/*` batch, that one
    /// included, onto the newest result with `squish --continue`. A commit that does not apply to
    /// the base is not on the branch: it stays marked and is named in the report. A batch that
    /// leaves nothing to integrate is passed over.
    pub(super) fn next_round(&mut self) -> Result<()> {
        let Some(mut r) = self.rounds.take() else {
            return Ok(());
        };
        loop {
            let chosen: Vec<(String, Direction)> = self
                .marks_in_order()
                .into_iter()
                .filter(|(s, _)| r.left.contains(s))
                .take(crate::config::batch())
                .collect();
            if chosen.is_empty() {
                self.end_rounds(r);
                return Ok(());
            }
            r.n += 1;
            for (sha, _) in &chosen {
                r.left.remove(sha);
            }
            let mut batch: Vec<String> = chosen.iter().map(|(s, _)| s.clone()).collect();
            let e = match self.export_marks(false, chosen) {
                Err(e) if e.is::<export::Stopped>() => {
                    r.left.extend(batch);
                    let n = r.n;
                    self.rounds = Some(r);
                    let left = self.drop_rounds();
                    self.say(
                        format!("integrate stopped: batch {n} was not made.{left}"),
                        false,
                    );
                    return Ok(());
                }
                e => e?,
            };
            r.settled += self.record_export(&e, false);
            for s in &e.steps {
                let why = match &s.outcome {
                    export::Outcome::Conflict(files) => {
                        r.conflicts
                            .push(format!("{} ({})", s.short, files.join(", ")));
                        format!("conflicts: {}", files.join(", "))
                    }
                    // A revert that changed nothing is not "on the base": the tree holds no copy of
                    // the change in the form reversed.
                    export::Outcome::Empty if s.item.direction == Direction::Revert => {
                        r.empty_reverts.push(s.short.clone());
                        "reverting it changes nothing on this base".to_string()
                    }
                    export::Outcome::Reopens(cves) => {
                        r.reopens.push(s.short.clone());
                        let how = match s.item.direction {
                            Direction::Revert => "'r' reverts it all the same",
                            Direction::Pick => "`toboggan export --reopen` picks it all the same",
                        };
                        format!("{}; {how}", crate::reopen::why(s.item.direction, cves))
                    }
                    _ => continue,
                };
                let way = match s.item.direction {
                    Direction::Pick => "pick",
                    Direction::Revert => "revert",
                };
                r.kept
                    .push(format!("  {way} {} {}  ({why})", s.short, s.subject));
                batch.retain(|b| *b != s.item.sha);
            }
            if e.branch.is_none() {
                r.lines.push(format!("batch {}: nothing applied", r.n));
                continue;
            }
            self.retry_known = r.retry;
            self.start_squish_with(&[], Combine::Integrate)?;
            r.ran = true;
            let on_branch = e.written();
            let more = r.left.len();
            if let Some(job) = self.job.as_mut() {
                job.batch = batch;
            }
            if r.of > 1 {
                let then = match more {
                    0 => "the last of them".to_string(),
                    m => format!("{m} more follow by themselves"),
                };
                self.say(
                    format!(
                        "batch {} of {}: integrating {on_branch} of the {} marks, from the base \
                         outwards (reverts back to the oldest, then picks); {then}.  'Esc' stops it",
                        r.n, r.of, r.total
                    ),
                    false,
                );
            }
            self.rounds = Some(r);
            return Ok(());
        }
    }

    /// Note how the batch's integrate ended.
    pub(super) fn round_ended(&mut self, verdict: &str) {
        if let Some(r) = self.rounds.as_mut() {
            r.lines.push(format!("batch {}: {verdict}", r.n));
        }
    }

    /// Note the result the base moved onto.
    pub(super) fn round_moved(&mut self, target: &str, reused: bool) {
        if let Some(r) = self.rounds.as_mut() {
            r.moved = Some((target.to_string(), reused));
        }
    }

    /// Give up the batches left, whose marks stay. Returns a note on them for the status line.
    pub(super) fn drop_rounds(&mut self) -> String {
        if self.round_due() {
            self.pending = None;
        }
        let Some(r) = self.rounds.take() else {
            return String::new();
        };
        self.report_rounds(&r);
        let n = r
            .left
            .iter()
            .filter(|s| self.marks.contains_key(*s))
            .count();
        if n > 0 {
            format!("  {n} mark(s) of this 'I' were not reached; 'I' goes on with them")
        } else {
            String::new()
        }
    }

    /// End the batches when an earlier one moved the base; `false` when none did.
    pub(super) fn finish_moved_rounds(&mut self) -> bool {
        match self.rounds.take_if(|r| r.moved.is_some()) {
            Some(r) => {
                self.end_rounds(r);
                true
            }
            None => false,
        }
    }

    /// The last batch is through: report, and carry on with the sweep the batches held back.
    fn end_rounds(&mut self, r: Rounds) {
        if !r.ran {
            self.nothing_to_integrate(&r);
            return;
        }
        let note = self.report_rounds(&r);
        let last = r.lines.last().cloned().unwrap_or_default();
        let lead = format!("{last}{note}");
        match r.moved {
            Some((target, reused)) => self.sweep_on(&target, &lead, reused),
            None => self.say(lead, true),
        }
    }

    /// The end of the batches of a run whose last one was just integrated: its note for the status
    /// line.
    pub(super) fn close_rounds(&mut self) -> String {
        match self.rounds.take() {
            Some(r) => self.report_rounds(&r),
            None => String::new(),
        }
    }

    /// Add what became of the marks to the report on screen and to the archive (`O`), when there is
    /// more to say than the integrate's own report does. Returns the note for the status line.
    fn report_rounds(&mut self, r: &Rounds) -> String {
        if r.of < 2 && r.kept.is_empty() {
            return String::new();
        }
        let mut text = vec![
            String::new(),
            format!("marks: {} in {} batch(es)", r.total, r.n),
        ];
        text.extend(r.lines.iter().map(|l| format!("  {l}")));
        let not_reached = r
            .left
            .iter()
            .filter(|s| self.marks.contains_key(*s))
            .count();
        if not_reached > 0 {
            text.push(format!("not reached, still marked: {not_reached}"));
        }
        let mut note = format!("  ({} marks, {} batch(es)", r.total, r.n);
        if !r.kept.is_empty() {
            text.push(format!(
                "did not apply to the base, still marked ({}):",
                r.kept.len()
            ));
            text.extend(r.kept.iter().cloned());
            note.push_str(&format!(
                "; {} did not apply and stay marked, named in the report",
                r.kept.len()
            ));
        }
        note.push(')');
        if let Some(job) = &self.job {
            lock(&job.output).extend(text.iter().cloned());
        }
        let _ = crate::archive::keep(
            &self.cat.repo,
            "integrate",
            &text[1],
            &(text[1..].join("\n") + "\n"),
        );
        note
    }

    /// No batch had anything to integrate: say why.
    fn nothing_to_integrate(&mut self, r: &Rounds) {
        let (settled, conflicts) = (r.settled, r.conflicts.join("; "));
        if !r.reopens.is_empty() {
            let text = r.kept.join("\n") + "\n";
            let _ = crate::archive::keep(&self.cat.repo, "integrate", "not made", &text);
            self.say(
                format!(
                    "nothing to integrate: {} would open a CVE again; still marked, 'O' has the \
                     reasons and how to do it all the same",
                    r.reopens.join(", ")
                ),
                true,
            );
            return;
        }
        if !r.empty_reverts.is_empty() {
            let mut picks = String::new();
            if settled > 0 {
                picks = format!("; {settled} pick(s) already on the base, recorded and unmarked");
            }
            if !conflicts.is_empty() {
                picks.push_str(&format!("; conflicts with the base: {conflicts}"));
            }
            self.say(
                format!(
                    "nothing to integrate: reverting {} changes nothing on this base (the tree \
                     does not hold that change as written; check h for its copy in the tree){picks}",
                    r.empty_reverts.join(", ")
                ),
                true,
            );
        } else if conflicts.is_empty() {
            self.say(
                format!(
                    "nothing to integrate: all {settled} marked commit(s) are already on the base; \
                     recorded as on tree and unmarked"
                ),
                false,
            );
        } else {
            self.say(
                format!(
                    "nothing to integrate: conflicts with the base: {conflicts}; recorded, \
                     'Space' unmarks"
                ),
                true,
            );
        }
    }
}
