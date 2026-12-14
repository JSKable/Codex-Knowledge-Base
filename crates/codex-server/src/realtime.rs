//! Real-time rooms: one per page/whiteboard/database. Fan-out via a tokio broadcast channel,
//! presence roster, block/element LWW merges persisted to SQLite.

use crate::{api_pages, automation, common::*, db, search, S};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    response::Response,
};
use codex_core::*;
use futures::{SinkExt, StreamExt};
use rusqlite::params;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::broadcast;

pub struct Room {
    pub tx: broadcast::Sender<(String, Arc<str>)>,
    pub peers: HashMap<String, Peer>,
    pub last_update_fire: i64,
}

impl Room {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(2048);
        Room { tx, peers: HashMap::new(), last_update_fire: 0 }
    }
}

/// Send a server-originated message to everyone in a room.
pub fn publish(st: &S, page_id: &str, msg: WsMsg) {
    let rooms = st.rooms.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(room) = rooms.get(page_id) {
        if let Ok(s) = serde_json::to_string(&msg) {
            let _ = room.tx.send((String::new(), Arc::from(s)));
        }
    }
}

pub async fn ws_handler(State(st): State<S>, a: Auth, Path(page_id): Path<String>, ws: WebSocketUpgrade) -> Result<Response, AppError> {
    let acc = {
        let conn = st.db();
        require_view(&conn, &a.user, &page_id)?
    };
    Ok(ws.on_upgrade(move |socket| run(st, socket, a.user, page_id, acc.edit)))
}

async fn run(st: S, socket: WebSocket, user: User, page_id: String, can_edit: bool) {
    let cid = db::uid();
    let peer = Peer { cid: cid.clone(), user_id: user.id.clone(), name: user.name.clone(), color: user.color.clone(), block: None, x: None, y: None };
    let (mut rx, peers, tx) = {
        let mut rooms = st.rooms.lock().unwrap_or_else(|e| e.into_inner());
        let room = rooms.entry(page_id.clone()).or_insert_with(Room::new);
        room.peers.insert(cid.clone(), peer.clone());
        (room.tx.subscribe(), room.peers.values().cloned().collect::<Vec<_>>(), room.tx.clone())
    };
    let send_all = |msg: &WsMsg, from: &str| {
        if let Ok(s) = serde_json::to_string(msg) {
            let _ = tx.send((from.to_string(), Arc::from(s)));
        }
    };
    send_all(&WsMsg::Join { peer: peer.clone() }, &cid);

    let (mut sink, mut stream) = socket.split();
    let welcome = serde_json::to_string(&WsMsg::Welcome { cid: cid.clone(), peers }).unwrap_or_default();
    if sink.send(Message::Text(welcome.into())).await.is_err() {
        return;
    }
    let my = cid.clone();
    let mut forward = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok((from, msg)) => {
                    if from == my {
                        continue;
                    }
                    if sink.send(Message::Text(msg.to_string().into())).await.is_err() {
                        break;
                    }
                }
                // This client fell behind a busy room and missed messages: tell it to
                // refetch authoritative state instead of silently diverging.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let reload = serde_json::to_string(&WsMsg::Reload { from: String::new() }).unwrap_or_default();
                    if sink.send(Message::Text(reload.into())).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    loop {
        tokio::select! {
            _ = &mut forward => break,
            msg = stream.next() => {
                let Some(Ok(msg)) = msg else { break };
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(m) = serde_json::from_str::<WsMsg>(&text) else { continue };
                handle(&st, &page_id, &cid, &user, can_edit, m, &send_all);
            }
        }
    }
    forward.abort();
    let mut rooms = st.rooms.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(room) = rooms.get_mut(&page_id) {
        room.peers.remove(&cid);
        if let Ok(s) = serde_json::to_string(&WsMsg::Leave { cid: cid.clone() }) {
            let _ = room.tx.send((cid.clone(), Arc::from(s)));
        }
        if room.peers.is_empty() {
            rooms.remove(&page_id);
        }
    }
}

