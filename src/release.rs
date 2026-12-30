// Moves to point releases, one at a time (docs/verbs.md, Point release).
//
// `list` names the releases of the upstream above the one the tree's code stands at, each with what
// a merge of it leaves to decide and the CVEs whose missing fix it brings. The merge base is the
// upstream commit closest to the tree by content (`point_release`), the same for every release.
//
// `merge` makes the merge commit of one release. Conflicts are decided on the resolve screen, in
// the resolve work tree, and rerere records them, so a merge made again asks only for what is new.
// The commit is kept under `refs/toboggan/release/<version>`; no branch moves. `pull` takes it from
// there as it takes fetched commits: it builds the merge, then the stack on it, and moves the work
// branch only when both build.
//
// `list` is kept in `<git-common-dir>/benos-kernel-tool/releases.json` for the work branch's commit
// and the upstream's tip.

mod files;
mod past;
mod unused;

pub use past::{again, again_with, flip, past, Past};

pub use files::Count;
use files::{File, Files};

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::annotate::CveIndex;
use crate::code_check::{self, Finding};
use crate::gate::{self, ns};
use crate::picks::{Judge, Pick};
use crate::point_release::{self, Conflict};
use crate::resolve::{self, Finish};
use crate::{conflict, git, mend, peek, settle};

/// One release above the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    /// The last upstream commit before the next release.
    pub sha: String,
    /// What a merge from where the code stands leaves to decide, after the rules (`settle`).
    pub conflicts: Vec<Conflict>,
    /// What the rules decide of it.
    pub settled: Count,
    /// Reverts in the tree of commits this release builds on. The files where they are in the way
    /// are not among the conflicts: the merge takes the commits back in, when that is agreed to.
    pub reverts: Vec<Revert>,
    /// CVEs of the tree whose missing fix is in this release or one before it. `None` without CVE
    /// records.
    pub closes: Option<usize>,
}

/// A revert in the tree that is in the way of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revert {
    pub sha: String,
    /// The subject of the commit it reverts.
    pub of: String,
}

impl Revert {
    fn new(repo: &Path, sha: &str) -> Result<Revert> {
        let message = git::message(repo, sha)?;
        let subject = message.lines().next().unwrap_or("");
        let of = subject
            .strip_prefix("Revert \"")
            .and_then(|s| s.strip_suffix('"'));
        Ok(Revert {
            sha: sha.to_string(),
            of: of.unwrap_or(subject).to_string(),
        })
    }
}

impl Release {
    /// The reverts in the way, for a question or a message: `a, b`.
    pub fn reverted(&self) -> String {
        let one = |r: &Revert| format!("\"{}\" ({})", r.of, git::short(&r.sha));
        self.reverts.iter().map(one).collect::<Vec<_>>().join(", ")
    }

    /// Places to decide in all; a file without conflict markers counts as one.
    pub fn places(&self) -> usize {
        self.conflicts.iter().map(|c| c.places.max(1)).sum()
    }

    /// `5 files to decide (9 places), closes 312 CVEs`.
    pub fn line(&self) -> String {
        let n = self.conflicts.len();
        let mut s = match n {
            0 => "no conflicts".to_string(),
            1 => format!("1 file to decide ({} place(s))", self.places()),
            _ => format!("{n} files to decide ({} places)", self.places()),
        };
        if self.settled.files > 0 {
            s += &format!(", {} settled by rule", self.settled.files);
        }
        if !self.reverts.is_empty() {
            s += &format!(", {} revert(s) in the way", self.reverts.len());
        }
        if let Some(c) = self.closes {
            s += &format!(", closes {c} CVEs");
        }
        s
    }
}

/// Counted up with the rules: a list made with fewer of them is made again.
const RULES: u32 = 1;

/// The releases above the tree at `work`, the next one first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Releases {
    pub work: String,
    /// The upstream's tip.
    pub upstream: String,
    /// The upstream commit whose files are closest to the tree's: where the code stands.
    pub from: String,
    pub from_version: String,
    pub list: Vec<Release>,
    /// Whether CVE records were given.
    counted: bool,
    /// The compiled set the rules went by (`Given::files`).
    #[serde(default)]
    compiled: u64,
    /// `RULES` when it was made.
    #[serde(default)]
    rules: u32,
}

