// What a decided conflict lost (docs/verbs.md, Point release, T16 to T19).
//
// A side of a conflict that builds can still be the wrong one: the tree's own code goes without an
// error, or a line the tree moved elsewhere comes back a second time. For each conflict the two
// sides are compared with their common ancestor, which tells what the tree and the release each
// changed there. A side is then judged by what of the other's change it leaves out:
//
//   - the tree's own lines are gone (strong), with the names in them the files beside still use;
//   - lines the tree had taken out are back (strong);
//   - the release's change is missing: strong when it brings a name that is new at this place or
//     its commit fixes a CVE, weak when it only words the same code differently.
//
// The judgement is a comparison of text, so it is shown with its lines, and a person's pick stands
// when it is made a second time.

use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;

use crate::conflict::{self, Block, Segment};
use crate::peek::{self, plain, Has};
use crate::{annotate::CveIndex, git};

/// Lines of one change that are shown.
const SHOWN: usize = 4;

/// Something a side leaves out or brings back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub strong: bool,
    /// What it is, then its lines.
    pub text: Vec<String>,
}

/// One conflict of a file, as git marked it, with what speaks against each side.
#[derive(Debug, Clone)]
pub struct Place {
    /// Line of the tree's file it starts at, from 1.
    pub line: usize,
    pub block: Block,
    pub a: Vec<Finding>,
    pub b: Vec<Finding>,
}

/// What was decided at one conflict.
#[derive(Debug, Clone)]
pub struct Pick {
    pub path: String,
    pub place: Place,
    pub has: Has,
    /// The lines of the file that stand there, counted from 0.
    pub at: Option<std::ops::Range<usize>>,
    /// What speaks against it.
    pub against: Vec<Finding>,
}

fn level(f: &[Finding]) -> u8 {
    match f.iter().map(|f| f.strong).max() {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

impl Place {
    /// The side less speaks against; `None` when that is the same for both.
    pub fn better(&self) -> Option<Has> {
        match level(&self.a).cmp(&level(&self.b)) {
            std::cmp::Ordering::Less => Some(Has::A),
            std::cmp::Ordering::Greater => Some(Has::B),
            std::cmp::Ordering::Equal => None,
        }
    }

    /// What speaks for a side, as the resolve screen shows it before anything is picked.
    pub fn text(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, findings) in [("A", &self.a), ("B", &self.b)] {
            if findings.is_empty() {
                out.push(format!("{name} loses nothing that was found"));
            }
            for f in findings {
                out.push(format!("{name} {}", f.text[0]));
                out.extend(f.text[1..].iter().cloned());
            }
        }
        out.push(self.advice());
        out
    }

    fn advice(&self) -> String {
        match self.better() {
            Some(Has::A) => "checked: A, the tree's lines, is the better pick".to_string(),
            Some(_) => "checked: B, the new lines, is the better pick".to_string(),
            None if level(&self.a) == 2 => {
                "checked: neither side is enough. 'm' puts B beside A and 'd' strikes lines, or 'E' edits"
                    .to_string()
            }
            None => "checked: nothing tells the sides apart".to_string(),
        }
    }
}

impl Pick {
    /// Whether a person should look at it again: something is lost for certain, or the other side
    /// would lose less.
    pub fn doubtful(&self) -> bool {
        let mine = level(&self.against);
        let other = match self.has {
            Has::A => level(&self.place.b),
            Has::B => level(&self.place.a),
            _ => 2,
        };
        mine == 2 || mine > other
    }

    fn took(&self) -> &'static str {
        match self.has {
            Has::A => "A, the tree's lines",
            Has::B => "B, the new lines",
            Has::Own(_) => "lines of its own",
            _ => "something that could not be told apart",
        }
    }

    /// `path:line: A, the tree's lines: nothing speaks against it`, or what does.
    pub fn report(&self) -> Vec<String> {
        let head = format!("{}:{}: {}", self.path, self.place.line, self.took());
        let mark = if self.doubtful() { "LOOK AGAIN" } else { "ok" };
        let mut out = vec![format!("{mark}  {head}")];
        for f in &self.against {
            out.push(format!("  it {}", f.text[0]));
            out.extend(f.text[1..].iter().map(|l| format!("  {l}")));
        }
        if self.doubtful() {
            out.push(format!("  {}", self.place.advice()));
        }
        out
    }

    /// What the resolve screen shows when the place is asked about again.
    pub fn again(&self) -> Vec<String> {
        let mut out = vec![format!("picked before: {}", self.took())];
        if let Has::Own(lines) = &self.has {
            out.extend(lines.iter().map(|l| format!("  {l}")));
            for f in &self.against {
                out.push(format!("it {}", f.text[0]));
                out.extend(f.text[1..].iter().cloned());
            }
        }
        out.extend(self.place.text());
        out
    }
}

