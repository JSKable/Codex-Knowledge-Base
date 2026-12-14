//! Whiteboard helpers: templates, export (PNG, print to PDF, copy as image) and the minimap.

use crate::{blocks_view::media_src, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen::JsCast;

pub const TEMPLATES: [(&str, &str, &str); 4] = [
    ("retro", "Retrospective", "Went well · To improve · Action items"),
    ("journey", "User journey", "Stages with what users do, think and feel"),
    ("matrix", "2×2 matrix", "Impact vs effort, or any two axes"),
    ("flow", "Flowchart", "Start, steps, a decision and an end"),
];

/// Elements for a template, laid out from (x, y). `mk(kind, x, y, w, h, text, color, props)`
/// creates an element with a fresh id; arrows refer to elements by id.
pub fn template(name: &str, x: f64, y: f64, mk: &dyn Fn(&str, f64, f64, f64, f64, &str, &str, serde_json::Value) -> WbElement) -> Vec<WbElement> {
    let mut out = vec![];
    match name {
        "retro" => {
            for (i, (title, color, note)) in [("😀 Went well", "#ecfdf5", "#bbf7d0"), ("😕 To improve", "#fff1f2", "#fbcfe8"), ("🔧 Action items", "#eff6ff", "#bfdbfe")].iter().enumerate() {
                let fx = x + i as f64 * 380.0;
                out.push(mk("frame", fx, y, 350.0, 460.0, title, color, json!({})));
                out.push(mk("sticky", fx + 24.0, y + 30.0, 150.0, 110.0, "", note, json!({})));
            }
        }
        "journey" => {
            let stages = ["Discover", "Sign up", "First use", "Get value", "Come back"];
            let rows = [("Doing", "#e0e7ff"), ("Thinking", "#fef9c3"), ("Feeling", "#fce7f3")];
            for (i, s) in stages.iter().enumerate() {
                let fx = x + 160.0 + i as f64 * 230.0;
                out.push(mk("frame", fx, y, 210.0, 520.0, s, "#f8fafc", json!({})));
                for (j, (_, c)) in rows.iter().enumerate() {
                    out.push(mk("sticky", fx + 20.0, y + 30.0 + j as f64 * 160.0, 170.0, 130.0, "", c, json!({})));
                }
            }
            for (j, (label, _)) in rows.iter().enumerate() {
                out.push(mk("text", x, y + 80.0 + j as f64 * 160.0, 140.0, 40.0, label, "transparent", json!({})));
            }
        }
        "matrix" => {
            out.push(mk("frame", x, y, 760.0, 620.0, "Impact vs effort", "#ffffff", json!({})));
            let q = [("Quick wins", "#dcfce7", 0.0, 0.0), ("Big bets", "#e0e7ff", 1.0, 0.0), ("Fill-ins", "#fef9c3", 0.0, 1.0), ("Time sinks", "#fce7f3", 1.0, 1.0)];
            for (label, c, cx, cy) in q {
                out.push(mk("rect", x + 40.0 + cx * 350.0, y + 40.0 + cy * 280.0, 330.0, 260.0, label, c, json!({})));
            }
            out.push(mk("text", x + 290.0, y + 590.0, 180.0, 30.0, "Effort →", "transparent", json!({})));
            out.push(mk("text", x - 150.0, y + 290.0, 140.0, 30.0, "↑ Impact", "transparent", json!({})));
        }
        _ => {
            let start = mk("ellipse", x, y, 160.0, 80.0, "Start", "#dcfce7", json!({}));
            let step = mk("rect", x + 230.0, y, 180.0, 80.0, "Do the thing", "#e0e7ff", json!({}));
            let ask = mk("diamond", x + 480.0, y - 20.0, 180.0, 120.0, "Did it work?", "#fef9c3", json!({}));
            let fix = mk("rect", x + 480.0, y + 170.0, 180.0, 80.0, "Fix it", "#ffedd5", json!({}));
            let end = mk("ellipse", x + 740.0, y, 160.0, 80.0, "Done", "#dcfce7", json!({}));
            let link = |a: &WbElement, b: &WbElement, label: &str| {
                let mut ar = mk("arrow", a.x, a.y, 10.0, 10.0, label, "#64748b", json!({ "from": a.id, "to": b.id }));
                ar.text = label.into();
                ar
            };
            let arrows = [link(&start, &step, ""), link(&step, &ask, ""), link(&ask, &end, "Yes"), link(&ask, &fix, "No"), link(&fix, &step, "")];
            out.extend([start, step, ask, fix, end]);
            out.extend(arrows);
        }
    }
    out
}

/// Bounds of elements (frames include their title above).
pub fn bounds(els: &[WbElement]) -> Option<(f64, f64, f64, f64)> {
    let shapes: Vec<&WbElement> = els.iter().filter(|e| e.kind != "arrow").collect();
    if shapes.is_empty() {
        return None;
    }
    let minx = shapes.iter().map(|e| e.x).fold(f64::MAX, f64::min);
    let miny = shapes.iter().map(|e| if e.kind == "frame" { e.y - 28.0 } else { e.y }).fold(f64::MAX, f64::min);
    let maxx = shapes.iter().map(|e| e.x + e.w).fold(f64::MIN, f64::max);
    let maxy = shapes.iter().map(|e| e.y + e.h).fold(f64::MIN, f64::max);
    Some((minx, miny, maxx, maxy))
}

fn esc(s: &str) -> String {
    codex_core::text::escape_html(s)
}

/// A standalone SVG of the given elements, with inline styles (no app CSS) so it renders
/// the same as an image. Images are embedded as data URLs.
pub async fn standalone_svg(els: &[WbElement], all: &[WbElement]) -> Option<(String, f64, f64)> {
    let (minx, miny, maxx, maxy) = bounds(els)?;
    let pad = 32.0;
    let (w, h) = (maxx - minx + pad * 2.0, maxy - miny + pad * 2.0);
    let mut sorted: Vec<&WbElement> = els.iter().collect();
    sorted.sort_by(|a, b| a.z.partial_cmp(&b.z).unwrap_or(std::cmp::Ordering::Equal));
    let mut body = String::new();
    let find = |id: &str| all.iter().find(|e| e.id == id);
    for e in sorted {
        let (x, y, ew, eh) = (e.x - minx + pad, e.y - miny + pad, e.w, e.h);
        let text_block = |size: f64, weight: u32, align: &str| {
            format!(
                "<foreignObject x='{x}' y='{y}' width='{ew}' height='{eh}'><div xmlns='http://www.w3.org/1999/xhtml' style='width:100%;height:100%;box-sizing:border-box;padding:10px;font:{weight} {size}px -apple-system,Segoe UI,Inter,sans-serif;color:#111827;display:flex;align-items:{align};justify-content:center;text-align:center;white-space:pre-wrap;word-break:break-word;overflow:hidden'>{}</div></foreignObject>",
                esc(&e.text)
            )
        };
        match e.kind.as_str() {
            "sticky" => {
                body.push_str(&format!("<rect x='{x}' y='{y}' width='{ew}' height='{eh}' rx='4' fill='{}' style='filter:drop-shadow(0 2px 3px rgba(0,0,0,.18))'/>", e.color));
                body.push_str(&text_block(14.0, 500, "flex-start"));
            }
            "rect" | "ellipse" | "diamond" => {
                let shape = match e.kind.as_str() {
                    "ellipse" => format!("<ellipse cx='{}' cy='{}' rx='{}' ry='{}'", x + ew / 2.0, y + eh / 2.0, ew / 2.0, eh / 2.0),
                    "diamond" => format!("<path d='M{},{} L{},{} L{},{} L{},{} Z'", x + ew / 2.0, y, x + ew, y + eh / 2.0, x + ew / 2.0, y + eh, x, y + eh / 2.0),
                    _ => format!("<rect x='{x}' y='{y}' width='{ew}' height='{eh}' rx='10'"),
                };
                body.push_str(&format!("{shape} fill='{}' stroke='#94a3b8' stroke-width='1.5'/>", e.color));
                body.push_str(&text_block(14.0, 600, "center"));
            }
            "text" => body.push_str(&text_block(18.0, 600, "center")),
            "frame" => {
                body.push_str(&format!("<rect x='{x}' y='{y}' width='{ew}' height='{eh}' rx='14' fill='{}' stroke='#cbd5e1' stroke-dasharray='6 4'/>", e.color));
                body.push_str(&format!("<text x='{}' y='{}' style='font:700 14px -apple-system,Segoe UI,Inter,sans-serif' fill='#334155'>{}</text>", x + 14.0, y - 10.0, esc(&e.text)));
            }
            "sticker" => body.push_str(&format!("<text x='{}' y='{}' font-size='{}' text-anchor='middle'>{}</text>", x + ew / 2.0, y + eh * 0.82, eh * 0.9, esc(&e.text))),
            "pen" => {
                let pts = e.props["points"].as_array().cloned().unwrap_or_default();
                let d: String = pts.iter().enumerate().map(|(i, p)| format!("{}{},{}", if i == 0 { "M" } else { "L" }, p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0))).collect();
                body.push_str(&format!("<path transform='translate({x},{y})' d='{d}' fill='none' stroke='{}' stroke-width='3' stroke-linecap='round' stroke-linejoin='round'/>", e.color));
            }
            "image" => {
                if let Some(data) = data_url(&media_src(e.props["media_id"].as_str().unwrap_or(""))).await {
                    body.push_str(&format!("<image href='{data}' x='{x}' y='{y}' width='{ew}' height='{eh}' preserveAspectRatio='xMidYMid slice'/>"));
                }
            }
            "arrow" => {
                let (mut x0, mut y0, mut x1, mut y1) = (e.x, e.y, e.x + e.w, e.y + e.h);
                let from = e.props["from"].as_str().and_then(find);
                let to = e.props["to"].as_str().and_then(find);
                if let Some(t) = to {
                    (x1, y1) = (t.x + t.w / 2.0, t.y + t.h / 2.0);
                }
                if let Some(f) = from {
                    (x0, y0) = crate::whiteboard::edge_point(f, x1, y1);
                }
                if let Some(t) = to {
                    (x1, y1) = crate::whiteboard::edge_point(t, x0, y0);
                }
                let (ax, ay, bx, by) = (x0 - minx + pad, y0 - miny + pad, x1 - minx + pad, y1 - miny + pad);
                body.push_str(&format!("<line x1='{ax}' y1='{ay}' x2='{bx}' y2='{by}' stroke='{}' stroke-width='2' marker-end='url(#ah)'/>", e.color));
                if !e.text.is_empty() {
                    body.push_str(&format!(
                        "<text x='{}' y='{}' style='font:600 13px -apple-system,Segoe UI,Inter,sans-serif' fill='#64748b'>{}</text>",
                        (ax + bx) / 2.0 + 6.0, (ay + by) / 2.0 - 6.0, esc(&e.text)
                    ));
                }
            }
            _ => {}
        }
    }
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}' viewBox='0 0 {w} {h}'><defs><marker id='ah' markerWidth='12' markerHeight='10' refX='10' refY='5' orient='auto'><path d='M0,0 L12,5 L0,10 z' fill='#64748b'/></marker></defs><rect width='100%' height='100%' fill='#ffffff'/>{body}</svg>"
    );
    Some((svg, w, h))
}

