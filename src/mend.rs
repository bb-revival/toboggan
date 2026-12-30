// Build errors of a release merge that a rule can mend (docs/verbs.md, Point release, T8).
//
// A release that merges cleanly can still break code the tree has and the upstream does not: a
// driver has a macro of its own that the release's headers now define as well, a function named
// like a new macro, or a copy of a kernel function whose callee changed. The compiler names both
// sides of such a clash. The rules here read them from the build log and change the tree's side,
// never the release's, and only in a file that failed to build. Each change carries its reason and
// its lines. Whatever no rule answers for stays in the log for a person.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::git;

/// How many versions of a file are searched for the one a function was copied from.
const VERSIONS: &str = "-400";

/// One change to a file: the lines that went and the ones in their place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Line of the file before the change, from 1.
    pub line: usize,
    pub old: String,
    pub new: String,
}

/// What a rule did to one file, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mend {
    pub path: String,
    pub why: String,
    pub places: Vec<Place>,
}

/// A place in a source file, as the compiler names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct At {
    path: String,
    line: usize,
}

/// An error a rule may answer for.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Clash {
    /// `name` is defined as a macro at both places.
    Macros { name: String, at: At, other: At },
    /// `name` is used at `at` with arguments that do not fit the macro defined at `defined`.
    Arguments { name: String, at: At, defined: At },
    /// A call at `at` passes an argument of another type, or a wrong number of them.
    Call { at: At },
}

/// The errors in `log` that a rule may answer for, each once. `files` are the paths of the tree:
/// the log names them from the root of whatever directory it was built in.
fn clashes(log: &str, files: &HashSet<String>) -> Vec<Clash> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut open: Option<(String, At, bool)> = None;
    for l in log.lines() {
        let Some((at, kind, text)) = diagnostic(l, files) else {
            continue;
        };
        if kind == "error" {
            open = None;
        }
        let found = match (kind, &open) {
            ("error", _) if text.contains(" macro redefined") => {
                open = quoted(text).map(|n| (n.to_string(), at, true));
                None
            }
            ("error", _) if text.contains("provided to function-like macro") => {
                open = Some((String::new(), at, false));
                None
            }
            ("error", _)
                if text.contains("to parameter of type")
                    || text.contains("arguments to function call") =>
            {
                Some(Clash::Call { at })
            }
            ("note", Some((name, first, true))) if text.starts_with("previous definition") => {
                Some(Clash::Macros {
                    name: name.clone(),
                    at: first.clone(),
                    other: at,
                })
            }
            ("note", Some((_, first, false))) if text.starts_with("macro '") => {
                quoted(text).map(|name| Clash::Arguments {
                    name: name.to_string(),
                    at: first.clone(),
                    defined: at,
                })
            }
            _ => None,
        };
        if let Some(c) = found {
            open = None;
            if seen.insert(c.clone()) {
                out.push(c);
            }
        }
    }
    out
}

/// The files of `files` with an error in `log`, and its line.
pub(crate) fn error_lines(log: &str, files: &HashSet<String>) -> Vec<(String, usize)> {
    let all = errors(log, files).into_iter();
    all.map(|(at, _)| (at.path, at.line)).collect()
}

/// Every place `log` has an error at, each once, with the first name the error quotes.
fn errors(log: &str, files: &HashSet<String>) -> Vec<(At, Option<String>)> {
    let mut out: Vec<(At, Option<String>)> = Vec::new();
    for l in log.lines() {
        if let Some((at, "error", text)) = diagnostic(l, files) {
            if !out.iter().any(|(a, _)| *a == at) {
                out.push((at, quoted(text).map(String::from)));
            }
        }
    }
    out
}

/// `<path>:<line>:<column>: error: <text>`, or a note, with the path as the tree has it.
fn diagnostic<'a>(l: &'a str, files: &HashSet<String>) -> Option<(At, &'a str, &'a str)> {
    let (head, kind, text) = ["error", "note"].iter().find_map(|k| {
        let mark = format!(": {k}: ");
        l.find(&mark).map(|i| (&l[..i], *k, &l[i + mark.len()..]))
    })?;
    let mut parts = head.rsplitn(3, ':');
    let _column = parts.next()?;
    let line = parts.next()?.parse().ok()?;
    let mut path = parts.next()?;
    while !files.contains(path) {
        path = path.split_once('/')?.1;
    }
    let at = At {
        path: path.to_string(),
        line,
    };
    Some((at, kind, text))
}

