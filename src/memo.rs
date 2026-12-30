// Remembered build breaks.
//
// A stack build that breaks is bisected for its breaker, which costs several full builds. When the
// same change is stacked again later (the next integrate, a squish replaying the same branch, a
// branch exported again under a new sha) on files that have not changed, the break is the same, and
// the builds only rediscover it. Each breaker is therefore recorded with:
//
//   - the stable patch id of the commit, so a copy of the same change under another sha matches;
//   - the blob id of every file the commit touches, taken just before it was applied.
//
// A later apply of a commit with that patch id onto files with those blob ids is the same break.
// The stack flows then drop it at once, saying when it broke and with what error, without
// building. Any change to one of those files (a prerequisite landed, a caller was fixed)
// invalidates the entry, and `BKT_RETRY_KNOWN` turns the lookup off altogether.
//
// The cure can also arrive in a file neither the commit nor the error names: the error is in `a.c`,
// the missing struct member is added to `foo.h`. The commit below the breaker is therefore kept as
// well, and the entry holds only while no line that mentions a name the error is about
// (`diagnose::names`) differs between that commit and the present one, and no header the error
// reports as not found was added. The comparison is a diff of the two trees, so nothing is searched
// while they are the same.
//
// A build that passes with the change in it ends the break (`forget`): a record is appended that
// cancels every earlier one of the same patch id. The file is only ever appended to, as a browser
// job and the secure worker can write it at the same time.
//
// A break is also keyed on the files its error names: the paths in the build error
// (`drivers/spi/spi.c:715:2: error: ...`) and the places the diagnosis found still using what the
// change removes. A break caused by another file (a caller elsewhere that a revert breaks) then
// stops matching once that file changes, for instance when the caller is reverted below. A break
// whose error names no file of the tree is not trusted to repeat: it is never recalled, and the
// commit is built (docs/verbs.md: a pick is blocked by memory only when the break is known to
// hold in the current state). Entries written before the error files or the commit below were kept
// lack them and are not recalled either.
//
// Entries are kept, one JSON object per line, in `<git-common-dir>/benos-kernel-tool/breaks.jsonl`.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::diagnose;
use crate::git::{self, Direction};

/// One remembered break.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub patch_id: String,
    /// The commit that broke, as it was stacked then.
    pub sha: String,
    /// Each touched file and its blob id before the commit was applied (`-` for an absent file).
    pub files: Vec<(String, String)>,
    pub code: i32,
    pub excerpt: String,
    pub log: String,
    /// Seconds since the epoch.
    pub when: u64,
    /// The diagnosis made when it broke (`diagnose::diagnose`).
    #[serde(default)]
    pub why: Vec<String>,
    /// Each file the error and the diagnosis name, with its blob id before the commit was applied:
    /// the break repeats only while these are unchanged as well. Empty (an older entry, or an
    /// error naming no file of the tree): the entry is never recalled.
    #[serde(default)]
    pub context: Vec<(String, String)>,
    /// The commit the change was applied on when it broke. Empty (an older entry): the entry is
    /// never recalled.
    #[serde(default)]
    pub before: String,
    /// Not a break but the end of one: the change has since been part of a build that passed, and
    /// earlier entries of the same patch id no longer count.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub built: bool,
}

impl Entry {
    /// `remembered break from <date>` for reports.
    pub fn since(&self) -> String {
        let t = self.when as i64;
        let secs = t.rem_euclid(86_400);
        format!(
            "remembered break from {} {:02}:{:02} UTC",
            crate::catalog::format_date(t),
            secs / 3600,
            secs / 60 % 60
        )
    }
}

fn store(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("breaks.jsonl"))
}

/// The blob id of each of `paths` at `rev`, `-` for a path that does not exist there.
pub(crate) fn blobs(repo: &Path, rev: &str, paths: &[String]) -> Result<Blobs> {
    let mut args = vec!["ls-tree", "-z", rev, "--"];
    args.extend(paths.iter().map(String::as_str));
    let out = git::git_out(repo, &args)?;
    let mut found = std::collections::HashMap::new();
    for rec in out.split('\0').filter(|r| !r.is_empty()) {
        // `<mode> <type> <id>\t<path>`
        if let Some((meta, path)) = rec.split_once('\t') {
            if let Some(id) = meta.split_whitespace().nth(2) {
                found.insert(path.to_string(), id.to_string());
            }
        }
    }
    let mut v: Blobs = paths
        .iter()
        .map(|p| {
            (
                p.clone(),
                found.get(p).cloned().unwrap_or_else(|| "-".into()),
            )
        })
        .collect();
    v.sort();
    Ok(v)
}

