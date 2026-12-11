//! Notion importer: reads Notion's "Markdown & CSV" export.
//!
//! Layout of an export: every page is `Title <32-hex id>.md`; its subpages, images and
//! attachments sit in a folder with the same name (`Title <id>/`). Databases are
//! `Name <id>.csv` (the current view) plus `Name <id>_all.csv` (every row), with one
//! `.md` per row in the `Name <id>/` folder. Big exports are split into `Part-N.zip` files
//! inside an outer zip; [`archive::read_zip`] flattens those.

use super::{
    archive::{self, dir_of, file_name},
    markdown::{self, Link},
    Content, ImportFile, ImportTree, Importer, Node, Table, LINK_PREFIX,
};
use codex_core::ImportSource;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub struct NotionImporter;

impl Importer for NotionImporter {
    fn info(&self) -> ImportSource {
        ImportSource {
            id: "notion".into(),
            name: "Notion".into(),
            description: "Pages, subpages, databases, images and attachments from a Notion export.".into(),
            accept: ".zip,.md,.csv".into(),
            help: "In Notion, open the ••• menu on a page (or Settings → Export all workspace content), choose Export, pick \"Markdown & CSV\" and turn on \"Include subpages\". Upload the .zip you get, without unzipping it.".into(),
            mode: "file".into(),
        }
    }

    fn parse(&self, file_name: &str, bytes: &[u8]) -> Result<ImportTree, String> {
        let files = if archive::is_zip(bytes) {
            archive::read_zip(bytes)?
        } else {
            let name = archive::file_name(file_name.trim()).to_string();
            let lower = name.to_lowercase();
            if !(lower.ends_with(".md") || lower.ends_with(".csv")) {
                return Err("Upload the .zip from Notion's \"Markdown & CSV\" export".into());
            }
            vec![(name, bytes.to_vec())]
        };
        build(files)
    }
}

fn id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+[0-9a-f]{32}$").unwrap())
}

fn rel_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s*\([^()]*\.md\)").unwrap())
}

/// "Roadmap 1a2b…" → "Roadmap"
pub fn clean_title(stem: &str) -> String {
    let name = file_name(stem);
    id_re().replace(name, "").trim().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Page,
    Database,
}

struct Item {
    /// Node key: the .md path, or the canonical `<stem>.csv` path for databases.
    key: String,
    /// Path without extension (and without `_all`); its children live in `<stem>/`.
    stem: String,
    kind: Kind,
    data: Vec<u8>,
    order: usize,
}

