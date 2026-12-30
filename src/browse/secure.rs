// The secure worker's work in the browser: its report (`w`) and the CVE commits it has ready.

use super::integrate::Combine;
use super::*;
use crate::secure::{Report, ReportEntry};

/// The secure report as `w` shows it: one part at a time, or all of it.
pub(super) struct SecureView {
    header: String,
    /// The commits ready to be included, when there are any, then the report's sections.
    parts: Vec<(String, Vec<ReportEntry>)>,
    /// Which of `parts` is shown; one past the last is the whole report.
    shown: usize,
    /// The list's filters before the report opened, put back when it closes.
    pub(super) filter: Filter,
    /// Commits of the part shown that the list has not read yet.
    missing: HashSet<String>,
}

impl SecureView {
    /// The part shown, as a report.
    fn report(&self) -> Report {
        Report {
            header: self.header.clone(),
            sections: match self.parts.get(self.shown) {
                Some(p) => vec![p.clone()],
                None => self.parts.clone(),
            },
        }
    }

    fn title(&self) -> String {
        let n = self.parts.len();
        let at = match self.shown {
            i if i < n => format!("part {} of {n}", i + 1),
            _ => "all parts".to_string(),
        };
        format!(" secure report: {at}  (s next part, w closes) ")
    }
}