fn quoted(text: &str) -> Option<&str> {
    text.split('\'').nth(1).filter(|n| !n.is_empty())
}

fn part_of_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where the lines of `text` that hold `name` as a whole word begin and end in them.
fn uses(text: &str, name: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find(name) {
        let at = from + i;
        let end = at + name.len();
        let before = text[..at].chars().next_back().is_some_and(part_of_name);
        let after = text[end..].chars().next().is_some_and(part_of_name);
        if !before && !after {
            out.push(at);
        }
        from = end;
    }
    out
}

/// A `#define` with its continuation lines.
#[derive(Debug, Clone, PartialEq)]
struct Define {
    /// First and last line, from 0.
    from: usize,
    to: usize,
    params: Vec<String>,
    body: String,
}

/// The macros of `name` that `lines` define.
fn defines(lines: &[&str], name: &str) -> Vec<Define> {
    let mut out = Vec::new();
    for (from, l) in lines.iter().enumerate() {
        let Some(rest) = l.trim_start().strip_prefix('#') else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix("define") else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix(name) else {
            continue;
        };
        if rest.chars().next().is_some_and(part_of_name) {
            continue;
        }
        let mut to = from;
        let mut text = rest.to_string();
        while text.trim_end().ends_with('\\') && to + 1 < lines.len() {
            to += 1;
            text = text.trim_end().trim_end_matches('\\').to_string() + " " + lines[to];
        }
        let (params, body) = match text.strip_prefix('(').and_then(|t| t.split_once(')')) {
            Some((p, body)) => {
                let p = p.split(',').map(|p| p.trim().to_string());
                (p.filter(|p| !p.is_empty()).collect(), body.to_string())
            }
            None => (Vec::new(), text),
        };
        out.push(Define {
            from,
            to,
            params,
            body,
        });
    }
    out
}

/// What a macro stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Meaning {
    Lesser,
    Greater,
    /// The number of elements of an array.
    Count,
    /// Its text without spacing, the parameters numbered.
    Text(String),
}

fn meaning(d: &Define) -> Meaning {
    let mut text = String::new();
    let mut rest = d.body.split("/*").next().unwrap_or("");
    while let Some(c) = rest.chars().next() {
        let end = if part_of_name(c) {
            rest.find(|c| !part_of_name(c)).unwrap_or(rest.len())
        } else {
            c.len_utf8()
        };
        let word = &rest[..end];
        match d.params.iter().position(|p| p == word) {
            Some(i) => text += &format!("${i}"),
            None if c.is_whitespace() => {}
            None => text += word,
        }
        rest = &rest[end..];
    }
    let bare: String = text.chars().filter(|c| !"()".contains(*c)).collect();
    let bare = bare.replace("<=", "<").replace(">=", ">");
    match bare.as_str() {
        "$0<$1?$0:$1" | "$0>$1?$1:$0" | "$1<$0?$1:$0" | "$1>$0?$0:$1" | "__cmpmin,$0,$1" => {
            Meaning::Lesser
        }
        "$0>$1?$0:$1" | "$0<$1?$1:$0" | "$1>$0?$1:$0" | "$1<$0?$0:$1" | "__cmpmax,$0,$1" => {
            Meaning::Greater
        }
        "sizeof$0/sizeof$0[0]" | "sizeof$0/sizeof*$0" => Meaning::Count,
        _ => Meaning::Text(text),
    }
}