/// What the list is made with, where it is known.
#[derive(Clone, Copy, Default)]
pub struct Given<'a> {
    pub cves: Option<&'a CveIndex>,
    /// Files the last build read; the rules leave the others to the release.
    pub compiled: Option<&'a HashSet<String>>,
}

impl Given<'_> {
    /// A number for the compiled set, another one when a file comes or goes.
    fn files(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let one = |path: &String| {
            let mut h = std::hash::DefaultHasher::new();
            path.hash(&mut h);
            h.finish()
        };
        let all = self.compiled.into_iter().flatten().map(one);
        all.fold(0, u64::wrapping_add)
    }
}

fn path(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("releases.json"))
}

/// The list made earlier for `work` and the upstream's tip `upstream`, when there is one.
pub fn known(repo: &Path, work: &str, upstream: &str, given: Given) -> Option<Releases> {
    let text = std::fs::read(path(repo).ok()?).ok()?;
    let r: Releases = serde_json::from_slice(&text).ok()?;
    let holds = r.work == work && r.upstream == upstream && (r.counted || given.cves.is_none());
    (holds && r.compiled == given.files() && r.rules == RULES).then_some(r)
}

/// The last commit of each release on the upstream's first-parent line above `joined`, oldest
/// first. Android's branch follows the merge of a release with the commits it needs to build, so
/// the state just before the next merge is the one to take.
fn brought(repo: &Path, joined: Option<&str>, tip: &str) -> Result<Vec<(String, String)>> {
    let spec = joined.map_or(tip.to_string(), |j| format!("{j}..{tip}"));
    let args = ["rev-list", "--first-parent", "--reverse", &spec, "--"];
    let out = git::git_out(repo, &[&args[..], &["Makefile"]].concat())?;
    let mut found: BTreeMap<Vec<u32>, (String, String)> = BTreeMap::new();
    for sha in out.lines() {
        let Ok(v) = point_release::version(repo, sha) else {
            continue;
        };
        let first = (v.clone(), sha.to_string());
        found.entry(code_check::version(&v)).or_insert(first);
    }
    let first: Vec<(String, String)> = found.into_values().collect();
    let mut last = Vec::new();
    for (i, (v, _)) in first.iter().enumerate() {
        let sha = match first.get(i + 1) {
            Some((_, next)) => git::resolve(repo, &format!("{next}^1"))?,
            None => tip.to_string(),
        };
        last.push((v.clone(), sha));
    }
    Ok(last)
}

/// The releases of `upstream` above the tree at `work`: read from the last run where it still
/// holds.
pub fn list(repo: &Path, work: &str, upstream: &str, given: Given) -> Result<Releases> {
    find(repo, work, upstream, given, None)
}

/// The releases up to `version`, only that one looked at when no list is kept: what a merge needs.
pub fn upto(
    repo: &Path,
    work: &str,
    upstream: &str,
    given: Given,
    version: &str,
) -> Result<Releases> {
    find(repo, work, upstream, given, Some(version))
}

