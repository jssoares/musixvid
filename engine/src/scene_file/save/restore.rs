//! Reset, as text: put one part of the scene file back exactly as the
//! scene's original file (`scene.original.yaml`) writes it, comments and
//! layout included. The live half (the running scene) is `scene_file::reset`.
//!
//! A "section" is what a card's Reset covers (the table is in
//! `cards/reset.rs`):
//! - `""`: the whole file;
//! - a key path: `camera`, `render`, `lattice.terrain`, `lattice.intensity`;
//! - one list item by id: `sinks[core]`, `emitters[bass]`.

use super::lists::{indent, item_node, node_lines};
use super::*;

/// `sinks[core]` -> ("sinks", "core").
pub(crate) fn split_item(section: &str) -> Option<(&str, &str)> {
    let (list, rest) = section.split_once('[')?;
    let id = rest.strip_suffix(']')?;
    ["emitters", "sinks", "vortices", "spawners"].contains(&list).then_some((list, id))
}

fn is_content(l: &str) -> bool {
    !l.trim().is_empty() && !l.trim_start().starts_with('#')
}

fn is_key(line: &str, key: &str) -> bool {
    line.trim_start().strip_prefix(key).is_some_and(|r| r.trim_start().starts_with(':'))
}

/// Lines `start..end` of `key:` and everything indented under it.
/// WHY by lines and not the parser: the block keeps its comments, and a
/// key whose whole value is one line (`intensity: 0.4`) works the same.
fn key_lines(lines: &[&str], path: &str) -> Option<(usize, usize)> {
    let (from, to, want, key) = match path.rsplit_once('.') {
        None => (0, lines.len(), 0, path),
        Some((parent, key)) => {
            let (s, e) = key_lines(lines, parent)?;
            let child = (s + 1..e).map(|i| lines[i]).find(|l| is_content(l))?;
            (s + 1, e, indent(child), key)
        }
    };
    let start = (from..to).find(|&i| indent(lines[i]) == want && is_key(lines[i], key))?;
    let mut end = start + 1;
    for (i, l) in lines.iter().enumerate().take(to).skip(start + 1) {
        if l.trim().is_empty() {
            continue;
        }
        if indent(l) <= want {
            break;
        }
        end = i + 1;
    }
    Some((start, end))
}

/// Lines of the list item with this id.
fn item_lines(text: &str, lines: &[&str], list: &str, id: &str) -> Option<(usize, usize)> {
    let root = read(text).ok()?;
    node_lines(text, lines, item_node(&root, list, id)?, false)
}

fn section_lines(text: &str, lines: &[&str], section: &str) -> Option<(usize, usize)> {
    match split_item(section) {
        Some((list, id)) => item_lines(text, lines, list, id),
        None => key_lines(lines, section),
    }
}

/// The lines, moved from indent `from` to indent `to` (with newlines).
fn reindent(lines: &[&str], from: usize, to: usize) -> String {
    lines
        .iter()
        .map(|l| {
            let cut = indent(l).min(from);
            if l.trim().is_empty() { "\n".to_string() } else { format!("{}{}\n", " ".repeat(to), &l[cut..]) }
        })
        .collect()
}

/// `text` with `section` put back as `original` writes it. Not in the
/// original (it used its defaults, or the thing was added later): taken out.
pub fn restore_text(text: &str, original: &str, section: &str) -> Result<String, String> {
    if section.is_empty() {
        return Ok(original.to_string());
    }
    let lines: Vec<&str> = text.lines().collect();
    let olines: Vec<&str> = original.lines().collect();
    let join = |parts: &[&str]| parts.iter().map(|l| format!("{l}\n")).collect::<String>();
    let cur = section_lines(text, &lines, section);
    let old = section_lines(original, &olines, section);
    match (cur, old) {
        (Some((s, e)), Some((os, oe))) => {
            let block = reindent(&olines[os..oe], indent(olines[os]), indent(lines[s]));
            Ok(join(&lines[..s]) + &block + &join(&lines[e..]))
        }
        // A key inside a block the original doesn't have at all (a grid
        // added later): the card's other settings are not the original's
        // either, so leave it.
        (Some(_), None) if section.rsplit_once('.').is_some_and(|(parent, _)| key_lines(&olines, parent).is_none()) => Ok(text.to_string()),
        (Some((s, e)), None) => Ok(join(&lines[..s]) + &join(&lines[e..])),
        (None, None) => Ok(text.to_string()),
        (None, Some((os, oe))) => {
            if let Some((list, _)) = split_item(section) {
                let yaml = reindent(&olines[os..oe], indent(olines[os]), 0);
                return lists::apply_list_edit(text, &ListEdit::Add { list: list.into(), yaml });
            }
            match section.rsplit_once('.') {
                // A top-level block: at the end of the file.
                None => Ok(format!("{}\n{}", text.trim_end_matches('\n'), join(&olines[os..oe]))),
                // A key inside a block: at the end of that block, indented as in the original.
                Some((parent, _)) => {
                    let (ps, pe) = key_lines(&lines, parent).ok_or(format!("{section}: no `{parent}` in the file"))?;
                    let (ops, _) = key_lines(&olines, parent).ok_or(format!("{section}: not in the original"))?;
                    let to = indent(lines[ps]) + indent(olines[os]).saturating_sub(indent(olines[ops]));
                    Ok(join(&lines[..pe]) + &reindent(&olines[os..oe], indent(olines[os]), to) + &join(&lines[pe..]))
                }
            }
        }
    }
}