/// `text` with lines `from..=to` taken out, and the comment right above when it is about `name`.
fn without(text: &str, from: usize, to: usize, name: &str) -> (String, Place) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut start = from;
    if start > 0 && lines[start - 1].trim_end().ends_with("*/") {
        let open = (0..start).rev().find(|i| lines[*i].contains("/*"));
        if let Some(open) = open {
            let comment = lines[open..start].concat();
            let own = lines[open].trim_start().starts_with("/*");
            if own && !uses(&comment, name).is_empty() {
                start = open;
            }
        }
    }
    let mut end = to + 1;
    // One blank line of the two that would meet.
    let blank = |i: usize| lines.get(i).is_some_and(|l| l.trim().is_empty());
    if start > 0 && blank(start - 1) && blank(end) {
        end += 1;
    }
    let place = Place {
        line: start + 1,
        old: lines[start..end].concat(),
        new: String::new(),
    };
    ([&lines[..start], &lines[end..]].concat().concat(), place)
}

/// `text` with every use of `name` replaced, and the lines that changed.
fn renamed(text: &str, name: &str, new: &str) -> (String, Vec<Place>) {
    let mut out = String::new();
    let mut places = Vec::new();
    for (i, l) in text.split_inclusive('\n').enumerate() {
        let mut line = String::new();
        let mut from = 0;
        for at in uses(l, name) {
            line += &l[from..at];
            line += new;
            from = at + name.len();
        }
        line += &l[from..];
        if from > 0 {
            places.push(Place {
                line: i + 1,
                old: l.to_string(),
                new: line.clone(),
            });
        }
        out += &line;
    }
    (out, places)
}

/// A function of a C file: its first line, its last one, from 0, and its text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Function {
    pub(crate) name: String,
    pub(crate) from: usize,
    pub(crate) to: usize,
    /// What stands before the body, and the body with its braces.
    pub(crate) head: String,
    pub(crate) body: String,
}

