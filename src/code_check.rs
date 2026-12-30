// Whether the tree has each CVE fix, read from its code.
//
// A vendor tree takes fixes inside bulk commits that name none of them, and a Makefile version says
// what a merge claims, not what it brought. This check looks at neither: for every CVE it takes the fix
// published for the tree's series, and compares each hunk with the file as it stands in the base. The
// file holds the fixed text, the text before the fix, or neither. Nothing is checked out or built, so
// it can run beside a sweep.
//
// A CVE without a fix in the series is judged by the fix of the closest newer series, when that
// commit is in the repository; its code differs more, so it is a candidate for a backport unless
// the tree plainly holds it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result};

use crate::git;

/// What the code says about one CVE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Finding {
    /// The code is as it was before the fix; the series has the fix.
    Missing,
    /// The series has no fix and the code is not that of the closest newer one.
    Backport,
    /// The fix is there in part, or the code differs from both sides.
    Unclear,
    /// No series has a fix.
    NoFix,
    /// The fix commit is not in the repository.
    NoCommit,
    /// The code is that of the fix.
    Present,
    /// The fix touches no compiled file.
    NotBuilt,
    /// The files the fix touches are not in the tree.
    NoCode,
}

impl Finding {
    pub const ALL: [Finding; 8] = [
        Finding::Missing,
        Finding::Backport,
        Finding::Unclear,
        Finding::NoFix,
        Finding::NoCommit,
        Finding::Present,
        Finding::NotBuilt,
        Finding::NoCode,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Finding::Missing => "missing",
            Finding::Backport => "backport",
            Finding::Unclear => "unclear",
            Finding::NoFix => "no fix",
            Finding::NoCommit => "no commit",
            Finding::Present => "present",
            Finding::NotBuilt => "not built",
            Finding::NoCode => "no code",
        }
    }

    pub fn meaning(self) -> &'static str {
        match self {
            Finding::Missing => "the code is as before the fix",
            Finding::Backport => "no fix in this series; the closest newer one is named",
            Finding::Unclear => "partly there, or changed since: needs a look",
            Finding::NoFix => "no published fix",
            Finding::NoCommit => "the fix commit is not in the repository",
            Finding::Present => "the code holds the fix",
            Finding::NotBuilt => "the fix touches no compiled file",
            Finding::NoCode => "the files are not in this tree",
        }
    }
}

/// One CVE's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub cve: String,
    pub finding: Finding,
    /// The fix it was judged by, or would be: its version and commit.
    pub fix: Option<(String, String)>,
    /// The files the fix touches (code only).
    pub files: Vec<String>,
}

/// How one hunk stands in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stand {
    Fixed,
    Before,
    Unclear,
    /// The hunk changes nothing recognisable (braces, blank lines).
    Silent,
}

/// How far apart two neighbouring lines of a hunk may stand in a file that has changed around them.
const GAP: usize = 12;

/// Lines shorter than this occur everywhere and prove nothing.
const TELLING: usize = 8;

/// Whether the lines of `seq` stand in `file` in this order, each within `GAP` of the one before:
/// the range they span.
fn in_order(file: &[&str], seq: &[&str]) -> Option<(usize, usize)> {
    let first = seq.first()?;
    (0..file.len())
        .filter(|&i| file[i] == *first)
        .find_map(|i| {
            let mut at = i;
            for want in &seq[1..] {
                let end = (at + 1 + GAP).min(file.len());
                at = (at + 1..end).find(|&k| file[k] == *want)?;
            }
            Some((i, at))
        })
}

