//! Infinite collaborative whiteboard: pan/zoom SVG canvas, stickies, shapes, connectors,
//! freehand pen, stickers, frames, media, live cursors, emoji bursts and sticky→task.

use crate::{api, blocks_view::media_src, icons::Icon, realtime::Room, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen::JsCast;

const STICKERS: [&str; 16] = ["👍", "❤️", "🎉", "🔥", "⭐", "✅", "❓", "💡", "🚀", "👀", "😂", "🙌", "⚠️", "📌", "🎯", "💯"];
const BURSTS: [&str; 6] = ["🎉", "👏", "❤️", "🔥", "😂", "🚀"];
const SHAPE_COLORS: [&str; 8] = ["#ffffff", "#e0e7ff", "#fce7f3", "#dcfce7", "#fef9c3", "#ffedd5", "#e2e8f0", "#1e293b"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Select,
    Hand,
    Sticky,
    Rect,
    Ellipse,
    Diamond,
    Text,
    Arrow,
    Pen,
    Sticker,
    Frame,
}

#[derive(Clone, Debug)]
enum Drag {
    None,
    Pan { sx: f64, sy: f64, vx: f64, vy: f64 },
    Move { id: String, ox: f64, oy: f64, start: (f64, f64), children: Vec<(String, f64, f64)> },
    Resize { id: String, ox: f64, oy: f64, w: f64, h: f64 },
    Pen { points: Vec<(f64, f64)> },
    Arrow { from: Option<String>, x0: f64, y0: f64, x1: f64, y1: f64 },
}

#[derive(Clone, Debug, PartialEq)]
struct BurstFx {
    id: u32,
    emoji: String,
    x: f64,
    y: f64,
}

fn center(e: &WbElement) -> (f64, f64) {
    (e.x + e.w / 2.0, e.y + e.h / 2.0)
}

/// Point where the segment from the element's centre towards (tx,ty) leaves its bounding box.
fn edge_point(e: &WbElement, tx: f64, ty: f64) -> (f64, f64) {
    let (cx, cy) = center(e);
    let (dx, dy) = (tx - cx, ty - cy);
    if dx == 0.0 && dy == 0.0 {
        return (cx, cy);
    }
    let sx = if dx != 0.0 { (e.w / 2.0 + 6.0) / dx.abs() } else { f64::INFINITY };
    let sy = if dy != 0.0 { (e.h / 2.0 + 6.0) / dy.abs() } else { f64::INFINITY };
    let s = sx.min(sy);
    (cx + dx * s, cy + dy * s)
}

#[component]
pub fn Whiteboard(page: PageFull, room: Room) -> impl IntoView {
    let c = ctx();
    let page_id = StoredValue::new(page.meta.id.clone());
    let can_edit = page.can_edit;
    let els = RwSignal::new(Vec::<WbElement>::new());
    let (vx, vy, zoom) = (RwSignal::new(80.0f64), RwSignal::new(80.0f64), RwSignal::new(1.0f64));
    let tool = RwSignal::new(Tool::Select);
    let selected = RwSignal::new(None::<String>);
    let editing = RwSignal::new(None::<String>);
    let drag = StoredValue::new(Drag::None);
    let draft = RwSignal::new(None::<Drag>); // in-progress pen/arrow preview
    let sticker = RwSignal::new(STICKERS[0].to_string());
    let bursts = RwSignal::new(Vec::<BurstFx>::new());
    let svg_ref = NodeRef::<leptos::svg::Svg>::new();
    let last_presence = StoredValue::new(0f64);
    let last_send = StoredValue::new(0f64);
    let to_task = RwSignal::new(None::<String>);
    let loaded = RwSignal::new(false);

    {
        let id = page_id.get_value();
        leptos::task::spawn_local(async move {
            if let Ok(v) = api::get::<Vec<WbElement>>(&format!("/api/pages/{id}/elements")).await {
                els.set(v);
                loaded.set(true);
            }
        });
    }

    let add_burst = move |emoji: String, x: f64, y: f64| {
        let id = (js_sys::Math::random() * 1e9) as u32;
        bursts.update(|b| b.push(BurstFx { id, emoji, x, y }));
        set_timeout(move || bursts.update(|b| b.retain(|f| f.id != id)), std::time::Duration::from_millis(1800));
    };

    room.subscribe(move |m| match m {
        WsMsg::El { el, .. } => els.update(|v| match v.iter_mut().find(|x| x.id == el.id) {
            Some(x) => *x = el,
            None => v.push(el),
        }),
        WsMsg::ElDel { id, .. } => els.update(|v| v.retain(|x| x.id != id)),
        WsMsg::Burst { emoji, x, y, .. } => add_burst(emoji, x, y),
        // the server asks us to resync (e.g. we fell behind a busy room)
        WsMsg::Reload { .. } => {
            let Some(id) = page_id.try_get_value() else { return };
            leptos::task::spawn_local(async move {
                if let Ok(v) = api::get::<Vec<WbElement>>(&format!("/api/pages/{id}/elements")).await {
                    let _ = els.try_set(v);
                }
            });
        }
        _ => {}
    });

    let get = move |id: &str| els.with_untracked(|v| v.iter().find(|e| e.id == id).cloned());
    let put_local = move |el: WbElement| {
        els.update(|v| match v.iter_mut().find(|x| x.id == el.id) {
            Some(x) => *x = el,
            None => v.push(el),
        })
    };
    let send = move |el: &WbElement| room.live.send(&WsMsg::El { from: String::new(), el: el.clone() });
    let commit = move |el: WbElement| {
        put_local(el.clone());
        send(&el);
    };
    let remove = move |id: String| {
        els.update(|v| v.retain(|x| x.id != id && x.props["from"].as_str() != Some(&id) && x.props["to"].as_str() != Some(&id)));
        // also drop dangling connectors
        let dangling: Vec<String> = els.with_untracked(|v| v.iter().filter(|x| x.kind == "arrow" && (x.props["from"].as_str() == Some(&id) || x.props["to"].as_str() == Some(&id))).map(|x| x.id.clone()).collect());
        for d in dangling {
            room.live.send(&WsMsg::ElDel { from: String::new(), id: d });
        }
        room.live.send(&WsMsg::ElDel { from: String::new(), id });
        selected.set(None);
    };
    let max_z = move || els.with_untracked(|v| v.iter().map(|e| e.z).fold(0.0, f64::max));

    let to_world = move |cx: f64, cy: f64| -> (f64, f64) {
        let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
        let (l, t) = rect.map(|r| (r.left(), r.top())).unwrap_or((0.0, 0.0));
        ((cx - l - vx.get_untracked()) / zoom.get_untracked(), (cy - t - vy.get_untracked()) / zoom.get_untracked())
    };

    let new_el = move |kind: &str, x: f64, y: f64, w: f64, h: f64, text: &str, color: &str, props: serde_json::Value| -> WbElement {
        WbElement {
            id: uid(),
            page_id: page_id.get_value(),
            kind: kind.into(),
            x,
            y,
            w,
            h,
            text: text.into(),
            color: color.into(),
            props,
            z: if kind == "frame" { -1000.0 + max_z() / 1000.0 } else { max_z() + 1.0 },
            ts: 0,
        }
    };

    let hit = move |x: f64, y: f64| -> Option<WbElement> {
        els.with_untracked(|v| {
            let mut c: Vec<&WbElement> = v.iter().filter(|e| e.kind != "arrow" && x >= e.x && x <= e.x + e.w && y >= e.y && y <= e.y + e.h).collect();
            c.sort_by(|a, b| b.z.partial_cmp(&a.z).unwrap_or(std::cmp::Ordering::Equal));
            c.first().map(|e| (*e).clone())
        })
    };

    // ------------------------------------------------------------ pointer handling
    let on_down = move |ev: web_sys::PointerEvent| {
        if ev.button() != 0 && ev.button() != 1 {
            return;
        }
        let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
        if let Some(t) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            if t.closest("textarea, .wb-el-toolbar").ok().flatten().is_some() {
                return;
            }
            let _ = t.set_pointer_capture(ev.pointer_id());
        }
        editing.set(None);
        let t = tool.get_untracked();
        if ev.button() == 1 || t == Tool::Hand || (t == Tool::Select && ev.shift_key()) {
            drag.set_value(Drag::Pan { sx: ev.client_x() as f64, sy: ev.client_y() as f64, vx: vx.get_untracked(), vy: vy.get_untracked() });
            return;
        }
        if !can_edit && t != Tool::Select {
            return;
        }
        match t {
            Tool::Select => {
                // resize handle?
                if let Some(target) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                    if let Some(rid) = target.get_attribute("data-resize") {
                        if let Some(e) = get(&rid) {
                            drag.set_value(Drag::Resize { id: rid, ox: wx, oy: wy, w: e.w, h: e.h });
                            return;
                        }
                    }
                    if let Some(aid) = target.get_attribute("data-arrow") {
                        selected.set(Some(aid));
                        return;
                    }
                }
                match hit(wx, wy) {
                    Some(e) => {
                        selected.set(Some(e.id.clone()));
                        if can_edit {
                            // frames carry the elements inside them
                            let children = if e.kind == "frame" {
                                els.with_untracked(|v| {
                                    v.iter()
                                        .filter(|x| x.id != e.id && x.kind != "arrow" && x.x >= e.x && x.y >= e.y && x.x + x.w <= e.x + e.w && x.y + x.h <= e.y + e.h)
                                        .map(|x| (x.id.clone(), x.x, x.y))
                                        .collect()
                                })
                            } else {
                                vec![]
                            };
                            drag.set_value(Drag::Move { id: e.id.clone(), ox: wx - e.x, oy: wy - e.y, start: (e.x, e.y), children });
                        }
                    }
                    None => {
                        selected.set(None);
                        drag.set_value(Drag::Pan { sx: ev.client_x() as f64, sy: ev.client_y() as f64, vx: vx.get_untracked(), vy: vy.get_untracked() });
                    }
                }
            }
            Tool::Pen => {
                drag.set_value(Drag::Pen { points: vec![(wx, wy)] });
                draft.set(Some(Drag::Pen { points: vec![(wx, wy)] }));
            }
            Tool::Arrow => {
                let from = hit(wx, wy).map(|e| e.id);
                let d = Drag::Arrow { from, x0: wx, y0: wy, x1: wx, y1: wy };
                drag.set_value(d.clone());
                draft.set(Some(d));
            }
            Tool::Sticker => {
                let e = new_el("sticker", wx - 28.0, wy - 28.0, 56.0, 56.0, &sticker.get_untracked(), "", json!({}));
                commit(e);
            }
            _ => {
                let (kind, w, h, text, color) = match t {
                    Tool::Sticky => ("sticky", 180.0, 140.0, "", STICKY_COLORS[(js_sys::Math::random() * 6.0) as usize % 6]),
                    Tool::Rect => ("rect", 180.0, 100.0, "", "#e0e7ff"),
                    Tool::Ellipse => ("ellipse", 160.0, 100.0, "", "#dcfce7"),
                    Tool::Diamond => ("diamond", 170.0, 120.0, "", "#fef9c3"),
                    Tool::Text => ("text", 240.0, 48.0, "", "transparent"),
                    Tool::Frame => ("frame", 520.0, 380.0, "Frame", "#f4f4f8"),
                    _ => return,
                };
                let e = new_el(kind, wx - w / 2.0, wy - h / 2.0, w, h, text, color, json!({}));
                let id = e.id.clone();
                commit(e);
                selected.set(Some(id.clone()));
                if kind != "frame" {
                    editing.set(Some(id));
                }
                tool.set(Tool::Select);
            }
        }
    };

    let on_move = move |ev: web_sys::PointerEvent| {
        let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
        let now = js_sys::Date::now();
        if now - last_presence.get_value() > 60.0 {
            last_presence.set_value(now);
            room.live.send(&WsMsg::Presence { from: String::new(), block: None, x: Some(wx), y: Some(wy) });
        }
        let throttle = now - last_send.get_value() > 40.0;
        let mut d = drag.get_value();
        match &mut d {
            Drag::None => return,
            Drag::Pan { sx, sy, vx: ox, vy: oy } => {
                vx.set(*ox + ev.client_x() as f64 - *sx);
                vy.set(*oy + ev.client_y() as f64 - *sy);
                return;
            }
            Drag::Move { id, ox, oy, start, children } => {
                if let Some(mut e) = get(id) {
                    e.x = (wx - *ox).round();
                    e.y = (wy - *oy).round();
                    let (dx, dy) = (e.x - start.0, e.y - start.1);
                    put_local(e.clone());
                    if throttle {
                        send(&e);
                    }
                    for (cid, cx, cy) in children.iter() {
                        if let Some(mut ch) = get(cid) {
                            ch.x = cx + dx;
                            ch.y = cy + dy;
                            put_local(ch.clone());
                            if throttle {
                                send(&ch);
                            }
                        }
                    }
                    if throttle {
                        last_send.set_value(now);
                    }
                }
                return;
            }
            Drag::Resize { id, ox, oy, w, h } => {
                if let Some(mut e) = get(id) {
                    e.w = (*w + wx - *ox).max(40.0).round();
                    e.h = (*h + wy - *oy).max(30.0).round();
                    if e.kind == "sticker" {
                        e.h = e.w;
                    }
                    put_local(e.clone());
                    if throttle {
                        last_send.set_value(now);
                        send(&e);
                    }
                }
                return;
            }
            Drag::Pen { points } => points.push((wx, wy)),
            Drag::Arrow { x1, y1, .. } => {
                *x1 = wx;
                *y1 = wy;
            }
        }
        draft.set(Some(d.clone()));
        drag.set_value(d);
    };

    let on_up = move |ev: web_sys::PointerEvent| {
        let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
        let d = drag.get_value();
        drag.set_value(Drag::None);
        draft.set(None);
        match d {
            Drag::Move { id, children, .. } => {
                if let Some(e) = get(&id) {
                    send(&e);
                }
                for (cid, _, _) in children {
                    if let Some(e) = get(&cid) {
                        send(&e);
                    }
                }
            }
            Drag::Resize { id, .. } => {
                if let Some(e) = get(&id) {
                    send(&e);
                }
            }
            Drag::Pen { points } if points.len() > 1 => {
                let minx = points.iter().map(|p| p.0).fold(f64::MAX, f64::min);
                let miny = points.iter().map(|p| p.1).fold(f64::MAX, f64::min);
                let maxx = points.iter().map(|p| p.0).fold(f64::MIN, f64::max);
                let maxy = points.iter().map(|p| p.1).fold(f64::MIN, f64::max);
                let rel: Vec<[f64; 2]> = points.iter().map(|p| [(p.0 - minx).round(), (p.1 - miny).round()]).collect();
                let e = new_el("pen", minx, miny, (maxx - minx).max(4.0), (maxy - miny).max(4.0), "", "#7c5cff", json!({ "points": rel }));
                commit(e);
            }
            Drag::Arrow { from, x0, y0, .. } => {
                let to = hit(wx, wy).map(|e| e.id).filter(|t| Some(t) != from.as_ref());
                if (wx - x0).abs() + (wy - y0).abs() < 8.0 && to.is_none() {
                    return;
                }
                let props = json!({ "from": from.clone().unwrap_or_default(), "to": to.clone().unwrap_or_default() });
                let e = new_el("arrow", x0, y0, wx - x0, wy - y0, "", "#64748b", props);
                commit(e);
                tool.set(Tool::Select);
            }
            _ => {}
        }
    };

    let on_wheel = move |ev: web_sys::WheelEvent| {
        ev.prevent_default();
        if ev.ctrl_key() || ev.meta_key() {
            let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
            let (l, t) = rect.map(|r| (r.left(), r.top())).unwrap_or((0.0, 0.0));
            let (mx, my) = (ev.client_x() as f64 - l, ev.client_y() as f64 - t);
            let z0 = zoom.get_untracked();
            let z1 = (z0 * (-ev.delta_y() * 0.0025).exp()).clamp(0.1, 4.0);
            vx.set(mx - (mx - vx.get_untracked()) * z1 / z0);
            vy.set(my - (my - vy.get_untracked()) * z1 / z0);
            zoom.set(z1);
        } else {
            vx.update(|v| *v -= ev.delta_x());
            vy.update(|v| *v -= ev.delta_y());
        }
    };

    let zoom_by = move |f: f64| {
        let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
        let (w, h) = rect.map(|r| (r.width(), r.height())).unwrap_or((800.0, 600.0));
        let (mx, my) = (w / 2.0, h / 2.0);
        let z0 = zoom.get_untracked();
        let z1 = (z0 * f).clamp(0.1, 4.0);
        vx.set(mx - (mx - vx.get_untracked()) * z1 / z0);
        vy.set(my - (my - vy.get_untracked()) * z1 / z0);
        zoom.set(z1);
    };
    let fit = move || {
        let v = els.get_untracked();
        if v.is_empty() {
            return;
        }
        let minx = v.iter().filter(|e| e.kind != "arrow").map(|e| e.x).fold(f64::MAX, f64::min);
        // frame titles are drawn above the frame
        let miny = v.iter().filter(|e| e.kind != "arrow").map(|e| if e.kind == "frame" { e.y - 28.0 } else { e.y }).fold(f64::MAX, f64::min);
        let maxx = v.iter().filter(|e| e.kind != "arrow").map(|e| e.x + e.w).fold(f64::MIN, f64::max);
        let maxy = v.iter().filter(|e| e.kind != "arrow").map(|e| e.y + e.h).fold(f64::MIN, f64::max);
        if minx == f64::MAX {
            return;
        }
        let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
        let (w, h) = rect.map(|r| (r.width(), r.height())).unwrap_or((800.0, 600.0));
        // Keep clear of the tool bar: on the left on wide screens, at the bottom on phones.
        let (left, bottom) = if w > 760.0 { (76.0, 0.0) } else { (0.0, 72.0) };
        let (aw, ah) = (w - left, h - bottom);
        let z = ((aw - 80.0) / (maxx - minx).max(1.0)).min((ah - 80.0) / (maxy - miny).max(1.0)).clamp(0.1, 1.5);
        zoom.set(z);
        vx.set(left + (aw - (maxx - minx) * z) / 2.0 - minx * z);
        vy.set((ah - (maxy - miny) * z) / 2.0 - miny * z);
    };
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        if loaded.get() {
            request_animation_frame(fit);
            return true;
        }
        false
    });

    // focus the text editor as soon as an element enters edit mode
    Effect::new(move |_| {
        if editing.get().is_some() {
            request_animation_frame(|| {
                if let Some(t) = document().query_selector("textarea.wb-text").ok().flatten().and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok()) {
                    let _ = t.focus();
                    let n = t.value().len() as u32;
                    let _ = t.set_selection_range(n, n);
                }
            });
        }
    });

    // keyboard shortcuts
    let kb = window_event_listener(leptos::ev::keydown, move |ev| {
        let in_input = document().active_element().map(|a| matches!(a.tag_name().as_str(), "INPUT" | "TEXTAREA") || a.has_attribute("contenteditable")).unwrap_or(false);
        if in_input {
            return;
        }
        match ev.key().as_str() {
            "Delete" | "Backspace" if can_edit => {
                if let Some(id) = selected.get_untracked() {
                    ev.prevent_default();
                    remove(id);
                }
            }
            "Escape" => {
                selected.set(None);
                tool.set(Tool::Select);
            }
            "v" => tool.set(Tool::Select),
            "h" => tool.set(Tool::Hand),
            "s" if can_edit => tool.set(Tool::Sticky),
            "r" if can_edit => tool.set(Tool::Rect),
            "o" if can_edit => tool.set(Tool::Ellipse),
            "t" if can_edit => tool.set(Tool::Text),
            "a" if can_edit => tool.set(Tool::Arrow),
            "p" if can_edit => tool.set(Tool::Pen),
            "f" if can_edit => tool.set(Tool::Frame),
            "d" if (ev.meta_key() || ev.ctrl_key()) && can_edit => {
                ev.prevent_default();
                if let Some(e) = selected.get_untracked().and_then(|id| get(&id)) {
                    let mut n = e.clone();
                    n.id = uid();
                    n.x += 24.0;
                    n.y += 24.0;
                    n.z = max_z() + 1.0;
                    let nid = n.id.clone();
                    commit(n);
                    selected.set(Some(nid));
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || kb.remove());

    let fire_burst = move |emoji: &str| {
        let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
        let (w, h) = rect.map(|r| (r.width(), r.height())).unwrap_or((800.0, 600.0));
        let x = (w / 2.0 + (js_sys::Math::random() - 0.5) * w * 0.5 - vx.get_untracked()) / zoom.get_untracked();
        let y = (h * 0.6 - vy.get_untracked()) / zoom.get_untracked();
        add_burst(emoji.to_string(), x, y);
        room.live.send(&WsMsg::Burst { from: String::new(), emoji: emoji.into(), x, y });
    };

    let upload_media = move |accept: &'static str| {
        let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
        input.set_type("file");
        input.set_accept(accept);
        let inp = input.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            let Some(f) = inp.files().and_then(|l| l.get(0)) else { return };
            spawn(async move {
                let m = api::upload(&f, &f.name(), &f.type_(), None).await?;
                let kind = if m.mime.starts_with("video") { "video" } else { "image" };
                let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
                let (w, h) = rect.map(|r| (r.width(), r.height())).unwrap_or((800.0, 600.0));
                let (x, y) = ((w / 2.0 - vx.get_untracked()) / zoom.get_untracked(), (h / 2.0 - vy.get_untracked()) / zoom.get_untracked());
                let e = new_el(kind, x - 160.0, y - 110.0, 320.0, 220.0, &m.name, "", json!({ "media_id": m.id }));
                commit(e);
                Ok(())
            });
        });
        input.set_onchange(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
        input.click();
    };
    let recorder = RwSignal::new(false);

    let sorted = Memo::new(move |_| {
        let mut v: Vec<(String, f64)> = els.with(|v| v.iter().filter(|e| e.kind != "arrow").map(|e| (e.id.clone(), e.z)).collect());
        v.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        v.into_iter().map(|x| x.0).collect::<Vec<_>>()
    });
    let arrows = Memo::new(move |_| els.with(|v| v.iter().filter(|e| e.kind == "arrow").map(|e| e.id.clone()).collect::<Vec<_>>()));

    let tool_btn = move |t: Tool, icon: &'static str, title: &'static str| {
        view! { <button class="wb-tool" class:active=move || tool.get() == t title=title on:click=move |_| tool.set(t)><Icon name=icon size=18/></button> }
    };

    view! {
        <div class="wb-wrap" class:readonly=!can_edit>
            <div class="wb-toolbar">
                {tool_btn(Tool::Select, "cursor", "Select (V)")}
                {tool_btn(Tool::Hand, "dots-vertical", "Pan (H)")}
                {can_edit.then(|| view! {
                    <span class="wb-sep"></span>
                    {tool_btn(Tool::Sticky, "sticky", "Sticky note (S)")}
                    {tool_btn(Tool::Rect, "square", "Rectangle (R)")}
                    {tool_btn(Tool::Ellipse, "circle", "Ellipse (O)")}
                    {tool_btn(Tool::Diamond, "diamond", "Decision")}
                    {tool_btn(Tool::Text, "type", "Text (T)")}
                    {tool_btn(Tool::Arrow, "arrow", "Connector (A) — drag between shapes")}
                    {tool_btn(Tool::Pen, "pen", "Pen (P)")}
                    {tool_btn(Tool::Frame, "frame", "Frame (F)")}
                    {tool_btn(Tool::Sticker, "smile", "Stickers")}
                    <span class="wb-sep"></span>
                    <button class="wb-tool" title="Image" on:click=move |_| upload_media("image/*")><Icon name="image" size=18/></button>
                    <button class="wb-tool" title="Record video message" on:click=move |_| recorder.set(true)><Icon name="video" size=18/></button>
                })}
            </div>
            <Show when=move || tool.get() == Tool::Sticker>
                <div class="wb-stickers">
                    {STICKERS.iter().map(|s| { let s = s.to_string(); let s2 = s.clone(); view! {
                        <button class="sticker-btn" class:active=move || sticker.get() == s2 on:click=move |_| sticker.set(s.clone())>{s.clone()}</button>
                    } }).collect_view()}
                </div>
            </Show>
            <div class="wb-bursts-bar">
                {BURSTS.iter().map(|e| view! { <button class="burst-btn" title="Send a reaction to everyone" on:click=move |_| fire_burst(e)>{*e}</button> }).collect_view()}
            </div>
            <div class="wb-zoom">
                <button class="icon-btn" on:click=move |_| zoom_by(1.0 / 1.2)>"−"</button>
                <button class="zoom-label" on:click=move |_| fit() title="Fit to content">{move || format!("{:.0}%", zoom.get() * 100.0)}</button>
                <button class="icon-btn" on:click=move |_| zoom_by(1.2)>"+"</button>
            </div>
            <div class="wb-peers">
                {move || { let n = room.live.others().len(); (n > 0).then(|| view! { <span class="chip">{format!("{} collaborator{} here", n, if n == 1 { "" } else { "s" })}</span> }) }}
            </div>
            <svg node_ref=svg_ref class=move || format!("wb-canvas tool-{:?}", tool.get()).to_lowercase()
                on:pointerdown=on_down on:pointermove=on_move on:pointerup=on_up on:wheel=on_wheel
                on:dblclick=move |ev| {
                    if !can_edit { return; }
                    let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
                    match hit(wx, wy) {
                        Some(e) if e.kind != "pen" && e.kind != "image" && e.kind != "video" && e.kind != "sticker" => editing.set(Some(e.id)),
                        None => {
                            let e = new_el("sticky", wx - 90.0, wy - 70.0, 180.0, 140.0, "", STICKY_COLORS[(js_sys::Math::random() * 6.0) as usize % 6], json!({}));
                            let id = e.id.clone();
                            commit(e);
                            selected.set(Some(id.clone()));
                            editing.set(Some(id));
                        }
                        _ => {}
                    }
                }>
                <defs>
                    <pattern id="wb-grid" width="24" height="24" patternUnits="userSpaceOnUse"
                        patternTransform=move || format!("translate({},{}) scale({})", vx.get(), vy.get(), zoom.get())>
                        <circle cx="1" cy="1" r="1" class="wb-dot"/>
                    </pattern>
                    <marker id="wb-arrow" markerWidth="12" markerHeight="10" refX="10" refY="5" orient="auto"><path d="M0,0 L12,5 L0,10 z" fill="#64748b"/></marker>
                </defs>
                <rect width="100%" height="100%" fill="url(#wb-grid)"/>
                <g transform=move || format!("translate({},{}) scale({})", vx.get(), vy.get(), zoom.get())>
                    <For each=move || sorted.get() key=|id| id.clone() let:id>
                        <ElView id=id els=els selected=selected editing=editing can_edit=can_edit commit=Callback::new(move |e: WbElement| commit(e)) to_task=to_task/>
                    </For>
                    <For each=move || arrows.get() key=|id| id.clone() let:id>
                        <ArrowView id=id els=els selected=selected/>
                    </For>
                    {move || draft.get().map(|d| match d {
                        Drag::Pen { points } => {
                            let p = points.iter().enumerate().map(|(i, (x, y))| format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { "L" })).collect::<String>();
                            view! { <path d=p class="wb-pen" stroke="#7c5cff"/> }.into_any()
                        }
                        Drag::Arrow { x0, y0, x1, y1, .. } => view! { <line x1=x0 y1=y0 x2=x1 y2=y1 class="wb-arrow draft" marker-end="url(#wb-arrow)"/> }.into_any(),
                        _ => ().into_any(),
                    })}
                </g>
            </svg>
            // live cursors & bursts in screen space
            <div class="wb-overlay">
                {move || room.live.others().into_iter().filter_map(|p| {
                    let (x, y) = (p.x?, p.y?);
                    let sx = x * zoom.get() + vx.get();
                    let sy = y * zoom.get() + vy.get();
                    Some(view! {
                        <div class="wb-cursor" style=format!("transform:translate({sx}px,{sy}px);--c:{}", p.color)>
                            <svg width="18" height="18" viewBox="0 0 18 18"><path d="M1 1 L16 7 L9 9 L7 16 Z" fill=p.color.clone() stroke="white" stroke-width="1.2"/></svg>
                            <span class="wb-cursor-name">{p.name.clone()}</span>
                        </div>
                    })
                }).collect_view()}
                <For each=move || bursts.get() key=|b| b.id let:b>
                    <div class="wb-burst" style=move || format!("left:{}px;top:{}px", b.x * zoom.get() + vx.get(), b.y * zoom.get() + vy.get())>
                        {(0..7).map(|i| view! { <span style=format!("--i:{i};--dx:{}px", (i as f64 - 3.0) * 22.0 + (js_sys::Math::random() - 0.5) * 20.0)>{b.emoji.clone()}</span> }).collect_view()}
                    </div>
                </For>
            </div>
            // selection toolbar
            {move || {
                let id = selected.get()?;
                let e = els.with(|v| v.iter().find(|x| x.id == id).cloned())?;
                if !can_edit { return None; }
                let sx = e.x * zoom.get() + vx.get();
                let sy = e.y * zoom.get() + vy.get() - 52.0;
                let id2 = id.clone();
                let id3 = id.clone();
                let is_sticky = e.kind == "sticky";
                let has_task = e.props.get("task").is_some();
                let colors: Vec<&'static str> = if is_sticky { STICKY_COLORS.to_vec() } else { SHAPE_COLORS.to_vec() };
                let show_colors = matches!(e.kind.as_str(), "sticky" | "rect" | "ellipse" | "diamond" | "frame");
                Some(view! {
                    <div class="wb-el-toolbar" style=format!("left:{}px;top:{}px", sx.max(8.0), sy.max(8.0)) on:pointerdown=|ev| ev.stop_propagation()>
                        {show_colors.then(|| colors.into_iter().map(|col| { let id = id.clone(); view! {
                            <button class="swatch" style=format!("background:{col}") on:click=move |_| { if let Some(mut e) = get(&id) { e.color = col.into(); commit(e); } }></button>
                        } }).collect_view())}
                        <button class="icon-btn" title="Bring to front" on:click=move |_| { if let Some(mut e) = get(&id2) { e.z = max_z() + 1.0; commit(e); } }><Icon name="refresh" size=14/></button>
                        {(is_sticky && !has_task).then(|| { let id = id3.clone(); view! {
                            <button class="btn xs" on:click=move |_| to_task.set(Some(id.clone()))><Icon name="check" size=14/>"Convert to task"</button>
                        } })}
                        <button class="icon-btn danger" title="Delete" on:click=move |_| remove(id3.clone())><Icon name="trash" size=14/></button>
                    </div>
                })
            }}
            {move || to_task.get().map(|eid| view! {
                <StickyToTask page_id=page_id.get_value() el_id=eid on_close=Callback::new(move |_| to_task.set(None))/>
            })}
            <Show when=move || recorder.get()>
                <crate::video::Recorder space=page.space.id.clone() on_close=Callback::new(move |_| recorder.set(false)) on_done=Callback::new(move |m: Media| {
                    recorder.set(false);
                    let rect = svg_ref.get_untracked().map(|s| s.get_bounding_client_rect());
                    let (w, h) = rect.map(|r| (r.width(), r.height())).unwrap_or((800.0, 600.0));
                    let (x, y) = ((w / 2.0 - vx.get_untracked()) / zoom.get_untracked(), (h / 2.0 - vy.get_untracked()) / zoom.get_untracked());
                    commit(new_el("video", x - 180.0, y - 120.0, 360.0, 240.0, &m.name, "", json!({ "media_id": m.id })));
                })/>
            </Show>
            {move || { let _ = c; }}
        </div>
    }
}

