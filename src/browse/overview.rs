// The overview (`V`): the score of the work, the attic, the integrate waves, and the branches
// waiting to be finalized, with the actions that finish them. The branch and attic data come from
// `crate::overview::gather`, which `toboggan overview` prints as well; the score and the waves come
// from the browser's integrate history (`integrate::load_all_records`) and the list's CVE census.
//
// The point releases above the tree have a row of their own (`releases.rs`).
//
// Top to bottom: the score line; the attic as cells in as many columns as the width allows, each
// with the disk its run directory holds; one row per integrate wave; one row per live `toboggan/*`
// branch; and, last, the newest squish result, which carries everything before it. `▲` is a pick,
// `▼` a revert; long rows compress to counts. Selection holds one kind at a time (attic cells or
// branches) until it is cleared.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use super::releases::Request;
use super::*;

/// Waves shown at most; older ones are counted on one line.
const WAVES_SHOWN: usize = 6;

/// The overview popup.
pub(super) struct OverviewView {
    data: crate::overview::Overview,
    score: Score,
    /// Integrate passes, oldest first.
    waves: Vec<Wave>,
    /// Indices into `data.branches` in screen order (oldest first); `bottom` is drawn last.
    rows: Vec<usize>,
    bottom: Option<usize>,
    /// What `j`/`k` move over, in screen order: attic cells, the secure stack, branch rows, then the
    /// bottom.
    items: Vec<Item>,
    cursor: usize,
    /// Selected positions in `items`, all of one kind.
    selected: BTreeSet<usize>,
    confirm: Option<Confirm>,
    /// What `confirm` asks, drawn above its `y` / `n` for as long as it is open. Not read from the
    /// status line, which a background sweep writes to when it ends.
    question: String,
    /// Upstream commits that fix a CVE, by sha, with the CVEs they fix (for colour and the score).
    cve_fix: HashMap<String, Vec<String>>,
    /// Each attic entry's size once measured, and the measurement still running.
    sizes: RefCell<(Vec<Option<u64>>, Option<Receiver<Vec<u64>>>)>,
    /// Attic columns of the last drawing (for moving through the grid).
    cols: Cell<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Attic(usize),
    /// The secure worker's stack.
    Secure,
    /// The point releases above the tree.
    Release,
    Branch(usize),
}

impl Item {
    fn is_attic(self) -> bool {
        matches!(self, Item::Attic(_))
    }

    /// Whether `Space` selects it: the rows of the secure stack and the releases stand alone.
    fn selectable(self) -> bool {
        !matches!(self, Item::Secure | Item::Release)
    }
}

/// What `M` (docs/verbs.md, Merge) will do once `y` confirms it.
#[derive(Clone, Debug)]
pub(super) enum MergeAction {
    /// M1: the newest result is built, holds every batch and descends from the work branch.
    Result(String),
    /// M2: integrate strictly first, then merge the result if it builds.
    IntegrateFirst,
}

/// An overview action that asks first.
#[derive(Clone)]
enum Confirm {
    Merge(MergeAction),
    Retire(Vec<String>),
    /// Take the last merge back.
    Undo,
    /// Build the fetched commits with the stack on top, then move the work branch onto them.
    Pull(crate::pull::Fetched),
    /// Merge a point release, or decide one again, then do as `Pull` does.
    Release(Request),
    Reclaim(Vec<crate::overview::Attic>),
    /// Asked when the overview opens on branches the checked-out branch already holds.
    RetireMerged(Vec<String>),
}

/// The counts on the score line.
#[derive(Default)]
struct Score {
    /// Distinct CVEs fixed by commits an integrate built.
    cves_fixed: usize,
    /// CVEs open in the tree (`Catalog::tree_cves_open`); `None` without a CVE index.
    cves_open: Option<usize>,
    reverts: usize,
    /// Commits whose newest integrate outcome is a drop.
    breaks: usize,
    conflicts: usize,
}

/// One integrate pass: the base it replayed onto and the commits it built, in order.
struct Wave {
    base: String,
    built: Vec<(Option<String>, Direction)>,
}

/// Split the integrate history (oldest first, passes appended one after another) into passes: a
/// pass ends where the base changes or a commit comes round again.
fn waves(records: &[crate::integrate::StackRecord]) -> Vec<Wave> {
    use crate::integrate::Outcome;
    let mut out: Vec<Wave> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for r in records {
        let key = r.source.clone().unwrap_or_else(|| r.commit.clone());
        let fresh = out.last().is_some_and(|w| w.base == r.base) && !seen.contains(&key);
        if !fresh {
            seen.clear();
            out.push(Wave {
                base: r.base.clone(),
                built: Vec::new(),
            });
        }
        seen.insert(key);
        if r.outcome == Outcome::Built {
            let w = out.last_mut().expect("pushed above");
            w.built
                .push((r.source.clone(), r.direction.unwrap_or(Direction::Pick)));
        }
    }
    out
}

/// The score from the integrate history: CVEs fixed by built commits, reverts built, and the
/// commits whose newest outcome is a drop.
fn score(
    records: &[crate::integrate::StackRecord],
    cve_fix: &HashMap<String, Vec<String>>,
) -> Score {
    use crate::integrate::Outcome;
    let mut newest: HashMap<String, Outcome> = HashMap::new();
    let mut cves: HashSet<&str> = HashSet::new();
    let mut reverts: HashSet<&str> = HashSet::new();
    for r in records {
        let key = r.source.clone().unwrap_or_else(|| r.commit.clone());
        newest.insert(key, r.outcome);
        if r.outcome != Outcome::Built {
            continue;
        }
        let Some(src) = r.source.as_deref() else {
            continue;
        };
        match r.direction {
            Some(Direction::Revert) => {
                reverts.insert(src);
            }
            _ => cves.extend(cve_fix.get(src).into_iter().flatten().map(String::as_str)),
        }
    }
    let count = |o: Outcome| newest.values().filter(|&&v| v == o).count();
    Score {
        cves_fixed: cves.len(),
        cves_open: None,
        reverts: reverts.len(),
        breaks: count(Outcome::Breaks),
        conflicts: count(Outcome::Conflict),
    }
}

/// The colour of one triangle: a pick fixing a CVE as the list shows CVE fixes, other picks green,
/// reverts magenta.
fn tri_style(m: &(Option<String>, Direction), cve_fix: &HashMap<String, Vec<String>>) -> Style {
    match m.1 {
        Direction::Revert => Style::new().fg(Color::Magenta),
        Direction::Pick if m.0.as_ref().is_some_and(|s| cve_fix.contains_key(s)) => {
            state_style(State::CveFix)
        }
        Direction::Pick => Style::new().fg(Color::Green),
    }
}

/// `marks` as triangles in at most `width` columns: one each when they fit, otherwise one count
/// per colour (`▲×37`).
fn triangles(
    marks: &[(Option<String>, Direction)],
    width: usize,
    cve_fix: &HashMap<String, Vec<String>>,
) -> Vec<Span<'static>> {
    if marks.len() <= width {
        return marks
            .iter()
            .map(|m| {
                let t = if m.1 == Direction::Revert {
                    "▼"
                } else {
                    "▲"
                };
                Span::styled(t, tri_style(m, cve_fix))
            })
            .collect();
    }
    let cve = marks
        .iter()
        .filter(|m| m.1 == Direction::Pick && m.0.as_ref().is_some_and(|s| cve_fix.contains_key(s)))
        .count();
    let reverts = marks.iter().filter(|m| m.1 == Direction::Revert).count();
    let picks = marks.len() - cve - reverts;
    let mut out = Vec::new();
    for (n, glyph, style) in [
        (cve, "▲", state_style(State::CveFix)),
        (picks, "▲", Style::new().fg(Color::Green)),
        (reverts, "▼", Style::new().fg(Color::Magenta)),
    ] {
        if n > 0 {
            if !out.is_empty() {
                out.push(Span::raw(" "));
            }
            out.push(Span::styled(format!("{glyph}×{n}"), style));
        }
    }
    out
}

