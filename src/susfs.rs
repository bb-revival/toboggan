// Fitting the SUSFS patch to a tree (docs/verbs.md, SUSFS, U1 to U6).
//
// SUSFS changes the kernel through one patch, made for one release of the upstream. `patch` finds a
// hunk's place by the lines around it, so a tree at another release rejects the hunks whose
// neighbours changed, and allowing it to be fuzzy finds a place that only looks right.
//
// The patch names the version of every file it was made for. With these in the repository the
// change is known exactly: the files before and after it. It is then merged into the tree as any
// other change is, with the rules of `settle.rs` and the resolve screen for what is left. The patch
// itself stays as it was published; what it lacks for this tree becomes a small patch for each
// file, to apply after it.
//
// Only objects are written: no ref, index or work tree changes.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::conflict::{self, Block, Part, Segment};
use crate::mend::{self, Function};
use crate::resolve::{self, Finish};
use crate::settle;
use crate::{git, point_release};

/// How the patch is applied before the ones made here: the flags of the kernel build script.
const FLAGS: [&str; 5] = [
    "-p1",
    "--batch",
    "--forward",
    "--fuzz=0",
    "--no-backup-if-mismatch",
];

/// The first line of every patch written here, which tells them from anyone else's.
const MARK: &str = "Fitted by toboggan susfs";

const EARLY_EXIT: &str =
    "the tree checks here whether the call above failed, and leaves if it did: the lines of SUSFS \
     come after the check, since they are for the case that it did not";

/// Words that stand before a parenthesis without being called.
const KEYWORDS: [&str; 8] = [
    "if", "while", "for", "switch", "return", "sizeof", "typeof", "defined",
];

const ABSENT: &str =
    "the version the patch was made for is not in the repository: fetch the upstream";

const EDITED: &str =
    "the patch does not apply to the version it names, so it was edited by hand: use the \
     published one";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hunk {
    /// What follows the line numbers: the function the hunk is in.
    head: String,
    /// The lines, each with its sign.
    lines: Vec<String>,
}

/// One file of the patch.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    path: String,
    /// The abbreviated blob the patch was made for.
    blob: Option<String>,
    hunks: Vec<Hunk>,
}

/// A place of the tree's file the patch did not reach by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: String,
    pub why: String,
    /// The change, as lines of a diff.
    pub lines: String,
}

/// A name the lines of SUSFS use and the tree does not define.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    pub path: String,
    pub name: String,
    pub line: String,
    /// The tree's own line in place of it, when the tree tells.
    pub instead: Option<String>,
}

/// What it takes to apply the SUSFS patch to a tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fit {
    pub version: String,
    /// The patch, and the commit of its checkout.
    pub patch: PathBuf,
    pub at: Option<String>,
    pub files: usize,
    pub hunks: usize,
    /// The tree has the patch already.
    pub present: bool,
    /// Files with hunks that `patch` rejects, and how many.
    pub rejects: Vec<(String, usize)>,
    pub places: Vec<Place>,
    pub unknown: Vec<Unknown>,
    /// Files with places nothing answers for.
    pub open: Vec<String>,
    /// Files whose version the patch was made for cannot be used, and why.
    pub unseen: Vec<(String, &'static str)>,
    /// Functions SUSFS changes that are not what they were in the version it was made for.
    pub changed: Vec<(String, Vec<String>)>,
    /// The patches to apply after the published one: file name and text.
    pub patches: Vec<(String, String)>,
}

/// The patch in `dir`, a checkout of susfs4ksu, or `dir` itself when it is the patch.
pub fn patch_in(dir: &Path) -> Result<PathBuf> {
    if dir.is_file() {
        return Ok(dir.to_path_buf());
    }
    let at = dir.join("kernel_patches");
    let list = std::fs::read_dir(&at).with_context(|| format!("reading {}", at.display()))?;
    let mut found: Vec<PathBuf> = list
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("50_add_susfs_in_") && name.ends_with(".patch")
        })
        .collect();
    match (found.pop(), found.is_empty()) {
        (Some(p), true) => Ok(p),
        (None, _) => bail!("no 50_add_susfs_in_*.patch in {}", at.display()),
        _ => bail!("several patches in {}: name one of them", at.display()),
    }
}

