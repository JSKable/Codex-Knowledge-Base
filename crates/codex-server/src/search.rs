//! Hybrid search: SQLite FTS5 (BM25, porter stemming) over page bodies, database rows,
//! whiteboard text, comments and attachment names, blended with a semantic re-rank that uses
//! feature-hashed word + character-trigram embeddings (works offline, no model download).

use crate::{common::*, db, S};
use axum::{
    extract::{Query, State},
    Json,
};
use codex_core::{text::*, *};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use std::collections::HashMap;

pub const DIM: usize = 384;

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Light synonym folding so related vocabulary lands near each other.
fn canon(w: &str) -> &str {
    match w {
        "bug" | "defect" | "issue" | "incident" | "outage" => "problem",
        "deploy" | "deployment" | "release" | "ship" | "launch" => "release",
        "doc" | "docs" | "documentation" | "guide" | "manual" | "wiki" => "documentation",
        "meeting" | "sync" | "standup" | "huddle" => "meeting",
        "customer" | "client" | "account" => "customer",
        "money" | "budget" | "cost" | "spend" | "price" | "pricing" => "cost",
        "hire" | "hiring" | "recruit" | "recruiting" | "onboard" | "onboarding" => "people",
        "security" | "secure" | "auth" | "authentication" | "sso" | "password" => "security",
        "goal" | "goals" | "okr" | "okrs" | "objective" | "objectives" => "goal",
        other => other,
    }
}

fn stem(w: &str) -> String {
    let mut s = w.to_string();
    for suf in ["ing", "ed", "es", "s"] {
        if s.len() > suf.len() + 3 && s.ends_with(suf) {
            s.truncate(s.len() - suf.len());
            break;
        }
    }
    s
}

