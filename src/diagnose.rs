// Build-break diagnosis: why the breaker of a stack does not build, in terms of commits.
//
// The bisection names the commit whose prefix first fails, with the compiler's error. The error
// names a symbol; the commits involved are found from it:
//
//   - The breaker removes the symbol (its diff deletes lines that mention it), yet the tree still
//     uses it. Typical of a revert whose change other code has since built on, and of vendor code
//     that arrived in a squash: no `Fixes:` link or provenance line records that dependency. Each
//     remaining use is listed with the tree commit that brought its line, found below the breaker
//     (`git log -G` on the exact line), so the dependent is named even when it is a 7000-file
//     patchback.
//   - The breaker uses the symbol and nothing provides it: a missing prerequisite. The upstream
//     range (`BKT_UPSTREAM`) is searched for the oldest commit above the stack that adds a line
//     mentioning it, in the error's directory and `include/`.
//
// For a revert, the upstream range and the tree are also searched for commits whose `Fixes:`
// trailer names the reverted commit (or the mainline commit it records): fixing forward with one
// of those keeps the change and repairs it, which is often cheaper than unwinding what was built
// on it.
//
// Every finding is a lead for a person to check, not a decision; nothing is applied or dropped
// here.

use std::path::Path;

use crate::annotate;
use crate::git;

/// How many uses, prerequisites or fixes are listed per finding.
const LIMIT: usize = 5;

/// A diagnostic the compiler or linker printed, reduced to what the search needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Tree-relative file, when the diagnostic names one (a linker error does not).
    pub file: Option<String>,
    pub symbol: String,
}

/// Characters of a C identifier.
fn ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The first quoted C identifier after `from` in `line`: `'x'`, `"x"` or `` `x' ``.
fn quoted_ident(line: &str) -> Option<String> {
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !matches!(c, '\'' | '"' | '`') {
            continue;
        }
        let rest = &line[i + c.len_utf8()..];
        let end = rest.find(['\'', '"']).unwrap_or(rest.len());
        let cand = &rest[..end];
        if !cand.is_empty()
            && cand.chars().all(ident_char)
            && !cand.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Some(cand.to_string());
        }
    }
    None
}

/// The tree-relative path of a diagnostic's file: everything up to a job tree's `worktree/` is
/// dropped, as is a leading `./`.
fn relative(path: &str) -> String {
    let p = path
        .rsplit_once("/worktree/")
        .map_or(path, |(_, rest)| rest);
    p.trim_start_matches("./").to_string()
}

/// Parse the error lines of a build log excerpt. Recognised: `file:line:col: error: ... 'sym'`
/// (implicit declaration, undeclared identifier, unknown type, no member, conflicting types),
/// `undefined reference to `sym'`, and modpost's `"sym" [...] undefined!`. At most three distinct
/// symbols, in order.
pub fn parse(excerpt: &str) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::new();
    for line in ascii_quotes(excerpt).lines() {
        let lower = line.to_lowercase();
        let found = if let Some(pos) = line.find(": error: ") {
            let file = line[..pos].split(':').next().map(relative);
            quoted_ident(&line[pos..]).map(|symbol| Diagnostic { file, symbol })
        } else if lower.contains("undefined reference to") || lower.contains("undefined!") {
            quoted_ident(line).map(|symbol| Diagnostic { file: None, symbol })
        } else {
            None
        };
        if let Some(d) = found {
            if !out.iter().any(|o| o.symbol == d.symbol) {
                out.push(d);
            }
        }
        if out.len() == 3 {
            break;
        }
    }
    out
}

/// `text` with the typographic quotes GCC prints in a UTF-8 locale replaced by ASCII ones.
fn ascii_quotes(text: &str) -> String {
    text.replace(['\u{2018}', '\u{2019}'], "'")
}

/// C keywords and type words that a quoted span of an error can hold beside the name it is about.
const NOT_NAMES: &[&str] = &[
    "struct", "union", "enum", "const", "volatile", "static", "inline", "extern", "void", "char",
    "short", "int", "long", "signed", "unsigned", "float", "double", "sizeof", "return",
];

/// Every name the error lines of `excerpt` are about: the quoted identifier `parse` would take, or,
/// for a line that quotes none on its own (`incomplete type 'struct foo'`), each identifier within
/// its quotes. Each once, in order.
pub fn names(excerpt: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: &str| {
        if !out.iter().any(|o| o == s) {
            out.push(s.to_string());
        }
    };
    for line in ascii_quotes(excerpt).lines() {
        let lower = line.to_lowercase();
        let text = match line.find("error: ") {
            Some(pos) => &line[pos..],
            None if lower.contains("undefined") => line,
            None => continue,
        };
        let is_name = |s: &str| {
            !NOT_NAMES.contains(&s) && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        };
        match quoted_ident(text).filter(|s| is_name(s)) {
            Some(s) => add(&s),
            None => text
                .split('\'')
                .skip(1)
                .step_by(2)
                .filter(|span| !span.contains(['/', '.']))
                .flat_map(|span| span.split(|c| !ident_char(c)))
                .filter(|s| is_name(s))
                .for_each(&mut add),
        }
    }
    out
}

