//! Markdown to Codex blocks. Platform neutral: importers pass a resolver that says what a
//! link target is (another imported page, a file in the upload, or an external URL).

use super::{ImportBlock, LINK_PREFIX};
use codex_core::text::{escape_html, strip_html};
use serde_json::json;

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    /// External URL, kept as is (http, https, mailto).
    Url(String),
    /// Another page/database of the same import, by node key.
    Node(String),
    /// A file of the same import, by file key.
    File(String),
    /// Something we can't follow; the link text is kept without a link.
    Unknown,
}

pub type Resolver<'a> = &'a dyn Fn(&str) -> Link;

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "heic", "ico"];

pub fn is_image(path: &str) -> bool {
    let p = path.split(['?', '#']).next().unwrap_or("").to_lowercase();
    p.rsplit_once('.').map(|(_, e)| IMAGE_EXT.contains(&e)).unwrap_or(false)
}

/// Parse a Markdown document into blocks.
pub fn parse(md: &str, resolve: Resolver) -> Vec<ImportBlock> {
    let lines: Vec<&str> = md.lines().collect();
    let mut out: Vec<ImportBlock> = vec![];
    let mut para: Vec<String> = vec![];
    let flush = |para: &mut Vec<String>, out: &mut Vec<ImportBlock>| {
        if !para.is_empty() {
            out.push(ImportBlock::new("p", para.join("<br>")));
            para.clear();
        }
    };
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let t = raw.trim();
        i += 1;
        if t.is_empty() {
            flush(&mut para, &mut out);
            continue;
        }
        // fenced code
        if t.starts_with("```") || t.starts_with("~~~") {
            flush(&mut para, &mut out);
            let fence = &t[..3];
            let lang = t[3..].trim().to_string();
            // remove the fence's indentation from each line, counted in characters so a
            // multi-byte space never gets cut in half
            let indent = raw.chars().take_while(|c| c.is_whitespace()).count();
            let mut code = vec![];
            while i < lines.len() && !lines[i].trim().starts_with(fence) {
                let l = lines[i];
                let skip: usize = l.chars().take(indent).take_while(|c| c.is_whitespace()).map(char::len_utf8).sum();
                code.push(&l[skip..]);
                i += 1;
            }
            i += 1; // closing fence
            out.push(ImportBlock::new("code", escape_html(&code.join("\n"))).with_props(json!({ "lang": lang })));
            continue;
        }
        // Notion callouts: <aside> … </aside>
        if t.starts_with("<aside") {
            flush(&mut para, &mut out);
            let mut inner = vec![t.trim_start_matches("<aside>").to_string()];
            let mut closed = t.contains("</aside>");
            while !closed && i < lines.len() {
                let l = lines[i];
                i += 1;
                closed = l.contains("</aside>");
                inner.push(l.replace("</aside>", ""));
            }
            let text: Vec<String> = inner.iter().map(|l| strip_tags(l).trim().to_string()).filter(|l| !l.is_empty()).collect();
            let mut body = text.join("\n");
            let mut emoji = "💡".to_string();
            if let Some(first) = body.chars().next() {
                if !first.is_alphanumeric() && !first.is_ascii() {
                    let e: String = body.chars().take_while(|c| !c.is_whitespace()).collect();
                    if e.chars().count() <= 4 {
                        emoji = e.clone();
                        body = body[e.len()..].trim_start().to_string();
                    }
                }
            }
            let html = body.lines().map(|l| inline(l, resolve)).collect::<Vec<_>>().join("<br>");
            out.push(ImportBlock::new("callout", html).with_props(json!({ "tone": "info", "emoji": emoji })));
            continue;
        }
        // toggles exported as <details><summary>
        if t.starts_with("<details") || t.starts_with("</details") {
            flush(&mut para, &mut out);
            if let Some(s) = t.split("<summary>").nth(1) {
                let s = s.split("</summary>").next().unwrap_or("");
                out.push(ImportBlock::new("bullet", inline(s, resolve)));
            }
            continue;
        }
        if let Some((level, text)) = heading(t) {
            flush(&mut para, &mut out);
            let kind = match level {
                1 => "h1",
                2 => "h2",
                _ => "h3",
            };
            out.push(ImportBlock::new(kind, inline(text, resolve)));
            continue;
        }
        if is_rule(t) {
            flush(&mut para, &mut out);
            out.push(ImportBlock::new("divider", ""));
            continue;
        }
        // tables
        if t.starts_with('|') && i < lines.len() && is_table_sep(lines[i].trim()) {
            flush(&mut para, &mut out);
            let mut rows = vec![cells(t)];
            i += 1;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(cells(lines[i].trim()));
                i += 1;
            }
            let rows: Vec<Vec<String>> = rows.into_iter().map(|r| r.into_iter().map(|c| strip_html(&inline(&c, resolve))).collect()).collect();
            let text = rows.iter().map(|r| r.join(" · ")).collect::<Vec<_>>().join("\n");
            out.push(ImportBlock { kind: "table".into(), text: String::new(), props: json!({ "rows": rows, "header": true, "plain": text }), file: None });
            continue;
        }
        if let Some((checked, text)) = todo(t) {
            flush(&mut para, &mut out);
            out.push(ImportBlock::new("todo", inline(text, resolve)).with_props(json!({ "checked": checked })));
            continue;
        }
        if let Some(text) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
            flush(&mut para, &mut out);
            if let Some(b) = media_block(text.trim(), resolve) {
                out.push(b);
            } else {
                out.push(ImportBlock::new("bullet", inline(text, resolve)));
            }
            continue;
        }
        if let Some(text) = numbered(t) {
            flush(&mut para, &mut out);
            out.push(ImportBlock::new("numbered", inline(text, resolve)));
            continue;
        }
        if t.starts_with('>') {
            flush(&mut para, &mut out);
            let mut q = vec![inline(t.trim_start_matches('>').trim(), resolve)];
            while i < lines.len() && lines[i].trim().starts_with('>') {
                q.push(inline(lines[i].trim().trim_start_matches('>').trim(), resolve));
                i += 1;
            }
            out.push(ImportBlock::new("quote", q.join("<br>")));
            continue;
        }
        if let Some(b) = media_block(t, resolve) {
            flush(&mut para, &mut out);
            out.push(b);
            continue;
        }
        para.push(inline(t, resolve));
    }
    flush(&mut para, &mut out);
    out
}