pub fn embed(text: &str) -> Vec<f32> {
    let mut v = vec![0f32; DIM];
    for w in tokens(text) {
        if is_stopword(&w) || w.len() < 2 {
            continue;
        }
        let c = canon(&w).to_string();
        let st = stem(&c);
        let h = fnv(&st);
        let sign = if h & 1 == 0 { 1.0 } else { -1.0 };
        v[(h >> 1) as usize % DIM] += 2.0 * sign;
        let padded: Vec<char> = format!("#{st}#").chars().collect();
        for tri in padded.windows(3) {
            let t: String = tri.iter().collect();
            let h = fnv(&t);
            let sign = if h & 1 == 0 { 1.0 } else { -1.0 };
            v[(h >> 1) as usize % DIM] += 0.5 * sign;
        }
    }
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}
fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Plain-text body for a page of any kind.
pub fn page_text(conn: &Connection, page_id: &str) -> (String, String, String) {
    let (title, kind): (String, String) = conn
        .query_row("SELECT title, kind FROM pages WHERE id=?1", [page_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap_or_default();
    let mut body = String::new();
    match kind.as_str() {
        "whiteboard" => {
            if let Ok(mut s) = conn.prepare("SELECT text FROM wb_elements WHERE page_id=?1 AND deleted=0") {
                if let Ok(it) = s.query_map([page_id], |r| r.get::<_, String>(0)) {
                    for t in it.flatten() {
                        body.push_str(&t);
                        body.push('\n');
                    }
                }
            }
        }
        "database" => {
            if let Ok(mut s) = conn.prepare("SELECT vals FROM db_rows WHERE db_id=?1") {
                if let Ok(it) = s.query_map([page_id], |r| r.get::<_, String>(0)) {
                    for t in it.flatten() {
                        if let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(&t) {
                            for v in m.values() {
                                if let Some(s) = v.as_str() {
                                    body.push_str(s);
                                    body.push(' ');
                                }
                            }
                        }
                        body.push('\n');
                    }
                }
            }
        }
        _ => {
            for b in load_blocks(conn, page_id) {
                let t = strip_html(&b.text);
                if !t.is_empty() {
                    body.push_str(&t);
                    body.push('\n');
                }
                if let Some(c) = b.props.get("plain").and_then(|c| c.as_str()) {
                    body.push_str(c);
                    body.push('\n');
                }
                if let Some(c) = b.props.get("caption").and_then(|c| c.as_str()) {
                    body.push_str(c);
                    body.push('\n');
                }
            }
        }
    }
    (title, kind, body)
}

pub fn reindex(conn: &Connection, page_id: &str) {
    let (title, _kind, body) = page_text(conn, page_id);
    let labels = page_labels(conn, page_id).join(" ");
    let _ = conn.execute("DELETE FROM search_idx WHERE page_id=?1", [page_id]);
    let _ = conn.execute(
        "INSERT INTO search_idx(page_id,source,title,body) VALUES(?1,'page',?2,?3)",
        params![page_id, title, format!("{body}\n{labels}")],
    );
    // comments and attachments are indexed as separate sources
    if let Ok(mut s) = conn.prepare("SELECT body, attachments FROM comments WHERE page_id=?1") {
        let rows: Vec<(String, String)> =
            s.query_map([page_id], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default();
        let comments = rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>().join("\n");
        let attachments: Vec<String> = rows
            .iter()
            .flat_map(|r| serde_json::from_str::<Vec<Attachment>>(&r.1).unwrap_or_default())
            .map(|a| a.name)
            .collect();
        if !comments.is_empty() {
            let _ = conn.execute("INSERT INTO search_idx(page_id,source,title,body) VALUES(?1,'comment',?2,?3)", params![page_id, title, comments]);
        }
        if !attachments.is_empty() {
            let _ = conn.execute(
                "INSERT INTO search_idx(page_id,source,title,body) VALUES(?1,'attachment',?2,?3)",
                params![page_id, title, attachments.join("\n")],
            );
        }
    }
    let v = embed(&format!("{title} {title} {labels} {body}"));
    let _ = conn.execute(
        "INSERT INTO vectors(page_id,vec) VALUES(?1,?2) ON CONFLICT(page_id) DO UPDATE SET vec=excluded.vec",
        params![page_id, to_blob(&v)],
    );
}

pub fn reindex_all(conn: &Connection) {
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM pages")
        .and_then(|mut s| s.query_map([], |r| r.get(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for id in ids {
        reindex(conn, &id);
    }
}

fn fts_query(q: &str) -> String {
    tokens(q)
        .into_iter()
        .filter(|w| !is_stopword(w))
        .map(|w| format!("\"{w}\"*"))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub fn snippet_for(body: &str, q: &str) -> String {
    const LEN: usize = 200;
    let terms: Vec<String> = tokens(q).into_iter().filter(|w| !is_stopword(w)).collect();
    let idx = terms.iter().filter_map(|t| codex_core::text::find_ignore_case(body, t).map(|m| m.0)).min().unwrap_or(0);
    // Start at the beginning of the block (line) that matched; deep into a long block,
    // start at a word about 60 characters before the match instead.
    let line_start = body[..idx].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut start = line_start;
    let mut cut_front = false;
    if body[line_start..idx].chars().count() > 100 {
        let near = body[..idx].char_indices().rev().nth(60).map(|(i, _)| i).unwrap_or(line_start);
        start = body[near..idx]
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map(|(w, c)| near + w + c.len_utf8())
            .unwrap_or(near);
        cut_front = true;
    }
    // Blocks read as sentences, not as fragments glued with separators.
    let mut text = String::new();
    for (i, line) in body[start..].split('\n').map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        if i > 0 {
            if !text.ends_with(['.', '!', '?', ':', ';']) {
                text.push('.');
            }
            text.push(' ');
        }
        text.push_str(line);
        if text.chars().count() >= LEN {
            break;
        }
    }
    let mut out: String = text.chars().take(LEN).collect();
    let cut_back = text.chars().count() > LEN;
    if cut_back {
        if let Some(w) = out.rfind(char::is_whitespace) {
            out.truncate(w);
        }
        out = out.trim_end_matches(|c: char| c.is_ascii_punctuation()).to_string();
    }
    format!("{}{out}{}", if cut_front { "…" } else { "" }, if cut_back { "…" } else { "" })
}

/// Core search used by the API and the AI retriever.
/// Extra filters for the search page: who wrote or last edited it, and how recently.
#[derive(Default, Clone)]
pub struct More<'a> {
    pub author: Option<&'a str>,
    /// only pages changed at or after this time (ms)
    pub since: Option<i64>,
}

impl More<'_> {
    fn keeps(&self, m: &PageMeta) -> bool {
        self.author.is_none_or(|a| m.created_by == a || m.updated_by == a) && self.since.is_none_or(|t| m.updated_at >= t)
    }
}

pub fn run_search(conn: &Connection, user: &User, q: &str, space: Option<&str>, label: Option<&str>, kind: Option<&str>, limit: usize) -> Vec<SearchHit> {
    run_search_more(conn, user, q, space, label, kind, &More::default(), limit)
}

#[allow(clippy::too_many_arguments)]
pub fn run_search_more(conn: &Connection, user: &User, q: &str, space: Option<&str>, label: Option<&str>, kind: Option<&str>, more: &More, limit: usize) -> Vec<SearchHit> {
    let mut scores: HashMap<String, (f64, String, String)> = HashMap::new(); // page -> (score, source, snippet)
    let fq = fts_query(q);
    if !fq.is_empty() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT page_id, source, body, bm25(search_idx, 0.0, 0.0, 8.0, 1.0) FROM search_idx WHERE search_idx MATCH ?1 ORDER BY 4 LIMIT 200",
        ) {
            if let Ok(rows) = stmt.query_map([&fq], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, f64>(3)?))) {
                for (pid, source, body, bm) in rows.flatten() {
                    let s = -bm; // bm25 is lower-is-better
                    let e = scores.entry(pid).or_insert((0.0, source.clone(), String::new()));
                    if s > e.0 {
                        *e = (s, source, snippet_for(&body, q));
                    }
                }
            }
        }
    }
    // semantic pass over all vectors
    let qv = embed(q);
    if let Ok(mut stmt) = conn.prepare("SELECT page_id, vec FROM vectors") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))) {
            for (pid, blob) in rows.flatten() {
                let sim = cosine(&qv, &from_blob(&blob)) as f64;
                if sim > 0.18 {
                    let e = scores.entry(pid).or_insert((0.0, "page".into(), String::new()));
                    e.0 += sim * 12.0;
                }
            }
        }
    }
    let mut hits: Vec<SearchHit> = vec![];
    for (pid, (score, source, mut snippet)) in scores {
        let Ok(meta) = load_page(conn, &pid) else { continue };
        if meta.archived {
            continue;
        }
        if space.is_some_and(|s| s != meta.space_id) || kind.is_some_and(|k| k != meta.kind) {
            continue;
        }
        if label.is_some_and(|l| !meta.labels.iter().any(|x| x == l)) || !more.keeps(&meta) {
            continue;
        }
        if !page_access(conn, user, &pid).map(|a| a.view).unwrap_or(false) {
            continue;
        }
        if snippet.is_empty() {
            let (_, _, body) = page_text(conn, &pid);
            snippet = snippet_for(&body, q);
        }
        let space_name: String = conn.query_row("SELECT name FROM spaces WHERE id=?1", [&meta.space_id], |r| r.get(0)).optional().ok().flatten().unwrap_or_default();
        let title_boost = if meta.title.to_lowercase().contains(&q.to_lowercase()) { 5.0 } else { 0.0 };
        hits.push(SearchHit {
            page_id: pid,
            title: meta.title,
            kind: meta.kind,
            space_name,
            snippet,
            score: score + title_boost,
            source,
            labels: meta.labels,
            updated_by_name: user_name(conn, &meta.updated_by),
            updated_at: meta.updated_at,
        });
    }
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(limit);
    hits
}

