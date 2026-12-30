// The open browser's part in a restart on a new version (`crate::restart`): when it may happen, and
// what is carried over.

use super::*;
use crate::restart::{Browser, Resume};

/// How long the sweep that ran before the restart is waited for: it stops its build, reads its
/// inputs and checks out its base before it can be followed.
const SWEEP_RETURNS: Duration = Duration::from_secs(300);

impl App {
    /// Whether nothing would be lost by closing the browser now: the list is in front, with no
    /// question, line of input, window or job of the browser's own open. A sweep and the secure
    /// worker run on their own and do not count.
    pub(super) fn restart_ready(&self) -> bool {
        self.focus == Focus::List
            && self.job.is_none()
            && self.pending.is_none()
            && self.input.is_none()
            && self.picker.is_none()
            && self.overview.is_none()
            && self.doc.is_none()
            && self.secure_view.is_none()
            && self.welcome.is_none()
            && self.next_sweep.is_none()
            && self.confirm_merge.is_none()
            && self.confirm_sweep.is_none()
            && !self.legend
            && !self.confirm_quit_bg
            && !self.confirm_secure_offer
            && !self.confirm_other_branch
            && !self.retry_known
            && crate::restart::fits(&self.resume_state())
    }

    /// What the restarted browser takes over.
    pub(super) fn resume_state(&self) -> Resume {
        let marks = self.marks.iter().map(|(s, d)| (s.clone(), *d)).collect();
        let sweep = self.sweep.as_ref().and_then(|j| j.child.as_ref());
        Resume {
            browser: Some(Browser {
                marks,
                cursor: self.current_index().map(|i| self.cat.rows[i].sha.clone()),
                worker: self.bg_enabled,
                sweep: self.sweep.as_ref().is_some_and(|j| j.status.is_none()),
                children: self
                    .bg_child
                    .iter()
                    .chain(sweep)
                    .map(std::process::Child::id)
                    .collect(),
            }),
            ..Resume::default()
        }
    }

    /// Put back what the browser had before it restarted.
    pub(super) fn restore_state(&mut self, before: &Browser) {
        crate::restart::adopt(&before.children);
        let marks = before.marks.iter().map(|(s, d)| (s.clone(), Some(*d)));
        self.set_marks(marks.collect());
        // The marks were made before; `U` starts with the next change.
        self.mark_undo.clear();
        self.bg_enabled = before.worker;
        self.adopt_until = before.sweep.then(|| Instant::now() + SWEEP_RETURNS);
        let row = before.cursor.as_ref();
        if let Some(i) = row.and_then(|s| self.cat.rows.iter().position(|r| r.sha == *s)) {
            self.select_catalog_index(i);
        }
        self.say("restarted on the new version", false);
    }
}
