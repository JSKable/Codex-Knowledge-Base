use crate::{ai, common::*, db, search, S};
use axum::{
    extract::{Path, State},
    Json,
};
use codex_core::{text::*, *};
use rusqlite::params;
use serde_json::{json, Value};

pub const AI_OFF: &str = "AI features are turned off for this workspace";

fn section_split(blocks: &[Block]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![(String::new(), String::new())];
    for b in blocks {
        let t = strip_html(&b.text);
        if b.kind.starts_with('h') && b.kind.len() == 2 {
            out.push((t, String::new()));
        } else if !t.trim().is_empty() {
            let last = out.last_mut().unwrap();
            last.1.push_str(&t);
            if !t.ends_with(['.', '!', '?']) {
                last.1.push('.');
            }
            last.1.push('\n');
        }
    }
    out.into_iter().filter(|s| !s.1.trim().is_empty()).collect()
}

struct Retrieved {
    sources: Vec<AiSource>,
    passages: Vec<(String, String)>,
}

fn retrieve(st: &S, user: &User, q: &str, k: usize) -> Retrieved {
    let conn = st.db();
    let hits = search::run_search(&conn, user, q, None, None, None, k);
    let mut sources = vec![];
    let mut passages = vec![];
    for h in hits {
        let (_, _, body) = search::page_text(&conn, &h.page_id);
        let body: String = body.chars().take(4000).collect();
        sources.push(AiSource { page_id: h.page_id.clone(), title: h.title.clone(), snippet: h.snippet.clone() });
        passages.push((h.title, body));
    }
    Retrieved { sources, passages }
}

fn page_blocks_checked(st: &S, user: &User, page_id: &str) -> Result<(String, Vec<Block>), AppError> {
    let conn = st.db();
    require_view(&conn, user, page_id)?;
    let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [page_id], |r| r.get(0))?;
    let (_, kind, body) = search::page_text(&conn, page_id);
    let blocks = if kind == "page" || kind == "live" {
        load_blocks(&conn, page_id)
    } else {
        body.lines().map(|l| Block { kind: "p".into(), text: escape_html(l), ..Default::default() }).collect()
    };
    Ok((title, blocks))
}