fn handle(st: &S, page_id: &str, cid: &str, user: &User, can_edit: bool, m: WsMsg, send_all: &dyn Fn(&WsMsg, &str)) {
    match m {
        WsMsg::Presence { block, x, y, .. } => {
            {
                let mut rooms = st.rooms.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(p) = rooms.get_mut(page_id).and_then(|r| r.peers.get_mut(cid)) {
                    p.block = block.clone();
                    p.x = x;
                    p.y = y;
                }
            }
            send_all(&WsMsg::Presence { from: cid.into(), block, x, y }, cid);
        }
        WsMsg::Burst { emoji, x, y, .. } => {
            let emoji: String = emoji.chars().take(4).collect();
            send_all(&WsMsg::Burst { from: cid.into(), emoji, x, y }, cid);
        }
        WsMsg::Laser { x, y, .. } if x.is_finite() && y.is_finite() => send_all(&WsMsg::Laser { from: cid.into(), x, y }, cid),
        WsMsg::View { x, y, w, h, present, .. } if [x, y, w, h].iter().all(|v| v.is_finite()) => {
            send_all(&WsMsg::View { from: cid.into(), x, y, w, h, present }, cid)
        }
        WsMsg::Block { block, .. } if can_edit => {
            let res = {
                let conn = st.db();
                let r = api_pages::apply_block(&conn, page_id, block, &user.id);
                if r.is_ok() {
                    touch_page(&conn, page_id, &user.id);
                    search::reindex(&conn, page_id);
                    maybe_fire_update(st, &conn, page_id, &user.id);
                }
                r
            };
            if let Ok(b) = res {
                send_all(&WsMsg::Block { from: cid.into(), block: b }, cid);
            }
        }
        WsMsg::BlockDel { id, .. } if can_edit => {
            {
                let conn = st.db();
                let _ = conn.execute("UPDATE blocks SET deleted=1, ts=?3 WHERE id=?1 AND page_id=?2", params![id, page_id, db::now()]);
                touch_page(&conn, page_id, &user.id);
            }
            send_all(&WsMsg::BlockDel { from: cid.into(), id }, cid);
        }
        WsMsg::Title { title, .. } if can_edit => {
            {
                let conn = st.db();
                let _ = conn.execute("UPDATE pages SET title=?2 WHERE id=?1", params![page_id, title]);
                touch_page(&conn, page_id, &user.id);
                search::reindex(&conn, page_id);
            }
            send_all(&WsMsg::Title { from: cid.into(), title }, cid);
        }
        WsMsg::El { el, .. } if can_edit => {
            let res = {
                let conn = st.db();
                let r = api_pages::apply_element(&conn, page_id, el);
                if r.is_ok() {
                    touch_page(&conn, page_id, &user.id);
                }
                r
            };
            if let Ok(el) = res {
                send_all(&WsMsg::El { from: cid.into(), el }, cid);
            }
        }
        WsMsg::ElDel { id, .. } if can_edit => {
            {
                let conn = st.db();
                let _ = conn.execute("UPDATE wb_elements SET deleted=1, ts=?3 WHERE id=?1 AND page_id=?2", params![id, page_id, db::now()]);
            }
            send_all(&WsMsg::ElDel { from: cid.into(), id }, cid);
        }
        WsMsg::DbChanged { .. } => send_all(&WsMsg::DbChanged { from: cid.into() }, cid),
        WsMsg::CommentsChanged { .. } => send_all(&WsMsg::CommentsChanged { from: cid.into() }, cid),
        _ => {}
    }
}

/// Real-time edits arrive per keystroke; run "page updated" automations at most once a minute per page.
fn maybe_fire_update(st: &S, conn: &rusqlite::Connection, page_id: &str, user: &str) {
    let now = db::now();
    let due = {
        let mut rooms = st.rooms.lock().unwrap_or_else(|e| e.into_inner());
        match rooms.get_mut(page_id) {
            Some(r) if now - r.last_update_fire > 60_000 => {
                r.last_update_fire = now;
                true
            }
            _ => false,
        }
    };
    if due {
        automation::fire(st, conn, "page_updated", page_id, user, "");
    }
}
