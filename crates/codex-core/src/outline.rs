//! Nesting of blocks. A page's blocks stay a flat list ordered by `pos`; a block's
//! `props.indent` (0 when absent) says how deep it sits. A block's children are the blocks
//! right after it with a greater indent. This keeps every existing block, the realtime merge
//! and the storage format unchanged while allowing Notion-style structure:
//!
//! - list items, to-dos, toggles, quotes and callouts can hold nested blocks;
//! - `toggle` is a text block whose children start hidden;
//! - a heading with `props.toggle = true` is a toggle heading: its children start hidden;
//! - `columns` holds `column` blocks (props `ratio`, 0..1), which hold the column content.
//!
//! The client keeps a list of "flipped" ids: headings in it are collapsed, toggles and toggle
//! headings in it are open (they start closed, like in Notion).

use crate::Block;
use serde_json::Value;

/// Deepest nesting kept; deeper blocks are clamped.
pub const MAX_INDENT: usize = 12;

pub fn indent_of(props: &Value) -> usize {
    (props["indent"].as_u64().unwrap_or(0) as usize).min(MAX_INDENT)
}

pub fn indent(b: &Block) -> usize {
    indent_of(&b.props)
}

/// Set (or clear, for 0) the indent of a props object.
pub fn set_indent(props: &mut Value, n: usize) {
    if !props.is_object() {
        *props = Value::Object(Default::default());
    }
    let n = n.min(MAX_INDENT);
    if n == 0 {
        if let Some(o) = props.as_object_mut() {
            o.remove("indent");
        }
    } else {
        props["indent"] = n.into();
    }
}

/// Index one past the last descendant of `blocks[i]`.
pub fn subtree_end(blocks: &[Block], i: usize) -> usize {
    let d = indent(&blocks[i]);
    let mut j = i + 1;
    while j < blocks.len() && indent(&blocks[j]) > d {
        j += 1;
    }
    j
}

pub fn has_children(blocks: &[Block], i: usize) -> bool {
    subtree_end(blocks, i) > i + 1
}

/// Blocks that start closed and open when flipped.
pub fn is_toggle(b: &Block) -> bool {
    b.kind == "toggle" || (is_heading(&b.kind) && b.props["toggle"].as_bool().unwrap_or(false))
}

pub fn is_heading(kind: &str) -> bool {
    matches!(kind, "h1" | "h2" | "h3")
}

/// The number shown before each numbered item (0 for other blocks). Numbering continues
/// across an item's nested blocks and restarts at each new list on the same level.
pub fn numbering(blocks: &[Block]) -> Vec<usize> {
    // counters[d] = last number used on level d in the current run
    let mut counters: Vec<usize> = vec![];
    blocks
        .iter()
        .map(|b| {
            let d = indent(b);
            counters.truncate(d + 1);
            while counters.len() < d + 1 {
                counters.push(0);
            }
            if b.kind == "numbered" {
                counters[d] += 1;
                counters[d]
            } else {
                counters[d] = 0;
                0
            }
        })
        .collect()
}

/// Which blocks are hidden by a collapsed heading or a closed toggle.
pub fn hidden(blocks: &[Block], flipped: &[String]) -> Vec<bool> {
    let mut out = vec![false; blocks.len()];
    // a collapsed plain heading hides what follows until a heading of the same or higher level
    let mut level_hiding: Option<(u8, usize)> = None;
    let mut i = 0;
    while i < blocks.len() {
        let b = &blocks[i];
        let lvl = match b.kind.as_str() {
            "h1" => Some(1),
            "h2" => Some(2),
            "h3" => Some(3),
            _ => None,
        };
        if let (Some(l), Some((h, d))) = (lvl, level_hiding) {
            if l <= h && indent(b) <= d {
                level_hiding = None;
            }
        }
        if level_hiding.is_some() {
            out[i] = true;
            i += 1;
            continue;
        }
        let open = flipped.contains(&b.id);
        if is_toggle(b) {
            if !open {
                let end = subtree_end(blocks, i);
                for h in out.iter_mut().take(end).skip(i + 1) {
                    *h = true;
                }
                i = end;
                continue;
            }
        } else if let Some(l) = lvl {
            if open {
                level_hiding = Some((l, indent(b)));
            }
        }
        i += 1;
    }
    out
}

