// What to insert where the release only adds a line (docs/verbs.md, Point release, T23).
//
// A conflict shows the release's lines with the old ones around them, and git puts it where the
// next lines happen to match. When the tree has rewritten those old lines, only what the release
// added counts. A call that lets go of something belongs after the last use of it, which the
// tree's own text tells. The result is where the insertion on the resolve screen starts, not a
// decision.

use crate::conflict::{self, Block, Part};
use crate::settle::telling;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addition {
    /// Lines of side B that were there before the release, counted from 0.
    pub old: Vec<usize>,
    /// The line of the tree's file to insert before, counted from 0, and the variable whose last
    /// use is above it.
    pub after: Option<(usize, String)>,
}

fn text(l: &[u8]) -> String {
    String::from_utf8_lossy(l).trim().to_string()
}

fn has_word(l: &str, name: &str) -> bool {
    l.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == name)
}

/// The variable a line like `of_node_put(np);` lets go of.
fn let_go(line: &str) -> Option<String> {
    let (call, rest) = line.strip_suffix(");")?.split_once('(')?;
    let ends = |w: &&str| ["put", "free", "kfree", "kvfree", "vfree", "destroy"].contains(w);
    let plain = |s: &str| s.chars().all(|c| c.is_alphanumeric() || c == '_') && !s.is_empty();
    let name = rest.rsplit(',').next()?.trim().trim_start_matches('&');
    (plain(call) && call.split('_').any(|w| ends(&w)) && plain(name) && !rest.contains('('))
        .then(|| name.to_string())
}

/// The line after the statement with the last use of `name` in the function around line `at` of
/// `file`, at the level of the function's body.
fn after_last_use(file: &[&[u8]], at: usize, name: &str) -> Option<usize> {
    let opens = |l: &&[u8]| l.starts_with(b"{");
    let start = file.get(..at)?.iter().rposition(|l| opens(l))?;
    let end = at + file[at..].iter().position(|l| l.starts_with(b"}"))?;
    if file[start..at].iter().any(|l| l.starts_with(b"}")) {
        return None;
    }
    let last = (start + 1..end).rfind(|i| has_word(&text(file[*i]), name))?;
    let mut depth = 0i32;
    for (i, l) in file.iter().enumerate().take(end).skip(start + 1) {
        let l = text(l);
        if i == last && l.starts_with("return") {
            return None;
        }
        depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
        let next = file.get(i + 1).map(|l| text(l)).unwrap_or_default();
        let ends = l.ends_with(';') || l.ends_with('}');
        if i >= last && depth == 0 && ends && !next.starts_with("else") {
            return Some(i + 1);
        }
    }
    None
}

/// What the release adds at `b`, a conflict that starts at line `at` of the tree's `file`; `None`
/// when it changes or removes lines as well, or the tree still has the old ones.
pub fn addition(b: &Block, file: &[&[u8]], at: usize) -> Option<Addition> {
    let (mut old, mut new) = (Vec::new(), Vec::new());
    let mut n = 0;
    for part in conflict::diff(&b.base, &b.theirs) {
        let (lines, list) = match &part {
            Part::Same(t) => (t, &mut old),
            Part::Differ(gone, added) if gone.is_empty() => (added, &mut new),
            Part::Differ(..) => return None,
        };
        for l in lines.split_inclusive(|c| *c == b'\n') {
            list.push((n, text(l)));
            n += 1;
        }
    }
    let ours: Vec<String> = b.ours.split(|c| *c == b'\n').map(text).collect();
    let stays = old.iter().any(|(_, l)| telling(l) && ours.contains(l));
    if stays || !old.iter().any(|(_, l)| telling(l)) || new.iter().all(|(_, l)| l.is_empty()) {
        return None;
    }
    let mut told = new.iter().filter(|(_, l)| !l.is_empty());
    let name = match (told.next(), told.next()) {
        (Some((_, l)), None) => let_go(l),
        _ => None,
    };
    let after = name.and_then(|n| Some((after_last_use(file, at, &n)?, n)));
    Some(Addition {
        old: old.into_iter().map(|(i, _)| i).collect(),
        after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "static int parse(struct priv *p)\n{\n\tstruct device_node *np;\n\n\
        \tnp = of_get_child_by_name(p->node, \"codec\");\n\tif (!np)\n\t\treturn -EINVAL;\n\
        \tret = read_array(np, \"mic-type\",\n\t\t\tmux, 3);\n\tif (ret) {\n\t\tdefaults(p);\n\t}\n\
        \n\
        \t/* get the channel */\n\tp->channel = channel_get(p->dev);\n\tif (ret)\n\t\treturn ret;\n\
        \treturn 0;\n}\n";

    fn block(theirs: &str) -> Block {
        Block {
            ours: b"\t/* get the channel */\n\tp->channel = channel_get(p->dev);\n".to_vec(),
            base: b"\tret = read_one(np, \"mic-type-2\",\n\t\t\t&mux[2]);\n".to_vec(),
            theirs: theirs.as_bytes().to_vec(),
            group: 0,
        }
    }

    fn of(file: &str, theirs: &str) -> Option<Addition> {
        let lines: Vec<&[u8]> = file.as_bytes().split_inclusive(|c| *c == b'\n').collect();
        addition(&block(theirs), &lines, 13)
    }

    const ADDS: &str =
        "\tret = read_one(np, \"mic-type-2\",\n\t\t\t&mux[2]);\n\tof_node_put(np);\n";

    #[test]
    fn a_release_that_lets_go_of_something_does_so_after_its_last_use() {
        let a = of(FILE, ADDS).unwrap();
        assert_eq!((a.old, a.after), (vec![0, 1], Some((9, "np".to_string()))));
        // Used inside a condition: after the whole of it.
        let inside = FILE.replace("defaults(p);", "defaults(p, np);");
        assert_eq!(of(&inside, ADDS).unwrap().after.unwrap().0, 12);
        // Handed on: no place is right for certain.
        let handed = FILE.replace("return 0;", "return use(np);");
        assert_eq!(of(&handed, ADDS).unwrap().after, None);
    }

    #[test]
    fn another_added_line_has_no_place_and_a_changed_one_no_suggestion() {
        let more = ADDS.replace("of_node_put(np)", "check_the_device(np)");
        let a = of(FILE, &more).unwrap();
        assert_eq!((a.old.len(), a.after), (2, None));
        assert!(of(
            FILE,
            "\tret = read_two(np, \"mic-type-2\",\n\t\t\t&mux[2]);\n"
        )
        .is_none());
    }
}
