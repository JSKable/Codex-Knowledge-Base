//! Rule engine: event triggers and scheduled sweeps with conditions and actions, batch-capped
//! at 1,500 entities per execution branch, plus a plain-language rule parser.

use crate::{ai, api_pages, common::*, db, S};
use axum::{
    extract::{Path, State},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

fn rule_row(r: &rusqlite::Row) -> rusqlite::Result<Rule> {
    Ok(Rule {
        id: r.get(0)?,
        name: r.get(1)?,
        enabled: r.get::<_, i64>(2)? != 0,
        trigger: r.get(3)?,
        conditions: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
        actions: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
        source_text: r.get(6)?,
        created_at: r.get(7)?,
        last_run: r.get(8)?,
        run_count: r.get(9)?,
    })
}

const RULE_COLS: &str = "id,name,enabled,trigger,conditions,actions,source_text,created_at,last_run,run_count";

fn load_rules(conn: &Connection, trigger: Option<&str>) -> Vec<Rule> {
    let (sql, arg) = match trigger {
        Some(t) => (format!("SELECT {RULE_COLS} FROM rules WHERE enabled=1 AND trigger=?1"), t.to_string()),
        None => (format!("SELECT {RULE_COLS} FROM rules WHERE ?1=?1 ORDER BY created_at DESC"), String::new()),
    };
    conn.prepare(&sql).and_then(|mut s| s.query_map([arg], rule_row).map(|it| it.flatten().collect())).unwrap_or_default()
}

fn matches(conn: &Connection, rule: &Rule, page: &PageMeta, extra: &str) -> bool {
    rule.conditions.iter().all(|c| {
        let v = c.value.trim().to_lowercase();
        match c.field.as_str() {
            "space" => {
                let (key, name): (String, String) = conn
                    .query_row("SELECT key, name FROM spaces WHERE id=?1", [&page.space_id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap_or_default();
                page.space_id == c.value || key.to_lowercase() == v || name.to_lowercase() == v
            }
            "label" => page.labels.iter().any(|l| *l == v) || extra.to_lowercase() == v,
            "title_contains" => page.title.to_lowercase().contains(&v),
            "kind" => page.kind == v,
            "status" => page.status == v,
            "stale_days" => {
                let days: i64 = v.parse().unwrap_or(0);
                page.updated_at < db::now() - days * 86_400_000
            }
            "text_contains" => extra.to_lowercase().contains(&v),
            _ => true,
        }
    })
}

/// Execute actions for one page. Returns a short description.
fn act(st: &S, conn: &Connection, rule: &Rule, page: &PageMeta, actor: &str) -> String {
    let mut did = vec![];
    let link = format!("#/page/{}", page.id);
    for a in &rule.actions {
        match a.kind.as_str() {
            "notify" => {
                let targets: Vec<String> = match a.value.trim() {
                    "author" | "owner" | "" => vec![page.created_by.clone()],
                    "admins" => conn
                        .prepare("SELECT id FROM users WHERE role='admin' AND disabled=0")
                        .and_then(|mut s| s.query_map([], |r| r.get(0)).map(|it| it.flatten().collect()))
                        .unwrap_or_default(),
                    "watchers" => conn
                        .prepare("SELECT user_id FROM stars WHERE page_id=?1")
                        .and_then(|mut s| s.query_map([&page.id], |r| r.get(0)).map(|it| it.flatten().collect()))
                        .unwrap_or_default(),
                    other => mentioned_users(conn, &format!("@{}", other.trim_start_matches('@'))),
                };
                // Say what happened to which page; the rule is the "why", in the body.
                let what = match rule.trigger.as_str() {
                    "page_created" => "New page",
                    "page_updated" => "Updated",
                    "page_published" => "Published",
                    "comment_added" => "New comment on",
                    "label_added" => "Labeled",
                    "row_created" => "New row in",
                    _ => "Reminder:",
                };
                let title = format!("{what} “{}”", page.title);
                let body = format!("From the automation “{}”", rule.name);
                for t in &targets {
                    if t != actor || rule.trigger == "schedule" {
                        notify(conn, t, "automation", &title, &body, &link);
                    }
                }
                did.push(format!("notified {}", targets.len()));
            }
            "add_label" | "remove_label" => {
                let l = a.value.trim().to_lowercase().replace(' ', "-");
                if a.kind == "add_label" {
                    let _ = conn.execute("INSERT OR IGNORE INTO labels(page_id,label) VALUES(?1,?2)", params![page.id, l]);
                } else {
                    let _ = conn.execute("DELETE FROM labels WHERE page_id=?1 AND label=?2", params![page.id, l]);
                }
                did.push(format!("{} {l}", a.kind.replace('_', " ")));
            }
            "archive" => {
                if !page.archived {
                    let _ = api_pages::archive_tree(conn, &page.id, true);
                    audit(conn, "automation", "page.archive", &page.id, &rule.name, "");
                    did.push("archived".into());
                }
            }
            "publish" => {
                if page.kind == "page" {
                    let _ = api_pages::snapshot(conn, &page.id, actor, &format!("Published by rule “{}”", rule.name));
                    did.push("published".into());
                }
            }
            "move" => {
                let target: Option<String> = conn
                    .query_row("SELECT id FROM spaces WHERE id=?1 OR lower(key)=lower(?1) OR lower(name)=lower(?1)", [a.value.trim()], |r| r.get(0))
                    .ok();
                if let Some(t) = target {
                    let _ = conn.execute("UPDATE pages SET space_id=?2, parent_id=NULL WHERE id=?1", params![page.id, t]);
                    did.push("moved".into());
                }
            }
            "webhook" => {
                let url = a.value.trim().to_string();
                if url.starts_with("https://") || url.starts_with("http://") {
                    let payload = json!({
                        "rule": rule.name, "event": rule.trigger,
                        "page": {"id": page.id, "title": page.title, "url": format!("{}/{}", st.cfg.public_url, link)},
                    });
                    let http = st.http.clone();
                    tokio::spawn(async move {
                        let _ = http.post(url).json(&payload).send().await;
                    });
                    did.push("webhook sent".into());
                }
            }
            _ => {}
        }
    }
    did.join(", ")
}

fn record_run(conn: &Connection, rule: &Rule, affected: usize, status: &str, detail: &str) {
    let now = db::now();
    let _ = conn.execute(
        "INSERT INTO rule_runs(id,rule_id,at,affected,status,detail) VALUES(?1,?2,?3,?4,?5,?6)",
        params![db::uid(), rule.id, now, affected as i64, status, detail],
    );
    let _ = conn.execute("UPDATE rules SET last_run=?2, run_count=run_count+1 WHERE id=?1", params![rule.id, now]);
}

/// Event entry point (called from handlers with the db lock held).
pub fn fire(st: &S, conn: &Connection, trigger: &str, page_id: &str, actor: &str, extra: &str) {
    let rules = load_rules(conn, Some(trigger));
    if rules.is_empty() {
        return;
    }
    let Ok(page) = load_page(conn, page_id) else { return };
    for rule in rules {
        if matches(conn, &rule, &page, extra) {
            let detail = act(st, conn, &rule, &page, actor);
            record_run(conn, &rule, 1, "ok", &format!("{}: {detail}", page.title));
        }
    }
}

/// Sweep: evaluate a rule against every page (bulk archival, batch labelling, reminders).
pub fn sweep(st: &S, conn: &Connection, rule: &Rule, actor: &str) -> (usize, bool) {
    let pages: Vec<PageMeta> = conn
        .prepare(&format!("SELECT {PAGE_COLS} FROM pages WHERE archived=0 ORDER BY updated_at"))
        .and_then(|mut s| s.query_map([], page_row).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    let mut n = 0;
    let mut truncated = false;
    for mut p in pages {
        p.labels = page_labels(conn, &p.id);
        if !matches(conn, rule, &p, "") {
            continue;
        }
        if n >= MAX_BATCH {
            truncated = true;
            break;
        }
        act(st, conn, rule, &p, actor);
        n += 1;
    }
    let detail = if truncated {
        format!("Processed {n} pages (batch limit {MAX_BATCH} reached; remaining pages run next sweep)")
    } else {
        format!("Processed {n} pages")
    };
    record_run(conn, rule, n, if truncated { "partial" } else { "ok" }, &detail);
    (n, truncated)
}

pub fn start_scheduler(st: S) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let conn = st.db();
            for rule in load_rules(&conn, Some("schedule")) {
                sweep(&st, &conn, &rule, "automation");
            }
            // expire stale sessions and elevations
            let _ = conn.execute("DELETE FROM sessions WHERE expires_at>0 AND expires_at<?1", [db::now()]);
        }
    });
}

