// Resolve once: a conflict settled by hand is recorded and replayed in every later run.
//
// Every pick and revert in a tool work tree runs with rerere on (`git::RERERE`); rerere keys a
// conflict by the text of its conflicting hunks, and its cache lives in the common git directory,
// shared by every work tree. Resolving a conflict therefore means producing it once in a work tree
// of its own, letting a person edit the conflicted files, and having rerere record the result. From
// then on the sweep, integrate and squish apply the commit wherever the same conflict appears
// (`stack::Step::Recorded`).
//
// `toboggan resolve <commit>` (and `X` in the browser) does that: a work tree at the base, where
// the commit is first applied the way a sweep applies it (`stack::apply`: recorded resolutions, the
// already-carried check, the whitespace-tolerant pick, the reference trees). Only when none of that
// takes it is the pick redone with conflict markers that carry the common ancestor (`zdiff3`) and
// the resolve screen (`resolve_ui`, issue #36) opened on the first conflict; files it cannot decide
// go to `$VISUAL` / `$EDITOR` (else `vi`) from there. The result is checked for leftover markers
// and recorded with `git rerere`. `--forget` drops the recorded resolution again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::git;
use crate::picks::{Judge, Pick};
use crate::resolve_ui::{App, File};
use crate::worktree::Worktree;

/// How a resolution session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finish {
    /// The commit applies without a conflict onto the base (perhaps with a recorded resolution).
    Clean,
    /// The resolution of `files` was recorded.
    Recorded { files: Vec<String> },
    /// Conflict markers remain in `files`; nothing was recorded.
    Unresolved { files: Vec<String> },
    /// The recorded resolution of `files` was forgotten.
    Forgotten { files: Vec<String> },
    /// No hand resolution is needed: the way a sweep applies the commit takes it (`how`).
    Auto { how: String },
    /// The resolve screen was left without recording; nothing was written.
    Abandoned,
}

impl Finish {
    pub fn message(&self, short: &str) -> String {
        match self {
            Finish::Clean => format!("{short} applies onto the base without a conflict"),
            Finish::Recorded { files } => format!(
                "{short}: resolution of {} file(s) recorded; later runs apply it",
                files.len()
            ),
            Finish::Unresolved { files } => format!(
                "{short}: conflict markers remain in {}; nothing recorded",
                files.join(", ")
            ),
            Finish::Forgotten { files } => format!(
                "{short}: recorded resolution of {} file(s) forgotten",
                files.len()
            ),
            Finish::Auto { how } => format!("{short}: nothing to resolve by hand; {how}"),
            Finish::Abandoned => format!("{short}: left the resolve screen; nothing recorded"),
        }
    }
}

/// A work tree with `sha` picked onto `onto`, conflicts left in place.
pub struct Session {
    tree: Worktree,
    pub files: Vec<String>,
    /// Set when the commit applies without a hand resolution, saying how; `files` is then empty.
    pub auto: Option<String>,
}

/// How a step that took the commit without a hand resolution did it, or None for a step that
/// leaves a conflict (or a remembered break, which says nothing about the conflict).
fn taken(step: &crate::stack::Step) -> Option<String> {
    use crate::stack::Step;
    Some(match step {
        Step::Committed => "it applies cleanly".to_string(),
        Step::Empty => "the pick is empty: the change is already present".to_string(),
        Step::Recorded => "a recorded resolution applies it".to_string(),
        Step::Included(_) => "the tree already carries the change".to_string(),
        Step::Fuzzy { .. } => "it applies ignoring whitespace changes".to_string(),
        Step::Resolved { hit, .. } => format!(
            "reference tree {} resolved it in {}",
            hit.tree,
            git::short(&hit.sha)
        ),
        Step::Conflict { .. } | Step::Known(_) => return None,
    })
}

impl Session {
    pub fn path(&self) -> &Path {
        self.tree.path()
    }
}

fn tree_path(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("resolve")
        .join("worktree"))
}

