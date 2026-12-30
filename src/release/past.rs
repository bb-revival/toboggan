// What a person decided in a release merge that is made already: checked, decided again, or flipped
// when the build shows it cannot be right.
//
// The merge commit tells everything: its parents are the tree and the release, its message names the
// merge base and the files decided. The conflicts are made again from those, so this works for a
// merge of an earlier version of the tool as well.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{bail, Context, Result};

use super::files::{blob, Files};
use super::{keep, ref_name, stand_in, Merged};
use crate::annotate::CveIndex;
use crate::picks::{self, Judge, Pick};
use crate::{conflict, git, mend, peek::Has, resolve};

/// How many merges of a branch are looked through for one of a release.
const MERGES: &str = "-50";

/// A release merge in which something was decided by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Past {
    pub merge: String,
    pub version: String,
    work: String,
    release: String,
    from: String,
    /// The files decided by hand.
    pub files: Vec<String>,
}

/// The newest release merge below `head` in which something was decided by hand.
pub fn past(repo: &Path, head: &str) -> Result<Option<Past>> {
    let args = ["rev-list", "--first-parent", "--merges", MERGES, head];
    for merge in git::git_out(repo, &args)?.lines() {
        let message = git::message(repo, merge)?;
        if let Some(p) = read(repo, merge, &message)? {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

fn read(repo: &Path, merge: &str, message: &str) -> Result<Option<Past>> {
    let field = |l: &str, name: &str| -> Option<String> {
        let rest = l.strip_prefix(name)?;
        rest.split_whitespace().next().map(String::from)
    };
    let version = message.lines().next().and_then(|l| field(l, "Merge "));
    let from = message.lines().find_map(|l| field(l, "Merge base: "));
    let files: Vec<String> = message
        .lines()
        .skip_while(|l| *l != "Conflicts decided in:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .map(|l| l.trim().to_string())
        .collect();
    let (Some(version), Some(from), false) = (version, from, files.is_empty()) else {
        return Ok(None);
    };
    let [work, release] = &git::parents(repo, merge)?[..] else {
        return Ok(None);
    };
    Ok(Some(Past {
        merge: merge.to_string(),
        version,
        work: work.clone(),
        release: release.clone(),
        from: git::resolve(repo, &from)?,
        files,
    }))
}

impl Past {
    fn judge<'a>(&'a self, repo: &'a Path, cves: Option<&'a CveIndex>) -> Judge<'a> {
        Judge {
            repo,
            work: &self.work,
            from: &self.from,
            release: &self.release,
            cves,
        }
    }

    /// The decided files with their conflicts, as they were put to the person. A file one side does
    /// not have holds no places and is left out.
    fn contents(&self, repo: &Path) -> Result<Vec<(String, Vec<u8>)>> {
        let release = [self.release.clone()];
        let files = Files::new(repo, &self.from, &self.work, &release, None)?;
        let wanted = |path: &str| self.files.iter().any(|f| f == path);
        let decided = files.trial_of(&self.release, wanted)?.1.into_iter();
        Ok(decided
            .filter_map(|f| Some((f.path, f.content?)))
            .filter(|(_, c)| conflict::has_markers(c))
            .collect())
    }

    /// What `rev`, the merge or a commit on top of it, has at each decided place, judged.
    pub fn picks(&self, repo: &Path, rev: &str, cves: Option<&CveIndex>) -> Result<Vec<Pick>> {
        self.picks_in(repo, rev, cves, &self.contents(repo)?)
    }

    fn picks_in(
        &self,
        repo: &Path,
        rev: &str,
        cves: Option<&CveIndex>,
        contents: &[(String, Vec<u8>)],
    ) -> Result<Vec<Pick>> {
        let mut results = Vec::new();
        for (path, content) in contents {
            let result = git::run(repo, &["cat-file", "blob", &format!("{rev}:{path}")])?;
            if result.status.success() {
                results.push((path.as_str(), content.as_slice(), result.stdout));
            }
        }
        Ok(self.judge(repo, cves).all(&results))
    }
}

/// Decide again what the check doubts in `past`, or everything when it doubts nothing, and keep the
/// difference as a commit on top of `head`. What was recorded for those files is replaced.
pub fn again(repo: &Path, past: &Past, head: &str, cves: Option<&CveIndex>) -> Result<Merged> {
    let ours = format!("tree {}", git::short(&past.work));
    let theirs = format!("release {}", past.version);
    again_with(repo, past, head, cves, |s, merging| {
        resolve::decide(s, &s.files, &ours, &theirs, Some(merging))
    })
}

/// `again` with the files of the session decided by `decide`, which records them.
pub fn again_with(
    repo: &Path,
    past: &Past,
    head: &str,
    cves: Option<&CveIndex>,
    decide: impl FnOnce(&resolve::Session, &resolve::Merging) -> Result<resolve::Finish>,
) -> Result<Merged> {
    let mut contents = past.contents(repo)?;
    let now = past.picks_in(repo, head, cves, &contents)?;
    if now.iter().any(Pick::doubtful) {
        let doubted = |path: &String| now.iter().any(|p| p.path == *path && p.doubtful());
        contents.retain(|(path, _)| doubted(path));
    }
    if contents.is_empty() {
        bail!("the conflicts of {} cannot be told apart", past.version);
    }
    let open: Vec<String> = contents.iter().map(|(p, _)| p.clone()).collect();
    let onto = stand_in(repo, &past.work, &past.from)?;
    let s = resolve::reopen_merge(repo, &past.release, &onto, &open)?;
    for (path, content) in &contents {
        let at = s.path().join(path);
        std::fs::write(&at, content).with_context(|| format!("writing {}", at.display()))?;
    }
    let merging = resolve::Merging {
        version: &past.version,
        judge: past.judge(repo, cves),
        before: now,
    };
    match decide(&s, &merging)? {
        resolve::Finish::Clean | resolve::Finish::Recorded { .. } => {}
        left => return Ok(Merged::Open(left)),
    }
    let mut texts = BTreeMap::new();
    for path in &open {
        let at = s.path().join(path);
        let text = std::fs::read(&at).with_context(|| format!("reading {}", at.display()))?;
        texts.insert(path.clone(), String::from_utf8(text)?);
    }
    // The files as they are now on the branch keep what was changed in them after the merge.
    let tree = git::tree_with(repo, &past.merge, &texts)?;
    let picked = git::commit_tree(repo, &tree, &[&past.merge], "the merge with the new picks")?;
    let (tree, clash) = git::merge_tree_from(repo, &past.merge, head, &picked)?;
    if !clash.is_empty() {
        bail!(
            "the new picks do not go into {}, which was changed in the same lines after the merge",
            clash.join(", ")
        );
    }
    if tree == git::git_out(repo, &["rev-parse", &format!("{head}^{{tree}}")])?.trim() {
        bail!("the picks are the same as before; nothing to build");
    }
    let differs = |path: &&String| -> bool {
        let at = |rev: &str| blob(repo, rev, path).ok();
        at(&past.merge) != at(&picked)
    };
    let changed = open
        .iter()
        .filter(differs)
        .map(|p| format!("  {p}\n"))
        .collect::<String>();
    let message = format!(
        "Decide conflicts of {} again\n\nThe merge is {}. Picked anew in:\n{changed}",
        past.version,
        git::short(&past.merge)
    );
    let sha = git::commit_tree(repo, &tree, &[head], message.trim_end())?;
    Ok(Merged::Kept(keep(repo, &past.version, &sha)?))
}

/// The merge kept as `name` with a commit on top that takes the other side at each decided place the
/// build has an error in: the new commit, kept under the same name, and one line for each place.
/// `tried` holds the places flipped already; none is flipped twice. `None` when no pick is the
/// cause, or the lines there are neither side's.
pub fn flip(
    repo: &Path,
    name: &str,
    log: &str,
    tried: &mut HashSet<(String, usize)>,
) -> Result<Option<(String, Vec<String>)>> {
    let Some(version) = name.strip_prefix(&ref_name("")) else {
        return Ok(None);
    };
    let target = git::resolve(repo, name)?;
    let Some(past) = past(repo, &target)?.filter(|p| p.version == version) else {
        return Ok(None);
    };
    let errors = mend::error_lines(log, &past.files.iter().cloned().collect());
    if errors.is_empty() {
        return Ok(None);
    }
    let (mut texts, mut done) = (BTreeMap::<String, String>::new(), Vec::new());
    let mut picks = past.picks(repo, &target, None)?;
    // From the last place of a file to the first, so the lines of the others stay where they are.
    picks.sort_by_key(|p| std::cmp::Reverse(p.at.as_ref().map(|r| r.start)));
    for p in picks {
        let Some(at) = &p.at else { continue };
        let hit = |(path, line): &(String, usize)| *path == p.path && at.contains(&(line - 1));
        let (other, took) = match p.has {
            Has::A => (&p.place.block.theirs, "the release's lines"),
            Has::B => (&p.place.block.ours, "the tree's lines"),
            _ => continue,
        };
        if !errors.iter().any(hit) || !tried.insert((p.path.clone(), p.place.line)) {
            continue;
        }
        let text = match texts.remove(&p.path) {
            Some(t) => t.into_bytes(),
            None => {
                let blob = format!("{target}:{}", p.path);
                git::run(repo, &["cat-file", "blob", &blob])?.stdout
            }
        };
        texts.insert(p.path.clone(), picks::put(&text, at, other)?);
        done.push(format!(
            "{}:{}: what was picked here does not build; {took} are there now",
            p.path, p.place.line
        ));
    }
    if done.is_empty() {
        return Ok(None);
    }
    let tree = git::tree_with(repo, &target, &texts)?;
    let message = format!(
        "Take the other side where a pick does not build\n\n{}",
        done.join("\n")
    );
    let sha = git::commit_tree(repo, &tree, &[&target], &message)?;
    keep(repo, version, &sha)?;
    Ok(Some((sha, done)))
}