// ---------------------------------------------------------------- plain language parsing

pub fn parse_text(conn: &Connection, text: &str) -> Rule {
    let t = text.trim();
    let l = t.to_lowercase();
    let quoted = |after: &str| -> Option<String> {
        // offsets must come from `t` itself: `l` (lowercased) can have different byte lengths
        let (_, idx) = codex_core::text::find_ignore_case(t, after)?;
        let rest = t[idx..].trim_start();
        let rest = rest.trim_start_matches(|c: char| c == ':' || c.is_whitespace());
        if let Some(q) = rest.strip_prefix(['"', '\'', '“', '‘']) {
            let end = q.find(['"', '\'', '”', '’'])?;
            Some(q[..end].to_string())
        } else {
            rest.split(|c: char| c.is_whitespace() || c == ',' || c == '.').next().map(|s| s.to_string()).filter(|s| !s.is_empty())
        }
    };
    let num_before = |word: &str| -> Option<i64> {
        let idx = l.find(word)?;
        l[..idx].split_whitespace().last()?.parse().ok()
    };
    let mut rule = Rule { enabled: true, source_text: t.to_string(), ..Default::default() };

    // trigger
    let stale = num_before("days").or_else(|| num_before("day")).filter(|_| {
        l.contains("not updated") || l.contains("not been updated") || l.contains("older than") || l.contains("stale") || l.contains("untouched") || l.contains("haven't been")
    });
    rule.trigger = if stale.is_some() || l.contains("every day") || l.contains("daily") || l.contains("weekly") || l.contains("every week") {
        "schedule"
    } else if l.contains("published") || l.contains("is publish") {
        "page_published"
    } else if l.contains("comment") {
        "comment_added"
    } else if l.contains("labeled") || l.contains("labelled") || l.contains("tagged") {
        "label_added"
    } else if l.contains("row") || l.contains("task is added") || l.contains("record") || l.contains("task is created") {
        "row_created"
    } else if l.contains("created") || l.contains("new page") || l.contains("is added") {
        "page_created"
    } else if l.contains("updated") || l.contains("edited") || l.contains("changed") {
        "page_updated"
    } else {
        "page_created"
    }
    .to_string();

    // conditions
    if let Some(d) = stale {
        rule.conditions.push(RuleCondition { field: "stale_days".into(), value: d.to_string() });
    }
    let spaces: Vec<(String, String, String)> = conn
        .prepare("SELECT id, key, name FROM spaces WHERE archived=0")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (id, key, name) in &spaces {
        let n = name.to_lowercase();
        if l.contains(&format!("in {n}")) || l.contains(&format!("in the {n}")) || l.contains(&format!("in {} ", key.to_lowercase())) || l.ends_with(&format!("in {}", key.to_lowercase())) {
            rule.conditions.push(RuleCondition { field: "space".into(), value: id.clone() });
            break;
        }
    }
    for kw in ["labeled", "labelled", "tagged", "with label", "with the label"] {
        if let Some(v) = quoted(kw) {
            let v = v.trim_start_matches("as ").to_string();
            if !["as", "with"].contains(&v.as_str()) {
                rule.conditions.push(RuleCondition { field: "label".into(), value: v.to_lowercase() });
                break;
            }
        }
    }
    for kw in ["titled", "title contains", "with title"] {
        if let Some(v) = quoted(kw) {
            rule.conditions.push(RuleCondition { field: "title_contains".into(), value: v });
            break;
        }
    }
    if l.contains("mentions") || l.contains("containing") {
        if let Some(v) = quoted("mentions").or_else(|| quoted("containing")) {
            rule.conditions.push(RuleCondition { field: "text_contains".into(), value: v });
        }
    }
    for (kw, kind) in [("whiteboard", "whiteboard"), ("database", "database"), ("live doc", "live")] {
        if l.contains(kw) {
            rule.conditions.push(RuleCondition { field: "kind".into(), value: kind.into() });
        }
    }

    // actions
    if l.contains("notify") || l.contains("alert") || l.contains("tell") || l.contains("remind") || l.contains("ping") || l.contains("email") {
        let who = if l.contains("admin") {
            "admins".to_string()
        } else if l.contains("watcher") || l.contains("follower") {
            "watchers".to_string()
        } else if let Some(i) = t.find('@') {
            t[i + 1..].split(|c: char| c.is_whitespace() || c == ',' || c == '.').next().unwrap_or("").to_string()
        } else {
            "author".to_string()
        };
        rule.actions.push(RuleAction { kind: "notify".into(), value: who });
    }
    if l.contains("archive") {
        rule.actions.push(RuleAction { kind: "archive".into(), value: String::new() });
    }
    if l.contains(" publish") && rule.trigger != "page_published" {
        rule.actions.push(RuleAction { kind: "publish".into(), value: String::new() });
    }
    for kw in ["add label", "add the label", "add a label", "label it", "label them", "tag it", "tag them", "add tag"] {
        if let Some(v) = quoted(kw) {
            let v = v.trim_start_matches("as").trim().to_string();
            let v = if v.is_empty() || v == "as" || v == "with" { quoted(&format!("{kw} as")).unwrap_or_default() } else { v };
            if !v.is_empty() {
                rule.actions.push(RuleAction { kind: "add_label".into(), value: v.to_lowercase() });
                break;
            }
        }
    }
    if let Some(i) = l.find("https://").or_else(|| l.find("http://")) {
        let url = t[i..].split_whitespace().next().unwrap_or("").trim_end_matches(['.', ',']).to_string();
        rule.actions.push(RuleAction { kind: "webhook".into(), value: url });
    }
    if let Some(v) = quoted("move to").or_else(|| quoted("move them to")).or_else(|| quoted("move it to")) {
        let v = v.trim_start_matches("the ").to_string();
        rule.actions.push(RuleAction { kind: "move".into(), value: v });
    }
    let mut name: String = t.chars().take(60).collect();
    if t.chars().count() > 60 {
        name.push('…');
    }
    rule.name = name;
    rule
}

