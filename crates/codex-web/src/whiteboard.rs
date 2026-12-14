//! Infinite collaborative whiteboard: pan/zoom SVG canvas, stickies, shapes, connectors,
//! freehand pen, stickers, frames, media, live cursors, emoji bursts and sticky→task.

use crate::{api, blocks_view::media_src, icons::Icon, realtime::Room, state::*, wb_extra};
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
    Laser,
}

#[derive(Clone, Debug)]
enum Drag {
    None,
    Pan { sx: f64, sy: f64, vx: f64, vy: f64 },
    Move { start: (f64, f64), primary: String, items: Vec<(String, f64, f64)> },
    Resize { id: String, ox: f64, oy: f64, w: f64, h: f64 },
    Pen { points: Vec<(f64, f64)> },
    Arrow { from: Option<String>, x0: f64, y0: f64, x1: f64, y1: f64 },
    Marquee { x0: f64, y0: f64, x1: f64, y1: f64 },
    Laser,
    Pinch { d0: f64, mid0: (f64, f64), z0: f64, v0: (f64, f64) },
}

#[derive(Clone, Debug, PartialEq)]
struct BurstFx {
    id: u32,
    emoji: String,
    x: f64,
    y: f64,
}

/// One point of a laser trail (world coordinates, timestamp in ms).
#[derive(Clone, Debug, PartialEq)]
struct LaserPt {
    who: String,
    x: f64,
    y: f64,
    t: f64,
}