/// The functions of `text`, told by a body that opens and closes at the start of a line.
pub(crate) fn functions(text: &str) -> Vec<Function> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = Vec::new();
    let mut open = None;
    for (i, l) in lines.iter().enumerate() {
        match l.trim_end() {
            "{" => open = Some(i),
            "}" => {
                let Some(body) = open.take() else { continue };
                // Up to the blank line, comment, directive or statement before it.
                let ends = |l: &str| {
                    let l = l.trim();
                    l.is_empty() || l.ends_with([';', '}', '/']) || l.starts_with('#')
                };
                let from = (0..body)
                    .rev()
                    .find(|k| ends(lines[*k]))
                    .map_or(0, |k| k + 1);
                let head = lines[from..body].concat();
                let Some(end) = head.find('(') else { continue };
                let name = head[..end].trim_end().rsplit(|c| !part_of_name(c)).next();
                let name = name.unwrap_or("").to_string();
                if !name.is_empty() {
                    out.push(Function {
                        name,
                        from,
                        to: i,
                        head,
                        body: lines[body..=i].concat(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn squeezed(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Function {
    fn same(&self, other: &Function) -> bool {
        squeezed(&self.head) == squeezed(&other.head)
            && squeezed(&self.body) == squeezed(&other.body)
    }

    fn params(&self) -> Vec<String> {
        let inner = self
            .head
            .split_once('(')
            .and_then(|(_, r)| r.rsplit_once(')'));
        let inner = inner.map_or("", |(p, _)| p);
        inner.split(',').map(squeezed).collect()
    }

    /// The body of `new`, a later version of the same function, for the callers this one has. A
    /// parameter that went must be a variable of the new body by the same type and name: its
    /// declaration is left out, since the callers still pass it.
    fn taking(&self, new: &Function) -> Option<String> {
        let (mine, theirs) = (self.params(), new.params());
        if theirs.iter().any(|p| !mine.contains(p)) {
            return None;
        }
        let mut body: Vec<&str> = new.body.split_inclusive('\n').collect();
        for p in mine.iter().filter(|p| !theirs.contains(p)) {
            let declares = |l: &&str| squeezed(l).starts_with(&format!("{p} = "));
            let at = body.iter().position(|l| declares(&l))?;
            if !body[at].trim_end().ends_with(';') {
                return None;
            }
            body.remove(at);
        }
        Some(body.concat())
    }
}

/// The sides of a merge whose build broke.
struct Sides<'a> {
    repo: &'a Path,
    /// The merge, with what was mended before on top.
    target: &'a str,
    release: String,
}

impl Sides<'_> {
    fn at(&self, rev: &str, path: &str) -> Result<Option<String>> {
        let out = git::run(self.repo, &["cat-file", "blob", &format!("{rev}:{path}")])?;
        let text = || String::from_utf8(out.stdout).ok();
        Ok(out.status.success().then(text).flatten())
    }

    fn of_release(&self, path: &str) -> Result<Option<String>> {
        self.at(&self.release, path)
    }

    /// Whether the release has the macro `name` in the file itself: then it is not the tree's.
    fn brings(&self, path: &str, name: &str) -> Result<bool> {
        let text = self.of_release(path)?.unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        Ok(!defines(&lines, name).is_empty())
    }

    /// A version of `f`, copied from a file of the release, and the present one: the path, the
    /// commit it was copied from, the function as the release has it.
    fn origin(&self, f: &Function) -> Result<Option<(String, String, Function)>> {
        let pattern = format!("^[a-z].*[ *]{}\\(", f.name);
        let args = ["grep", "-lE", &pattern, &self.release, "--", "*.c", "*.h"];
        let out = git::run(self.repo, &args)?;
        for l in String::from_utf8_lossy(&out.stdout).lines().take(8) {
            let path = l.split_once(':').map_or(l, |(_, p)| p);
            let of = |text: Option<String>| {
                let all = functions(&text.unwrap_or_default());
                all.into_iter().find(|g| g.name == f.name)
            };
            let Some(now) = of(self.of_release(path)?) else {
                continue;
            };
            let args = ["log", VERSIONS, "--format=%H", &self.release, "--", path];
            for sha in git::git_out(self.repo, &args)?.lines() {
                if of(self.at(sha, path)?).is_some_and(|old| old.same(f)) {
                    return Ok(Some((path.to_string(), sha.to_string(), now)));
                }
            }
        }
        Ok(None)
    }
}

/// The files changed, and what was done to them.
struct Work<'a> {
    sides: Sides<'a>,
    texts: BTreeMap<String, String>,
    mends: Vec<Mend>,
}

impl Work<'_> {
    fn text(&self, path: &str) -> Result<Option<String>> {
        match self.texts.get(path) {
            Some(t) => Ok(Some(t.clone())),
            None => self.sides.at(self.sides.target, path),
        }
    }

    fn put(&mut self, path: &str, text: String, why: String, places: Vec<Place>) {
        self.texts.insert(path.to_string(), text);
        self.mends.push(Mend {
            path: path.to_string(),
            why,
            places,
        });
    }

    fn macros(&mut self, name: &str, a: &At, b: &At) -> Result<()> {
        let (local, theirs) = match (
            self.sides.brings(&a.path, name)?,
            self.sides.brings(&b.path, name)?,
        ) {
            (false, true) => (a, b),
            (true, false) => (b, a),
            _ => return Ok(()),
        };
        let before = self.sides.at(self.sides.target, &theirs.path)?;
        let Some(text) = self.text(&local.path)? else {
            return Ok(());
        };
        let release = before.unwrap_or_default();
        let lines: Vec<&str> = release.lines().collect();
        let theirs_all = defines(&lines, name);
        let within = |d: &&Define| (d.from..=d.to).contains(&(theirs.line - 1));
        let Some(new) = theirs_all.iter().find(within) else {
            return Ok(());
        };
        let lines: Vec<&str> = text.lines().collect();
        // Mended already, for another file that includes it.
        let [old] = &defines(&lines, name)[..] else {
            return Ok(());
        };
        let (path, header) = (&local.path, &theirs.path);
        if meaning(old) == meaning(new) {
            let (text, place) = without(&text, old.from, old.to, name);
            let why = format!(
                "{header} of the release defines {name}() with the same result: the file's own \
                 definition goes"
            );
            self.put(path, text, why, vec![place]);
            return Ok(());
        }
        // The uses of a header's macro are in other files.
        if !path.ends_with(".c") {
            return Ok(());
        }
        if meaning(old) == Meaning::Count {
            let (text, place) = without(&text, old.from, old.to, name);
            let (text, mut places) = renamed(&text, name, "ARRAY_SIZE");
            // Counted in the file as it was.
            let gone = place.old.lines().count();
            for p in places.iter_mut().filter(|p| p.line >= place.line) {
                p.line += gone;
            }
            places.insert(0, place);
            let why = format!(
                "{header} of the release defines another {name}(). The file's own counts the \
                 elements of an array, which is the kernel's ARRAY_SIZE()"
            );
            self.put(path, text, why, places);
            return Ok(());
        }
        self.rename(path, &text, name, header);
        Ok(())
    }

    /// Give the file's own `name` another one.
    fn rename(&mut self, path: &str, text: &str, name: &str, header: &str) {
        let new = format!("local_{name}");
        if !uses(text, &new).is_empty() {
            return;
        }
        let (text, places) = renamed(text, name, &new);
        let why = format!(
            "{header} of the release defines another {name}(): the file's own is now {new}(), \
             unchanged otherwise"
        );
        self.put(path, text, why, places);
    }

    fn arguments(&mut self, name: &str, at: &At, defined: &At) -> Result<()> {
        if !at.path.ends_with(".c") || !self.sides.brings(&defined.path, name)? {
            return Ok(());
        }
        let Some(text) = self.text(&at.path)? else {
            return Ok(());
        };
        let own = |f: &Function| f.name == name && squeezed(&f.head).starts_with("static ");
        if functions(&text).iter().any(own) {
            self.rename(&at.path, &text, name, &defined.path);
        }
        Ok(())
    }

    fn call(&mut self, at: &At) -> Result<()> {
        // A file of the release is not a copy, and what was mended already has other lines.
        if self.sides.of_release(&at.path)?.is_some() || self.texts.contains_key(&at.path) {
            return Ok(());
        }
        let Some(text) = self.text(&at.path)? else {
            return Ok(());
        };
        let holds = |f: &Function| (f.from..=f.to).contains(&(at.line - 1));
        let Some(f) = functions(&text).into_iter().find(holds) else {
            return Ok(());
        };
        let Some((from, sha, now)) = self.sides.origin(&f)? else {
            return Ok(());
        };
        let Some(body) = f.taking(&now).filter(|b| *b != f.body) else {
            return Ok(());
        };
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let start = f.to + 1 - f.body.split_inclusive('\n').count();
        let whole = [&lines[..start], &[&body[..]], &lines[f.to + 1..]].concat();
        let kept = if f.params() == now.params() {
            ""
        } else {
            ", with the parameters its callers here pass"
        };
        let why = format!(
            "{}() is a copy of the one in {from} as of {}; the release changed that one, and what \
             it calls: the copy follows{kept}",
            f.name,
            git::short(&sha)
        );
        let place = Place {
            line: start + 1,
            old: f.body.clone(),
            new: body.clone(),
        };
        self.put(&at.path, whole.concat(), why, vec![place]);
        Ok(())
    }
}

/// Later commits of the upstream looked at for one error.
const LATER: usize = 12;

/// For errors in files that are the release's own: the upstream broke them itself, and the commits
/// that mend them came after the release. The first later commit that takes out a failing line,
/// with the name the error is about, is picked, each on top of the last. The new tip, and what was
/// picked.
fn later(
    repo: &Path,
    target: &str,
    release: &str,
    errors: &[(At, Option<String>)],
) -> Result<(String, Vec<Mend>)> {
    let mut tip = target.to_string();
    let mut mends = Vec::new();
    let mut ups: Option<Vec<String>> = None;
    for (at, name) in errors {
        let text = |rev: &str| -> Result<Vec<String>> {
            let out = git::run(repo, &["cat-file", "blob", &format!("{rev}:{}", at.path)])?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            Ok(text.lines().map(|l| l.trim().to_string()).collect())
        };
        let (broken, theirs, now) = (text(target)?, text(release)?, text(&tip)?);
        let Some(line) = broken
            .get(at.line.saturating_sub(1))
            .filter(|l| !l.is_empty())
        else {
            continue;
        };
        let word = name.as_deref().filter(|n| !uses(line, n).is_empty());
        let about = |l: &String| match word {
            Some(n) => !uses(l, n).is_empty(),
            None => l == line,
        };
        let count = |t: &[String]| t.iter().filter(|l| about(l)).count();
        // Not the release's text, or gone with an earlier pick.
        if broken != theirs || count(&now) < count(&broken) {
            continue;
        }
        if ups.is_none() {
            ups = Some(git::refs_above(repo, release, target)?);
        }
        let above = ups.as_deref().unwrap_or_default();
        if above.is_empty() {
            break;
        }
        let below = format!("^{release}");
        let mut args = vec!["log", "--reverse", "--no-merges", "--format=%H", &below];
        args.extend(above.iter().map(String::as_str));
        args.extend(["--", &at.path]);
        let list = git::git_out(repo, &args)?;
        for sha in list.lines().take(LATER) {
            let before = format!("{sha}^");
            if count(&text(sha)?) >= count(&text(&before)?) {
                continue;
            }
            let (tree, conflicts) = git::merge_tree_from(repo, &before, &tip, sha)?;
            if !conflicts.is_empty() {
                continue;
            }
            let message = git::message(repo, sha)?;
            let subject = message.lines().next().unwrap_or("").to_string();
            let message = format!(
                "{}\n\n(cherry picked from commit {sha})",
                message.trim_end()
            );
            tip = git::commit_tree(repo, &tree, &[&tip], &message)?;
            mends.push(Mend {
                path: at.path.clone(),
                why: format!(
                    "the release does not build at the upstream either; its later commit {} \
                     (\"{subject}\") mends line {} and is taken now",
                    git::short(sha),
                    at.line
                ),
                places: Vec::new(),
            });
            break;
        }
    }
    Ok((tip, mends))
}

/// Mend what a rule answers for in the build of `target`, a release merge or commits on top of one,
/// from the build's `log`. A commit on top of `target` with the changes, and what they are; `None`
/// when no rule answers. No branch moves.
pub fn mend(repo: &Path, target: &str, log: &str) -> Result<Option<(String, Vec<Mend>)>> {
    let args = ["rev-list", "--first-parent", "--merges", "-1", target];
    let merge = git::git_out(repo, &args)?.trim().to_string();
    let Some(release) = git::parents(repo, &merge)?.get(1).cloned() else {
        bail!("{} holds no merge of a release", git::short(target));
    };
    let list = git::git_out(repo, &["ls-tree", "-r", "-z", "--name-only", target])?;
    let files: HashSet<String> = list.split('\0').map(String::from).collect();
    let mut w = Work {
        sides: Sides {
            repo,
            target,
            release: release.clone(),
        },
        texts: BTreeMap::new(),
        mends: Vec::new(),
    };
    for c in clashes(log, &files) {
        match &c {
            Clash::Macros { name, at, other } => w.macros(name, at, other)?,
            Clash::Arguments { name, at, defined } => w.arguments(name, at, defined)?,
            Clash::Call { at } => w.call(at)?,
        }
    }
    let (own, texts) = (w.mends, w.texts);
    let (tip, mut mends) = later(repo, target, &release, &errors(log, &files))?;
    if own.is_empty() {
        return Ok((!mends.is_empty()).then_some((tip, mends)));
    }
    let tree = git::tree_with(repo, &tip, &texts).context("writing the mended files")?;
    let message = format!(
        "Fix what the release broke in the tree's own code\n\n{}",
        report(&own)
    );
    let sha = git::commit_tree(repo, &tree, &[&tip], message.trim_end())?;
    mends.extend(own);
    Ok(Some((sha, mends)))
}

/// The changes as text: for each file the reason and the lines, removed ones with `-`, written ones
/// with `+`.
pub fn report(mends: &[Mend]) -> String {
    let mut o = String::new();
    for m in mends {
        o += &format!("{}: {}\n", m.path, m.why);
        for p in &m.places {
            o += &format!("  line {}\n", p.line);
            p.old.lines().for_each(|l| o += &format!("    -{l}\n"));
            p.new.lines().for_each(|l| o += &format!("    +{l}\n"));
        }
        o.push('\n');
    }
    o
}