#[derive(Deserialize)]
pub struct ParseReq {
    text: String,
}

pub async fn parse(State(st): State<S>, a: Auth, Json(p): Json<ParseReq>) -> R<Rule> {
    require_admin(&a)?;
    let rule = {
        let conn = st.db();
        parse_text(&conn, &p.text)
    };
    if rule.actions.is_empty() && st.cfg.anthropic_key.is_some() && st.settings().ai_enabled {
        let sys = "Convert the instruction into JSON: {\"trigger\": one of page_created|page_updated|page_published|comment_added|label_added|row_created|schedule, \"conditions\": [{\"field\": space|label|title_contains|kind|status|stale_days|text_contains, \"value\": string}], \"actions\": [{\"kind\": notify|add_label|remove_label|archive|publish|webhook|move, \"value\": string}]}. notify value is author|admins|watchers|<handle>. Output JSON only.";
        if let Ok(txt) = ai::claude(&st, sys, &p.text, 2000).await {
            let start = txt.find('{').unwrap_or(0);
            let end = txt.rfind('}').map(|e| e + 1).unwrap_or(txt.len());
            if let Ok(v) = serde_json::from_str::<Value>(&txt[start..end]) {
                let mut r = rule.clone();
                r.trigger = v["trigger"].as_str().unwrap_or(&r.trigger).to_string();
                r.conditions = serde_json::from_value(v["conditions"].clone()).unwrap_or_default();
                r.actions = serde_json::from_value(v["actions"].clone()).unwrap_or_default();
                return Ok(Json(r));
            }
        }
    }
    if rule.actions.is_empty() {
        return Err(bad("I couldn't find an action. Try: “When a page is published in Engineering, notify admins” or “Archive pages not updated in 180 days”."));
    }
    Ok(Json(rule))
}