#[component]
fn ElView(id: String, els: RwSignal<Vec<WbElement>>, selected: RwSignal<Option<String>>, editing: RwSignal<Option<String>>, can_edit: bool, commit: Callback<WbElement>, to_task: RwSignal<Option<String>>) -> impl IntoView {
    let idv = StoredValue::new(id);
    let el = Memo::new(move |_| els.with(|v| v.iter().find(|e| e.id == idv.get_value()).cloned()));
    let _ = to_task;
    move || {
        let Some(e) = el.get() else { return ().into_any() };
        let is_sel = selected.get().as_deref() == Some(e.id.as_str());
        let is_edit = editing.get().as_deref() == Some(e.id.as_str());
        let (x, y, w, h) = (e.x, e.y, e.w, e.h);
        let shape = match e.kind.as_str() {
            "sticky" => view! { <rect x=x y=y width=w height=h rx="4" fill=e.color.clone() class="wb-sticky"/> }.into_any(),
            "rect" => view! { <rect x=x y=y width=w height=h rx="10" fill=e.color.clone() class="wb-shape"/> }.into_any(),
            "ellipse" => view! { <ellipse cx=x + w / 2.0 cy=y + h / 2.0 rx=w / 2.0 ry=h / 2.0 fill=e.color.clone() class="wb-shape"/> }.into_any(),
            "diamond" => view! { <path d=format!("M{},{} L{},{} L{},{} L{},{} Z", x + w / 2.0, y, x + w, y + h / 2.0, x + w / 2.0, y + h, x, y + h / 2.0) fill=e.color.clone() class="wb-shape"/> }.into_any(),
            "frame" => view! {
                <g>
                    <rect x=x y=y width=w height=h rx="14" fill=e.color.clone() class="wb-frame"/>
                    <text x=x + 14.0 y=y - 10.0 class="wb-frame-title">{e.text.clone()}</text>
                </g>
            }.into_any(),
            "sticker" => view! { <text x=x + w / 2.0 y=y + h * 0.82 font-size=h * 0.9 text-anchor="middle" class="wb-sticker">{e.text.clone()}</text> }.into_any(),
            "pen" => {
                let pts = e.props["points"].as_array().cloned().unwrap_or_default();
                let d = pts.iter().enumerate().map(|(i, p)| format!("{}{},{}", if i == 0 { "M" } else { "L" }, p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0))).collect::<String>();
                view! { <g transform=format!("translate({x},{y})")><rect width=w height=h fill="transparent"/><path d=d class="wb-pen" stroke=e.color.clone()/></g> }.into_any()
            }
            "image" => {
                let src = media_src(e.props["media_id"].as_str().unwrap_or(""));
                view! { <image href=src x=x y=y width=w height=h preserveAspectRatio="xMidYMid slice" class="wb-media"/> }.into_any()
            }
            "video" => {
                let src = media_src(e.props["media_id"].as_str().unwrap_or(""));
                view! {
                    <foreignObject x=x y=y width=w height=h>
                        <div class="wb-video"><video src=src controls=true playsinline=true></video></div>
                    </foreignObject>
                }.into_any()
            }
            _ => ().into_any(),
        };
        let has_text = matches!(e.kind.as_str(), "sticky" | "rect" | "ellipse" | "diamond" | "text");
        let label = if has_text {
            let eid = e.id.clone();
            let txt = e.text.clone();
            let cls = format!("wb-text kind-{}", e.kind);
            if is_edit && can_edit {
                Some(view! {
                    <foreignObject x=x y=y width=w height=h>
                        <textarea class=cls.clone() autofocus=true prop:value=txt.clone()
                            on:pointerdown=|ev| ev.stop_propagation()
                            on:blur=move |ev| {
                                let v = event_target_value(&ev);
                                if let Some(mut e) = els.with_untracked(|l| l.iter().find(|x| x.id == eid).cloned()) {
                                    if e.text != v { e.text = v; commit.run(e); }
                                }
                                editing.set(None);
                            }
                            on:keydown=|ev| { if ev.key() == "Escape" { if let Some(t) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()) { let _ = t.blur(); } } }
                        ></textarea>
                    </foreignObject>
                }.into_any())
            } else {
                Some(view! {
                    <foreignObject x=x y=y width=w height=h class="wb-fo">
                        <div class=cls>{if txt.is_empty() && e.kind == "text" { "Text".to_string() } else { txt }}</div>
                    </foreignObject>
                }.into_any())
            }
        } else {
            None
        };
        let task_badge = e.props.get("task").map(|t| {
            let href = format!("#/page/{}?row={}", t["db_id"].as_str().unwrap_or(""), t["row_id"].as_str().unwrap_or(""));
            view! { <a href=href><g class="wb-task-badge"><circle cx=x + w - 12.0 cy=y + 12.0 r="10"/><text x=x + w - 12.0 y=y + 16.5 text-anchor="middle">"✓"</text></g></a> }
        });
        view! {
            <g class="wb-el" class:selected=is_sel data-id=e.id.clone()>
                {shape}
                {label}
                {task_badge}
                {is_sel.then(|| view! {
                    <rect x=x - 4.0 y=y - 4.0 width=w + 8.0 height=h + 8.0 rx="8" class="wb-sel"/>
                    {can_edit.then(|| view! { <rect x=x + w - 5.0 y=y + h - 5.0 width="12" height="12" rx="3" class="wb-handle" data-resize=e.id.clone()/> })}
                })}
            </g>
        }
        .into_any()
    }
}