impl App {
    /// `w`: the secure worker's report, or close what the right pane shows. With the worker's
    /// `report.json` the list shows the commits of one part of the report at a time, to be marked
    /// there, and the report shows each commit's mark; an older worker's `report.txt` alone is shown as text.
    pub(super) fn toggle_secure_report(&mut self) {
        if self.secure_view.is_some() || self.doc.is_some() {
            self.close_doc();
            return;
        }
        if let Some(v) = self.read_secure_view() {
            self.secure_view = Some(v);
            self.show_secure_part();
            return;
        }
        let Ok(path) = crate::secure::dir(&self.cat.repo).map(|d| d.join("report.txt")) else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            self.say(
                "no secure report yet: 'W' starts the background worker (or toboggan -d)",
                false,
            );
            return;
        };
        let (view, _) = style_log(&text);
        self.doc = Some((format!(" secure  {}  (w closes) ", path.display()), view));
        self.vscroll = 0;
        self.hscroll = 0;
        self.focus = Focus::Diff;
    }

    /// The commits the secure worker has secured for this base that are not marked yet.
    pub(super) fn secure_offer(&self) -> Vec<(String, Direction)> {
        let Some(p) = crate::secure::load(&self.cat.repo, &self.cat.base) else {
            return Vec::new();
        };
        // Not offered again once left out (docs/verbs.md L5).
        let left = crate::leave_out::keys(&self.cat.repo).unwrap_or_default();
        p.secured()
            .filter(|i| !self.marks.contains_key(&i.sha))
            .filter(|i| !left.contains(&(i.sha.clone(), i.way)))
            .map(|i| {
                let d = match i.way {
                    crate::secure::Way::Pick => Direction::Pick,
                    crate::secure::Way::Revert => Direction::Revert,
                };
                (i.sha.clone(), d)
            })
            .collect()
    }

    /// The secure report and the stack it is about, `None` when the worker has left neither. The
    /// commits ready to be included come first, as a part of their own.
    fn read_secure_view(&mut self) -> Option<SecureView> {
        let report = crate::secure::load_report(&self.cat.repo);
        let stack = match crate::secure::stack(&self.cat.repo) {
            Ok(s) => s,
            Err(e) => {
                self.say(format!("could not read the secure stack: {e:#}"), true);
                None
            }
        };
        if report.is_none() && stack.is_none() {
            return None;
        }
        let r = report.unwrap_or_default();
        let mut parts = Vec::new();
        if let Some(s) = stack.as_ref().filter(|s| !s.ready.is_empty()) {
            let ready: HashSet<&str> = s.ready.iter().map(|o| o.item.sha.as_str()).collect();
            parts.push((
                format!("READY TO INCLUDE ({})", s.state()),
                s.ready.iter().flat_map(ReportEntry::of).collect(),
            ));
            for (title, mut entries) in r.sections {
                entries.retain(|e| !ready.contains(e.sha.as_str()));
                if !entries.is_empty() {
                    parts.push((title, entries));
                }
            }
        } else {
            parts = r.sections;
        }
        Some(SecureView {
            header: r.header,
            shown: if stack.is_some_and(|s| !s.ready.is_empty()) {
                0
            } else {
                parts.len()
            },
            parts,
            filter: self.filter.clone(),
            missing: HashSet::new(),
        })
    }

    /// `s` in the secure report: its next part, the whole report after the last.
    pub(super) fn next_secure_part(&mut self) {
        if let Some(v) = self.secure_view.as_mut() {
            v.shown = (v.shown + 1) % (v.parts.len() + 1);
            self.show_secure_part();
        }
    }

    /// Show the current part of the secure report: its commits in the list, whatever the filters set
    /// outside the report hide, and its text on the right.
    fn show_secure_part(&mut self) {
        let keep = self.current_index();
        let Some(v) = self.secure_view.as_mut() else {
            return;
        };
        let shas = v.report().shas();
        let loaded: HashSet<&str> = self.cat.rows.iter().map(|r| r.sha.as_str()).collect();
        v.missing = shas
            .iter()
            .filter(|s| !loaded.contains(s.as_str()))
            .cloned()
            .collect();
        self.filter = Filter {
            only: Some(shas),
            ..Filter::default()
        };
        self.refilter(keep);
        self.center();
        self.after_mark_change();
        self.vscroll = 0;
        self.hscroll = 0;
        self.focus = Focus::List;
        self.say(
            "secure report: the list holds the commits of the part shown; 's' next part, 'I' with \
             nothing marked includes everything ready, 'Space' marks single commits, w closes",
            false,
        );
    }

    /// Whether commits of the report part shown are still to be read from the history.
    pub(super) fn secure_rows_due(&self) -> bool {
        self.secure_view
            .as_ref()
            .is_some_and(|v| !v.missing.is_empty())
    }

    /// Read history, a bounded piece at a time, until the list holds every commit of the report part
    /// shown: a commit to revert can be older than what the list has read.
    pub(super) fn pump_secure_rows(&mut self) {
        if !self.secure_rows_due() {
            return;
        }
        let from = self.cat.rows.len();
        let read = self
            .cat
            .load_history(crate::catalog::HISTORY_CHUNK * 4)
            .unwrap_or(0);
        let Some(v) = self.secure_view.as_mut() else {
            return;
        };
        let before = v.missing.len();
        for r in &self.cat.rows[from..] {
            v.missing.remove(&r.sha);
        }
        let found = v.missing.len() < before;
        if read == 0 {
            // Not in the history of the base or of upstream: named in the report alone.
            v.missing.clear();
        }
        if found {
            let keep = self.current_index();
            self.refilter(keep);
        }
    }

    /// Keys on the secure stack's row in the overview; `false` for a key it has no use for.
    pub(super) fn secure_row_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Char('I') => self.include_secure(Combine::Integrate),
            KeyCode::Char('B') => self.include_secure(Combine::Squish),
            KeyCode::Enter => self.open_branch_commits(crate::secure::BRANCH),
            KeyCode::Char('w') => {
                self.overview = None;
                if self.secure_view.is_none() {
                    self.close_doc();
                    self.toggle_secure_report();
                }
            }
            _ => return false,
        }
        true
    }

    /// Make what the worker has ready a batch (`secure::stage`) and integrate (`I`) or squish (`B`)
    /// it with every other batch.
    pub(super) fn include_secure(&mut self, mode: Combine) {
        if self.blocked_by_job(false) {
            self.say("a job is running: wait for it, or stop it, first", true);
            return;
        }
        if mode == Combine::Integrate && self.build_cmd.is_none() {
            self.say(
                "no build command: set BKT_BUILD_CMD or pass --build-cmd",
                true,
            );
            return;
        }
        let (branch, n) = match crate::secure::stage(&self.cat.repo) {
            Ok(x) => x,
            Err(e) => {
                self.say(format!("{e:#}"), true);
                return;
            }
        };
        let from_overview = self.overview.take().is_some();
        if self.secure_view.is_some() {
            self.close_doc();
        }
        match self.start_squish_with(&[], mode) {
            Ok(()) => {
                if from_overview {
                    self.return_to_overview();
                }
                self.say(format!("{n} CVE commit(s) staged as {branch}"), false);
            }
            Err(e) => self.say(
                format!("{n} CVE commit(s) staged as {branch}, but it could not start: {e:#}"),
                true,
            ),
        }
    }

    /// Redraw what shows the marks outside the list: the secure report's mark column.
    pub(super) fn after_mark_change(&mut self) {
        let Some(v) = &self.secure_view else { return };
        let r = v.report();
        let shas = r.shas();
        let marked = shas.iter().filter(|s| self.marks.contains_key(*s)).count();
        let body = r.text_with(|e| {
            match self.marks.get(&e.sha) {
                Some(Direction::Pick) => "[+]",
                Some(Direction::Revert) => "[-]",
                None => "[ ]",
            }
            .to_string()
        });
        let text = format!(
            "marked {marked} of {} commit(s): [+] pick, [-] revert, [ ] not marked\n{body}",
            shas.len()
        );
        let (view, _) = style_log(&text);
        self.doc = Some((v.title(), view));
    }
}