fn find(
    repo: &Path,
    work: &str,
    upstream: &str,
    given: Given,
    only: Option<&str>,
) -> Result<Releases> {
    let work = git::resolve(repo, work)?;
    let tip = git::resolve(repo, upstream)?;
    if let Some(r) = known(repo, &work, &tip, given) {
        return Ok(r);
    }
    let joined = git::merge_base(repo, &work, &tip).ok();
    let mut r = Releases {
        from: tip.clone(),
        from_version: point_release::version(repo, &tip)?,
        list: Vec::new(),
        counted: given.cves.is_some(),
        compiled: given.files(),
        rules: RULES,
        work,
        upstream: tip,
    };
    if joined.as_deref() == Some(r.upstream.as_str()) {
        return Ok(r);
    }
    r.from = point_release::closest(repo, &r.work, &r.upstream, joined.as_deref())?.0;
    r.from_version = point_release::version(repo, &r.from)?;
    let stands = code_check::version(&r.from_version);
    let mut above = brought(repo, joined.as_deref(), &r.upstream)?;
    above.retain(|(v, _)| code_check::version(v) > stands);
    // The release each CVE's missing fix is in.
    let missing: Option<Vec<Vec<u32>>> = match given.cves.filter(|_| only.is_none()) {
        Some(i) => Some(
            code_check::check(repo, &r.work, Some(&r.upstream), i.dyads(), None)?
                .into_iter()
                .filter(|c| c.finding == Finding::Missing)
                .filter_map(|c| c.fix.map(|(v, _)| code_check::version(&v)))
                .collect(),
        ),
        None => None,
    };
    let shas: Vec<String> = above.iter().map(|(_, s)| s.clone()).collect();
    let files = Files::new(repo, &r.from, &r.work, &shas, given.compiled)?;
    let one = |(version, sha): &(String, String)| -> Result<Release> {
        let found = match only {
            Some(v) if v != version => Vec::new(),
            _ => files.trial(sha)?.1,
        };
        let ruled = || found.iter().filter(|f| f.open == 0);
        let left = |f: &&File| f.open > 0 && f.reverts.is_empty();
        let open = found.iter().filter(left).map(|f| Conflict {
            path: f.path.clone(),
            places: f.open,
        });
        let mut reverts: Vec<Revert> = Vec::new();
        for sha in found.iter().flat_map(|f| &f.reverts) {
            if !reverts.iter().any(|r| r.sha == *sha) {
                reverts.push(Revert::new(repo, sha)?);
            }
        }
        let at = code_check::version(version);
        Ok(Release {
            conflicts: open.collect(),
            reverts,
            settled: Count {
                files: ruled().count(),
                places: ruled().map(|f| f.settled.len()).sum(),
            },
            closes: missing
                .as_ref()
                .map(|m| m.iter().filter(|v| **v <= at).count()),
            version: version.clone(),
            sha: sha.clone(),
        })
    };
    let some = |c: &[(String, String)]| -> Result<Vec<Release>> { c.iter().map(one).collect() };
    let chunk = above.len().div_ceil(crate::config::jobs().max(1)).max(1);
    let lists: Vec<Result<Vec<Release>>> = std::thread::scope(|sc| {
        let handles: Vec<_> = above.chunks(chunk).map(|c| sc.spawn(|| some(c))).collect();
        let done = handles.into_iter().map(|h| h.join());
        done.map(|h| h.expect("a trial merge does not panic"))
            .collect()
    });
    for l in lists {
        r.list.extend(l?);
    }
    if only.is_some() {
        return Ok(r);
    }
    let path = path(repo)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&path, serde_json::to_vec(&r)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(r)
}

impl Releases {
    /// The release named `version`.
    pub fn find(&self, version: &str) -> Result<&Release> {
        let found = self.list.iter().find(|r| r.version == version);
        found.with_context(|| match (self.list.first(), self.list.last()) {
            (Some(a), Some(b)) => {
                format!("{version} is not one of {} to {}", a.version, b.version)
            }
            _ => format!("the upstream has no release above {}", self.from_version),
        })
    }

    /// The list as text, the next release first.
    pub fn text(&self) -> String {
        let mut o = format!(
            "the code of {} stands at {} ({})\n",
            git::short(&self.work),
            self.from_version,
            git::short(&self.from)
        );
        for r in &self.list {
            o += &format!("{:<9} {}\n", r.version, r.line());
        }
        o
    }
}

/// Where the merge of a release is kept.
pub fn ref_name(version: &str) -> String {
    format!("{}release/{version}", ns::PRIVATE_PREFIX)
}

/// Whether `name` is where a release merge is kept.
pub fn is_kept(name: &str) -> bool {
    name.starts_with(&ref_name(""))
}

/// What to do when the merge kept as `name` does not build; `None` for any other revision.
pub fn how_to_mend(name: &str) -> Option<String> {
    let version = name.strip_prefix(&ref_name(""))?;
    Some(format!(
        "to go on: git switch -c mend-{version} {name}, commit what the build needs, go back to the \
         work branch, then toboggan point-release --to {version} --with mend-{version}"
    ))
}