#[component]
fn ArrowView(id: String, els: RwSignal<Vec<WbElement>>, selected: RwSignal<Option<String>>) -> impl IntoView {
    let idv = StoredValue::new(id);
    move || {
        let (a, from, to) = els.with(|v| {
            let a = v.iter().find(|e| e.id == idv.get_value()).cloned();
            let from = a.as_ref().and_then(|a| a.props["from"].as_str()).and_then(|f| v.iter().find(|e| e.id == f).cloned());
            let to = a.as_ref().and_then(|a| a.props["to"].as_str()).and_then(|f| v.iter().find(|e| e.id == f).cloned());
            (a, from, to)
        });
        let Some(a) = a else { return ().into_any() };
        let (mut x0, mut y0, mut x1, mut y1) = (a.x, a.y, a.x + a.w, a.y + a.h);
        if let Some(t) = &to {
            let c = center(t);
            (x1, y1) = (c.0, c.1);
        }
        if let Some(f) = &from {
            let p = edge_point(f, x1, y1);
            (x0, y0) = (p.0, p.1);
        }
        if let Some(t) = &to {
            let p = edge_point(t, x0, y0);
            (x1, y1) = (p.0, p.1);
        }
        let sel = selected.get().as_deref() == Some(a.id.as_str());
        let label = a.text.clone();
        view! {
            <g class="wb-arrow-g" class:selected=sel>
                <line x1=x0 y1=y0 x2=x1 y2=y1 class="wb-arrow-hit" data-arrow=a.id.clone()/>
                <line x1=x0 y1=y0 x2=x1 y2=y1 class="wb-arrow" stroke=a.color.clone() marker-end="url(#wb-arrow)"/>
                {(!label.is_empty()).then(|| view! { <text x=(x0 + x1) / 2.0 + 6.0 y=(y0 + y1) / 2.0 - 6.0 class="wb-arrow-label">{label}</text> })}
            </g>
        }
        .into_any()
    }
}

