use crate::{automation, common::*, db, realtime, search, S};
use axum::{
    extract::{Path, State},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

const COLS: &str = "c.id,c.page_id,c.parent_id,c.block_id,c.quote,c.body,c.author_id,COALESCE(u.name,'Someone'),COALESCE(u.color,'#888'),
  c.created_at,c.resolved,c.assignee_id,a.name,c.due,c.done,c.attachments,COALESCE(p.title,''),COALESCE(rb.name,''),c.resolved_at";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Comment> {
    Ok(Comment {
        id: r.get(0)?,
        page_id: r.get(1)?,
        parent_id: r.get(2)?,
        block_id: r.get(3)?,
        quote: r.get(4)?,
        body: r.get(5)?,
        author_id: r.get(6)?,
        author_name: r.get(7)?,
        author_color: r.get(8)?,
        created_at: r.get(9)?,
        resolved: r.get::<_, i64>(10)? != 0,
        assignee_id: r.get(11)?,
        assignee_name: r.get(12)?,
        due: r.get(13)?,
        done: r.get::<_, i64>(14)? != 0,
        attachments: serde_json::from_str(&r.get::<_, String>(15)?).unwrap_or_default(),
        reactions: vec![],
        page_title: r.get(16)?,
        resolved_by_name: r.get(17)?,
        resolved_at: r.get(18)?,
    })
}