pub async fn list(State(st): State<S>, a: Auth) -> R<Vec<Rule>> {
    require_admin(&a)?;
    Ok(Json(load_rules(&st.db(), None)))
}

pub async fn create(State(st): State<S>, a: Auth, Json(r): Json<Rule>) -> R<Rule> {
    require_admin(&a)?;
    if r.actions.is_empty() {
        return Err(bad("A rule needs at least one action"));
    }
    let conn = st.db();
    let id = db::uid();
    conn.execute(
        "INSERT INTO rules(id,name,enabled,trigger,conditions,actions,source_text,created_by,created_at) VALUES(?1,?2,1,?3,?4,?5,?6,?7,?8)",
        params![id, r.name, r.trigger, serde_json::to_string(&r.conditions)?, serde_json::to_string(&r.actions)?, r.source_text, a.user.id, db::now()],
    )?;
    audit(&conn, &a.user.id, "automation.create", &id, &r.name, &a.ip);
    Ok(Json(conn.query_row(&format!("SELECT {RULE_COLS} FROM rules WHERE id=?1"), [&id], rule_row)?))
}

pub async fn update(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<Rule>) -> R<Rule> {
    require_admin(&a)?;
    let conn = st.db();
    conn.execute(
        "UPDATE rules SET name=?2, enabled=?3, trigger=?4, conditions=?5, actions=?6 WHERE id=?1",
        params![id, r.name, r.enabled as i64, r.trigger, serde_json::to_string(&r.conditions)?, serde_json::to_string(&r.actions)?],
    )?;
    audit(&conn, &a.user.id, "automation.update", &id, &format!("enabled={}", r.enabled), &a.ip);
    Ok(Json(conn.query_row(&format!("SELECT {RULE_COLS} FROM rules WHERE id=?1"), [&id], rule_row)?))
}

