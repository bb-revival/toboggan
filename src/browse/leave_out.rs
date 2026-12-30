// The commits of one branch, opened with `Enter` on its row in the overview (`V`): the checked ones
// stay in the stack, the others are left out of it (docs/verbs.md, Leave out). Nothing is written
// until `Enter` applies the choice.

use super::*;

/// What the open commit picker shows.
pub(super) struct BranchCommits {
    branch: String,
    /// Parallel to the picker's items.
    changes: Vec<crate::leave_out::Change>,
    /// Whether each was in the stack when the picker opened.
    before: Vec<bool>,
}

impl App {
    /// `Enter` in the overview: list the commits of `branch` that the work branch lacks, checked
    /// unless they are left out. A result holds none of what was left out before it was built, so
    /// those changes follow its own commits: they are put back from there as well as from the batch.
    pub(super) fn open_branch_commits(&mut self, branch: &str) {
        let repo = &self.cat.repo;
        let read = crate::leave_out::commits(repo, branch)
            .and_then(|c| crate::leave_out::load(repo).map(|l| (c, l)));
        let (mut changes, left) = match read {
            Ok(x) => x,
            Err(e) => {
                self.say(format!("could not read {branch}: {e:#}"), true);
                return;
            }
        };
        let mut before: Vec<bool> = changes
            .iter()
            .map(|c| !left.iter().any(|e| e.key == c.key))
            .collect();
        if !crate::gate::ns::is_batch(branch) {
            for e in left {
                if !changes.iter().any(|c| c.key == e.key) {
                    changes.push(crate::leave_out::Change {
                        sha: e.key.0.clone(),
                        key: e.key,
                        subject: e.subject,
                    });
                    before.push(false);
                }
            }
        }
        if changes.is_empty() {
            self.say(
                format!("{branch} has no commit the work branch lacks"),
                true,
            );
            return;
        }
        let items: Vec<String> = changes
            .iter()
            .map(|c| {
                format!(
                    "{:<6} {} {}",
                    crate::leave_out::word(c.key.1),
                    crate::git::short(&c.key.0),
                    c.subject
                )
            })
            .collect();
        self.status.clear();
        self.picker = Some(Picker {
            // A commit is also found by its sha on the branch.
            haystack: changes.iter().map(|c| c.sha.clone()).collect(),
            kind: PickerKind::Commits,
            filtered: (0..items.len()).collect(),
            items,
            checked: before.clone(),
            cursor: 0,
            query: String::new(),
            typing: false,
            title: None,
        });
        self.commits = Some(BranchCommits {
            branch: branch.to_string(),
            changes,
            before,
        });
    }

    /// Keys of the commit picker: j/k move, Space leaves out or puts back, `/` searches (Enter ends
    /// the typing, Esc clears the search), Enter applies, Esc closes without a change.
    pub(super) fn commits_key(&mut self, key: KeyEvent) -> Outcome {
        let (Some(p), true) = (self.picker.as_mut(), self.commits.is_some()) else {
            self.picker = None;
            return Outcome::Continue;
        };
        let last = p.filtered.len().saturating_sub(1);
        if p.typing {
            match key.code {
                KeyCode::Esc => {
                    p.typing = false;
                    p.query.clear();
                    p.refilter();
                }
                KeyCode::Enter => p.typing = false,
                KeyCode::Backspace => {
                    p.query.pop();
                    p.refilter();
                }
                KeyCode::Char(ch) => {
                    p.query.push(ch);
                    p.refilter();
                }
                _ => {}
            }
            return Outcome::Continue;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => p.cursor = (p.cursor + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => p.cursor = p.cursor.saturating_sub(1),
            KeyCode::PageDown => p.cursor = (p.cursor + 10).min(last),
            KeyCode::PageUp => p.cursor = p.cursor.saturating_sub(10),
            KeyCode::Char('g') => p.cursor = 0,
            KeyCode::Char('G') => p.cursor = last,
            KeyCode::Char('/') => p.typing = true,
            KeyCode::Char(' ') => {
                if let Some(&i) = p.filtered.get(p.cursor) {
                    p.checked[i] = !p.checked[i];
                    p.cursor = (p.cursor + 1).min(last);
                }
            }
            KeyCode::Esc => {
                self.picker = None;
                self.commits = None;
            }
            KeyCode::Enter => {
                let checked = p.checked.clone();
                self.picker = None;
                if let Some(c) = self.commits.take() {
                    self.apply_branch_commits(&c, &checked);
                }
            }
            _ => {}
        }
        Outcome::Continue
    }

    /// Write what the picker changed and read the overview again.
    fn apply_branch_commits(&mut self, c: &BranchCommits, checked: &[bool]) {
        let repo = self.cat.repo.clone();
        let turned = |to: bool| -> Vec<crate::leave_out::Change> {
            c.changes
                .iter()
                .zip(c.before.iter().zip(checked))
                .filter(|(_, (&was, &now))| was != now && now == to)
                .map(|(c, _)| c.clone())
                .collect()
        };
        let (back, out) = (turned(true), turned(false));
        if back.is_empty() && out.is_empty() {
            self.say("nothing changed", false);
            return;
        }
        let keys: Vec<crate::leave_out::Key> = back.iter().map(|c| c.key.clone()).collect();
        let done = crate::reopen::allow(&repo, &keys)
            .and_then(|_| crate::leave_out::put_back(&repo, &keys))
            .and_then(|_| crate::leave_out::leave_out(&repo, &out));
        self.open_overview();
        match done {
            Ok(_) => {
                let mut what = Vec::new();
                if !out.is_empty() {
                    what.push(format!("{} commit(s) left out", out.len()));
                }
                if !back.is_empty() {
                    what.push(format!("{} put back", back.len()));
                }
                self.say(
                    format!(
                        "{}. No branch was changed: 'I' on the result row builds everything again \
                         that way",
                        what.join(", ")
                    ),
                    false,
                );
            }
            Err(e) => self.say(format!("could not change what is left out: {e:#}"), true),
        }
    }

    /// The commit picker's title: the branch, how many are left out, the search and the keys.
    pub(super) fn commits_title(&self, p: &Picker) -> String {
        let Some(c) = &self.commits else {
            return String::new();
        };
        let out = p.checked.iter().filter(|&&c| !c).count();
        let head = format!("{}: {out} of {} left out", c.branch, p.items.len());
        if p.typing {
            return format!(" {head}  /{}_  (Enter keep, Esc clear) ", p.query);
        }
        let search = if p.query.is_empty() {
            "/ search".to_string()
        } else {
            format!("/{}", p.query)
        };
        format!(" {head}  (Space leave out / put back, {search}, Enter apply, Esc cancel) ")
    }
}