/// A section rule: `── title ──────` across `width` columns.
fn rule(title: &str, width: usize) -> Line<'static> {
    let dim = Style::new().fg(Color::DarkGray);
    let mut text = format!("── {title} ");
    let used = text.chars().count();
    text.push_str(&"─".repeat(width.saturating_sub(used)));
    Line::from(Span::styled(text, dim))
}

/// The starting point as written, a full sha shortened.
fn origin_name(origin: &str) -> String {
    if origin.len() == 40 && origin.bytes().all(|b| b.is_ascii_hexdigit()) {
        crate::git::short(origin).to_string()
    } else {
        origin.to_string()
    }
}

/// The secure stack's row, laid out as a branch row.
fn secure_line(
    s: &crate::secure::Stack,
    width: usize,
    cve_fix: &HashMap<String, Vec<String>>,
) -> Line<'static> {
    let state = s.state();
    let style = match (s.ready.is_empty(), s.older) {
        (true, _) => Style::new().fg(Color::DarkGray),
        (_, true) => Style::new().fg(Color::Yellow),
        _ => Style::new().fg(Color::Green),
    };
    let name = crate::secure::BRANCH;
    let count = plus(s.ready.len());
    let used = 3 + name.len() + 2 + 2 + count.len() + 2 + state.chars().count();
    let mut spans = vec![
        Span::raw("   "),
        Span::styled(name, Style::new().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
    ];
    spans.extend(triangles(
        &s.marks(),
        width.saturating_sub(used).max(8),
        cve_fix,
    ));
    spans.push(Span::raw(format!("  {count}  ")));
    spans.push(Span::styled(state, style));
    Line::from(spans)
}