/// Arrows between the given shapes are part of an export of them.
pub fn with_arrows(selection: &[WbElement], all: &[WbElement]) -> Vec<WbElement> {
    let ids: Vec<&str> = selection.iter().map(|e| e.id.as_str()).collect();
    let mut out = selection.to_vec();
    out.extend(all.iter().filter(|a| a.kind == "arrow" && ids.contains(&a.props["from"].as_str().unwrap_or("")) && ids.contains(&a.props["to"].as_str().unwrap_or(""))).cloned());
    out
}

async fn data_url(url: &str) -> Option<String> {
    let w = web_sys::window()?;
    let resp: web_sys::Response = wasm_bindgen_futures::JsFuture::from(w.fetch_with_str(url)).await.ok()?.dyn_into().ok()?;
    let blob: web_sys::Blob = wasm_bindgen_futures::JsFuture::from(resp.blob().ok()?).await.ok()?.dyn_into().ok()?;
    let reader = web_sys::FileReader::new().ok()?;
    let done = js_sys::Promise::new(&mut |res, _| reader.set_onloadend(Some(&res)));
    reader.read_as_data_url(&blob).ok()?;
    wasm_bindgen_futures::JsFuture::from(done).await.ok()?;
    reader.result().ok()?.as_string()
}

/// Rasterise an SVG string to a PNG blob at 2× for sharpness.
pub async fn svg_to_png(svg: &str, w: f64, h: f64) -> Option<web_sys::Blob> {
    let scale = 2.0;
    let img = web_sys::HtmlImageElement::new().ok()?;
    let loaded = js_sys::Promise::new(&mut |res, rej| {
        img.set_onload(Some(&res));
        img.set_onerror(Some(&rej));
    });
    let src = format!("data:image/svg+xml;charset=utf-8,{}", js_sys::encode_uri_component(svg).as_string()?);
    img.set_src(&src);
    wasm_bindgen_futures::JsFuture::from(loaded).await.ok()?;
    let canvas: web_sys::HtmlCanvasElement = document().create_element("canvas").ok()?.dyn_into().ok()?;
    canvas.set_width((w * scale) as u32);
    canvas.set_height((h * scale) as u32);
    let ctx2d: web_sys::CanvasRenderingContext2d = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    ctx2d.scale(scale, scale).ok()?;
    ctx2d.draw_image_with_html_image_element(&img, 0.0, 0.0).ok()?;
    let mut call: Result<(), wasm_bindgen::JsValue> = Ok(());
    let made = js_sys::Promise::new(&mut |res, _| call = canvas.to_blob(&res));
    call.ok()?;
    let blob = wasm_bindgen_futures::JsFuture::from(made).await.ok()?.dyn_into::<web_sys::Blob>().ok();
    blob
}