#[component]
fn StickyToTask(page_id: String, el_id: String, on_close: Callback<()>) -> impl IntoView {
    let dbs = RwSignal::new(Vec::<PageMeta>::new());
    let target = RwSignal::new(String::new());
    leptos::task::spawn_local(async move {
        let d: Vec<PageMeta> = api::get("/api/databases").await.unwrap_or_default();
        if let Some(f) = d.first() {
            target.set(f.id.clone());
        }
        dbs.set(d);
    });
    let go = move |_| {
        let (pid, eid, db) = (page_id.clone(), el_id.clone(), target.get_untracked());
        spawn(async move {
            let r: serde_json::Value = api::post(&format!("/api/pages/{pid}/elements/{eid}/task"), &json!({ "db_id": db })).await?;
            ctx().ok("Sticky converted to a task");
            let _ = r;
            on_close.run(());
            Ok(())
        });
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal" on:click=|ev| ev.stop_propagation()>
                <h3>"Convert sticky to task"</h3>
                <p class="muted sm">"Creates a row in a database (title from the sticky, you as owner) and links it back to this sticky."</p>
                <label class="field">"Database"
                    <select class="input" prop:value=move || target.get() on:change=move |ev| target.set(event_target_value(&ev))>
                        {move || dbs.get().into_iter().map(|d| view! { <option value=d.id.clone()>{format!("{} {}", page_icon(&d), d.title)}</option> }).collect_view()}
                    </select>
                </label>
                <div class="row gap end">
                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button>
                    <button class="btn primary" disabled=move || target.get().is_empty() on:click=go>"Create task"</button>
                </div>
            </div>
        </div>
    }
}