/// Where the sides of the conflicts come from.
pub struct Judge<'a> {
    pub repo: &'a Path,
    /// The tree's commit, side A.
    pub work: &'a str,
    /// The commit both sides start from.
    pub from: &'a str,
    /// The commit that is merged, side B.
    pub release: &'a str,
    pub cves: Option<&'a CveIndex>,
}

/// The lines of `b` that count, without their spacing: not blank, no comment, no lone bracket.
fn lines(b: &[u8]) -> Vec<String> {
    let all = b.split(|c| *c == b'\n').map(plain);
    all.filter(|l| {
        l.chars().any(char::is_alphanumeric)
            && !["*", "/*", "//"].iter().any(|c| l.starts_with(c))
            && l != "else"
            && l != "} else {"
    })
    .collect()
}

/// A line that only reports.
fn talk(l: &str) -> bool {
    ["pr_", "dev_", "v4l2_", "netdev_"].iter().any(|p| {
        l.strip_prefix(p).is_some_and(|r| {
            let name = r.split('(').next().unwrap_or("");
            ["info", "dbg", "err", "warn", "notice", "debug"].contains(&name)
        })
    }) || l.starts_with("printk(")
}

const KEYWORDS: [&str; 24] = [
    "if", "else", "break", "return", "goto", "for", "while", "switch", "case", "default", "int",
    "unsigned", "struct", "const", "static", "void", "bool", "char", "long", "sizeof", "continue",
    "true", "false", "NULL",
];

fn names(lines: &[String]) -> Vec<String> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        // A name in a message is no use of it.
        let code: String = l.split('"').step_by(2).collect::<Vec<_>>().join(" ");
        for w in code.split(|c| !word(c)) {
            let first = w.chars().next();
            let name = first.is_some_and(|c| !c.is_ascii_digit()) && w.len() > 1;
            if name && !KEYWORDS.contains(&w) && !out.iter().any(|o| o == w) {
                out.push(w.to_string());
            }
        }
    }
    out
}

/// The names `lines` call.
fn calls(lines: &[String]) -> Vec<String> {
    let called = |n: &String| lines.iter().any(|l| l.contains(&format!("{n}(")));
    names(lines).into_iter().filter(called).collect()
}

fn count(all: &[String], l: &String) -> usize {
    all.iter().filter(|x| *x == l).count()
}

fn shown(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = lines
        .iter()
        .take(SHOWN)
        .map(|l| format!("    {l}"))
        .collect();
    if lines.len() > SHOWN {
        out.push(format!("    and {} more", lines.len() - SHOWN));
    }
    out
}

/// What the two sides changed at one conflict, and the files they stand in.
struct Change {
    ours: Vec<String>,
    base: Vec<String>,
    tree_added: Vec<String>,
    tree_removed: Vec<String>,
    new_added: Vec<String>,
    new_removed: Vec<String>,
    /// All lines of the tree's file and of the release's.
    a_file: Vec<String>,
    b_file: Vec<String>,
    /// The upstream commit the release's change comes from: its name for a message, and whether it
    /// fixes a CVE.
    by: Option<(String, bool)>,
    /// `NAME is used in a.c, b.c, c.c and 13 more as well`, for names only the tree's lines have.
    used: Vec<String>,
}