fn build(files: Vec<(String, Vec<u8>)>) -> Result<ImportTree, String> {
    let mut items: Vec<Item> = vec![];
    let mut others: HashMap<String, Vec<u8>> = HashMap::new();
    let mut csv_seen: HashMap<String, usize> = HashMap::new();
    let mut has_html = false;
    for (order, (path, data)) in files.into_iter().enumerate() {
        let lower = path.to_lowercase();
        if lower.ends_with(".md") {
            let stem = path[..path.len() - 3].to_string();
            items.push(Item { key: path, stem, kind: Kind::Page, data, order });
        } else if lower.ends_with(".csv") {
            let all = lower.ends_with("_all.csv");
            let stem = if all { path[..path.len() - 8].to_string() } else { path[..path.len() - 4].to_string() };
            let key = format!("{stem}.csv");
            match csv_seen.get(&stem) {
                // `_all.csv` holds every row; prefer it over the view-filtered csv
                Some(&idx) => {
                    if all {
                        items[idx].data = data;
                    }
                }
                None => {
                    csv_seen.insert(stem.clone(), items.len());
                    items.push(Item { key, stem, kind: Kind::Database, data, order });
                }
            }
        } else {
            has_html |= lower.ends_with(".html");
            others.insert(path, data);
        }
    }
    if items.is_empty() {
        return Err(if has_html {
            "This looks like an HTML export. In Notion, export again and choose \"Markdown & CSV\".".into()
        } else {
            "No Notion pages were found. Upload the .zip from Notion's \"Markdown & CSV\" export.".into()
        });
    }

    let by_stem: HashMap<String, usize> = items.iter().enumerate().map(|(i, it)| (it.stem.clone(), i)).collect();
    let md_keys: HashSet<String> = items.iter().filter(|i| i.kind == Kind::Page).map(|i| i.key.clone()).collect();
    let db_keys: HashMap<String, String> = items
        .iter()
        .filter(|i| i.kind == Kind::Database)
        .flat_map(|i| [(format!("{}.csv", i.stem), i.key.clone()), (format!("{}_all.csv", i.stem), i.key.clone())])
        .collect();

    // parent = nearest ancestor folder that belongs to an item
    let parent_of = |path: &str| -> Option<usize> {
        let mut d = dir_of(path).to_string();
        while !d.is_empty() {
            if let Some(&i) = by_stem.get(&d) {
                return Some(i);
            }
            d = dir_of(&d).to_string();
        }
        None
    };
    let parents: Vec<Option<usize>> = items.iter().map(|it| parent_of(&it.key)).collect();

    let mut tree = ImportTree::default();
    let mut used_files: HashSet<String> = HashSet::new();
    let unresolved = std::cell::Cell::new(0usize);

    // Parse every item into a node (children attached afterwards).
    let mut nodes: Vec<Option<Node>> = vec![];
    let mut folded: Vec<bool> = vec![false; items.len()];
    let tables: Vec<Option<Table>> = items.iter().map(|it| (it.kind == Kind::Database).then(|| parse_csv_table(&it.data))).collect();
    for (idx, it) in items.iter().enumerate() {
        match it.kind {
            Kind::Database => {
                let t = tables[idx].clone().unwrap_or_default();
                nodes.push(Some(Node { key: it.key.clone(), title: clean_title(&it.stem), icon: String::new(), content: Content::Database(t), children: vec![] }));
            }
            Kind::Page => {
                let text = String::from_utf8_lossy(&it.data).trim_start_matches('\u{feff}').to_string();
                let (title, mut body) = split_title(&text);
                let title = title.unwrap_or_else(|| clean_title(&it.stem));
                // Rows of a database: drop the property lines (they are in the table).
                if let Some(p) = parents[idx].filter(|&p| items[p].kind == Kind::Database) {
                    let cols = tables[p].as_ref().map(|t| t.columns.clone()).unwrap_or_default();
                    body = strip_properties(&body, &cols);
                    let has_children = items.iter().any(|o| dir_of(&o.key) == it.stem || dir_of(&o.key).starts_with(&format!("{}/", it.stem)));
                    if body.trim().is_empty() && !has_children {
                        tree.aliases.insert(it.key.clone(), items[p].key.clone());
                        folded[idx] = true;
                        nodes.push(None);
                        continue;
                    }
                }
                let dir = dir_of(&it.key).to_string();
                let resolve = |target: &str| -> Link {
                    let t = target.trim();
                    let lower = t.to_lowercase();
                    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
                        return Link::Url(t.to_string());
                    }
                    if t.starts_with('#') || lower.starts_with("data:") || lower.contains("://") {
                        return Link::Unknown;
                    }
                    let path = t.split('#').next().unwrap_or("");
                    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy().to_string();
                    let Some(full) = archive::join(&dir, &decoded) else { return Link::Unknown };
                    if md_keys.contains(&full) {
                        Link::Node(full)
                    } else if let Some(k) = db_keys.get(&full) {
                        Link::Node(k.clone())
                    } else if others.contains_key(&full) {
                        Link::File(full)
                    } else {
                        Link::Unknown
                    }
                };
                let counting = |target: &str| -> Link {
                    let l = resolve(target);
                    if l == Link::Unknown && !target.starts_with('#') {
                        unresolved.set(unresolved.get() + 1);
                    }
                    l
                };
                let blocks = markdown::parse(&body, &counting);
                for b in &blocks {
                    if let Some(f) = &b.file {
                        used_files.insert(f.clone());
                    }
                }
                nodes.push(Some(Node { key: it.key.clone(), title, icon: String::new(), content: Content::Page(blocks), children: vec![] }));
            }
        }
    }

    // Attach children bottom-up: deepest paths first so grandchildren land before parents move.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(items[i].key.matches('/').count()));
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots = vec![];
    for &i in &order {
        if folded[i] {
            continue;
        }
        match parents[i] {
            // a page under a folded row: attach to the database instead
            Some(p) if folded[p] => children.entry(parents[p].unwrap_or(p)).or_default().push(i),
            Some(p) => children.entry(p).or_default().push(i),
            None => roots.push(i),
        }
    }
    fn assemble(i: usize, nodes: &mut Vec<Option<Node>>, children: &HashMap<usize, Vec<usize>>, items: &[Item]) -> Option<Node> {
        let mut node = nodes[i].take()?;
        let mut kids: Vec<usize> = children.get(&i).cloned().unwrap_or_default();
        // keep the order in which the parent links to its subpages, then archive order
        let text = match &node.content {
            Content::Page(b) => b.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n"),
            Content::Database(_) => String::new(),
        };
        kids.sort_by_key(|&k| {
            let needle = format!("{LINK_PREFIX}{}", codex_core::text::escape_html(&items[k].key));
            (text.find(&needle).unwrap_or(usize::MAX), items[k].order)
        });
        for k in kids {
            if let Some(c) = assemble(k, nodes, children, items) {
                node.children.push(c);
            }
        }
        Some(node)
    }
    roots.sort_by_key(|&i| items[i].order);
    for r in roots {
        if let Some(n) = assemble(r, &mut nodes, &children, &items) {
            tree.roots.push(n);
        }
    }

    // Clean relation cells ("Title (Folder/Title id.md)") into plain titles.
    fn clean_tables(n: &mut Node) {
        if let Content::Database(t) = &mut n.content {
            for row in t.rows.iter_mut() {
                for c in row.iter_mut() {
                    if c.contains(".md)") {
                        *c = rel_re().replace_all(c, "").to_string();
                    }
                }
            }
        }
        n.children.iter_mut().for_each(clean_tables);
    }
    tree.roots.iter_mut().for_each(clean_tables);

    for key in used_files {
        if let Some(bytes) = others.remove(&key) {
            let name = file_name(&key).to_string();
            let mime = mime_guess::from_path(&name).first_or_octet_stream().to_string();
            tree.files.insert(key, ImportFile { name, mime, bytes });
        }
    }
    let skipped = others.keys().filter(|k| !k.to_lowercase().ends_with(".html")).count();
    if skipped > 0 {
        tree.warnings.push(format!("{skipped} file(s) in the export were not linked from any page and were skipped."));
    }
    let unresolved = unresolved.get();
    if unresolved > 0 {
        tree.warnings.push(format!(
            "{unresolved} link(s) point to pages or files that are not in the export; their text was kept without the link."
        ));
    }
    Ok(tree)
}

