//! Drag and drop for the sidebar page tree.
//!
//! Built on pointer events rather than HTML5 drag and drop, because the
//! Android and iOS webviews never fire HTML5 drag events for touch. With a
//! mouse a page is picked up once the pointer moves a few pixels; on touch it
//! is picked up by a long press, so a normal swipe still scrolls the sidebar.
//!
//! Dropping on the middle of a row nests the page inside it; dropping on the
//! top or bottom edge puts it above or below that row. Dropping on a space
//! header moves it to the end of that space's top level.

use crate::{api, state::*};
use codex_core::{PageFull, PageMeta};
use gloo_timers::callback::Timeout;
use leptos::prelude::*;
use std::cell::{Cell, RefCell};
use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Element, HtmlElement, PointerEvent};

const LONG_PRESS_MS: u32 = 400;
const MOUSE_SLOP: f64 = 5.0;
const TOUCH_SLOP: f64 = 10.0;
const EDGE_SCROLL_PX: f64 = 40.0;

#[derive(Clone, PartialEq)]
struct DropSpot {
    target: Option<String>,
    space: String,
    position: &'static str,
}

struct Drag {
    page: String,
    label: String,
    /// The dragged `.tree-node`, used to reject drops into its own subtree.
    node: Element,
    pointer: i32,
    touch: bool,
    x0: f64,
    y0: f64,
    active: bool,
    _timer: Option<Timeout>,
    ghost: Option<HtmlElement>,
    over: Option<(Element, DropSpot)>,
}