/// The merge of `release` onto `work` made earlier, commits added on top of it included.
pub fn ready(repo: &Path, work: &str, release: &Release) -> Result<Option<String>> {
    let name = ref_name(&release.version);
    let Some(sha) = git::ref_value(repo, &name)? else {
        return Ok(None);
    };
    let holds = |c: &str| git::is_ancestor(repo, c, &sha);
    Ok((holds(work)? && holds(&release.sha)?).then_some(name))
}

/// Take `rev`, a commit on top of a merge of `release` (its build fixes), as the merge of it.
pub fn adopt(repo: &Path, work: &str, release: &Release, rev: &str) -> Result<String> {
    let sha = git::resolve(repo, rev)?;
    for (what, c) in [
        ("the work branch", work),
        (&release.version, release.sha.as_str()),
    ] {
        if !git::is_ancestor(repo, c, &sha)? {
            bail!("{rev} does not hold {what} ({})", git::short(c));
        }
    }
    keep(repo, &release.version, &sha)
}

fn keep(repo: &Path, version: &str, sha: &str) -> Result<String> {
    let name = ref_name(version);
    gate::place_branch(repo, &name, sha, &format!("merge {version}"))?.ok()?;
    Ok(name)
}

/// The merge kept as `name` with a commit on top that mends what its build broke, as far as a rule
/// answers for it: the new commit, kept under the same name, and one line for each file. The lines
/// are added to the release's report. `None` when no rule answers, or `name` is no release merge.
pub fn mend(repo: &Path, name: &str, log: &str) -> Result<Option<(String, Vec<String>)>> {
    let Some(version) = name.strip_prefix(&ref_name("")) else {
        return Ok(None);
    };
    let target = git::resolve(repo, name)?;
    let Some((sha, mends)) = mend::mend(repo, &target, log)? else {
        return Ok(None);
    };
    keep(repo, version, &sha)?;
    let at = report_path(repo, version)?;
    let before = std::fs::read_to_string(&at).unwrap_or_default();
    std::fs::write(&at, before + &mend::report(&mends))
        .with_context(|| format!("writing {}", at.display()))?;
    let lines = mends.iter().map(|m| format!("{}: {}", m.path, m.why));
    Ok(Some((sha, lines.collect())))
}

/// Where the decisions of the rules for the merge of `version` are written, each with its reason
/// and lines.
pub fn report_path(repo: &Path, version: &str) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("release")
        .join(format!("{version}.txt")))
}

/// How `merge` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merged {
    /// The merge is kept under this ref.
    Kept(String),
    /// The conflicts are not all decided; those that were recorded are not asked for again.
    Open(Finish),
}

fn trial(repo: &Path, all: &Releases, one: &Release, given: Given) -> Result<(String, Vec<File>)> {
    let below = all.list.iter().take_while(|r| r.sha != one.sha);
    let shas: Vec<String> = below.chain([one]).map(|r| r.sha.clone()).collect();
    Files::new(repo, &all.from, &all.work, &shas, given.compiled)?.trial(&one.sha)
}

/// What the rules would decide in the merge of `release`, line by line, and what they leave open.
/// Nothing is merged.
pub fn preview(
    repo: &Path,
    releases: &Releases,
    release: &Release,
    given: Given,
) -> Result<String> {
    let (_, files) = trial(repo, releases, release, given)?;
    let mut o = files::report(&files);
    let open: Vec<&File> = files.iter().filter(|f| f.open > 0).collect();
    o += &format!("left to decide: {} file(s)\n", open.len());
    let text = |f: &&File| Some((f.path.clone(), f.content.clone()?));
    let contents: Vec<(String, Vec<u8>)> = open.iter().filter_map(text).collect();
    let peeks = peek::look(repo, &contents, Some(&release.version));
    for f in open {
        o += &format!("  {} ({} place(s))\n", f.path, f.open);
        for sha in &f.reverts {
            let r = Revert::new(repo, sha)?;
            o += &format!(
                "    the tree reverted \"{}\" ({}), which the release has and builds on\n",
                r.of,
                git::short(sha)
            );
        }
        for (i, place) in peeks.get(&f.path).into_iter().flatten().enumerate() {
            for p in place {
                o += &format!("    place {}: {}\n", i + 1, p.text().join("\n    "));
            }
        }
    }
    Ok(o)
}

