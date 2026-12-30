// The secure report: what the worker made of each CVE, as `report.txt` for people and `report.json`
// for the browser (`w`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{dir, Item, Outcome, Progress, Verdict, Way, BRANCH};

/// One commit line of the secure report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportEntry {
    pub cve: String,
    pub sha: String,
    pub way: Way,
    pub subject: String,
    /// Why it could not be secured (conflicted files, the build error), for `NOT SECURED`; how it
    /// was applied when not by a clean pick, for `SECURED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl ReportEntry {
    /// The lines of a secured commit, one per CVE.
    pub fn of(o: &Outcome) -> Vec<ReportEntry> {
        let line = |cve: &String| ReportEntry {
            cve: cve.clone(),
            sha: o.item.sha.clone(),
            way: o.item.way,
            subject: o.item.subject.clone(),
            why: Some(o.note.clone()).filter(|n| !n.is_empty()),
        };
        o.item.cves.iter().map(line).collect()
    }
}

/// The secure report: a header line and its sections, in order. Written as `report.txt` for
/// people and `report.json` for the browser, which lists the commits from it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    pub header: String,
    pub sections: Vec<(String, Vec<ReportEntry>)>,
}

impl Report {
    /// The report as text, each commit line prefixed by `prefix(entry)` (the browser passes its
    /// mark column; the file has none).
    pub fn text_with(&self, prefix: impl Fn(&ReportEntry) -> String) -> String {
        let mut text = String::new();
        let _ = writeln!(text, "{}", self.header);
        for (title, entries) in &self.sections {
            let _ = writeln!(text, "\n== {title} ({}) ==", entries.len());
            for e in entries {
                let way = match e.way {
                    Way::Pick => "pick",
                    Way::Revert => "revert",
                };
                let _ = write!(
                    text,
                    "{}  {:<16} {} {way} {}",
                    prefix(e),
                    e.cve,
                    crate::git::short(&e.sha),
                    e.subject
                );
                if let Some(why) = &e.why {
                    let _ = write!(text, "  [{why}]");
                }
                text.push('\n');
            }
        }
        text
    }

    /// Every commit the report names.
    pub fn shas(&self) -> std::collections::BTreeSet<String> {
        self.sections
            .iter()
            .flat_map(|(_, es)| es.iter().map(|e| e.sha.clone()))
            .collect()
    }
}

/// The report for `items` and progress `p`: the CVEs secured, those that could not be, and those
/// not tried yet.
pub fn report(items: &[Item], p: &Progress) -> Report {
    let mut by_cve: BTreeMap<&str, Vec<&Item>> = BTreeMap::new();
    for i in items {
        for c in &i.cves {
            by_cve.entry(c.as_str()).or_default().push(i);
        }
    }
    let verdict = |sha: &str| p.outcomes.iter().find(|o| o.item.sha == sha);
    let entry = |cve: &str, i: &Item, why: Option<String>| ReportEntry {
        cve: cve.to_string(),
        sha: i.sha.clone(),
        way: i.way,
        subject: i.subject.clone(),
        why,
    };
    let (mut ok, mut bad, mut todo) = (Vec::new(), Vec::new(), Vec::new());
    for (cve, its) in &by_cve {
        let outs: Vec<Option<&Outcome>> = its.iter().map(|i| verdict(&i.sha)).collect();
        if let Some(o) = outs
            .iter()
            .flatten()
            .find(|o| matches!(o.verdict, Verdict::Secured | Verdict::Present))
        {
            let how = Some(o.note.clone()).filter(|n| !n.is_empty());
            ok.push(entry(cve, &o.item, how));
        } else if outs.iter().all(Option::is_some) {
            for o in outs.iter().flatten() {
                let why = match o.verdict {
                    Verdict::Conflict => format!("conflict: {}", o.files.join(", ")),
                    _ => format!(
                        "breaks the build: {}",
                        o.excerpt.lines().next().unwrap_or("").trim()
                    ),
                };
                bad.push(entry(cve, &o.item, Some(why)));
            }
        } else {
            todo.push(entry(cve, its[0], None));
        }
    }
    let header = format!(
        "secure: base {}  {} of {} CVEs secured on {BRANCH} ({}); {} could not be; {} not tried yet",
        crate::git::short(&p.base),
        ok.len(),
        by_cve.len(),
        crate::git::short(&p.tip),
        bad.len(),
        todo.len()
    );
    let sections = [
        ("NOT SECURED (hand work)", bad),
        ("SECURED", ok),
        ("NOT TRIED YET", todo),
    ]
    .into_iter()
    .filter(|(_, es)| !es.is_empty())
    .map(|(t, es)| (t.to_string(), es))
    .collect();
    Report { header, sections }
}

/// The report the worker last wrote (`report.json`), if any.
pub fn load_report(repo: &Path) -> Option<Report> {
    let text = std::fs::read_to_string(dir(repo).ok()?.join("report.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Rewrite `report.txt` and `report.json` (see `Report`).
pub(super) fn write_report(repo: &Path, items: &[Item], p: &Progress) -> Result<()> {
    let r = report(items, p);
    let d = dir(repo)?;
    // The file keeps its two-space indent where the browser draws its mark column.
    std::fs::write(d.join("report.txt"), r.text_with(|_| String::new()))?;
    let tmp = d.join("report.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&r)?)?;
    std::fs::rename(&tmp, d.join("report.json"))?;
    Ok(())
}