/// Nested view of a flat block list: each node is a block index and its children.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub index: usize,
    pub children: Vec<Node>,
}

pub fn tree(blocks: &[Block]) -> Vec<Node> {
    fn level(blocks: &[Block], from: usize, to: usize) -> Vec<Node> {
        let mut out = vec![];
        let mut i = from;
        while i < to {
            let end = subtree_end(blocks, i).min(to);
            out.push(Node { index: i, children: level(blocks, i + 1, end) });
            i = end;
        }
        out
    }
    level(blocks, 0, blocks.len())
}

/// Indent changes for "move `i` one level in (Tab) or out (Shift+Tab)", applied to the block
/// and its whole subtree. Returns (index, new indent) pairs, or nothing when not allowed:
/// a block can be at most one level deeper than the block above it.
pub fn shift(blocks: &[Block], i: usize, deeper: bool) -> Vec<(usize, usize)> {
    if i >= blocks.len() {
        return vec![];
    }
    let d = indent(&blocks[i]);
    let target = if deeper {
        let Some(prev) = i.checked_sub(1).map(|p| indent(&blocks[p])) else { return vec![] };
        if d > prev || d >= MAX_INDENT {
            return vec![];
        }
        d + 1
    } else {
        if d == 0 {
            return vec![];
        }
        d - 1
    };
    let end = subtree_end(blocks, i);
    (i..end)
        .map(|j| {
            let dj = indent(&blocks[j]);
            (j, if deeper { (dj + 1).min(MAX_INDENT) } else { dj.saturating_sub(1) })
        })
        .map(|(j, n)| if j == i { (j, target) } else { (j, n) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn b(id: &str, kind: &str, indent: usize) -> Block {
        let mut props = json!({});
        set_indent(&mut props, indent);
        Block { id: id.into(), kind: kind.into(), props, ..Default::default() }
    }

    #[test]
    fn subtrees_and_tree() {
        let v = vec![b("a", "toggle", 0), b("b", "p", 1), b("c", "bullet", 1), b("d", "p", 2), b("e", "p", 0)];
        assert_eq!(subtree_end(&v, 0), 4);
        assert_eq!(subtree_end(&v, 2), 4);
        assert!(has_children(&v, 0));
        assert!(!has_children(&v, 4));
        let t = tree(&v);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].children.len(), 2);
        assert_eq!(t[0].children[1].children[0].index, 3);
    }

    #[test]
    fn nested_numbering() {
        let v = vec![
            b("1", "numbered", 0),
            b("1a", "numbered", 1),
            b("1b", "numbered", 1),
            b("2", "numbered", 0),
            b("p", "p", 0),
            b("x", "numbered", 0),
        ];
        assert_eq!(numbering(&v), vec![1, 1, 2, 2, 0, 1]);
    }

    #[test]
    fn toggles_start_closed() {
        let v = vec![b("t", "toggle", 0), b("in", "p", 1), b("out", "p", 0)];
        assert_eq!(hidden(&v, &[]), vec![false, true, false]);
        assert_eq!(hidden(&v, &["t".into()]), vec![false, false, false]);
        let mut h = b("h", "h2", 0);
        h.props["toggle"] = json!(true);
        let v = vec![h, b("in", "p", 1), b("out", "p", 0)];
        assert_eq!(hidden(&v, &[]), vec![false, true, false]);
    }

    #[test]
    fn collapsed_headings_hide_their_section() {
        let v = vec![b("h", "h2", 0), b("p", "p", 0), b("h3", "h3", 0), b("n", "h2", 0)];
        assert_eq!(hidden(&v, &[]), vec![false; 4]);
        assert_eq!(hidden(&v, &["h".into()]), vec![false, true, true, false]);
    }

    #[test]
    fn shifting() {
        let v = vec![b("a", "p", 0), b("b", "p", 0), b("c", "p", 1)];
        assert_eq!(shift(&v, 0, true), vec![]); // nothing above
        assert_eq!(shift(&v, 1, true), vec![(1, 1), (2, 2)]);
        assert_eq!(shift(&v, 2, true), vec![]); // already one deeper than above
        assert_eq!(shift(&v, 2, false), vec![(2, 0)]);
        assert_eq!(shift(&v, 0, false), vec![]);
    }
}