fn without(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|l| !b.contains(l)).cloned().collect()
}

impl Change {
    /// What speaks against `kept` at the conflict, in a file of the lines `result`.
    fn against(&self, kept: &[String], result: &[String]) -> Vec<Finding> {
        let mut out = Vec::new();
        let gone = |added: &[String], whole: &[String]| -> Vec<String> {
            let lost = |l: &&String| !kept.contains(l) && count(result, l) < count(whole, l);
            added.iter().filter(lost).cloned().collect()
        };

        let lost = gone(&self.tree_added, &self.a_file);
        if !lost.is_empty() {
            let mut text = vec!["loses lines the tree has of its own:".to_string()];
            text.extend(shown(&lost));
            text.extend(self.used.iter().map(|u| format!("    {u}")));
            out.push(Finding {
                strong: lost.iter().any(|l| !talk(l)),
                text,
            });
        }

        // A line the tree took out here, as it was or as the release changed it.
        let went: Vec<String> = calls(&self.tree_removed)
            .into_iter()
            .filter(|c| !calls(&self.tree_added).contains(c))
            .collect();
        let back: Vec<String> = kept
            .iter()
            .filter(|l| {
                let changed = || {
                    calls(std::slice::from_ref(*l))
                        .iter()
                        .any(|c| went.contains(c))
                };
                !self.ours.contains(l)
                    && !talk(l)
                    && (self.tree_removed.contains(l) || self.new_added.contains(l) && changed())
            })
            .cloned()
            .collect();
        if !back.is_empty() {
            let mut text = vec!["brings back what the tree had taken out here:".to_string()];
            text.extend(shown(&back));
            for c in went.iter().filter(|c| calls(&back).contains(c)) {
                let call = format!("{c}(");
                let n = self.a_file.iter().filter(|l| l.contains(&call)).count();
                if n > 0 {
                    text.push(format!(
                        "    the tree calls {c}() at {n} other place(s) of the file"
                    ));
                }
            }
            out.push(Finding { strong: true, text });
        }

        let missing = gone(&self.new_added, &self.b_file);
        let still: Vec<String> = kept
            .iter()
            .filter(|l| self.new_removed.contains(l))
            .cloned()
            .collect();
        if missing.is_empty() && still.is_empty() {
            return out;
        }
        let known: HashSet<String> = [&self.base, &self.ours]
            .into_iter()
            .flat_map(|l| names(l))
            .collect();
        let new = names(&missing).iter().any(|n| !known.contains(n));
        let cve = self.by.as_ref().is_some_and(|b| b.1);
        // The release only changed lines that the tree does not have here.
        let nowhere = self.tree_added.is_empty()
            && !self.tree_removed.is_empty()
            && without(&self.new_removed, &self.tree_removed).is_empty();
        if nowhere && !new && !cve {
            return out;
        }
        let (what, lines) = match (missing.is_empty(), new) {
            (false, false) if nowhere => (
                "has no line for what the release changed, the tree had taken it out:",
                &missing,
            ),
            (false, true) => ("does not have the release's change:", &missing),
            (false, false) => ("words it differently than the release does:", &missing),
            (true, _) => ("still has what the release took out:", &still),
        };
        let mut text = vec![what.to_string()];
        text.extend(shown(lines));
        if let Some((by, _)) = &self.by {
            text.push(format!("    from {by}"));
        }
        out.push(Finding {
            strong: new || cve && !nowhere,
            text,
        });
        out
    }
}

