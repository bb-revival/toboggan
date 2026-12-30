// Conflicts a rule can decide (docs/verbs.md, Point release, T7).
//
// A rule answers for one place of a file, from its three sides, and only when the answer follows
// from the text or from the history. Whatever no rule answers for is left to the resolve screen.
// Each answer names its rule, the reason in one sentence and the lines it wrote, so all of them can
// be read before the merge is built.
//
// This half looks at text alone and has no git dependency. The rule that needs the history (picks
// the release brings itself) is in `release.rs`.

use crate::conflict::{self, Block, Part, Segment};

/// Why a place was decided the way it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// The tree's changes to the file came from picks that the release holds.
    Picks,
    /// The tree picked every change the release makes to the file.
    Picked,
    /// The tree removed the file.
    Gone,
    /// Nothing of the file is built for this tree.
    NotBuilt,
    /// The last build did not read the file.
    Unread,
    /// The last build has the driver, but no device it was made for.
    Unused,
    /// The tree has a driver of its own under this name.
    Own,
    /// The tree moved the lines to a file the upstream does not have.
    Moved,
    /// Only comments differ.
    Comment,
    /// The tree has its own copy of an ignore list.
    Ignores,
    /// The version lines of the top Makefile.
    Version,
    /// Both sides made the same change, spacing aside.
    Same,
    /// The tree holds the release's change and more.
    Held,
    /// The release holds the tree's change and more.
    Holds,
    /// The tree put the lines the release changes under a condition, with lines of its own.
    Guarded,
    /// Both sides only added lines that do not depend on each other.
    Both,
    /// The tree only gave something another name.
    Renamed,
    /// The sides changed different words.
    Words,
}

impl Rule {
    /// The reason, for the report.
    pub fn why(self) -> &'static str {
        match self {
            Rule::Picks => {
                "the tree's last changes to this file are picks of commits that are in the release: \
                 they come with the release instead"
            }
            Rule::Picked => {
                "the tree picked every change the release makes to this file before: it stays as the \
                 tree has it"
            }
            Rule::Gone => "the tree removed this file and builds without it: it stays removed",
            Rule::NotBuilt => "no build of this tree uses this file: the release's version",
            Rule::Unread => {
                "the last build did not read this file: it stays as the tree has it, without the \
                 release's changes"
            }
            Rule::Unused => {
                "no device tree of the last build has the device of this driver, so it never runs: \
                 the tree's lines, without the release's change"
            }
            Rule::Own => {
                "less than half of the upstream's lines are left in the tree's file, a driver of its \
                 own: it stays as the tree has it, without the release's changes"
            }
            Rule::Moved => {
                "the tree has these lines in a file of its own: the release's change is made there"
            }
            Rule::Comment => "only comments differ: the release's version",
            Rule::Ignores => "an ignore list the tree keeps itself: the tree's version",
            Rule::Version => "the version number of the release",
            Rule::Same => "both sides made the same change, apart from spacing: the tree's version",
            Rule::Held => "the tree already has the release's change here: the tree's version",
            Rule::Holds => {
                "the release has the tree's change here and adds to it: the release's version"
            }
            Rule::Guarded => {
                "the tree has lines of its own for one configuration and the upstream's for the \
                 others: the release's change goes to the upstream's"
            }
            Rule::Both => "both sides added lines that do not depend on each other: both are kept",
            Rule::Renamed => {
                "the tree only changed a name here: the release's version, with the tree's name"
            }
            Rule::Words => {
                "the sides changed different words of the same lines: both changes are kept"
            }
        }
    }
}

/// One place that a rule decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub rule: Rule,
    /// Line of the settled file the text begins at, from 1. Open places above it count with their
    /// markers.
    pub line: usize,
    pub ours: String,
    pub theirs: String,
    pub text: String,
}

/// A change of the release to lines the tree has in another file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub path: String,
    /// The lines that are replaced; for lines only added, the ones they follow.
    pub find: String,
    pub put: String,
}

