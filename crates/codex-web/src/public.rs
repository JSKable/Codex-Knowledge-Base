//! Anonymous, read-only view of a page shared by public link (no account needed).

use crate::{api, blocks_view::{BlocksView, DocCtx}, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde::Deserialize;

#[derive(Deserialize, Clone, Default)]
struct PublicData {
    meta: PageMeta,
    #[serde(default)]
    blocks: Vec<Block>,
    #[serde(default)]
    children: Vec<PageMeta>,
    #[serde(default)]
    elements: Vec<WbElement>,
    #[serde(default)]
    db: Option<DbData>,
    #[serde(default)]
    org: String,
    #[serde(default)]
    root: String,
}

#[component]
pub fn PublicView(token: String, page: Option<String>) -> impl IntoView {
    let data = RwSignal::new(None::<Result<PublicData, String>>);
    let tok = StoredValue::new(token.clone());
    {
        let url = match &page {
            Some(p) => format!("/api/public/{token}?page={p}"),
            None => format!("/api/public/{token}"),
        };
        leptos::task::spawn_local(async move {
            data.set(Some(api::get::<PublicData>(&url).await));
        });
    }
    let doc = DocCtx::new(page.as_deref().unwrap_or(""), Some(token));
    provide_context(doc);
    view! {
        <div class="public-shell">
            <header class="public-head">
                <a class="brand" href="#/"><span class="logo-mark">"C"</span>"Codex"</a>
                <span class="muted sm">{move || data.get().and_then(|d| d.ok()).map(|d| format!("Shared from {}", d.org))}</span>
                <div class="grow"></div>
                <span class="chip"><crate::icons::Icon name="eye" size=12/>" Read-only"</span>
            </header>
            {move || match data.get() {
                None => view! { <div class="page-wrap"><div class="skeleton title"></div><div class="skeleton"></div></div> }.into_any(),
                Some(Err(e)) => view! { <div class="page-wrap"><div class="empty big"><div class="empty-icon">"🔗"</div><h2>"This link isn't available"</h2><p class="muted">{e}</p></div></div> }.into_any(),
                Some(Ok(d)) => {
                    doc.page_id.set_value(d.meta.id.clone());
                    doc.blocks.set(d.blocks.clone());
                    doc.children.set(d.children.clone());
                    let t = tok.get_value();
                    let body = match d.meta.kind.as_str() {
                        "whiteboard" => view! { <StaticBoard els=d.elements.clone()/> }.into_any(),
                        "database" => view! { <StaticDb db=d.db.clone().unwrap_or_default()/> }.into_any(),
                        _ => view! { <BlocksView blocks=d.blocks.clone()/> }.into_any(),
                    };
                    view! {
                        <div class="page-content public">
                            {(d.meta.id != d.root).then(|| view! { <a class="link-btn sm" href=format!("#/s/{}", t)>"← Back to shared page"</a> })}
                            <div class="page-head">
                                <div class="page-icon static">{page_icon(&d.meta)}</div>
                                <h1 class="title">{d.meta.title.clone()}</h1>
                                <div class="page-meta"><span class="muted sm">{format!("Updated {}", fmt_date(d.meta.updated_at))}</span></div>
                            </div>
                            {body}
                            {(!d.children.is_empty()).then(|| view! {
                                <div class="child-pages">
                                    <div class="label-sm">"Pages in this section"</div>
                                    <div class="child-grid">
                                        {d.children.iter().map(|p| view! {
                                            <a class="child-card" href=format!("#/s/{}?page={}", t, p.id)><span class="child-icon">{page_icon(p)}</span><span class="truncate">{p.title.clone()}</span></a>
                                        }).collect_view()}
                                    </div>
                                </div>
                            })}
                        </div>
                    }.into_any()
                }
            }}
            <footer class="public-foot muted xs">"Published with Codex"</footer>
        </div>
    }
}

#[component]
fn StaticBoard(els: Vec<WbElement>) -> impl IntoView {
    let shapes: Vec<&WbElement> = els.iter().filter(|e| e.kind != "arrow").collect();
    if shapes.is_empty() {
        return view! { <div class="empty">"Empty board"</div> }.into_any();
    }
    let minx = shapes.iter().map(|e| e.x).fold(f64::MAX, f64::min) - 40.0;
    let miny = shapes.iter().map(|e| e.y).fold(f64::MAX, f64::min) - 60.0;
    let maxx = shapes.iter().map(|e| e.x + e.w).fold(f64::MIN, f64::max) + 40.0;
    let maxy = shapes.iter().map(|e| e.y + e.h).fold(f64::MIN, f64::max) + 40.0;
    let mut sorted = els.clone();
    sorted.sort_by(|a, b| a.z.partial_cmp(&b.z).unwrap_or(std::cmp::Ordering::Equal));
    let find = |id: &str| els.iter().find(|e| e.id == id).cloned();
    let nodes = sorted
        .iter()
        .map(|e| {
            let (x, y, w, h) = (e.x, e.y, e.w, e.h);
            match e.kind.as_str() {
                "arrow" => {
                    let from = e.props["from"].as_str().and_then(find);
                    let to = e.props["to"].as_str().and_then(find);
                    let (x0, y0) = from.map(|f| (f.x + f.w / 2.0, f.y + f.h)).unwrap_or((x, y));
                    let (x1, y1) = to.map(|t| (t.x + t.w / 2.0, t.y)).unwrap_or((x + w, y + h));
                    view! { <line x1=x0 y1=y0 x2=x1 y2=y1 class="wb-arrow" stroke=e.color.clone() marker-end="url(#pub-arrow)"/> }.into_any()
                }
                "frame" => view! { <g><rect x=x y=y width=w height=h rx="14" fill=e.color.clone() class="wb-frame"/><text x=x + 14.0 y=y - 10.0 class="wb-frame-title">{e.text.clone()}</text></g> }.into_any(),
                "sticker" => view! { <text x=x + w / 2.0 y=y + h * 0.82 font-size=h * 0.9 text-anchor="middle">{e.text.clone()}</text> }.into_any(),
                "pen" => {
                    let pts = e.props["points"].as_array().cloned().unwrap_or_default();
                    let d = pts.iter().enumerate().map(|(i, p)| format!("{}{},{}", if i == 0 { "M" } else { "L" }, p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0))).collect::<String>();
                    view! { <path transform=format!("translate({x},{y})") d=d class="wb-pen" stroke=e.color.clone()/> }.into_any()
                }
                "image" => view! { <image href=crate::blocks_view::media_src(e.props["media_id"].as_str().unwrap_or("")) x=x y=y width=w height=h/> }.into_any(),
                kind => {
                    let shape = match kind {
                        "ellipse" => view! { <ellipse cx=x + w / 2.0 cy=y + h / 2.0 rx=w / 2.0 ry=h / 2.0 fill=e.color.clone() class="wb-shape"/> }.into_any(),
                        "diamond" => view! { <path d=format!("M{},{} L{},{} L{},{} L{},{} Z", x + w / 2.0, y, x + w, y + h / 2.0, x + w / 2.0, y + h, x, y + h / 2.0) fill=e.color.clone() class="wb-shape"/> }.into_any(),
                        "text" => ().into_any(),
                        "sticky" => view! { <rect x=x y=y width=w height=h rx="4" fill=e.color.clone() class="wb-sticky"/> }.into_any(),
                        _ => view! { <rect x=x y=y width=w height=h rx="10" fill=e.color.clone() class="wb-shape"/> }.into_any(),
                    };
                    view! {
                        <g>{shape}<foreignObject x=x y=y width=w height=h><div class=format!("wb-text kind-{kind}")>{e.text.clone()}</div></foreignObject></g>
                    }
                    .into_any()
                }
            }
        })
        .collect_view();
    view! {
        <div class="static-board">
            <svg viewBox=format!("{minx} {miny} {} {}", maxx - minx, maxy - miny) class="wb-static">
                <defs><marker id="pub-arrow" markerWidth="12" markerHeight="10" refX="10" refY="5" orient="auto"><path d="M0,0 L12,5 L0,10 z" fill="#64748b"/></marker></defs>
                {nodes}
            </svg>
        </div>
    }
    .into_any()
}

#[component]
fn StaticDb(db: DbData) -> impl IntoView {
    view! {
        <div class="db-table-wrap">
            <table class="db-table">
                <thead><tr>{db.props.iter().map(|p| view! { <th class="db-th">{p.name.clone()}</th> }).collect_view()}</tr></thead>
                <tbody>
                    {db.rows.iter().map(|r| view! {
                        <tr>{db.props.iter().map(|p| {
                            let v = r.values.get(&p.id).cloned().unwrap_or_default();
                            let s = match p.kind.as_str() {
                                "relation" => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|id| db.titles.get(id).cloned().unwrap_or_default()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                                "person" => String::from(if v.is_null() { "" } else { "👤" }),
                                _ => crate::blocks_view::value_str(&v),
                            };
                            view! { <td class="db-td">{s}</td> }
                        }).collect_view()}</tr>
                    }).collect_view()}
                </tbody>
            </table>
        </div>
    }
}
