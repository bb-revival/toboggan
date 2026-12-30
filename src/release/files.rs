// The conflicting files of a release merge, decided by rule where one answers (`settle`).
//
// The rule that needs the history is here: a conflict often comes from commits the tree picked off
// the same upstream before. The release brings those itself, in the form that fits its later
// commits, so each such pick is taken out of the tree's file first, where it still comes out
// cleanly.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::unused::Unused;
use crate::point_release::{self, Conflict};
use crate::settle::{self, Elsewhere, Rule, Settled};
use crate::{annotate, catalog, conflict, git};

/// How far a file's history is followed for picks.
const PICKS: &str = "-60";

/// What one conflicting file came to.
#[derive(Debug, Clone)]
pub struct File {
    pub path: String,
    /// The content, markers of open places included; `None` when the file goes.
    pub content: Option<Vec<u8>>,
    /// Places left to decide; one side's deletion of the file counts as one.
    pub open: usize,
    pub settled: Vec<Settled>,
    /// Changes to other files that settle places of this one.
    pub elsewhere: Vec<Elsewhere>,
    /// For a file with open places: reverts in the tree, the newest first, of commits the release
    /// holds and builds on.
    pub reverts: Vec<String>,
}

/// Files decided by rule, in number, kept with the release list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Count {
    pub files: usize,
    pub places: usize,
}

/// Decides the conflicts between one tree and the releases above it.
pub struct Files<'a> {
    repo: &'a Path,
    from: &'a str,
    work: &'a str,
    compiled: Option<&'a HashSet<String>>,
    unused: Unused<'a>,
    /// Commits above `from`, by their id and by the mainline ids they name, each with the number of
    /// the release that brought it.
    brought: HashMap<String, usize>,
    /// The releases, oldest first, as `brought` numbers them.
    order: Vec<String>,
    /// By path, and the file's content in the release: releases in a row share most files.
    seen: Mutex<HashMap<(String, Option<String>), File>>,
}

/// The id of `path`'s content in `rev`; `None` when it has no such file.
pub(super) fn blob(repo: &Path, rev: &str, path: &str) -> Result<Option<String>> {
    let out = git::run(
        repo,
        &["rev-parse", "-q", "--verify", &format!("{rev}:{path}")],
    )?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(out.status.success().then_some(id))
}

fn read(repo: &Path, blob: &str) -> Result<Vec<u8>> {
    Ok(git::run(repo, &["cat-file", "blob", blob])?.stdout)
}