/// The changes the release makes to lines the tree took out of a file, each as the lines to look
/// for and the ones to put there. `None` when the tree did more than take them out.
pub fn taken_out(b: &Block) -> Option<Vec<(String, String)>> {
    if !lines(&b.ours).is_empty() || b.base.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut before = String::new();
    for part in conflict::diff(&b.base, &b.theirs) {
        match part {
            Part::Same(t) => before = lossy(&t),
            Part::Differ(gone, new) if gone.is_empty() => {
                // From the last line that tells the place, or there is none.
                let above: Vec<&str> = before.split_inclusive('\n').collect();
                let from = above.iter().rposition(|l| telling(l))?;
                let find = above[from..].concat();
                out.push((find.clone(), find + &lossy(&new)));
            }
            Part::Differ(gone, new) => out.push((lossy(&gone), lossy(&new))),
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `text` with the change made, and the line it is at, from 1; `None` when the lines are not there
/// exactly once, spacing aside.
pub fn put_there(text: &str, change: &Elsewhere) -> Option<(String, usize)> {
    let squeeze = |l: &&str| l.split_whitespace().collect::<Vec<_>>().join(" ");
    let all: Vec<&str> = text.split_inclusive('\n').collect();
    let have: Vec<String> = all.iter().map(squeeze).collect();
    let find: Vec<String> = change
        .find
        .lines()
        .collect::<Vec<_>>()
        .iter()
        .map(squeeze)
        .collect();
    if !find.iter().any(|l| telling(l)) {
        return None;
    }
    let at: Vec<usize> = (0..have.len())
        .filter(|k| have[*k..].starts_with(&find))
        .collect();
    let [at] = at[..] else { return None };
    let text = [
        &all[..at],
        &[change.put.as_str()][..],
        &all[at + find.len()..],
    ];
    Some((text.concat().concat(), at + 1))
}

/// Whether nothing of `path` can be part of this tree's build, whatever its configuration: another
/// processor's code, tools, documentation, the reference of the GKI interface.
pub fn never_built(path: &str) -> bool {
    let other_arch = path
        .strip_prefix("arch/")
        .is_some_and(|p| p.contains('/') && !p.starts_with("arm/") && !p.starts_with("arm64/"));
    let aside = [
        "Documentation/",
        "tools/testing/",
        "samples/",
        "android/abi_gki_",
    ];
    other_arch || aside.iter().any(|a| path.starts_with(a))
}

/// Whether `path` is a source file that this tree's last build did not read.
pub fn not_compiled(path: &str, compiled: &std::collections::HashSet<String>) -> bool {
    let source = [".c", ".h", ".S"].iter().any(|e| path.ends_with(e));
    source && !compiled.is_empty() && !compiled.contains(path)
}

/// Whether `diff`, a commit of the tree, made the tree's side of an open place in `content`: a line
/// it added is only there, or one it took out is only on the other sides.
pub fn made_by(content: &[u8], diff: &[u8]) -> bool {
    let diff = String::from_utf8_lossy(diff);
    let of = |sign: char| -> Vec<String> {
        let changed = diff.lines().filter_map(|l| l.strip_prefix(sign));
        let text = changed.map(|l| format!("{l}\n")).collect::<String>();
        let mut all = lines(text.as_bytes());
        all.retain(|l| telling(l));
        all
    };
    let (added, gone) = (of('+'), of('-'));
    conflict::parse(content).is_some_and(|s| {
        s.iter().any(|s| {
            let Segment::Block(b) = s else { return false };
            let (ours, base, theirs) = (lines(&b.ours), lines(&b.base), lines(&b.theirs));
            added.iter().any(|l| ours.contains(l) && !base.contains(l))
                || gone
                    .iter()
                    .any(|l| !ours.contains(l) && (base.contains(l) || theirs.contains(l)))
        })
    })
}

/// Whether `ours` is another file than the upstream's `base` rather than a changed one: less than
/// half of the lines of `base` are in it.
pub fn replaced(base: &[u8], ours: &[u8]) -> bool {
    let mut left = std::collections::HashMap::new();
    for l in lines(ours) {
        *left.entry(l).or_insert(0usize) += 1;
    }
    let base: Vec<String> = lines(base).into_iter().filter(|l| telling(l)).collect();
    let kept = base.iter().filter(|l| match left.get_mut(*l) {
        Some(n) if *n > 0 => {
            *n -= 1;
            true
        }
        _ => false,
    });
    kept.count() * 2 < base.len()
}

/// Decide the places of `content` that a rule answers for, `built` telling whether any build of
/// this tree can use the file. The new content, and what was decided; `None` when no rule answers.
pub fn settle(path: &str, content: &[u8], built: bool) -> Option<(Vec<u8>, Vec<Settled>)> {
    let segments = conflict::parse(content)?;
    let mut out: Vec<u8> = Vec::new();
    let mut done = Vec::new();
    for s in segments {
        match s {
            Segment::Text(t) => out.extend(t),
            Segment::Block(b) => match decide(path, &b, built) {
                Some((rule, text)) => {
                    done.push(Settled {
                        rule,
                        line: out.iter().filter(|c| **c == b'\n').count() + 1,
                        ours: lossy(&b.ours),
                        theirs: lossy(&b.theirs),
                        text: lossy(&text),
                    });
                    out.extend(text);
                }
                None => out.extend(with_markers(&b)),
            },
        }
    }
    (!done.is_empty()).then_some((out, done))
}

/// Every open place of `content` with the tree's lines, for a driver without a device.
pub fn keep(content: &[u8]) -> Option<(Vec<u8>, Vec<Settled>)> {
    let mut out: Vec<u8> = Vec::new();
    let mut done = Vec::new();
    for s in conflict::parse(content)? {
        match s {
            Segment::Text(t) => out.extend(t),
            Segment::Block(b) => {
                done.push(Settled {
                    rule: Rule::Unused,
                    line: out.iter().filter(|c| **c == b'\n').count() + 1,
                    ours: lossy(&b.ours),
                    theirs: lossy(&b.theirs),
                    text: lossy(&b.ours),
                });
                out.extend(b.ours);
            }
        }
    }
    Some((out, done))
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The place as it was, with the markers of the three sides.
pub fn with_markers(b: &Block) -> Vec<u8> {
    let parts: [&[u8]; 7] = [
        b"<<<<<<< tree\n",
        &b.ours,
        b"||||||| base\n",
        &b.base,
        b"=======\n",
        &b.theirs,
        b">>>>>>> release\n",
    ];
    parts.concat()
}

fn decide(path: &str, b: &Block, built: bool) -> Option<(Rule, Vec<u8>)> {
    if path.rsplit('/').next() == Some(".gitignore") {
        return Some((Rule::Ignores, b.ours.clone()));
    }
    if !built {
        return Some((Rule::NotBuilt, b.theirs.clone()));
    }
    if path == "Makefile" && [&b.ours, &b.base, &b.theirs].iter().all(|s| versions(s)) {
        return Some((Rule::Version, b.theirs.clone()));
    }
    let (ours, base, theirs) = (lines(&b.ours), lines(&b.base), lines(&b.theirs));
    if ours == theirs {
        return Some((Rule::Same, b.ours.clone()));
    }
    if has_change(&base, &theirs, &ours) {
        return Some((Rule::Held, b.ours.clone()));
    }
    if has_change(&base, &ours, &theirs) {
        return Some((Rule::Holds, b.theirs.clone()));
    }
    if comments(&ours) && comments(&theirs) && (base.is_empty() || comments(&base)) {
        return Some((Rule::Comment, b.theirs.clone()));
    }
    if let Some(t) = guarded(b, &base) {
        return Some((Rule::Guarded, t));
    }
    if base.is_empty() && independent(&ours, &theirs) {
        return Some((Rule::Both, [&b.ours[..], &b.theirs[..]].concat()));
    }
    if let Some(t) = renamed(b) {
        return Some((Rule::Renamed, t));
    }
    words(b).map(|t| (Rule::Words, t))
}

/// Whether every line sets a part of the kernel's version.
fn versions(side: &[u8]) -> bool {
    let known = ["VERSION", "PATCHLEVEL", "SUBLEVEL", "EXTRAVERSION", "NAME"];
    let text = String::from_utf8_lossy(side);
    let mut names = text
        .lines()
        .map(|l| l.split('=').next().unwrap_or("").trim());
    !side.is_empty() && names.all(|n| known.contains(&n))
}

/// The lines without their spacing, blank ones left out.
fn lines(side: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(side)
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect()
}

/// Whether `other` has the change from `base` to `side`: every run of lines it adds, whole, once
/// and in order, and none of the lines it takes out. A run of braces and the like tells nothing.
fn has_change(base: &[String], side: &[String], other: &[String]) -> bool {
    // Lines under a condition may be there for another configuration only.
    if !balanced(other) || other.iter().any(|l| l.starts_with("#else")) {
        return false;
    }
    let bytes = |l: &[String]| l.iter().map(|x| format!("{x}\n")).collect::<String>();
    let mut from = 0;
    let mut changed = false;
    for part in conflict::diff(bytes(base).as_bytes(), bytes(side).as_bytes()) {
        let Part::Differ(gone, new) = part else {
            continue;
        };
        changed = true;
        let (gone, new) = (lines(&gone), lines(&new));
        if gone
            .iter()
            .any(|l| telling(l) && other.contains(l) && !new.contains(l))
        {
            return false;
        }
        if new.is_empty() {
            // A line taken out has to be seen to be gone, not to have become another one.
            let out = |p: &Part| {
                matches!(p, Part::Differ(g, n) if lines(n).is_empty()
                    && gone.iter().all(|l| lines(g).contains(l)))
            };
            let all = conflict::diff(bytes(base).as_bytes(), bytes(other).as_bytes());
            if !gone.iter().any(|l| telling(l)) || !all.iter().any(out) {
                return false;
            }
            continue;
        }
        let at = |k: usize| other[k..].starts_with(&new);
        let found: Vec<usize> = (0..other.len()).filter(|k| at(*k)).collect();
        match found[..] {
            [k] if k >= from && new.iter().any(|l| telling(l)) => from = k + new.len(),
            _ => return false,
        }
    }
    changed
}

/// A line that stands for itself: more than a brace, a jump or a preprocessor end.
pub(crate) fn telling(line: &str) -> bool {
    line.chars().filter(|c| c.is_alphanumeric()).count() >= 8
}

/// Whether two runs of added lines can stand one after the other: declarations, list entries,
/// includes and log lines, none of them on both sides.
fn independent(ours: &[String], theirs: &[String]) -> bool {
    let alone = |side: &[String]| side.iter().all(|l| entry(l)) && balanced(side);
    let log = |side: &[String]| side.iter().all(|l| logs(l));
    let shared = ours.iter().any(|l| theirs.contains(l) && telling(l));
    let any = !ours.is_empty() && !theirs.is_empty();
    any && !shared && ((alone(ours) && alone(theirs)) || log(ours) || log(theirs))
}

/// The place with the release's lines where the tree has the upstream's, when the tree's change is
/// a condition around them: `#if`, lines of its own, `#else` in front, or `#endif` behind.
fn guarded(b: &Block, base: &[String]) -> Option<Vec<u8>> {
    let ours = String::from_utf8_lossy(&b.ours);
    let mine: Vec<&str> = ours.split_inclusive('\n').collect();
    let directive = |l: &str, d: &str| l.trim_start().starts_with(d);
    let told = |l: &&str| !l.trim().is_empty();
    // `#endif` alone: the release's lines are the end of the branch it closes.
    if base.is_empty() {
        let mut lines = mine.iter().copied().filter(told);
        let alone = lines.next().is_some_and(|l| directive(l, "#endif")) && lines.next().is_none();
        return alone.then(|| [&b.theirs[..], &b.ours[..]].concat());
    }
    let first = mine.iter().copied().find(told)?;
    let split = mine.iter().rposition(|l| directive(l, "#else"))?;
    let head = mine[..=split].concat();
    let rest = mine[split + 1..].concat();
    let open = lines(mine[..split].concat().as_bytes());
    let own = directive(first, "#if") && !balanced(&open) && lines(rest.as_bytes()) == base;
    own.then(|| [head.as_bytes(), &b.theirs[..]].concat())
}

/// Whether the preprocessor conditions of the lines open and close among themselves.
fn balanced(side: &[String]) -> bool {
    let mut depth = 0i32;
    for l in side {
        if l.starts_with("#if") {
            depth += 1;
        } else if l.starts_with("#endif") {
            depth -= 1;
        }
        if depth < 0 {
            return false;
        }
    }
    depth == 0
}

fn word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// A line whose place among its neighbours does not matter: a preprocessor line, an entry of an
/// enum, an exported symbol, a declaration of a variable without a computed value.
fn entry(l: &str) -> bool {
    if l.starts_with("#include") || l.starts_with("#if") || l.starts_with("#endif") {
        return true;
    }
    if l.starts_with("EXPORT_") && l.ends_with(");") {
        return true;
    }
    if let Some(name) = l.strip_suffix(',') {
        return word(name);
    }
    let Some(l) = l.strip_suffix(';') else {
        return false;
    };
    let (decl, value) = l.split_once('=').unwrap_or((l, "0"));
    let value = value.trim();
    let plain = value == "{ }" || value == "{}" || word(value.trim_start_matches('-'));
    let words: Vec<&str> = decl.split_whitespace().collect();
    let first = words.first().copied().unwrap_or("");
    let names = |c: char| c.is_alphanumeric() || " _*,[]".contains(c);
    let jump = ["return", "goto", "case", "else", "break", "continue"];
    plain && words.len() >= 2 && word(first) && !jump.contains(&first) && decl.chars().all(names)
}

/// A call that only writes to the log, on one line.
fn logs(l: &str) -> bool {
    let Some((name, _)) = l.split_once('(') else {
        return false;
    };
    let level = ["_info", "_dbg", "_err", "_warn", "_debug", "_notice"];
    word(name) && l.ends_with(");") && (name == "printk" || level.iter().any(|s| name.ends_with(s)))
}

/// A word of the text with the spacing before it.
#[derive(Clone)]
struct Word<'a> {
    space: &'a [u8],
    text: &'a [u8],
}

fn split_words(side: &[u8]) -> Vec<Word<'_>> {
    let named = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let mut out = Vec::new();
    let mut i = 0;
    while i < side.len() {
        let start = i;
        while i < side.len() && side[i].is_ascii_whitespace() {
            i += 1;
        }
        let at = i;
        if i < side.len() {
            i += 1;
            while named(side[at]) && i < side.len() && named(side[i]) {
                i += 1;
            }
        }
        out.push(Word {
            space: &side[start..at],
            text: &side[at..i],
        });
    }
    out
}

/// A change: words `at..end` of the base replaced by words `from..to` of a side.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Edit {
    at: usize,
    end: usize,
    from: usize,
    to: usize,
}

/// The changes from `a` to `b` by longest common subsequence. `None` past a size where it costs
/// more than the question is worth.
fn edits(a: &[Word], b: &[Word]) -> Option<Vec<Edit>> {
    let (n, m) = (a.len(), b.len());
    if n * m > 1_000_000 {
        return None;
    }
    let mut best = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            best[at(i, j)] = if a[i].text == b[j].text {
                best[at(i + 1, j + 1)] + 1
            } else {
                best[at(i + 1, j)].max(best[at(i, j + 1)])
            };
        }
    }
    let mut out: Vec<Edit> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i].text == b[j].text {
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let del = j == m || (i < n && best[at(i + 1, j)] >= best[at(i, j + 1)]);
        let (at, from) = (i, j);
        if del {
            i += 1;
        } else {
            j += 1;
        }
        match out.last_mut() {
            Some(e) if e.end == at && e.to == from => (e.end, e.to) = (i, j),
            _ => out.push(Edit {
                at,
                end: i,
                from,
                to: j,
            }),
        }
    }
    Some(out)
}