/// A commit on top of `work` for each of `reverts`, the newest first, that takes the reverted
/// commit back in. One whose lines were changed since is left as it is.
fn take_back(repo: &Path, work: &str, reverts: &[Revert]) -> Result<String> {
    let newest = git::order_newest_first(
        repo,
        &reverts.iter().map(|r| r.sha.clone()).collect::<Vec<_>>(),
    )?;
    let mut tip = work.to_string();
    for sha in newest {
        // The tree before the revert, as a change made on top of it.
        let before = git::commit_tree(repo, &format!("{sha}^^{{tree}}"), &[&sha], "before")?;
        let (tree, conflicts) = git::merge_tree_from(repo, &sha, &tip, &before)?;
        if !conflicts.is_empty() {
            continue;
        }
        let subject = git::message(repo, &sha)?;
        let subject = subject.lines().next().unwrap_or("");
        let message = format!(
            "Revert \"{subject}\"\n\nThis reverts commit {sha}.\n\nThe release merged next builds on the \
             commit it took out."
        );
        tip = git::commit_tree(repo, &tree, &[&tip], &message)?;
    }
    Ok(tip)
}

/// Git merges from the last common commit. A commit that holds the files of `work` and has `from`, the
/// merge base chosen by content, as its parent makes it start from there.
fn stand_in(repo: &Path, work: &str, from: &str) -> Result<String> {
    git::commit_tree(
        repo,
        &format!("{work}^{{tree}}"),
        &[from],
        &format!("the tree of {}", git::short(work)),
    )
}

/// How a merge of a release is made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wish {
    /// Undo the reverts in the way of the release first, each in a commit of its own.
    pub take_in: bool,
    /// Make it anew where one is kept, and ask for everything that was picked by hand before.
    pub afresh: bool,
}

/// Merge `release` into the tree of `releases`: the rules first, the rest on the resolve screen. A
/// merge kept earlier for the same work branch is used as it is unless `wish` says otherwise.
pub fn merge(
    repo: &Path,
    releases: &Releases,
    release: &Release,
    given: Given,
    wish: Wish,
) -> Result<Merged> {
    let ours = format!("tree {}", git::short(&releases.work));
    let theirs = format!("release {}", release.version);
    merge_with(repo, releases, release, given, wish, |s, merging| {
        resolve::decide(s, &s.files, &ours, &theirs, Some(merging))
    })
}