pub fn download_blob(blob: &web_sys::Blob, name: &str) {
    let Ok(url) = web_sys::Url::create_object_url_with_blob(blob) else { return };
    if let Ok(a) = document().create_element("a") {
        let _ = a.set_attribute("href", &url);
        let _ = a.set_attribute("download", name);
        if let Some(a) = a.dyn_ref::<web_sys::HtmlElement>() {
            a.click();
        }
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}

/// Put a PNG on the clipboard; falls back to downloading it.
pub async fn copy_png(blob: web_sys::Blob, fallback_name: &str) -> bool {
    let Some(w) = web_sys::window() else { return false };
    let ctor = js_sys::Reflect::get(&w, &"ClipboardItem".into()).ok().filter(|c| c.is_function());
    if let Some(ctor) = ctor {
        let data = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&data, &"image/png".into(), &blob);
        let item = js_sys::Reflect::construct(ctor.unchecked_ref::<js_sys::Function>(), &js_sys::Array::of1(&data));
        if let Ok(item) = item {
            let clipboard = w.navigator().clipboard();
            let write = js_sys::Reflect::get(&clipboard, &"write".into()).ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok());
            if let Some(write) = write {
                if let Ok(p) = write.call1(&clipboard, &js_sys::Array::of1(&item)) {
                    if let Ok(p) = p.dyn_into::<js_sys::Promise>() {
                        if wasm_bindgen_futures::JsFuture::from(p).await.is_ok() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    download_blob(&blob, fallback_name);
    false
}

/// Open the board image in a new window and print it (Save as PDF in the print dialog).
pub fn print_png(blob: &web_sys::Blob, title: &str) {
    let Ok(url) = web_sys::Url::create_object_url_with_blob(blob) else { return };
    let Some(w) = web_sys::window() else { return };
    if let Ok(Some(win)) = w.open_with_url_and_target("", "_blank") {
        if let Some(doc) = win.document() {
            let html = format!(
                "<!doctype html><title>{}</title><style>@page{{margin:12mm}}body{{margin:0;display:flex;justify-content:center}}img{{max-width:100%;max-height:100vh}}</style><img src='{url}' onload='setTimeout(()=>print(),200)'>",
                esc(title)
            );
            if let Some(body) = doc.body() {
                body.set_inner_html("");
            }
            if let Some(el) = doc.document_element() {
                el.set_inner_html(&html);
            }
            // inline handlers set via innerHTML don't run: print once the image is there
            let win2 = win.clone();
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || { let _ = win2.print(); });
            let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(cb.as_ref().unchecked_ref(), 600);
            cb.forget();
        }
    } else {
        ctx().err("Allow pop-ups to print or save as PDF");
    }
}

/// Small overview of the whole board with the visible area outlined; click to jump there.
#[component]
pub fn Minimap(els: RwSignal<Vec<WbElement>>, vx: RwSignal<f64>, vy: RwSignal<f64>, zoom: RwSignal<f64>, view_size: Signal<(f64, f64)>) -> impl IntoView {
    const W: f64 = 180.0;
    const H: f64 = 120.0;
    let model = Memo::new(move |_| {
        let all = els.get();
        let (vw, vh) = view_size.get();
        let z = zoom.get();
        // the visible world rectangle
        let (wx0, wy0) = (-vx.get() / z, -vy.get() / z);
        let (wx1, wy1) = (wx0 + vw / z, wy0 + vh / z);
        let (mut minx, mut miny, mut maxx, mut maxy) = bounds(&all).unwrap_or((wx0, wy0, wx1, wy1));
        minx = minx.min(wx0);
        miny = miny.min(wy0);
        maxx = maxx.max(wx1);
        maxy = maxy.max(wy1);
        let s = (W / (maxx - minx).max(1.0)).min(H / (maxy - miny).max(1.0));
        (all, minx, miny, s, (wx0, wy0, wx1, wy1))
    });
    let jump = move |ev: leptos::ev::MouseEvent| {
        let Some(t) = ev.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        let r = t.get_bounding_client_rect();
        let (_, minx, miny, s, _) = model.get_untracked();
        let (mx, my) = (ev.client_x() as f64 - r.left(), ev.client_y() as f64 - r.top());
        let (wx, wy) = (minx + mx / s, miny + my / s);
        let (vw, vh) = view_size.get_untracked();
        let z = zoom.get_untracked();
        vx.set(vw / 2.0 - wx * z);
        vy.set(vh / 2.0 - wy * z);
    };
    view! {
        <svg class="wb-minimap" width=W height=H role="img" aria-label="Board overview: click to move there" on:click=jump>
            {move || {
                let (all, minx, miny, s, (wx0, wy0, wx1, wy1)) = model.get();
                view! {
                    {all.into_iter().filter(|e| e.kind != "arrow").map(|e| view! {
                        <rect x=(e.x - minx) * s y=(e.y - miny) * s width=(e.w * s).max(1.5) height=(e.h * s).max(1.5)
                            fill=if e.kind == "frame" { "none".to_string() } else if e.color.is_empty() || e.color == "transparent" { "#94a3b8".to_string() } else { e.color.clone() }
                            stroke=if e.kind == "frame" { "#94a3b8" } else { "none" } rx="1"/>
                    }).collect_view()}
                    <rect class="wb-minimap-view" x=(wx0 - minx) * s y=(wy0 - miny) * s width=(wx1 - wx0) * s height=(wy1 - wy0) * s/>
                }
            }}
        </svg>
    }
}