fn stand(file: &[&str], hunk: &[u8]) -> Stand {
    let text = String::from_utf8_lossy(hunk);
    let (mut old, mut new) = (Vec::new(), Vec::new());
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    for l in text.lines().skip(1) {
        let t = l.get(1..).unwrap_or("").trim();
        match l.as_bytes().first() {
            Some(b'+') => {
                new.push(t);
                added.push(t);
            }
            Some(b'-') => {
                old.push(t);
                removed.push(t);
            }
            Some(b'\\') => {}
            _ => {
                old.push(t);
                new.push(t);
            }
        }
    }
    let telling = |v: &[&str]| -> Vec<String> {
        v.iter()
            .filter(|l| l.len() >= TELLING)
            .map(|l| l.to_string())
            .collect()
    };
    let (added, removed) = (telling(&added), telling(&removed));
    if added.is_empty() && removed.is_empty() {
        return Stand::Silent;
    }
    // The hunk as it is, line for line.
    let whole = |side: &[&str]| file.windows(side.len().max(1)).any(|w| w == side);
    match (whole(&new), whole(&old)) {
        (true, false) => return Stand::Fixed,
        (false, true) => return Stand::Before,
        // One side is contained in the other: the longer one decides.
        (true, true) if new.len() > old.len() => return Stand::Fixed,
        (true, true) => return Stand::Before,
        (false, false) => {}
    }
    // The file changed around it: the telling lines in order.
    let (old, new) = (telling(&old), telling(&new));
    let find = |v: &[String]| {
        let v: Vec<&str> = v.iter().map(String::as_str).collect();
        in_order(file, &v)
    };
    let before = find(&old);
    if before.is_some() && !removed.is_empty() {
        return Stand::Before;
    }
    if !added.is_empty() && find(&new).is_some() {
        return Stand::Fixed;
    }
    if let Some((from, to)) = before {
        // Only additions, and not all of them there. Some may have been changed since.
        let near = &file[from.saturating_sub(GAP)..(to + GAP).min(file.len())];
        let there = added.iter().filter(|a| near.contains(&a.as_str())).count();
        return if there * 2 >= added.len() {
            Stand::Unclear
        } else {
            Stand::Before
        };
    }
    // A line of the context changed: the lines next to the change decide, where they tell the two
    // sides apart.
    if let Some(found) = by_nearest(file, &text) {
        return found;
    }
    // The context is gone: the added lines by themselves say something when there are enough.
    if added.len() >= 3 && find(&added).is_some() {
        return Stand::Fixed;
    }
    Stand::Unclear
}

/// Judge a hunk by each of its changes with two, then one line of context around it. A side counts
/// only where its lines hold a telling one and stand in the file once; the changes that say something
/// have to agree.
fn by_nearest(file: &[&str], hunk: &str) -> Option<Stand> {
    let lines: Vec<(u8, &str)> = hunk
        .lines()
        .skip(1)
        .filter(|l| !l.starts_with('\\'))
        .map(|l| {
            let kind = l.as_bytes().first().copied().unwrap_or(b' ');
            (kind, l.get(1..).unwrap_or("").trim())
        })
        .collect();
    let changed = |i: usize| matches!(lines[i].0, b'+' | b'-');
    let once = |side: &[&str]| {
        side.iter().any(|l| l.len() >= TELLING)
            && file.windows(side.len()).filter(|w| *w == side).count() == 1
    };
    let mut found: Option<Stand> = None;
    let mut at = 0;
    while at < lines.len() {
        if !changed(at) {
            at += 1;
            continue;
        }
        let end = (at..lines.len())
            .find(|&i| !changed(i))
            .unwrap_or(lines.len());
        let one = [2, 1].into_iter().find_map(|around| {
            let part = &lines[at.saturating_sub(around)..(end + around).min(lines.len())];
            let side = |skip: u8| -> Vec<&str> {
                let kept = part.iter().filter(|(k, _)| *k != skip);
                kept.map(|(_, l)| *l).collect()
            };
            match (once(&side(b'-')), once(&side(b'+'))) {
                (true, false) => Some(Stand::Fixed),
                (false, true) => Some(Stand::Before),
                _ => None,
            }
        });
        at = end;
        match (found, one) {
            (_, None) => return None,
            (Some(f), Some(o)) if f != o => return None,
            _ => found = one,
        }
    }
    found
}

/// Whether a path holds code of the kernel proper: documentation, tools and selftests of a fix say
/// nothing about the kernel that is built.
fn is_code(path: &str) -> bool {
    let kernel = !["Documentation/", "tools/", "samples/", "scripts/"]
        .iter()
        .any(|d| path.starts_with(d));
    kernel && [".c", ".h", ".S"].iter().any(|e| path.ends_with(e))
}

/// The code files a diff touches.
pub(crate) fn code_files(diff: &[u8]) -> Vec<String> {
    let files = crate::verdict::split(diff);
    files
        .into_iter()
        .map(|f| f.path)
        .filter(|p| is_code(p))
        .collect()
}

