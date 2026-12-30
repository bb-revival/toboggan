// How the reference trees settled the lines in conflict (docs/verbs.md, Point release, T14).
//
// `reference.rs` finds a commit in another tree by its history. That says nothing about a release,
// which is many commits at once, or about a tree published as one commit. Here the files are
// compared instead: the tree's copy of a conflicted file and the other tree's are laid side by
// side, and what stands where the conflict is tells what the other tree made of it.
//
// The answer is shown on the resolve screen and decides nothing. The two halves of the module: the
// comparison, on text alone, and the reading of the files from the reference cache.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use anyhow::Result;

use crate::code_check;
use crate::config::{self, Reference};
use crate::conflict::{self, Part, Segment};
use crate::gate;
use crate::git;
use crate::reference;
use crate::settle;

/// Lines beside a conflict that must hold a line both files share, for the place to be the same.
const NEAR: usize = 8;
/// More lines than this are another version of the part, not an answer to the conflict.
const SHOWN: usize = 30;

/// What another tree has where a conflict is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Has {
    /// The lines of side A.
    A,
    /// The lines of side B.
    B,
    /// Lines of its own.
    Own(Vec<String>),
    /// The part around the conflict looks different.
    Elsewise,
    /// The tree has no such file.
    NoFile,
    /// The file did not arrive from the server.
    Unread,
}

/// What one reference tree has where a conflict is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peek {
    pub tree: String,
    /// The kernel version its Makefile names.
    pub version: String,
    /// The tree is not at the release that is merged yet, so its lines are from before.
    pub before: bool,
    pub has: Has,
    /// A line side B brings that stands in another part of the tree's file, with the lines beside
    /// it, each with its number.
    pub elsewhere: Vec<String>,
}

impl Peek {
    /// `mt6895 (5.10.269) has A, the tree's lines`, and below it the lines there are to show.
    pub fn text(&self) -> Vec<String> {
        let before = if self.before {
            ", before this release"
        } else {
            ""
        };
        let has = match &self.has {
            Has::A => "has A, the tree's lines",
            Has::B => "has B, the new lines",
            Has::Own(l) if l.is_empty() => "has nothing here",
            Has::Own(_) => "has lines of its own:",
            Has::Elsewise => "looks different around this place",
            Has::NoFile => "has no such file",
            Has::Unread => "could not be read",
        };
        let mut out = vec![format!("{} ({}{before}) {has}", self.tree, self.version)];
        if let Has::Own(lines) = &self.has {
            out.extend(lines.iter().map(|l| format!("  {l}")));
        }
        if !self.elsewhere.is_empty() {
            out.push("  and a line of B in another part of the file:".to_string());
            out.extend(self.elsewhere.iter().map(|l| format!("  {l}")));
        }
        out
    }
}

/// A conflicted file as one side has it, with the lines of each conflict in it.
struct Side {
    lines: Vec<Vec<u8>>,
    places: Vec<Range<usize>>,
}

fn split(text: &[u8]) -> Vec<Vec<u8>> {
    let lines = text.split_inclusive(|c| *c == b'\n');
    lines.map(<[u8]>::to_vec).collect()
}

/// Sides A and B of `content`, its conflicts as git marked them.
fn sides_of(segments: &[Segment]) -> (Side, Side) {
    let side = |of: fn(&conflict::Block) -> &Vec<u8>, segments: &[Segment]| {
        let (mut lines, mut places) = (Vec::new(), Vec::new());
        for s in segments {
            match s {
                Segment::Text(t) => lines.extend(split(t)),
                Segment::Block(b) => {
                    let from = lines.len();
                    lines.extend(split(of(b)));
                    places.push(from..lines.len());
                }
            }
        }
        Side { lines, places }
    };
    (side(|b| &b.ours, segments), side(|b| &b.theirs, segments))
}

/// Sides A and B of `content`, the conflicts split the way the resolve screen counts them.
fn sides(content: &[u8]) -> Option<(Side, Side)> {
    Some(sides_of(&conflict::split(conflict::parse(content)?)))
}