impl Judge<'_> {
    /// The commit of the release that brought or took `line` in `path`.
    fn by(&self, path: &str, line: &str) -> Option<(String, bool)> {
        let range = format!("{}..{}", self.from, self.release);
        let pick = format!("-S{line}");
        let args = [
            "log",
            "--no-merges",
            "-1",
            "--format=%H%x00%s",
            &pick,
            &range,
            "--",
            path,
        ];
        let out = git::git_out(self.repo, &args).ok()?;
        let (sha, subject) = out.trim().split_once('\0')?;
        let mut shas = vec![sha.to_string()];
        if let Ok(m) = git::message(self.repo, sha) {
            shas.extend(crate::annotate::from_message(&m).upstream_shas);
        }
        let cves = self.cves.map(|i| i.fixes(&shas)).unwrap_or_default();
        let fixes = match cves.is_empty() {
            true => String::new(),
            false => format!(", fixes {}", cves.join(", ")),
        };
        let text = format!("{} (\"{subject}\"){fixes}", git::short(sha));
        Some((text, !cves.is_empty()))
    }

    /// Which of the names `own` the files beside `path` use as well: constants first, since they tell
    /// most, two at most.
    fn used(&self, path: &str, own: &[String]) -> Vec<String> {
        let dir = path.rsplit_once('/').map_or(".", |d| d.0);
        let constant = |n: &str| !n.chars().any(char::is_lowercase);
        let mut long: Vec<&String> = own.iter().filter(|n| n.len() > 5).collect();
        long.sort_by_key(|n| !constant(n));
        let mut found = Vec::new();
        for n in long {
            if found.len() == 2 {
                break;
            }
            let args = ["grep", "-l", "-w", "-F", "-e", n, self.work, "--", dir];
            let Ok(out) = git::run(self.repo, &args) else {
                continue;
            };
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let files: Vec<&str> = text
                .lines()
                .filter_map(|l| l.split_once(':').map(|l| l.1))
                .filter(|f| *f != path && f.ends_with(".c"))
                .filter_map(|f| f.rsplit('/').next())
                .collect();
            let more = match files.len() {
                0 => continue,
                n if n > 3 => format!(" and {} more", n - 3),
                _ => String::new(),
            };
            let first = files[..files.len().min(3)].join(", ");
            found.push(format!("{n} is used in {first}{more} as well"));
        }
        found
    }

    /// The conflicts of `content`, the file at `path` with its markers. Empty when they cannot be
    /// told apart.
    fn changes(&self, path: &str, content: &[u8]) -> Vec<(usize, Block, Change)> {
        let Some(segments) = conflict::parse(content) else {
            return Vec::new();
        };
        let whole = |side: fn(&Block) -> &Vec<u8>| -> Vec<u8> {
            let part = |s: &Segment| match s {
                Segment::Text(t) => t.clone(),
                Segment::Block(b) => side(b).clone(),
            };
            segments.iter().flat_map(part).collect()
        };
        let (a_file, b_file) = (lines(&whole(|b| &b.ours)), lines(&whole(|b| &b.theirs)));
        let (mut out, mut line) = (Vec::new(), 1);
        for s in &segments {
            let b = match s {
                Segment::Text(t) => {
                    line += t.iter().filter(|c| **c == b'\n').count();
                    continue;
                }
                Segment::Block(b) => b,
            };
            let (ours, base, theirs) = (lines(&b.ours), lines(&b.base), lines(&b.theirs));
            let mut c = Change {
                tree_added: without(&ours, &base),
                tree_removed: without(&base, &ours),
                new_added: without(&theirs, &base),
                new_removed: without(&base, &theirs),
                a_file: a_file.clone(),
                b_file: b_file.clone(),
                by: None,
                used: Vec::new(),
                ours,
                base,
            };
            // The line that tells most: one with a name of its own, then the longest.
            let known = names(&c.base);
            let tells = |l: &&String| {
                let own = names(std::slice::from_ref(*l));
                (own.iter().any(|n| !known.contains(n)), l.len())
            };
            let told = c.new_added.iter().max_by_key(tells);
            c.by = told
                .or(c.new_removed.iter().max_by_key(tells))
                .and_then(|l| self.by(path, l));
            let own: Vec<String> = names(&without(&c.tree_added, &theirs))
                .into_iter()
                .filter(|n| !known.contains(n))
                .collect();
            c.used = self.used(path, &own);
            out.push((line, b.clone(), c));
            line += b.ours.iter().filter(|c| **c == b'\n').count();
        }
        out
    }

    fn place(line: usize, block: Block, c: &Change) -> Place {
        let one = |kept: &[u8], whole: &[String]| c.against(&lines(kept), whole);
        // Side B in the tree's file: the other conflicts stay as the tree has them.
        let mut with_b = c.a_file.clone();
        for l in &c.ours {
            if let Some(i) = with_b.iter().position(|x| x == l) {
                with_b.remove(i);
            }
        }
        with_b.extend(lines(&block.theirs));
        Place {
            line,
            a: one(&block.ours, &c.a_file),
            b: one(&block.theirs, &with_b),
            block,
        }
    }

    /// The conflicts of `content` with what speaks against each side.
    pub fn places(&self, path: &str, content: &[u8]) -> Vec<Place> {
        let all = self.changes(path, content).into_iter();
        all.map(|(line, b, c)| Self::place(line, b, &c)).collect()
    }

    /// The picks in several files, given as path, content with markers and result.
    pub fn all(&self, files: &[(&str, &[u8], Vec<u8>)]) -> Vec<Pick> {
        let one =
            |(path, content, result): &(&str, &[u8], Vec<u8>)| self.picks(path, content, result);
        each(files, one).concat()
    }

    /// `places` for several files, given as path and content.
    pub fn places_of(&self, files: &[(String, Vec<u8>)]) -> Vec<Vec<Place>> {
        each(files, |(path, content)| self.places(path, content))
    }

    /// What `result` has at the conflicts of `content`, judged.
    pub fn picks(&self, path: &str, content: &[u8], result: &[u8]) -> Vec<Pick> {
        let whole = lines(result);
        let raw: Vec<&[u8]> = result.split_inclusive(|c| *c == b'\n').collect();
        let all = self.changes(path, content).into_iter();
        all.zip(peek::decided(content, result))
            .map(|((line, b, c), (has, at))| {
                let kept = at.clone().map(|r| lines(&raw[r].concat()));
                Pick {
                    path: path.to_string(),
                    against: kept.map(|k| c.against(&k, &whole)).unwrap_or_default(),
                    place: Self::place(line, b, &c),
                    has,
                    at,
                }
            })
            .collect()
    }
}

/// `one` of each, side by side: the history of a file takes git a while in a kernel tree.
fn each<T: Sync, R: Send>(all: &[T], one: impl Fn(&T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|s| {
        let run: Vec<_> = all.iter().map(|t| s.spawn(|| one(t))).collect();
        let done = run.into_iter().map(|h| h.join());
        done.map(|r| r.expect("a check does not panic")).collect()
    })
}

/// The picks as text, the doubtful ones first.
pub fn report(picks: &[Pick]) -> Vec<String> {
    let (again, fine): (Vec<&Pick>, Vec<&Pick>) = picks.iter().partition(|p| p.doubtful());
    again
        .into_iter()
        .chain(fine)
        .flat_map(Pick::report)
        .collect()
}

/// `text` with the lines `at` replaced by `side`.
pub fn put(text: &[u8], at: &std::ops::Range<usize>, side: &[u8]) -> Result<String> {
    let raw: Vec<&[u8]> = text.split_inclusive(|c| *c == b'\n').collect();
    anyhow::ensure!(at.end <= raw.len(), "the file is shorter than expected");
    let all = [&raw[..at.start].concat(), side, &raw[at.end..].concat()].concat();
    Ok(String::from_utf8(all)?)
}