/// The release's lines with the name the tree uses, when every change of the tree puts the same
/// words in place of the same others and leaves none of those.
fn renamed(b: &Block) -> Option<Vec<u8>> {
    let (base, ours) = (split_words(&b.base), split_words(&b.ours));
    let theirs = split_words(&b.theirs);
    let texts = |w: &[Word]| -> Vec<Vec<u8>> { w.iter().map(|w| w.text.to_vec()).collect() };
    let changes = edits(&base, &ours)?;
    let first = changes.first()?;
    let (old, new) = (
        texts(&base[first.at..first.end]),
        texts(&ours[first.from..first.to]),
    );
    let name = |w: &[Vec<u8>]| w.iter().any(|t| t[0].is_ascii_alphabetic() || t[0] == b'_');
    let same = |e: &Edit| texts(&base[e.at..e.end]) == old && texts(&ours[e.from..e.to]) == new;
    if !name(&old) || !name(&new) || !changes.iter().all(same) {
        return None;
    }
    // Another function in a call is another function, not another name.
    if base.get(first.end).is_some_and(|w| w.text == b"(") {
        return None;
    }
    let holds = |w: &[Word]| texts(w).windows(old.len()).any(|x| x == old);
    if holds(&ours) || !holds(&theirs) || texts(&theirs).windows(new.len()).any(|x| x == new) {
        return None;
    }
    let mut out = Vec::new();
    let mut k = 0;
    while k < theirs.len() {
        out.extend_from_slice(theirs[k].space);
        if texts(&theirs[k..(k + old.len()).min(theirs.len())]) == old {
            // Written together, as the tree has them.
            for (i, w) in ours[first.from..first.to].iter().enumerate() {
                out.extend_from_slice(if i == 0 { b"" } else { w.space });
                out.extend_from_slice(w.text);
            }
            k += old.len();
        } else {
            out.extend_from_slice(theirs[k].text);
            k += 1;
        }
    }
    Some(out)
}