/// A snapping guide line in world coordinates.
#[derive(Clone, Debug, PartialEq)]
struct Guide {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

#[derive(Clone, Debug, PartialEq)]
struct Menu {
    x: f64,
    y: f64,
    on_el: bool,
}

fn center(e: &WbElement) -> (f64, f64) {
    (e.x + e.w / 2.0, e.y + e.h / 2.0)
}

fn locked(e: &WbElement) -> bool {
    e.props["locked"].as_bool() == Some(true)
}

fn group_of(e: &WbElement) -> Option<String> {
    e.props["group"].as_str().filter(|g| !g.is_empty()).map(String::from)
}

/// Point where the segment from the element's centre towards (tx,ty) leaves its bounding box.
pub fn edge_point(e: &WbElement, tx: f64, ty: f64) -> (f64, f64) {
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

/// Snap a moving box to the edges and centres of the others. Returns the correction and guides.
fn snap(mv: (f64, f64, f64, f64), others: &[(f64, f64, f64, f64)], tol: f64) -> (f64, f64, Vec<Guide>) {
    let (x, y, w, h) = mv;
    let xs = [x, x + w / 2.0, x + w];
    let ys = [y, y + h / 2.0, y + h];
    let mut best_x: Option<(f64, f64, (f64, f64, f64, f64))> = None; // (diff, line x, other)
    let mut best_y: Option<(f64, f64, (f64, f64, f64, f64))> = None;
    for o in others {
        let oxs = [o.0, o.0 + o.2 / 2.0, o.0 + o.2];
        let oys = [o.1, o.1 + o.3 / 2.0, o.1 + o.3];
        for a in xs {
            for b in oxs {
                let d = b - a;
                if d.abs() <= tol && best_x.map(|(bd, ..)| d.abs() < bd.abs()).unwrap_or(true) {
                    best_x = Some((d, b, *o));
                }
            }
        }
        for a in ys {
            for b in oys {
                let d = b - a;
                if d.abs() <= tol && best_y.map(|(bd, ..)| d.abs() < bd.abs()).unwrap_or(true) {
                    best_y = Some((d, b, *o));
                }
            }
        }
    }
    let (dx, dy) = (best_x.map(|b| b.0).unwrap_or(0.0), best_y.map(|b| b.0).unwrap_or(0.0));
    let mut guides = vec![];
    if let Some((_, lx, o)) = best_x {
        let (y0, y1) = ((y + dy).min(o.1), (y + dy + h).max(o.1 + o.3));
        guides.push(Guide { x1: lx, y1: y0 - 12.0, x2: lx, y2: y1 + 12.0 });
    }
    if let Some((_, ly, o)) = best_y {
        let (x0, x1) = ((x + dx).min(o.0), (x + dx + w).max(o.0 + o.2));
        guides.push(Guide { x1: x0 - 12.0, y1: ly, x2: x1 + 12.0, y2: ly });
    }
    (dx, dy, guides)
}

#[component]
pub fn Whiteboard(page: PageFull, room: Room) -> impl IntoView {
    let c = ctx();
    let page_id = StoredValue::new(page.meta.id.clone());
    let title = StoredValue::new(page.meta.title.clone());
    let can_edit = page.can_edit;
    let els = RwSignal::new(Vec::<WbElement>::new());
    let (vx, vy, zoom) = (RwSignal::new(80.0f64), RwSignal::new(80.0f64), RwSignal::new(1.0f64));
    let tool = RwSignal::new(Tool::Select);
    let sel = RwSignal::new(Vec::<String>::new());
    let editing = RwSignal::new(None::<String>);
    let drag = StoredValue::new(Drag::None);
    let draft = RwSignal::new(None::<Drag>); // in-progress pen/arrow/marquee preview
    let guides = RwSignal::new(Vec::<Guide>::new());
    let sticker = RwSignal::new(STICKERS[0].to_string());
    let bursts = RwSignal::new(Vec::<BurstFx>::new());
    let lasers = RwSignal::new(Vec::<LaserPt>::new());
    let svg_ref = NodeRef::<leptos::svg::Svg>::new();
    let last_presence = StoredValue::new(0f64);
    let last_send = StoredValue::new(0f64);
    let last_laser = StoredValue::new(0f64);
    let to_task = RwSignal::new(None::<String>);
    let loaded = RwSignal::new(false);
    let menu = RwSignal::new(None::<Menu>);
    let show_templates = RwSignal::new(false);
    let show_export = RwSignal::new(false);
    let minimap = RwSignal::new(api::store_get("codex.wb.minimap").as_deref() != Some("0"));
    let view_size = RwSignal::new((800.0f64, 600.0f64));
    // touch pointers currently down: (pointer id, x, y)
    let touches = StoredValue::new(Vec::<(i32, f64, f64)>::new());
    // following someone's view: their connection id; presenting: we ask others to follow us
    let following = RwSignal::new(None::<String>);
    let presenting = RwSignal::new(false);
    let peer_views = StoredValue::new(std::collections::HashMap::<String, (f64, f64, f64, f64)>::new());

    {
        let id = page_id.get_value();
        leptos::task::spawn_local(async move {
            if let Ok(v) = api::get::<Vec<WbElement>>(&format!("/api/pages/{id}/elements")).await {
                els.set(v);
                loaded.set(true);
            }
        });
    }

    let measure = move || {
        // layout size, not the on-screen (possibly zoomed) size
        if let Some(svg) = svg_ref.get_untracked() {
            let (w, h) = (svg.client_width() as f64, svg.client_height() as f64);
            if w > 0.0 {
                let _ = view_size.try_set((w, h));
            }
        }
    };
    let rs = window_event_listener(leptos::ev::resize, move |_| measure());
    on_cleanup(move || rs.remove());

    // jump so the given world rectangle is centred and fits
    let show_rect = move |x: f64, y: f64, w: f64, h: f64| {
        let (vw, vh) = view_size.get_untracked();
        let z = (vw / w.max(1.0)).min(vh / h.max(1.0)).clamp(0.1, 4.0);
        zoom.set(z);
        vx.set(vw / 2.0 - (x + w / 2.0) * z);
        vy.set(vh / 2.0 - (y + h / 2.0) * z);
    };

    let add_burst = move |emoji: String, x: f64, y: f64| {
        let id = (js_sys::Math::random() * 1e9) as u32;
        bursts.update(|b| b.push(BurstFx { id, emoji, x, y }));
        set_timeout(move || bursts.update(|b| b.retain(|f| f.id != id)), std::time::Duration::from_millis(1800));
    };
    let add_laser = move |who: String, x: f64, y: f64| {
        let t = js_sys::Date::now();
        lasers.update(|l| {
            l.retain(|p| t - p.t < 900.0);
            l.push(LaserPt { who, x, y, t });
        });
    };
    // fade laser trails
    let fade = set_interval_with_handle(
        move || {
            let t = js_sys::Date::now();
            if lasers.with_untracked(|l| l.iter().any(|p| t - p.t >= 900.0)) {
                lasers.update(|l| l.retain(|p| t - p.t < 900.0));
            }
        },
        std::time::Duration::from_millis(120),
    )
    .ok();
    on_cleanup(move || {
        if let Some(h) = fade {
            h.clear();
        }
    });

    room.subscribe(move |m| match m {
        WsMsg::El { el, .. } => els.update(|v| match v.iter_mut().find(|x| x.id == el.id) {
            Some(x) => *x = el,
            None => v.push(el),
        }),
        WsMsg::ElDel { id, .. } => els.update(|v| v.retain(|x| x.id != id)),
        WsMsg::Burst { emoji, x, y, .. } => add_burst(emoji, x, y),
        WsMsg::Laser { from, x, y } => add_laser(from, x, y),
        WsMsg::View { from, x, y, w, h, present } => {
            peer_views.update_value(|m| {
                m.insert(from.clone(), (x, y, w, h));
            });
            if present && following.get_untracked().is_none() && !presenting.get_untracked() {
                following.set(Some(from.clone()));
            }
            if following.get_untracked().as_deref() == Some(from.as_str()) {
                show_rect(x, y, w, h);
            }
        }
        WsMsg::Leave { cid } => {
            if following.get_untracked().as_deref() == Some(cid.as_str()) {
                following.set(None);
            }
        }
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

    // tell others what we can see (throttled), so they can follow us
    let last_view = StoredValue::new(0f64);
    let view_pending = StoredValue::new(false);
    let send_view = move || {
        let (vw, vh) = view_size.get_untracked();
        let z = zoom.get_untracked();
        room.live.send(&WsMsg::View { from: String::new(), x: -vx.get_untracked() / z, y: -vy.get_untracked() / z, w: vw / z, h: vh / z, present: presenting.get_untracked() });
    };
    Effect::new(move |_| {
        let _ = (vx.get(), vy.get(), zoom.get(), presenting.get());
        let now = js_sys::Date::now();
        if now - last_view.get_value() > 150.0 {
            last_view.set_value(now);
            send_view();
        } else if !view_pending.get_value() {
            view_pending.set_value(true);
            set_timeout(
                move || {
                    if view_pending.try_get_value().is_some() {
                        view_pending.set_value(false);
                        last_view.set_value(js_sys::Date::now());
                        send_view();
                    }
                },
                std::time::Duration::from_millis(160),
            );
        }
    });
    // a newcomer needs the presenter's view straight away
    Effect::new(move |prev: Option<usize>| {
        let n = room.live.peers.with(|p| p.len());
        if prev.is_some_and(|p| n > p) && presenting.get_untracked() {
            send_view();
        }
        n
    });

    let get = move |id: &str| els.with_untracked(|v| v.iter().find(|e| e.id == id).cloned());
    let put_many = move |list: Vec<WbElement>| {
        els.update(|v| {
            for el in list {
                match v.iter_mut().find(|x| x.id == el.id) {
                    Some(x) => *x = el,
                    None => v.push(el),
                }
            }
        })
    };
    let put_local = move |el: WbElement| put_many(vec![el]);
    let send = move |el: &WbElement| room.live.send(&WsMsg::El { from: String::new(), el: el.clone() });
    let commit = move |el: WbElement| {
        put_local(el.clone());
        send(&el);
    };
    let commit_many = move |list: Vec<WbElement>| {
        for e in &list {
            send(e);
        }
        put_many(list);
    };
    let remove_many = move |ids: Vec<String>| {
        let mut gone: Vec<String> = els.with_untracked(|v| {
            v.iter().filter(|x| x.kind == "arrow" && (ids.iter().any(|i| x.props["from"].as_str() == Some(i)) || ids.iter().any(|i| x.props["to"].as_str() == Some(i)))).map(|x| x.id.clone()).collect()
        });
        gone.extend(ids);
        els.update(|v| v.retain(|x| !gone.contains(&x.id)));
        for d in gone {
            room.live.send(&WsMsg::ElDel { from: String::new(), id: d });
        }
        sel.set(vec![]);
    };
    let max_z = move || els.with_untracked(|v| v.iter().map(|e| e.z).fold(0.0, f64::max));
    let selected_els = move || {
        let ids = sel.get_untracked();
        els.with_untracked(|v| v.iter().filter(|e| ids.contains(&e.id)).cloned().collect::<Vec<_>>())
    };
    // selecting one element of a group selects the whole group
    let expand_groups = move |ids: Vec<String>| -> Vec<String> {
        els.with_untracked(|v| {
            let groups: Vec<String> = v.iter().filter(|e| ids.contains(&e.id)).filter_map(group_of).collect();
            let mut out = ids.clone();
            for e in v.iter() {
                if group_of(e).is_some_and(|g| groups.contains(&g)) && !out.contains(&e.id) {
                    out.push(e.id.clone());
                }
            }
            out
        })
    };

    // Pointer position inside the canvas in its own CSS pixels. With the text-size setting
    // the page is CSS-zoomed, and pointer coordinates are then in zoomed pixels.
    let to_local = move |cx: f64, cy: f64| -> (f64, f64) {
        let Some(svg) = svg_ref.get_untracked() else { return (cx, cy) };
        let r = svg.get_bounding_client_rect();
        let w = svg.client_width() as f64;
        let k = if w > 0.0 && r.width() > 0.0 { r.width() / w } else { 1.0 };
        ((cx - r.left()) / k, (cy - r.top()) / k)
    };
    let to_world = move |cx: f64, cy: f64| -> (f64, f64) {
        let (lx, ly) = to_local(cx, cy);
        ((lx - vx.get_untracked()) / zoom.get_untracked(), (ly - vy.get_untracked()) / zoom.get_untracked())
    };
    let view_center = move || {
        let (w, h) = view_size.get_untracked();
        ((w / 2.0 - vx.get_untracked()) / zoom.get_untracked(), (h / 2.0 - vy.get_untracked()) / zoom.get_untracked())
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

    // ------------------------------------------------------------ element actions
    let duplicate = move || {
        let src = selected_els();
        if src.is_empty() {
            return;
        }
        let mut ids = std::collections::HashMap::new();
        let mut groups = std::collections::HashMap::new();
        for e in &src {
            ids.insert(e.id.clone(), uid());
        }
        let top = max_z();
        let out: Vec<WbElement> = src
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut n = e.clone();
                n.id = ids[&e.id].clone();
                n.x += 24.0;
                n.y += 24.0;
                n.ts = 0;
                if n.kind != "frame" {
                    n.z = top + 1.0 + i as f64;
                }
                for k in ["from", "to"] {
                    if let Some(new) = e.props[k].as_str().and_then(|o| ids.get(o)) {
                        n.props[k] = json!(new);
                    }
                }
                if let Some(g) = group_of(e) {
                    let ng = groups.entry(g).or_insert_with(uid).clone();
                    n.props["group"] = json!(ng);
                }
                if let Some(o) = n.props.as_object_mut() {
                    o.remove("task");
                }
                n
            })
            .collect();
        let new_ids = out.iter().map(|e| e.id.clone()).collect();
        commit_many(out);
        sel.set(new_ids);
    };
    let restack = move |dir: i32| {
        let mut list = selected_els();
        if list.is_empty() {
            return;
        }
        let all: Vec<f64> = {
            let ids: Vec<String> = list.iter().map(|e| e.id.clone()).collect();
            let mut z: Vec<f64> = els.with_untracked(|v| v.iter().filter(|e| e.kind != "frame" && !ids.contains(&e.id)).map(|e| e.z).collect());
            z.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            z
        };
        for e in list.iter_mut().filter(|e| e.kind != "frame") {
            e.z = match dir {
                2 => all.last().copied().unwrap_or(0.0) + 1.0,
                -2 => all.first().copied().unwrap_or(0.0) - 1.0,
                1 => {
                    let above: Vec<f64> = all.iter().copied().filter(|z| *z > e.z).collect();
                    match (above.first(), above.get(1)) {
                        (Some(a), Some(b)) => (a + b) / 2.0,
                        (Some(a), None) => a + 1.0,
                        _ => e.z,
                    }
                }
                _ => {
                    let below: Vec<f64> = all.iter().copied().filter(|z| *z < e.z).collect();
                    match (below.last(), below.len().checked_sub(2).and_then(|i| below.get(i))) {
                        (Some(a), Some(b)) => (a + b) / 2.0,
                        (Some(a), None) => a - 1.0,
                        _ => e.z,
                    }
                }
            };
        }
        commit_many(list);
    };
    let set_locked = move |on: bool| {
        let list: Vec<WbElement> = selected_els()
            .into_iter()
            .map(|mut e| {
                e.props["locked"] = json!(on);
                e
            })
            .collect();
        commit_many(list);
    };
    let set_group = move |on: bool| {
        let g = uid();
        let list: Vec<WbElement> = selected_els()
            .into_iter()
            .map(|mut e| {
                if on {
                    e.props["group"] = json!(g);
                } else if let Some(o) = e.props.as_object_mut() {
                    o.remove("group");
                }
                e
            })
            .collect();
        commit_many(list);
    };
    let align = move |how: &'static str| {
        let mut list: Vec<WbElement> = selected_els().into_iter().filter(|e| e.kind != "arrow" && !locked(e)).collect();
        if list.len() < 2 {
            return;
        }
        let minx = list.iter().map(|e| e.x).fold(f64::MAX, f64::min);
        let maxx = list.iter().map(|e| e.x + e.w).fold(f64::MIN, f64::max);
        let miny = list.iter().map(|e| e.y).fold(f64::MAX, f64::min);
        let maxy = list.iter().map(|e| e.y + e.h).fold(f64::MIN, f64::max);
        match how {
            "left" => list.iter_mut().for_each(|e| e.x = minx),
            "center" => list.iter_mut().for_each(|e| e.x = ((minx + maxx) / 2.0 - e.w / 2.0).round()),
            "right" => list.iter_mut().for_each(|e| e.x = maxx - e.w),
            "top" => list.iter_mut().for_each(|e| e.y = miny),
            "middle" => list.iter_mut().for_each(|e| e.y = ((miny + maxy) / 2.0 - e.h / 2.0).round()),
            "bottom" => list.iter_mut().for_each(|e| e.y = maxy - e.h),
            "hspace" if list.len() > 2 => {
                list.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
                let total: f64 = list.iter().map(|e| e.w).sum();
                let gap = (maxx - minx - total) / (list.len() - 1) as f64;
                let mut x = minx;
                for e in list.iter_mut() {
                    e.x = x.round();
                    x += e.w + gap;
                }
            }
            "vspace" if list.len() > 2 => {
                list.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal));
                let total: f64 = list.iter().map(|e| e.h).sum();
                let gap = (maxy - miny - total) / (list.len() - 1) as f64;
                let mut y = miny;
                for e in list.iter_mut() {
                    e.y = y.round();
                    y += e.h + gap;
                }
            }
            _ => return,
        }
        commit_many(list);
    };
    // the elements an image of the selection shows: a frame brings what's inside it
    let export_set = move |list: Vec<WbElement>| -> Vec<WbElement> {
        let all = els.get_untracked();
        let mut out = list.clone();
        for f in list.iter().filter(|e| e.kind == "frame") {
            for x in all.iter().filter(|x| x.kind != "arrow" && x.x >= f.x && x.y >= f.y && x.x + x.w <= f.x + f.w && x.y + x.h <= f.y + f.h) {
                if !out.iter().any(|o| o.id == x.id) {
                    out.push(x.clone());
                }
            }
        }
        wb_extra::with_arrows(&out, &all)
    };
    let copy_image = move |list: Vec<WbElement>| {
        let set = export_set(list);
        let name = format!("{}.png", title.get_value());
        leptos::task::spawn_local(async move {
            let all = els.get_untracked();
            let Some((svg, w, h)) = wb_extra::standalone_svg(&set, &all).await else { return };
            match wb_extra::svg_to_png(&svg, w, h).await {
                Some(blob) => {
                    if wb_extra::copy_png(blob, &name).await {
                        ctx().ok("Copied as an image");
                    } else {
                        ctx().ok("Your browser can't copy images, so it was downloaded instead");
                    }
                }
                None => ctx().err("Couldn't make an image of that"),
            }
        });
    };
    let export_board = move |pdf: bool| {
        show_export.set(false);
        let all = els.get_untracked();
        let name = title.get_value();
        leptos::task::spawn_local(async move {
            let Some((svg, w, h)) = wb_extra::standalone_svg(&all, &all).await else {
                ctx().err("The board is empty");
                return;
            };
            match wb_extra::svg_to_png(&svg, w, h).await {
                Some(blob) if pdf => wb_extra::print_png(&blob, &name),
                Some(blob) => wb_extra::download_blob(&blob, &format!("{name}.png")),
                None => ctx().err("Couldn't export the board"),
            }
        });
    };
    let insert_template = move |name: &str| {
        show_templates.set(false);
        let (cx, cy) = view_center();
        let mk = move |kind: &str, x: f64, y: f64, w: f64, h: f64, text: &str, color: &str, props: serde_json::Value| new_el(kind, x, y, w, h, text, color, props);
        let mut list = wb_extra::template(name, 0.0, 0.0, &mk);
        // centre it on the view, frames below everything else
        if let Some((x0, y0, x1, y1)) = wb_extra::bounds(&list) {
            let (mut dx, dy) = ((cx - (x0 + x1) / 2.0).round(), (cy - (y0 + y1) / 2.0).round());
            // don't drop it on top of existing work: put it to the right of everything instead
            let existing = els.get_untracked();
            let clash = existing.iter().any(|e| e.kind != "arrow" && e.x < x1 + dx && e.x + e.w > x0 + dx && e.y < y1 + dy && e.y + e.h > y0 + dy);
            if clash {
                if let Some((_, _, ex1, _)) = wb_extra::bounds(&existing) {
                    dx = (ex1 + 160.0 - x0).round();
                }
            }
            let top = max_z();
            for (i, e) in list.iter_mut().enumerate() {
                e.x += dx;
                e.y += dy;
                e.z = if e.kind == "frame" { -1000.0 + top / 1000.0 + i as f64 * 0.001 } else { top + 1.0 + i as f64 };
            }
        }
        let ids = list.iter().map(|e| e.id.clone()).collect();
        commit_many(list);
        sel.set(ids);
        tool.set(Tool::Select);
        request_animation_frame(move || {
            let all = selected_els();
            if let Some((x0, y0, x1, y1)) = wb_extra::bounds(&all) {
                // bring it into view if it doesn't fit or landed off screen
                let (vw, vh) = view_size.get_untracked();
                let z = zoom.get_untracked();
                let (sx0, sy0) = (x0 * z + vx.get_untracked(), y0 * z + vy.get_untracked());
                let (sx1, sy1) = (x1 * z + vx.get_untracked(), y1 * z + vy.get_untracked());
                if sx0 < 0.0 || sy0 < 0.0 || sx1 > vw || sy1 > vh {
                    show_rect(x0 - 80.0, y0 - 80.0, x1 - x0 + 160.0, y1 - y0 + 160.0);
                }
            }
        });
    };