fn heading(t: &str) -> Option<(usize, &str)> {
    let n = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&n) && t[n..].starts_with(' ') {
        Some((n, t[n..].trim()))
    } else {
        None
    }
}

fn is_rule(t: &str) -> bool {
    let c: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    c.len() >= 3 && (c.chars().all(|x| x == '-') || c.chars().all(|x| x == '*') || c.chars().all(|x| x == '_'))
}

fn is_table_sep(t: &str) -> bool {
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn cells(t: &str) -> Vec<String> {
    let inner = t.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '|' => out.push(std::mem::take(&mut cur).trim().to_string()),
            c => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn todo(t: &str) -> Option<(bool, &str)> {
    for p in ["- ", "* ", "+ "] {
        if let Some(r) = t.strip_prefix(p) {
            if let Some(x) = r.strip_prefix("[ ] ").or_else(|| (r == "[ ]").then_some("")) {
                return Some((false, x));
            }
            if let Some(x) = r.strip_prefix("[x] ").or_else(|| r.strip_prefix("[X] ")).or_else(|| (r == "[x]").then_some("")) {
                return Some((true, x));
            }
        }
    }
    None
}

fn numbered(t: &str) -> Option<&str> {
    let n = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if n == 0 || n > 9 {
        return None;
    }
    t[n..].strip_prefix(". ").or_else(|| t[n..].strip_prefix(") "))
}

/// A line that is only an image (`![alt](src)`) or only a link to an uploaded file.
fn media_block(t: &str, resolve: Resolver) -> Option<ImportBlock> {
    let (is_img, rest) = match t.strip_prefix("![") {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('[')?),
    };
    let (label, after) = split_link(rest)?;
    let (target, tail) = after;
    if !tail.trim().is_empty() {
        return None;
    }
    let label = strip_html(&inline(label, resolve));
    match resolve(&target) {
        Link::File(key) => {
            let image = is_image(&key);
            let mut b = ImportBlock::new(if image { "image" } else { "file" }, "");
            if image {
                b.props = json!({ "caption": if label == crate::import::archive::file_name(&key) || is_image(&label) { String::new() } else { label } });
            } else {
                b.props = json!({});
            }
            b.file = Some(key);
            Some(b)
        }
        Link::Url(u) if is_img => Some(ImportBlock::new("image", "").with_props(json!({ "url": u, "caption": label }))),
        _ => None,
    }
}

/// For text after `[`: returns (label, (target, rest of line)).
fn split_link(s: &str) -> Option<(&str, (String, &str))> {
    // label may contain nested brackets
    let mut depth = 0i32;
    let mut close = None;
    for (i, c) in s.char_indices() {
        match c {
            '[' => depth += 1,
            ']' if depth == 0 => {
                close = Some(i);
                break;
            }
            ']' => depth -= 1,
            _ => {}
        }
    }
    let close = close?;
    let label = &s[..close];
    let after = s[close + 1..].strip_prefix('(')?;
    let (target, rest) = if let Some(a) = after.strip_prefix('<') {
        let end = a.find('>')?;
        let r = a[end + 1..].trim_start();
        let r = r.find(')').map(|p| &r[p + 1..])?;
        (a[..end].to_string(), r)
    } else {
        let mut depth = 0i32;
        let mut end = None;
        for (i, c) in after.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    end = Some(i);
                    break;
                }
                ')' => depth -= 1,
                _ => {}
            }
        }
        let end = end?;
        let inner = after[..end].trim();
        // drop an optional "title"
        let inner = match inner.find(" \"") {
            Some(p) if inner.ends_with('"') => &inner[..p],
            _ => inner,
        };
        (inner.to_string(), &after[end + 1..])
    };
    Some((label, (target, rest)))
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Inline Markdown to the limited inline HTML blocks store.
pub fn inline(s: &str, resolve: Resolver) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut open: Vec<&'static str> = vec![];
    let toggle = |tag: &'static str, out: &mut String, open: &mut Vec<&'static str>| {
        if let Some(pos) = open.iter().rposition(|t| *t == tag) {
            // close everything opened after it, then reopen those
            let reopen: Vec<&'static str> = open.drain(pos..).collect();
            for t in reopen.iter().rev() {
                out.push_str(&format!("</{t}>"));
            }
            for t in reopen.iter().skip(1) {
                out.push_str(&format!("<{t}>"));
                open.push(t);
            }
        } else {
            out.push_str(&format!("<{tag}>"));
            open.push(tag);
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        match c {
            '\\' if next.map(|n| n.is_ascii_punctuation()).unwrap_or(false) => {
                out.push_str(&escape_html(&next.unwrap().to_string()));
                i += 2;
            }
            '`' => {
                let run = chars[i..].iter().take_while(|x| **x == '`').count();
                let rest: String = chars[i + run..].iter().collect();
                let fence = "`".repeat(run);
                if let Some(end) = rest.find(&fence) {
                    out.push_str(&format!("<code>{}</code>", escape_html(rest[..end].trim())));
                    i += run + rest[..end].chars().count() + run;
                } else {
                    out.push_str(&fence);
                    i += run;
                }
            }
            '*' | '_' if next == Some(c) => {
                toggle("b", &mut out, &mut open);
                i += 2;
            }
            '*' | '_' => {
                let intraword = c == '_' && prev.map(|p| p.is_alphanumeric()).unwrap_or(false) && next.map(|n| n.is_alphanumeric()).unwrap_or(false);
                let lone = next.map(|n| n.is_whitespace()).unwrap_or(true) && !open.contains(&"i");
                if intraword || lone {
                    out.push(c);
                } else {
                    toggle("i", &mut out, &mut open);
                }
                i += 1;
            }
            '~' if next == Some('~') => {
                toggle("s", &mut out, &mut open);
                i += 2;
            }
            '!' if next == Some('[') => {
                // inline image: keep its alt text
                let rest: String = chars[i + 2..].iter().collect();
                if let Some((label, (_, tail))) = split_link(&rest) {
                    out.push_str(&escape_html(label));
                    i = chars.len() - tail.chars().count();
                } else {
                    out.push('!');
                    i += 1;
                }
            }
            '[' => {
                let rest: String = chars[i + 1..].iter().collect();
                if let Some((label, (target, tail))) = split_link(&rest) {
                    let label_html = inline(label, resolve);
                    match resolve(&target) {
                        Link::Url(u) => out.push_str(&format!("<a href=\"{}\">{label_html}</a>", escape_html(&u))),
                        Link::Node(k) => out.push_str(&format!("<a href=\"{LINK_PREFIX}{}\">{label_html}</a>", escape_html(&k))),
                        Link::File(_) | Link::Unknown => out.push_str(&label_html),
                    }
                    i = chars.len() - tail.chars().count();
                } else {
                    out.push('[');
                    i += 1;
                }
            }
            '<' => {
                let rest: String = chars[i..].iter().collect();
                let lower = rest.to_lowercase();
                if lower.starts_with("<br>") || lower.starts_with("<br/>") || lower.starts_with("<br />") {
                    out.push_str("<br>");
                    i += rest.find('>').map(|p| rest[..=p].chars().count()).unwrap_or(1);
                } else if let Some(end) = rest.find('>').filter(|_| lower.starts_with("<http") || lower.starts_with("<mailto:")) {
                    let u = &rest[1..end];
                    out.push_str(&format!("<a href=\"{0}\">{0}</a>", escape_html(u)));
                    i += rest[..=end].chars().count();
                } else {
                    out.push_str("&lt;");
                    i += 1;
                }
            }
            '&' => {
                out.push_str("&amp;");
                i += 1;
            }
            '>' => {
                out.push_str("&gt;");
                i += 1;
            }
            '"' => {
                out.push_str("&quot;");
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    for t in open.iter().rev() {
        out.push_str(&format!("</{t}>"));
    }
    out
}

#[cfg(test)]
mod tests {

    #[test]
    fn fenced_code_with_unicode_indentation_does_not_panic() {
        // the fence is indented with two ASCII spaces (2 bytes); the code line with an
        // ideographic space (3 bytes), so stripping 2 bytes would cut inside it
        let md = "  ```\n\u{3000}code\n  ```\n";
        let blocks = parse(md, &|_| Link::Unknown);
        assert_eq!(blocks.len(), 1);
    }

    use super::*;

    fn res(t: &str) -> Link {
        if t.starts_with("http") {
            Link::Url(t.into())
        } else if t.ends_with(".md") {
            Link::Node(t.into())
        } else if t.contains('.') {
            Link::File(t.into())
        } else {
            Link::Unknown
        }
    }

    #[test]
    fn inline_formatting() {
        assert_eq!(inline("**bold** and *it* `x<y` ~~no~~", &res), "<b>bold</b> and <i>it</i> <code>x&lt;y</code> <s>no</s>");
        assert_eq!(inline("snake_case_name", &res), "snake_case_name");
        assert_eq!(inline("[site](https://a.com) [Page](Page.md)", &res), "<a href=\"https://a.com\">site</a> <a href=\"codex-import:Page.md\">Page</a>");
        assert_eq!(inline("2 * 3 = 6", &res), "2 * 3 = 6");
        assert_eq!(inline("**unclosed", &res), "<b>unclosed</b>");
    }

    #[test]
    fn blocks() {
        let md = "## Heading\n\nSome text\nmore\n\n- item\n- [x] done\n1. one\n> quote\n\n---\n\n```rust\nfn x() {}\n```\n\n![cap](img.png)\n\n[report.pdf](report.pdf)\n\n<aside>\n💡 Tip here\n\n</aside>\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let b = parse(md, &res);
        let kinds: Vec<&str> = b.iter().map(|b| b.kind.as_str()).collect();
        assert_eq!(kinds, ["h2", "p", "bullet", "todo", "numbered", "quote", "divider", "code", "image", "file", "callout", "table"]);
        assert_eq!(b[1].text, "Some text<br>more");
        assert_eq!(b[3].props["checked"], true);
        assert_eq!(b[7].props["lang"], "rust");
        assert_eq!(b[8].file.as_deref(), Some("img.png"));
        assert_eq!(b[8].props["caption"], "cap");
        assert_eq!(b[10].props["emoji"], "💡");
        assert_eq!(b[10].text, "Tip here");
        assert_eq!(b[11].props["rows"], json!([["A", "B"], ["1", "2"]]));
    }
}
