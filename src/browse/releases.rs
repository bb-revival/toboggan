// Point releases in the overview (`V`): the row that names the next one, the list `Enter` opens on
// it, and the move onto the release chosen there (docs/verbs.md, Point release).

use super::*;
use crate::release::{Given, Merged, Past, Release, Releases, Wish};

/// What a line of the list asks for.
#[derive(Debug, Clone)]
pub(super) enum Request {
    /// Merge the release of this version; `afresh` where a merge with picks by hand is kept.
    Merge { version: String, afresh: bool },
    /// Decide again what was picked by hand in this merge.
    Again(Past),
}

/// What the row shows, and the scan behind it.
#[derive(Default)]
pub(super) struct ReleaseView {
    /// The work branch's commit, the upstream's tip and whether CVE records were loaded: what the
    /// scan is for.
    key: Option<(String, String, bool)>,
    scan: Option<Receiver<std::result::Result<Releases, String>>>,
    pub(super) found: Option<std::result::Result<Releases, String>>,
    /// The release merge whose picks the first line of the open list decides again.
    past: Option<Past>,
}

impl ReleaseView {
    /// The commit the list was made for.
    fn work(&self) -> String {
        match &self.found {
            Some(Ok(r)) => r.work.clone(),
            _ => String::new(),
        }
    }

    /// Whether the row belongs in the overview: not for a tree without a kernel version.
    pub(super) fn shown(&self) -> bool {
        self.scan.is_some() || self.found.is_some()
    }

    /// The row's text.
    pub(super) fn line(&self) -> String {
        match &self.found {
            None => "looking at the releases above this tree…".to_string(),
            Some(Err(e)) => format!("could not look at the releases: {e}"),
            Some(Ok(r)) => match (r.list.first(), r.list.last()) {
                (Some(next), Some(last)) => {
                    let more = match r.list.len() {
                        1 => String::new(),
                        n => format!(" · {n} releases up to {}", last.version),
                    };
                    format!(
                        "code at {} · next {}: {}{more}",
                        r.from_version,
                        next.version,
                        next.line()
                    )
                }
                _ => format!("code at {}: the upstream has none above it", r.from_version),
            },
        }
    }
}

