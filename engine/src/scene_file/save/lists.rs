//! Saving structural edits: a whole thing added to, copied in, or taken
//! out of one of the scene's lists. `save_scene_text` applies them, then
//! writes the edited values with mod.rs.

use std::collections::HashSet;

use super::*;

/// A whole thing added to, copied in, or taken out of one of the scene's
/// lists (`emitters`, `sinks`, `vortices`), or the single `lattice` block.
#[derive(Debug, Clone, PartialEq)]
pub enum ListEdit {
    /// Append this YAML. For a list: one item, unindented, starting `- id: ...`.
    /// For `lattice`: the whole `lattice:` block.
    Add { list: String, yaml: String },
    /// Copy the item `from`, exactly as written in the file, under a new id.
    Duplicate { list: String, from: String, id: String },
    /// Delete the item with this id (for `lattice`, the whole block).
    Remove { list: String, id: String },
    /// Reset: put `section` back as the scene's original file writes it
    /// (`original` is that file's whole text). See restore.rs.
    Restore { section: String, original: String },
}

/// Leading spaces of a line.
pub(super) fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Character offset -> 0-based line number.
fn line_of(text: &str, offset: usize) -> usize {
    text.chars().take(offset).filter(|&c| c == '\n').count()
}

/// The parsed list item with this id.
pub(super) fn item_node<'a>(root: &'a SNode, list: &str, id: &str) -> Option<&'a SNode> {
    let SKind::Seq(items) = &find(root, list)?.kind else { return None };
    items.iter().find(|it| id_node(it).is_some_and(|n| matches!(&n.kind, SKind::Str(s) if s == id)))
}

/// The `id:` value of a list item.
fn id_node(item: &SNode) -> Option<&SNode> {
    let SKind::Map(m) = &item.kind else { return None };
    m.iter().find(|(k, _)| k == "id").map(|(_, v)| v)
}

/// Lines `start..end` (0-based) of a list item (or of the `lattice:` block).
/// WHY the parser's span and not indentation: an item may hold blank lines
/// or odd indents; its own last value says where it really ends. We still
/// use lines at the front, to take the `- ` / `lattice:` before the node.
pub(super) fn node_lines(text: &str, lines: &[&str], node: &SNode, lattice: bool) -> Option<(usize, usize)> {
    let line = line_of(text, node.start);
    let start = if lattice {
        lines.iter().position(|l| l.starts_with("lattice:"))?
    } else {
        // The item may start after `- ` on the same line, or on the line below it.
        (0..=line.min(lines.len().saturating_sub(1))).rev().find(|&i| lines[i].trim_start().starts_with('-'))?
    };
    let mut end = line_of(text, node.end.max(node.start + 1) - 1) + 1;
    // Comments tucked under the item's last value belong to it too.
    let first = indent(lines[start]);
    while end < lines.len() && lines[end].trim_start().starts_with('#') && indent(lines[end]) > first {
        end += 1;
    }
    Some((start, end.min(lines.len())))
}

/// Where the list item with this id (or `lattice:`) is: its lines, and the node.
fn locate<'a>(text: &str, lines: &[&str], root: &'a SNode, list: &str, id: &str) -> Option<(usize, usize, &'a SNode)> {
    let node = if list == "lattice" { find(root, "lattice")? } else { item_node(root, list, id)? };
    let (start, end) = node_lines(text, lines, node, list == "lattice")?;
    Some((start, end, node))
}

