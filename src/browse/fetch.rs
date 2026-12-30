// The browser's fetch of the upstream branch (`crate::fetch`): in the background on opening and
// after each interval, and the list's move onto the new commits, whoever fetched them.

use super::*;
use crate::fetch::Fetched;

/// How often the browser looks whether a fetch is due and whether the upstream moved.
const LOOK: Duration = Duration::from_secs(10);

/// The fetch's state.
#[derive(Default)]
pub(super) struct Fetch {
    /// How often to fetch; zero (a browser built by a test) never fetches or follows.
    every: Duration,
    /// A fetch under way: the upstream's name, and its result when it ends.
    running: Option<(String, Receiver<std::result::Result<Fetched, String>>)>,
    /// When the upstream was last looked at.
    looked: Option<Instant>,
}

impl App {
    /// Fetch the upstream branch every `every` while the browser is open, the first time at once
    /// when the last fetch is that long ago.
    pub fn fetch_every(&mut self, every: Duration) {
        self.fetch.every = every;
    }

    /// Whether the upstream is being fetched.
    pub(super) fn fetch_running(&self) -> bool {
        self.fetch.running.is_some()
    }

    /// Advance the fetch: take its result, start the next one, and follow the upstream.
    pub(super) fn pump_fetch(&mut self) {
        if let Some((name, rx)) = &self.fetch.running {
            let got = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => None,
                Ok(got) => Some((name.clone(), got)),
            };
            self.fetch.running = None;
            self.fetch.looked = None;
            if let Some((name, Err(e))) = got {
                self.say(
                    format!("{name} was not fetched, the list shows it as it was: {e}"),
                    true,
                );
            }
        }
        if self.fetch.every.is_zero() || self.fetch.looked.is_some_and(|t| t.elapsed() < LOOK) {
            return;
        }
        self.fetch.looked = Some(Instant::now());
        let name = self.cat.upstream_name.clone();
        let repo = self.cat.repo.clone();
        if crate::fetch::due(&repo, &name, self.fetch.every) {
            let (tx, rx) = mpsc::channel();
            let n = name.clone();
            thread::spawn(move || {
                let _ = tx.send(crate::fetch::refresh(&repo, &n, &|| false));
            });
            self.fetch.running = Some((name, rx));
            return;
        }
        self.follow_upstream();
    }

    /// Show the upstream's new commits when its branch moved since the list was read: fetched here,
    /// by the worker or by hand. The cursor and the marks stay. The list waits until it is in front
    /// with nothing open and no job of the browser's own running.
    fn follow_upstream(&mut self) {
        if !self.restart_ready() {
            return;
        }
        let name = self.cat.upstream_name.clone();
        let Ok((_, tip)) = crate::git::resolve_upstream(&self.cat.repo, &name) else {
            return;
        };
        if tip == self.cat.upstream {
            return;
        }
        let was = self.current().map(|r| r.sha.clone());
        let known: HashSet<String> = self.cat.rows[..self.cat.base_index]
            .iter()
            .map(|r| r.sha.clone())
            .collect();
        if let Err(e) = self.cat.set_upstream(&name) {
            self.say(format!("{name}: {e:#}"), true);
            return;
        }
        self.skipped = self.cat.skipped_notable();
        let upstream = &self.cat.rows[..self.cat.base_index];
        let new = upstream.iter().filter(|r| !known.contains(&r.sha)).count();
        let keep = was
            .and_then(|sha| self.cat.rows.iter().position(|r| r.sha == sha))
            .unwrap_or(self.cat.base_index);
        // Only a branch rewritten on the server takes marked commits away.
        let dropped = self.drop_settled_marks(&[], true);
        self.refilter(Some(keep));
        let gone = if dropped > 0 {
            format!("; {dropped} mark(s) no longer apply and were cleared")
        } else {
            String::new()
        };
        self.say(format!("{name}: {new} new commit(s) fetched{gone}"), false);
    }
}