/// The place with the changes of both sides, when they touch different words. Refused when a change
/// holds a brace or a word that steers the flow: what those reach is not seen in the place itself.
fn words(b: &Block) -> Option<Vec<u8>> {
    const STEERS: [&[u8]; 13] = [
        b"if",
        b"else",
        b"for",
        b"while",
        b"do",
        b"switch",
        b"case",
        b"default",
        b"break",
        b"continue",
        b"return",
        b"goto",
        b"{",
    ];
    let (base, ours, theirs) = (
        split_words(&b.base),
        split_words(&b.ours),
        split_words(&b.theirs),
    );
    if base.is_empty() || ours.is_empty() || theirs.is_empty() {
        return None;
    }
    let (o, t) = (edits(&base, &ours)?, edits(&base, &theirs)?);
    // The same change on both sides is one change.
    let texts = |w: &[Word]| w.iter().map(|w| w.text.to_vec()).collect::<Vec<_>>();
    let mut added = t.clone();
    added.retain(|x| {
        let same = |e: &Edit| {
            (e.at, e.end) == (x.at, x.end)
                && texts(&ours[e.from..e.to]) == texts(&theirs[x.from..x.to])
        };
        !o.iter().any(same)
    });
    let steers = |w: &[Word]| {
        let mut texts = w.iter().map(|w| w.text);
        texts.any(|x| STEERS.contains(&x) || x == b"}")
    };
    // `= { }` empties a variable and steers nothing.
    let empties = |w: &[Word]| w.iter().map(|w| w.text).eq([&b"="[..], b"{", b"}"]);
    let safe = |e: &Edit, side: &[Word]| {
        !steers(&base[e.at..e.end])
            && (empties(&side[e.from..e.to]) || !steers(&side[e.from..e.to]))
    };
    if !o.iter().all(|e| safe(e, &ours)) || !t.iter().all(|e| safe(e, &theirs)) {
        return None;
    }
    // Half of the words stand on both sides, or there is no telling what a change belongs to.
    let mut kept = vec![(Some(0), Some(0)); base.len()];
    let place = |side: &[Edit], at: usize| {
        let mut shift = 0isize;
        for e in side.iter().filter(|e| e.at <= at) {
            if at < e.end {
                return None;
            }
            if e.end <= at {
                shift = e.to as isize - e.end as isize;
            }
        }
        usize::try_from(at as isize + shift).ok()
    };
    for (at, k) in kept.iter_mut().enumerate() {
        *k = (place(&o, at), place(&t, at));
    }
    let both = kept
        .iter()
        .filter(|k| k.0.is_some() && k.1.is_some())
        .count();
    if both * 2 < base.len() {
        return None;
    }
    // Two changes that meet are one place after all, but for words that only go.
    let removes = |e: &Edit| e.from == e.to;
    for e in &o {
        for x in &added {
            let (a, b) = if (e.at, e.end) <= (x.at, x.end) {
                (e, x)
            } else {
                (x, e)
            };
            let meet = a.end == b.at && a.end > a.at && (removes(a) || removes(b));
            if a.end > b.at || (a.end == b.at && !meet) {
                return None;
            }
        }
    }
    let mut out = Vec::new();
    let mut put = |space: &[u8], text: &[u8]| {
        out.extend_from_slice(space);
        out.extend_from_slice(text);
    };
    for at in 0..=base.len() {
        for (side, words) in [(&o, &ours), (&added, &theirs)] {
            for e in side.iter().filter(|e| e.at == at) {
                words[e.from..e.to]
                    .iter()
                    .for_each(|w| put(w.space, w.text));
            }
        }
        // A word that stays has the spacing of the side that changed it.
        if let Some((Some(i), Some(j))) = kept.get(at) {
            let changed = ours[*i].space != base[at].space;
            put(
                if changed {
                    ours[*i].space
                } else {
                    theirs[*j].space
                },
                base[at].text,
            );
        }
    }
    Some(out)
}