/// Judge one fix, given as a diff, against the tree's files (`None`: not in the tree).
pub fn judge(
    diff: &[u8],
    compiled: Option<&HashSet<String>>,
    file: &dyn Fn(&str) -> Option<String>,
) -> Finding {
    let (mut fixed, mut before, mut unclear, mut built, mut there) = (0, 0, 0, false, false);
    let mut any = false;
    for f in crate::verdict::split(diff) {
        if !is_code(&f.path) {
            continue;
        }
        any = true;
        if compiled.is_some_and(|c| !c.contains(&f.path)) {
            // A file that is not compiled is told from one that is not there.
            there |= file(&f.path).is_some();
            continue;
        }
        built = true;
        let Some(text) = file(&f.path) else {
            continue;
        };
        there = true;
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for h in &f.hunks {
            match stand(&lines, h) {
                Stand::Fixed => fixed += 1,
                Stand::Before => before += 1,
                Stand::Unclear => unclear += 1,
                Stand::Silent => {}
            }
        }
    }
    if !any {
        Finding::NotBuilt
    } else if !there {
        Finding::NoCode
    } else if !built {
        Finding::NotBuilt
    } else if before > 0 && fixed == 0 {
        Finding::Missing
    } else if fixed > 0 && before == 0 && unclear == 0 {
        Finding::Present
    } else {
        Finding::Unclear
    }
}

/// A kernel version as numbers; `0` and unknown text give an empty list, which sorts first.
pub(crate) fn version(v: &str) -> Vec<u32> {
    let nums: Option<Vec<u32>> = v.split('.').map(|p| p.parse().ok()).collect();
    nums.filter(|n| *n != [0]).unwrap_or_default()
}

/// The fixes a CVE's record offers a tree of `series` (`5.10`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// The tree's code never had it, or had the fix when the series began.
    Unaffected,
    /// Fixes published for the series, as (version, commit).
    Series(Vec<(String, String)>),
    /// None for the series; the closest newer one.
    Newer((String, String)),
    None,
}

pub(crate) fn offer(dyad: &str, series: &[u32]) -> Offer {
    let mut in_series: Vec<(String, String)> = Vec::new();
    let mut newer: Vec<(Vec<u32>, String, String)> = Vec::new();
    let mut affected = false;
    for l in dyad.lines().filter(|l| !l.starts_with('#')) {
        let p: Vec<&str> = l.trim().split(':').collect();
        let [from, _, to, fix] = p[..] else { continue };
        let (from, at) = (version(from), version(to));
        // Introduced in a release up to the one the series began with, or inside the series.
        let here = from.as_slice() <= series || from.starts_with(series);
        if at.is_empty() {
            affected |= here;
        } else if at.len() > 2 && at.starts_with(series) {
            let f = (to.to_string(), fix.to_string());
            if !in_series.contains(&f) {
                in_series.push(f);
            }
        } else if at.as_slice() <= series {
            // Fixed before the series began: says nothing about lines of other introducers.
        } else {
            affected |= here;
            newer.push((at, to.to_string(), fix.to_string()));
        }
    }
    if !in_series.is_empty() {
        return Offer::Series(in_series);
    }
    if !affected {
        return Offer::Unaffected;
    }
    // Of the lines newer than the series: a stable release before a mainline one of the same number
    // cannot occur, so the lowest version is the closest.
    match newer
        .into_iter()
        .filter(|(v, ..)| v.as_slice() > series)
        .min()
    {
        Some((_, v, sha)) => Offer::Newer((v, sha)),
        None => Offer::None,
    }
}

/// The version the Makefile at `rev` gives, as `(series, sublevel)`: `("5.10", 258)`.
pub fn version_at(repo: &Path, rev: &str) -> Result<(String, u32)> {
    version_in(repo, rev, "")
}

/// `version_at` for a kernel in the folder `dir` (with its trailing slash) of the tree.
pub fn version_in(repo: &Path, rev: &str, dir: &str) -> Result<(String, u32)> {
    let text = git::git_out(repo, &["show", &format!("{rev}:{dir}Makefile")])
        .context("reading the kernel version from the Makefile")?;
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('='))
            .map(|v| v.trim().to_string())
    };
    match (get("VERSION"), get("PATCHLEVEL")) {
        (Some(v), Some(p)) => {
            let sub = get("SUBLEVEL").and_then(|s| s.parse().ok()).unwrap_or(0);
            Ok((format!("{v}.{p}"), sub))
        }
        _ => anyhow::bail!("the Makefile at {rev} names no kernel version"),
    }
}

