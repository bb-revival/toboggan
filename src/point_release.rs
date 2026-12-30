// The plan of a move to a point release.
//
// A vendor tree takes upstream releases in bulk commits, so its history joins the upstream's far
// below the release its code is at. A merge from there meets everything the bulk commits brought a
// second time. The plan therefore looks for the upstream commit whose files are closest to the
// tree's and merges from that one.
//
// A merge takes the tree's side wherever the upstream has not changed since the merge base. An
// upstream commit below the base that the tree lacks, because a bulk commit missed it or a revert
// took it out, therefore stays missing without a word. These commits are listed beside the
// conflicts.
//
// Only objects are written: no ref, index or work tree changes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::{bail, Result};

use crate::code_check::{self, Finding};
use crate::{catalog, conflict, git};

/// Points looked at in one pass over a line of commits.
const SAMPLES: usize = 24;

/// Side lines searched, those that begin closest to the tree first.
const SIDE_LINES: usize = 8;

/// Commits below the best one of the first-parent line from which side lines are looked for.
const BELOW: usize = 50;

/// An upstream commit below the merge base whose change is not in the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lacking {
    pub sha: String,
    pub subject: String,
    /// The commit of the tree's history that names it as reverted.
    pub reverted_by: Option<String>,
}

/// A file the trial merge leaves to decide.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Conflict {
    pub path: String,
    /// Places with conflict markers. None when one side deleted or renamed the file, or it is
    /// binary.
    pub places: usize,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub base: String,
    pub base_version: String,
    pub target: String,
    pub target_version: String,
    /// Where the histories join, when they do.
    pub joined: Option<String>,
    /// The upstream commit closest to the tree by content, and how many of its files differ.
    pub from: String,
    pub from_version: String,
    pub apart: usize,
    pub lacking: Vec<Lacking>,
    /// The tree of the trial merge, conflict markers included.
    pub merged: String,
    pub conflicts: Vec<Conflict>,
}

pub(crate) fn version(repo: &Path, rev: &str) -> Result<String> {
    let (series, sub) = code_check::version_at(repo, rev)?;
    Ok(format!("{series}.{sub}"))
}

/// The commit `to` names. A version is the last commit of the upstream's first-parent line that has
/// it: Android's branch follows the merge of a release with the commits it needs to build.
fn target(repo: &Path, upstream: &str, to: Option<&str>) -> Result<String> {
    let tip = git::resolve(repo, upstream)?;
    let Some(to) = to else { return Ok(tip) };
    let want = code_check::version(to);
    if want.len() != 3 {
        let rev = git::resolve(repo, to)?;
        if !git::is_ancestor(repo, &rev, &tip)? {
            bail!("{to} is not in the history of {upstream}");
        }
        return Ok(rev);
    }
    let line = git::first_parent_line(repo, &tip)?;
    // Versions only rise along the line, so the last commit not above the wanted one is found by
    // halving. A commit without a readable Makefile counts as older.
    let at = |i: usize| {
        let v = version(repo, &line[i]).unwrap_or_default();
        code_check::version(&v)
    };
    let above = line_partition(line.len(), |i| at(i) > want);
    if above < line.len() && at(above) == want {
        return Ok(line[above].clone());
    }
    match above.checked_sub(1) {
        Some(i) => bail!(
            "{upstream} has no {to}: it goes from below it to {}",
            version(repo, &line[i])?
        ),
        None => bail!(
            "{upstream} ends at {}, below {to}; fetch it first",
            version(repo, &tip)?
        ),
    }
}

