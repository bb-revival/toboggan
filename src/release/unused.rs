// Drivers the build has and the device does not (docs/verbs.md, Point release, T22).
//
// A kernel for one phone still builds the drivers of its sister chips. One of them never runs when
// no device tree of the build describes its device, and no other code makes that device or calls
// into the driver, or only drivers that never run do. All of that is read from the tree's text,
// and whatever cannot be read for certain counts as in use.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use anyhow::Result;

use crate::git;

/// Code that runs, or a device that is bound, without a device tree node.
const OTHER_WAYS: [&str; 14] = [
    "initcall(",
    "initcall_sync(",
    "module_init(",
    "module_exit(",
    "_DECLARE(",
    "early_param(",
    "__setup(",
    "id_table",
    "acpi_match_table",
    "KBUILD_MODNAME",
    "platform_device_register",
    "platform_device_alloc",
    "usb_driver",
    "pci_driver",
];

pub(super) struct Unused<'a> {
    repo: &'a Path,
    work: &'a str,
    compiled: Option<&'a HashSet<String>>,
    /// The device trees of the last build, one after the other.
    described: OnceLock<String>,
    seen: Mutex<HashMap<String, bool>>,
}

/// What other files can know a driver by.
#[derive(Default)]
struct Known {
    /// Its device's name, and the macro that stands for it.
    names: Vec<String>,
    functions: Vec<String>,
}

impl<'a> Unused<'a> {
    pub fn new(repo: &'a Path, work: &'a str, compiled: Option<&'a HashSet<String>>) -> Self {
        Unused {
            repo,
            work,
            compiled,
            described: OnceLock::new(),
            seen: Mutex::default(),
        }
    }

    fn read(&self, path: &str) -> Result<String> {
        let out = git::run(
            self.repo,
            &["cat-file", "blob", &format!("{}:{path}", self.work)],
        )?;
        anyhow::ensure!(out.status.success(), "{path} cannot be read");
        Ok(code(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Whether `path` is a driver of the last build whose device no device tree of that build has.
    pub fn is(&self, path: &str) -> bool {
        if !path.ends_with(".c") {
            return false;
        }
        if let Some(known) = self.seen.lock().expect("not poisoned").get(path) {
            return *known;
        }
        let is = self.look(path).unwrap_or(false);
        let mut seen = self.seen.lock().expect("not poisoned");
        seen.insert(path.to_string(), is);
        is
    }

    fn look(&self, path: &str) -> Result<bool> {
        let Some(compiled) = self.compiled else {
            return Ok(false);
        };
        let described = self.described.get_or_init(|| {
            let tree = |p: &&String| p.ends_with(".dts") || p.ends_with(".dtsi");
            let all: Result<Vec<String>> =
                compiled.iter().filter(tree).map(|p| self.read(p)).collect();
            // One that cannot be read may describe anything.
            all.map(|a| a.concat()).unwrap_or_default()
        });
        if described.is_empty() {
            return Ok(false);
        }
        let mut seen: HashSet<String> = HashSet::from([path.to_string()]);
        let mut level = vec![path.to_string()];
        while !level.is_empty() {
            let mut all = Known::default();
            for p in &level {
                let Some(known) = driver(&self.read(p)?, described) else {
                    return Ok(false);
                };
                all.names.extend(known.names);
                all.functions.extend(known.functions);
            }
            level = Vec::new();
            for (file, line, text) in self.grep(&all)? {
                if seen.contains(&file) || !compiled.contains(&file) {
                    continue;
                }
                let has = |n: &String| words(&text).any(|w| w == n) || text.contains(&quoted(n));
                let name = all.names.iter().any(has);
                if file.ends_with(".h") {
                    // The name's macro, or a declaration.
                    if name && !text.trim_start().starts_with("#define") {
                        return Ok(false);
                    }
                    continue;
                }
                let called = all.functions.iter().any(has);
                if name && !called && chip_absent(&self.read(&file)?, line, described, 0) {
                    continue;
                }
                seen.insert(file.clone());
                level.push(file);
            }
        }
        Ok(true)
    }

    /// Where the names stand in the tree: file, line from 0, and its text.
    fn grep(&self, known: &Known) -> Result<Vec<(String, usize, String)>> {
        let mut args = vec!["grep", "-nwF"];
        for n in known.names.iter().chain(&known.functions) {
            args.extend(["-e", n]);
        }
        args.extend([self.work, "--", "*.c", "*.h", "*.S"]);
        let out = git::run(self.repo, &args)?;
        // 1 is no hit.
        anyhow::ensure!(
            out.status.code().is_some_and(|c| c < 2),
            "git grep did not run"
        );
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let hit = |l: &str| {
            let rest = l.strip_prefix(self.work)?.strip_prefix(':')?;
            let mut part = rest.splitn(3, ':');
            let (file, line) = (part.next()?, part.next()?.parse::<usize>().ok()?);
            Some((file.to_string(), line - 1, part.next()?.to_string()))
        };
        let hits: Vec<_> = text.lines().filter_map(hit).collect();
        anyhow::ensure!(hits.len() == text.lines().count(), "git grep wrote more");
        Ok(hits)
    }
}

fn quoted(s: &str) -> String {
    format!("\"{s}\"")
}

fn words(l: &str) -> impl Iterator<Item = &str> {
    l.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
}

/// `text` without its comments, on the same lines.
fn code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut string = false;
    while let Some(c) = rest.chars().next() {
        if !string && rest.starts_with("/*") {
            let end = rest.find("*/").map_or(rest.len(), |e| e + 2);
            out.extend(rest[..end].chars().filter(|c| *c == '\n'));
            rest = &rest[end..];
            continue;
        }
        if !string && rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        }
        let len = match c {
            '\\' if string => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            _ => c.len_utf8(),
        };
        if c == '"' || c == '\n' {
            string = c == '"' && !string;
        }
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

/// A variable of a file with its value in braces.
struct Table<'t> {
    head: &'t str,
    name: &'t str,
    lines: RangeInclusive<usize>,
}

fn tables<'t>(all: &[&'t str]) -> Vec<Table<'t>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let l = all[i];
        i += 1;
        let Some((head, value)) = l.split_once('=') else {
            continue;
        };
        let next = all.get(i).is_some_and(|n| n.starts_with('{'));
        let opens = value.trim_start().starts_with('{') || value.trim().is_empty() && next;
        if !l.starts_with(|c: char| c.is_ascii_alphabetic()) || !opens {
            continue;
        }
        let before = head.split('[').next().unwrap_or(head);
        // An attribute can follow the name; the table is then found by no one, and counts as used.
        let Some(name) = words(before).last() else {
            continue;
        };
        let start = i - 1;
        if !value.contains("};") {
            while i < all.len() && !all[i].starts_with('}') {
                i += 1;
            }
        }
        out.push(Table {
            head,
            name,
            lines: start..=i.min(all.len() - 1),
        });
    }
    out
}

