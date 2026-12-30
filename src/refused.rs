// Remembered reverts that do not apply.
//
// The sweep tries picks only, so nothing in the list tells that a commit in the tree cannot be taken
// out. Making a batch finds out, and the answer used to be lost with the report. Each such revert is
// kept with the blob id of every file it touches, taken just before it was tried. It is known to
// conflict wherever those files are the same, whatever the base is called; a change to one of them
// ends it. A later revert that does apply on the same files (a conflict resolution was recorded in
// between) is kept as well and cancels the entry.
//
// Entries are kept, one JSON object per line, in `<git-common-dir>/benos-kernel-tool/refused.jsonl`.

use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::git;
use crate::memo::{blobs, Blobs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    sha: String,
    /// Each file the commit touches and its blob id before the revert (`-` for an absent file).
    files: Blobs,
    /// The files in conflict; empty when the revert applied.
    conflicts: Vec<String>,
}

fn store(repo: &Path) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("refused.jsonl"))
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

/// Record how reverting `sha` on top of `before` went: the files in conflict, none when it applied.
/// A revert that applied is recorded only when an entry of the commit is there to cancel.
pub fn note(repo: &Path, sha: &str, before: &str, conflicts: &[String]) -> Result<()> {
    if conflicts.is_empty() && !entries(repo).iter().any(|e| e.sha == sha) {
        return Ok(());
    }
    let entry = Entry {
        sha: sha.to_string(),
        files: blobs(repo, before, &git::changed_paths(repo, sha)?)?,
        conflicts: conflicts.to_vec(),
    };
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
    f.write_all(format!("{}\n", serde_json::to_string(&entry)?).as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

/// The commits whose revert is known to conflict at `base`, with the files in conflict.
pub fn at(repo: &Path, base: &str) -> HashMap<String, Vec<String>> {
    let known = entries(repo);
    if known.is_empty() {
        return HashMap::new();
    }
    let paths: BTreeSet<&String> = known
        .iter()
        .flat_map(|e| e.files.iter().map(|(p, _)| p))
        .collect();
    let paths: Vec<String> = paths.into_iter().cloned().collect();
    let Ok(now) = blobs(repo, base, &paths) else {
        return HashMap::new();
    };
    let now: HashMap<String, String> = now.into_iter().collect();
    // The newest entry made on the files as they are decides.
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for e in known {
        if e.files.iter().all(|(p, id)| now.get(p) == Some(id)) {
            found.entry(e.sha).or_insert(e.conflicts);
        }
    }
    found.retain(|_, conflicts| !conflicts.is_empty());
    found
}