/// The number of leading indexes of `0..n` for which `holds`, given that they come first.
fn line_partition(n: usize, holds: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if holds(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// The index of the smallest `score` in `0..n`: a coarse pass, then finer ones around the best. The
/// distance falls towards the closest commit and rises after it, with small local steps that the
/// width of the finer passes covers.
fn lowest(n: usize, score: &(dyn Fn(&[usize]) -> Result<Vec<usize>> + '_)) -> Result<usize> {
    let mut known: HashMap<usize, usize> = HashMap::new();
    let (mut lo, mut hi) = (0, n);
    loop {
        let step = (hi - lo).div_ceil(SAMPLES).max(1);
        let mut at: Vec<usize> = (lo..hi).step_by(step).collect();
        at.push(hi - 1);
        at.retain(|i| !known.contains_key(i));
        at.dedup();
        for (i, s) in at.iter().zip(score(&at)?) {
            known.insert(*i, s);
        }
        let best = known.iter().map(|(i, s)| (*s, *i)).min();
        let Some((_, best)) = best else {
            bail!("no commits to compare with");
        };
        if step == 1 {
            return Ok(best);
        }
        lo = best.saturating_sub(2 * step);
        hi = (best + 2 * step + 1).min(n);
    }
}

/// `git::files_apart` for every commit of `shas`, over several processes.
fn distances(repo: &Path, ours: &str, shas: &[&str]) -> Result<Vec<usize>> {
    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunk = shas.len().div_ceil(jobs).max(1);
    std::thread::scope(|sc| {
        let one = |c: &[&str]| -> Result<Vec<usize>> {
            c.iter().map(|s| git::files_apart(repo, s, ours)).collect()
        };
        let handles: Vec<_> = shas
            .chunks(chunk)
            .map(|c| sc.spawn(move || one(c)))
            .collect();
        let mut out = Vec::new();
        for h in handles {
            out.extend(h.join().expect("a comparison does not panic")?);
        }
        Ok(out)
    })
}

/// The lines of first parents that make up `spec`, each newest first: every commit belongs to one.
fn lines(repo: &Path, spec: &str) -> Result<Vec<Vec<String>>> {
    let args = ["rev-list", "--topo-order", "--parents", spec];
    let out = git::git_out(repo, &args)?;
    let mut lines: Vec<Vec<String>> = Vec::new();
    // The line that waits for a commit as its next one.
    let mut next: HashMap<&str, usize> = HashMap::new();
    for l in out.lines() {
        let mut ids = l.split_whitespace();
        let Some(sha) = ids.next() else { continue };
        let i = next.remove(sha).unwrap_or_else(|| {
            lines.push(Vec::new());
            lines.len() - 1
        });
        lines[i].push(sha.to_string());
        if let Some(first) = ids.next() {
            next.entry(first).or_insert(i);
        }
    }
    Ok(lines)
}

/// The commit of `target`'s history, above `floor`, whose files are closest to those of `ours`, and
/// the number of files that differ.
///
/// The first-parent line is searched first. The commit the tree was made from may stand on a
/// release branch, which joins that line only much later and over other branches. So the side lines
/// that begin near the best commit are searched as well.
///
/// Where `ours` names the version of `floor`, the last commit of `target` it merged, the merge is
/// taken at its word. A later commit can still be closer, when picks brought some of the files up
/// to it, and what the tree lacks of the others would then count as taken.
pub(crate) fn closest(
    repo: &Path,
    ours: &str,
    target: &str,
    floor: Option<&str>,
) -> Result<(String, usize)> {
    if let Some(f) = floor {
        let named = |rev: &str| version(repo, rev).ok();
        if named(ours).is_some_and(|v| named(f) == Some(v)) {
            return Ok((f.to_string(), distances(repo, ours, &[f])?[0]));
        }
    }
    let best_of = |line: &[String]| -> Result<(String, usize)> {
        let score = |at: &[usize]| {
            let shas: Vec<&str> = at.iter().map(|i| line[*i].as_str()).collect();
            distances(repo, ours, &shas)
        };
        let i = lowest(line.len(), &score)?;
        Ok((line[i].clone(), score(&[i])?[0]))
    };
    let spec = match floor {
        Some(f) => format!("{f}..{target}"),
        None => target.to_string(),
    };
    let mut trunk = git::first_parent_line(repo, &spec)?;
    trunk.extend(floor.map(str::to_string));
    let mut best = best_of(&trunk)?;
    let at = trunk.iter().position(|s| *s == best.0).unwrap_or(0);
    let below = &trunk[(at + BELOW).min(trunk.len() - 1)];
    let on_trunk: HashSet<&String> = trunk.iter().collect();
    let mut side = lines(repo, &format!("{below}..{target}"))?;
    side.retain(|l| !on_trunk.contains(&l[0]));
    let feet: Vec<&str> = side.iter().map(|l| l[l.len() - 1].as_str()).collect();
    let mut near: Vec<(usize, &Vec<String>)> = distances(repo, ours, &feet)?
        .into_iter()
        .zip(&side)
        .collect();
    near.sort_by_key(|(apart, _)| *apart);
    for (_, line) in near.into_iter().take(SIDE_LINES) {
        let found = best_of(line)?;
        if found.1 < best.1 {
            best = found;
        }
    }
    Ok(best)
}

/// The commits that history up to `ours` names as reverted, each with the commit that does so.
fn reverts(repo: &Path, joined: Option<&str>, ours: &str) -> Result<HashMap<String, String>> {
    const LEAD: &str = "This reverts commit ";
    let spec = joined.map_or(ours.to_string(), |j| format!("{j}..{ours}"));
    let grep = format!("--grep={LEAD}");
    let args = ["log", &grep, "--format=%x1e%H%n%B", &spec];
    let out = git::git_out(repo, &args)?;
    let mut map = HashMap::new();
    for entry in out.split('\u{1e}') {
        let mut lines = entry.lines();
        let Some(by) = lines.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        for sha in lines.filter_map(|l| catalog::sha_after(l.trim(), LEAD)) {
            map.entry(sha).or_insert_with(|| by.to_string());
        }
    }
    Ok(map)
}

/// The upstream commits of `joined..from` whose change the tree at `ours` does not hold, oldest
/// first. Only commits to files that differ from those of `from` can be lacking.
fn lacking(
    repo: &Path,
    joined: Option<&str>,
    from: &str,
    ours: &str,
    compiled: Option<&HashSet<String>>,
) -> Result<Vec<Lacking>> {
    let Some(joined) = joined.filter(|j| *j != from) else {
        return Ok(Vec::new());
    };
    let mut apart = git::files_differing(repo, from, ours)?;
    apart.retain(|p| compiled.is_none_or(|c| c.contains(p)));
    let spec = format!("{joined}..{from}");
    let shas: BTreeSet<String> = git::commits_touching(repo, &spec, &apart)?
        .into_iter()
        .collect();
    let diffs = code_check::diffs(repo, &shas)?;
    let paths: BTreeSet<String> = apart.into_iter().collect();
    let mine = code_check::files(repo, ours, &paths)?;
    let theirs = code_check::files(repo, from, &paths)?;
    // A file that is the same on both sides holds whatever the upstream's does.
    let within: HashSet<String> = paths.iter().cloned().collect();
    let judged = |d: &[u8]| {
        let found = code_check::judge(d, Some(&within), &|p| mine.get(p).cloned());
        let control = code_check::judge(d, Some(&within), &|p| theirs.get(p).cloned());
        code_check::with_control(found, control, false)
    };
    let missing: Vec<String> = diffs
        .iter()
        .filter(|(_, d)| judged(d) == Finding::Missing)
        .map(|(s, _)| s.clone())
        .collect();
    let named = reverts(repo, Some(joined), ours)?;
    git::order_oldest_first(repo, joined, &missing)?
        .into_iter()
        .map(|sha| {
            let subject = git::describe(repo, &sha)?.subject;
            let by = named.iter().find(|(s, _)| sha.starts_with(s.as_str()));
            Ok(Lacking {
                subject,
                reverted_by: by.map(|(_, b)| b.clone()),
                sha,
            })
        })
        .collect()
}

/// The conflict marker blocks of `path` in `tree`.
fn places(repo: &Path, tree: &str, path: &str) -> Result<usize> {
    let out = git::run(repo, &["cat-file", "blob", &format!("{tree}:{path}")])?;
    let blocks = conflict::parse(&out.stdout).map_or(0, |s| {
        let is_block = |s: &&conflict::Segment| matches!(s, conflict::Segment::Block(_));
        s.iter().filter(is_block).count()
    });
    Ok(blocks)
}

/// Merge `target` into `ours` from the merge base `from`, writing only objects: the tree, conflict
/// markers included, and what is left to decide.
pub(crate) fn trial(
    repo: &Path,
    from: &str,
    ours: &str,
    target: &str,
) -> Result<(String, Vec<Conflict>)> {
    let (tree, paths) = git::merge_tree_from(repo, from, ours, target)?;
    let conflicts = paths
        .into_iter()
        .map(|path| {
            let places = places(repo, &tree, &path)?;
            Ok(Conflict { path, places })
        })
        .collect::<Result<_>>()?;
    Ok((tree, conflicts))
}

/// Plan the move of the tree at `base` to `to` on `upstream`.
pub fn plan(
    repo: &Path,
    base: &str,
    upstream: &str,
    to: Option<&str>,
    compiled: Option<&HashSet<String>>,
) -> Result<Plan> {
    let base = git::resolve(repo, base)?;
    let target = target(repo, upstream, to)?;
    if git::is_ancestor(repo, &target, &base)? {
        bail!(
            "{} is already in the history of the base",
            git::short(&target)
        );
    }
    let joined = git::merge_base(repo, &base, &target).ok();
    eprintln!("looking for the upstream commit closest to the tree");
    let (from, apart) = closest(repo, &base, &target, joined.as_deref())?;
    eprintln!("checking the upstream commits below it");
    let lacking = lacking(repo, joined.as_deref(), &from, &base, compiled)?;
    eprintln!("merging {} on trial", git::short(&target));
    let (merged, conflicts) = trial(repo, &from, &base, &target)?;
    Ok(Plan {
        base_version: version(repo, &base)?,
        target_version: version(repo, &target)?,
        from_version: version(repo, &from)?,
        base,
        target,
        joined,
        from,
        apart,
        lacking,
        merged,
        conflicts,
    })
}

impl Plan {
    /// The plan as the command prints it.
    pub fn text(&self) -> String {
        let s = git::short;
        let mut o = format!(
            "Move of {} to {} ({})\n\n",
            s(&self.base),
            self.target_version,
            s(&self.target)
        );
        o += &format!("  Makefile says  {}\n", self.base_version);
        let joined = self.joined.as_deref().map_or("nowhere", s);
        o += &format!("  history joins  {joined}\n");
        o += &format!(
            "  code stands at {} ({}), {} of its files differ\n",
            self.from_version,
            s(&self.from),
            self.apart
        );
        o += &format!("\n== lacking: {} ==\n", self.lacking.len());
        if !self.lacking.is_empty() {
            o += "Upstream commits up to that point whose change is not in the tree. The merge does \
                  not\nbring them.\n\n";
        }
        for l in &self.lacking {
            let by = l.reverted_by.as_deref();
            let by = by.map_or(String::new(), |b| format!("  (reverted by {})", s(b)));
            o += &format!("{}  {}{by}\n", s(&l.sha), l.subject);
        }
        o += &format!("\n== conflicts: {} ==\n", self.conflicts.len());
        if self.conflicts.is_empty() {
            o += "The release merges without one. Whether the result builds is not checked.\n";
        }
        for c in &self.conflicts {
            let what = match c.places {
                0 => "whole file".to_string(),
                1 => "1 place".to_string(),
                n => format!("{n} places"),
            };
            o += &format!("{what:>10}  {}\n", c.path);
        }
        o
    }

    /// The commits the tree lacks as a list for `export --list`, oldest first.
    pub fn list(&self) -> String {
        let line = |l: &Lacking| format!("pick {} # {}\n", l.sha, l.subject);
        self.lacking.iter().map(line).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_point_of_a_long_line_is_found_past_small_steps() {
        for (n, low) in [(1, 0), (5, 4), (1193, 0), (1193, 777), (1193, 1192)] {
            let calls = std::cell::Cell::new(0);
            let score = |at: &[usize]| {
                calls.set(calls.get() + at.len());
                Ok(at.iter().map(|i| 10 * i.abs_diff(low) + i % 3).collect())
            };
            assert_eq!(lowest(n, &score).unwrap(), low, "{n}");
            assert!(calls.get() < 150, "{}", calls.get());
        }
    }

    #[test]
    fn the_leading_run_is_counted() {
        for k in 0..=9 {
            assert_eq!(line_partition(9, |i| i < k), k);
        }
    }
}