pub async fn remove(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    conn.execute("DELETE FROM rules WHERE id=?1", [&id])?;
    audit(&conn, &a.user.id, "automation.delete", &id, "", &a.ip);
    ok()
}

pub async fn run_now(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    let rule = conn.query_row(&format!("SELECT {RULE_COLS} FROM rules WHERE id=?1"), [&id], rule_row)?;
    let (n, truncated) = sweep(&st, &conn, &rule, &a.user.id);
    audit(&conn, &a.user.id, "automation.run", &id, &format!("{n} affected"), &a.ip);
    Ok(Json(json!({"affected": n, "truncated": truncated})))
}

pub async fn runs(State(st): State<S>, a: Auth) -> R<Vec<RuleRun>> {
    require_admin(&a)?;
    let conn = st.db();
    let mut stmt = conn.prepare(
        "SELECT r.id, r.rule_id, COALESCE(u.name,'(deleted)'), r.at, r.affected, r.status, r.detail FROM rule_runs r LEFT JOIN rules u ON u.id=r.rule_id ORDER BY r.at DESC LIMIT 100",
    )?;
    let rows = stmt
        .query_map([], |r| Ok(RuleRun { id: r.get(0)?, rule_id: r.get(1)?, rule_name: r.get(2)?, at: r.get(3)?, affected: r.get(4)?, status: r.get(5)?, detail: r.get(6)? }))?
        .flatten()
        .collect();
    Ok(Json(rows))
}

#[cfg(test)]
mod unicode_tests {
    #[test]
    fn parse_text_survives_text_whose_lowercase_changes_length() {
        let conn = crate::db::open(std::path::Path::new(":memory:")).unwrap();
        let r = super::parse_text(&conn, "When an İİİİ page is titled \"İncident review\", notify the owner");
        assert_eq!(r.conditions.iter().find(|c| c.field == "title_contains").map(|c| c.value.as_str()), Some("İncident review"));
    }
}