/// Apply one list edit to the file text.
pub(super) fn apply_list_edit(text: &str, edit: &ListEdit) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let join = |parts: &[&str]| parts.iter().map(|l| format!("{l}\n")).collect::<String>();
    match edit {
        ListEdit::Restore { section, original } => super::restore::restore_text(text, original, section),
        ListEdit::Remove { list, id } => {
            let root = read(text)?;
            let (start, end, _) = locate(text, &lines, &root, list, id).ok_or(format!("{list}: no `{id}` in the file"))?;
            Ok(join(&lines[..start]) + &join(&lines[end..]))
        }
        ListEdit::Duplicate { list, from, id } => {
            let root = read(text)?;
            let (start, end, item) = locate(text, &lines, &root, list, from).ok_or(format!("{list}: no `{from}` in the file"))?;
            let idn = id_node(item).ok_or(format!("{list}: `{from}` has no id"))?;
            // Swap the id using its exact place in the file, so `id: x`,
            // `id: "x"` and `id: 'x'` all work. (Quotes may or may not be
            // inside the parser's span, so look on both sides.)
            let chars: Vec<char> = text.chars().collect();
            let (mut a, mut b) = (idn.start, idn.end);
            let is_q = |c: char| c == '"' || c == '\'';
            if a > 0 && is_q(chars[a - 1]) && chars.get(a) != Some(&chars[a - 1]) {
                a -= 1;
            }
            if is_q(chars[a]) {
                let q = chars[a];
                b = (a + 1..chars.len()).find(|&i| chars[i] == q).map_or(b, |i| i + 1);
            }
            let line_start = |n: usize| lines[..n].iter().map(|l| l.chars().count() + 1).sum::<usize>();
            let (s0, s1) = (line_start(start), line_start(end).min(chars.len()));
            let mut block: Vec<char> = chars[s0..s1].to_vec();
            block.splice(a - s0..b - s0, quote(id).chars());
            let block: String = block.into_iter().collect();
            let cut = indent(lines[start]);
            let yaml: String = block.lines().map(|l| format!("{}\n", l.get(cut..).unwrap_or(l.trim_start()))).collect();
            apply_list_edit(text, &ListEdit::Add { list: list.clone(), yaml })
        }
        ListEdit::Add { list, yaml } if list == "lattice" => Ok(format!("{}\n{}", text.trim_end_matches('\n').to_string() + "\n", yaml)),
        ListEdit::Add { list, yaml } => {
            let root = read(text)?;
            let items = match find(&root, list).map(|n| &n.kind) {
                Some(SKind::Seq(items)) => items,
                // No such list yet: start one at the end of the file.
                None => {
                    let body: String = yaml.lines().map(|l| format!("  {l}\n")).collect();
                    return Ok(format!("{}\n{list}:\n{body}", text.trim_end_matches('\n').to_string() + "\n"));
                }
                Some(_) => return Err(format!("{list}: not a list in the file - add it by hand")),
            };
            // After the last item, at the same indent as it.
            let last = items.last().ok_or(format!("{list}: empty list - add it by hand"))?;
            let (start, end) = node_lines(text, &lines, last, false).ok_or("list item not found")?;
            let pad = " ".repeat(indent(lines[start]));
            let body: String = yaml.lines().map(|l| format!("{pad}{l}\n")).collect();
            Ok(join(&lines[..end]) + &body + &join(&lines[end..]))
        }
    }
}

/// `sinks[well].radius` -> `sinks[well]` (the thing it belongs to), or
/// `lattice` for lattice fields, or None for scene-wide fields.
fn owner(id_path: &str) -> Option<&str> {
    if id_path.starts_with("lattice") {
        return Some("lattice");
    }
    let end = id_path.find(']')?;
    ["emitters[", "sinks[", "vortices[", "spawners["].iter().any(|l| id_path.starts_with(l)).then(|| &id_path[..=end])
}