/// The diffs of `shas` that are in the repository, from one `git diff-tree --stdin`.
pub(crate) fn diffs(repo: &Path, shas: &BTreeSet<String>) -> Result<HashMap<String, Vec<u8>>> {
    let all: Vec<String> = shas.iter().cloned().collect();
    let known: Vec<String> = git::resolve_shorts(repo, &all)?.into_values().collect();
    let mut child = git::cmd(repo)
        .args(["diff-tree", "--stdin", "-p", "--no-color", "--no-ext-diff"])
        .args(["--no-renames", "--root"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("spawning git diff-tree")?;
    let mut stdin = child.stdin.take().context("git diff-tree stdin")?;
    let feed = known.join("\n") + "\n";
    let writer = std::thread::spawn(move || stdin.write_all(feed.as_bytes()));
    let mut out: HashMap<String, Vec<u8>> = known.iter().map(|s| (s.clone(), Vec::new())).collect();
    let mut at: Option<String> = None;
    let mut r = BufReader::new(child.stdout.take().context("git diff-tree stdout")?);
    let mut line = Vec::new();
    while r.read_until(b'\n', &mut line)? > 0 {
        // The commit's id stands alone on the line before its diff; diff lines begin otherwise.
        let id = std::str::from_utf8(&line).ok().map(str::trim_end);
        if let Some(id) = id.filter(|l| l.len() == 40 && out.contains_key(*l)) {
            at = Some(id.to_string());
        } else if let Some(d) = at.as_ref().and_then(|s| out.get_mut(s)) {
            d.extend_from_slice(&line);
        }
        line.clear();
    }
    let _ = writer.join();
    child.wait().context("waiting for git diff-tree")?;
    Ok(out)
}

/// The text of `paths` as of `base`, from one `git cat-file --batch`; those the tree lacks are left
/// out.
pub(crate) fn files(
    repo: &Path,
    base: &str,
    paths: &BTreeSet<String>,
) -> Result<HashMap<String, String>> {
    let mut child = git::cmd(repo)
        .args(["cat-file", "--batch=%(objecttype) %(objectsize)"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("spawning git cat-file")?;
    let mut stdin = child.stdin.take().context("git cat-file stdin")?;
    let feed: String = paths.iter().map(|p| format!("{base}:{p}\n")).collect();
    let writer = std::thread::spawn(move || stdin.write_all(feed.as_bytes()));
    let mut out = HashMap::new();
    let mut r = BufReader::new(child.stdout.take().context("git cat-file stdout")?);
    for p in paths {
        let mut head = String::new();
        r.read_line(&mut head)?;
        // `<name> missing` for a path the tree lacks.
        let Some(size) = head
            .strip_prefix("blob ")
            .and_then(|s| s.trim().parse::<usize>().ok())
        else {
            anyhow::ensure!(head.trim_end().ends_with(" missing"), "reading {p}: {head}");
            continue;
        };
        let mut text = vec![0; size + 1];
        r.read_exact(&mut text)?;
        text.pop();
        out.insert(p.clone(), String::from_utf8_lossy(&text).into_owned());
    }
    let _ = writer.join();
    child.wait().context("waiting for git cat-file")?;
    Ok(out)
}

/// Check a finding with the upstream, whose history has the fix: `control` is what the same check says
/// of the upstream's files, `same` whether the tree's files are the upstream's. Later upstream changes
/// can take the fixed lines away again; then the check cannot tell the two apart by them.
pub(crate) fn with_control(found: Finding, control: Finding, same: bool) -> Finding {
    match (found, control) {
        (Finding::Missing | Finding::Unclear, _) if same => Finding::Present,
        (Finding::Missing, Finding::Missing) => Finding::Unclear,
        (f, _) => f,
    }
}

/// Check every CVE under `vulns` that concerns the tree at `base` against its code; see `check`.
pub fn run(
    repo: &Path,
    base: &str,
    upstream: &str,
    vulns: &Path,
    compiled: Option<&HashSet<String>>,
) -> Result<Vec<Checked>> {
    let records = crate::annotate::records(vulns);
    let dyads = records
        .iter()
        .filter(|(_, dyad, _)| *dyad)
        .map(|(cve, _, text)| (cve.as_str(), text.as_str()));
    check(repo, base, Some(upstream), dyads, compiled)
}

/// Check the CVEs of `dyads`, given with their `.dyad` text, that concern the tree at `base` against
/// its code. `upstream`, when given, is the control for fixes up to its own version, when it is of
/// the same series. `compiled`, when given, limits the check to files the build compiles.
pub fn check<'a>(
    repo: &Path,
    base: &str,
    upstream: Option<&str>,
    dyads: impl Iterator<Item = (&'a str, &'a str)>,
    compiled: Option<&HashSet<String>>,
) -> Result<Vec<Checked>> {
    let base = git::resolve(repo, base)?;
    let (series, _) = version_at(repo, &base)?;
    let of = version(&series);
    let upstream = match upstream {
        Some(u) => Some(git::resolve_upstream(repo, u)?.1),
        None => None,
    };
    let control = upstream
        .as_ref()
        .and_then(|u| version_at(repo, u).ok())
        .filter(|(s, _)| *s == series)
        .map(|(_, sub)| sub);
    let offers: Vec<(String, Offer)> = dyads
        .map(|(cve, text)| (cve.to_string(), offer(text, &of)))
        .filter(|(_, o)| *o != Offer::Unaffected)
        .collect();
    let named = |o: &Offer| match o {
        Offer::Series(v) => v.clone(),
        Offer::Newer(f) => vec![f.clone()],
        Offer::Unaffected | Offer::None => Vec::new(),
    };
    let shas: BTreeSet<String> = offers
        .iter()
        .flat_map(|(_, o)| named(o))
        .map(|(_, s)| s)
        .collect();
    let diffs = diffs(repo, &shas)?;
    let paths: BTreeSet<String> = diffs.values().flat_map(|d| code_files(d)).collect();
    let texts = files(repo, &base, &paths)?;
    let file = |p: &str| texts.get(p).cloned();
    let theirs = match (&upstream, control) {
        (Some(u), Some(_)) => files(repo, u, &paths)?,
        _ => HashMap::new(),
    };
    let their_file = |p: &str| theirs.get(p).cloned();
    let judged = |v: &str, d: &[u8]| {
        let found = judge(d, compiled, &file);
        let at = version(v);
        let held = at.starts_with(&of) && at.get(2).copied() <= control;
        if !held || control.is_none() {
            return found;
        }
        let same = code_files(d).iter().all(|p| texts.get(p) == theirs.get(p));
        with_control(found, judge(d, compiled, &their_file), same)
    };

    let one = |cve: &String, o: &Offer| {
        let mut worst: Option<Checked> = None;
        for (v, sha) in named(o) {
            let diff = diffs.get(&sha);
            let found = diff.map_or(Finding::NoCommit, |d| judged(&v, d));
            let finding = match (o, found) {
                (Offer::Newer(_), Finding::Missing | Finding::Unclear | Finding::NoCommit) => {
                    Finding::Backport
                }
                (_, f) => f,
            };
            // Several fixes in the series: the one that asks for most speaks for the CVE.
            if worst.as_ref().is_none_or(|w| finding < w.finding) {
                worst = Some(Checked {
                    cve: cve.clone(),
                    finding,
                    fix: Some((v, sha.clone())),
                    files: diff.map_or(Vec::new(), |d| code_files(d)),
                });
            }
        }
        worst.unwrap_or(Checked {
            cve: cve.clone(),
            finding: Finding::NoFix,
            fix: None,
            files: Vec::new(),
        })
    };
    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunk = offers.len().div_ceil(jobs).max(1);
    let mut out: Vec<Checked> = std::thread::scope(|sc| {
        let one = &one;
        let handles: Vec<_> = offers
            .chunks(chunk)
            .map(|c| sc.spawn(move || c.iter().map(|(cve, o)| one(cve, o)).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a check does not panic"))
            .collect()
    });
    out.sort_by(|a, b| a.finding.cmp(&b.finding).then_with(|| a.cve.cmp(&b.cve)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUNK: &str = "@@ -1,4 +1,5 @@\n int probe(void)\n {\n-\treturn setup(dev);\n\
                        +\tif (!dev_is_ready(dev))\n+\t\treturn -ENODEV;\n }\n";

    fn on(file: &str, hunk: &str) -> Stand {
        let lines: Vec<&str> = file.lines().map(str::trim).collect();
        stand(&lines, hunk.as_bytes())
    }

    #[test]
    fn a_hunk_is_told_from_the_code_before_it() {
        let before = "int probe(void)\n{\n\treturn setup(dev);\n}\n";
        let fixed = "int probe(void)\n{\n\tif (!dev_is_ready(dev))\n\t\treturn -ENODEV;\n}\n";
        assert_eq!(on(before, HUNK), Stand::Before);
        assert_eq!(on(fixed, HUNK), Stand::Fixed);
        // Vendor lines in between.
        let vendor = "int probe(void)\n{\n\tmtk_log(dev);\n\treturn setup(dev);\n}\n";
        assert_eq!(on(vendor, HUNK), Stand::Before);
        let vendor = "int probe(void)\n{\n\tif (!dev_is_ready(dev))\n\t\tmtk_log(dev);\n\
                      \t\treturn -ENODEV;\n}\n";
        assert_eq!(on(vendor, HUNK), Stand::Fixed);
        assert_eq!(on("int other(void)\n{\n}\n", HUNK), Stand::Unclear);
    }

    #[test]
    fn the_nearest_lines_decide_when_the_context_changed() {
        // CVE-2021-47109: the tree has another last line than the fix's own context.
        let hunk = "@@ -1,5 +1,6 @@\n \twrite_lock(&n->lock);\n \tif ((n->nud_state == NUD_FAILED) ||\n\
                    +\t    (n->nud_state == NUD_NOARP) ||\n \t    (tbl->is_multicast &&\n\
                    \x20\t     tbl->is_multicast(n->primary_key)) ||\n \t    time_after(tref, n->updated))\n";
        let before = "write_lock(&n->lock);\nif ((n->nud_state == NUD_FAILED) ||\n(tbl->is_multicast &&\n\
                      tbl->is_multicast(n->primary_key)) ||\n!time_in_range(n->updated, tref, jiffies))\n";
        assert_eq!(on(before, hunk), Stand::Before);
        let fixed = before.replace(
            "(tbl->is_multicast &&",
            "(n->nud_state == NUD_NOARP) ||\n(tbl->is_multicast &&",
        );
        assert_eq!(on(&fixed, hunk), Stand::Fixed);
    }

    #[test]
    fn a_hunk_that_only_adds_or_only_removes() {
        let add = "@@ -1,2 +1,3 @@\n \tlock_the_queue(q);\n+\tflush_the_queue(q);\n \tfree_the_queue(q);\n";
        let without = "lock_the_queue(q);\nfree_the_queue(q);\n";
        let with = "lock_the_queue(q);\nflush_the_queue(q);\nfree_the_queue(q);\n";
        assert_eq!(on(without, add), Stand::Before);
        assert_eq!(on(with, add), Stand::Fixed);
        let del = "@@ -1,3 +1,2 @@\n \tlock_the_queue(q);\n-\tflush_the_queue(q);\n \tfree_the_queue(q);\n";
        assert_eq!(on(without, del), Stand::Fixed);
        assert_eq!(on(with, del), Stand::Before);
        assert_eq!(on(with, "@@ -1 +1,2 @@\n \tx\n+\t}\n"), Stand::Silent);
    }

    #[test]
    fn the_fix_offered_to_a_series() {
        let s = [5, 10];
        let f = |v: &str, c: &str| (v.to_string(), c.to_string());
        let both = "# c\n4.9:a:5.10.7:b\n4.9:a:5.15.3:c\n4.9:a:5.16:d\n";
        assert_eq!(offer(both, &s), Offer::Series(vec![f("5.10.7", "b")]));
        // Unfixed in the series: the closest newer line.
        let newer = "5.12:a:6.6.1:c\n5.12:a:6.1.191:b\n5.10.30:e:0:0\n";
        assert_eq!(offer(newer, &s), Offer::Newer(f("6.1.191", "b")));
        assert_eq!(offer("5.12:a:6.1.191:b\n", &s), Offer::Unaffected);
        assert_eq!(offer("4.9:a:5.8:b\n4.9:a:5.4.3:c\n", &s), Offer::Unaffected);
        assert_eq!(offer("4.9:a:0:0\n", &s), Offer::None);
        assert_eq!(offer("5.10.30:a:0:0\n", &s), Offer::None);
        // 5.100 is another series.
        assert_eq!(offer("5.100.1:a:5.100.2:b\n", &s), Offer::Unaffected);
    }

    #[test]
    fn the_upstream_is_the_control() {
        use Finding::*;
        assert_eq!(with_control(Missing, Present, false), Missing);
        assert_eq!(with_control(Missing, Missing, false), Unclear);
        assert_eq!(with_control(Unclear, Unclear, true), Present);
        assert_eq!(with_control(Present, Unclear, false), Present);
    }
}