pub async fn run(State(st): State<S>, a: Auth, Json(req): Json<AiReq>) -> R<AiResp> {
    let ai_on = st.settings().ai_enabled;
    // With AI turned off, only glossary/document lookups for "define" still work.
    if !ai_on && req.op != "define" {
        return Err(forbidden(AI_OFF));
    }
    let claude = ai_on && st.cfg.anthropic_key.is_some();
    let provider = if claude { format!("Claude · {}", st.cfg.ai_model) } else { "Codex local engine".to_string() };
    let mut resp = AiResp { provider: provider.clone(), data: Value::Null, ..Default::default() };
    // the research agent ships to the preview/canary release rings first
    if req.op == "agent" && a.user.ring == "stable" && !a.user.is_admin() {
        return Err(forbidden("The research agent is available to the preview and canary release rings"));
    }
    match req.op.as_str() {
        "ask" | "agent" => {
            let q = req.prompt.trim();
            if q.is_empty() {
                return Err(bad("Ask a question"));
            }
            let mut r = retrieve(&st, &a.user, q, 6);
            if req.op == "agent" {
                // second hop: expand the query with salient terms from the first results
                let joined = r.passages.iter().map(|p| p.1.clone()).collect::<Vec<_>>().join("\n");
                let mut freq: Vec<(String, usize)> = vec![];
                for w in tokens(&joined).into_iter().filter(|w| !is_stopword(w) && w.len() > 4) {
                    match freq.iter_mut().find(|f| f.0 == w) {
                        Some(f) => f.1 += 1,
                        None => freq.push((w, 1)),
                    }
                }
                freq.sort_by(|a, b| b.1.cmp(&a.1));
                let expanded = format!("{q} {}", freq.iter().take(4).map(|f| f.0.clone()).collect::<Vec<_>>().join(" "));
                let r2 = retrieve(&st, &a.user, &expanded, 6);
                for (s, p) in r2.sources.into_iter().zip(r2.passages) {
                    if !r.sources.iter().any(|x| x.page_id == s.page_id) && r.sources.len() < 10 {
                        r.sources.push(s);
                        r.passages.push(p);
                    }
                }
            }
            let mut answered = false;
            if claude && !r.passages.is_empty() {
                let ctx = r
                    .passages
                    .iter()
                    .enumerate()
                    .map(|(i, (t, b))| format!("<source id=\"{}\" title=\"{}\">\n{}\n</source>", i + 1, t, b))
                    .collect::<Vec<_>>()
                    .join("\n");
                let system = if req.op == "agent" {
                    "You are a research agent for a company knowledge base. Produce a concise brief: key findings as bullets, then gaps or contradictions, then recommended next steps. Cite sources inline as [n]. Use only the provided sources."
                } else {
                    "You answer questions using only the provided knowledge-base sources. Be concise. Cite sources inline as [n]. If the sources don't contain the answer, say so."
                };
                if let Ok(t) = ai::claude(&st, system, &format!("{ctx}\n\nQuestion: {q}"), 16000).await {
                    resp.text = t;
                    answered = true;
                }
            }
            if !answered {
                let (text, used) = ai::answer_local(q, &r.passages);
                resp.text = if req.op == "agent" && !r.passages.is_empty() {
                    let briefs = r
                        .passages
                        .iter()
                        .enumerate()
                        .take(5)
                        .map(|(i, (t, b))| format!("• {t}: {} [{}]", ai::summarize_local(b, 1), i + 1))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("Research brief for “{q}” — reviewed {} pages.\n\nKey findings\n{briefs}\n\n{text}", r.passages.len())
                } else {
                    text
                };
                if req.op != "agent" {
                    let keep: Vec<AiSource> = used.iter().filter_map(|i| r.sources.get(*i).cloned()).collect();
                    if !keep.is_empty() {
                        r.sources = keep;
                    }
                }
            }
            resp.sources = r.sources;
        }
        "summarize" => {
            let (title, blocks) = match &req.page_id {
                Some(p) => page_blocks_checked(&st, &a.user, p)?,
                None => ("Selection".into(), vec![Block { kind: "p".into(), text: escape_html(&req.text), ..Default::default() }]),
            };
            let sections = section_split(&blocks);
            let full = sections.iter().map(|(h, b)| format!("{h}\n{b}")).collect::<Vec<_>>().join("\n");
            let mut done = false;
            if claude && !full.trim().is_empty() {
                // recursive: long documents are summarized per chunk, then combined
                let chunks: Vec<String> = full.chars().collect::<Vec<_>>().chunks(24_000).map(|c| c.iter().collect()).collect();
                let mut partials = vec![];
                for c in &chunks {
                    if let Ok(s) = ai::claude(&st, "Summarize the document section as 3-5 crisp bullets. No preamble.", c, 2000).await {
                        partials.push(s);
                    }
                }
                if !partials.is_empty() {
                    let combined = if partials.len() == 1 {
                        partials.remove(0)
                    } else {
                        ai::claude(&st, "Combine these partial summaries into one TL;DR sentence followed by 4-6 bullets.", &partials.join("\n\n"), 2000)
                            .await
                            .unwrap_or_else(|_| partials.join("\n"))
                    };
                    resp.text = combined;
                    done = true;
                }
            }
            if !done {
                resp.text = if full.trim().is_empty() { format!("“{title}” has no text to summarize yet.") } else { ai::summarize_recursive(&sections) };
            }
        }
        "draft" => {
            let mut done = false;
            if claude {
                let sys = "You draft documents for a team wiki. Output only the document using this line format: '# ' title, '## ' headings, '- ' bullets, '1. ' numbered steps, '[ ] ' tasks, plain lines for paragraphs. No code fences.";
                if let Ok(t) = ai::claude(&st, sys, &req.prompt, 16000).await {
                    resp.text = t;
                    done = true;
                }
            }
            if !done {
                resp.text = ai::draft_local(&req.prompt);
            }
        }
        "improve" | "continue" | "shorten" => {
            let mut done = false;
            if claude && !req.text.trim().is_empty() {
                let sys = match req.op.as_str() {
                    "improve" => "Rewrite the text to be clear, concise and professional. Keep meaning. Output only the rewritten text.",
                    "shorten" => "Shorten the text to about half its length. Output only the result.",
                    _ => "Continue the text with 1-3 natural sentences in the same voice. Output only the continuation.",
                };
                if let Ok(t) = ai::claude(&st, sys, &req.text, 4000).await {
                    resp.text = t.trim().to_string();
                    done = true;
                }
            }
            if !done {
                resp.text = match req.op.as_str() {
                    "improve" => ai::improve_local(&req.text),
                    "shorten" => ai::summarize_local(&req.text, (ai::sentences(&req.text).len() / 2).max(1)),
                    _ => String::new(),
                };
                if resp.text.is_empty() {
                    return Err(bad("Continue writing needs a Claude API key (set ANTHROPIC_API_KEY on the server)"));
                }
            }
        }
        "chart" => {
            let data = ai::chart_from_text(&req.text);
            if data["labels"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                return Err(bad("No numbers found. Use lines like “Q1: 120”."));
            }
            resp.text = format!("Chart with {} data points", data["labels"].as_array().map(|a| a.len()).unwrap_or(0));
            resp.data = data;
        }
        "flow" => {
            let data = ai::flow_from_text(&req.text);
            if data["nodes"].as_array().map(|a| a.len() < 2).unwrap_or(true) {
                return Err(bad("Write at least two steps (one per line or separated by “then”)."));
            }
            resp.text = format!("Process flow with {} steps", data["nodes"].as_array().map(|a| a.len()).unwrap_or(0));
            resp.data = data;
        }
        "define" => {
            let term = req.text.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_string();
            let lower = term.to_lowercase();
            let (hit, found) = {
                let conn = st.db();
                let terms = load_glossary(&conn);
                let hit = terms.into_iter().find(|g| g.term.to_lowercase() == lower || g.aliases.iter().any(|x| x.to_lowercase() == lower));
                let found = req.page_id.as_ref().and_then(|p| {
                    let (_, _, body) = search::page_text(&conn, p);
                    ai::find_acronym(&body, &term)
                });
                (hit, found)
            };
            if let Some(g) = hit {
                resp.text = g.definition.clone();
                resp.data = json!({"term": g.term, "source": "glossary"});
            } else {
                match found {
                    Some(f) => {
                        resp.text = format!("{term} = {f}");
                        resp.data = json!({"term": term, "source": "document"});
                    }
                    None if claude => {
                        resp.text = ai::claude(&st, "Define the business/technical term in one sentence. If it's ambiguous, give the most likely meaning in a corporate context.", &term, 300)
                            .await
                            .map_err(bad)?;
                        resp.data = json!({"term": term, "source": "ai"});
                    }
                    None => return Err(bad(format!("“{term}” isn't in the glossary yet"))),
                }
            }
        }
        _ => return Err(bad("Unknown AI operation")),
    }
    Ok(Json(resp))
}