fn parse(text: &str) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    let (mut old, mut new) = (0usize, 0usize);
    let count = |range: &str| -> usize {
        let n = range.split_once(',').map_or("1", |(_, n)| n);
        n.parse().unwrap_or(0)
    };
    let mut blob = None;
    for l in text.lines() {
        if old + new > 0 {
            let Some(h) = out.last_mut().and_then(|p| p.hunks.last_mut()) else {
                break;
            };
            match l.chars().next() {
                Some('-') => old = old.saturating_sub(1),
                Some('+') => new = new.saturating_sub(1),
                Some('\\') => {}
                _ => (old, new) = (old.saturating_sub(1), new.saturating_sub(1)),
            }
            h.lines.push(l.to_string());
        } else if let Some(r) = l.strip_prefix("index ") {
            blob = r.split_once("..").map(|(b, _)| b.to_string());
        } else if let Some(r) = l.strip_prefix("+++ b/") {
            out.push(Change {
                path: r.split('\t').next().unwrap_or(r).trim().to_string(),
                blob: blob.take(),
                hunks: Vec::new(),
            });
        } else if let (Some(r), Some(p)) = (l.strip_prefix("@@ -"), out.last_mut()) {
            let mut words = r.split(' ');
            old = count(words.next().unwrap_or(""));
            new = count(words.next().unwrap_or(""));
            let head = r.split_once("@@").map_or("", |(_, h)| h.trim());
            p.hunks.push(Hunk {
                head: head.to_string(),
                lines: Vec::new(),
            });
        }
    }
    out
}

fn read(repo: &Path, rev: &str, path: &str) -> Result<Option<String>> {
    let out = git::run(repo, &["cat-file", "blob", &format!("{rev}:{path}")])?;
    text(path, out)
}

fn text(path: &str, out: std::process::Output) -> Result<Option<String>> {
    if !out.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8(out.stdout);
    Ok(Some(text.with_context(|| format!("{path} is not UTF-8"))?))
}