thread_local! {
    static DRAG: RefCell<Option<Drag>> = const { RefCell::new(None) };
    static SUPPRESS_CLICK: Cell<bool> = const { Cell::new(false) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

/// Call from a tree row's `pointerdown`.
pub fn begin(ev: &PointerEvent, page_id: &str, label: &str) {
    let touch = ev.pointer_type() != "mouse";
    if !touch && ev.button() != 0 {
        return;
    }
    let Some(origin) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
        return;
    };
    // the row's own buttons (expand, add child) keep their normal behaviour
    if origin.closest("button").ok().flatten().is_some() {
        return;
    }
    let Some(node) = origin.closest(".tree-node").ok().flatten() else {
        return;
    };
    install();
    cleanup();
    let pointer = ev.pointer_id();
    let timer = touch.then(|| {
        Timeout::new(LONG_PRESS_MS, move || {
            let still_pending = DRAG.with(|d| {
                d.borrow()
                    .as_ref()
                    .is_some_and(|d| d.pointer == pointer && !d.active)
            });
            if still_pending {
                activate();
                let _ = window().navigator().vibrate_with_duration(12);
            }
        })
    });
    DRAG.with(|d| {
        *d.borrow_mut() = Some(Drag {
            page: page_id.to_string(),
            label: label.to_string(),
            node,
            pointer,
            touch,
            x0: ev.client_x() as f64,
            y0: ev.client_y() as f64,
            active: false,
            _timer: timer,
            ghost: None,
            over: None,
        })
    });
}

fn install() {
    if INSTALLED.with(|i| i.replace(true)) {
        return;
    }
    let w = window();
    let on = |name: &str, f: Closure<dyn FnMut(web_sys::Event)>, passive: bool, capture: bool| {
        let opts = web_sys::AddEventListenerOptions::new();
        opts.set_passive(passive);
        opts.set_capture(capture);
        let _ = w.add_event_listener_with_callback_and_add_event_listener_options(
            name,
            f.as_ref().unchecked_ref(),
            &opts,
        );
        f.forget();
    };
    on(
        "pointermove",
        Closure::new(|e: web_sys::Event| on_move(e.unchecked_into())),
        false,
        false,
    );
    on(
        "pointerup",
        Closure::new(|e: web_sys::Event| on_up(e.unchecked_into(), true)),
        false,
        false,
    );
    on(
        "pointercancel",
        Closure::new(|e: web_sys::Event| on_up(e.unchecked_into(), false)),
        false,
        false,
    );
    // Once a touch drag is live, stop the browser from scrolling the page under it.
    on(
        "touchmove",
        Closure::new(|e: web_sys::Event| {
            if is_active() {
                e.prevent_default();
            }
        }),
        false,
        false,
    );
    // A long press would otherwise open the link's context menu on Android.
    on(
        "contextmenu",
        Closure::new(|e: web_sys::Event| {
            if DRAG.with(|d| d.borrow().as_ref().is_some_and(|d| d.touch)) {
                e.prevent_default();
            }
        }),
        false,
        true,
    );
    // The release after a drag must not also follow the page link.
    on(
        "click",
        Closure::new(|e: web_sys::Event| {
            // only clicks on the tree itself (e.g. an Undo toast right after a drop is fine)
            let in_tree = e.target().and_then(|t| t.dyn_into::<Element>().ok()).and_then(|t| t.closest(".sidebar").ok().flatten()).is_some();
            if in_tree && SUPPRESS_CLICK.with(|s| s.get()) {
                e.prevent_default();
                e.stop_propagation();
            }
        }),
        false,
        true,
    );
}

pub fn is_active() -> bool {
    DRAG.with(|d| d.borrow().as_ref().is_some_and(|d| d.active))
}

fn activate() {
    DRAG.with(|d| {
        let mut d = d.borrow_mut();
        let Some(d) = d.as_mut() else { return };
        d.active = true;
        let doc = document();
        if let Ok(g) = doc.create_element("div") {
            g.set_class_name("tree-ghost");
            g.set_text_content(Some(&d.label));
            if let Some(body) = doc.body() {
                let _ = body.append_child(&g);
                let _ = body.set_attribute("data-tree-dragging", "");
            }
            let g: HtmlElement = g.unchecked_into();
            place_ghost(&g, d.x0, d.y0);
            d.ghost = Some(g);
        }
        let _ = d.node.set_attribute("data-dragging", "");
    });
}

fn place_ghost(g: &HtmlElement, x: f64, y: f64) {
    let _ = g.style().set_property(
        "transform",
        &format!("translate({}px, {}px)", x + 12.0, y + 8.0),
    );
}

fn on_move(ev: PointerEvent) {
    let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
    let mut start = false;
    let mut cancel = false;
    let handled = DRAG.with(|d| {
        let mut d = d.borrow_mut();
        let Some(d) = d.as_mut() else { return false };
        if d.pointer != ev.pointer_id() {
            return false;
        }
        if !d.active {
            let dist = (x - d.x0).hypot(y - d.y0);
            if d.touch && dist > TOUCH_SLOP {
                cancel = true; // the user is scrolling, not dragging
            } else if !d.touch && dist > MOUSE_SLOP {
                start = true;
            }
        }
        true
    });
    if !handled {
        return;
    }
    if cancel {
        cleanup();
        return;
    }
    if start {
        activate();
    }
    if !is_active() {
        return;
    }
    ev.prevent_default();
    let spot = hit_test(x, y);
    DRAG.with(|d| {
        let mut d = d.borrow_mut();
        let Some(d) = d.as_mut() else { return };
        if let Some(g) = &d.ghost {
            place_ghost(g, x, y);
        }
        if d.over.as_ref().map(|(e, s)| (e, s)) != spot.as_ref().map(|(e, s)| (e, s)) {
            if let Some((el, _)) = &d.over {
                let _ = el.remove_attribute("data-drop");
            }
            if let Some((el, s)) = &spot {
                let _ = el.set_attribute("data-drop", s.position);
            }
            d.over = spot;
        }
    });
    edge_scroll(y);
}

/// Works out where a drop at (x, y) would land, and the row to highlight.
fn hit_test(x: f64, y: f64) -> Option<(Element, DropSpot)> {
    let hit = document().element_from_point(x as f32, y as f32)?;
    let row = hit
        .closest(".tree-row[data-page], .space-row[data-space]")
        .ok()??;
    let dragged = DRAG.with(|d| d.borrow().as_ref().map(|d| d.node.clone()))?;
    if dragged.contains(Some(&row)) {
        return None; // onto itself or one of its own children
    }
    let space = row.get_attribute("data-space").unwrap_or_default();
    let Some(page) = row.get_attribute("data-page") else {
        return Some((
            row,
            DropSpot {
                target: None,
                space,
                position: "inside",
            },
        ));
    };
    let rect = row.get_bounding_client_rect();
    let rel = if rect.height() > 0.0 {
        (y - rect.top()) / rect.height()
    } else {
        0.5
    };
    let open = row.get_attribute("data-open").is_some();
    let position = if rel < 0.25 {
        "before"
    } else if rel > 0.75 {
        // below an expanded folder means "first thing inside it"
        if open {
            "inside_start"
        } else {
            "after"
        }
    } else {
        "inside"
    };
    Some((
        row,
        DropSpot {
            target: Some(page),
            space,
            position,
        },
    ))
}

fn edge_scroll(y: f64) {
    let Ok(Some(list)) = document().query_selector(".sidebar .spaces") else {
        return;
    };
    let r = list.get_bounding_client_rect();
    if y < r.top() + EDGE_SCROLL_PX {
        list.set_scroll_top(list.scroll_top() - 10);
    } else if y > r.bottom() - EDGE_SCROLL_PX {
        list.set_scroll_top(list.scroll_top() + 10);
    }
}

fn on_up(ev: PointerEvent, commit: bool) {
    let mine = DRAG.with(|d| {
        d.borrow()
            .as_ref()
            .is_some_and(|d| d.pointer == ev.pointer_id())
    });
    if !mine {
        return;
    }
    let done = DRAG.with(|d| {
        let d = d.borrow();
        let d = d.as_ref()?;
        d.active
            .then(|| (d.page.clone(), d.over.as_ref().map(|(_, s)| s.clone())))
    });
    cleanup();
    let Some((page, spot)) = done else { return };
    SUPPRESS_CLICK.with(|s| s.set(true));
    Timeout::new(400, || SUPPRESS_CLICK.with(|s| s.set(false))).forget();
    if let (true, Some(spot)) = (commit, spot) {
        send(page, spot);
    }
}

fn cleanup() {
    let Some(d) = DRAG.with(|d| d.borrow_mut().take()) else {
        return;
    };
    if let Some(g) = d.ghost {
        g.remove();
    }
    if let Some((el, _)) = d.over {
        let _ = el.remove_attribute("data-drop");
    }
    let _ = d.node.remove_attribute("data-dragging");
    if let Some(body) = document().body() {
        let _ = body.remove_attribute("data-tree-dragging");
    }
}

fn send(page: String, spot: DropSpot) {
    if let (Some(t), "inside" | "inside_start") = (&spot.target, spot.position) {
        // show the page where it landed
        api::store_set(&format!("codex.open.{t}"), "1");
    }
    spawn(async move {
        // remember where it was, so the move can be undone
        let back = where_it_is(&page).await;
        let body = serde_json::json!({ "target": spot.target, "space_id": spot.space, "position": spot.position });
        let moved: PageMeta = api::post(&format!("/api/pages/{page}/move"), &body).await?;
        ctx().tree_rev.update(|v| *v += 1);
        if let Some(back) = back {
            ctx().toast_action("ok", format!("Moved “{}”", moved.title), "Undo", Callback::new(move |_| {
                let (page, back) = (page.clone(), back.clone());
                spawn(async move {
                    let _: PageMeta = api::post(&format!("/api/pages/{page}/move"), &back).await?;
                    ctx().tree_rev.update(|v| *v += 1);
                    Ok(())
                });
            }));
        }
        Ok(())
    });
}

/// A move request that would put the page back where it is now: after its previous
/// sibling, or first under its parent.
async fn where_it_is(page: &str) -> Option<serde_json::Value> {
    let full: PageFull = api::get(&format!("/api/pages/{page}")).await.ok()?;
    let m = full.meta;
    let tree: Vec<PageMeta> = api::get(&format!("/api/spaces/{}/tree", m.space_id)).await.ok()?;
    let prev = tree.iter().filter(|p| p.parent_id == m.parent_id && p.id != m.id && p.pos < m.pos).max_by(|a, b| a.pos.partial_cmp(&b.pos).unwrap_or(std::cmp::Ordering::Equal));
    Some(match prev {
        Some(p) => serde_json::json!({ "target": p.id, "space_id": m.space_id, "position": "after" }),
        None => serde_json::json!({ "target": m.parent_id, "space_id": m.space_id, "position": "inside_start" }),
    })
}