/// Splits off a leading `# Title` line.
fn split_title(text: &str) -> (Option<String>, String) {
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("# ") {
        let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
        return (Some(line.trim().to_string()).filter(|t| !t.is_empty()), body.to_string());
    }
    (None, text.to_string())
}

/// Remove the `Property: value` lines Notion writes at the top of a database row page.
fn strip_properties(body: &str, columns: &[String]) -> String {
    let mut lines = body.lines().peekable();
    while let Some(l) = lines.peek() {
        let t = l.trim();
        if t.is_empty() {
            lines.next();
            continue;
        }
        match t.split_once(": ").or_else(|| t.strip_suffix(':').map(|k| (k, ""))) {
            Some((k, _)) if columns.iter().any(|c| c == k) => {
                lines.next();
            }
            _ => break,
        }
    }
    lines.collect::<Vec<_>>().join("\n")
}

fn parse_csv_table(data: &[u8]) -> Table {
    let text = String::from_utf8_lossy(data);
    let mut rows = parse_csv(text.trim_start_matches('\u{feff}'));
    if rows.is_empty() {
        return Table::default();
    }
    let columns = rows.remove(0);
    let width = columns.len();
    let rows = rows
        .into_iter()
        .filter(|r| r.iter().any(|c| !c.trim().is_empty()))
        .map(|mut r| {
            r.resize(width, String::new());
            r
        })
        .collect();
    Table { columns, rows, kinds: vec![] }
}