impl<'a> Files<'a> {
    pub fn new(
        repo: &'a Path,
        from: &'a str,
        work: &'a str,
        releases: &[String],
        compiled: Option<&'a HashSet<String>>,
    ) -> Result<Files<'a>> {
        let mut brought = HashMap::new();
        let mut before = from.to_string();
        for (i, sha) in releases.iter().enumerate() {
            let spec = format!("{before}..{sha}");
            let out = git::run(repo, &["log", "--format=%x1e%H%n%B", &spec])?;
            for entry in String::from_utf8_lossy(&out.stdout).split('\x1e').skip(1) {
                let (id, message) = entry.split_once('\n').unwrap_or((entry, ""));
                brought.entry(id.to_string()).or_insert(i);
                for named in annotate::from_message(message).upstream_shas {
                    brought.entry(named).or_insert(i);
                }
            }
            before = sha.clone();
        }
        Ok(Files {
            repo,
            from,
            work,
            compiled,
            unused: Unused::new(repo, work, compiled),
            brought,
            order: releases.to_vec(),
            seen: Mutex::default(),
        })
    }

    /// Merge `release` on trial: the tree, and its conflicting files with what the rules decided.
    pub fn trial(&self, release: &str) -> Result<(String, Vec<File>)> {
        self.trial_of(release, |_| true)
    }

    /// `trial`, with only the conflicting files `wanted` looked at.
    pub fn trial_of(
        &self,
        release: &str,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<(String, Vec<File>)> {
        let (tree, mut conflicts) = point_release::trial(self.repo, self.from, self.work, release)?;
        conflicts.retain(|c| wanted(&c.path));
        let files = conflicts
            .iter()
            .map(|c| self.file(&tree, release, c))
            .collect::<Result<_>>()?;
        Ok((tree, files))
    }

    fn file(&self, tree: &str, release: &str, c: &Conflict) -> Result<File> {
        let theirs = blob(self.repo, release, &c.path)?;
        let key = (c.path.clone(), theirs);
        if let Some(f) = self.seen.lock().expect("not poisoned").get(&key) {
            return Ok(f.clone());
        }
        let f = self.decide(tree, release, c, key.1.as_deref())?;
        let mut seen = self.seen.lock().expect("not poisoned");
        // Whether a pick is in the release depends on the release, so an open file is looked at
        // again.
        if f.open == 0 {
            seen.insert(key, f.clone());
        }
        Ok(f)
    }

    fn decide(
        &self,
        tree: &str,
        release: &str,
        c: &Conflict,
        theirs: Option<&str>,
    ) -> Result<File> {
        let repo = self.repo;
        let path = &c.path;
        let ours = blob(repo, self.work, path)?;
        let whole = |rule, content: Option<Vec<u8>>, ours: String| File {
            path: path.clone(),
            content,
            open: 0,
            settled: vec![Settled {
                rule,
                line: 1,
                ours,
                theirs: String::new(),
                text: String::new(),
            }],
            elsewhere: Vec::new(),
            reverts: Vec::new(),
        };
        if ours.is_none() {
            return Ok(whole(Rule::Gone, None, String::new()));
        }
        let built = !settle::never_built(path);
        let unread = self.compiled.is_some_and(|s| settle::not_compiled(path, s));
        let Some(theirs) = theirs else {
            if !built {
                return Ok(whole(Rule::NotBuilt, None, String::new()));
            }
            let mine = read(repo, &format!("{}:{path}", self.work))?;
            if unread {
                return Ok(whole(Rule::Unread, Some(mine), String::new()));
            }
            return Ok(File {
                path: path.clone(),
                content: Some(mine),
                open: 1,
                settled: Vec::new(),
                elsewhere: Vec::new(),
                reverts: Vec::new(),
            });
        };
        let mut content = read(repo, &format!("{tree}:{path}"))?;
        let mut open = c.places.max(1);
        let mut settled = Vec::new();
        if let Some((state, picks)) = self.before_picks(path, release)? {
            let base = read(repo, &format!("{}:{path}", self.from))?;
            let merged = merge_file(repo, &state, &base, &read(repo, theirs)?)?;
            if let Some((text, places)) = merged.filter(|(_, places)| *places < open) {
                (content, open) = (text, places);
                settled.push(Settled {
                    rule: Rule::Picks,
                    line: 1,
                    ours: picks.join("\n") + "\n",
                    theirs: String::new(),
                    text: String::new(),
                });
            }
        }
        // Before the rules on text: next to a conflict, git can have merged the same change twice.
        if open > 0 && self.picked(path, release)? {
            let mine = read(repo, &format!("{}:{path}", self.work))?;
            return Ok(whole(Rule::Picked, Some(mine), String::new()));
        }
        if open > 0 {
            if let Some((text, done)) = settle::settle(path, &content, built) {
                open -= done.len().min(open);
                content = text;
                settled.extend(done);
            }
        }
        if open > 0 {
            let mine = read(repo, &format!("{}:{path}", self.work))?;
            if unread {
                return Ok(whole(Rule::Unread, Some(mine), String::new()));
            }
            let source = path.ends_with(".c") || path.ends_with(".h");
            if source && settle::replaced(&read(repo, &format!("{}:{path}", self.from))?, &mine) {
                return Ok(whole(Rule::Own, Some(mine), String::new()));
            }
        }
        if open > 0 && self.unused.is(path) {
            if let Some((text, left)) = settle::keep(&content) {
                settled.extend(left);
                (content, open) = (text, 0);
            }
        }
        let mut elsewhere = Vec::new();
        if open > 0 {
            let (text, done, moved) = self.moved(&content, release)?;
            open -= done.len().min(open);
            content = text;
            settled.extend(done);
            elsewhere = moved;
        }
        let reverts = match open {
            0 => Vec::new(),
            _ => self.reverts(path, release, &content)?,
        };
        Ok(File {
            path: path.clone(),
            content: Some(content),
            open,
            settled,
            elsewhere,
            reverts,
        })
    }

    /// The commits of the tree that revert, in `path`, one the release holds, and that made the
    /// tree's side of an open place in `content`: the newest first, not those reverted in turn.
    fn reverts(&self, path: &str, release: &str, content: &[u8]) -> Result<Vec<String>> {
        // A revert the release holds too is the upstream's own.
        let spec = format!("{release}..{}", self.work);
        let args = [
            "log",
            "--no-merges",
            PICKS,
            "--format=%x1e%H%n%B",
            &spec,
            "--",
            path,
        ];
        let out = git::run(self.repo, &args)?;
        let mut found: Vec<String> = Vec::new();
        let mut undone: HashSet<String> = HashSet::new();
        for entry in String::from_utf8_lossy(&out.stdout).split('\x1e').skip(1) {
            let (id, message) = entry.split_once('\n').unwrap_or((entry, ""));
            let named = message
                .lines()
                .find_map(|l| catalog::sha_after(l.trim(), "This reverts commit "));
            let Some(named) = named else { continue };
            if undone.iter().any(|u| id.starts_with(u.as_str())) {
                continue;
            }
            let there = git::is_ancestor(self.repo, &named, release).unwrap_or(false);
            if there {
                let args = ["show", "--format=", "-U0", id, "--", path];
                if !settle::made_by(content, &git::run(self.repo, &args)?.stdout) {
                    continue;
                }
                found.push(id.to_string());
            }
            undone.insert(named);
        }
        Ok(found)
    }

    /// The places of `content` whose lines the tree has in a file of its own, one the release does
    /// not have: they stay empty here, and the release's change is made there. A place is settled
    /// only when each of its changes has one such file and one place in it.
    fn moved(
        &self,
        content: &[u8],
        release: &str,
    ) -> Result<(Vec<u8>, Vec<Settled>, Vec<Elsewhere>)> {
        let Some(segments) = conflict::parse(content) else {
            return Ok((content.to_vec(), Vec::new(), Vec::new()));
        };
        let (mut out, mut settled, mut all) = (Vec::new(), Vec::new(), Vec::new());
        for s in segments {
            let b = match s {
                conflict::Segment::Text(t) => {
                    out.extend(t);
                    continue;
                }
                conflict::Segment::Block(b) => b,
            };
            let mut found = Vec::new();
            let changes = settle::taken_out(&b).unwrap_or_default();
            for (find, put) in &changes {
                found.extend(self.holder(find, put, release)?);
            }
            if changes.is_empty() || found.len() < changes.len() {
                out.extend(settle::with_markers(&b));
                continue;
            }
            let of = |e: &Elsewhere| format!("in {}\n", e.path);
            let was = found.iter().map(|e| of(e) + &e.find).collect();
            let is = found.iter().map(|e| of(e) + &e.put).collect();
            settled.push(Settled {
                rule: Rule::Moved,
                line: out.iter().filter(|c| **c == b'\n').count() + 1,
                ours: was,
                theirs: String::new(),
                text: is,
            });
            out.extend(&b.ours);
            all.extend(found);
        }
        Ok((out, settled, all))
    }

    /// The one file of the tree, and not of the release, where `find` stands once.
    fn holder(&self, find: &str, put: &str, release: &str) -> Result<Option<Elsewhere>> {
        let count = |l: &&str| l.chars().filter(|c| c.is_alphanumeric()).count();
        let Some(line) = find.lines().max_by_key(count) else {
            return Ok(None);
        };
        // One word after the other, whatever the spacing between them.
        let escape = |w: &str| {
            let plain = |c: char| c.is_alphanumeric() || c == '_';
            w.chars()
                .map(|c| {
                    if plain(c) {
                        c.to_string()
                    } else {
                        format!("[{c}]")
                    }
                })
                .map(|c| c.replace("[^]", "\\^").replace("[\\]", "\\\\"))
                .collect::<String>()
        };
        let words: Vec<String> = line.split_whitespace().map(escape).collect();
        let pattern = words.join("[[:space:]]+");
        let args = ["grep", "-lIE", "-e", &pattern, self.work];
        let out = git::run(self.repo, &args)?;
        let mut found = Vec::new();
        for l in String::from_utf8_lossy(&out.stdout).lines() {
            let path = l.split_once(':').map_or(l, |(_, p)| p).to_string();
            if blob(self.repo, release, &path)?.is_some() {
                continue;
            }
            let text = read(self.repo, &format!("{}:{path}", self.work))?;
            let e = Elsewhere {
                path,
                find: find.to_string(),
                put: put.to_string(),
            };
            if settle::put_there(&String::from_utf8_lossy(&text), &e).is_some() {
                found.push(e);
            }
        }
        Ok((found.len() == 1).then(|| found.remove(0)))
    }

    /// Whether the tree holds a pick of every commit that changed `path` between where the code
    /// stands and `release`, and reverted none of them.
    fn picked(&self, path: &str, release: &str) -> Result<bool> {
        let log = |spec: &str, more: &str| -> Result<Vec<(String, String)>> {
            let args = [
                "log",
                "--no-merges",
                more,
                "--format=%x1e%H%n%B",
                spec,
                "--",
                path,
            ];
            let out = git::run(self.repo, &args)?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let entry = |e: &str| {
                let (id, message) = e.split_once('\n').unwrap_or((e, ""));
                (id.to_string(), message.to_string())
            };
            Ok(text.split('\x1e').skip(1).map(entry).collect())
        };
        let ids = |(id, message): &(String, String)| {
            let mut ids = annotate::from_message(message).upstream_shas;
            ids.push(id.clone());
            ids
        };
        let brought = log(&format!("{}..{release}", self.from), "--full-history")?;
        let mine = log(&format!("{release}..{}", self.work), PICKS)?;
        let reverts = |m: &(String, String)| m.1.contains("This reverts commit ");
        let held: HashSet<String> = mine.iter().flat_map(ids).collect();
        let clear = !mine.iter().chain(&brought).any(reverts);
        let all = brought
            .iter()
            .all(|c| ids(c).iter().any(|i| held.contains(i)));
        Ok(clear && !brought.is_empty() && all)
    }

    /// The tree's content of `path` with its picks of commits that `release` holds taken out again,
    /// and those picks, the newest first. `None` when there is none that can be taken out.
    fn before_picks(&self, path: &str, release: &str) -> Result<Option<(Vec<u8>, Vec<String>)>> {
        let Some(at) = self.order.iter().position(|r| r == release) else {
            return Ok(None);
        };
        let spec = format!("{release}..{}", self.work);
        let args = [
            "log",
            "--no-merges",
            PICKS,
            "--format=%x1e%H%n%B",
            &spec,
            "--",
            path,
        ];
        let out = git::run(self.repo, &args)?;
        let mut state = read(self.repo, &format!("{}:{path}", self.work))?;
        let mut picks: Vec<String> = Vec::new();
        for entry in String::from_utf8_lossy(&out.stdout).split('\x1e').skip(1) {
            let (id, message) = entry.split_once('\n').unwrap_or((entry, ""));
            let held = annotate::from_message(message)
                .upstream_shas
                .iter()
                .any(|s| self.brought.get(s).is_some_and(|i| *i <= at));
            if !held || message.contains("This reverts commit ") {
                continue;
            }
            let before = format!("{id}^:{path}");
            if blob(self.repo, &format!("{id}^"), path)?.is_none() {
                continue;
            }
            let (with, before) = (
                read(self.repo, &format!("{id}:{path}"))?,
                read(self.repo, &before)?,
            );
            // One whose lines were changed since stays.
            if let Some((text, 0)) = merge_file(self.repo, &state, &with, &before)? {
                if text != state {
                    state = text;
                    let subject = message.lines().next().unwrap_or("");
                    picks.push(format!("{} {subject}", git::short(id)));
                }
            }
        }
        Ok((!picks.is_empty()).then_some((state, picks)))
    }
}

