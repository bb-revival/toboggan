// What to do about a commit in the tree that introduces a CVE.
//
// The CVE record names a fix for most flaws, often in another stable line than the upstream the list
// shows. Such a fix is worth more than a revert: later code is built on the commit, which is also why
// its revert tends to conflict. The first rule that fits an open CVE gives the advice:
//
//   1. the upstream has the fix: pick it;
//   2. a newer release of the tree's own series has it: take it from there;
//   3. a newer series has it: backport it, from the closest one;
//   4. no fix is published: revert the commit, unless that reopens a CVE the commit fixes or the
//      revert is known to conflict: then it stays.
//
// `Catalog::state` follows the same rules; this file words them.

use crate::catalog::{Catalog, Published, State};
use crate::git::short;

/// The conclusion for one row, and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    pub what: String,
    pub why: String,
}

/// How to get a fix published outside the upstream.
pub fn published(p: &Published) -> String {
    if p.same_series {
        format!("take {} from {}", short(&p.sha), p.version)
    } else {
        format!("backport {} ({})", short(&p.sha), p.version)
    }
}

/// At most three of `items`, and how many more there are.
fn few(items: &[String], sep: &str) -> String {
    let mut s = items[..items.len().min(3)].join(sep);
    if items.len() > 3 {
        s.push_str(&format!(" and {} more", items.len() - 3));
    }
    s
}

fn add(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// The advice for row `idx`: a commit that introduces a CVE still open, in the tree or offered to it.
/// `None` for any other row.
pub fn of(cat: &Catalog, idx: usize) -> Option<Advice> {
    let r = &cat.rows[idx];
    if !r.introduces_cve() || r.irrelevant() {
        return None;
    }
    let mut fixes: Vec<String> = Vec::new();
    let mut without: Vec<String> = Vec::new();
    for c in &r.cve_introduces {
        let Some(f) = cat.cve_facts(c) else { continue };
        if f.is_fixed() {
            continue;
        }
        let live = cat.compiled_fixes(f);
        if let Some(&j) = live.first() {
            add(&mut fixes, format!("pick {}", cat.rows[j].short()));
        } else if !f.fix_available.is_empty() {
            // The fixes touch no compiled file, so the flaw is not built either.
        } else if let Some(p) = &f.elsewhere {
            add(&mut fixes, published(p));
        } else {
            add(&mut without, c.clone());
        }
    }
    if fixes.is_empty() && without.is_empty() {
        return None;
    }
    if !r.present() {
        if fixes.is_empty() {
            return Some(Advice {
                what: "leave it out".into(),
                why: format!("it brings in {}, no fix is published", few(&without, ", ")),
            });
        }
        return Some(Advice {
            what: format!("if picked, also {}", few(&fixes, ", ")),
            why: "it brings in a CVE that is fixed later".into(),
        });
    }
    let reopened = cat.reopened_by_revert(idx);
    let conflict = cat.revert_conflict(&r.sha);
    let against = if !reopened.is_empty() {
        Some(format!("reverting it reopens {}", few(&reopened, ", ")))
    } else {
        conflict.map(|files| format!("reverting it conflicts in {}", few(files, ", ")))
    };
    let advice = match (cat.state(idx), against) {
        (State::CveToRevert, _) => Advice {
            what: "revert it".into(),
            why: format!("no fix is published for {}", few(&without, ", ")),
        },
        (State::CveKeep, against) => Advice {
            what: "leave it as it is".into(),
            why: format!(
                "no fix is published for {}, and {}",
                few(&without, ", "),
                against.unwrap_or_default()
            ),
        },
        (_, against) => Advice {
            what: format!("keep it, and {}", few(&fixes, ", ")),
            why: against.unwrap_or_else(|| "a published fix closes it without a revert".into()),
        },
    };
    Some(advice)
}
