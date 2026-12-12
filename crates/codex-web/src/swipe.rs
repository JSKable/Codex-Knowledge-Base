//! Swipe gestures for the sidebar on phones.
//!
//! On narrow screens the sidebar is an off-canvas drawer. Swiping right opens
//! it and swiping left closes it; the drawer follows the finger and settles
//! open or closed on release, depending on how far and how fast it moved.
//!
//! The Back button (Android's, or a browser's) closes an open drawer instead of
//! leaving the page: see [`sync_history`].
//!
//! An opening swipe can start anywhere except on things that use horizontal
//! drags themselves: text fields and editors, the whiteboard canvas, and
//! anything that scrolls sideways (tables, boards, tab strips) and isn't
//! already scrolled to its left edge. A gesture only counts once it is
//! clearly horizontal, so vertical scrolling is never interrupted.

use crate::state::*;
use leptos::prelude::*;
use std::cell::{Cell, RefCell};
use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Element, HtmlElement, TouchEvent};

/// Widths at or below this are "mobile": the sidebar is an overlay drawer.
/// Keep in step with the `max-width: 860px` media query in style.css.
pub const MOBILE_MAX_WIDTH: f64 = 860.0;
/// Movement before deciding whether a touch is a horizontal swipe.
const SLOP: f64 = 10.0;
/// Release faster than this (px/ms) settles in the swipe's direction.
const FLING_SPEED: f64 = 0.35;

pub fn is_mobile() -> bool {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .is_some_and(|w| w <= MOBILE_MAX_WIDTH)
}

struct Gesture {
    x0: f64,
    y0: f64,
    /// Whether the drawer was open when the touch started.
    from_open: bool,
    /// None until the touch moves past the slop; then whether it is a drawer drag.
    locked: Option<bool>,
    width: f64,
    last_x: f64,
    last_t: f64,
    velocity: f64,
}

thread_local! {
    static GESTURE: RefCell<Option<Gesture>> = const { RefCell::new(None) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
    /// A drawer history entry was pushed and hasn't been left yet.
    static PUSHED: Cell<bool> = const { Cell::new(false) };
}

/// Installs the document-level touch listeners once.
pub fn install() {
    if INSTALLED.with(|i| i.replace(true)) {
        return;
    }
    let w = window();
    let on = |name: &str, f: Closure<dyn FnMut(TouchEvent)>, passive: bool| {
        let opts = web_sys::AddEventListenerOptions::new();
        opts.set_passive(passive);
        let _ = w.add_event_listener_with_callback_and_add_event_listener_options(name, f.as_ref().unchecked_ref(), &opts);
        f.forget();
    };
    on("touchstart", Closure::new(on_start), true);
    // Not passive: once a drawer drag is locked in, it stops the page from scrolling.
    on("touchmove", Closure::new(on_move), false);
    on("touchend", Closure::new(|e: TouchEvent| on_end(e, true)), true);
    on("touchcancel", Closure::new(|e: TouchEvent| on_end(e, false)), true);
    // Leaving the drawer's history entry (Back, or navigating from the drawer)
    // closes the drawer. Browsers fire `popstate` for every hash change too, so
    // only act when the drawer pushed an entry.
    let pop = Closure::<dyn FnMut(web_sys::Event)>::new(|_| {
        if !PUSHED.with(|p| p.get()) || on_drawer_entry() {
            return;
        }
        PUSHED.with(|p| p.set(false));
        if let Some(c) = try_ctx() {
            if c.sidebar_open.get_untracked() {
                c.sidebar_open.set(false);
            }
        }
    });
    let _ = w.add_event_listener_with_callback("popstate", pop.as_ref().unchecked_ref());
    pop.forget();
}

// ---------------------------------------------------------------- Back button
//
// On Android the Back button walks the WebView's history (Tauri goes back while
// it can, and only then closes the app). So opening the drawer on a phone pushes
// a history entry for the same URL, marked with `DRAWER_STATE`; Back pops it,
// which `popstate` turns into closing the drawer, and the page stays put.
// Closing the drawer any other way pops the entry itself, and navigating from
// the drawer replaces it (see `state::navigate`), so no Back press is ever spent
// on a drawer that is no longer open.

const DRAWER_STATE: &str = "codexDrawer";

/// Whether the current history entry is the one pushed for the open drawer.
pub fn on_drawer_entry() -> bool {
    window()
        .history()
        .ok()
        .and_then(|h| h.state().ok())
        .and_then(|s| js_sys::Reflect::get(&s, &DRAWER_STATE.into()).ok())
        .is_some_and(|v| v.is_truthy())
}

/// Keeps the drawer's history entry in step with whether it is open.
/// Call whenever `sidebar_open` changes.
pub fn sync_history(open: bool) {
    let Ok(history) = window().history() else { return };
    if open && is_mobile() && !on_drawer_entry() {
        let state = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&state, &DRAWER_STATE.into(), &JsValue::TRUE);
        if history.push_state(&state, "").is_ok() {
            PUSHED.with(|p| p.set(true));
        }
    } else if !open && on_drawer_entry() {
        let _ = history.back();
    }
}

fn sidebar() -> Option<HtmlElement> {
    document().query_selector(".app .sidebar").ok().flatten().and_then(|e| e.dyn_into().ok())
}

fn scrim() -> Option<HtmlElement> {
    document().query_selector(".app .sidebar-scrim").ok().flatten().and_then(|e| e.dyn_into().ok())
}