/// Whether every line is a comment of its own.
fn comments(side: &[String]) -> bool {
    let mark =
        |l: &String| l.starts_with("/*") || l.starts_with("* ") || l.starts_with("//") || l == "*";
    !side.is_empty()
        && side.iter().all(mark)
        && !side.iter().any(|l| l.contains("*/") && !l.ends_with("*/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(path: &str, ours: &str, base: &str, theirs: &str) -> Option<(Rule, String)> {
        let b = Block {
            ours: ours.into(),
            base: base.into(),
            theirs: theirs.into(),
            group: 0,
        };
        decide(path, &b, true).map(|(r, t)| (r, lossy(&t)))
    }

    fn c(ours: &str, base: &str, theirs: &str) -> Option<(Rule, String)> {
        place("a.c", ours, base, theirs)
    }

    // The places below are from the way of the MT6789 tree from 5.10.198 to 5.10.276.

    #[test]
    fn the_version_is_the_releases_and_an_ignore_list_the_trees() {
        let got = place(
            "Makefile",
            "SUBLEVEL = 258\n",
            "SUBLEVEL = 198\n",
            "SUBLEVEL = 199\n",
        );
        assert_eq!(got, Some((Rule::Version, "SUBLEVEL = 199\n".into())));
        let got = place(".gitignore", "KernelSU/\n", "*.o\n", "*.o\n*.su\n");
        assert_eq!(got, Some((Rule::Ignores, "KernelSU/\n".into())));
        assert!(place("drivers/a/Makefile", "a = 1\n", "a = 2\n", "a = 3\n").is_none());
    }

    #[test]
    fn a_change_one_side_has_already_is_taken_from_that_side() {
        // drivers/spi/spi-mt65xx.c: spacing.
        let ours = "\tif (r > 0) {\n\t\tmemcpy(&reg_val,\n\t\ttrans->tx_buf, r);\n\t}\n";
        let theirs = "\tif (r > 0) {\n\t\tmemcpy(&reg_val,\n\t\t\ttrans->tx_buf, r);\n\t}\n";
        let base = "\tif (r > 0) {\n\t\tmemcpy(&reg_val, trans->tx_buf, r);\n";
        assert_eq!(c(ours, base, theirs), Some((Rule::Same, ours.into())));
        // drivers/clk/mediatek/clk-mt6765.c
        let ours =
            "\tif (!clk_data)\n\t\treturn -ENOMEM;\n\n\tr = of_property_read_u32(node, val);\n";
        let theirs = "\tif (!clk_data)\n\t\treturn -ENOMEM;\n";
        assert_eq!(c(ours, "", theirs), Some((Rule::Held, ours.into())));
        // drivers/hid/hid-core.c
        let base = "\ts32 a = value >> (n - 1);\n";
        let ours = "\ts32 a;\n\n\tif (!value || !n)\n\t\treturn 0;\n\n\ta = value >> (n - 1);\n";
        let theirs = ours.replace("\ta = v", "\tif (n > 32)\n\t\tn = 32;\n\n\ta = v");
        // The tree's lines are not one run in the release's: left open.
        assert_eq!(c(ours, base, &theirs), None);
        // crypto/authencesn.c: the line that goes is not kept.
        let ours = "\tif (assoclen < 8)\n\t\treturn -EINVAL;\n\n\tcryptlen -= authsize;\n";
        let theirs = "\tif (assoclen < 8)\n\t\treturn -EINVAL;\n";
        let got = c(ours, "\tcryptlen -= authsize;\n", theirs);
        assert_eq!(got, Some((Rule::Holds, theirs.into())));
        // A line the tree took out and the release changed is in neither state.
        assert_eq!(
            c("", "\tcryptlen -= authsize;\n", "\tcryptlen -= size;\n"),
            None
        );
    }

    #[test]
    fn added_lines_that_stand_alone_are_both_kept() {
        // include/linux/page-flags.h
        let ours = "#ifdef CONFIG_MTK_VM_DEBUG\n\tPG_debug,\n#endif\n";
        let theirs = "#if defined(CONFIG_64BIT)\n\tPG_oem_reserved_1,\n#endif\n";
        assert_eq!(
            c(ours, "", theirs),
            Some((Rule::Both, format!("{ours}{theirs}")))
        );
        // drivers/i2c/busses/i2c-mt65xx.c
        let ours = "\tint i, j;\n\tu8 *dma_multi_wr_buf;\n\tstruct i2c_msg multi_msg[1];\n";
        let theirs = "\tbool write_then_read_en = false;\n";
        assert_eq!(
            c(ours, "", theirs),
            Some((Rule::Both, format!("{ours}{theirs}")))
        );
        // drivers/media/platform/mtk-jpeg/mtk_jpeg_core.c
        let ours = "\tv4l2_info(&jpeg->v4l2_dev, \"release\");\n";
        let theirs = "\n\tcancel_delayed_work_sync(&jpeg->job_timeout_work);\n";
        assert_eq!(
            c(ours, "", theirs),
            Some((Rule::Both, format!("{ours}{theirs}")))
        );
        // drivers/base/power/runtime.c: two calls, one meant in place of the other.
        assert_eq!(
            c(
                "\tflush_work(&dev->work);\n",
                "",
                "\tcancel_work_sync(&dev->work);\n"
            ),
            None
        );
        // One declares, the other computes.
        assert_eq!(c("\tint i;\n", "", "\tr = probe(dev);\n"), None);
    }

    #[test]
    fn a_change_to_lines_the_tree_put_under_a_condition_goes_to_them() {
        // kernel/irq/irqdesc.c, with the line between the two places.
        let own = "#if defined(CONFIG_MTK_FIX)\n\tif (lookup) {\n\t\tirq_enter();\n\t}\n#else\n";
        let ours = format!("{own}\tif (lookup)\n");
        let theirs = "\tif (lookup) {\n\t\t__irq_enter_raw();\n";
        assert_eq!(
            c(&ours, "\tif (lookup)\n", theirs),
            Some((Rule::Guarded, format!("{own}{theirs}")))
        );
        let (ours, theirs) = ("#endif//CONFIG_MTK_FIX\n", "\t\t__irq_exit_raw();\n\t}\n");
        assert_eq!(
            c(ours, "", theirs),
            Some((Rule::Guarded, format!("{theirs}{ours}")))
        );
        // The tree changed the upstream's lines as well.
        let ours = format!("{own}\tif (look)\n");
        assert_eq!(c(&ours, "\tif (lookup)\n", "\tif (lookup) {\n"), None);
    }

    #[test]
    fn changes_to_different_words_are_both_kept() {
        // kernel/gen_kheaders.sh
        let got = place(
            "kernel/gen_kheaders.sh",
            "    $tar \"$T\" \\\n    --owner=0 --no-recursion \\\n",
            "    tar \"$T\" \\\n    --owner=0 --no-recursion \\\n",
            "    tar \"$T\" \\\n    --owner=0 --no-recursion --mode=u=rw,go=r \\\n",
        );
        let want = "    $tar \"$T\" \\\n    --owner=0 --no-recursion --mode=u=rw,go=r \\\n";
        assert_eq!(got, Some((Rule::Words, want.into())));
        // drivers/dma/mediatek/mtk-uart-apdma.c: one change is the same on both sides.
        let got = c(
            "\tif (d->bits > ORI)\n\t\tput(c, VFF_4G,\n\t\t\t\tupper(d->addr));\n",
            "\tif (d->has_33)\n\t\tput(c, VFF_4G, VFF_4G_EN);\n",
            "\tif (d->has_33)\n\t\tput(c, VFF_ADDR2, upper(d->addr));\n",
        );
        let want = "\tif (d->bits > ORI)\n\t\tput(c, VFF_ADDR2,\n\t\t\t\tupper(d->addr));\n";
        assert_eq!(got, Some((Rule::Words, want.into())));
        // drivers/iio/light/vcnl4035.c
        let got = c(
            "\tu8 buffer[ALIGN(2, 8) + 8];\n",
            "\t/* Ensure aligned timestamp */\n\tu8 buffer[ALIGN(2, 8) + 8]  __aligned(8);\n",
            "\t/* Ensure aligned timestamp */\n\tu8 buffer[ALIGN(2, 8) + 8]  __aligned(8) = { };\n",
        );
        assert_eq!(
            got,
            Some((Rule::Words, "\tu8 buffer[ALIGN(2, 8) + 8] = { };\n".into()))
        );
        // include/trace/events/mmflags.h: each word keeps the line break of the side that made it.
        let got = c(
            "IF_SKIP(PG_skip, \"skip\")\t\\\nIF_DEBUG(PG_debug, \"debug\")\n\n",
            "IF_SKIP(PG_skip, \"skip\")\n",
            "IF_OEM(PG_oem_1, \"oem_1\")\t\\\nIF_SKIP(PG_skip, \"skip\")\n",
        );
        let want = "IF_OEM(PG_oem_1, \"oem_1\")\t\\\nIF_SKIP(PG_skip, \"skip\")\t\\\nIF_DEBUG(PG_debug, \"debug\")\n\n";
        assert_eq!(got, Some((Rule::Words, want.into())));
        // sound/soc/codecs/mt6359.c: the tree replaced what the release's line belongs to.
        let got = c(
            "\t/* get auxadc channel */\n\tpriv->cal = devm_get(dev, \"cal\");\n\tret = PTR_ERR(priv->cal);\n",
            "\tret = read_u32(np, \"mic-type-2\",\n\t\t&priv->mux_select[MIC_2]);\n",
            "\tret = read_u32(np, \"mic-type-2\",\n\t\t&priv->mux_select[MIC_2]);\n\tof_node_put(np);\n",
        );
        assert_eq!(got, None);
        // fs/file.c: comments are not put together from parts.
        let got = c("\t * a b c\n", "\t * a b\n", "\t * x a b\n");
        assert_eq!(got, Some((Rule::Comment, "\t * x a b\n".into())));
        // The same word changed on both sides (net/netfilter/xt_dccp.c).
        let got = c(
            "\tx = op[i] < 2 || last;\n",
            "\tx = op[i] < 2;\n",
            "\tx = op[i] <= DCCPO_MAX || last;\n",
        );
        assert_eq!(got, None);
    }

    #[test]
    fn a_name_the_tree_changed_is_put_into_the_releases_lines() {
        // fs/file.c
        let base = "\tfdt = alloc(n - 1);\n\tif (!fdt) {\n\t\t*errorp = -ENOMEM;\n\t}\n\
                    \tif (fdt->max < n) {\n\t\t*errorp = -EMFILE;\n";
        let ours = base.replace("*errorp", "error");
        let theirs = "\tfdt = alloc(n);\n\tif (IS_ERR(fdt)) {\n\t\t*errorp = PTR_ERR(fdt);\n";
        let want = theirs.replace("*errorp", "error");
        assert_eq!(c(&ours, base, theirs), Some((Rule::Renamed, want)));
        // Another function is called.
        assert_eq!(
            c(
                "\tset_c(d);\n",
                "\tget_c(d);\n",
                "\tif (d)\n\t\tget_c(d);\n"
            ),
            None
        );
        // One more change of the tree, or a line left with the old name.
        let more = ours.replace("n - 1", "n - 2");
        assert_eq!(c(&more, base, theirs), None);
        let part = base.replacen("*errorp", "error", 1);
        assert_eq!(c(&part, base, theirs), None);
    }

    #[test]
    fn a_file_with_little_of_the_upstreams_left_is_the_trees_own() {
        let base = "int first_line;\nint second_line;\nint third_line;\n}\n";
        assert!(replaced(
            base.as_bytes(),
            b"int first_line;\nint vendor_line;\n}\n"
        ));
        assert!(!replaced(
            base.as_bytes(),
            b"int first_line;\nint third_line;\n"
        ));
        // A line that is there once does not stand for two.
        assert!(replaced(
            b"int a_line_x;\nint a_line_x;\nint b_line_x;\n",
            b"int a_line_x;\n"
        ));
    }

    #[test]
    fn a_change_to_the_flow_is_never_put_together() {
        // drivers/pinctrl/mediatek/pinctrl-paris.c: each change alone is right, the two together
        // call drive_get after the raw case.
        let base = "\tif (hw->get)\n\t\terr = hw->get(hw);\n\telse\n\t\terr = -ENOTSUPP;\n";
        let ours = format!(
            "\tif (raw)\n\t\terr = mtk_hw_get_value(hw);\n\telse {}",
            &base[1..]
        );
        let theirs = "\tif (!hw->get)\n\t\tbreak;\n\terr = hw->get(hw);\n";
        assert_eq!(c(&ours, base, theirs), None);
    }

    #[test]
    fn a_file_keeps_the_places_no_rule_answers_for() {
        let open =
            "<<<<<<< tree\n\tflush(d);\n||||||| base\n=======\n\tcancel(d);\n>>>>>>> release\n";
        let text = format!(
            "a\n<<<<<<< x\n#include <a.h>\n||||||| b\n=======\n#include <b.h>\n>>>>>>> y\nb\n{open}c\n"
        );
        let (out, done) = settle("a.c", text.as_bytes(), true).unwrap();
        assert_eq!(
            lossy(&out),
            format!("a\n#include <a.h>\n#include <b.h>\nb\n{open}c\n")
        );
        assert_eq!((done.len(), done[0].line), (1, 2));
        assert!(settle("a.c", &out, true).is_none());
        let (out, done) = settle("a.c", &out, false).unwrap();
        assert!(lossy(&out).ends_with("b\n\tcancel(d);\nc\n"));
        assert_eq!(done[0].rule, Rule::NotBuilt);
        assert!(
            never_built("arch/powerpc/lib/Makefile") && never_built("android/abi_gki_aarch64.xml")
        );
        assert!(!never_built("arch/arm64/mm/fault.c") && !never_built("arch/Kconfig"));
    }
}