pub fn query_comments(conn: &Connection, user: &User, where_sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<Comment> {
    let sql = format!(
        "SELECT {COLS} FROM comments c LEFT JOIN users u ON u.id=c.author_id LEFT JOIN users a ON a.id=c.assignee_id
         LEFT JOIN pages p ON p.id=c.page_id LEFT JOIN users rb ON rb.id=c.resolved_by WHERE {where_sql}"
    );
    let mut list: Vec<Comment> = conn
        .prepare(&sql)
        .and_then(|mut s| s.query_map(args, row).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for c in list.iter_mut() {
        c.reactions = reactions(conn, &c.id, &user.id);
    }
    list
}

fn reactions(conn: &Connection, comment_id: &str, me: &str) -> Vec<Reaction> {
    let rows: Vec<(String, String, String)> = conn
        .prepare("SELECT r.emoji, r.user_id, COALESCE(u.name,'?') FROM reactions r LEFT JOIN users u ON u.id=r.user_id WHERE r.comment_id=?1")
        .and_then(|mut s| s.query_map([comment_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    let mut out: Vec<Reaction> = vec![];
    for (emoji, uid, name) in rows {
        let e = match out.iter_mut().find(|r| r.emoji == emoji) {
            Some(e) => e,
            None => {
                out.push(Reaction { emoji: emoji.clone(), ..Default::default() });
                out.last_mut().unwrap()
            }
        };
        e.count += 1;
        e.mine |= uid == me;
        e.names.push(name);
    }
    out
}

pub async fn list(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<Comment>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    Ok(Json(query_comments(&conn, &a.user, "c.page_id=?1 ORDER BY c.created_at", &[&id])))
}

pub async fn create(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(n): Json<NewComment>) -> R<Comment> {
    let conn = st.db();
    let acc = require_view(&conn, &a.user, &id)?;
    if !acc.comment {
        return Err(forbidden("You can view but not comment on this page"));
    }
    if n.body.trim().is_empty() && n.attachments.is_empty() {
        return Err(bad("Comment is empty"));
    }
    let cid = db::uid();
    conn.execute(
        "INSERT INTO comments(id,page_id,parent_id,block_id,quote,body,author_id,created_at,assignee_id,due,attachments)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            cid,
            id,
            n.parent_id,
            n.block_id,
            n.quote,
            n.body.trim(),
            a.user.id,
            db::now(),
            n.assignee_id,
            n.due,
            serde_json::to_string(&n.attachments)?
        ],
    )?;
    let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
    let link = format!("#/page/{id}?comment={cid}");
    for uid in mentioned_users(&conn, &n.body) {
        if uid != a.user.id {
            notify(&conn, &uid, "mention", &format!("{} mentioned you on {title}", a.user.name), &n.body, &link);
        }
    }
    if let Some(asg) = &n.assignee_id {
        if asg != &a.user.id {
            notify(&conn, asg, "assignment", &format!("{} assigned you a follow-up on {title}", a.user.name), &n.body, &link);
        }
    }
    // commenting on a page means you follow it; people following it hear about the comment
    let _ = conn.execute("INSERT OR IGNORE INTO watches(page_id,user_id) VALUES(?1,?2)", params![id, a.user.id]);
    let mut already: Vec<String> = mentioned_users(&conn, &n.body);
    already.push(a.user.id.clone());
    if let Some(asg) = &n.assignee_id {
        already.push(asg.clone());
    }
    if let Some(parent) = &n.parent_id {
        if let Ok(author) = conn.query_row("SELECT author_id FROM comments WHERE id=?1", [parent], |r| r.get::<_, String>(0)) {
            already.push(author);
        }
    }
    for w in watchers(&conn, &id) {
        if !already.contains(&w) && load_user(&conn, &w).ok().and_then(|u| page_access(&conn, &u, &id).ok()).is_some_and(|acc| acc.view) {
            notify(&conn, &w, "comment", &format!("{} commented on {title}", a.user.name), &n.body, &link);
        }
    }
    // notify the thread starter on replies
    if let Some(parent) = &n.parent_id {
        if let Ok(author) = conn.query_row("SELECT author_id FROM comments WHERE id=?1", [parent], |r| r.get::<_, String>(0)) {
            if author != a.user.id {
                notify(&conn, &author, "reply", &format!("{} replied on {title}", a.user.name), &n.body, &link);
            }
        }
    }
    search::reindex(&conn, &id);
    automation::fire(&st, &conn, "comment_added", &id, &a.user.id, &n.body);
    realtime::publish(&st, &id, WsMsg::CommentsChanged { from: String::new() });
    let c = query_comments(&conn, &a.user, "c.id=?1", &[&cid]).pop().ok_or_else(not_found)?;
    Ok(Json(c))
}

#[derive(Deserialize)]
pub struct CommentUpdate {
    body: Option<String>,
    resolved: Option<bool>,
    assignee_id: Option<Option<String>>,
    due: Option<Option<String>>,
    done: Option<bool>,
}

pub async fn update(State(st): State<S>, a: Auth, Path(cid): Path<String>, Json(u): Json<CommentUpdate>) -> R<Comment> {
    let conn = st.db();
    let (page_id, author): (String, String) =
        conn.query_row("SELECT page_id, author_id FROM comments WHERE id=?1", [&cid], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let acc = require_view(&conn, &a.user, &page_id)?;
    if !acc.comment {
        return Err(forbidden("Comment permission required"));
    }
    if let Some(b) = u.body {
        if author != a.user.id {
            return Err(forbidden("Only the author can edit a comment"));
        }
        conn.execute("UPDATE comments SET body=?2 WHERE id=?1", params![cid, b])?;
    }
    if let Some(r) = u.resolved {
        let (by, at) = if r { (Some(a.user.id.clone()), db::now()) } else { (None, 0) };
        conn.execute("UPDATE comments SET resolved=?2, resolved_by=?3, resolved_at=?4 WHERE id=?1 OR parent_id=?1", params![cid, r as i64, by, at])?;
    }
    if let Some(asg) = u.assignee_id {
        conn.execute("UPDATE comments SET assignee_id=?2 WHERE id=?1", params![cid, asg])?;
        if let Some(uid) = asg.filter(|x| x != &a.user.id) {
            notify(&conn, &uid, "assignment", &format!("{} assigned you a follow-up", a.user.name), "", &format!("#/page/{page_id}?comment={cid}"));
        }
    }
    if let Some(d) = u.due {
        conn.execute("UPDATE comments SET due=?2 WHERE id=?1", params![cid, d])?;
    }
    if let Some(d) = u.done {
        conn.execute("UPDATE comments SET done=?2 WHERE id=?1", params![cid, d as i64])?;
    }
    realtime::publish(&st, &page_id, WsMsg::CommentsChanged { from: String::new() });
    let c = query_comments(&conn, &a.user, "c.id=?1", &[&cid]).pop().ok_or_else(not_found)?;
    Ok(Json(c))
}

pub async fn remove(State(st): State<S>, a: Auth, Path(cid): Path<String>) -> R<Value> {
    let conn = st.db();
    let (page_id, author): (String, String) =
        conn.query_row("SELECT page_id, author_id FROM comments WHERE id=?1", [&cid], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let acc = page_access(&conn, &a.user, &page_id)?;
    if author != a.user.id && !acc.admin {
        return Err(forbidden("Only the author or a space admin can delete this comment"));
    }
    conn.execute("DELETE FROM comments WHERE id=?1 OR parent_id=?1", [&cid])?;
    realtime::publish(&st, &page_id, WsMsg::CommentsChanged { from: String::new() });
    ok()
}

#[derive(Deserialize)]
pub struct React {
    emoji: String,
}

pub async fn react(State(st): State<S>, a: Auth, Path(cid): Path<String>, Json(r): Json<React>) -> R<Value> {
    let conn = st.db();
    let page_id: String = conn.query_row("SELECT page_id FROM comments WHERE id=?1", [&cid], |r| r.get(0))?;
    require_view(&conn, &a.user, &page_id)?;
    let emoji: String = r.emoji.chars().take(4).collect();
    let n = conn.execute("DELETE FROM reactions WHERE comment_id=?1 AND user_id=?2 AND emoji=?3", params![cid, a.user.id, emoji])?;
    if n == 0 {
        conn.execute("INSERT INTO reactions(comment_id,user_id,emoji) VALUES(?1,?2,?3)", params![cid, a.user.id, emoji])?;
    }
    realtime::publish(&st, &page_id, WsMsg::CommentsChanged { from: String::new() });
    Ok(Json(json!({"added": n == 0})))
}