fn now() -> f64 {
    js_sys::Date::now()
}

fn on_start(ev: TouchEvent) {
    GESTURE.with(|g| *g.borrow_mut() = None);
    if ev.touches().length() != 1 || !is_mobile() || crate::tree_dnd::is_active() {
        return;
    }
    let Some(c) = try_ctx() else { return };
    if c.user.get_untracked().is_none() || c.palette.get_untracked() || c.new_page.get_untracked().is_some() {
        return;
    }
    let Some(t) = ev.touches().get(0) else { return };
    let Some(sb) = sidebar() else { return };
    let from_open = c.sidebar_open.get_untracked();
    let target = ev.target().and_then(|t| t.dyn_into::<Element>().ok());
    if !from_open && target.as_ref().is_some_and(blocks_open_swipe) {
        return;
    }
    let (x, y) = (t.client_x() as f64, t.client_y() as f64);
    GESTURE.with(|g| {
        *g.borrow_mut() = Some(Gesture {
            x0: x,
            y0: y,
            from_open,
            locked: None,
            width: sb.get_bounding_client_rect().width().max(1.0),
            last_x: x,
            last_t: now(),
            velocity: 0.0,
        })
    });
}

/// Elements where a rightward drag means something else.
fn blocks_open_swipe(el: &Element) -> bool {
    if el
        .closest("input, textarea, select, [contenteditable=''], [contenteditable='true'], .wb-wrap, .modal-backdrop, .palette, .popover, .side-panel")
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }
    // Anything between the target and the page that can still scroll left.
    let mut cur = Some(el.clone());
    while let Some(e) = cur {
        if e.class_list().contains("content") || e.class_list().contains("app") {
            break;
        }
        if e.scroll_width() > e.client_width() + 1 && e.scroll_left() > 0 {
            let ox = window()
                .get_computed_style(&e)
                .ok()
                .flatten()
                .and_then(|s| s.get_property_value("overflow-x").ok())
                .unwrap_or_default();
            if ox == "auto" || ox == "scroll" {
                return true;
            }
        }
        cur = e.parent_element();
    }
    false
}

/// How far open the drawer is for this finger position, 0.0 (closed) to 1.0 (open).
fn progress(g: &Gesture, x: f64) -> f64 {
    let dx = x - g.x0;
    let base = if g.from_open { 1.0 } else { 0.0 };
    (base + dx / g.width).clamp(0.0, 1.0)
}

fn apply(p: f64, width: f64) {
    if let Some(sb) = sidebar() {
        let s = sb.style();
        let _ = s.set_property("transition", "none");
        let _ = s.set_property("visibility", "visible");
        let _ = s.set_property("transform", &format!("translateX({}px)", (p - 1.0) * width));
    }
    if let Some(sc) = scrim() {
        let s = sc.style();
        let _ = s.set_property("transition", "none");
        let _ = s.set_property("opacity", &p.to_string());
    }
}

fn clear_inline() {
    for el in [sidebar(), scrim()].into_iter().flatten() {
        let s = el.style();
        for p in ["transition", "visibility", "transform", "opacity"] {
            let _ = s.remove_property(p);
        }
    }
}

fn on_move(ev: TouchEvent) {
    let Some(t) = ev.touches().get(0) else { return };
    let (x, y) = (t.client_x() as f64, t.client_y() as f64);
    let drawing = GESTURE.with(|g| {
        let mut g = g.borrow_mut();
        let gs = g.as_mut()?;
        if crate::tree_dnd::is_active() || ev.touches().length() != 1 {
            *g = None;
            return None;
        }
        if gs.locked.is_none() {
            let (dx, dy) = (x - gs.x0, y - gs.y0);
            if dx.abs() < SLOP && dy.abs() < SLOP {
                return None;
            }
            // Clearly sideways, and in the direction that changes the drawer.
            let horizontal = dx.abs() > dy.abs() * 1.4;
            let useful = if gs.from_open { dx < 0.0 } else { dx > 0.0 };
            gs.locked = Some(horizontal && useful);
            if gs.locked == Some(false) {
                *g = None;
                return None;
            }
            // Start tracking from here so the drawer doesn't jump by the slop.
            gs.x0 = x;
        }
        let t_now = now();
        let dt = (t_now - gs.last_t).max(1.0);
        gs.velocity = 0.8 * ((x - gs.last_x) / dt) + 0.2 * gs.velocity;
        gs.last_x = x;
        gs.last_t = t_now;
        Some((progress(gs, x), gs.width))
    });
    if let Some((p, width)) = drawing {
        if ev.cancelable() {
            ev.prevent_default();
        }
        apply(p, width);
    }
}

fn on_end(ev: TouchEvent, commit: bool) {
    let Some(gs) = GESTURE.with(|g| g.borrow_mut().take()) else { return };
    if gs.locked != Some(true) {
        return;
    }
    let x = ev.changed_touches().get(0).map(|t| t.client_x() as f64).unwrap_or(gs.last_x);
    let open = if !commit {
        gs.from_open
    } else if gs.velocity.abs() > FLING_SPEED {
        gs.velocity > 0.0
    } else {
        progress(&gs, x) > 0.5
    };
    // Hand back to the stylesheet's transition, which animates to the final state.
    clear_inline();
    if let Some(c) = try_ctx() {
        c.sidebar_open.set(open);
    }
}