/// `merge` with the files of the session decided by `decide`, which records them. It is not called
/// when no file is left to decide.
pub fn merge_with(
    repo: &Path,
    releases: &Releases,
    release: &Release,
    given: Given,
    wish: Wish,
    decide: impl FnOnce(&resolve::Session, &resolve::Merging) -> Result<Finish>,
) -> Result<Merged> {
    if !wish.afresh {
        if let Some(name) = ready(repo, &releases.work, release)? {
            return Ok(Merged::Kept(name));
        }
    }
    let mut releases = releases.clone();
    if wish.take_in && !release.reverts.is_empty() {
        releases.work = take_back(repo, &releases.work, &release.reverts)?;
    }
    let releases = &releases;
    let (work, version) = (&releases.work, &release.version);
    let (tree, files) = trial(repo, releases, release, given)?;
    let (tree, decided, ruled) = if files.is_empty() {
        (tree, Vec::new(), files)
    } else {
        let stand_in = stand_in(repo, work, &releases.from)?;
        let mut s = resolve::open_merge(repo, &release.sha, &stand_in)?;
        // What a person decided earlier (rerere) stands before what a rule says, unless the merge is
        // made afresh.
        let mut recorded = s.recorded()?;
        let (ruled, by_hand): (Vec<File>, Vec<File>) = files
            .into_iter()
            .partition(|f| f.open == 0 && (wish.afresh || !recorded.contains(&f.path)));
        let settled = |path: &String| ruled.iter().any(|f| f.path == *path);
        s.forget(
            &recorded
                .iter()
                .filter(|p| settled(p))
                .cloned()
                .collect::<Vec<_>>(),
        )?;
        recorded.retain(|p| !settled(p));
        let write = |s: &resolve::Session, f: &File| -> Result<()> {
            let at = s.path().join(&f.path);
            match &f.content {
                Some(c) => {
                    std::fs::write(&at, c).with_context(|| format!("writing {}", at.display()))?
                }
                None => drop(std::fs::remove_file(&at)),
            }
            for e in &f.elsewhere {
                let at = s.path().join(&e.path);
                let text = std::fs::read_to_string(&at)
                    .with_context(|| format!("reading {}", at.display()))?;
                let (text, _) = settle::put_there(&text, e)
                    .with_context(|| format!("the lines to change are gone from {}", e.path))?;
                std::fs::write(&at, text).with_context(|| format!("writing {}", at.display()))?;
                git::git_out(s.path(), &["add", "--", &e.path])?;
            }
            Ok(())
        };
        let judge = Judge {
            repo,
            work,
            from: &releases.from,
            release: &release.sha,
            cves: given.cves,
        };
        let mut earlier = Vec::new();
        for f in by_hand.iter().filter(|f| recorded.contains(&f.path)) {
            if let (Some(c), Ok(is)) = (&f.content, std::fs::read(s.path().join(&f.path))) {
                earlier.push((f.path.as_str(), c.as_slice(), is));
            }
        }
        // A recorded pick is used without a question, so it has to pass the check.
        let mut before = judge.all(&earlier);
        let asked = |path: &String| {
            let worse = |p: &Pick| p.doubtful() && p.place.better().is_some();
            before
                .iter()
                .any(|p| p.path == *path && (wish.afresh || worse(p)))
        };
        let (again, stand): (Vec<String>, Vec<String>) = recorded.into_iter().partition(asked);
        before.retain(|p| again.contains(&p.path));
        s.forget(&again)?;
        for path in &stand {
            git::git_out(s.path(), &["add", "-A", "--", path])?;
        }
        // Only what a person decides is recorded. A rule answers anew each time.
        s.files.retain(|p| !stand.contains(p) && !settled(p));
        for f in by_hand.iter().filter(|f| s.files.contains(&f.path)) {
            write(&s, f)?;
        }
        if !s.files.is_empty() {
            let merging = resolve::Merging {
                version,
                judge,
                before,
            };
            match decide(&s, &merging)? {
                Finish::Clean | Finish::Recorded { .. } => {}
                left => return Ok(Merged::Open(left)),
            }
        }
        for f in &ruled {
            write(&s, f)?;
            git::git_out(s.path(), &["add", "-A", "--", &f.path])?;
        }
        let decided: Vec<String> = by_hand.into_iter().map(|f| f.path).collect();
        let tree = git::git_out(s.path(), &["write-tree"])?;
        (tree.trim().to_string(), decided, ruled)
    };
    let mut message = format!(
        "Merge {version} into {}\n\nMerge base: {} ({}), the upstream commit closest to the tree by \
         content.\n",
        crate::work::label(repo),
        git::short(&releases.from),
        releases.from_version
    );
    if !decided.is_empty() {
        message += "\nConflicts decided in:\n";
        for f in &decided {
            message += &format!("  {f}\n");
        }
    }
    if !ruled.is_empty() {
        message += "\nSettled by rule:\n";
        for f in &ruled {
            let mut why: Vec<&str> = f.settled.iter().map(|s| s.rule.why()).collect();
            why.dedup();
            message += &format!("  {}: {}\n", f.path, why.join("; "));
        }
    }
    let sha = git::commit_tree(repo, &tree, &[work, &release.sha], &message)?;
    // A marker left behind would only show as a build error far away from its cause.
    for f in decided.iter().chain(ruled.iter().map(|f| &f.path)) {
        let blob = git::run(repo, &["cat-file", "blob", &format!("{sha}:{f}")])?;
        if blob.status.success() && conflict::has_markers(&blob.stdout) {
            bail!("{f} still holds conflict markers; nothing was kept");
        }
    }
    let at = report_path(repo, version)?;
    if let Some(d) = at.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&at, files::report(&ruled))?;
    Ok(Merged::Kept(keep(repo, version, &sha)?))
}