/// The names the error lines of `excerpt` report as defined a second time, each once.
pub fn defined_twice(excerpt: &str) -> Vec<String> {
    let twice = |l: &str| {
        let l = l.to_lowercase();
        [
            "redefinition of",
            "redeclaration of",
            "redeclares",
            "redeclared",
            "duplicate member",
            "duplicate symbol",
            "multiple definition of",
        ]
        .iter()
        .any(|w| l.contains(w))
    };
    let lines: Vec<&str> = excerpt.lines().filter(|l| twice(l)).collect();
    names(&lines.join("\n"))
}

/// The header files `excerpt` reports as not found, as the `#include` names them.
pub fn missing_headers(excerpt: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in ascii_quotes(excerpt).lines() {
        if !line.contains("file not found") && !line.contains("No such file or directory") {
            continue;
        }
        let found = line
            .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ':' | '<' | '>'))
            .rfind(|w| w.ends_with(".h"));
        if let Some(h) = found {
            if !out.iter().any(|o| o == h) {
                out.push(h.to_string());
            }
        }
    }
    out
}

/// `sym` as an extended regular expression matching it as a whole identifier.
pub fn word_regex(sym: &str) -> String {
    format!("(^|[^A-Za-z0-9_]){sym}([^A-Za-z0-9_]|$)")
}

/// Whether `line` mentions `sym` as a whole identifier.
fn mentions(line: &str, sym: &str) -> bool {
    line.match_indices(sym).any(|(i, _)| {
        let before = line[..i].chars().next_back().is_none_or(|c| !ident_char(c));
        let after = line[i + sym.len()..]
            .chars()
            .next()
            .is_none_or(|c| !ident_char(c));
        before && after
    })
}

/// `short subject` of a commit.
fn describe(wt: &Path, sha: &str) -> String {
    git::git_out(wt, &["log", "-n1", "--format=%h %s", sha])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| git::short(sha).to_string())
}

/// Lines `sha`'s diff removes that mention `sym`.
fn removes(wt: &Path, sha: &str, sym: &str) -> bool {
    changes(wt, sha, '-', sym)
}

/// Whether the diff of `sha` has a line with `sign` (`+` or `-`) mentioning `sym`.
fn changes(wt: &Path, sha: &str, sign: char, sym: &str) -> bool {
    let header = sign.to_string().repeat(3);
    git::git_out(
        wt,
        &["show", "--format=", "--no-color", "--no-ext-diff", sha],
    )
    .map(|d| {
        d.lines()
            .any(|l| l.starts_with(sign) && !l.starts_with(&header) && mentions(&l[1..], sym))
    })
    .unwrap_or(false)
}

/// Lines in the work tree that still mention `sym`: (file, line number, text), at most `LIMIT`.
fn uses(wt: &Path, sym: &str) -> Vec<(String, String, String)> {
    let out = git::run(wt, &["grep", "-n", "-w", "-F", "-I", "-e", sym]).ok();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    text.unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, ':');
            Some((
                it.next()?.to_string(),
                it.next()?.to_string(),
                it.next()?.trim().to_string(),
            ))
        })
        .take(LIMIT)
        .collect()
}

/// The oldest commit in `range` (with pathspecs `paths`) whose diff adds or removes a line that
/// mentions `sym`.
fn first_mention(wt: &Path, range: &str, sym: &str, paths: &[&str]) -> Option<String> {
    let re = format!("-G{}", word_regex(sym));
    let mut args = vec![
        "log",
        "--no-merges",
        "--reverse",
        "--format=%H",
        &re,
        range,
        "--",
    ];
    args.extend_from_slice(paths);
    let out = git::run(wt, &args).ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().map(str::to_string)
}

/// Commits in `range` whose message carries a `Fixes:` trailer naming one of `targets`
/// (12-character prefixes compared, as `Fixes:` abbreviates), at most `LIMIT`.
fn fixes_of(wt: &Path, range: &str, targets: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for t in targets {
        let short: String = t.chars().take(12).collect();
        let grep = format!("--grep=^Fixes: {short}");
        let Ok(o) = git::run(
            wt,
            &["log", "--no-merges", "-i", "--format=%H", &grep, range],
        ) else {
            continue;
        };
        for sha in String::from_utf8_lossy(&o.stdout).lines() {
            if !out.iter().any(|s: &String| s == sha) {
                out.push(sha.to_string());
            }
        }
    }
    out.truncate(LIMIT);
    out
}