/// A directory of its own for copies of the files, gone with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(repo: &Path) -> Result<Scratch> {
        let dir = git::common_dir(repo)?
            .join("benos-kernel-tool")
            .join(format!("susfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Scratch(dir.canonicalize()?))
    }

    /// `files` written below `name`.
    fn put(&self, name: &str, files: &BTreeMap<String, String>) -> Result<PathBuf> {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir)?;
        for (path, text) in files {
            let at = dir.join(path);
            std::fs::create_dir_all(at.parent().context("a path in a directory")?)?;
            std::fs::write(&at, text).with_context(|| format!("writing {}", at.display()))?;
        }
        Ok(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_patch(dir: &Path, patch: &Path, more: &[&str]) -> Result<bool> {
    let out = Command::new("patch")
        .args(FLAGS)
        .args(more)
        .arg("-d")
        .arg(dir)
        .arg("-i")
        .arg(patch)
        .output()
        .context("running patch")?;
    Ok(out.status.success())
}

/// The files of `parts` below `dir`.
fn collect(dir: &Path, parts: &[Change]) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for p in parts {
        let at = dir.join(&p.path);
        if at.exists() {
            let text = std::fs::read_to_string(&at)
                .with_context(|| format!("reading {}", at.display()))?;
            out.insert(p.path.clone(), text);
        }
    }
    Ok(out)
}

/// The changes from `old` to `new` as a patch, without its header lines above `---`.
fn diff(scratch: &Scratch, path: &str, old: &str, new: &str) -> Result<String> {
    let one = |text: &str| BTreeMap::from([(path.to_string(), text.to_string())]);
    for (side, text) in [("a", old), ("b", new)] {
        let _ = std::fs::remove_dir_all(scratch.0.join(side));
        scratch.put(side, &one(text))?;
    }
    let (a, b) = (format!("a/{path}"), format!("b/{path}"));
    let mut args = vec![
        "-c",
        "diff.noprefix=false",
        "diff",
        "--no-index",
        "--no-color",
    ];
    args.extend([
        "--no-ext-diff",
        "--src-prefix=",
        "--dst-prefix=",
        "--",
        &a,
        &b,
    ]);
    let out = git::run(&scratch.0, &args)?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(text
        .find("--- ")
        .map_or(String::new(), |i| text[i..].into()))
}

/// The tree's added lines `ours` when they are one check of the line above them that leaves on a
/// failure, and the variables it reads.
fn early_exit(ours: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = ours
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let (first, rest) = lines.split_first()?;
    let test = first.strip_prefix("if (")?;
    let (test, rest) = match (test.strip_suffix(") {"), test.strip_suffix(')')) {
        (Some(t), _) => (t, rest.strip_suffix(&["}"])?),
        (_, Some(t)) if rest.len() == 1 => (t, rest),
        _ => return None,
    };
    let leaves = |l: &&str| {
        ["goto ", "return", "break;", "continue;"]
            .iter()
            .any(|w| l.starts_with(w))
            && l.ends_with(';')
    };
    if rest.len() != 1 || !rest.iter().all(leaves) {
        return None;
    }
    Some(names(test).into_iter().map(|(n, _)| n).collect())
}

/// Settle the places of a merged file: the rules for a release first, then the one for a check the
/// tree gained where SUSFS adds its lines. The new content, the reasons, and the places left.
fn settled(path: &str, content: &[u8]) -> (Vec<u8>, Vec<String>, usize) {
    let mut why = Vec::new();
    let mut content = content.to_vec();
    if let Some((text, done)) = settle::settle(path, &content, true) {
        let told = |s: &settle::Settled| s.rule.why().replace("release", "SUSFS patch");
        why.extend(done.iter().map(told));
        content = text;
    }
    let mut open = 0;
    let mut out = Vec::new();
    for s in conflict::parse(&content).unwrap_or(vec![Segment::Text(content.clone())]) {
        match s {
            Segment::Text(t) => out.extend(t),
            Segment::Block(b) => match after_check(&b) {
                Some(t) => {
                    why.push(EARLY_EXIT.to_string());
                    out.extend(t);
                }
                None => {
                    open += 1;
                    out.extend(settle::with_markers(&b));
                }
            },
        }
    }
    (out, why, open)
}

fn after_check(b: &Block) -> Option<Vec<u8>> {
    let ours = String::from_utf8_lossy(&b.ours);
    let theirs = String::from_utf8_lossy(&b.theirs);
    if !b.base.is_empty() || theirs.trim().is_empty() {
        return None;
    }
    let read = early_exit(&ours)?;
    // Lines that look at the same variable may be there to handle the failure.
    let used = names(&theirs);
    (!used.iter().any(|(n, _)| read.contains(n))).then(|| [&b.ours[..], &b.theirs[..]].concat())
}

/// The names in `code`, comments, strings and preprocessor conditions aside, and whether each is
/// called or written in capitals.
fn names(code: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut comment = false;
    for l in code.lines() {
        let t = l.trim_start();
        if t.starts_with('#') && !t.starts_with("#define") {
            continue;
        }
        let c: Vec<char> = l.chars().collect();
        let (mut i, mut quote) = (0, None);
        while i < c.len() {
            let two = (c[i], c.get(i + 1).copied().unwrap_or(' '));
            if comment {
                comment = two != ('*', '/');
                i += if comment { 1 } else { 2 };
            } else if let Some(q) = quote {
                i += match c[i] {
                    '\\' => 1,
                    x if x == q => {
                        quote = None;
                        0
                    }
                    _ => 0,
                } + 1;
            } else if two == ('/', '/') {
                break;
            } else if two == ('/', '*') {
                comment = true;
                i += 2;
            } else if c[i] == '"' || c[i] == '\'' {
                quote = Some(c[i]);
                i += 1;
            } else if c[i].is_alphabetic() || c[i] == '_' {
                let from = i;
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
                let name: String = c[from..i].iter().collect();
                if KEYWORDS.contains(&name.as_str()) {
                    continue;
                }
                let called = c[i..].iter().find(|x| !x.is_whitespace()) == Some(&'(');
                let capitals = name.len() > 2 && !name.chars().any(|x| x.is_lowercase());
                out.push((name, called || capitals));
            } else if c[i].is_numeric() {
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }
    out
}

fn added(p: &Change) -> impl Iterator<Item = &str> {
    let lines = p.hunks.iter().flat_map(|h| &h.lines);
    lines.filter_map(|l| l.strip_prefix('+'))
}

/// Every text file below `dir`, together.
fn sources(dir: &Path, out: &mut String) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let at = e.path();
        if at.is_dir() {
            sources(&at, out);
        } else if ["c", "h"]
            .iter()
            .any(|x| at.extension().is_some_and(|e| e == *x))
        {
            *out += &std::fs::read_to_string(&at).unwrap_or_default();
        }
    }
}

/// The names the added lines call or write in capitals that neither the tree at `rev` nor SUSFS
/// has, with the line each is first in.
fn unknown_names(
    repo: &Path,
    rev: &str,
    patch: &Path,
    parts: &[Change],
    tree: &BTreeMap<String, String>,
) -> Result<Vec<Unknown>> {
    let mut known: HashSet<String> = HashSet::new();
    let mut take = |text: &str| known.extend(names(text).into_iter().map(|(n, _)| n));
    tree.values().for_each(|t| take(t));
    let mut own = String::new();
    if let Some(dir) = patch.parent() {
        sources(&dir.join("fs"), &mut own);
        sources(&dir.join("include"), &mut own);
    }
    take(&own);
    let lines = || parts.iter().flat_map(|p| added(p).map(move |l| (p, l)));
    for (_, l) in lines() {
        let t = l.trim_start();
        // A declaration, or a function that begins in the first column.
        let first = l.starts_with(|c: char| c.is_alphabetic());
        if t.starts_with("extern ") || t.starts_with("#define ") || first {
            take(l);
        }
    }
    let mut left: Vec<Unknown> = Vec::new();
    for (p, l) in lines().filter(|(p, _)| p.path.ends_with(".c") || p.path.ends_with(".h")) {
        for (name, tells) in names(l) {
            if tells && !known.contains(&name) && !left.iter().any(|u| u.name == name) {
                left.push(Unknown {
                    path: p.path.clone(),
                    name,
                    line: l.to_string(),
                    instead: None,
                });
            }
        }
    }
    if left.is_empty() {
        return Ok(left);
    }
    let mut args = vec!["grep", "-h", "-o", "-w", "-F"];
    left.iter().for_each(|u| args.extend(["-e", &u.name]));
    args.extend([rev, "--", "include", "arch/arm64/include", "*.h"]);
    let out = git::run(repo, &args)?;
    if out.status.code().is_none_or(|c| c > 1) {
        bail!("git grep: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let there: BTreeSet<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .collect();
    left.retain(|u| !there.contains(&u.name));
    Ok(left)
}

/// The line the tree has where the version the patch was made for has `line`: SUSFS copied it,
/// so its copy has to read as the tree's does. Only an assignment to the same variable counts.
fn trees_line(base: &str, tree: &str, line: &str) -> Option<String> {
    let line = line.trim();
    let (to, _) = line.split_once(" = ")?;
    let sets = |l: &&str| l.trim().split_once(" = ").is_some_and(|(v, _)| v == to);
    let mut found = Vec::new();
    for p in conflict::diff(base.as_bytes(), tree.as_bytes()) {
        let Part::Differ(gone, new) = p else { continue };
        let (gone, new) = (
            String::from_utf8_lossy(&gone),
            String::from_utf8_lossy(&new),
        );
        if gone.lines().filter(sets).count() == 1 && gone.lines().any(|l| l.trim() == line) {
            let set: Vec<&str> = new.lines().filter(sets).collect();
            let [one] = set[..] else { return None };
            found.push(one.trim().to_string());
        }
    }
    found.dedup();
    let [one] = &found[..] else { return None };
    Some(one.clone())
}

/// The functions of `text` by name. A system call is named by its first parameter.
fn by_name(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in mend::functions(text) {
        let Function {
            name, head, body, ..
        } = f;
        let of = head.split_once('(').map_or("", |(_, r)| r);
        let name = match name.contains("SYSCALL_DEFINE") {
            true => of.split([',', ')']).next().unwrap_or("").trim().to_string(),
            false => name,
        };
        let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
        out.entry(name).or_default().push(flat);
    }
    out
}

fn changed_functions(base: &str, theirs: &str, tree: &str) -> Vec<String> {
    let (base, theirs, tree) = (by_name(base), by_name(theirs), by_name(tree));
    let differ = |n: &String, other: &BTreeMap<String, Vec<String>>| base.get(n) != other.get(n);
    let both = |n: &&String| differ(n, &theirs) && differ(n, &tree);
    base.keys().filter(both).cloned().collect()
}

/// Whether SUSFS's hunk `h` is one of the rejected ones in `rej`.
fn rejected(h: &Hunk, rej: &[Change]) -> bool {
    rej.iter()
        .flat_map(|p| &p.hunks)
        .any(|r| r.lines == h.lines)
}

/// What decides the open files of a session: the resolve screen.
pub type Decide<'a> = &'a dyn Fn(&resolve::Session) -> Result<Finish>;

/// Fit `patch` to the tree at `rev`. Files with places no rule answers for go to `decide`, which
/// writes them in the session; without it, or when it gives up, they stay in `Fit::open`.
pub fn fit_with(repo: &Path, rev: &str, patch: &Path, decide: Option<Decide>) -> Result<Fit> {
    let rev = git::resolve(repo, rev)?;
    let patch = std::fs::canonicalize(patch).with_context(|| patch.display().to_string())?;
    let published =
        std::fs::read_to_string(&patch).with_context(|| format!("reading {}", patch.display()))?;
    let parts = parse(&published);
    if parts.is_empty() {
        bail!("{} changes no file", patch.display());
    }
    let dir = patch.parent().unwrap_or(Path::new("."));
    let mut fit = Fit {
        version: point_release::version(repo, &rev)?,
        at: git::head(dir).ok(),
        files: parts.len(),
        hunks: parts.iter().map(|p| p.hunks.len()).sum(),
        patch: patch.clone(),
        ..Fit::default()
    };
    let mut tree = BTreeMap::new();
    for p in &parts {
        if let Some(t) = read(repo, &rev, &p.path)? {
            tree.insert(p.path.clone(), t);
        }
    }

    // What the published patch does by itself.
    let scratch = Scratch::new(repo)?;
    let stock = scratch.put("stock", &tree)?;
    if run_patch(&stock, &patch, &["-R", "--dry-run"])? {
        fit.present = true;
        return Ok(fit);
    }
    run_patch(&stock, &patch, &[])?;
    let applied = collect(&stock, &parts)?;
    let mut rejects: BTreeMap<&str, Vec<Change>> = BTreeMap::new();
    for p in &parts {
        let rej = std::fs::read_to_string(stock.join(format!("{}.rej", p.path)));
        if !tree.contains_key(&p.path) {
            fit.rejects.push((p.path.clone(), p.hunks.len()));
            fit.open.push(p.path.clone());
        } else if let Ok(text) = rej {
            // The header of a reject file has no `b/`.
            let text = format!("+++ b/{}\n{text}", p.path);
            let text = text.replacen("\n+++ ", "\n... ", 1);
            let rej = parse(&text);
            let n = rej.iter().map(|r| r.hunks.len()).sum();
            fit.rejects.push((p.path.clone(), n));
            rejects.insert(&p.path, rej);
        }
    }

    // The files the patch was made for, and the same with it.
    let mut base = BTreeMap::new();
    for p in parts.iter().filter(|p| tree.contains_key(&p.path)) {
        let blob = p.blob.as_deref().unwrap_or("");
        let out = git::run(repo, &["cat-file", "blob", blob])?;
        match text(&p.path, out)? {
            Some(t) if !blob.is_empty() => drop(base.insert(p.path.clone(), t)),
            _ => fit.unseen.push((p.path.clone(), ABSENT)),
        }
    }
    let made = scratch.put("made", &base)?;
    // Files that are not there are skipped, so the exit code tells nothing.
    run_patch(&made, &patch, &[])?;
    let theirs = collect(&made, &parts)?;
    base.retain(|path, _| {
        let whole = !made.join(format!("{path}.rej")).exists();
        if !whole {
            fit.unseen.push((path.clone(), EDITED));
        }
        whole
    });
    let theirs: BTreeMap<_, _> = (theirs.into_iter())
        .filter(|(path, _)| base.contains_key(path))
        .collect();

    // The change of SUSFS merged into the tree.
    let commit = |rev: &str, files, parents: &[&str], name: &str| -> Result<String> {
        let tree = git::tree_with(repo, rev, files)?;
        git::commit_tree(repo, &tree, parents, name)
    };
    let from = commit(&rev, &base, &[&rev], "the files SUSFS was made for")?;
    let with = commit(&from, &theirs, &[&from], "SUSFS")?;
    let ours = commit(&rev, &BTreeMap::new(), &[&from], "the tree")?;
    let (merged, conflicts) = git::merge_tree_marked(repo, &ours, &with)?;
    let mut result = applied.clone();
    let mut why: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut by_hand: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for path in base.keys() {
        let marked = git::run(repo, &["cat-file", "blob", &format!("{merged}:{path}")])?.stdout;
        let (text, reasons, left) = match conflicts.contains(path) {
            true => settled(path, &marked),
            false => (marked, Vec::new(), 0),
        };
        if left == 0 {
            why.insert(path.clone(), reasons);
            result.insert(path.clone(), String::from_utf8(text)?);
        } else if rejects.contains_key(path.as_str()) {
            by_hand.insert(path.clone(), text);
        }
        // Otherwise `patch` found the lines around every hunk as they were, which decides it.
    }
    if let (Some(decide), false) = (decide, by_hand.is_empty()) {
        let mut s = resolve::open_merge(repo, &with, &ours)?;
        let recorded = s.recorded()?;
        s.files.retain(|f| by_hand.contains_key(f));
        for (path, text) in by_hand.iter().filter(|(p, _)| !recorded.contains(p)) {
            std::fs::write(s.path().join(path), text)?;
        }
        let all = s.files.clone();
        s.files.retain(|f| !recorded.contains(f));
        let end = match s.files.is_empty() {
            true => Finish::Clean,
            false => decide(&s)?,
        };
        if matches!(end, Finish::Clean | Finish::Recorded { .. }) {
            for path in all {
                let text = std::fs::read_to_string(s.path().join(&path))?;
                why.insert(path.clone(), vec!["decided by hand".to_string()]);
                by_hand.remove(&path);
                result.insert(path, text);
            }
        }
    }
    fit.open.extend(by_hand.into_keys());
    let lost =
        |p: &&(String, usize)| fit.unseen.iter().any(|u| u.0 == p.0) && !fit.open.contains(&p.0);
    let lost: Vec<String> = fit
        .rejects
        .iter()
        .filter(lost)
        .map(|p| p.0.clone())
        .collect();
    fit.open.extend(lost);

    // Names this tree does not have, answered by the line of the tree SUSFS has a copy of.
    fit.unknown = unknown_names(repo, &rev, &patch, &parts, &tree)?;
    for u in &mut fit.unknown {
        let (Some(b), Some(t)) = (base.get(&u.path), tree.get(&u.path)) else {
            continue;
        };
        let Some(mine) = trees_line(b, t, &u.line) else {
            continue;
        };
        if let Some(text) = result.get_mut(&u.path) {
            let one = |l: &str| match l.trim() == u.line.trim() {
                true => l.replace(u.line.trim(), &mine),
                false => l.to_string(),
            };
            *text = text.split_inclusive('\n').map(one).collect();
            u.instead = Some(mine);
        }
    }

    for p in &parts {
        let path = &p.path;
        if let (Some(b), Some(w), Some(t)) = (base.get(path), theirs.get(path), tree.get(path)) {
            let list = changed_functions(b, w, t);
            if !list.is_empty() {
                fit.changed.push((path.clone(), list));
            }
        }
        let (Some(was), Some(is)) = (applied.get(path), result.get(path)) else {
            continue;
        };
        if was == is || fit.open.contains(path) {
            continue;
        }
        let lines = diff(&scratch, path, was, is)?;
        let reason = reason(p, &rejects, why.get(path), &fit.unknown);
        let name = path.trim_end_matches(".c").replace('/', "_");
        let name = format!("{:02}-{name}.patch", fit.patches.len() + 1);
        let patch = format!("{MARK} to {}: {path}\n\n{reason}\n\n{lines}", fit.version);
        fit.patches.push((name, patch));
        fit.places.push(Place {
            path: path.clone(),
            why: reason,
            lines,
        });
    }

    // The patches are only worth something if they give this result after the published one.
    for (i, (_, text)) in fit.patches.iter().enumerate() {
        let at = scratch.0.join(format!("{i}.patch"));
        std::fs::write(&at, text)?;
        if !run_patch(&stock, &at, &[])? {
            bail!("a patch made for {} does not apply", fit.places[i].path);
        }
    }
    let end = collect(&stock, &parts)?;
    if let Some(p) = fit
        .places
        .iter()
        .find(|p| end.get(&p.path) != result.get(&p.path))
    {
        bail!(
            "the patch made for {} gives another file than the merge",
            p.path
        );
    }
    Ok(fit)
}

/// Why `p` needs a patch of its own.
fn reason(
    p: &Change,
    rejects: &BTreeMap<&str, Vec<Change>>,
    why: Option<&Vec<String>>,
    unknown: &[Unknown],
) -> String {
    let mut out = Vec::new();
    let rej = rejects.get(p.path.as_str()).map_or(&[][..], |r| r);
    for (i, h) in p.hunks.iter().enumerate().filter(|(_, h)| rejected(h, rej)) {
        let more = h.lines.iter().any(|l| l.starts_with('-'));
        out.push(format!(
            "Hunk {} of {} of the SUSFS patch for this file ({}) does not apply: the lines around \
             it are others in this tree. {}",
            i + 1,
            p.hunks.len(),
            if h.head.is_empty() {
                "top of the file"
            } else {
                &h.head
            },
            match more {
                true => "Its change is made to the lines of this tree.",
                false => "The lines it adds are the same.",
            }
        ));
    }
    for w in why.into_iter().flatten() {
        out.push(format!("Decided because {w}."));
    }
    for u in unknown.iter().filter(|u| u.path == p.path) {
        if let Some(mine) = &u.instead {
            out.push(format!(
                "This tree has no {}. SUSFS copies the line `{}` of the file; this tree has \
                 `{mine}` there, so the copy reads the same.",
                u.name,
                u.line.trim()
            ));
        }
    }
    if out.is_empty() {
        out.push(
            "The SUSFS patch applies to this file, at another place than its change belongs to."
                .to_string(),
        );
    }
    out.join("\n")
}

/// `fit_with`, nothing decided by hand.
pub fn fit(repo: &Path, rev: &str, patch: &Path) -> Result<Fit> {
    fit_with(repo, rev, patch, None)
}

/// Where the patches for a tree at `version` go unless told otherwise.
pub fn out_dir(repo: &Path, version: &str) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("susfs-local")
        .join(version))
}

impl Fit {
    /// Whether a build with the patches made here needs nothing more.
    pub fn done(&self) -> bool {
        self.open.is_empty() && self.unknown.iter().all(|u| u.instead.is_some())
    }

    /// One line for the report of something else.
    pub fn line(&self) -> String {
        if self.present {
            return format!("SUSFS is in the tree at {} already", self.version);
        }
        let n: usize = self.rejects.iter().map(|r| r.1).sum();
        let open = self.open.len() + self.unknown.iter().filter(|u| u.instead.is_none()).count();
        match (self.patches.len(), n, open) {
            (0, 0, 0) => format!("SUSFS fits {} as published", self.version),
            (p, _, 0) => format!("SUSFS fits {} with {p} small patch(es)", self.version),
            (_, _, o) => format!(
                "SUSFS does not fit {} yet: {o} place(s) to decide",
                self.version
            ),
        }
    }

    /// The settings of the kernel build script for patches in `dir`.
    pub fn settings(&self, dir: &Path) -> String {
        let rej: Vec<String> = self
            .rejects
            .iter()
            .map(|r| format!("{}.rej", r.0))
            .collect();
        let mut o = format!("SUSFS_LOCAL_DIR={}\n", dir.display());
        if !rej.is_empty() {
            o += &format!("SUSFS_EXPECTED_REJECT=\"{}\"\n", rej.join(" "));
        }
        o
    }

    pub fn text(&self) -> String {
        let at = self
            .at
            .as_deref()
            .map_or(String::new(), |a| format!(" at {}", git::short(a)));
        let name = self.patch.file_name().unwrap_or_default().to_string_lossy();
        let mut o = format!(
            "{}\n  {name}{at}: {} hunks in {} files\n",
            self.line(),
            self.hunks,
            self.files
        );
        for p in &self.places {
            o += &format!("\n{}\n", p.path);
            p.why.lines().for_each(|l| o += &format!("  {l}\n"));
            p.lines
                .lines()
                .skip(2)
                .for_each(|l| o += &format!("    {l}\n"));
        }
        if !self.open.is_empty() {
            o += "\nto decide by hand:\n";
            for f in &self.open {
                let why = self.unseen.iter().find(|u| u.0 == *f);
                let gone = why.map_or(String::new(), |u| format!(": {}", u.1));
                o += &format!("  {f}{gone}\n");
            }
        }
        let unknown: Vec<&Unknown> = self
            .unknown
            .iter()
            .filter(|u| u.instead.is_none())
            .collect();
        if !unknown.is_empty() {
            o += "\nnames SUSFS uses that this tree does not have:\n";
            for u in unknown {
                o += &format!("  {} in {}: {}\n", u.name, u.path, u.line.trim());
            }
        }
        if !self.changed.is_empty() {
            o += "\nfunctions SUSFS changes that are not what they were when it was made, worth a \
                  look and a test:\n";
            for (path, list) in &self.changed {
                o += &format!("  {path}: {}\n", list.join(", "));
            }
        }
        o
    }

    /// Write the patches and what they are for to `dir`, in place of the ones made earlier. A
    /// directory with patches of someone else is refused.
    pub fn write(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let mut old = Vec::new();
        for e in std::fs::read_dir(dir)?.flatten() {
            let at = e.path();
            if at.extension().is_some_and(|x| x == "patch") {
                if !std::fs::read_to_string(&at).is_ok_and(|t| t.starts_with(MARK)) {
                    bail!(
                        "{} is not one of toboggan's; name another directory",
                        at.display()
                    );
                }
                old.push(at);
            }
        }
        old.iter().try_for_each(std::fs::remove_file)?;
        for (name, text) in &self.patches {
            std::fs::write(dir.join(name), text)?;
        }
        let readme = format!("{}\nSettings:\n\n{}", self.text(), self.settings(dir));
        std::fs::write(dir.join("README.txt"), readme)
            .with_context(|| format!("writing to {}", dir.display()))
    }
}