pub fn load_glossary(conn: &rusqlite::Connection) -> Vec<GlossaryTerm> {
    conn.prepare("SELECT id, term, definition, aliases FROM glossary ORDER BY term COLLATE NOCASE")
        .and_then(|mut s| {
            s.query_map([], |r| {
                Ok(GlossaryTerm {
                    id: r.get(0)?,
                    term: r.get(1)?,
                    definition: r.get(2)?,
                    aliases: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                })
            })
            .map(|it| it.flatten().collect())
        })
        .unwrap_or_default()
}

pub async fn glossary(State(st): State<S>, _a: Auth) -> R<Vec<GlossaryTerm>> {
    Ok(Json(load_glossary(&st.db())))
}

pub async fn add_term(State(st): State<S>, a: Auth, Json(t): Json<GlossaryTerm>) -> R<GlossaryTerm> {
    if a.user.role == "guest" {
        return Err(forbidden("Guests cannot edit the glossary"));
    }
    if t.term.trim().is_empty() || t.definition.trim().is_empty() {
        return Err(bad("Term and definition are required"));
    }
    let conn = st.db();
    let id = if t.id.is_empty() { db::uid() } else { t.id.clone() };
    conn.execute(
        "INSERT INTO glossary(id,term,definition,aliases) VALUES(?1,?2,?3,?4)
         ON CONFLICT(id) DO UPDATE SET term=excluded.term, definition=excluded.definition, aliases=excluded.aliases",
        params![id, t.term.trim(), t.definition.trim(), serde_json::to_string(&t.aliases)?],
    )?;
    Ok(Json(GlossaryTerm { id, ..t }))
}

pub async fn delete_term(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    if a.user.role == "guest" {
        return Err(forbidden("Guests cannot edit the glossary"));
    }
    st.db().execute("DELETE FROM glossary WHERE id=?1", [&id])?;
    ok()
}