/// Apply `sha` onto `onto` in the resolve work tree as a sweep would; when that takes it, report
/// how (`auto`). Otherwise pick it again with rerere on and leave the conflict for a person.
/// `files` is empty when the pick applies.
pub fn start(repo: &Path, sha: &str, onto: &str) -> Result<Session> {
    let tree = Worktree::create(repo, &tree_path(repo)?, onto)?;
    let mut stack = Vec::new();
    let step = crate::stack::apply(tree.path(), &mut stack, sha, "toboggan resolve: check")?;
    if let Some(how) = taken(&step) {
        return Ok(Session {
            tree,
            files: Vec::new(),
            auto: Some(how),
        });
    }
    git::reset_to(tree.path(), onto)?;
    let mut args: Vec<&str> = git::RERERE.to_vec();
    args.extend(["cherry-pick", "--no-commit", sha]);
    git::run(tree.path(), &args)?;
    let files = git::unmerged_files(tree.path())?;
    Ok(Session {
        tree,
        files,
        auto: None,
    })
}

/// Merge `sha` into `onto` in the resolve work tree with rerere on, and leave the conflicts it has no
/// recorded resolution for.
pub fn start_merge(repo: &Path, sha: &str, onto: &str) -> Result<Session> {
    let tree = Worktree::create(repo, &tree_path(repo)?, onto)?;
    let files = git::merge_no_commit(tree.path(), sha)?;
    Ok(Session {
        tree,
        files,
        auto: None,
    })
}

/// The merge of `sha` into `onto` with every conflict open. A file with a recorded resolution has it
/// applied, and is told from the others by `Session::recorded`.
pub fn open_merge(repo: &Path, sha: &str, onto: &str) -> Result<Session> {
    let tree = Worktree::create(repo, &tree_path(repo)?, onto)?;
    let files = git::merge_left_open(tree.path(), sha)?;
    Ok(Session {
        tree,
        files,
        auto: None,
    })
}

impl Session {
    /// The open files a recorded resolution was applied to.
    pub fn recorded(&self) -> Result<Vec<String>> {
        let mut args: Vec<&str> = git::RERERE.to_vec();
        args.extend(["rerere", "remaining"]);
        let left = git::git_out(self.path(), &args)?;
        let left: Vec<&str> = left.lines().collect();
        let applied = |f: &&String| !left.contains(&f.as_str());
        Ok(self.files.iter().filter(applied).cloned().collect())
    }

    /// Drop the recorded resolutions of `files`, which are open in the session.
    pub fn forget(&self, files: &[String]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let mut args: Vec<&str> = git::RERERE.to_vec();
        args.extend(["rerere", "forget", "--"]);
        args.extend(files.iter().map(String::as_str));
        git::git_out(self.path(), &args).map(drop)
    }
}

/// `open_merge` with the recorded resolutions of `files` dropped; they are the session's files.
pub fn reopen_merge(repo: &Path, sha: &str, onto: &str, files: &[String]) -> Result<Session> {
    let mut s = open_merge(repo, sha, onto)?;
    if let Some(f) = files.iter().find(|f| !s.files.contains(f)) {
        bail!("{f} has no conflict in the merge of {}", git::short(sha));
    }
    s.forget(files)?;
    s.files = files.to_vec();
    Ok(s)
}

/// Files among `files` in the session that still hold a conflict marker line.
fn marked(s: &Session, files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|f| {
            std::fs::read(s.path().join(f)).is_ok_and(|b| {
                String::from_utf8_lossy(&b).lines().any(|l| {
                    l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> ") || l == "======="
                })
            })
        })
        .cloned()
        .collect()
}

/// Whether a side of the conflict in `path` has no such file.
fn one_sided(s: &Session, path: &str) -> Result<bool> {
    let out = git::git_out(s.path(), &["ls-files", "-u", "--", path])?;
    let has = |stage: &str| {
        out.lines()
            .any(|l| l.split_whitespace().nth(2) == Some(stage))
    };
    Ok(!(has("2") && has("3")))
}

/// Record the session's resolution: refuses while a marker remains, else stages the files and runs
/// `git rerere`, which stores the postimage of every conflict it recorded at `start`.
pub fn finish(s: &Session) -> Result<Finish> {
    if s.files.is_empty() {
        return Ok(Finish::Clean);
    }
    let left = marked(s, &s.files);
    if !left.is_empty() {
        return Ok(Finish::Unresolved { files: left });
    }
    let mut add = vec!["add", "-A", "--"];
    add.extend(s.files.iter().map(String::as_str));
    git::git_out(s.path(), &add)?;
    let mut rerere: Vec<&str> = git::RERERE.to_vec();
    rerere.push("rerere");
    git::git_out(s.path(), &rerere)?;
    Ok(Finish::Recorded {
        files: s.files.clone(),
    })
}