/// The three contents merged, and the places left. `None` when they are not text.
fn merge_file(
    repo: &Path,
    ours: &[u8],
    base: &[u8],
    theirs: &[u8],
) -> Result<Option<(Vec<u8>, usize)>> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("release")
        .join(format!("sides-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut args: Vec<String> = ["merge-file", "-p", "--zdiff3"].map(String::from).to_vec();
    for (name, side) in [("tree", ours), ("base", base), ("release", theirs)] {
        let file = dir.join(name);
        std::fs::write(&file, side)?;
        args.push(file.to_string_lossy().into_owned());
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = git::run(repo, &args);
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?;
    // The exit code is the number of conflicts, or negative on an error.
    if out.status.code().is_none_or(|c| c > 127) {
        return Ok(None);
    }
    let places = conflict::parse(&out.stdout).map_or(0, |s| {
        let block = |s: &&conflict::Segment| matches!(s, conflict::Segment::Block(_));
        s.iter().filter(block).count()
    });
    if places == 0 && conflict::has_markers(&out.stdout) {
        return Ok(None);
    }
    Ok(Some((out.stdout, places)))
}

/// The decisions as text: for each place the reason and the lines, removed ones with `-`, written
/// ones with `+`.
pub fn report(files: &[File]) -> String {
    let mut o = String::new();
    for f in files {
        for s in &f.settled {
            o += &format!("{}:{}: {}\n", f.path, s.line, s.rule.why());
            if s.rule == Rule::Picks {
                s.ours.lines().for_each(|l| o += &format!("    {l}\n"));
            }
            for (sign, side, text) in [('-', "tree", &s.ours), ('-', "release", &s.theirs)] {
                if s.rule != Rule::Picks && *text != s.text && !text.is_empty() {
                    o += &format!("  the {side}'s lines\n");
                    text.lines().for_each(|l| o += &format!("    {sign}{l}\n"));
                }
            }
            if !s.text.is_empty() {
                o += "  written\n";
                s.text.lines().for_each(|l| o += &format!("    +{l}\n"));
            }
            o.push('\n');
        }
    }
    o
}