/// Save everything: list edits (added / copied / removed things) first, then
/// the edited values. Returns the new text and notes for what was skipped.
pub fn save_scene_text(text: &str, scene: &Scene, dirty: &[EditOrigin], lists: &[ListEdit]) -> Result<(String, Vec<String>), String> {
    if lists.is_empty() {
        return save_edits(text, scene, dirty.iter());
    }
    // The file as it is NOW (it may hold hand edits the running scene
    // doesn't know about, e.g. after a failed reload).
    let disk = crate::scene_file::parse::parse_scene(text, "scene.yaml").ok().map(|(s, _)| s);
    let disk_owners: Option<HashSet<String>> = disk.as_ref().map(|d| {
        let mut set: HashSet<String> = id_prefixes(d).into_iter().map(|(by_id, _)| by_id).collect();
        if d.lattice.is_some() {
            set.insert("lattice".into());
        }
        set
    });
    let mut out = text.to_string();
    let mut skipped = Vec::new();
    for e in lists {
        match apply_list_edit(&out, e) {
            Ok(t) => out = t,
            Err(msg) => skipped.push(msg),
        }
    }
    // WHY not just the recorded paths: adding/removing items shifts the index
    // paths (`sinks[2]` may now be `sinks[1]`). So walk every field by id and
    // write it only if the panel changed it, or it belongs to a thing that is
    // new (not in the file before). Everything else keeps the file's text, so
    // hand edits are never reverted.
    let dirty_paths: HashSet<&str> = dirty.iter().map(|d| d.yaml_path.as_str()).collect();
    let is_new = |id_path: &str| match (owner(id_path), &disk_owners) {
        (Some(o), Some(set)) => !set.contains(o),
        (None, Some(_)) => false,
        (_, None) => true, // couldn't read the old file: write everything
    };
    let prefixes = id_prefixes(scene);
    let mut paths: Vec<EditOrigin> = Vec::new();
    let mut want = |id_path: &str, value_path: Option<&str>| {
        let index = index_path(&prefixes, id_path);
        if dirty_paths.contains(index.as_str()) || value_path.is_some_and(|v| dirty_paths.contains(v)) || is_new(id_path) {
            paths.push(EditOrigin { yaml_path: index, line: 0 });
        }
    };
    let mut copy = scene.clone();
    crate::scene_file::edit::for_each_value(&mut copy, &mut |p, v| want(p, Some(&v.path)));
    want("lattice.color", None);
    for e in &scene.emitters {
        want(&format!("emitters[{}].shape", e.id), None);
        want(&format!("emitters[{}].body.shape", e.id), None);
    }
    for k in &scene.sinks {
        want(&format!("sinks[{}].absorb", k.id), None);
        want(&format!("sinks[{}].body.shape", k.id), None);
    }
    for v in &scene.vortices {
        want(&format!("vortices[{}].body.shape", v.id), None);
    }
    for sp in &scene.spawners {
        for k in ["on", "threshold", "max", "cooldown", "life", "lead", "store", "wander", "reach", "fade_out", "ringdown", "ring_freq", "swallow", "min_gap"] {
            let path = format!("spawners[{}].{k}", sp.id);
            // WHY: a new spawner without a lead needn't get a `lead: 0` line
            // (nor `store`/`wander`/`reach: 0`: white-hole settings left off).
            let off = match k {
                "lead" => sp.lead == crate::scene_file::model::Period::Seconds(0.0),
                "store" => sp.store == 0.0,
                "wander" => sp.wander == 0.0,
                "reach" => sp.reach == 0.0,
                "fade_out" => sp.fade_out == 0.0,
                "ringdown" => sp.ringdown == 0.0,
                "ring_freq" => sp.ring_freq == 0.0,
                "swallow" => sp.swallow == 0.0,
                "min_gap" => sp.min_gap == 0.0,
                _ => false,
            };
            if off && is_new(&path) {
                continue;
            }
            want(&path, None);
        }
        // `formation:` (only when the spawner has one).
        if sp.formation.is_some() {
            for k in ["shapes", "edge", "fuzz", "hold", "size", "count", "faint", "off_centre", "speed", "scatter", "charge", "leak", "release", "spread"] {
                want(&format!("spawners[{}].formation.{k}", sp.id), None);
            }
        }
    }
    let is_list = |p: &str| ["emitters[", "sinks[", "vortices[", "spawners["].iter().any(|l| p.starts_with(l));
    paths.extend(dirty.iter().filter(|d| !is_list(&d.yaml_path)).cloned());
    let (out, notes) = save_edits(&out, scene, paths.iter())?;
    // Only report problems with fields the musician actually changed.
    skipped.extend(notes.into_iter().filter(|n| dirty_paths.iter().any(|w| n.starts_with(&format!("{w}:")))));
    Ok((out, skipped))
}