/// Forget the recorded resolutions of `sha`'s conflicts onto `onto`.
pub fn forget(repo: &Path, sha: &str, onto: &str) -> Result<Finish> {
    // With a recorded resolution the pick applies cleanly (rerere.autoUpdate), so the conflict is
    // reproduced with autoupdate off to find the paths, then forgotten.
    let tree = Worktree::create(repo, &tree_path(repo)?, onto)?;
    git::run(
        tree.path(),
        &[
            "-c",
            "rerere.enabled=true",
            "-c",
            "rerere.autoUpdate=false",
            "cherry-pick",
            "--no-commit",
            sha,
        ],
    )?;
    let files = git::unmerged_files(tree.path())?;
    if files.is_empty() {
        return Ok(Finish::Clean);
    }
    let mut args = vec!["-c", "rerere.enabled=true", "rerere", "forget", "--"];
    args.extend(files.iter().map(String::as_str));
    git::git_out(tree.path(), &args)?;
    Ok(Finish::Forgotten { files })
}

/// Run the whole session on the terminal: start, decide the conflicts on the resolve screen,
/// write the files, finish. Used by `toboggan resolve` and by the browser with its screen
/// released.
pub fn interactive(repo: &Path, sha: &str, onto: &str) -> Result<Finish> {
    let s = start(repo, sha, onto)?;
    if let Some(how) = s.auto.clone() {
        return Ok(Finish::Auto { how });
    }
    let subject = git::git_out(repo, &["log", "-1", "--format=%s", sha]).unwrap_or_default();
    decide(
        &s,
        &s.files,
        &format!("tree {}", git::short(onto)),
        &format!("{} {}", git::short(sha), subject.trim()),
        None,
    )
}

/// The merge of a release whose conflicts are decided.
pub struct Merging<'a> {
    pub version: &'a str,
    pub judge: Judge<'a>,
    /// What was picked earlier in the files that are decided again.
    pub before: Vec<Pick>,
}

/// The files with their content, as `decide` hands them out and takes them back.
type Contents = Vec<(String, Vec<u8>)>;

/// Ask for the conflicts of `contents` with `ask`, which gets the files with what is shown beside
/// them and a line for the whole screen. In the merge of a release the picks that look wrong are
/// asked for once more, with the reason; what is picked then stands. `None` when it was left.
fn rounds(
    contents: &Contents,
    merging: Option<&Merging>,
    peeks: HashMap<String, Vec<Vec<crate::peek::Peek>>>,
    ask: &mut dyn FnMut(Vec<File>, Option<String>) -> Result<Option<Contents>>,
) -> Result<Option<Contents>> {
    let file = |path: &String, content: &[u8]| {
        let mut f = File::new(path.clone(), content);
        f.peeks = peeks.get(path).cloned().unwrap_or_default();
        f
    };
    let again = |picks: &[Pick], path: &str| -> Vec<Vec<String>> {
        let of = picks.iter().filter(|p| p.path == path);
        of.map(Pick::again).collect()
    };
    let mut notes: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    if let Some(m) = merging {
        let fresh = |c: &&(String, Vec<u8>)| m.before.iter().all(|p| p.path != c.0);
        let fresh: Contents = contents.iter().filter(fresh).cloned().collect();
        for ((path, _), places) in fresh.iter().zip(m.judge.places_of(&fresh)) {
            notes.insert(path.clone(), places.iter().map(|p| p.text()).collect());
        }
        for p in &m.before {
            notes.insert(p.path.clone(), again(&m.before, &p.path));
        }
    }
    let files = contents.iter().map(|(path, content)| {
        let mut f = file(path, content);
        f.notes = notes.remove(path).unwrap_or_default();
        f
    });
    let Some(mut done) = ask(files.collect(), None)? else {
        return Ok(None);
    };
    let Some(m) = merging else {
        return Ok(Some(done));
    };
    let decided: Vec<(&str, &[u8], Vec<u8>)> = done
        .iter()
        .filter_map(|(path, result)| {
            let (_, content) = contents.iter().find(|(p, _)| p == path)?;
            Some((path.as_str(), content.as_slice(), result.clone()))
        })
        .collect();
    let picks = m.judge.all(&decided);
    let doubtful = picks.iter().filter(|p| p.doubtful()).count();
    if doubtful == 0 {
        return Ok(Some(done));
    }
    let files = contents
        .iter()
        .filter(|(path, _)| picks.iter().any(|p| p.path == *path && p.doubtful()))
        .map(|(path, content)| {
            let mut f = file(path, content);
            f.notes = again(&picks, path);
            f
        });
    let say = format!(
        "{doubtful} of {} picks look wrong: the reason is below each. Pick again; what you pick now \
         stands",
        picks.len()
    );
    let Some(second) = ask(files.collect(), Some(say))? else {
        return Ok(None);
    };
    for (path, result) in second {
        match done.iter_mut().find(|(p, _)| *p == path) {
            Some(d) => d.1 = result,
            None => done.push((path, result)),
        }
    }
    Ok(Some(done))
}

