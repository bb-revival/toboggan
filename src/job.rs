// The end of a job: what a command started as a background or browser job does once its work is
// done, so that nothing depends on whoever started it still running.
//
// The starter sends the command's output to a file and names that file in `BKT_JOB_LOG`. The
// command registers what it is (`begin`); its `finished` event (`events::finish`) then settles the
// job first (`settle`): the output is kept as the job's report, in the fixed place of its kind and
// in the archive, and a marker that stood for "not completed" is removed. A command run by hand has
// no `BKT_JOB_LOG`, and nothing here applies to it.
//
// A job that dies without a `finished` event (a kill -9, a panic) settles nothing; the browser
// keeps the report in its place when it is there to see it (`keep`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::events::Outcome;

/// A command running as a job.
pub struct Job {
    pub repo: PathBuf,
    /// `integrate`, `squish` or `sweep` (the archive's kinds).
    pub kind: &'static str,
    /// The fixed file the newest report of this kind is written to, beside the archive.
    pub report: PathBuf,
    /// A file removed once the job completed; kept when it was stopped, refused or failed.
    pub marker: Option<PathBuf>,
}

static JOB: Mutex<Option<(Job, PathBuf)>> = Mutex::new(None);

/// Register `job` when this command was started as one (`BKT_JOB_LOG`).
pub fn begin(job: Job) {
    let Some(log) = crate::config::get(crate::config::key::JOB_LOG) else {
        return;
    };
    if let Ok(mut j) = JOB.lock() {
        *j = Some((job, PathBuf::from(log)));
    }
}

/// Settle the registered job, if any: keep its report and remove its marker. Returns the archived
/// report.
pub fn settle(outcome: Outcome, summary: &str) -> Option<PathBuf> {
    let (job, log) = JOB.lock().ok()?.take()?;
    let _ = std::io::stdout().flush();
    let bytes = std::fs::read(&log).unwrap_or_default();
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if outcome == Outcome::Failed {
        // `main` prints the error only after this.
        text.push_str(&format!("Error: {summary}\n"));
    }
    let kept = keep(&job.repo, job.kind, &job.report, summary, &text);
    if matches!(outcome, Outcome::Ok | Outcome::Nothing) {
        if let Some(m) = &job.marker {
            let _ = std::fs::remove_file(m);
        }
    }
    kept
}

/// Keep `text` as a report of `kind`: in `report`, the fixed file of its kind, and in the archive
/// (`archive::keep`), whose path is returned.
pub fn keep(repo: &Path, kind: &str, report: &Path, summary: &str, text: &str) -> Option<PathBuf> {
    let _ = std::fs::write(report, text);
    crate::archive::keep(repo, kind, summary, text).ok()
}