/// A line without its spacing, what two trees are compared by.
pub(crate) fn plain(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// For each line of `side`, the line of `other` it stands at.
fn matched(side: &[String], other: &[String]) -> Vec<Option<usize>> {
    let text = |lines: &[String]| lines.iter().map(|l| format!("{l}\n")).collect::<String>();
    let (mut out, mut at) = (Vec::with_capacity(side.len()), 0);
    let count = |t: &[u8]| t.iter().filter(|c| **c == b'\n').count();
    for part in conflict::diff(text(side).as_bytes(), text(other).as_bytes()) {
        match part {
            Part::Same(t) => {
                out.extend((at..at + count(&t)).map(Some));
                at += count(&t);
            }
            Part::Differ(mine, its) => {
                out.extend(std::iter::repeat_n(None, count(&mine)));
                at += count(&its);
            }
        }
    }
    out
}

/// The lines of the other file between the shared lines around `place`, and whether those stand
/// right beside it. `None` when nothing near `place` tells that the two parts are the same.
fn beside(
    side: &[String],
    at: &[Option<usize>],
    place: &Range<usize>,
    other: usize,
) -> Option<(Range<usize>, bool)> {
    let shared = |i: &usize| at[*i].is_some();
    let tells = |r: Range<usize>| {
        r.clone().is_empty()
            || r.clone()
                .any(|i| at[i].is_some() && settle::telling(&side[i]))
    };
    let (before, after) = (
        place.start.saturating_sub(NEAR)..place.start,
        place.end..(place.end + NEAR).min(side.len()),
    );
    if !tells(before) || !tells(after) {
        return None;
    }
    let above = (0..place.start).rev().find(shared);
    let below = (place.end..side.len()).find(shared);
    let from = above.map_or(0, |i| at[i].unwrap_or_default() + 1);
    let to = below.map_or(other, |i| at[i].unwrap_or_default());
    let close =
        above.map_or(0, |i| i + 1) == place.start && below.unwrap_or(side.len()) == place.end;
    Some((from..to, close))
}

/// The first line `place` brings that `a` lacks and `raw` has once, with the lines beside it.
fn elsewhere(place: &[Vec<u8>], a: &[String], raw: &[Vec<u8>], its: &[String]) -> Vec<String> {
    let new = place.iter().map(|l| plain(l)).filter(|l| {
        settle::telling(l) && !a.contains(l) && its.iter().filter(|i| *i == l).count() == 1
    });
    let Some(at) = new
        .into_iter()
        .find_map(|l| its.iter().position(|i| *i == l))
    else {
        return Vec::new();
    };
    let around = at.saturating_sub(3)..(at + 3).min(raw.len());
    let line = |i: usize| format!("{} {}", i + 1, String::from_utf8_lossy(&raw[i]).trim_end());
    around.map(line).collect()
}

/// For each place of the two sides: which of them `raw` has there, and its lines from the first to
/// the one after the last.
fn stands(a: &Side, b: &Side, raw: &[Vec<u8>]) -> Vec<(Has, Option<Range<usize>>)> {
    let its: Vec<String> = raw.iter().map(|l| plain(l)).collect();
    let found = |side: &Side| -> Vec<Option<(Range<usize>, bool, bool)>> {
        let mine: Vec<String> = side.lines.iter().map(|l| plain(l)).collect();
        let at = matched(&mine, &its);
        let told =
            |s: &[String]| -> Vec<String> { s.iter().filter(|l| !l.is_empty()).cloned().collect() };
        let one = |place: &Range<usize>| {
            let (there, close) = beside(&mine, &at, place, its.len())?;
            let same = told(&its[there.clone()]) == told(&mine[place.clone()]);
            Some((there, close, close && same))
        };
        side.places.iter().map(one).collect()
    };
    let one = |(a, b): (
        Option<(Range<usize>, bool, bool)>,
        Option<(Range<usize>, bool, bool)>,
    )| {
        for (side, has) in [(&a, Has::A), (&b, Has::B)] {
            if let Some((at, _, true)) = side {
                return (has, Some(at.clone()));
            }
        }
        // The side whose neighbouring lines are there tells the place more closely.
        let near = |x: Option<(Range<usize>, bool, bool)>| x.filter(|x| x.1).map(|x| x.0);
        let Some(there) = near(a).or_else(|| near(b)) else {
            return (Has::Elsewise, None);
        };
        let line = |l: &Vec<u8>| String::from_utf8_lossy(l).trim_end().to_string();
        let own = raw[there.clone()].iter().map(line).collect();
        (Has::Own(own), Some(there))
    };
    found(a).into_iter().zip(found(b)).map(one).collect()
}

/// What `result` has at each conflict of `content` as git marked them, and which of its lines.
pub(crate) fn decided(content: &[u8], result: &[u8]) -> Vec<(Has, Option<Range<usize>>)> {
    let Some(segments) = conflict::parse(content) else {
        return Vec::new();
    };
    let (a, b) = sides_of(&segments);
    stands(&a, &b, &split(result))
}

/// What `other` has at each conflict of `content`, and a line of side B it has elsewhere; empty
/// when the conflicts cannot be told apart.
pub fn compare(content: &[u8], other: &[u8]) -> Vec<(Has, Vec<String>)> {
    let Some((a, b)) = sides(content) else {
        return Vec::new();
    };
    let raw = split(other);
    let its: Vec<String> = raw.iter().map(|l| plain(l)).collect();
    let one = |(has, at): (Has, Option<Range<usize>>)| match (has, at) {
        (Has::Own(_), Some(r)) if r.len() > SHOWN => Has::Elsewise,
        (has, _) => has,
    };
    let all: Vec<String> = a.lines.iter().map(|l| plain(l)).collect();
    let has = stands(&a, &b, &raw).into_iter().map(one);
    has.zip(&b.places)
        .map(|(has, place)| {
            let more = match has {
                Has::A | Has::Elsewise => elsewhere(&b.lines[place.clone()], &all, &raw, &its),
                _ => Vec::new(),
            };
            (has, more)
        })
        .collect()
}

/// What each reference tree has at the conflicts of `files`, given as path and content with
/// markers: for each path, for each conflict, one entry a tree. `release` is the version that is
/// merged, when one is. A tree that cannot be read is left out.
pub fn look(
    repo: &Path,
    files: &[(String, Vec<u8>)],
    release: Option<&str>,
) -> HashMap<String, Vec<Vec<Peek>>> {
    look_in(repo, files, release, &config::references())
}

/// `look` in the given trees.
pub fn look_in(
    repo: &Path,
    files: &[(String, Vec<u8>)],
    release: Option<&str>,
    refs: &[Reference],
) -> HashMap<String, Vec<Vec<Peek>>> {
    let mut out: HashMap<String, Vec<Vec<Peek>>> = HashMap::new();
    let Ok(cache) = gate::reference_cache(repo) else {
        return out;
    };
    if refs.is_empty() || files.is_empty() {
        return out;
    }
    let tips: Vec<(Reference, String)> = reference::tips(repo, refs)
        .into_iter()
        .filter_map(|(r, tip)| Some((r, tip.ok()?)))
        .filter(|(_, tip)| !reference::contained(repo, tip))
        .collect();
    // A file of a fetched tree arrives when it is read, so the trees are read side by side.
    let found: Vec<Vec<(String, Vec<Peek>)>> = std::thread::scope(|s| {
        let cache = &cache;
        let run = |t: &(Reference, String)| one_tree(cache, &t.0, &t.1, files, release);
        let all: Vec<_> = tips.iter().map(|t| s.spawn(move || run(t))).collect();
        let done = all.into_iter().filter_map(|t| t.join().ok());
        done.filter_map(Result::ok).collect()
    });
    for (path, peeks) in found.into_iter().flatten() {
        let places = out.entry(path).or_default();
        places.resize(places.len().max(peeks.len()), Vec::new());
        for (place, peek) in places.iter_mut().zip(peeks) {
            place.push(peek);
        }
    }
    out
}

/// What one tree has at the conflicts of each file.
fn one_tree(
    cache: &Path,
    tree: &Reference,
    tip: &str,
    files: &[(String, Vec<u8>)],
    release: Option<&str>,
) -> Result<Vec<(String, Vec<Peek>)>> {
    let (series, sub) = code_check::version_in(cache, tip, &tree.dir)?;
    let version = format!("{series}.{sub}");
    let at = code_check::version(&version);
    let before = release.is_some_and(|r| at < code_check::version(r));
    let mut out = Vec::new();
    for (path, content) in files {
        let name = format!("{tip}:{}{path}", tree.dir);
        let blob = git::run(cache, &["cat-file", "blob", &name])?;
        let has = if blob.status.success() {
            compare(content, &blob.stdout)
        } else {
            let places = sides(content).map_or(0, |(a, _)| a.places.len());
            // The folder listing is always there; only the content may have to be fetched.
            let listed = git::run(cache, &["rev-parse", "--verify", "-q", &name])?;
            let why = if listed.status.success() {
                Has::Unread
            } else {
                Has::NoFile
            };
            vec![(why, Vec::new()); places]
        };
        let peek = |(has, elsewhere)| Peek {
            tree: tree.name.clone(),
            version: version.clone(),
            before,
            has,
            elsewhere,
        };
        out.push((path.clone(), has.into_iter().map(peek).collect()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "int read_first(void);\nint read_second(void);\n";
    const TAIL: &str = "int write_first(void);\nint write_second(void);\n";

    fn has(ours: &str, theirs: &str, other: &str) -> (Has, Vec<String>) {
        let content = format!(
            "{HEAD}<<<<<<< a\n{ours}||||||| b\n\told(value);\n=======\n{theirs}>>>>>>> c\n{TAIL}"
        );
        let mut all = compare(content.as_bytes(), other.as_bytes());
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    #[test]
    fn the_other_tree_has_one_side_or_lines_of_its_own() {
        let (a, b) = ("\tvendor(value);\n", "\tupstream(value);\n");
        let at = |t: &str| has(a, b, &format!("int other;\n{HEAD}{t}{TAIL}")).0;
        assert_eq!(at(a), Has::A);
        // Spacing does not count.
        assert_eq!(at("\n        upstream(value);\n"), Has::B);
        let own = "\tother(value);\n\tupstream(value);\n";
        let lines = own.lines().map(String::from).collect();
        assert_eq!(at(own), Has::Own(lines));
        assert_eq!(at(""), Has::Own(Vec::new()));
        // A side that is empty is told by the lines beside it.
        assert_eq!(has("", b, &format!("{HEAD}{TAIL}")).0, Has::A);
    }

    #[test]
    fn a_part_that_looks_different_is_no_answer() {
        let (a, b) = ("\tvendor(value);\n", "\tupstream(value);\n");
        let far = format!("{a}int entirely_other(void);\n");
        assert_eq!(has(a, b, &far).0, Has::Elsewise);
        // The lines beside it are there, but not right beside it.
        let grown = "int something_more(void);\n".repeat(SHOWN + 1);
        assert_eq!(has(a, b, &format!("{HEAD}{grown}{TAIL}")).0, Has::Elsewise);
    }

    #[test]
    fn a_new_line_in_another_part_is_shown_with_its_place() {
        let (a, b) = ("", "\tof_node_put(np);\n");
        let other = format!("{HEAD}{TAIL}int f(void)\n{{\n\tof_node_put(np);\n}}\n");
        let (what, lines) = has(a, b, &other);
        assert_eq!(what, Has::A);
        assert!(
            lines.contains(&"7 \tof_node_put(np);".to_string()),
            "{lines:?}"
        );
        // Not when the tree has that line as well.
        assert!(has(b, "", &other).1.is_empty());
    }
}