/// Key hints packed into rows of `width`, each key bold beside its label.
fn key_rows(keys: &[(&'static str, String)], width: usize) -> Vec<Line<'static>> {
    let key = Style::new()
        .fg(Color::LightCyan)
        .add_modifier(Modifier::BOLD);
    let label = Style::new().fg(Color::White);
    let mut rows: Vec<(usize, Vec<Span<'static>>)> = vec![(0, Vec::new())];
    for (k, l) in keys {
        let n = k.chars().count() + l.chars().count() + 4;
        if rows.last().is_some_and(|r| r.0 > 0 && r.0 + n > width) {
            rows.push((0, Vec::new()));
        }
        let row = rows.last_mut().expect("never empty");
        row.0 += n;
        row.1.push(Span::styled(format!(" {k}"), key));
        row.1.push(Span::styled(format!(" {l}  "), label));
    }
    rows.into_iter().map(|(_, s)| Line::from(s)).collect()
}

/// `n` as `+n`.
fn plus(n: usize) -> String {
    format!("+{n}")
}

impl App {
    /// `V`: gather the state and open the overview (again, after an action, on the same item).
    pub(super) fn open_overview(&mut self) {
        let cursor = self.overview.as_ref().map_or(0, |v| v.cursor);
        let guarded = match self.cat.cve_index() {
            Some(index) => crate::reopen::guard(&self.cat.repo, index).unwrap_or_default(),
            None => Default::default(),
        };
        if !guarded.stopped.is_empty() {
            let text = guarded.notes().join("\n") + "\n";
            let title = guarded.title();
            let _ = crate::archive::keep(&self.cat.repo, "integrate", &title, &text);
            self.say(format!("{title}.  'O' has the list"), true);
        }
        let data = match crate::overview::gather(&self.cat.repo, self.origin.as_deref()) {
            Ok(d) => d,
            Err(e) => {
                self.say(format!("could not read the state of the work: {e:#}"), true);
                return;
            }
        };
        let cve_fix: HashMap<String, Vec<String>> = self
            .cat
            .rows
            .iter()
            .filter(|r| r.fixes_cve())
            .map(|r| (r.sha.clone(), r.cve_fixes.clone()))
            .collect();
        let records = self
            .integrate_dir()
            .map(|d| crate::integrate::load_all_records(&d))
            .unwrap_or_default();
        let mut score = score(&records, &cve_fix);
        if self.cat.has_cves() {
            score.cves_open = Some(self.cat.tree_cves_open().len());
        }
        let waves = waves(&records);
        // The bottom line is the newest squish result (each one carries those before it); the
        // integrated chain only marks where the list works, so it is shown there when no squish
        // result is live.
        let chain = crate::gate::ns::CHAIN;
        let bottom = data
            .branches
            .iter()
            .position(|b| crate::gate::ns::is_result(&b.name))
            .or_else(|| data.branches.iter().position(|b| b.name == chain));
        let rows: Vec<usize> = (0..data.branches.len())
            .rev()
            .filter(|&i| Some(i) != bottom && data.branches[i].name != chain)
            .collect();
        self.scan_releases();
        let mut items: Vec<Item> = (0..data.attic.len()).map(Item::Attic).collect();
        items.extend(data.secure.iter().map(|_| Item::Secure));
        items.extend(self.releases.shown().then_some(Item::Release));
        items.extend(rows.iter().map(|&i| Item::Branch(i)));
        items.extend(bottom.map(Item::Branch));
        let dirs: Vec<Option<PathBuf>> = data.attic.iter().map(|a| a.dir.clone()).collect();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let sizes = dirs
                .iter()
                .map(|d| d.as_deref().map_or(0, crate::reset::du))
                .collect();
            let _ = tx.send(sizes);
        });
        let n_attic = data.attic.len();
        // Reopened after an action: the cursor stays where it was, the selection is cleared.
        let cursor = if self.overview.is_some() {
            cursor.min(items.len().saturating_sub(1))
        } else {
            // First opened: on the bottom line, the branch most likely to be merged.
            items.len().saturating_sub(1)
        };
        self.overview = Some(OverviewView {
            data,
            score,
            waves,
            rows,
            bottom,
            items,
            cursor,
            selected: BTreeSet::new(),
            confirm: None,
            question: String::new(),
            cve_fix,
            sizes: RefCell::new((vec![None; n_attic], Some(rx))),
            cols: Cell::new(1),
        });
        self.offer_retire_merged();
    }

    /// Ask to move the branches the checked-out branch already holds to the attic, when the
    /// overview opens on any. A set declined once is not asked about again in this session.
    fn offer_retire_merged(&mut self) {
        let Some(v) = self.overview.as_mut() else {
            return;
        };
        let crate::overview::Next::Retire(held) = &v.data.next else {
            return;
        };
        if self.held_declined == *held {
            return;
        }
        let held = held.clone();
        let into = v.data.head_branch.as_deref().unwrap_or("(detached HEAD)");
        v.question = format!(
            "{} branch(es) are already merged into {into} ({}): move them to the attic? Nothing is \
             deleted, 'R' brings them back.",
            held.len(),
            held.join(", ")
        );
        v.confirm = Some(Confirm::RetireMerged(held));
    }

    /// Open the `y / n` question `question` over `confirm` (`y` carries it out).
    fn ask(&mut self, confirm: Confirm, question: String) {
        if let Some(v) = self.overview.as_mut() {
            v.confirm = Some(confirm);
            v.question = question
                .trim_end_matches(" y / k / n")
                .trim_end_matches(" y / n")
                .to_string();
        }
        self.say(question, false);
    }

    /// `Enter` on a release in the list: ask, then merge it and build the merge.
    pub(super) fn ask_release(&mut self, i: usize) {
        if let Some((request, question)) = self.plan_release(i) {
            self.ask(Confirm::Release(request), question);
        }
    }

    /// Whether the overview is asking a `y / n` question.
    pub(super) fn overview_asks(&self) -> bool {
        self.overview.as_ref().is_some_and(|v| v.confirm.is_some())
    }

    /// Whether the overview is still measuring the attic (the screen redraws while it does).
    pub(super) fn overview_sizing(&self) -> bool {
        self.overview
            .as_ref()
            .is_some_and(|v| v.sizes.borrow().1.is_some())
    }

    /// The branch under the cursor.
    fn overview_branch(&self) -> Option<String> {
        let v = self.overview.as_ref()?;
        match v.items.get(v.cursor)? {
            Item::Branch(i) => Some(v.data.branches[*i].name.clone()),
            Item::Attic(_) | Item::Secure | Item::Release => None,
        }
    }

    /// The selected items of one kind, or the item under the cursor when none is selected.
    fn overview_chosen(&self, attic: bool) -> Vec<Item> {
        let Some(v) = self.overview.as_ref() else {
            return Vec::new();
        };
        let chosen: Vec<Item> = if v.selected.is_empty() {
            v.items.get(v.cursor).copied().into_iter().collect()
        } else {
            v.selected.iter().map(|&i| v.items[i]).collect()
        };
        chosen
            .into_iter()
            .filter(|it| it.is_attic() == attic)
            .collect()
    }

    /// The branch names `I` and `B` act on, in name order (the squish picker's layer order).
    fn overview_branches(&self) -> Vec<String> {
        let Some(v) = self.overview.as_ref() else {
            return Vec::new();
        };
        let mut names: Vec<String> = self
            .overview_chosen(false)
            .into_iter()
            .filter_map(|it| match it {
                Item::Branch(i) => Some(v.data.branches[i].name.clone()),
                Item::Attic(_) | Item::Secure | Item::Release => None,
            })
            .collect();
        names.sort();
        names
    }

    /// The branches `D` moves to the attic: the chosen ones but the integrated chain, which is never
    /// retired.
    fn overview_retirable(&self) -> Vec<String> {
        let mut names = self.overview_branches();
        names.retain(|b| b != crate::gate::ns::CHAIN);
        names
    }

    /// Keys while the overview is open: j/k (h/l across the attic) move, Space selects (one kind
    /// at a time), I integrates the chosen branches, B squishes them (the squish picker when none
    /// is selected), Enter lists the commits of the branch under the cursor to leave out or put back, M merges the branch under the cursor into the checked-out branch, D retires
    /// the chosen branches, R restores and G reclaims the chosen attic entries, u undoes the last merge, p pulls fetched commits, r reads the state
    /// again, Esc / V close. M, D, G, u and p ask `y / n` first.
    pub(super) fn overview_key(&mut self, key: KeyEvent) -> Outcome {
        let Some(v) = self.overview.as_mut() else {
            return Outcome::Continue;
        };
        if matches!(v.confirm, Some(Confirm::RetireMerged(_))) && key.code != KeyCode::Char('y') {
            // The offer was not asked for, so any other key declines it and still does its own
            // work (n only declines).
            if let Some(Confirm::RetireMerged(held)) = v.confirm.take() {
                self.held_declined = held;
            }
            if key.code == KeyCode::Char('n') {
                return Outcome::Continue;
            }
        }
        let Some(v) = self.overview.as_mut() else {
            return Outcome::Continue;
        };
        if let Some(mut c) = v.confirm.take() {
            let keep = match &mut c {
                Confirm::Release(Request::Merge { afresh, .. })
                    if key.code == KeyCode::Char('k') =>
                {
                    std::mem::take(afresh)
                }
                _ => false,
            };
            if key.code != KeyCode::Char('y') && !keep {
                self.say("nothing done", false);
                return Outcome::Continue;
            }
            match c {
                Confirm::Merge(action) => {
                    self.overview = None;
                    self.do_merge(action);
                    if self.job.is_some() {
                        self.return_to_overview();
                        return Outcome::Continue;
                    }
                }
                Confirm::Retire(branches) => self.retire(&branches),
                Confirm::Undo => self.undo_merge(),
                Confirm::Pull(f) => {
                    self.overview = None;
                    match self.start_pull(&f) {
                        Ok(()) => self.return_to_overview(),
                        Err(e) => self.say(format!("could not start the pull: {e:#}"), true),
                    }
                    return Outcome::Continue;
                }
                Confirm::Release(request) => {
                    self.overview = None;
                    self.release_request = Some(request);
                    return Outcome::Continue;
                }
                Confirm::Reclaim(entries) => self.reclaim(&entries),
                Confirm::RetireMerged(held) => {
                    match crate::merge::retire(&self.cat.repo, &held) {
                        Ok(done) => self.say(
                            format!(
                                "{} branch(es) moved to the attic (refs/toboggan/attic/, nothing \
                                 deleted)",
                                done.len()
                            ),
                            false,
                        ),
                        Err(e) => self.say(format!("could not retire them: {e:#}"), true),
                    }
                    // Whatever is left was refused; asking again would refuse again.
                    self.held_declined = crate::merge::held(&self.cat.repo).unwrap_or_default();
                }
            }
            self.open_overview();
            return Outcome::Continue;
        }
        let n = v.items.len();
        let n_attic = v.data.attic.len();
        let cols = v.cols.get().max(1);
        let at = v.items.get(v.cursor).copied();
        if at == Some(Item::Secure) && v.selected.is_empty() && self.secure_row_key(key.code) {
            return Outcome::Continue;
        }
        let Some(v) = self.overview.as_mut() else {
            return Outcome::Continue;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('V') => self.overview = None,
            KeyCode::Char('q') => self.say("'Esc' closes the overview", false),
            KeyCode::Char('j') | KeyCode::Down => {
                v.cursor = match at {
                    Some(Item::Attic(i)) if i + cols < n_attic => i + cols,
                    Some(Item::Attic(_)) => n_attic.min(n.saturating_sub(1)),
                    _ => (v.cursor + 1).min(n.saturating_sub(1)),
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                v.cursor = match at {
                    Some(Item::Attic(i)) => i.checked_sub(cols).unwrap_or(i),
                    _ => v.cursor.saturating_sub(1),
                }
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if let Some(Item::Attic(i)) = at {
                    v.cursor = (i + 1).min(n_attic - 1);
                }
            }
            KeyCode::Char('h') | KeyCode::Left => {
                if let Some(Item::Attic(i)) = at {
                    v.cursor = i.saturating_sub(1);
                }
            }
            KeyCode::Char(' ') => {
                let Some(it) = at.filter(|it| it.selectable()) else {
                    return Outcome::Continue;
                };
                let other = v
                    .selected
                    .iter()
                    .any(|&i| v.items[i].is_attic() != it.is_attic());
                if other {
                    let (have, want) = if it.is_attic() {
                        ("branches", "attic entries")
                    } else {
                        ("attic entries", "branches")
                    };
                    self.say(
                        format!(
                            "{have} are selected: 'Space' on them again to clear them before \
                             selecting {want}"
                        ),
                        true,
                    );
                } else {
                    if !v.selected.remove(&v.cursor) {
                        v.selected.insert(v.cursor);
                    }
                    v.cursor = (v.cursor + 1).min(n.saturating_sub(1));
                }
            }
            KeyCode::Char('r') => {
                self.open_overview();
                self.request_refresh();
            }
            KeyCode::Char('I') => self.overview_squish(true),
            KeyCode::Char('B') => {
                if self
                    .overview
                    .as_ref()
                    .is_some_and(|v| v.selected.is_empty())
                {
                    self.overview = None;
                    self.open_squish_picker();
                    self.squish_from_overview = true;
                } else {
                    self.overview_squish(false);
                }
            }
            KeyCode::Char('M') => {
                if let Some(action) = self.merge_plan() {
                    let question = self.status.clone();
                    self.ask(Confirm::Merge(action), question);
                }
            }
            KeyCode::Char('D') => {
                let branches = self.overview_retirable();
                if branches.is_empty() {
                    return Outcome::Continue;
                }
                let what = match &branches[..] {
                    [one] => one.clone(),
                    more => format!("{} branches", more.len()),
                };
                let question = format!(
                    "retire {what} to the attic (refs/toboggan/attic/, nothing deleted)? y / n"
                );
                self.ask(Confirm::Retire(branches), question);
            }
            KeyCode::Char('G') => self.ask_reclaim(),
            KeyCode::Char('R') => {
                self.restore_attic();
                self.open_overview();
            }
            KeyCode::Char('u') => self.ask_undo(),
            KeyCode::Enter if at == Some(Item::Release) => self.open_releases(),
            KeyCode::Enter => {
                if let Some(branch) = self.overview_branch() {
                    self.open_branch_commits(&branch);
                }
            }
            KeyCode::Char('p') => self.ask_pull(),
            _ => {}
        }
        Outcome::Continue
    }

    /// Whether the cursor row is a squish result (or the chain) and nothing is selected: `I`
    /// there takes every batch, as the result does.
    fn overview_on_result(&self) -> bool {
        self.overview
            .as_ref()
            .is_some_and(|v| v.selected.is_empty())
            && self
                .overview_branch()
                .is_some_and(|b| !crate::gate::ns::is_batch(&b))
    }

    /// The job just started from the overview returns to it when its view is closed.
    pub(super) fn return_to_overview(&mut self) {
        if let Some(j) = self.job.as_mut() {
            j.from_overview = true;
        }
    }

    /// Whether a running job keeps `I`, `B` and `M` from starting: a foreground one always; the
    /// background sweep only while the list works on the checked-out branch and `merging`, since
    /// the merge then moves the base the sweep records against. Integrate builds in a work tree
    /// of its own and the sweep in another, so the two do not meet.
    pub(super) fn blocked_by_job(&self, merging: bool) -> bool {
        self.job.as_ref().is_some_and(|j| j.status.is_none())
            || merging
                && self.sweep_running()
                && crate::work::resolve_base(&self.cat.repo, "HEAD")
                    .is_ok_and(|h| h == self.cat.base)
    }

    /// `I` (`keep_going`) or `B` on the chosen branches: the same replay the list's `I` and the
    /// squish picker start, onto the checked-out branch. `I` on a result row takes every batch.
    fn overview_squish(&mut self, keep_going: bool) {
        let every = keep_going && self.overview_on_result();
        let names = if every {
            Vec::new()
        } else {
            self.overview_branches()
        };
        let key = if keep_going { "I" } else { "B" };
        if names.is_empty() && !every {
            self.say(
                format!(
                    "'{key}' acts on branches: move to a branch row or select some with 'Space'"
                ),
                true,
            );
            return;
        }
        if self.blocked_by_job(false) {
            self.say("a job is running: wait for it, or stop it, first", true);
            return;
        }
        if keep_going && self.build_cmd.is_none() {
            self.say(
                "no build command: set BKT_BUILD_CMD or pass --build-cmd",
                true,
            );
            return;
        }
        if keep_going && self.ask_other_branch() {
            return;
        }
        self.overview = None;
        let mode = if keep_going {
            super::integrate::Combine::Integrate
        } else {
            super::integrate::Combine::Squish
        };
        match self.start_squish_with(&names, mode) {
            Ok(()) => self.return_to_overview(),
            Err(e) => self.say(format!("could not start: {e:#}"), true),
        }
    }

    /// `G`: ask before reclaiming the chosen attic entries.
    fn ask_reclaim(&mut self) {
        let Some(v) = self.overview.as_ref() else {
            return;
        };
        let chosen: Vec<usize> = self
            .overview_chosen(true)
            .into_iter()
            .filter_map(|it| match it {
                Item::Attic(i) => Some(i),
                Item::Branch(_) | Item::Secure | Item::Release => None,
            })
            .collect();
        if chosen.is_empty() {
            self.say(
                "'G' reclaims attic entries: move to one or select some with 'Space'",
                true,
            );
            return;
        }
        let sizes = v.sizes.borrow();
        let known: Option<u64> = chosen.iter().map(|&i| sizes.0[i]).sum();
        drop(sizes);
        let entries: Vec<crate::overview::Attic> =
            chosen.iter().map(|&i| v.data.attic[i].clone()).collect();
        let size = known.map_or("size still being measured".to_string(), |b| {
            format!("{} on disk", crate::text::bytes(b))
        });
        let msg = format!(
            "reclaim {} attic entr{} ({size}): delete the attic ref and its run directory (report, \
             build logs, old build trees); v has no log for those commits afterwards ('R' restores instead); no git gc? \
             y / n",
            entries.len(),
            if entries.len() == 1 { "y" } else { "ies" },
        );
        self.ask(Confirm::Reclaim(entries), msg);
    }

    /// Delete the attic refs of `entries` and their run directories. A run directory is kept
    /// while its branch is live again, while another attic ref of the same branch remains, or
    /// while a running job holds a work tree in it. Objects are left to git's own maintenance:
    /// `git gc` needs free disk before it frees any.
    fn reclaim(&mut self, entries: &[crate::overview::Attic]) {
        let repo = self.cat.repo.clone();
        let mut deleted = 0usize;
        let mut freed = 0u64;
        let mut kept: Vec<String> = Vec::new();
        for a in entries {
            match crate::gate::delete_tool_ref(&repo, &a.ref_name, &a.tip) {
                Ok(crate::gate::Outcome::Refused { reason, .. }) => {
                    kept.push(format!("{}: {reason}", a.leaf()))
                }
                Ok(_) => deleted += 1,
                Err(e) => kept.push(format!("{}: {e:#}", a.leaf())),
            }
        }
        let remaining = crate::overview::attic(&repo);
        let active = crate::active::list(&repo).unwrap_or_default();
        let mut removed_dirs = false;
        let mut done: HashSet<PathBuf> = HashSet::new();
        for a in entries {
            let Some(dir) = a.dir.as_ref() else {
                continue;
            };
            if !done.insert(dir.clone()) || dir.file_name().is_some_and(|n| n == "shared") {
                continue;
            }
            let live = crate::git::resolve(&repo, &format!("refs/heads/{}", a.branch)).is_ok();
            let still = remaining.iter().any(|r| r.branch == a.branch);
            let held = active.iter().any(|j| j.worktree.starts_with(dir));
            if live || still || held {
                continue;
            }
            let size = crate::reset::du(dir);
            match std::fs::remove_dir_all(dir) {
                Ok(()) => {
                    freed += size;
                    removed_dirs = true;
                }
                Err(e) => kept.push(format!("{}: {e}", dir.display())),
            }
        }
        if removed_dirs {
            // Old per-run work trees were registered with git; drop the records of those whose
            // folders are gone (as `toboggan reset` does).
            let _ = crate::gate::prune_worktrees(&repo);
        }
        let mut msg = format!(
            "reclaimed {deleted} attic entr{}, freed {} (objects stay until git's own maintenance)",
            if deleted == 1 { "y" } else { "ies" },
            crate::text::bytes(freed)
        );
        if !kept.is_empty() {
            msg.push_str(&format!("; kept: {}", kept.join("; ")));
        }
        self.say(msg, !kept.is_empty());
    }

    /// Move `branches` to the attic through the gate, each by itself (a checked-out one is refused).
    /// Discarding the result the list works on puts the list back on the work branch
    /// (`merge::discard`).
    fn retire(&mut self, branches: &[String]) {
        let (mut moved, mut kept, mut back) = (Vec::new(), Vec::new(), false);
        for branch in branches {
            let tip = crate::git::resolve(&self.cat.repo, &crate::gate::ns::full(branch)).ok();
            match crate::merge::discard(&self.cat.repo, branch) {
                Ok(crate::gate::Outcome::Refused { reason, .. }) => {
                    kept.push(format!("{branch} kept: {reason}"))
                }
                Ok(_) => {
                    back |=
                        crate::gate::ns::is_result(branch) && tip.as_ref() == Some(&self.cat.base);
                    moved.push(branch.as_str());
                }
                Err(e) => kept.push(format!("could not retire {branch}: {e:#}")),
            }
        }
        let note = if back {
            self.back_to_work()
        } else {
            String::new()
        };
        let mut said = match &moved[..] {
            [] => Vec::new(),
            [one] => vec![format!(
                "{one} moved to the attic; 'R' on it there brings it back{note}"
            )],
            more => vec![format!(
                "{} branches moved to the attic; 'R' there brings them back{note}",
                more.len()
            )],
        };
        let failed = !kept.is_empty();
        said.extend(kept);
        self.say(said.join("; "), failed);
    }

    /// Put the list on the work branch's commit; returns what to add to the message.
    fn back_to_work(&mut self) -> String {
        let was = self.current().map(|r| r.sha.clone());
        let old = self.cat.base.clone();
        let moved = crate::work::head(&self.cat.repo).and_then(|h| self.move_base(&h).map(|_| h));
        match moved {
            Ok(head) => {
                self.after_base_moved(was);
                self.base_moved_from(old);
                self.seen_head = Some(head.clone());
                format!(
                    "; the list is back on {} at {}",
                    crate::work::label(&self.cat.repo),
                    crate::git::short(&head)
                )
            }
            Err(e) => format!("; the list could not go back to the work branch: {e:#}"),
        }
    }

    /// `R`: bring the chosen attic entries back as live branches.
    fn restore_attic(&mut self) {
        let chosen = self.overview_chosen(true);
        let entries: Vec<crate::overview::Attic> = self
            .overview
            .as_ref()
            .map(|v| {
                chosen
                    .iter()
                    .filter_map(|it| match it {
                        Item::Attic(i) => Some(v.data.attic[*i].clone()),
                        Item::Branch(_) | Item::Secure | Item::Release => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if entries.is_empty() {
            self.say(
                "'R' restores attic entries: move to one or select some with 'Space'",
                true,
            );
            return;
        }
        match crate::merge::restore(&self.cat.repo, &entries) {
            Ok(done) if done.len() == entries.len() => {
                self.say(format!("restored {}", done.join(", ")), false)
            }
            Ok(done) => self.say(
                format!(
                    "restored {} of {}: the others have a live branch of the same name",
                    done.len(),
                    entries.len()
                ),
                true,
            ),
            Err(e) => self.say(format!("could not restore: {e:#}"), true),
        }
    }

    /// `u`: ask before taking the last merge back.
    fn ask_undo(&mut self) {
        let Some(v) = self.overview.as_mut() else {
            return;
        };
        match v.data.undo.clone() {
            Some(u) => {
                let msg = format!(
                    "undo the merge of {} into {} ({} commit(s), merge {})? The branch goes back \
                     to the commit before it, uncommitted edits stay, and the merged batches are \
                     live again. y / n",
                    u.branch,
                    u.into,
                    u.commits,
                    crate::git::short(&u.merge)
                );
                self.ask(Confirm::Undo, msg);
            }
            None => self.say(
                "no merge to undo: only a merge of the tool's that is the branch's newest commit \
                 and not pushed can be taken back. To take out earlier commits, mark them with \
                 'r' in the list, then 'I' and 'M'",
                true,
            ),
        }
    }

    /// `p`: ask before building the fetched commits under the stack and moving onto them.
    fn ask_pull(&mut self) {
        let Some(v) = self.overview.as_ref() else {
            return;
        };
        let Some(f) = v.data.fetched.clone().filter(crate::pull::Fetched::due) else {
            let why = match &v.data.fetched {
                Some(f) => f.line(),
                None => "the work branch follows no fetched branch (git branch \
                         --set-upstream-to=origin/<branch>)"
                    .to_string(),
            };
            self.say(
                format!("nothing to pull: {why}. 'git fetch' outside the tool, then 'r'"),
                true,
            );
            return;
        };
        if self.blocked_by_job(true) {
            self.say(
                "a job is running: wait for it, or stop it ('x' in 'S' stops a sweep), first",
                true,
            );
            return;
        }
        if self.build_cmd.is_none() {
            self.say(
                "a pull is checked by building it: set BKT_BUILD_CMD or pass --build-cmd",
                true,
            );
            return;
        }
        let what = if f.new > 0 {
            f.line()
        } else {
            format!("{} moved since the result was built", f.into)
        };
        let question = format!(
            "{what}. Build that, then everything integrated and staged on top, and move {} and the \
             base onto it if it builds? y / n",
            f.into
        );
        self.ask(Confirm::Pull(f), question);
    }

    /// Take the last merge back (`merge::undo`); a list that stood on the merge follows.
    fn undo_merge(&mut self) {
        self.finalize.replace((None, String::new(), false));
        match crate::merge::undo(&self.cat.repo) {
            Ok(u) => {
                self.follow_head();
                self.load_chain();
                self.say(
                    format!(
                        "undid the merge of {}: {} is back at {}, {} branch(es) live again{}. 'D' \
                         on a bad branch leaves it out",
                        u.was.branch,
                        u.was.into,
                        crate::git::short(&u.head),
                        u.restored.len(),
                        crate::merge::carried_note(&u.carried)
                            .map(|n| format!("; {n}"))
                            .unwrap_or_default()
                    ),
                    false,
                );
            }
            Err(e) => self.say(format!("{e:#}"), true),
        }
    }

    /// The score line.
    fn score_line(&self, v: &OverviewView) -> Line<'static> {
        let dim = Style::new().fg(Color::DarkGray);
        let sep = || Span::styled(" · ", dim);
        let s = &v.score;
        let mut spans = vec![
            Span::styled(" SCORE ", Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(
                format!("CVEs fixed {}", s.cves_fixed),
                state_style(State::CveFix),
            ),
        ];
        if let Some(open) = s.cves_open {
            spans.push(Span::styled(
                format!(", {open} open"),
                if open > 0 {
                    state_style(State::CveOnTree)
                } else {
                    dim
                },
            ));
        }
        spans.push(sep());
        spans.push(Span::styled(
            format!("reverts {}", s.reverts),
            Style::new().fg(Color::Magenta),
        ));
        spans.push(sep());
        spans.push(Span::raw(format!("waves {}", v.waves.len())));
        spans.push(sep());
        let dropped = s.breaks + s.conflicts;
        spans.push(Span::styled(
            format!(
                "dropped {dropped} ({} break, {} conflict)",
                s.breaks, s.conflicts
            ),
            if dropped > 0 {
                Style::new().fg(Color::LightRed)
            } else {
                dim
            },
        ));
        if let Some(c) = &v.data.carried {
            spans.push(sep());
            spans.push(Span::raw(format!(
                "+{} since {}",
                c.commits,
                origin_name(&c.origin)
            )));
        }
        if let Some(f) = v.data.free {
            spans.push(sep());
            spans.push(Span::raw(format!("{} free", crate::text::bytes(f))));
        }
        Line::from(spans)
    }

    /// One branch line: cursor and selection marks, `▶` where the list works, name, triangles,
    /// count and where it stands (`overview::Branch::state`): green once a build has passed its
    /// commits, yellow when something is left to do.
    fn branch_line(
        &self,
        v: &OverviewView,
        bi: usize,
        name_w: usize,
        tri_w: usize,
        item: usize,
    ) -> Line<'static> {
        let b = &v.data.branches[bi];
        let here = b.tip == self.cat.base;
        let sel = if v.selected.contains(&item) {
            "●"
        } else {
            " "
        };
        use crate::overview::Standing;
        let green = Style::new().fg(Color::Green);
        let yellow = Style::new().fg(Color::Yellow);
        let built = match (&b.standing, b.on_head) {
            (Standing::Merged, _) => Style::new().fg(Color::DarkGray),
            (
                Standing::Within {
                    built: true,
                    missing: 0,
                    dropped: 0,
                    ..
                },
                _,
            ) => green,
            (Standing::Within { .. }, _) => yellow,
            (Standing::Waiting, Some(true)) => green,
            (Standing::Waiting, Some(false)) => yellow,
            (Standing::Waiting, None) => Style::new(),
        };
        let count = plus(b.unmerged);
        let tris = triangles(&b.marks, tri_w, &v.cve_fix);
        let tri_len: usize = tris.iter().map(|s| s.content.chars().count()).sum();
        let mut spans = vec![
            Span::styled(sel.to_string(), Style::new().fg(Color::Yellow)),
            Span::styled(
                if here { "▶" } else { " " },
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!("{:<name_w$}", b.name),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
        ];
        spans.extend(tris);
        spans.push(Span::raw(" ".repeat(tri_w.saturating_sub(tri_len) + 2)));
        spans.push(Span::raw(format!("{count:<6}")));
        spans.push(Span::raw("  "));
        spans.push(Span::styled(b.state(), built));
        Line::from(spans)
    }

    /// The `NEXT` line: what is being re-checked, staged picks that no longer build, else the step
    /// the branches call for (`overview::Next`).
    fn overview_next(&self, v: &OverviewView) -> String {
        if let Some(l) = self.refresh_line() {
            return l;
        }
        use crate::overview::Next;
        if matches!(v.data.next, Next::Mark | Next::Secure(_)) && !self.marks.is_empty() {
            return format!(
                "{} commit(s) are marked in the list: 'Esc', then 'I' stages and integrates them",
                self.marks.len()
            );
        }
        v.data.next_line()
    }

    /// The keys that act on what the cursor is on or what is selected, each with what it does
    /// there; keys with nothing to act on are left out.
    fn overview_keys(&self) -> Vec<(&'static str, String)> {
        let Some(v) = self.overview.as_ref() else {
            return Vec::new();
        };
        if let Some(c) = &v.confirm {
            if let Confirm::Release(Request::Merge { afresh: true, .. }) = c {
                return vec![
                    ("y", "merge anew, ask again".into()),
                    ("k", "use the earlier merge".into()),
                    ("n", "stay here".into()),
                ];
            }
            let (yes, no) = match c {
                Confirm::Merge(MergeAction::Result(_)) => ("merge", "do not merge"),
                Confirm::Merge(MergeAction::IntegrateFirst) => {
                    ("integrate, then merge", "do not merge")
                }
                Confirm::Retire(b) if b.len() == 1 => ("move it to the attic", "leave it"),
                Confirm::Retire(_) => ("move them to the attic", "leave them"),
                Confirm::RetireMerged(_) => ("move them to the attic", "leave them"),
                Confirm::Undo => ("undo the merge", "keep the merge"),
                Confirm::Reclaim(_) => ("delete and free the disk", "keep them"),
                Confirm::Pull(_) => ("build, then move the base", "do not pull"),
                Confirm::Release(Request::Again(_)) => ("check, decide, then build", "leave it"),
                Confirm::Release(_) => ("merge, build, then move the base", "stay here"),
            };
            return vec![("y", yes.into()), ("n", no.into())];
        }
        let n = v.selected.len();
        let at = v.items.get(v.cursor).copied();
        let of_kind = match v.selected.first() {
            Some(&i) => v.items.get(i).copied(),
            None => at,
        };
        let mut k: Vec<(&'static str, String)> = Vec::new();
        k.push((
            if at.is_some_and(Item::is_attic) {
                "h/j/k/l"
            } else {
                "j/k"
            },
            "move".into(),
        ));
        if let Some(it) = at.filter(|it| it.selectable()) {
            // A selection holds one kind; Space on the other kind only says so.
            if of_kind.is_some_and(|o| o.is_attic() == it.is_attic()) {
                let on = v.selected.contains(&v.cursor);
                k.push(("Space", if on { "unselect" } else { "select" }.into()));
            }
        }
        let what = |one: &str| match n {
            0 => one.to_string(),
            n => format!("{n} selected"),
        };
        match of_kind {
            Some(Item::Attic(_)) => {
                k.push(("R", format!("restore {}", what("this branch"))));
                k.push(("G", format!("reclaim disk of {}", what("this entry"))));
            }
            Some(Item::Branch(_)) => {
                if self.overview_on_result() {
                    k.push(("I", "integrate + build every batch".into()));
                    k.push(("B", "squish batches (no build)".into()));
                } else {
                    k.push(("I", format!("integrate + build {}", what("this batch"))));
                    k.push(("B", format!("squish {} (no build)", what("batches"))));
                }
            }
            Some(Item::Secure) => {
                if v.data.secure.as_ref().is_some_and(|s| !s.ready.is_empty()) {
                    k.push(("I", "stage, integrate + build".into()));
                    k.push(("B", "stage, squish (no build)".into()));
                }
                k.push(("Enter", "its commits: leave out / put back".into()));
                k.push(("w", "the secure report".into()));
            }
            Some(Item::Release) => k.push(("Enter", "the releases, to move onto one".into())),
            None => {}
        }
        if v.data.mergeable {
            let what = match &v.data.next {
                crate::overview::Next::Merge(_) => "merge the built result",
                _ => "integrate strictly, then merge",
            };
            k.push(("M", what.into()));
        }
        if let Some(f) = v.data.fetched.as_ref().filter(|f| f.due()) {
            let what = match f.new {
                0 => "put the stack on the moved branch".to_string(),
                n => format!("pull {n} fetched, build, move the base"),
            };
            k.push(("p", what));
        }
        if v.data.undo.is_some() {
            k.push(("u", "undo the last merge".into()));
        }
        if self.overview_branch().is_some() {
            k.push(("Enter", "its commits: leave out / put back".into()));
        }
        if !self.overview_retirable().is_empty() {
            k.push(("D", format!("retire {} to the attic", what("this branch"))));
        }
        k.push(("r", "refresh, re-check staged picks".into()));
        k.push(("Esc", "close".into()));
        k
    }

    pub(super) fn render_overview(&self, frame: &mut Frame, area: Rect) {
        let Some(v) = self.overview.as_ref() else {
            return;
        };
        {
            let mut sizes = v.sizes.borrow_mut();
            if let Some(got) = sizes.1.as_ref().and_then(|rx| rx.try_recv().ok()) {
                sizes.0 = got.into_iter().map(Some).collect();
                sizes.1 = None;
            }
        }
        let w = (area.width * 9 / 10).clamp(60.min(area.width), area.width);
        let inner_w = w.saturating_sub(2) as usize;
        let dim = Style::new().fg(Color::DarkGray);
        let cur = Style::new().add_modifier(Modifier::REVERSED);
        let mut lines: Vec<Line> = Vec::new();
        // The screen line of the cursor, so the body scrolls to it.
        let mut cursor_line = 0usize;

        // Attic: cells of equal width, as many columns as fit.
        lines.push(rule("attic", inner_w));
        let attic = &v.data.attic;
        if attic.is_empty() {
            lines.push(Line::from(Span::styled("  (empty)", dim)));
        } else {
            let leaf_w = attic.iter().map(|a| a.leaf().len()).max().unwrap_or(0);
            let cell_w = 2 + leaf_w + 2 + 6 + 3;
            let cols = (inner_w.saturating_sub(1) / cell_w).max(1);
            v.cols.set(cols);
            let sizes = v.sizes.borrow();
            for (r, chunk) in attic.chunks(cols).enumerate() {
                let mut spans = vec![Span::raw(" ")];
                for (c, a) in chunk.iter().enumerate() {
                    let i = r * cols + c;
                    let sel = if v.selected.contains(&i) { "●" } else { " " };
                    let (size, size_style) = match sizes.0.get(i).copied().flatten() {
                        _ if a.dir.is_none() => ("-".to_string(), dim),
                        Some(b) if b >= 1 << 30 => {
                            (crate::text::bytes(b), Style::new().fg(Color::Yellow))
                        }
                        Some(b) => (crate::text::bytes(b), dim),
                        None => ("…".to_string(), dim),
                    };
                    let on = v.cursor == i;
                    let st = |s: Style| if on { s.patch(cur) } else { s };
                    spans.push(Span::styled(
                        sel.to_string(),
                        Style::new().fg(Color::Yellow),
                    ));
                    spans.push(Span::styled(
                        format!(" {:<leaf_w$}  ", a.leaf()),
                        st(Style::new()),
                    ));
                    spans.push(Span::styled(format!("{size:>6}"), st(size_style)));
                    spans.push(Span::raw("   "));
                    if on {
                        cursor_line = lines.len();
                    }
                }
                lines.push(Line::from(spans));
            }
        }

        // Waves: the integrate history, one row per pass, built commits only.
        if !v.waves.is_empty() {
            lines.push(rule("waves (one per integrate, oldest first)", inner_w));
            let skip = v.waves.len().saturating_sub(WAVES_SHOWN);
            if skip > 0 {
                lines.push(Line::from(Span::styled(
                    format!("  … {skip} earlier wave(s)"),
                    dim,
                )));
            }
            for (n, wave) in v.waves.iter().enumerate().skip(skip) {
                let label = format!(
                    "   wave {:<3} on {}  ",
                    n + 1,
                    crate::git::short(&wave.base)
                );
                let tri_w = inner_w.saturating_sub(label.len() + 8).max(8);
                let mut spans = vec![Span::styled(label, dim)];
                spans.extend(triangles(&wave.built, tri_w, &v.cve_fix));
                spans.push(Span::styled(format!("  {}", plus(wave.built.len())), dim));
                lines.push(Line::from(spans));
            }
        }

        // The secure worker's stack: what it has ready for the user's branches.
        let n_attic = attic.len();
        if let Some(s) = &v.data.secure {
            lines.push(rule("secure (CVE commits the worker built)", inner_w));
            let mut line = secure_line(s, inner_w, &v.cve_fix);
            if v.cursor == n_attic {
                line = line.patch_style(cur);
                cursor_line = lines.len();
            }
            lines.push(line);
        }
        let mut first_row = n_attic + usize::from(v.data.secure.is_some());
        if v.items.contains(&Item::Release) {
            lines.push(rule("point release", inner_w));
            let mut line = Line::from(format!("  {}", self.releases.line()));
            if v.cursor == first_row {
                line = line.patch_style(cur);
                cursor_line = lines.len();
            }
            lines.push(line);
            first_row += 1;
        }

        // Branches, then the bottom line.
        lines.push(rule("branches", inner_w));
        let name_w = v
            .data
            .branches
            .iter()
            .map(|b| b.name.len())
            .max()
            .unwrap_or(0);
        let state_w = v
            .data
            .branches
            .iter()
            .map(|b| b.state().chars().count())
            .max()
            .unwrap_or(0);
        // The triangle column is as wide as the longest row needs, up to what the line leaves.
        let room = inner_w
            .saturating_sub(2 + 1 + name_w + 2 + 2 + 6 + 2 + state_w)
            .max(8);
        let tri_w = v
            .rows
            .iter()
            .chain(v.bottom.iter())
            .map(|&bi| v.data.branches[bi].marks.len())
            .max()
            .unwrap_or(0)
            .clamp(4, room);
        if v.rows.is_empty() && v.bottom.is_none() {
            lines.push(Line::from(Span::styled(
                "  no toboggan/* branches: nothing waiting to be merged",
                dim,
            )));
        }
        for (k, &bi) in v.rows.iter().enumerate() {
            let item = first_row + k;
            let mut line = self.branch_line(v, bi, name_w, tri_w, item);
            if v.cursor == item {
                line = line.patch_style(cur);
                cursor_line = lines.len();
            }
            lines.push(line);
        }
        if let Some(bi) = v.bottom {
            let item = first_row + v.rows.len();
            let into = format!(
                " into {} {}{} ",
                v.data.head_branch.as_deref().unwrap_or("(detached HEAD)"),
                crate::git::short(&v.data.head),
                v.data
                    .carried
                    .as_ref()
                    .map(|c| format!(" · +{} since {}", c.commits, origin_name(&c.origin)))
                    .unwrap_or_default()
            );
            let heavy = Style::new().fg(Color::White).add_modifier(Modifier::BOLD);
            let text = format!("══{into}");
            lines.push(Line::from(vec![
                Span::styled(text.clone(), heavy),
                Span::styled(
                    "═".repeat(inner_w.saturating_sub(text.chars().count())),
                    heavy,
                ),
            ]));
            let mut line = self.branch_line(v, bi, name_w, tri_w, item);
            if v.cursor == item {
                line = line.patch_style(cur);
                cursor_line = lines.len();
            }
            lines.push(line);
        }

        // Newest reports, for reference.
        if !v.data.reports.is_empty() {
            lines.push(rule("reports", inner_w));
            for r in &v.data.reports {
                lines.push(Line::from(Span::styled(format!("  {r}"), dim)));
            }
        }

        let next = self.overview_next(v);
        let next_lines = crate::text::wrap_words(&next, inner_w.saturating_sub(7));
        let keys = key_rows(&self.overview_keys(), inner_w);
        // A question stands right above the keys that answer it.
        let asked = if v.confirm.is_some() {
            crate::text::wrap_words(&v.question, inner_w.saturating_sub(2))
        } else {
            Vec::new()
        };
        let fixed = (1 + next_lines.len() + 1 + asked.len() + keys.len()) as u16;
        let body_h = lines.len() as u16;
        let h = (body_h + fixed + 2).min(area.height);
        let popup = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + (area.height - h) / 2,
            width: w,
            height: h,
        };
        frame.render_widget(ratatui::widgets::Clear, popup);
        let sel = v.selected.len();
        let title = if sel > 0 {
            format!(" Overview  {}  ({sel} selected) ", self.on_branch.title())
        } else {
            format!(" Overview  {} ", self.on_branch.title())
        };
        let block = Block::bordered().title(title);
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let [top, hint, body, sep, ask, bar] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(next_lines.len() as u16),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(asked.len() as u16),
            Constraint::Length(keys.len() as u16),
        ])
        .areas(inner);
        frame.render_widget(Paragraph::new(self.score_line(v)), top);
        let lead = Style::new()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let hint_lines: Vec<Line> = next_lines
            .into_iter()
            .enumerate()
            .map(|(i, l)| {
                let head = if i == 0 {
                    Span::styled(" NEXT ", lead)
                } else {
                    Span::raw("      ")
                };
                Line::from(vec![
                    head,
                    Span::raw(" "),
                    Span::styled(l, Style::new().fg(Color::White)),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(hint_lines), hint);
        let foot = if v.confirm.is_some() {
            "question"
        } else {
            "keys here"
        };
        frame.render_widget(Paragraph::new(rule(foot, inner_w)), sep);
        let yellow = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
        let asked: Vec<Line> = asked
            .into_iter()
            .map(|l| Line::from(Span::styled(format!(" {l}"), yellow)))
            .collect();
        frame.render_widget(Paragraph::new(asked), ask);
        frame.render_widget(Paragraph::new(keys), bar);
        let visible = body.height as usize;
        let scroll = (cursor_line + 1).saturating_sub(visible);
        frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), body);
    }

    /// `M` from the list: ask, then merge (`do_merge`).
    pub(super) fn request_merge(&mut self) {
        if let Some(action) = self.merge_plan() {
            self.confirm_merge = Some(action);
        }
    }

    /// What `M` would do now (docs/verbs.md M1, M2), with its `y / n` question shown; `None`
    /// (and the reason shown) when there is nothing to merge or a merge cannot go ahead.
    pub(super) fn merge_plan(&mut self) -> Option<MergeAction> {
        let repo = self.cat.repo.clone();
        match crate::merge::blocker(&repo) {
            Ok(Some(why)) => {
                self.say(format!("cannot merge: {why}"), true);
                return None;
            }
            Err(e) => {
                self.say(format!("cannot merge: {e:#}"), true);
                return None;
            }
            Ok(None) => {}
        }
        if self.blocked_by_job(true) {
            self.say(
                "a job is running: wait for it, or stop it ('x' in 'S' stops a sweep), first",
                true,
            );
            return None;
        }
        let into = crate::merge::current_branch(&repo).unwrap_or_default();
        let way = match crate::merge::way(&repo) {
            Ok(Some(w)) => w,
            Ok(None) => {
                self.say(
                    format!(
                        "nothing to merge: no live batch or result has a commit {into} lacks ('R' \
                         in 'V' brings one back from the attic)"
                    ),
                    true,
                );
                return None;
            }
            Err(e) => {
                self.say(format!("cannot merge: {e:#}"), true);
                return None;
            }
        };
        if let crate::merge::Way::Result(branch) = way {
            self.say(
                format!(
                    "merge {branch} (built, holds every batch) into {into} as a merge commit? \
                     y / n"
                ),
                false,
            );
            return Some(MergeAction::Result(branch));
        }
        if self.build_cmd.is_none() {
            self.say(
                "the batches need integrating before a merge, and there is no build command: \
                 set BKT_BUILD_CMD or pass --build-cmd",
                true,
            );
            return None;
        }
        self.say(
            format!(
                "not everything staged is integrated and built on {into}: integrate strictly \
                 (any conflict or break stops it, nothing merged), then merge if it builds? y / n"
            ),
            false,
        );
        Some(MergeAction::IntegrateFirst)
    }

    /// Carry out a confirmed `M`.
    pub(super) fn do_merge(&mut self, action: MergeAction) {
        match action {
            MergeAction::Result(branch) => {
                self.merge_branch(&branch);
            }
            MergeAction::IntegrateFirst => {
                if let Err(e) = self.start_squish_with(&[], super::integrate::Combine::Merge) {
                    self.say(format!("could not start the integrate: {e:#}"), true);
                }
            }
        }
    }

    /// Merge `branch`, a built result, into the checked-out branch (docs/verbs.md M1, M3-M5);
    /// returns whether it merged. What the checked-out branch now holds is retired to the attic.
    pub(super) fn merge_branch(&mut self, branch: &str) -> bool {
        // The base after a merge is the newest commit merged, never the merge commit
        // (`work::base_of`). A list kept working on the integrated branch is there already; one on
        // the checked-out branch moves there (`follow_head`).
        let follows =
            crate::work::resolve_base(&self.cat.repo, "HEAD").is_ok_and(|h| h == self.cat.base);
        // The lit `V` is read again after the merge.
        self.finalize.replace((None, String::new(), false));
        match crate::merge::merge(&self.cat.repo, branch, false) {
            Ok(m) => {
                let newest = crate::work::base_of(&self.cat.repo, &m.head).unwrap_or_default();
                let next = if follows || newest == self.cat.base {
                    format!(
                        "the base is {}, the newest commit merged",
                        crate::git::short(&newest)
                    )
                } else {
                    format!(
                        "the list stays on {}, where it was working",
                        crate::git::short(&self.cat.base)
                    )
                };
                let retired = if m.retired.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; {} branch(es) it holds retired to the attic",
                        m.retired.len()
                    )
                };
                self.load_chain();
                self.say(
                    format!(
                        "merged {branch} into {} ({} commit(s), merge {}){}{retired}; nothing \
                         pushed, 'u' in 'V' undoes it.  {next}",
                        m.into,
                        m.commits,
                        crate::git::short(&m.head),
                        m.carried_note()
                            .map(|n| format!("; {n}"))
                            .unwrap_or_default()
                    ),
                    false,
                );
                true
            }
            Err(e) => {
                self.say(format!("{e:#}"), true);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(base: &str, src: &str, dir: &str, outcome: &str) -> crate::integrate::StackRecord {
        serde_json::from_str(&format!(
            r#"{{"base":"{base}","commit":"c-{src}","source":"{src}","direction":"{dir}",
                "short":"x","subject":"x","outcome":"{outcome}"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn history_splits_into_waves_and_scores_newest_outcomes() {
        let recs = vec![
            rec("b1", "u1", "pick", "built"),
            rec("b1", "u2", "pick", "breaks"),
            rec("b1", "t1", "revert", "built"),
            // The next pass on the same base replays u1 again: a new wave.
            rec("b1", "u1", "pick", "built"),
            rec("b1", "u2", "pick", "built"),
            // A pass on another base.
            rec("b2", "u3", "pick", "conflict"),
            rec("b2", "u4", "pick", "built"),
        ];
        let w = waves(&recs);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].built.len(), 2);
        assert_eq!(w[1].built.len(), 2);
        assert_eq!(w[2].base, "b2");
        let cve: HashMap<String, Vec<String>> = [
            ("u1".to_string(), vec!["CVE-1".to_string()]),
            (
                "u4".to_string(),
                vec!["CVE-1".to_string(), "CVE-2".to_string()],
            ),
        ]
        .into();
        let s = score(&recs, &cve);
        assert_eq!(s.cves_fixed, 2);
        assert_eq!(s.reverts, 1);
        // u2 broke once and built later: its newest outcome counts, so only u3 is dropped.
        assert_eq!((s.breaks, s.conflicts), (0, 1));
    }

    #[test]
    fn long_rows_compress_to_counts_per_colour() {
        let cve: HashMap<String, Vec<String>> = [("a".to_string(), vec![])].into();
        let marks = vec![
            (Some("a".to_string()), Direction::Pick),
            (Some("b".to_string()), Direction::Pick),
            (Some("c".to_string()), Direction::Pick),
            (Some("d".to_string()), Direction::Revert),
        ];
        let text = |w| -> String {
            triangles(&marks, w, &cve)
                .iter()
                .map(|s| s.content.to_string())
                .collect()
        };
        assert_eq!(text(4), "▲▲▲▼");
        assert_eq!(text(3), "▲×1 ▲×2 ▼×1");
    }
}