/// The diagnosis of the breaker on top of the work tree `wt` (HEAD is the breaker's commit in the
/// stack), from the error `excerpt`. `upstream` is the candidate range's tip, when
/// known. Lines for a report; empty when nothing was found.
pub fn diagnose(wt: &Path, excerpt: &str, upstream: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let head = match git::worktree_head(wt) {
        Ok(h) => h,
        Err(_) => return out,
    };
    let below = format!("{head}^");
    let twice = defined_twice(excerpt);
    // Symbols the breaker removes that something still uses.
    let mut missed: Vec<String> = Vec::new();
    for d in parse(excerpt) {
        let sym = &d.symbol;
        if twice.contains(sym) {
            let by = d
                .file
                .as_deref()
                .and_then(|f| {
                    let had = git::git_out(wt, &["show", &format!("{below}:{f}")]).ok()?;
                    let line = had.lines().find(|l| mentions(l, sym))?.trim().to_string();
                    crate::verdict::last_changed_at(wt, &below, f, &line)
                })
                .map(|s| format!(", from {}", describe(wt, &s)))
                .unwrap_or_default();
            out.push(format!(
                "defines {sym} a second time: the tree has it already{by}"
            ));
            continue;
        }
        if removes(wt, &head, sym) {
            let found = uses(wt, sym);
            if found.is_empty() {
                continue;
            }
            missed.push(sym.clone());
            out.push(format!(
                "removes {sym}, still used in {} place(s):",
                found.len()
            ));
            for (file, line, text) in found {
                let by = crate::verdict::last_changed_at(wt, &below, &file, &text)
                    .map(|s| format!("  (from {})", describe(wt, &s)))
                    .unwrap_or_default();
                out.push(format!("  {file}:{line}{by}"));
            }
        } else if let Some(up) = upstream {
            let dir = d
                .file
                .as_deref()
                .and_then(|f| f.rsplit_once('/').map(|(dir, _)| format!("{dir}/")));
            let mut paths: Vec<&str> = vec!["include/"];
            if let Some(dir) = dir.as_deref() {
                paths.push(dir);
            }
            let range = format!("{head}..{up}");
            match first_mention(wt, &range, sym, &paths) {
                Some(p) => out.push(format!(
                    "uses {sym}, not provided here; upstream introduces it in {} \
                     (likely prerequisite)",
                    describe(wt, &p)
                )),
                None => out.push(format!(
                    "uses {sym}, not provided here or in the upstream range"
                )),
            }
        } else {
            out.push(format!("uses {sym}, which nothing here provides"));
        }
    }
    // Fixing forward instead of reverting.
    let msg = git::message(wt, &head).unwrap_or_default();
    if let Some((reverted, git::Direction::Revert)) = crate::pending::provenance(&msg) {
        let mut targets = vec![reverted.clone()];
        if let Ok(m) = git::message(wt, &reverted) {
            targets.extend(annotate::from_message(&m).upstream_shas);
        }
        if let Some(up) = upstream {
            let range = format!("{head}..{up}");
            // One the tree carries already is named below, as the copy it is there.
            let fixes: Vec<String> = fixes_of(wt, &range, &targets)
                .into_iter()
                .filter(|f| crate::survey::tree_copy(wt, &below, f).is_none())
                .collect();
            if !fixes.is_empty() {
                out.push("fix forward instead: upstream repairs the reverted commit in".into());
                for f in fixes {
                    out.push(format!("  {}", describe(wt, &f)));
                }
            }
        }
        let carried = fixes_of(wt, &below, &targets);
        // Taking the fixes out as well helps only when one of them brought in a use that is left.
        let helps = missed.is_empty()
            || carried
                .iter()
                .any(|f| missed.iter().any(|sym| changes(wt, f, '+', sym)));
        if !carried.is_empty() {
            out.push(if helps {
                "the tree carries fixes of the reverted commit; revert them with it (r on each):"
                    .into()
            } else {
                "do not revert this commit: the use that is left is part of the tree's own code, \
                 not of a commit that can be reverted with it. The tree carries its fixes:"
                    .into()
            });
            for f in carried {
                out.push(format!("  {}", describe(wt, &f)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compiler_linker_and_modpost_errors() {
        let ex = "/x/.git/benos-kernel-tool/squish/s/worktree/drivers/spi/spi.c:715:2: error: \
                  implicit declaration of function 'spi_cleanup' [-Werror]\n\
                  drivers/a.c:1:2: error: use of undeclared identifier 'FOO_BAR'\n\
                  ld.lld: error: undefined symbol: baz\n\
                  aarch64-linux-gnu-ld: x.o: undefined reference to `qux'\n\
                  ERROR: modpost: \"spi_cleanup\" [drivers/x.ko] undefined!";
        let d = parse(ex);
        assert_eq!(d[0].file.as_deref(), Some("drivers/spi/spi.c"));
        assert_eq!(d[0].symbol, "spi_cleanup");
        assert_eq!(d[1].symbol, "FOO_BAR");
        assert_eq!(d[2].symbol, "qux");
        assert_eq!(d.len(), 3);
    }

    #[test]
    fn names_what_an_error_is_about() {
        let ex = "a.c:4:24: error: 'struct foo' has no member named 'bar'\n\
                  a.c:5:1: error: no member named 'baz' in 'struct foo'\n\
                  a.c:6:1: error: variable has incomplete type 'const struct qux'\n\
                  a.c:7:1: error: \u{2018}lone\u{2019} undeclared (first use in this function)\n\
                  a.c:8:1: note: 'other' declared here\n\
                  a.c:9:10: fatal error: 'linux/new.h' file not found\n\
                  a.c:9:10: fatal error: linux/gcc.h: No such file or directory";
        assert_eq!(names(ex), ["bar", "baz", "qux", "lone"]);
        assert_eq!(missing_headers(ex), ["linux/new.h", "linux/gcc.h"]);
        assert_eq!(parse(ex)[2].symbol, "lone");
    }

    #[test]
    fn mentions_whole_identifiers_only() {
        assert!(mentions("\tspi_cleanup(spi);", "spi_cleanup"));
        assert!(!mentions("spi_cleanup_all(x);", "spi_cleanup"));
        assert!(!mentions("my_spi_cleanup(x);", "spi_cleanup"));
    }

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
    fn a_revert_names_the_vendor_commit_that_still_uses_what_it_removes() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.email", "t@e"]);
        git(d, &["config", "user.name", "t"]);
        // Padding keeps the vendor addition out of the reverted hunk's context.
        let pad: String = (0..10).map(|i| format!("int pad{i};\n")).collect();
        let write = |top: &str, bottom: &str| {
            std::fs::write(d.join("spi.c"), format!("{top}{pad}{bottom}")).unwrap();
        };
        write("void release(void) {}\n", "");
        git(d, &["add", "."]);
        git(d, &["commit", "-qm", "base"]);
        let top = "static void spi_cleanup(void) {}\nvoid release(void) { spi_cleanup(); }\n";
        write(top, "");
        git(
            d,
            &["commit", "-qam", "spi: Fix spi device unregister flow"],
        );
        let fix = git(d, &["rev-parse", "HEAD"]);
        write(top, "void vendor(void) {\n\tspi_cleanup();\n}\n");
        git(d, &["commit", "-qam", "[ALPS0001] patchback"]);
        let msg = format!("Revert \"spi: Fix\"\n\nThis reverts commit {fix}.");
        git(d, &["revert", "--no-commit", &fix]);
        git(d, &["commit", "-qm", &msg]);
        let revert = git(d, &["rev-parse", "HEAD"]);
        let excerpt = "spi.c:13:2: error: implicit declaration of function 'spi_cleanup'";
        let lines = diagnose(d, excerpt, None);
        assert!(
            lines[0].starts_with("removes spi_cleanup, still used in 1"),
            "{lines:?}"
        );
        assert!(
            lines[1].contains("spi.c:13") && lines[1].contains("patchback"),
            "{lines:?}"
        );

        // An upstream branch repairs the reverted commit: offered as the fix forward.
        git(d, &["branch", "up", &fix]);
        git(d, &["checkout", "-q", "up"]);
        std::fs::write(d.join("other.c"), "int repaired;\n").unwrap();
        git(d, &["add", "."]);
        let short: String = fix.chars().take(12).collect();
        let body = format!("Fixes: {short} (\"spi: Fix spi device unregister flow\")");
        git(d, &["commit", "-qm", "spi: repair unregister", "-m", &body]);
        git(d, &["checkout", "-q", &revert]);
        let lines = diagnose(d, excerpt, Some("up"));
        let at = lines
            .iter()
            .position(|l| l.starts_with("fix forward"))
            .expect("fix forward");
        assert!(
            lines[at + 1].contains("spi: repair unregister"),
            "{lines:?}"
        );

        // The tree carries a fix that did not bring in the vendor's use: reverting it as well
        // would not help, and the diagnosis does not advise it.
        git(d, &["checkout", "-q", "main"]);
        git(d, &["reset", "-q", "--hard", &format!("{revert}^")]);
        git(d, &["cherry-pick", "up"]);
        git(d, &["revert", "--no-commit", &fix]);
        git(d, &["commit", "-qm", &msg]);
        let lines = diagnose(d, excerpt, Some("up")).join("\n");
        assert!(lines.contains("do not revert this commit"), "{lines}");
        assert!(lines.contains("spi: repair unregister"), "{lines}");
        assert!(!lines.contains("r on each"), "{lines}");
    }
}