#[derive(Deserialize)]
pub struct SearchQ {
    q: String,
    space: Option<String>,
    label: Option<String>,
    kind: Option<String>,
    /// user id: pages they created or last edited
    author: Option<String>,
    /// only pages changed in the last N days (empty: any time)
    days: Option<String>,
}

pub async fn search(State(st): State<S>, a: Auth, Query(q): Query<SearchQ>) -> R<Vec<SearchHit>> {
    let conn = st.db();
    let some = |v: &Option<String>| v.as_deref().filter(|s| !s.is_empty()).map(String::from);
    let (label, author, space, kind) = (some(&q.label), some(&q.author), some(&q.space), some(&q.kind));
    let more = More { author: author.as_deref(), since: q.days.as_deref().and_then(|d| d.parse::<i64>().ok()).filter(|d| *d > 0).map(|d| db::now() - d * 86_400_000) };
    let hits = if q.q.trim().is_empty() {
        // browse by filters alone: newest first
        if label.is_none() && author.is_none() {
            return Ok(Json(vec![]));
        }
        let pages = match &label {
            Some(l) => query_pages(&conn, &a.user, "archived=0 AND id IN (SELECT page_id FROM labels WHERE label=?1) ORDER BY updated_at DESC", &[l]),
            None => query_pages(&conn, &a.user, "archived=0 AND (created_by=?1 OR updated_by=?1) ORDER BY updated_at DESC LIMIT 200", &[&author.as_deref().unwrap_or_default()]),
        };
        pages
            .into_iter()
            .filter(|p| more.keeps(p) && space.as_ref().is_none_or(|s| *s == p.space_id) && kind.as_ref().is_none_or(|k| *k == p.kind))
            .take(40)
            .map(|p| {
                let space_name: String = conn.query_row("SELECT name FROM spaces WHERE id=?1", [&p.space_id], |r| r.get(0)).optional().ok().flatten().unwrap_or_default();
                let (_, _, body) = page_text(&conn, &p.id);
                SearchHit {
                    snippet: body.chars().take(160).collect::<String>().trim().to_string(),
                    updated_by_name: user_name(&conn, &p.updated_by),
                    updated_at: p.updated_at,
                    page_id: p.id,
                    title: p.title,
                    kind: p.kind,
                    space_name,
                    score: 1.0,
                    source: if label.is_some() { "label".into() } else { "page".into() },
                    labels: p.labels,
                }
            })
            .collect()
    } else {
        run_search_more(&conn, &a.user, &q.q, space.as_deref(), label.as_deref(), kind.as_deref(), &more, 40)
    };
    Ok(Json(hits))
}

#[cfg(test)]
mod tests {
    use super::snippet_for;

    #[test]
    fn snippet_survives_text_whose_lowercase_changes_length() {
        // 'İ' lowercases to two chars (3 bytes vs 2), so byte offsets in the lowercased
        // text no longer line up with the original.
        let body = format!("{}deploy runbook", "İ".repeat(80));
        let s = snippet_for(&body, "runbook");
        assert!(s.contains("runbook"), "{s}");
    }

    #[test]
    fn snippet_starts_near_the_match() {
        let body = format!("{} needle here", "word ".repeat(100));
        let s = snippet_for(&body, "needle");
        assert!(s.starts_with('…') && s.contains("needle here"), "{s}");
    }
}