/// Decide the files `open` of the session on the resolve screen, the sides named `ours` and
/// `theirs`, write the files and record the result. A file one side deleted is deleted when it is
/// left empty. The screen shows what the reference trees have at each conflict and, for a release,
/// what each side loses (`picks`).
pub fn decide(
    s: &Session,
    open: &[String],
    ours: &str,
    theirs: &str,
    merging: Option<&Merging>,
) -> Result<Finish> {
    if open.is_empty() {
        return finish(s);
    }
    let read = |f: &String| {
        (
            f.clone(),
            std::fs::read(s.path().join(f)).unwrap_or_default(),
        )
    };
    let contents: Contents = open.iter().map(read).collect();
    let peeks = crate::peek::look(s.path(), &contents, merging.map(|m| m.version));
    let root = s.path().to_path_buf();
    let mut edit = |path: &str, content: &[u8]| -> Result<Vec<u8>> {
        std::fs::write(root.join(path), content).with_context(|| format!("writing {path}"))?;
        // The editor command may carry arguments (`code -w`); it runs through the shell with the
        // file as a positional parameter.
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("{} \"$@\"", crate::config::editor()))
            .arg("toboggan-resolve")
            .arg(path)
            .current_dir(&root)
            .status()
            .context("running the editor")?;
        if !status.success() {
            bail!("the editor exited with {status}");
        }
        Ok(std::fs::read(root.join(path))?)
    };
    let mut ask = |files: Vec<File>, say: Option<String>| {
        let mut app = App::new(files, ours.to_string(), theirs.to_string());
        app.message = say;
        crate::resolve_ui::run(app, &mut edit)
    };
    let Some(resolved) = rounds(&contents, merging, peeks, &mut ask)? else {
        return Ok(Finish::Abandoned);
    };
    for (path, bytes) in resolved {
        let file = s.path().join(&path);
        if bytes.is_empty() && one_sided(s, &path)? {
            let _ = std::fs::remove_file(&file);
        } else {
            std::fs::write(&file, bytes).with_context(|| format!("writing {path}"))?;
        }
    }
    finish(s)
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
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn a_hand_resolution_is_replayed_by_later_stacks_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.email", "t@e"]);
        git(d, &["config", "user.name", "t"]);
        std::fs::write(d.join("f"), "a\nshared line\nz\n").unwrap();
        git(d, &["add", "."]);
        git(d, &["commit", "-qm", "base"]);
        git(d, &["checkout", "-qb", "up"]);
        std::fs::write(d.join("f"), "a\nshared line, upstream fix\nz\n").unwrap();
        git(d, &["commit", "-qam", "upstream fix"]);
        let fix = git(d, &["rev-parse", "HEAD"]);
        git(d, &["checkout", "-q", "main"]);
        std::fs::write(d.join("f"), "a\nshared line, vendor form\nz\n").unwrap();
        git(d, &["commit", "-qam", "vendor"]);
        let base = git(d, &["rev-parse", "HEAD"]);

        let s = start(d, &fix, &base).unwrap();
        assert_eq!(s.files, vec!["f".to_string()]);
        assert!(s.auto.is_none());
        // The markers carry the common ancestor, so the resolve screen can decide the file.
        let marked = std::fs::read(s.path().join("f")).unwrap();
        let screen = crate::resolve_ui::File::new("f".into(), &marked);
        assert!(screen.editor.is_none(), "{:?}", screen.editor);
        assert_eq!(screen.units(), 1);
        // Markers left: refused.
        assert!(matches!(finish(&s).unwrap(), Finish::Unresolved { .. }));
        std::fs::write(
            s.path().join("f"),
            "a\nshared line, vendor form, upstream fix\nz\n",
        )
        .unwrap();
        assert!(matches!(finish(&s).unwrap(), Finish::Recorded { .. }));
        drop(s);

        // Resolving again finds nothing to do by hand: the recorded resolution takes it.
        let again = start(d, &fix, &base).unwrap();
        assert!(again.files.is_empty());
        assert!(
            again
                .auto
                .as_deref()
                .is_some_and(|h| h.contains("recorded")),
            "{:?}",
            again.auto
        );
        drop(again);

        // A later stack on the same base applies the commit with the recorded resolution.
        git(d, &["checkout", "-q", "--detach", &base]);
        let mut stack = Vec::new();
        let step = crate::stack::apply(d, &mut stack, &fix, "upstream fix").unwrap();
        assert_eq!(step, crate::stack::Step::Recorded);
        let f = std::fs::read_to_string(d.join("f")).unwrap();
        assert_eq!(f, "a\nshared line, vendor form, upstream fix\nz\n");

        // Forgotten: the pick conflicts again.
        assert!(matches!(
            forget(d, &fix, &base).unwrap(),
            Finish::Forgotten { .. }
        ));
        git::reset_to(d, &base).unwrap();
        let mut stack = Vec::new();
        let step = crate::stack::apply(d, &mut stack, &fix, "upstream fix").unwrap();
        assert!(
            matches!(step, crate::stack::Step::Conflict { .. }),
            "{step:?}"
        );
    }

    #[test]
    fn a_pick_that_looks_wrong_is_asked_for_once_more_and_then_stands() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        git(repo, &["init", "-q", "-b", "main"]);
        let text = |mid: &str| {
            format!("void start_it(void);\nvoid prepare_it(void);\n{mid}void finish_it(void);\n")
        };
        std::fs::write(repo.join("a.c"), text("")).unwrap();
        git(repo, &["add", "a.c"]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        git(repo, &[&who[..], &["commit", "-q", "-m", "a"]].concat());
        let content = text(
            "<<<<<<< a\nown_code();\nold_code();\n||||||| b\nold_code();\n=======\n\
             if (x) old_code();\n>>>>>>> c\n",
        );
        let merging = Merging {
            version: "5.10.2",
            judge: Judge {
                repo,
                work: "main",
                from: "main",
                release: "main",
                cves: None,
            },
            before: Vec::new(),
        };
        let contents = vec![("a.c".to_string(), content.into_bytes())];
        let theirs = || vec![("a.c".to_string(), text("if (x) old_code();\n").into_bytes())];
        let ours = || {
            vec![(
                "a.c".to_string(),
                text("own_code();\nold_code();\n").into_bytes(),
            )]
        };
        let run = |answers: Vec<Option<Contents>>| {
            let (mut answers, mut said) = (answers.into_iter(), Vec::new());
            let mut ask = |files: Vec<File>, say: Option<String>| {
                said.push((files[0].notes.concat().join("\n"), say));
                Ok(answers.next().expect("asked too often"))
            };
            let done = rounds(&contents, Some(&merging), HashMap::new(), &mut ask).unwrap();
            (done, said)
        };

        let (done, said) = run(vec![Some(theirs()), Some(ours())]);
        assert_eq!(done, Some(ours()));
        assert!(said[0]
            .0
            .contains("A, the tree's lines, is the better pick"));
        assert_eq!(said[0].1, None);
        assert!(said[1].0.starts_with("picked before: B"), "{}", said[1].0);
        assert!(said[1]
            .1
            .as_ref()
            .unwrap()
            .starts_with("1 of 1 picks look wrong"));
        // The same pick a second time is taken as meant.
        assert_eq!(run(vec![Some(theirs()), Some(theirs())]).0, Some(theirs()));
        // A good one is not asked for again, and leaving the screen leaves everything.
        assert_eq!(run(vec![Some(ours())]).1.len(), 1);
        assert_eq!(run(vec![Some(theirs()), None]).0, None);
    }
}