/// The values given to `field` in `text`: quoted ones without their quotes. `None` when one is
/// something else than a string or a macro.
fn values(text: &str, field: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in text.split(field).skip(1) {
        let Some(v) = part.trim_start().strip_prefix('=') else {
            continue;
        };
        let v = v.trim_start();
        out.push(match v.strip_prefix('"') {
            Some(s) => s.split('"').next()?.to_string(),
            None => {
                let name: String = v.chars().take_while(|c| !" ,\n\t}".contains(*c)).collect();
                let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
                if name.is_empty() || !name.chars().all(plain) {
                    return None;
                }
                name
            }
        });
    }
    Some(out)
}

/// The devices `text` names, all by a string.
fn devices(text: &str) -> Option<Vec<String>> {
    let all = values(text, ".compatible")?;
    let strings = |v: &String| text.contains(&quoted(v));
    (!all.is_empty() && all.iter().all(strings)).then_some(all)
}

/// What a driver can be known by, when it is bound to device tree nodes alone and `described` has
/// none of them. `None` for anything else.
fn driver(text: &str, described: &str) -> Option<Known> {
    let has = |s: &str| text.contains(s);
    let binds = text.lines().any(|l| {
        l.starts_with("module_") && l.contains("_driver(") || l.starts_with("builtin_platform_dr")
    });
    let tables_of = text.matches("MODULE_DEVICE_TABLE(").count();
    if !binds
        || !has(".of_match_table")
        || OTHER_WAYS.iter().any(|w| has(w))
        || tables_of != text.matches("MODULE_DEVICE_TABLE(of,").count()
        || devices(text)?
            .iter()
            .any(|d| described.contains(&quoted(d)))
    {
        return None;
    }
    let mut known = Known::default();
    let all: Vec<&str> = text.lines().collect();
    for t in tables(&all) {
        if t.head.contains("_driver ") {
            let body = all[t.lines.clone()].join("\n");
            known.names.extend(values(&body, ".name")?);
        }
        if !words(t.head).any(|w| w == "static") {
            known.functions.push(t.name.to_string());
        }
    }
    // A macro's value is a name too.
    for l in text.lines() {
        let mut w = l.split_whitespace();
        if w.next() == Some("#define")
            && w.next().is_some_and(|m| known.names.iter().any(|n| n == m))
        {
            known.names.push(l.split('"').nth(1)?.to_string());
        }
    }
    if known.names.is_empty() {
        return None;
    }
    for l in text.lines() {
        let own = l.starts_with(|c: char| c.is_ascii_alphabetic());
        let aside = ["static", "EXPORT_", "MODULE_", "module_", "builtin_"];
        if !own || aside.iter().any(|a| l.starts_with(a)) || l.trim_end().ends_with(';') {
            continue;
        }
        if let Some((head, _)) = l.split_once('(') {
            // A macro in capitals writes definitions; it is no function of the driver.
            let name = words(head).last();
            let name = name.filter(|n| n.contains(|c: char| c.is_ascii_lowercase()));
            known.functions.extend(name.map(String::from));
        }
    }
    Some(known)
}