    // ------------------------------------------------------------ pointer handling
    let start_pinch = move || {
        let t = touches.get_value();
        if t.len() < 2 {
            return;
        }
        let (a, b) = ((t[0].1, t[0].2), (t[1].1, t[1].2));
        let d0 = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt().max(1.0);
        let mid0 = to_local((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        // a second finger means "navigate", not "draw": drop whatever the first one started
        match drag.get_value() {
            Drag::Pen { .. } | Drag::Arrow { .. } | Drag::Marquee { .. } => draft.set(None),
            // put back anything the first finger started to move
            Drag::Move { items, .. } => {
                let back: Vec<WbElement> = items
                    .iter()
                    .filter_map(|(id, x, y)| {
                        let mut e = get(id)?;
                        e.x = *x;
                        e.y = *y;
                        Some(e)
                    })
                    .collect();
                commit_many(back);
                guides.set(vec![]);
            }
            _ => {}
        }
        drag.set_value(Drag::Pinch { d0, mid0, z0: zoom.get_untracked(), v0: (vx.get_untracked(), vy.get_untracked()) });
    };

    let on_down = move |ev: web_sys::PointerEvent| {
        menu.set(None);
        show_templates.set(false);
        show_export.set(false);
        if ev.pointer_type() == "touch" {
            touches.update_value(|t| {
                t.retain(|p| p.0 != ev.pointer_id());
                t.push((ev.pointer_id(), ev.client_x() as f64, ev.client_y() as f64));
            });
            if touches.with_value(|t| t.len()) >= 2 {
                start_pinch();
                return;
            }
        }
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
        if ev.button() == 1 || t == Tool::Hand {
            following.set(None);
            drag.set_value(Drag::Pan { sx: ev.client_x() as f64, sy: ev.client_y() as f64, vx: vx.get_untracked(), vy: vy.get_untracked() });
            return;
        }
        if t == Tool::Laser {
            drag.set_value(Drag::Laser);
            add_laser("me".into(), wx, wy);
            room.live.send(&WsMsg::Laser { from: String::new(), x: wx, y: wy });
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
                        if ev.shift_key() {
                            sel.update(|s| if let Some(i) = s.iter().position(|x| *x == aid) { s.remove(i); } else { s.push(aid) });
                        } else {
                            sel.set(vec![aid]);
                        }
                        return;
                    }
                }
                match hit(wx, wy) {
                    Some(e) => {
                        let mine = expand_groups(vec![e.id.clone()]);
                        if ev.shift_key() {
                            // add to or take out of the selection
                            sel.update(|s| {
                                if s.contains(&e.id) {
                                    s.retain(|x| !mine.contains(x));
                                } else {
                                    s.extend(mine.iter().filter(|m| !s.contains(m)).cloned().collect::<Vec<_>>());
                                }
                            });
                            return;
                        }
                        if !sel.get_untracked().contains(&e.id) {
                            sel.set(mine);
                        }
                        if !can_edit || locked(&e) {
                            return;
                        }
                        // move everything selected; frames carry what's inside them
                        let chosen = selected_els();
                        let mut items: Vec<(String, f64, f64)> = vec![];
                        for x in chosen.iter().filter(|x| !locked(x)) {
                            items.push((x.id.clone(), x.x, x.y));
                        }
                        els.with_untracked(|v| {
                            for f in chosen.iter().filter(|x| x.kind == "frame" && !locked(x)) {
                                for x in v.iter().filter(|x| x.id != f.id && x.kind != "arrow" && !locked(x) && x.x >= f.x && x.y >= f.y && x.x + x.w <= f.x + f.w && x.y + x.h <= f.y + f.h) {
                                    if !items.iter().any(|i| i.0 == x.id) {
                                        items.push((x.id.clone(), x.x, x.y));
                                    }
                                }
                            }
                        });
                        drag.set_value(Drag::Move { start: (wx, wy), primary: e.id.clone(), items });
                    }
                    None if ev.shift_key() || ev.pointer_type() == "pen" => {
                        let d = Drag::Marquee { x0: wx, y0: wy, x1: wx, y1: wy };
                        drag.set_value(d.clone());
                        draft.set(Some(d));
                    }
                    None => {
                        sel.set(vec![]);
                        following.set(None);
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
                sel.set(vec![id.clone()]);
                if kind != "frame" {
                    editing.set(Some(id));
                }
                tool.set(Tool::Select);
            }
        }
    };

    let on_move = move |ev: web_sys::PointerEvent| {
        if ev.pointer_type() == "touch" {
            touches.update_value(|t| {
                if let Some(p) = t.iter_mut().find(|p| p.0 == ev.pointer_id()) {
                    p.1 = ev.client_x() as f64;
                    p.2 = ev.client_y() as f64;
                }
            });
        }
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
            Drag::Pinch { d0, mid0, z0, v0 } => {
                let t = touches.get_value();
                if t.len() < 2 {
                    return;
                }
                let (a, b) = ((t[0].1, t[0].2), (t[1].1, t[1].2));
                let dist = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt().max(1.0);
                let mid = to_local((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let z1 = (*z0 * dist / *d0).clamp(0.1, 4.0);
                // keep the world point that was under the fingers under them
                let (wx0, wy0) = ((mid0.0 - v0.0) / *z0, (mid0.1 - v0.1) / *z0);
                zoom.set(z1);
                vx.set(mid.0 - wx0 * z1);
                vy.set(mid.1 - wy0 * z1);
                following.set(None);
                return;
            }
            Drag::Laser => {
                add_laser("me".into(), wx, wy);
                if now - last_laser.get_value() > 30.0 {
                    last_laser.set_value(now);
                    room.live.send(&WsMsg::Laser { from: String::new(), x: wx, y: wy });
                }
                return;
            }
            Drag::Pan { sx, sy, vx: ox, vy: oy } => {
                vx.set(*ox + ev.client_x() as f64 - *sx);
                vy.set(*oy + ev.client_y() as f64 - *sy);
                return;
            }
            Drag::Move { start, primary, items } => {
                let (mut dx, mut dy) = ((wx - start.0).round(), (wy - start.1).round());
                // snap the grabbed element to its neighbours (hold Alt to move freely)
                let mut gl = vec![];
                if !ev.alt_key() {
                    if let (Some(p), Some(orig)) = (get(primary), items.iter().find(|i| &i.0 == primary)) {
                        let others: Vec<(f64, f64, f64, f64)> = els.with_untracked(|v| {
                            v.iter().filter(|e| e.kind != "arrow" && !items.iter().any(|i| i.0 == e.id)).map(|e| (e.x, e.y, e.w, e.h)).collect()
                        });
                        let (sx, sy, g) = snap((orig.1 + dx, orig.2 + dy, p.w, p.h), &others, 6.0 / zoom.get_untracked());
                        dx += sx;
                        dy += sy;
                        gl = g;
                    }
                }
                guides.set(gl);
                let moved: Vec<WbElement> = items
                    .iter()
                    .filter_map(|(id, ox, oy)| {
                        let mut e = get(id)?;
                        e.x = ox + dx;
                        e.y = oy + dy;
                        Some(e)
                    })
                    .collect();
                if throttle {
                    last_send.set_value(now);
                    for e in &moved {
                        send(e);
                    }
                }
                put_many(moved);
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
            Drag::Arrow { x1, y1, .. } | Drag::Marquee { x1, y1, .. } => {
                *x1 = wx;
                *y1 = wy;
            }
        }
        draft.set(Some(d.clone()));
        drag.set_value(d);
    };

    let on_up = move |ev: web_sys::PointerEvent| {
        if ev.pointer_type() == "touch" {
            touches.update_value(|t| t.retain(|p| p.0 != ev.pointer_id()));
        }
        let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
        let d = drag.get_value();
        if let Drag::Pinch { .. } = d {
            // lifting one finger of two ends the pinch; the other finger does nothing until lifted
            if touches.with_value(|t| t.is_empty()) {
                drag.set_value(Drag::None);
            }
            return;
        }
        drag.set_value(Drag::None);
        draft.set(None);
        guides.set(vec![]);
        match d {
            Drag::Move { items, .. } => {
                for (id, _, _) in items {
                    if let Some(e) = get(&id) {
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
            Drag::Marquee { x0, y0, x1, y1 } => {
                let (ax, bx, ay, by) = (x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1));
                let inside: Vec<String> = els.with_untracked(|v| v.iter().filter(|e| e.kind != "arrow" && e.x >= ax && e.y >= ay && e.x + e.w <= bx && e.y + e.h <= by).map(|e| e.id.clone()).collect());
                let mut ids = expand_groups(inside);
                if ev.shift_key() {
                    let mut cur = sel.get_untracked();
                    cur.extend(ids.into_iter().filter(|i| !cur.contains(i)).collect::<Vec<_>>());
                    ids = cur;
                }
                sel.set(ids);
            }
            _ => {}
        }
    };

    let on_context = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
        let (lx, ly) = to_local(ev.client_x() as f64, ev.client_y() as f64);
        let target = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
        let arrow = target.and_then(|t| t.get_attribute("data-arrow"));
        let on = arrow.or_else(|| hit(wx, wy).map(|e| e.id));
        if let Some(id) = &on {
            if !sel.get_untracked().contains(id) {
                sel.set(expand_groups(vec![id.clone()]));
            }
        }
        menu.set(Some(Menu { x: lx, y: ly, on_el: on.is_some() }));
    };

    let on_wheel = move |ev: web_sys::WheelEvent| {
        ev.prevent_default();
        following.set(None);
        if ev.ctrl_key() || ev.meta_key() {
            let (mx, my) = to_local(ev.client_x() as f64, ev.client_y() as f64);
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
        following.set(None);
        let (w, h) = view_size.get_untracked();
        let (mx, my) = (w / 2.0, h / 2.0);
        let z0 = zoom.get_untracked();
        let z1 = (z0 * f).clamp(0.1, 4.0);
        vx.set(mx - (mx - vx.get_untracked()) * z1 / z0);
        vy.set(my - (my - vy.get_untracked()) * z1 / z0);
        zoom.set(z1);
    };
    let fit = move || {
        following.set(None);
        let Some((minx, miny, maxx, maxy)) = wb_extra::bounds(&els.get_untracked()) else { return };
        measure();
        let (w, h) = view_size.get_untracked();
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
            request_animation_frame(move || {
                measure();
                fit();
            });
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
        let in_input = document().active_element().map(|a| matches!(a.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT") || a.has_attribute("contenteditable")).unwrap_or(false);
        if in_input {
            return;
        }
        let cmd = ev.meta_key() || ev.ctrl_key();
        match ev.key().as_str() {
            "Delete" | "Backspace" if can_edit => {
                let ids: Vec<String> = selected_els().into_iter().filter(|e| !locked(e)).map(|e| e.id).collect();
                if !ids.is_empty() {
                    ev.prevent_default();
                    remove_many(ids);
                }
            }
            "Escape" => {
                sel.set(vec![]);
                menu.set(None);
                following.set(None);
                tool.set(Tool::Select);
            }
            "a" if cmd => {
                ev.prevent_default();
                sel.set(els.with_untracked(|v| v.iter().map(|e| e.id.clone()).collect()));
            }
            "d" if cmd && can_edit => {
                ev.prevent_default();
                duplicate();
            }
            "g" | "G" if cmd && can_edit => {
                ev.prevent_default();
                set_group(!ev.shift_key());
            }
            "]" if can_edit => restack(if cmd { 2 } else { 1 }),
            "[" if can_edit => restack(if cmd { -2 } else { -1 }),
            _ if ev.shift_key() && !cmd && ev.code() == "Digit1" => fit(),
            _ if cmd => {}
            "v" => tool.set(Tool::Select),
            "h" => tool.set(Tool::Hand),
            "l" => tool.set(Tool::Laser),
            "m" => {
                let on = !minimap.get_untracked();
                minimap.set(on);
                api::store_set("codex.wb.minimap", if on { "1" } else { "0" });
            }
            "s" if can_edit => tool.set(Tool::Sticky),
            "r" if can_edit => tool.set(Tool::Rect),
            "o" if can_edit => tool.set(Tool::Ellipse),
            "t" if can_edit => tool.set(Tool::Text),
            "a" if can_edit => tool.set(Tool::Arrow),
            "p" if can_edit => tool.set(Tool::Pen),
            "f" if can_edit => tool.set(Tool::Frame),
            _ => {}
        }
    });
    on_cleanup(move || kb.remove());

    let fire_burst = move |emoji: &str| {
        let (w, h) = view_size.get_untracked();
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
                let (x, y) = view_center();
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
    let sel_count = Memo::new(move |_| sel.with(|s| s.len()));

    let tool_btn = move |t: Tool, icon: &'static str, title: &'static str| {
        view! { <button class="wb-tool" class:active=move || tool.get() == t data-tip=title aria-label=title on:click=move |_| tool.set(t)><Icon name=icon size=18/></button> }
    };
    let mi = move |label: &'static str, keys: &'static str, f: Box<dyn Fn() + Send + Sync>| {
        view! {
            <button class="wb-menu-item" role="menuitem" on:click=move |_| { menu.set(None); f(); }>
                <span>{label}</span>{(!keys.is_empty()).then(|| view! { <kbd>{keys}</kbd> })}
            </button>
        }
    };

    view! {
        <div class="wb-wrap" class:readonly=!can_edit class:following=move || following.get().is_some()>
            <div class="wb-toolbar">
                {tool_btn(Tool::Select, "cursor", "Select (V) · Shift-drag to select several")}
                {tool_btn(Tool::Hand, "dots-vertical", "Pan (H) · or pinch and drag with two fingers")}
                {tool_btn(Tool::Laser, "zap", "Laser pointer (L)")}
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
                    <button class="wb-tool" data-tip="Image" aria-label="Image" on:click=move |_| upload_media("image/*")><Icon name="image" size=18/></button>
                    <button class="wb-tool" data-tip="Record video message" aria-label="Record video message" on:click=move |_| recorder.set(true)><Icon name="video" size=18/></button>
                    <button class="wb-tool" class:active=move || show_templates.get() data-tip="Templates" aria-label="Templates" on:click=move |_| show_templates.update(|v| *v = !*v)><Icon name="grid" size=18/></button>
                })}
            </div>
            <Show when=move || show_templates.get()>
                <div class="wb-templates" role="menu" aria-label="Templates">
                    <div class="wb-pop-title">"Start from a template"</div>
                    {wb_extra::TEMPLATES.iter().map(|(key, name, about)| view! {
                        <button class="wb-template" role="menuitem" on:click=move |_| insert_template(key)>
                            <span class=format!("wb-template-thumb t-{key}")></span>
                            <span><strong>{*name}</strong><span class="muted sm">{*about}</span></span>
                        </button>
                    }).collect_view()}
                </div>
            </Show>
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
                <button class="icon-btn" aria-label="Zoom out" data-tip="Zoom out" on:click=move |_| zoom_by(1.0 / 1.2)>"−"</button>
                <button class="zoom-label" on:click=move |_| { zoom.set(1.0); zoom_by(1.0); } data-tip="Reset to 100%">{move || format!("{:.0}%", zoom.get() * 100.0)}</button>
                <button class="icon-btn" aria-label="Zoom in" data-tip="Zoom in" on:click=move |_| zoom_by(1.2)>"+"</button>
                <button class="icon-btn" aria-label="Fit to content" data-tip="Fit to content (Shift+1)" on:click=move |_| fit()><Icon name="frame" size=15/></button>
                <button class="icon-btn" class:active=move || minimap.get() aria-label="Overview map" data-tip="Overview map (M)" on:click=move |_| {
                    let on = !minimap.get_untracked();
                    minimap.set(on);
                    api::store_set("codex.wb.minimap", if on { "1" } else { "0" });
                }><Icon name="globe" size=15/></button>
                <button class="icon-btn" aria-label="Export" data-tip="Export" on:click=move |_| show_export.update(|v| *v = !*v)><Icon name="download" size=15/></button>
            </div>
            <Show when=move || show_export.get()>
                <div class="wb-export" role="menu">
                    <button class="wb-menu-item" role="menuitem" on:click=move |_| export_board(false)>"Download as PNG"</button>
                    <button class="wb-menu-item" role="menuitem" on:click=move |_| export_board(true)>"Print or save as PDF"</button>
                    <button class="wb-menu-item" role="menuitem" on:click=move |_| { show_export.set(false); copy_image(els.get_untracked()); }>"Copy board as image"</button>
                </div>
            </Show>
            <Show when=move || minimap.get() && loaded.get()>
                <wb_extra::Minimap els=els vx=vx vy=vy zoom=zoom view_size=Signal::derive(move || view_size.get())/>
            </Show>
            <div class="wb-peers">
                {move || {
                    let others = room.live.others();
                    let n = others.len();
                    let f = following.get();
                    view! {
                        {(n > 0).then(|| view! {
                            <div class="wb-peer-list">
                                {others.into_iter().map(|p| {
                                    let cid = p.cid.clone();
                                    let is_f = f.as_deref() == Some(cid.as_str());
                                    let initial = p.name.chars().next().unwrap_or('?').to_uppercase().to_string();
                                    let tip = if is_f { format!("Following {} · click to stop", p.name) } else { format!("Follow {}", p.name) };
                                    view! {
                                        <button class="wb-peer" class:on=is_f style=format!("--c:{}", p.color) data-tip=tip.clone() aria-label=tip
                                            on:click=move |_| {
                                                if following.get_untracked().as_deref() == Some(cid.as_str()) {
                                                    following.set(None);
                                                } else {
                                                    presenting.set(false);
                                                    following.set(Some(cid.clone()));
                                                    if let Some((x, y, w, h)) = peer_views.with_value(|m| m.get(&cid).copied()) { show_rect(x, y, w, h); }
                                                }
                                            }>{initial}</button>
                                    }
                                }).collect_view()}
                            </div>
                        })}
                        <button class="btn xs" class:primary=move || presenting.get() on:click=move |_| { following.set(None); presenting.update(|p| *p = !*p); }>
                            {move || if presenting.get() { "Stop presenting" } else { "Present" }}
                        </button>
                    }
                }}
            </div>
            {move || following.get().map(|cid| {
                let name = room.live.others().into_iter().find(|p| p.cid == cid).map(|p| p.name).unwrap_or_else(|| "someone".into());
                view! { <div class="wb-follow-bar" role="status">{format!("Following {name}")}<button class="btn xs" on:click=move |_| following.set(None)>"Stop"</button></div> }
            })}
            {move || presenting.get().then(|| view! { <div class="wb-follow-bar presenting" role="status">"You're presenting — everyone here follows your view"</div> })}
            <svg node_ref=svg_ref class=move || format!("wb-canvas tool-{:?}", tool.get()).to_lowercase()
                on:pointerdown=on_down on:pointermove=on_move on:pointerup=on_up on:pointercancel=on_up on:wheel=on_wheel on:contextmenu=on_context
                on:dblclick=move |ev| {
                    if !can_edit { return; }
                    let (wx, wy) = to_world(ev.client_x() as f64, ev.client_y() as f64);
                    match hit(wx, wy) {
                        Some(e) if locked(&e) => {}
                        Some(e) if e.kind != "pen" && e.kind != "image" && e.kind != "video" && e.kind != "sticker" => editing.set(Some(e.id)),
                        None => {
                            let e = new_el("sticky", wx - 90.0, wy - 70.0, 180.0, 140.0, "", STICKY_COLORS[(js_sys::Math::random() * 6.0) as usize % 6], json!({}));
                            let id = e.id.clone();
                            commit(e);
                            sel.set(vec![id.clone()]);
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
                        <ElView id=id els=els sel=sel sel_count=sel_count editing=editing can_edit=can_edit commit=Callback::new(move |e: WbElement| commit(e))/>
                    </For>
                    <For each=move || arrows.get() key=|id| id.clone() let:id>
                        <ArrowView id=id els=els sel=sel/>
                    </For>
                    {move || draft.get().map(|d| match d {
                        Drag::Pen { points } => {
                            let p = points.iter().enumerate().map(|(i, (x, y))| format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { "L" })).collect::<String>();
                            view! { <path d=p class="wb-pen" stroke="#7c5cff"/> }.into_any()
                        }
                        Drag::Arrow { x0, y0, x1, y1, .. } => view! { <line x1=x0 y1=y0 x2=x1 y2=y1 class="wb-arrow draft" marker-end="url(#wb-arrow)"/> }.into_any(),
                        Drag::Marquee { x0, y0, x1, y1 } => view! {
                            <rect class="wb-marquee" x=x0.min(x1) y=y0.min(y1) width=(x1 - x0).abs() height=(y1 - y0).abs() stroke-width=move || 1.0 / zoom.get()/>
                        }.into_any(),
                        _ => ().into_any(),
                    })}
                    {move || guides.get().into_iter().map(|g| view! {
                        <line class="wb-guide" x1=g.x1 y1=g.y1 x2=g.x2 y2=g.y2 stroke-width=1.0 / zoom.get_untracked()/>
                    }).collect_view()}
                    // multi-selection outline
                    {move || {
                        if sel_count.get() < 2 { return None; }
                        let ids = sel.get();
                        let list: Vec<WbElement> = els.with(|v| v.iter().filter(|e| ids.contains(&e.id)).cloned().collect());
                        let (x0, y0, x1, y1) = wb_extra::bounds(&list)?;
                        Some(view! { <rect class="wb-multi" x=x0 - 8.0 y=y0 - 8.0 width=x1 - x0 + 16.0 height=y1 - y0 + 16.0 rx="10" stroke-width=1.5 / zoom.get()/> })
                    }}
                </g>
            </svg>
            // live cursors, laser trails & bursts in screen space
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
                <svg class="wb-laser-layer" aria-hidden="true">
                    {move || {
                        let pts = lasers.get();
                        let (z, ox, oy) = (zoom.get(), vx.get(), vy.get());
                        let mut who: Vec<String> = pts.iter().map(|p| p.who.clone()).collect();
                        who.dedup();
                        who.sort();
                        who.dedup();
                        let now = js_sys::Date::now();
                        who.into_iter().map(|w| {
                            let mine: Vec<&LaserPt> = pts.iter().filter(|p| p.who == w).collect();
                            let d: String = mine.iter().enumerate().map(|(i, p)| format!("{}{:.1},{:.1}", if i == 0 { "M" } else { "L" }, p.x * z + ox, p.y * z + oy)).collect();
                            let last = mine.last().map(|p| (p.x * z + ox, p.y * z + oy, now - p.t)).unwrap_or_default();
                            view! {
                                <path d=d class="wb-laser-trail"/>
                                <circle cx=last.0 cy=last.1 r="6" class="wb-laser-dot" opacity=(1.0 - last.2 / 900.0).max(0.0)/>
                            }
                        }).collect_view()
                    }}
                </svg>
                <For each=move || bursts.get() key=|b| b.id let:b>
                    <div class="wb-burst" style=move || format!("left:{}px;top:{}px", b.x * zoom.get() + vx.get(), b.y * zoom.get() + vy.get())>
                        {(0..7).map(|i| view! { <span style=format!("--i:{i};--dx:{}px", (i as f64 - 3.0) * 22.0 + (js_sys::Math::random() - 0.5) * 20.0)>{b.emoji.clone()}</span> }).collect_view()}
                    </div>
                </For>
            </div>
            // selection toolbar
            {move || {
                let ids = sel.get();
                if !can_edit || ids.is_empty() { return None; }
                let list: Vec<WbElement> = els.with(|v| v.iter().filter(|x| ids.contains(&x.id)).cloned().collect());
                let (x0, y0, _, _) = wb_extra::bounds(&list).or_else(|| list.first().map(|e| (e.x, e.y, e.x, e.y)))?;
                let sx = x0 * zoom.get() + vx.get();
                let sy = y0 * zoom.get() + vy.get() - 52.0;
                let any_locked = list.iter().any(locked);
                if list.len() > 1 {
                    let grouped = list.iter().all(|e| group_of(e).is_some() && group_of(e) == group_of(&list[0]));
                    return Some(view! {
                        <div class="wb-el-toolbar" style=format!("left:{}px;top:{}px", sx.max(8.0), sy.max(8.0)) on:pointerdown=|ev| ev.stop_propagation()>
                            <span class="muted sm wb-count">{format!("{} selected", list.len())}</span>
                            <button class="icon-btn" data-tip="Align left" aria-label="Align left" on:click=move |_| align("left")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M2 1v14M4 4h8M4 10h5" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Align centres" aria-label="Align centres" on:click=move |_| align("center")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M8 1v14M3 4h10M5 10h6" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Align right" aria-label="Align right" on:click=move |_| align("right")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M14 1v14M4 4h8M7 10h5" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Align tops" aria-label="Align tops" on:click=move |_| align("top")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M1 2h14M4 4v8M10 4v5" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Align middles" aria-label="Align middles" on:click=move |_| align("middle")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M1 8h14M4 3v10M10 5v6" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Align bottoms" aria-label="Align bottoms" on:click=move |_| align("bottom")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M1 14h14M4 4v8M10 7v5" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Space evenly across" aria-label="Space evenly across" on:click=move |_| align("hspace")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M1 2v12M15 2v12M6 5v6M10 5v6" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <button class="icon-btn" data-tip="Space evenly down" aria-label="Space evenly down" on:click=move |_| align("vspace")><svg width="16" height="16" viewBox="0 0 16 16"><path d="M2 1h12M2 15h12M5 6h6M5 10h6" stroke="currentColor" stroke-width="2" fill="none"/></svg></button>
                            <span class="wb-sep-v"></span>
                            <button class="btn xs" on:click=move |_| set_group(!grouped)>{if grouped { "Ungroup" } else { "Group" }}</button>
                            <button class="icon-btn" data-tip=if any_locked { "Unlock" } else { "Lock" } aria-label=if any_locked { "Unlock" } else { "Lock" } on:click=move |_| set_locked(!any_locked)><Icon name="lock" size=14/></button>
                            <button class="icon-btn danger" data-tip="Delete" aria-label="Delete" on:click=move |_| remove_many(selected_els().into_iter().filter(|e| !locked(e)).map(|e| e.id).collect())><Icon name="trash" size=14/></button>
                        </div>
                    }.into_any());
                }
                let e = list.into_iter().next()?;
                let id = e.id.clone();
                let id3 = id.clone();
                let is_sticky = e.kind == "sticky";
                let has_task = e.props.get("task").is_some();
                let colors: Vec<&'static str> = if is_sticky { STICKY_COLORS.to_vec() } else { SHAPE_COLORS.to_vec() };
                let show_colors = !any_locked && matches!(e.kind.as_str(), "sticky" | "rect" | "ellipse" | "diamond" | "frame");
                Some(view! {
                    <div class="wb-el-toolbar" style=format!("left:{}px;top:{}px", sx.max(8.0), sy.max(8.0)) on:pointerdown=|ev| ev.stop_propagation()>
                        {show_colors.then(|| colors.into_iter().map(|col| { let id = id.clone(); view! {
                            <button class="swatch" style=format!("background:{col}") aria-label=format!("Colour {col}") on:click=move |_| { if let Some(mut e) = get(&id) { e.color = col.into(); commit(e); } }></button>
                        } }).collect_view())}
                        {any_locked.then(|| view! { <span class="muted sm wb-count"><Icon name="lock" size=12/>" Locked"</span> })}
                        <button class="icon-btn" data-tip="Bring forward (])" aria-label="Bring forward" on:click=move |_| restack(1)><Icon name="refresh" size=14/></button>
                        <button class="icon-btn" data-tip=if any_locked { "Unlock" } else { "Lock" } aria-label=if any_locked { "Unlock" } else { "Lock" } on:click=move |_| set_locked(!any_locked)><Icon name="lock" size=14/></button>
                        {(is_sticky && !has_task && !any_locked).then(|| { let id = id3.clone(); view! {
                            <button class="btn xs" on:click=move |_| to_task.set(Some(id.clone()))><Icon name="check" size=14/>"Convert to task"</button>
                        } })}
                        {(!any_locked).then(|| view! { <button class="icon-btn danger" data-tip="Delete" aria-label="Delete" on:click=move |_| remove_many(vec![id3.clone()])><Icon name="trash" size=14/></button> })}
                    </div>
                }.into_any())
            }}
            // right-click menu
            {move || menu.get().map(|m| {
                let list = selected_els();
                let any_locked = list.iter().any(locked);
                let is_frame = list.len() == 1 && list[0].kind == "frame";
                let multi = list.len() > 1;
                let grouped = multi && list.iter().all(|e| group_of(e).is_some() && group_of(e) == group_of(&list[0]));
                let (vw, vh) = view_size.get_untracked();
                let (x, y) = (m.x.min(vw - 230.0).max(4.0), m.y.min(vh - 330.0).max(4.0));
                view! {
                    <div class="wb-menu" role="menu" style=format!("left:{x}px;top:{y}px") on:pointerdown=|ev| ev.stop_propagation() on:contextmenu=|ev| ev.prevent_default()>
                        {if m.on_el {
                            view! {
                                {(can_edit && !any_locked).then(|| view! {
                                    {mi("Duplicate", "⌘D", Box::new(duplicate))}
                                    {mi("Bring forward", "]", Box::new(move || restack(1)))}
                                    {mi("Send backward", "[", Box::new(move || restack(-1)))}
                                    {mi("Bring to front", "⌘]", Box::new(move || restack(2)))}
                                    {mi("Send to back", "⌘[", Box::new(move || restack(-2)))}
                                    {multi.then(|| mi(if grouped { "Ungroup" } else { "Group" }, if grouped { "⌘⇧G" } else { "⌘G" }, Box::new(move || set_group(!grouped))))}
                                })}
                                {can_edit.then(|| mi(if any_locked { "Unlock" } else { "Lock" }, "", Box::new(move || set_locked(!any_locked))))}
                                {mi(if is_frame { "Copy frame as image" } else { "Copy as image" }, "", Box::new(move || copy_image(selected_els())))}
                                {(can_edit && !any_locked).then(|| view! {
                                    <div class="wb-menu-sep"></div>
                                    <button class="wb-menu-item danger" role="menuitem" on:click=move |_| { menu.set(None); remove_many(selected_els().into_iter().map(|e| e.id).collect()); }><span>"Delete"</span><kbd>"⌫"</kbd></button>
                                })}
                            }.into_any()
                        } else {
                            view! {
                                {mi("Select all", "⌘A", Box::new(move || sel.set(els.with_untracked(|v| v.iter().map(|e| e.id.clone()).collect()))))}
                                {mi("Fit to content", "⇧1", Box::new(fit))}
                                {mi("Download board as PNG", "", Box::new(move || export_board(false)))}
                                {can_edit.then(|| mi("Insert a template…", "", Box::new(move || show_templates.set(true))))}
                            }.into_any()
                        }}
                    </div>
                }
            })}
            {move || to_task.get().map(|eid| view! {
                <StickyToTask page_id=page_id.get_value() el_id=eid on_close=Callback::new(move |_| to_task.set(None))/>
            })}
            <Show when=move || recorder.get()>
                <crate::video::Recorder space=page.space.id.clone() on_close=Callback::new(move |_| recorder.set(false)) on_done=Callback::new(move |m: Media| {
                    recorder.set(false);
                    let (x, y) = view_center();
                    commit(new_el("video", x - 180.0, y - 120.0, 360.0, 240.0, &m.name, "", json!({ "media_id": m.id })));
                })/>
            </Show>
            {move || { let _ = c; }}
        </div>
    }
}

#[component]
fn ElView(id: String, els: RwSignal<Vec<WbElement>>, sel: RwSignal<Vec<String>>, sel_count: Memo<usize>, editing: RwSignal<Option<String>>, can_edit: bool, commit: Callback<WbElement>) -> impl IntoView {
    let idv = StoredValue::new(id);
    let el = Memo::new(move |_| els.with(|v| v.iter().find(|e| e.id == idv.get_value()).cloned()));
    let is_sel = Memo::new(move |_| sel.with(|s| s.contains(&idv.get_value())));
    move || {
        let Some(e) = el.get() else { return ().into_any() };
        let is_sel = is_sel.get();
        let alone = sel_count.get() == 1;
        let is_locked = locked(&e);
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
            if is_edit && can_edit && !is_locked {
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
            <g class="wb-el" class:selected=is_sel class:locked=is_locked data-id=e.id.clone()>
                {shape}
                {label}
                {task_badge}
                {is_sel.then(|| view! {
                    <rect x=x - 4.0 y=y - 4.0 width=w + 8.0 height=h + 8.0 rx="8" class="wb-sel"/>
                    {(can_edit && alone && !is_locked).then(|| view! { <rect x=x + w - 5.0 y=y + h - 5.0 width="12" height="12" rx="3" class="wb-handle" data-resize=e.id.clone()/> })}
                })}
            </g>
        }
        .into_any()
    }
}

#[component]
fn ArrowView(id: String, els: RwSignal<Vec<WbElement>>, sel: RwSignal<Vec<String>>) -> impl IntoView {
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
        let sel = sel.with(|s| s.contains(&a.id));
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
