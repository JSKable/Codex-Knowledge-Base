//! WebSocket room client with presence roster and auto-reconnect.

use crate::api;
use codex_core::*;
use leptos::prelude::*;
use send_wrapper::SendWrapper;
use std::rc::Rc;
use wasm_bindgen::{prelude::Closure, JsCast};
use web_sys::{MessageEvent, WebSocket};

#[derive(Clone, Copy)]
pub struct Live {
    ws: StoredValue<Option<SendWrapper<WebSocket>>>,
    alive: StoredValue<bool>,
    pub peers: RwSignal<Vec<Peer>>,
    pub cid: RwSignal<String>,
    pub connected: RwSignal<bool>,
}

impl Live {
    pub fn send(&self, msg: &WsMsg) {
        self.ws.with_value(|ws| {
            if let Some(ws) = ws {
                if ws.ready_state() == WebSocket::OPEN {
                    if let Ok(s) = serde_json::to_string(msg) {
                        let _ = ws.send_with_str(&s);
                    }
                }
            }
        });
    }

    /// Other participants (excluding this connection).
    pub fn others(&self) -> Vec<Peer> {
        let me = self.cid.get();
        self.peers.get().into_iter().filter(|p| p.cid != me).collect()
    }
}

pub fn connect(page_id: String, on_msg: impl Fn(WsMsg) + 'static) -> Live {
    let live = Live {
        ws: StoredValue::new(None),
        alive: StoredValue::new(true),
        peers: RwSignal::new(vec![]),
        cid: RwSignal::new(String::new()),
        connected: RwSignal::new(false),
    };
    let handler: Rc<dyn Fn(WsMsg)> = Rc::new(on_msg);
    open(live, page_id, SendWrapper::new(handler));
    on_cleanup(move || {
        live.alive.set_value(false);
        live.ws.with_value(|ws| {
            if let Some(ws) = ws {
                let _ = ws.close();
            }
        });
    });
    live
}

fn open(live: Live, page_id: String, handler: SendWrapper<Rc<dyn Fn(WsMsg)>>) {
    let Ok(ws) = WebSocket::new(&api::ws_url(&page_id)) else { return };
    let h = handler.clone();
    let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        let Some(text) = ev.data().as_string() else { return };
        let Ok(msg) = serde_json::from_str::<WsMsg>(&text) else { return };
        match &msg {
            WsMsg::Welcome { cid, peers } => {
                live.cid.set(cid.clone());
                live.peers.set(peers.clone());
            }
            WsMsg::Join { peer } => live.peers.update(|p| {
                p.retain(|x| x.cid != peer.cid);
                p.push(peer.clone());
            }),
            WsMsg::Leave { cid } => live.peers.update(|p| p.retain(|x| &x.cid != cid)),
            WsMsg::Presence { from, block, x, y } => live.peers.update(|p| {
                if let Some(peer) = p.iter_mut().find(|x| &x.cid == from) {
                    peer.block = block.clone();
                    peer.x = *x;
                    peer.y = *y;
                }
            }),
            _ => {}
        }
        (h)(msg);
    });
    ws.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
    onmsg.forget();
    let onopen = Closure::<dyn FnMut()>::new(move || live.connected.set(true));
    ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
    onopen.forget();
    let pid = page_id.clone();
    let onclose = Closure::<dyn FnMut()>::new(move || {
        live.connected.set(false);
        if live.alive.try_get_value().unwrap_or(false) {
            let pid = pid.clone();
            let handler = handler.clone();
            set_timeout(
                move || {
                    if live.alive.try_get_value().unwrap_or(false) {
                        open(live, pid, handler);
                    }
                },
                std::time::Duration::from_millis(1500),
            );
        }
    });
    ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));
    onclose.forget();
    live.ws.set_value(Some(SendWrapper::new(ws)));
}

/// A page's live connection plus fan-out to the components that care about its messages.
#[derive(Clone, Copy)]
pub struct Room {
    pub live: Live,
    subs: StoredValue<Vec<(u32, Callback<WsMsg>)>>,
}

impl Room {
    pub fn open(page_id: String) -> Room {
        let subs: StoredValue<Vec<(u32, Callback<WsMsg>)>> = StoredValue::new(vec![]);
        let live = connect(page_id, move |m| {
            for (_, cb) in subs.try_get_value().unwrap_or_default() {
                cb.run(m.clone());
            }
        });
        Room { live, subs }
    }

    /// Subscribe for the lifetime of the calling component.
    pub fn subscribe(&self, f: impl Fn(WsMsg) + Send + Sync + 'static) {
        let id = (js_sys::Math::random() * 1e9) as u32;
        self.subs.update_value(|v| v.push((id, Callback::new(f))));
        let subs = self.subs;
        on_cleanup(move || {
            subs.try_update_value(|v| v.retain(|(i, _)| *i != id));
        });
    }
}