/// Whether the entry at `line` of a file is part of a list that only a device missing from
/// `described` leads to, as the parts of a chip in the driver of the chip.
fn chip_absent(text: &str, line: usize, described: &str, depth: usize) -> bool {
    let all: Vec<&str> = text.lines().collect();
    let tables = tables(&all);
    let Some(t) = tables.iter().find(|t| t.lines.contains(&line)) else {
        return false;
    };
    if t.head.contains("of_device_id") {
        let from = (0..=line).rev().find(|i| all[*i].contains('{'));
        let to = (line..all.len()).find(|i| all[*i].contains('}'));
        let (Some(from), Some(to)) = (from, to) else {
            return false;
        };
        let entry = devices(&all[from..=to].join("\n"));
        return entry.is_some_and(|d| !d.iter().any(|d| described.contains(&quoted(d))));
    }
    if depth > 4 || !words(t.head).any(|w| w == "static") {
        return false;
    }
    let uses = |i: &usize| !t.lines.contains(i) && words(all[*i]).any(|w| w == t.name);
    (0..all.len())
        .filter(uses)
        .all(|i| chip_absent(text, i, described, depth + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOUND: &str = "#define SOUND_NAME \"chip-sound\"\n\
        int chip_set_ops(struct ops *o)\n{\n\treturn 0;\n}\n\
        static const struct of_device_id ids[] = {\n\
        \t{ .compatible = \"v,chip-sound\", },\n\t{}\n};\n\
        MODULE_DEVICE_TABLE(of, ids);\n\
        static struct platform_driver chip_driver = {\n\t.driver = {\n\t\t.name = SOUND_NAME,\n\
        \t\t.of_match_table = ids,\n\t},\n};\nmodule_platform_driver(chip_driver)\n";
    const CHIP: &str =
        "static const struct mfd_cell parts[] = {\n\t{\n\t\t.name = \"chip-sound\",\n\
        \t\t.of_compatible = \"v,chip-sound\",\n\t}\n};\n\
        static const struct data core = {\n\t.cells = parts,\n\t.n = ARRAY_SIZE(parts),\n};\n\
        static const struct of_device_id ids[] = {\n\t{\n\t\t.compatible = \"v,chip\",\n\
        \t\t.data = &core,\n\t}, {\n\t\t.compatible = \"v,other\",\n\t}\n};\n";

    #[test]
    fn a_driver_is_known_by_its_name_and_its_functions() {
        let known = driver(SOUND, "compatible = \"v,other\";").unwrap();
        assert_eq!(known.names, ["SOUND_NAME", "chip-sound"]);
        assert_eq!(known.functions, ["chip_set_ops"]);
        assert!(driver(SOUND, "compatible = \"v,chip-sound\";").is_none());
        // Bound or run some other way as well.
        for more in ["module_init(x);\n", "MODULE_DEVICE_TABLE(i2c, y);\n"] {
            assert!(driver(&format!("{SOUND}{more}"), "").is_none(), "{more}");
        }
    }

    #[test]
    fn a_part_of_a_chip_is_absent_with_the_chip() {
        assert!(chip_absent(CHIP, 2, "\"v,other\"", 0));
        assert!(!chip_absent(CHIP, 2, "\"v,chip\"", 0));
        let used = format!("{CHIP}static int probe(void)\n{{\n\treturn add(parts);\n}}\n");
        assert!(!chip_absent(&used, 2, "\"v,other\"", 0));
    }

    #[test]
    fn comments_go_and_lines_stay() {
        let text = "a /* b\n c */ d\n// e \"\n\"/* no */ \\\" //\" f\n";
        assert_eq!(code(text), "a \n d\n\n\"/* no */ \\\" //\" f\n");
    }
}
