//! Incremental writer for API imports. Each page is saved as soon as it has been read, and
//! `import_links` remembers which source item became which Codex page. A re-run (after a
//! failure, a restart, or a later import of more pages) skips what is already there and
//! continues, so it never creates duplicates.

use super::{cell_value, options_for, ImportBlock, ImportFile, LINK_PREFIX};
use crate::{api_db, api_pages, common::*, db, search, S};
use codex_core::text::escape_html;
use codex_core::{Block, ImportReport, User};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Placeholder for a link to another source page, stored until that page exists.
/// `#/` keeps it through the HTML sanitizer.
pub fn placeholder(source: &str, id: &str) -> String {
    format!("#/import/{source}/{id}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Linked {
    pub page_id: String,
    /// page | database | row (a database row without its own page: page_id is the database)
    pub kind: String,
    /// The item's own content was written completely.
    pub complete: bool,
    /// The item and everything below it were written completely.
    pub subtree: bool,
}

pub struct Sink {
    pub st: S,
    pub user: User,
    pub space_id: String,
    pub source: String,
    pub source_name: String,
    pub publish: bool,
    pub report: ImportReport,
    region: String,
}

impl Sink {
    pub fn new(st: S, user: User, space_id: String, source: &str, source_name: String, publish: bool) -> Sink {
        let region = {
            let conn = st.db();
            conn.query_row("SELECT region FROM spaces WHERE id=?1", [&space_id], |r| r.get::<_, String>(0))
                .unwrap_or_else(|_| st.settings().default_region)
        };
        Sink { st, user, space_id, source: source.into(), source_name, publish, report: ImportReport::default(), region }
    }

    /// What an external id became in this space, if the Codex page still exists.
    pub fn lookup(&self, ext: &str) -> Option<Linked> {
        let conn = self.st.db();
        let row = conn
            .query_row(
                "SELECT l.page_id, l.kind, l.complete, l.subtree, p.id FROM import_links l LEFT JOIN pages p ON p.id = l.page_id AND p.archived = 0
                 WHERE l.source=?1 AND l.external_id=?2 AND l.space_id=?3",
                params![self.source, ext, self.space_id],
                |r| {
                    Ok((
                        Linked { page_id: r.get(0)?, kind: r.get(1)?, complete: r.get::<_, i64>(2)? != 0, subtree: r.get::<_, i64>(3)? != 0 },
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()?;
        match row {
            (l, Some(_)) => Some(l),
            // the page was deleted or archived in Codex: forget it so it imports again
            // (an archived copy is left alone, and the import makes a fresh page)
            (_, None) => {
                let _ = conn
                    .execute("DELETE FROM import_links WHERE source=?1 AND external_id=?2 AND space_id=?3", params![self.source, ext, self.space_id]);
                None
            }
        }
    }

    pub fn record(&self, ext: &str, page_id: &str, kind: &str, complete: bool, subtree: bool) {
        let conn = self.st.db();
        record(&conn, &self.source, ext, &self.space_id, page_id, kind, complete, subtree);
    }

    pub fn mark(&self, ext: &str, complete: bool, subtree: bool) {
        let conn = self.st.db();
        let _ = conn.execute(
            "UPDATE import_links SET complete=?4, subtree=?5, updated_at=?6 WHERE source=?1 AND external_id=?2 AND space_id=?3",
            params![self.source, ext, self.space_id, complete as i64, subtree as i64, db::now()],
        );
    }

    /// A page from an earlier import that didn't record links yet: same title and kind,
    /// at the same place, and not already claimed by another source item.
    pub fn adopt(&self, parent: Option<&str>, title: &str, kind: &str) -> Option<String> {
        let conn = self.st.db();
        let id: Option<String> = conn
            .query_row(
                "SELECT p.id FROM pages p WHERE p.space_id=?1 AND p.parent_id IS ?2 AND p.title=?3 AND p.kind=?4 AND p.archived=0
                   AND NOT EXISTS (SELECT 1 FROM import_links l WHERE l.page_id=p.id AND l.source=?5 AND l.space_id=?1 AND l.kind != 'row')
                 ORDER BY p.created_at LIMIT 1",
                params![self.space_id, parent, clean_title(title), kind, self.source],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        id
    }

    /// Create an empty page (or database) now, so subpages can be saved under it while its
    /// own content is still being read.
    pub fn create(&mut self, ext: &str, parent: Option<&str>, title: &str, icon: &str, kind: &str, pos: f64) -> Result<String, String> {
        let conn = self.st.db();
        let id = db::uid();
        let now = db::now();
        let props = if kind == "database" { json!({"view": "table"}) } else { json!({}) };
        conn.execute(
            "INSERT INTO pages(id,space_id,parent_id,title,icon,kind,status,pos,created_by,created_at,updated_by,updated_at,props)
             VALUES(?1,?2,?3,?4,?5,?6,'draft',?7,?8,?9,?8,?9,?10)",
            params![id, self.space_id, parent, clean_title(title), icon, kind, pos, self.user.id, now, props.to_string()],
        )
        .map_err(|e| e.to_string())?;
        record(&conn, &self.source, ext, &self.space_id, &id, if kind == "database" { "database" } else { "page" }, false, false);
        if kind == "database" {
            self.report.databases += 1;
        } else {
            self.report.pages += 1;
        }
        Ok(id)
    }

    /// Count an already-imported page as skipped; with `whole`, everything under it too.
    pub fn skip(&mut self, page_id: &str, whole: bool) {
        let n: i64 = if whole {
            let conn = self.st.db();
            conn.query_row(
                "WITH RECURSIVE t(id) AS (SELECT ?1 UNION ALL SELECT p.id FROM pages p JOIN t ON p.parent_id = t.id)
                 SELECT COUNT(*) FROM t",
                [page_id],
                |r| r.get(0),
            )
            .unwrap_or(1)
        } else {
            1
        };
        self.report.skipped += n.max(1) as usize;
    }

    /// Keep sibling order the same as in the source.
    pub fn parent_of(&self, page_id: &str) -> Option<String> {
        let conn = self.st.db();
        conn.query_row("SELECT parent_id FROM pages WHERE id=?1", [page_id], |r| r.get(0)).ok().flatten()
    }

    /// Move an imported page under `parent` (in the same space), at `pos`.
    pub fn set_parent(&self, page_id: &str, parent: Option<&str>, pos: f64) {
        let conn = self.st.db();
        let _ = conn.execute("UPDATE pages SET parent_id=?2, pos=?3 WHERE id=?1", params![page_id, parent, pos]);
    }

    pub fn set_pos(&self, page_id: &str, pos: f64) {
        let conn = self.st.db();
        let _ = conn.execute("UPDATE pages SET pos=?2 WHERE id=?1", params![page_id, pos]);
    }

    /// How a new database opens: `view` is table | board | cards; `group` names the
    /// property a board groups by.
    pub fn set_db_view(&self, db_id: &str, view: &str, group: Option<&str>) {
        let conn = self.st.db();
        let _ = conn.execute("UPDATE pages SET props=json_set(props,'$.view',?2) WHERE id=?1", params![db_id, view]);
        if let Some(g) = group {
            let pid: Option<String> = conn
                .query_row("SELECT id FROM db_props WHERE db_id=?1 AND name=?2", params![db_id, g], |r| r.get(0))
                .ok();
            if let Some(pid) = pid {
                let _ = conn.execute("UPDATE pages SET props=json_set(props,'$.group',?2) WHERE id=?1", params![db_id, pid]);
            }
        }
    }

    /// Next position at the end of a parent's children.
    pub fn end_pos(&self, parent: Option<&str>) -> f64 {
        let conn = self.st.db();
        conn.query_row("SELECT COALESCE(MAX(pos),0) FROM pages WHERE space_id=?1 AND parent_id IS ?2", params![self.space_id, parent], |r| {
            r.get::<_, f64>(0)
        })
        .unwrap_or(0.0)
            + 1024.0
    }

    /// Write a page's blocks (replacing any from an interrupted run), its files, a
    /// published version, and the search index; then mark it complete.
    pub fn write_page(&mut self, ext: &str, page_id: &str, blocks: Vec<ImportBlock>, files: HashMap<String, ImportFile>) -> Result<(), String> {
        let dir = self.st.cfg.data_dir.join("regions").join(&self.region).join("media");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut written: Vec<std::path::PathBuf> = vec![];
        let result = (|| -> Result<(), String> {
            let conn = self.st.db();
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM blocks WHERE page_id=?1", [page_id]).map_err(|e| e.to_string())?;
            let mut pos = 1024.0;
            for b in blocks.iter().chain(blocks.is_empty().then(|| ImportBlock::new("p", "")).iter()) {
                let mut props = if b.props.is_object() { b.props.clone() } else { json!({}) };
                if let Some(key) = &b.file {
                    let Some(f) = files.get(key) else { continue };
                    let mid = db::uid();
                    let path = dir.join(&mid);
                    std::fs::write(&path, &f.bytes).map_err(|e| e.to_string())?;
                    written.push(path.clone());
                    tx.execute(
                        "INSERT INTO media(id,name,mime,size,path,region,uploaded_by,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                        params![mid, f.name, f.mime, f.bytes.len() as i64, path.to_string_lossy(), self.region, self.user.id, db::now()],
                    )
                    .map_err(|e| e.to_string())?;
                    props["media_id"] = json!(mid);
                    props["name"] = json!(f.name);
                    props["mime"] = json!(f.mime);
                    self.report.files += 1;
                }
                let text = sanitize_inline(&to_placeholders(&b.text, &self.source));
                api_pages::insert_block(&tx, page_id, pos, &b.kind, &text, &props, &self.user.id).map_err(|e| e.to_string())?;
                pos += 1024.0;
            }
            finish_page(&tx, page_id, &self.user.id, self.publish, &self.source_name)?;
            tx.execute(
                "UPDATE import_links SET complete=1, updated_at=?4 WHERE source=?1 AND external_id=?2 AND space_id=?3",
                params![self.source, ext, self.space_id, db::now()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())
        })();
        if result.is_err() {
            for p in written {
                let _ = std::fs::remove_file(p);
            }
        }
        result
    }

    /// Property name -> (id, kind) of a Codex database.
    pub fn db_props(&self, db_id: &str) -> HashMap<String, (String, String)> {
        let conn = self.st.db();
        let mut out = HashMap::new();
        if let Ok(mut s) = conn.prepare("SELECT name, id, kind FROM db_props WHERE db_id=?1") {
            if let Ok(rows) = s.query_map([db_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))) {
                for (n, id, k) in rows.flatten() {
                    out.insert(n, (id, k));
                }
            }
        }
        out
    }

    /// Create the properties of a new database. `columns` is (name, Codex kind); the values
    /// of every row are used to build select options.
    pub fn create_props(&self, db_id: &str, columns: &[(String, String)], rows: &[Vec<String>]) -> Result<(), String> {
        let conn = self.st.db();
        for (i, (name, kind)) in columns.iter().enumerate() {
            let col: Vec<&str> = rows.iter().map(|r| r.get(i).map(|s| s.as_str()).unwrap_or("")).collect();
            let options = options_for(kind, &col);
            conn.execute(
                "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,?4,?5,?6)",
                params![db::uid(), db_id, name, kind, options.to_string(), (i as f64 + 1.0) * 1024.0],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Insert one row and remember it, in one transaction, so a retry can't add it twice.
    pub fn insert_row(
        &mut self,
        db_id: &str,
        ext: &str,
        props: &HashMap<String, (String, String)>,
        values: &[(String, String)],
    ) -> Result<(), String> {
        let conn = self.st.db();
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let mut vals = Map::new();
        for (name, raw) in values {
            if raw.trim().is_empty() {
                continue;
            }
            if let Some((pid, kind)) = props.get(name) {
                vals.insert(pid.clone(), cell_value(kind, raw.trim()));
            }
        }
        api_db::insert_row(&tx, db_id, &vals, &self.user.id).map_err(|e| e.to_string())?;
        record(&tx, &self.source, ext, &self.space_id, db_id, "row", false, false);
        tx.commit().map_err(|e| e.to_string())?;
        self.report.rows += 1;
        Ok(())
    }

    pub fn finish_database(&self, db_id: &str) {
        let conn = self.st.db();
        touch_page(&conn, db_id, &self.user.id);
        search::reindex(&conn, db_id);
    }

    /// Point placeholder links at the Codex pages they now resolve to, in the current blocks
    /// and the latest published version of every page in the space that has any. With
    /// `final_pass`, links to pages that were never imported go back to the source.
    ///
    /// The work is done one page at a time, each in its own short transaction, so the
    /// database stays available to everyone else while a large import finishes.
    pub fn fix_links(&self, final_pass: bool) {
        let marker = format!("%#/import/{}/%", self.source);
        let pages: Vec<String> = {
            let conn = self.st.db();
            conn.prepare("SELECT DISTINCT b.page_id FROM blocks b JOIN pages p ON p.id=b.page_id WHERE p.space_id=?1 AND b.text LIKE ?2")
                .and_then(|mut s| s.query_map(params![self.space_id, marker], |r| r.get(0)).map(|it| it.flatten().collect()))
                .unwrap_or_default()
        };
        let re = import_re(&self.source);
        for batch in pages.chunks(LINK_BATCH) {
            let conn = self.st.db();
            let resolve = |id: &str| -> Option<(String, String)> {
                conn.prepare_cached(
                    "SELECT p.id, p.title FROM import_links l JOIN pages p ON p.id=l.page_id WHERE l.source=?1 AND l.external_id=?2 AND l.space_id=?3",
                )
                .and_then(|mut s| s.query_row(params![self.source, id, self.space_id], |r| Ok((r.get(0)?, r.get(1)?))).optional())
                .ok()
                .flatten()
            };
            let Ok(tx) = conn.unchecked_transaction() else { continue };
            for pid in batch {
                self.fix_page_links(&tx, pid, &re, &resolve, final_pass);
            }
            let _ = tx.commit();
            drop(conn);
            // The lock isn't fair: pause so requests waiting for the database get it
            // before the next batch, instead of only after the whole pass.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Resolve one page's links, in its blocks and in its latest published version.
    fn fix_page_links(&self, tx: &Connection, pid: &str, re: &Regex, resolve: &dyn Fn(&str) -> Option<(String, String)>, final_pass: bool) {
        for b in &load_blocks(tx, pid) {
            if let Some(t) = fix_text_with(re, &b.text, &self.source, resolve, final_pass) {
                let _ = tx.execute("UPDATE blocks SET text=?2 WHERE id=?1", params![b.id, t]);
            }
        }
        // the published version readers see
        let latest: Option<(String, String)> = tx
            .query_row("SELECT id, snapshot FROM page_versions WHERE page_id=?1 ORDER BY version DESC LIMIT 1", [pid], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .ok()
            .flatten();
        let Some((vid, snap)) = latest.filter(|(_, snap)| snap.contains("#/import/")) else { return };
        let Ok(mut vb) = serde_json::from_str::<Vec<Block>>(&snap) else { return };
        let mut changed = false;
        for b in vb.iter_mut() {
            if let Some(t) = fix_text_with(re, &b.text, &self.source, resolve, final_pass) {
                b.text = t;
                changed = true;
            }
        }
        if changed {
            if let Ok(s) = serde_json::to_string(&vb) {
                let _ = tx.execute("UPDATE page_versions SET snapshot=?2 WHERE id=?1", params![vid, s]);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record(conn: &Connection, source: &str, ext: &str, space: &str, page_id: &str, kind: &str, complete: bool, subtree: bool) {
    let _ = conn.execute(
        "INSERT INTO import_links(source,external_id,space_id,page_id,kind,complete,subtree,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(source,external_id,space_id) DO UPDATE SET page_id=excluded.page_id, kind=excluded.kind,
           complete=excluded.complete, subtree=excluded.subtree, updated_at=excluded.updated_at",
        params![source, ext, space, page_id, kind, complete as i64, subtree as i64, db::now()],
    );
}

fn finish_page(conn: &Connection, page_id: &str, user: &str, publish: bool, source_name: &str) -> Result<(), String> {
    touch_page(conn, page_id, user);
    if publish {
        api_pages::snapshot(conn, page_id, user, &format!("Imported from {source_name}")).map_err(|e| e.1)?;
    }
    search::reindex(conn, page_id);
    Ok(())
}

pub fn clean_title(t: &str) -> String {
    let t = t.trim();
    if t.is_empty() {
        "Untitled".into()
    } else {
        t.chars().take(300).collect()
    }
}

fn import_re(source: &str) -> Regex {
    Regex::new(&format!(r##"href="#/import/{}/([0-9a-f]{{32}})">([^<]*)</a>"##, regex::escape(source))).unwrap()
}

fn link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!("{}([0-9a-f]{{32}})", regex::escape(LINK_PREFIX))).unwrap())
}

/// `codex-import:<id>` (from the converters) -> the stored placeholder.
pub fn to_placeholders(html: &str, source: &str) -> String {
    if !html.contains(LINK_PREFIX) {
        return html.to_string();
    }
    link_re().replace_all(html, |c: &regex::Captures| placeholder(source, &c[1])).to_string()
}

/// Text used for a link-to-page block until its target is known.
/// Pages whose links are fixed per transaction (see [`Sink::fix_links`]).
const LINK_BATCH: usize = 25;

pub const LINKED_PAGE: &str = "↗ Linked Notion page";

/// Resolve placeholders in one block's HTML. Returns None when nothing changed.
pub fn fix_text(html: &str, source: &str, resolve: &dyn Fn(&str) -> Option<(String, String)>, final_pass: bool) -> Option<String> {
    fix_text_with(&import_re(source), html, source, resolve, final_pass)
}

/// [`fix_text`] with the source's link pattern compiled once by the caller.
fn fix_text_with(
    re: &Regex,
    html: &str,
    source: &str,
    resolve: &dyn Fn(&str) -> Option<(String, String)>,
    final_pass: bool,
) -> Option<String> {
    if !html.contains(&format!("#/import/{source}/")) {
        return None;
    }
    let out = re
        .replace_all(html, |c: &regex::Captures| {
            let id = &c[1];
            let label = &c[2];
            match resolve(id) {
                Some((pid, title)) => {
                    let label = if label == LINKED_PAGE { format!("↗ {}", escape_html(&title)) } else { label.to_string() };
                    format!("href=\"#/page/{pid}\">{label}</a>")
                }
                None if final_pass => format!("href=\"https://www.notion.so/{id}\" target=\"_blank\" rel=\"noopener\">{label}</a>"),
                None => c[0].to_string(),
            }
        })
        .to_string();
    (out != html).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixes_links() {
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let html = format!("<a href=\"#/import/notion-api/{a}\">{LINKED_PAGE}</a> and <a href=\"#/import/notion-api/{b}\">B</a>");
        let resolve = |id: &str| (id == a).then(|| ("p1".to_string(), "Home & Co".to_string()));
        let partial = fix_text(&html, "notion-api", &resolve, false).unwrap();
        assert_eq!(partial, format!("<a href=\"#/page/p1\">↗ Home &amp; Co</a> and <a href=\"#/import/notion-api/{b}\">B</a>"));
        let done = fix_text(&partial, "notion-api", &resolve, true).unwrap();
        assert!(done.ends_with(&format!("<a href=\"https://www.notion.so/{b}\" target=\"_blank\" rel=\"noopener\">B</a>")));
        assert_eq!(fix_text(&done, "notion-api", &resolve, true), None);
        assert_eq!(
            to_placeholders(&format!("<a href=\"codex-import:{a}\">x</a>"), "notion-api"),
            format!("<a href=\"#/import/notion-api/{a}\">x</a>")
        );
    }

    /// A space the size of a large Notion import, with links waiting to be resolved.
    /// Returns (state, sink, number of pages with links).
    fn linked_space(pages: usize, linked: usize) -> (S, Sink) {
        let dir = std::env::temp_dir().join(format!("codex-sink-{}", db::token()));
        let st = crate::build_state(crate::Config::for_tests(dir)).unwrap();
        let user = User { id: "u".into(), role: "admin".into(), ..Default::default() };
        {
            let conn = st.db();
            conn.execute("INSERT INTO spaces(id,key,name,created_at) VALUES('s','S','S',0)", []).unwrap();
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..pages {
                let id = format!("p{i}");
                let ext = format!("{i:032x}");
                tx.execute(
                    "INSERT INTO pages(id,space_id,title,pos,created_by,created_at,updated_by,updated_at) VALUES(?1,'s',?1,0,'u',0,'u',0)",
                    [&id],
                )
                .unwrap();
                record(&tx, "notion-api", &ext, "s", &id, "page", true, false);
                let text = if i < linked {
                    let target = format!("{:032x}", (i * 7 + 1) % pages);
                    let missing = format!("{:032x}", pages + i);
                    format!("See <a href=\"#/import/notion-api/{target}\">{LINKED_PAGE}</a> and <a href=\"#/import/notion-api/{missing}\">gone</a>")
                } else {
                    "Plain text".to_string()
                };
                let mut snap = vec![];
                for k in 0..4 {
                    let bid = format!("b{i}-{k}");
                    let t = if k == 0 { text.clone() } else { format!("Paragraph {k}") };
                    tx.execute("INSERT INTO blocks(id,page_id,pos,kind,text,ts) VALUES(?1,?2,?3,'p',?4,0)", params![bid, id, k as f64, t]).unwrap();
                    snap.push(Block { id: bid, page_id: id.clone(), pos: k as f64, kind: "p".into(), text: t, ..Default::default() });
                }
                tx.execute(
                    "INSERT INTO page_versions(id,page_id,version,title,snapshot,created_by,created_at) VALUES(?1,?1,1,?1,?2,'u',0)",
                    params![id, serde_json::to_string(&snap).unwrap()],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let sink = Sink::new(st.clone(), user, "s".into(), "notion-api", "Notion".into(), true);
        (st, sink)
    }

    #[test]
    fn fix_links_resolves_blocks_and_published_versions() {
        let (st, sink) = linked_space(40, 10);
        sink.fix_links(false);
        let conn = st.db();
        let text: String = conn.query_row("SELECT text FROM blocks WHERE id='b3-0'", [], |r| r.get(0)).unwrap();
        assert!(text.contains("href=\"#/page/p22\">↗ p22</a>"), "{text}");
        assert!(text.contains("#/import/notion-api/"), "unresolved link kept until the final pass: {text}");
        drop(conn);
        sink.fix_links(true);
        let conn = st.db();
        let text: String = conn.query_row("SELECT text FROM blocks WHERE id='b3-0'", [], |r| r.get(0)).unwrap();
        assert!(!text.contains("#/import/"), "{text}");
        assert!(text.contains("https://www.notion.so/"), "{text}");
        let snap: String = conn.query_row("SELECT snapshot FROM page_versions WHERE page_id='p3'", [], |r| r.get(0)).unwrap();
        assert!(snap.contains("#/page/p22") && !snap.contains("#/import/"), "{snap}");
        let untouched: String = conn.query_row("SELECT text FROM blocks WHERE id='b20-0'", [], |r| r.get(0)).unwrap();
        assert_eq!(untouched, "Plain text");
    }

    /// While links are fixed after a big import, other requests must still get the
    /// database: measure the longest wait for its lock. Run with
    /// `cargo test --release -p codex-server fix_links_at_scale -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn fix_links_at_scale() {
        let (st, sink) = linked_space(16_431, 3_000);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (st2, done2) = (st.clone(), done.clone());
        let prober = std::thread::spawn(move || {
            let mut worst = std::time::Duration::ZERO;
            while !done2.load(std::sync::atomic::Ordering::Relaxed) {
                let t = std::time::Instant::now();
                drop(st2.db());
                worst = worst.max(t.elapsed());
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            worst
        });
        let t = std::time::Instant::now();
        sink.fix_links(true);
        let total = t.elapsed();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let worst = prober.join().unwrap();
        println!("fix_links: {total:?} total, other requests waited at most {worst:?}");
    }
}