/// RFC 4180 CSV: quoted fields, doubled quotes, newlines inside quotes, CRLF.
pub fn parse_csv(s: &str) -> Vec<Vec<String>> {
    let mut rows = vec![];
    let mut row = vec![];
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::ImportBlock;

    const ID1: &str = "0123456789abcdef0123456789abcdef";
    const ID2: &str = "fedcba9876543210fedcba9876543210";
    const ID3: &str = "11112222333344445555666677778888";

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn page(n: &Node) -> &Vec<ImportBlock> {
        match &n.content {
            Content::Page(b) => b,
            _ => panic!("not a page"),
        }
    }

    #[test]
    fn csv() {
        assert_eq!(parse_csv("a,b\n\"x, y\",\"say \"\"hi\"\"\"\r\n\"multi\nline\",z"), vec![
            vec!["a".to_string(), "b".into()],
            vec!["x, y".into(), "say \"hi\"".into()],
            vec!["multi\nline".into(), "z".into()],
        ]);
    }

    #[test]
    fn titles() {
        assert_eq!(clean_title(&format!("Folder/Team Wiki {ID1}")), "Team Wiki");
        assert_eq!(clean_title("Plain"), "Plain");
    }

    #[test]
    fn full_export() {
        let home = format!("# Home\n\nWelcome to the wiki. See [Guide](Home%20{ID1}/Guide%20{ID2}.md).\n\n![Logo](Home%20{ID1}/logo.png)\n\n[Tasks](Home%20{ID1}/Tasks%20{ID3}.csv)\n\n[Guide](Home%20{ID1}/Guide%20{ID2}.md)\n");
        let guide = format!("# Guide\n\nBack to [Home](../Home%20{ID1}.md) and [missing](Nope.md).\n\n[spec.pdf](Guide%20{ID2}/spec.pdf)\n");
        let csv = "\u{feff}Name,Status,Done,Due,Related\nWrite docs,In progress,No,\"December 1, 2024\",Guide (../Guide.md)\nShip it,Done,Yes,\"January 3, 2025\",\nReview,Done,No,,\n";
        let row_empty = "# Write docs\n\nStatus: In progress\nDone: No\n";
        let row_body = "# Ship it\n\nStatus: Done\n\nShipping notes go here.\n";
        let inner = zip(&[
            (&format!("Home {ID1}.md"), home.as_bytes()),
            (&format!("Home {ID1}/Guide {ID2}.md"), guide.as_bytes()),
            (&format!("Home {ID1}/Guide {ID2}/spec.pdf"), b"%PDF-1.4"),
            (&format!("Home {ID1}/logo.png"), b"\x89PNG"),
            (&format!("Home {ID1}/unused.png"), b"\x89PNG"),
            (&format!("Home {ID1}/Tasks {ID3}.csv"), csv.as_bytes()),
            (&format!("Home {ID1}/Tasks {ID3}_all.csv"), csv.as_bytes()),
            (&format!("Home {ID1}/Tasks {ID3}/Write docs {ID1}.md"), row_empty.as_bytes()),
            (&format!("Home {ID1}/Tasks {ID3}/Ship it {ID2}.md"), row_body.as_bytes()),
        ]);
        let outer = zip(&[("Export-abc-Part-1.zip", &inner)]);
        let tree = NotionImporter.parse("export.zip", &outer).unwrap();

        assert_eq!(tree.roots.len(), 1);
        let home = &tree.roots[0];
        assert_eq!(home.title, "Home");
        // children ordered by where Home links to them: Tasks before Guide? Guide is linked first.
        let kids: Vec<&str> = home.children.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(kids, ["Guide", "Tasks"]);

        let hb = page(home);
        assert!(hb[0].text.contains(&format!("href=\"codex-import:Home {ID1}/Guide {ID2}.md\"")));
        assert_eq!(hb[1].kind, "image");
        assert_eq!(hb[1].file.as_deref(), Some(format!("Home {ID1}/logo.png").as_str()));

        let guide = &home.children[0];
        let gb = page(guide);
        assert!(gb[0].text.contains(&format!("codex-import:Home {ID1}.md")));
        assert!(gb[0].text.contains("<a>missing</a>") || gb[0].text.contains("missing"));
        assert_eq!(gb[1].kind, "file");

        let tasks = &home.children[1];
        match &tasks.content {
            Content::Database(t) => {
                assert_eq!(t.columns, ["Name", "Status", "Done", "Due", "Related"]);
                assert_eq!(t.rows.len(), 3);
                assert_eq!(t.rows[0][4], "Guide");
            }
            _ => panic!("expected database"),
        }
        // the row with a body stays as a page under the database; the empty one is folded
        assert_eq!(tasks.children.len(), 1);
        assert_eq!(tasks.children[0].title, "Ship it");
        assert_eq!(page(&tasks.children[0])[0].text, "Shipping notes go here.");
        assert_eq!(tree.aliases.get(&format!("Home {ID1}/Tasks {ID3}/Write docs {ID1}.md")), Some(&format!("Home {ID1}/Tasks {ID3}.csv")));

        assert_eq!(tree.files.len(), 2);
        assert!(tree.warnings.iter().any(|w| w.contains("1 file(s)")));
        assert!(tree.warnings.iter().any(|w| w.contains("link(s)")));
    }

    #[test]
    fn single_markdown_file() {
        let tree = NotionImporter.parse("Notes abc.md", b"# Notes\n\n- one\n- two\n").unwrap();
        assert_eq!(tree.roots[0].title, "Notes");
        assert_eq!(page(&tree.roots[0]).len(), 2);
    }

    #[test]
    fn html_export_is_rejected() {
        let z = zip(&[("Home.html", b"<html></html>")]);
        let err = NotionImporter.parse("x.zip", &z).unwrap_err();
        assert!(err.contains("Markdown & CSV"));
    }
}