/// Each touched file with its blob id.
pub(crate) type Blobs = Vec<(String, String)>;

/// The key of `sha` carried in `way` on top of `before`: its patch id and its files' blobs at
/// `before`. `None` for a commit without a diff.
fn key(repo: &Path, sha: &str, way: Direction, before: &str) -> Result<Option<(String, Blobs)>> {
    let Some(pid) = git::patch_id_of(repo, sha, way)? else {
        return Ok(None);
    };
    let paths = git::changed_paths(repo, sha)?;
    Ok(Some((pid, blobs(repo, before, &paths)?)))
}

/// Append `entry` to the store.
fn append(repo: &Path, entry: &Entry) -> Result<()> {
    let path = store(repo)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    // One write per line, so that lines of two processes do not interleave.
    f.write_all(format!("{}\n", serde_json::to_string(entry)?).as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

/// The entries of the store, newest first; none when it cannot be read.
fn entries(repo: &Path) -> Vec<Entry> {
    let text = store(repo).and_then(|p| Ok(std::fs::read_to_string(p)?));
    text.unwrap_or_default()
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Seconds since the epoch.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Record that `sha`, carried in `way` on top of `before`, broke the build.
#[allow(clippy::too_many_arguments)]
pub fn remember(
    repo: &Path,
    sha: &str,
    way: Direction,
    before: &str,
    code: i32,
    excerpt: &str,
    log: &Path,
    why: &[String],
) -> Result<()> {
    let Some((patch_id, files)) = key(repo, sha, way, before)? else {
        return Ok(());
    };
    let named = error_files(excerpt, why);
    let context: Blobs = blobs(repo, before, &named)?
        .into_iter()
        .filter(|(_, id)| id != "-")
        .collect();
    let entry = Entry {
        patch_id,
        sha: sha.to_string(),
        files,
        code,
        excerpt: excerpt.to_string(),
        log: log.to_string_lossy().into_owned(),
        when: now(),
        why: why.to_vec(),
        context,
        before: git::resolve(repo, before)?,
        built: false,
    };
    append(repo, &entry)
}

/// Record that a build passed with each of `changes` in it: their remembered breaks no longer
/// count. Changes without one are not recorded.
pub fn forget<'a>(
    repo: &Path,
    changes: impl IntoIterator<Item = (&'a str, Direction)>,
) -> Result<()> {
    let known = entries(repo);
    if known.is_empty() {
        return Ok(());
    }
    for (sha, way) in changes {
        let Some(pid) = git::patch_id_of(repo, sha, way)? else {
            continue;
        };
        // The newest entry decides: a break ended before needs no second record.
        if known
            .iter()
            .find(|e| e.patch_id == pid)
            .is_some_and(|e| !e.built)
        {
            let entry = Entry {
                patch_id: pid,
                sha: sha.to_string(),
                files: Vec::new(),
                code: 0,
                excerpt: String::new(),
                log: String::new(),
                when: now(),
                why: Vec::new(),
                context: Vec::new(),
                before: String::new(),
                built: true,
            };
            append(repo, &entry)?;
        }
    }
    Ok(())
}

/// The newest remembered break of `sha` carried in `way` on top of `head` that is known to hold
/// there, unless `BKT_RETRY_KNOWN` is set. Any failure to read the store counts as no entry.
pub fn recall(repo: &Path, sha: &str, way: Direction, head: &str) -> Option<Entry> {
    if crate::config::retry_known() {
        return None;
    }
    let known = entries(repo);
    if known.is_empty() {
        return None;
    }
    let (pid, files) = key(repo, sha, way, head).ok()??;
    known
        .into_iter()
        .filter(|e| e.patch_id == pid)
        .take_while(|e| !e.built)
        .filter(|e| e.files == files && !e.context.is_empty() && !e.before.is_empty())
        .find(|e| {
            let paths: Vec<String> = e.context.iter().map(|(p, _)| p.clone()).collect();
            blobs(repo, head, &paths).is_ok_and(|now| now == e.context)
                && !names_changed(repo, e, head)
        })
}

/// Whether a line mentioning a name the error of `e` is about differs between the commit the change
/// broke on and `head`, or a header it reports as not found was added since. A comparison git
/// cannot make (the older commit was pruned) counts as changed.
fn names_changed(repo: &Path, e: &Entry, head: &str) -> bool {
    let differs = |options: &[&str], paths: &[String]| {
        let mut args = vec!["diff", "--no-ext-diff", "--no-renames", "--name-only"];
        args.extend_from_slice(options);
        args.extend([e.before.as_str(), head, "--"]);
        args.extend(paths.iter().map(String::as_str));
        git::git_out(repo, &args).map_or(true, |out| !out.trim().is_empty())
    };
    let names: Vec<String> = diagnose::names(&e.excerpt)
        .iter()
        .map(|n| diagnose::word_regex(n))
        .collect();
    let headers: Vec<String> = diagnose::missing_headers(&e.excerpt)
        .iter()
        .map(|h| format!("*{h}"))
        .collect();
    (!names.is_empty() && differs(&[&format!("-G{}", names.join("|"))], &[]))
        || (!headers.is_empty() && differs(&["--diff-filter=A"], &headers))
}

/// The tree paths a build error and its diagnosis name: every `path:line` in `excerpt` and in the
/// diagnosis lines, made relative to the tree (a leading `./` or `../`, or everything up to a
/// `worktree/` directory, removed), each once, sorted.
pub fn error_files(excerpt: &str, why: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in excerpt.lines().chain(why.iter().map(String::as_str)) {
        for word in line.split_whitespace() {
            let mut parts = word.split(':');
            let (Some(path), Some(num)) = (parts.next(), parts.next()) else {
                continue;
            };
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) || path.is_empty() {
                continue;
            }
            let path = match path.rfind("worktree/") {
                Some(i) => &path[i + "worktree/".len()..],
                None => path,
            };
            let mut path = path;
            while let Some(rest) = path.strip_prefix("./").or_else(|| path.strip_prefix("../")) {
                path = rest;
            }
            if path.is_empty() || path.starts_with('/') {
                continue;
            }
            if !out.iter().any(|p| p == path) {
                out.push(path.to_string());
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn a_copy_of_a_breaker_on_unchanged_files_is_recalled_until_a_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.email", "t@e"]);
        git(d, &["config", "user.name", "t"]);
        std::fs::write(d.join("a.c"), "int a;\n").unwrap();
        std::fs::write(d.join("b.c"), "int b;\n").unwrap();
        git(d, &["add", "."]);
        git(d, &["commit", "-qm", "base"]);
        let base = git(d, &["rev-parse", "HEAD"]);
        git(d, &["checkout", "-qb", "one"]);
        std::fs::write(d.join("a.c"), "int a;\nbroken\n").unwrap();
        git(d, &["commit", "-qam", "breaker"]);
        let first = git(d, &["rev-parse", "HEAD"]);
        remember(
            d,
            &first,
            Direction::Pick,
            &base,
            2,
            "a.c:2:1: error",
            Path::new("x.log"),
            &[],
        )
        .unwrap();

        // The same change under another sha (another message) on the same base.
        git(d, &["checkout", "-qb", "two", &base]);
        std::fs::write(d.join("a.c"), "int a;\nbroken\n").unwrap();
        git(d, &["commit", "-qam", "breaker, exported again"]);
        let copy = git(d, &["rev-parse", "HEAD"]);
        let hit = recall(d, &copy, Direction::Pick, &base).expect("recalled");
        assert_eq!(hit.sha, first);
        assert_eq!(hit.code, 2);

        // A change to an unrelated file keeps the entry; a change to a.c drops it.
        git(d, &["checkout", "-q", "main"]);
        std::fs::write(d.join("b.c"), "int b2;\n").unwrap();
        git(d, &["commit", "-qam", "unrelated"]);
        let unrelated = git(d, &["rev-parse", "HEAD"]);
        assert!(recall(d, &copy, Direction::Pick, &unrelated).is_some());
        std::fs::write(d.join("a.c"), "int a;\nint prerequisite;\n").unwrap();
        git(d, &["commit", "-qam", "prerequisite"]);
        let moved = git(d, &["rev-parse", "HEAD"]);
        assert!(recall(d, &copy, Direction::Pick, &moved).is_none());
    }

    /// A revert that breaks a caller in another file: the entry holds while that file is
    /// unchanged and stops matching once the caller is reverted below; a break whose error names
    /// no file of the tree is never recalled.
    #[test]
    fn a_break_is_recalled_only_while_the_files_its_error_names_are_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.email", "t@e"]);
        git(d, &["config", "user.name", "t"]);
        std::fs::write(d.join("lib.c"), "int helper(void);\n").unwrap();
        std::fs::write(d.join("user.c"), "int x = helper();\n").unwrap();
        git(d, &["add", "."]);
        git(d, &["commit", "-qm", "base"]);
        let base = git(d, &["rev-parse", "HEAD"]);
        git(d, &["checkout", "-qb", "rev"]);
        std::fs::write(d.join("lib.c"), "").unwrap();
        git(d, &["commit", "-qam", "Revert helper"]);
        let revert = git(d, &["rev-parse", "HEAD"]);
        let err = "../user.c:1:9: error: implicit declaration of function 'helper'";
        remember(
            d,
            &revert,
            Direction::Pick,
            &base,
            2,
            err,
            Path::new("x.log"),
            &[],
        )
        .unwrap();
        assert!(recall(d, &revert, Direction::Pick, &base).is_some());

        // The caller reverted below: user.c differs, the break is not assumed.
        git(d, &["checkout", "-q", "main"]);
        std::fs::write(d.join("user.c"), "int x = 0;\n").unwrap();
        git(d, &["commit", "-qam", "Revert caller"]);
        let fixed = git(d, &["rev-parse", "HEAD"]);
        assert!(recall(d, &revert, Direction::Pick, &fixed).is_none());

        // An error naming no file of the tree is not trusted.
        let other = tempfile::tempdir().unwrap();
        let store = store(d).unwrap();
        std::fs::remove_file(&store).unwrap();
        remember(
            d,
            &revert,
            Direction::Pick,
            &base,
            2,
            "ld: undefined reference",
            other.path(),
            &[],
        )
        .unwrap();
        assert!(recall(d, &revert, Direction::Pick, &base).is_none());
    }

    /// The cure is in a file neither the change nor its error names: the break holds while nothing
    /// that mentions the missing name differs, and not once a header provides it.
    #[test]
    fn a_break_is_not_recalled_once_a_missing_name_is_provided_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let commit = |file: &str, body: &str| {
            std::fs::write(d.join(file), body).unwrap();
            git(d, &["add", "."]);
            git(d, &["commit", "-qm", file]);
            git(d, &["rev-parse", "HEAD"])
        };
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.email", "t@e"]);
        git(d, &["config", "user.name", "t"]);
        commit("foo.h", "struct foo { int a; };\n");
        let base = commit("a.c", "return p->a;\n");
        let pick = commit("a.c", "return p->bar;\n");
        git(d, &["checkout", "-q", "--detach", &base]);
        let known = |head: &str| recall(d, &pick, Direction::Pick, head).is_some();
        let broke = |excerpt: &str| {
            remember(
                d,
                &pick,
                Direction::Pick,
                &base,
                2,
                excerpt,
                Path::new("x.log"),
                &[],
            )
            .unwrap();
        };
        broke("a.c:1:11: error: 'struct foo' has no member named 'bar'");
        assert!(known(&base));
        assert!(known(&commit(
            "foo.h",
            "struct foo { int a; int rebar; };\n"
        )));
        assert!(!known(&commit(
            "foo.h",
            "struct foo { int a; int bar; };\n"
        )));

        // A missing header: added anywhere, under any directory.
        broke("a.c:1:10: fatal error: 'linux/new.h' file not found");
        assert!(known(&base));
        std::fs::create_dir_all(d.join("include/linux")).unwrap();
        assert!(!known(&commit("include/linux/new.h", "int n;\n")));

        // A build that passed ends the break, also where it held; a later break counts again.
        forget(d, [(pick.as_str(), Direction::Pick)]).unwrap();
        assert!(!known(&base));
        let lines = || {
            std::fs::read_to_string(store(d).unwrap())
                .unwrap()
                .lines()
                .count()
        };
        let n = lines();
        forget(d, [(pick.as_str(), Direction::Pick)]).unwrap();
        assert_eq!(lines(), n);
        broke("a.c:1:11: error: 'struct foo' has no member named 'bar'");
        assert!(known(&base));
        // The reverse of the change is another change.
        assert!(recall(d, &pick, Direction::Revert, &base).is_none());
    }

    #[test]
    fn error_files_are_made_relative_to_the_tree() {
        let why = vec!["  drivers/spi/spi.c:715  (from fa0da75bf4b0 spi: ...)".to_string()];
        let ex = "/x/.git/benos-kernel-tool/squish/shared/worktree/include/a.h:3:1: note\n\
                  ../drivers/spi/spi.c:715:2: error: implicit declaration";
        assert_eq!(
            error_files(ex, &why),
            vec!["drivers/spi/spi.c".to_string(), "include/a.h".to_string()]
        );
    }
}
