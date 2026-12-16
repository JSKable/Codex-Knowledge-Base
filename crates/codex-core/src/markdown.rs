//! Plain Markdown in and out of page blocks: used by the web client (paste, AI drafts,
//! "Export as Markdown") and the server (the MCP connector).

use crate::{outline, text, Block};
use serde_json::{json, Value};

/// Convert "# Heading\n- item\n…" text into blocks: (kind, inline html, props).
pub fn lines_to_blocks(input: &str) -> Vec<(String, String, Value)> {
    let mut out = vec![];
    let mut code: Option<Vec<String>> = None;
    for line in input.lines() {
        let l = line.trim_end();
        // fenced code becomes one code block
        if l.trim_start().starts_with("```") {
            match code.take() {
                Some(lines) => out.push(("code".to_string(), text::escape_html(&lines.join("\n")), json!({}))),
                None => code = Some(vec![]),
            }
            continue;
        }
        if let Some(c) = code.as_mut() {
            c.push(l.to_string());
            continue;
        }
        if l.trim().is_empty() {
            continue;
        }
        let esc = |s: &str| {
            let e = text::escape_html(s.trim());
            // **bold** → <b>
            let mut res = String::new();
            for (i, part) in e.split("**").enumerate() {
                if i % 2 == 1 {
                    res.push_str(&format!("<b>{part}</b>"));
                } else {
                    res.push_str(part);
                }
            }
            res
        };
        let t = l.trim_start();
        if t == "---" || t == "***" {
            out.push(("divider".to_string(), String::new(), json!({})));
            continue;
        }
        let (kind, rest, props) = if let Some(r) = t.strip_prefix("#### ").or_else(|| t.strip_prefix("### ")) {
            ("h3", r, json!({}))
        } else if let Some(r) = t.strip_prefix("## ") {
            ("h2", r, json!({}))
        } else if let Some(r) = t.strip_prefix("# ") {
            ("h1", r, json!({}))
        } else if let Some(r) = t.strip_prefix("[ ] ").or_else(|| t.strip_prefix("- [ ] ")) {
            ("todo", r, json!({"checked": false}))
        } else if let Some(r) = t.strip_prefix("[x] ").or_else(|| t.strip_prefix("- [x] ")).or_else(|| t.strip_prefix("- [X] ")) {
            ("todo", r, json!({"checked": true}))
        } else if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("• ")) {
            ("bullet", r, json!({}))
        } else if let Some(r) = t.strip_prefix("> ") {
            ("quote", r, json!({}))
        } else if t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.find(". ").is_some_and(|i| i <= 3) {
            ("numbered", &t[t.find(". ").unwrap_or(0) + 2..], json!({}))
        } else {
            ("p", t, json!({}))
        };
        out.push((kind.to_string(), esc(rest), props));
    }
    if let Some(lines) = code {
        out.push(("code".to_string(), text::escape_html(&lines.join("\n")), json!({})));
    }
    out
}

/// A page as Markdown: its title as a heading, then its blocks.
pub fn blocks_to_markdown(title: &str, blocks: &[Block]) -> String {
    let mut out = format!("# {title}\n\n");
    let nums = outline::numbering(blocks);
    for (b, n) in blocks.iter().zip(nums) {
        let t = text::strip_html(&b.text);
        let line = match b.kind.as_str() {
            "h1" => format!("## {t}"),
            "h2" => format!("### {t}"),
            "h3" => format!("#### {t}"),
            "bullet" | "toggle" => format!("- {t}"),
            "numbered" => format!("{n}. {t}"),
            "todo" => format!("- [{}] {t}", if b.props["checked"].as_bool().unwrap_or(false) { "x" } else { " " }),
            "quote" => format!("> {t}"),
            "callout" => format!("> {} {t}", b.props["emoji"].as_str().unwrap_or("💡")),
            "code" => format!("```\n{t}\n```"),
            "divider" => "---".into(),
            "embed" => b.props["url"].as_str().unwrap_or("").to_string(),
            "image" | "video" => format!("[{}]", b.kind),
            "table" => table_markdown(&b.props),
            "columns" | "column" => continue,
            _ => t,
        };
        // nested blocks: indented under their parent (columns don't add a level)
        let depth = outline::indent(b);
        let pad = "    ".repeat(depth.saturating_sub(column_levels(blocks, b)));
        out.push_str(&pad);
        out.push_str(&line.replace('\n', &format!("\n{pad}")));
        out.push_str("\n\n");
    }
    out
}

fn table_markdown(props: &Value) -> String {
    let rows: Vec<Vec<String>> = props["rows"]
        .as_array()
        .map(|r| r.iter().map(|row| row.as_array().map(|c| c.iter().map(|x| text::strip_html(x.as_str().unwrap_or("")).replace('|', "\\|")).collect()).unwrap_or_default()).collect())
        .unwrap_or_default();
    let Some(first) = rows.first() else { return String::new() };
    let mut s = format!("| {} |\n|{}|", first.join(" | "), vec!["---"; first.len()].join("|"));
    for r in &rows[1..] {
        s.push_str(&format!("\n| {} |", r.join(" | ")));
    }
    s
}

/// How many of a block's ancestors are columns or column groups.
fn column_levels(blocks: &[Block], b: &Block) -> usize {
    let Some(i) = blocks.iter().position(|x| x.id == b.id) else { return 0 };
    let mut want = outline::indent(b);
    let mut n = 0;
    for x in blocks[..i].iter().rev() {
        if want == 0 {
            break;
        }
        let d = outline::indent(x);
        if d < want {
            if matches!(x.kind.as_str(), "columns" | "column") {
                n += 1;
            }
            want = d;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_common_markdown() {
        let md = "# Plan\n- one\n- [x] done\n1. first\n> quote\n```\nlet x = 1;\n```\n---\nplain **bold**";
        let b = lines_to_blocks(md);
        let kinds: Vec<&str> = b.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(kinds, ["h1", "bullet", "todo", "numbered", "quote", "code", "divider", "p"]);
        assert_eq!(b[5].1, "let x = 1;");
        assert_eq!(b[7].1, "plain <b>bold</b>");
        let blocks: Vec<Block> = b.into_iter().enumerate().map(|(i, (kind, text, props))| Block { id: i.to_string(), kind, text, props, pos: i as f64, ..Default::default() }).collect();
        let out = blocks_to_markdown("T", &blocks);
        assert!(out.starts_with("# T\n\n## Plan"), "{out}");
        assert!(out.contains("- [x] done") && out.contains("```\nlet x = 1;\n```") && out.contains("plain bold"), "{out}");
    }
}