impl App {
    /// Look at the releases above the work branch in the background, once for each work branch
    /// commit and upstream tip.
    pub(super) fn scan_releases(&mut self) {
        let repo = self.cat.repo.clone();
        let Ok(work) = crate::work::head(&repo) else {
            return;
        };
        let upstream = self.cat.upstream.clone();
        let key = Some((work.clone(), upstream.clone(), self.cat.has_cves()));
        if self.releases.key == key {
            return;
        }
        let series = |rev: &str| crate::code_check::version_at(&repo, rev).ok().map(|v| v.0);
        let same = series(&work).is_some_and(|s| series(&upstream) == Some(s));
        self.releases = ReleaseView {
            key,
            ..ReleaseView::default()
        };
        if !same {
            return;
        }
        let index = self.cat.cve_index().cloned();
        let compiled = self.cat.compiled().cloned();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let r = crate::release::list(
                &repo,
                &work,
                &upstream,
                Given {
                    cves: index.as_ref(),
                    compiled: compiled.as_ref(),
                },
            );
            let _ = tx.send(r.map_err(|e| format!("{e:#}")));
        });
        self.releases.scan = Some(rx);
    }

    /// Take the scan's result when it arrives.
    pub(super) fn pump_releases(&mut self) {
        let Some(rx) = &self.releases.scan else {
            return;
        };
        match rx.try_recv() {
            Ok(r) => self.releases.found = Some(r),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.releases.found = Some(Err("the scan ended without a result".to_string()));
            }
        }
        self.releases.scan = None;
    }

    /// `Enter` on the row: the releases above the tree.
    pub(super) fn open_releases(&mut self) {
        let Some(Ok(r)) = &self.releases.found else {
            self.say(self.releases.line(), false);
            return;
        };
        let past = crate::release::past(&self.cat.repo, &r.work).unwrap_or_default();
        if r.list.is_empty() && past.is_none() {
            self.say(self.releases.line(), false);
            return;
        }
        let redo = past.iter().map(|p| {
            format!(
                "{:<9} is in: decide again what was picked by hand in {} file(s)",
                p.version,
                p.files.len()
            )
        });
        let above = r.list.iter().map(|one| {
            let ready = crate::release::ready(&self.cat.repo, &r.work, one);
            let made = match ready {
                Ok(Some(_)) => "  [merged, to be built]",
                _ => "",
            };
            format!("{:<9} {}{made}", one.version, one.line())
        });
        let items: Vec<String> = redo.chain(above).collect();
        let title = format!(
            " Point releases above {}  (j/k move, Enter move onto it, Esc close) ",
            r.from_version
        );
        self.releases.past = past;
        self.picker = Some(Picker {
            haystack: vec![String::new(); items.len()],
            kind: PickerKind::Releases,
            filtered: (0..items.len()).collect(),
            checked: vec![false; items.len()],
            items,
            cursor: 0,
            query: String::new(),
            typing: false,
            title: Some(title),
        });
    }

    /// The question that comes before what line `i` of the list does; `None`, with the reason shown,
    /// when it cannot go ahead.
    pub(super) fn plan_release(&mut self, i: usize) -> Option<(Request, String)> {
        let redo = self.releases.past.clone();
        let above = i.checked_sub(usize::from(redo.is_some()));
        let one: Option<Release> = match (&self.releases.found, above) {
            (Some(Ok(r)), Some(i)) => Some(r.list.get(i)?.clone()),
            (Some(Ok(_)), None) => None,
            _ => return None,
        };
        if self.blocked_by_job(true) {
            self.say(
                "a job is running: wait for it, or stop it ('x' in 'S' stops a sweep), first",
                true,
            );
            return None;
        }
        if self.build_cmd.is_none() {
            self.say(
                "a release is checked by building it: set BKT_BUILD_CMD or pass --build-cmd",
                true,
            );
            return None;
        }
        let Some(into) = crate::work::branch(&self.cat.repo) else {
            self.say("no work branch: HEAD is detached", true);
            return None;
        };
        let Some(one) = one else {
            let past = redo?;
            let question = format!(
                "Check what was picked by hand in the merge of {}, decide again what looks wrong \
                 (or all of it), build that and move {into} onto it if it builds? y / n",
                past.version
            );
            return Some((Request::Again(past), question));
        };
        let kept = crate::release::ready(&self.cat.repo, &self.releases.work(), &one);
        let kept = kept.ok().flatten().and_then(|name| {
            let past = crate::release::past(&self.cat.repo, &name).ok()??;
            (past.version == one.version).then_some(past)
        });
        if let Some(past) = kept {
            let question = format!(
                "{} was merged onto this commit before, with picks by hand in {} file(s). y merges it \
                 anew and asks for them again, k keeps that merge; either is built before {into} \
                 moves. y / k / n",
                one.version,
                past.files.len()
            );
            let request = Request::Merge {
                version: one.version,
                afresh: true,
            };
            return Some((request, question));
        }
        let first = match one.conflicts.len() {
            0 => String::new(),
            n => format!(" ({n} file(s) to decide on the resolve screen)"),
        };
        let back = match one.reverts.len() {
            0 => String::new(),
            _ => format!(
                ", take back in what this tree reverted and the release builds on: {}",
                one.reverted()
            ),
        };
        let question = format!(
            "Merge {}{first}{back}, build it, then everything integrated and staged on top, and move \
             {into} and the base onto it if it builds? y / n",
            one.version
        );
        let request = Request::Merge {
            version: one.version,
            afresh: false,
        };
        Some((request, question))
    }

    /// The release `y` asked to merge, taken once. The merge needs the terminal for the resolve
    /// screen.
    pub fn take_release_request(&mut self) -> Option<(Releases, Release, bool)> {
        let Some(Request::Merge { version, afresh }) = &self.release_request else {
            return None;
        };
        let (version, afresh) = (version.clone(), *afresh);
        self.release_request = None;
        let Some(Ok(r)) = &self.releases.found else {
            return None;
        };
        let one = r.find(&version).ok()?.clone();
        Some((r.clone(), one, afresh))
    }

    /// The release merge `y` asked to decide again, taken once. Needs the terminal as well.
    pub fn take_again_request(&mut self) -> Option<Past> {
        match self.release_request.take() {
            Some(Request::Again(p)) => Some(p),
            other => {
                self.release_request = other;
                None
            }
        }
    }

    /// Decide `past` again on the resolve screen.
    pub fn decide_again(&self, past: &Past) -> Result<Merged> {
        let head = crate::work::head(&self.cat.repo)?;
        crate::release::again(&self.cat.repo, past, &head, self.cat.cve_index())
    }

    /// Merge `one` with what the list knows. Needs the terminal for the resolve screen.
    pub fn merge_release(&self, all: &Releases, one: &Release, afresh: bool) -> Result<Merged> {
        let given = Given {
            cves: self.cat.cve_index(),
            compiled: self.cat.compiled(),
        };
        crate::release::merge(
            &self.cat.repo,
            all,
            one,
            given,
            Wish {
                take_in: true,
                afresh,
            },
        )
    }

    /// Go on after the merge of `version`: build it and move onto it as a pull does.
    pub fn release_merged(&mut self, version: &str, done: Result<Merged>) {
        let kept = match done {
            Ok(Merged::Kept(name)) => name,
            Ok(Merged::Open(f)) => {
                self.say(f.message(version), true);
                return;
            }
            Err(e) => {
                self.say(format!("merging {version}: {e:#}"), true);
                return;
            }
        };
        let started = crate::pull::fetched(&self.cat.repo, Some(&kept)).and_then(|f| {
            let f = f.context("no work branch")?;
            self.start_pull(&f)
        });
        match started {
            Ok(()) => self.return_to_overview(),
            Err(e) => self.say(
                format!("{version} is merged as {kept}, but its build did not start: {e:#}"),
                true,
            ),
        }
    }
}
