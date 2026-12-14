//! Read-only rendering of document blocks plus the rich widgets (macros, media, embeds,
//! charts, flows) shared with the editor.

use crate::{api, charts, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::Value;

#[derive(Clone, Copy)]
pub struct DocCtx {
    pub page_id: StoredValue<String>,
    pub children: RwSignal<Vec<PageMeta>>,
    pub blocks: RwSignal<Vec<Block>>,
    pub share: StoredValue<Option<String>>,
}

impl DocCtx {
    pub fn new(page_id: &str, share: Option<String>) -> Self {
        DocCtx { page_id: StoredValue::new(page_id.to_string()), children: RwSignal::new(vec![]), blocks: RwSignal::new(vec![]), share: StoredValue::new(share) }
    }
}

pub fn media_src(id: &str) -> String {
    match use_context::<DocCtx>().and_then(|d| d.share.get_value()) {
        Some(share) => format!("{}/api/media/{id}?share={share}", api::base()),
        None => api::media_url(id),
    }
}

/// Wrap glossary terms in hoverable <abbr> elements (text segments only).
pub fn highlight_terms(html: &str, terms: &[GlossaryTerm]) -> String {
    if terms.is_empty() || html.is_empty() {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len() + 64);
    let mut rest = html;
    let mut in_link = false;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let (text, tail) = rest.split_at(lt);
            out.push_str(&if in_link { text.to_string() } else { replace_terms(text, terms) });
            let gt = tail.find('>').map(|g| g + 1).unwrap_or(tail.len());
            let tag = &tail[..gt];
            if tag.starts_with("<a") || tag.starts_with("<code") {
                in_link = true;
            } else if tag.starts_with("</a") || tag.starts_with("</code") {
                in_link = false;
            }
            out.push_str(tag);
            rest = &tail[gt..];
        } else {
            out.push_str(&if in_link { rest.to_string() } else { replace_terms(rest, terms) });
            break;
        }
    }
    out
}

fn replace_terms(text: &str, terms: &[GlossaryTerm]) -> String {
    let out = text.to_string();
    for t in terms {
        for word in std::iter::once(&t.term).chain(t.aliases.iter()) {
            if word.len() < 2 {
                continue;
            }
            let mut result = String::new();
            let mut i = 0;
            let bytes = out.as_bytes();
            let lower = out.to_lowercase();
            let w = word.to_lowercase();
            let mut changed = false;
            while let Some(pos) = lower[i..].find(&w) {
                let s = i + pos;
                let e = s + w.len();
                let before_ok = s == 0 || !(bytes[s - 1] as char).is_alphanumeric();
                let after_ok = e >= bytes.len() || !(bytes[e] as char).is_alphanumeric();
                if before_ok && after_ok && out.is_char_boundary(s) && out.is_char_boundary(e) {
                    result.push_str(&out[i..s]);
                    result.push_str(&format!("<abbr class=\"term\" data-def=\"{}\">{}</abbr>", text::escape_html(&format!("{} — {}", t.term, t.definition)), &out[s..e]));
                    changed = true;
                } else {
                    result.push_str(&out[i..e.min(out.len())]);
                }
                i = e;
                if i >= out.len() {
                    break;
                }
            }
            if changed {
                result.push_str(&out[i.min(out.len())..]);
                return result; // one term per segment keeps markup simple
            }
        }
    }
    out
}

pub fn numbering(blocks: &[Block]) -> Vec<usize> {
    outline::numbering(blocks)
}

/// Indices hidden by a collapsed heading or a closed toggle. `flipped` holds collapsed
/// headings and open toggles (see `codex_core::outline`).
pub fn hidden_by_collapse(blocks: &[Block], flipped: &[String]) -> Vec<bool> {
    outline::hidden(blocks, flipped)
}

/// What every block of a read-only document needs to render.
#[derive(Clone, Copy)]
struct ReadCtx {
    blocks: StoredValue<Vec<Block>>,
    nums: StoredValue<Vec<usize>>,
    terms: StoredValue<Vec<GlossaryTerm>>,
    flipped: RwSignal<Vec<String>>,
    hidden: Memo<Vec<bool>>,
}

#[component]
pub fn BlocksView(blocks: Vec<Block>) -> impl IntoView {
    let c = ctx();
    let flipped = RwSignal::new(Vec::<String>::new());
    let nums = numbering(&blocks);
    let tree = outline::tree(&blocks);
    let blocks2 = blocks.clone();
    let hidden = Memo::new(move |_| hidden_by_collapse(&blocks2, &flipped.get()));
    let rc = ReadCtx {
        blocks: StoredValue::new(blocks),
        nums: StoredValue::new(nums),
        terms: StoredValue::new(c.glossary.get_untracked()),
        flipped,
        hidden,
    };
    view! { <div class="doc read">{tree.into_iter().map(|n| render_node(rc, n)).collect_view()}</div> }
}

/// One block and, nested inside it, its children.
fn render_node(rc: ReadCtx, node: outline::Node) -> AnyView {
    let i = node.index;
    let b = rc.blocks.with_value(|v| v[i].clone());
    let kids = move |nodes: Vec<outline::Node>| nodes.into_iter().map(|n| render_node(rc, n)).collect_view();
    let is_hidden = move || rc.hidden.get().get(i).cloned().unwrap_or(false);
    match b.kind.as_str() {
        "columns" => {
            return view! { <div class="blk-columns" class:hidden=is_hidden>{kids(node.children)}</div> }.into_any();
        }
        "column" => {
            let ratio = b.props["ratio"].as_f64().filter(|r| *r > 0.0).unwrap_or(0.5);
            return view! { <div class="blk-column" style=format!("flex:{ratio} 1 0")>{kids(node.children)}</div> }.into_any();
        }
        _ => {}
    }
    let num = rc.nums.with_value(|n| n[i]);
    let html = rc.terms.with_value(|t| highlight_terms(&b.text, t));
    let id = b.id.clone();
    let flip = {
        let id = id.clone();
        move |_| rc.flipped.update(|c| if c.contains(&id) { c.retain(|x| x != &id) } else { c.push(id.clone()) })
    };
    let flipped = {
        let id = id.clone();
        move || rc.flipped.get().contains(&id)
    };
    let toggle = outline::is_toggle(&b);
    let is_heading = outline::is_heading(&b.kind);
    let color = b.props["color"].as_str().map(|c| format!(" bc-{c}")).unwrap_or_default();
    let has_kids = !node.children.is_empty();
    let body: AnyView = match b.kind.as_str() {
        // nested blocks sit inside the box
        "callout" => {
            let tone = b.props["tone"].as_str().unwrap_or("info").to_string();
            let emoji = b.props["emoji"].as_str().unwrap_or("💡").to_string();
            view! {
                <div class=format!("callout {tone}")>
                    <span class="callout-emoji">{emoji}</span>
                    <div class="callout-body"><div inner_html=html></div>{has_kids.then(|| view! { <div class="blk-children">{kids(node.children)}</div> })}</div>
                </div>
            }
            .into_any()
        }
        "quote" => view! {
            <blockquote><div inner_html=html></div>{has_kids.then(|| view! { <div class="blk-children">{kids(node.children)}</div> })}</blockquote>
        }
        .into_any(),
        "toggle" => {
            let open = flipped.clone();
            view! {
                <div class="li toggle-li">
                    <button class="toggle-btn" class:open=open title="Open or close" on:click=flip.clone()><Icon name="chev-down" size=14/></button>
                    <div inner_html=html></div>
                </div>
                {has_kids.then(|| view! { <div class="blk-children">{kids(node.children)}</div> })}
            }
            .into_any()
        }
        _ => view! {
            {render_static(&b, &html, num)}
            {has_kids.then(|| view! { <div class="blk-children">{kids(node.children)}</div> })}
        }
        .into_any(),
    };
    view! {
        <div class=format!("blk blk-{}{color}", b.kind) id=format!("b-{}", b.id) class:hidden=is_hidden>
            {is_heading.then(|| {
                let collapsed = move || flipped() != toggle;
                view! {
                    <button class="collapse-btn" class:collapsed=collapsed on:click=flip>
                        <Icon name="chev-down" size=14/>
                    </button>
                }
            })}
            {body}
        </div>
    }
    .into_any()
}

fn render_static(b: &Block, html: &str, num: usize) -> AnyView {
    let html = html.to_string();
    match b.kind.as_str() {
        "h1" => view! { <h1 inner_html=html></h1> }.into_any(),
        "h2" => view! { <h2 inner_html=html></h2> }.into_any(),
        "h3" => view! { <h3 inner_html=html></h3> }.into_any(),
        "bullet" => view! { <div class="li"><span class="bullet">"•"</span><div inner_html=html></div></div> }.into_any(),
        "numbered" => view! { <div class="li"><span class="num">{format!("{num}.")}</span><div inner_html=html></div></div> }.into_any(),
        "todo" => {
            let checked = b.props["checked"].as_bool().unwrap_or(false);
            view! { <div class="li todo" class:done=checked><input type="checkbox" checked=checked disabled=true/><div inner_html=html></div></div> }.into_any()
        }
        "quote" => view! { <blockquote inner_html=html></blockquote> }.into_any(),
        "callout" => {
            let tone = b.props["tone"].as_str().unwrap_or("info").to_string();
            let emoji = b.props["emoji"].as_str().unwrap_or("💡").to_string();
            view! { <div class=format!("callout {tone}")><span class="callout-emoji">{emoji}</span><div inner_html=html></div></div> }.into_any()
        }
        "code" => view! { <pre class="code"><code>{text::strip_html(&b.text)}</code></pre> }.into_any(),
        "p" => view! { <p inner_html=html></p> }.into_any(),
        _ => view! { <BlockWidget block=b.clone() editable=false/> }.into_any(),
    }
}

/// Non-text blocks. `editable` enables inline configuration in the editor.
#[component]
pub fn BlockWidget(block: Block, editable: bool, #[prop(optional)] on_change: Option<Callback<Block>>) -> impl IntoView {
    let b = block.clone();
    match block.kind.as_str() {
        "divider" => view! { <hr class="divider"/> }.into_any(),
        // in the editor columns show as markers; the read view lays them out side by side
        "columns" => view! { <div class="col-marker"><Icon name="columns" size=12/>" Columns"</div> }.into_any(),
        "column" => view! { <div class="col-marker sub">"Column"</div> }.into_any(),
        "image" => {
            let src = b.props["media_id"].as_str().map(media_src).or_else(|| b.props["url"].as_str().map(String::from)).unwrap_or_default();
            let cap = b.props["caption"].as_str().unwrap_or("").to_string();
            view! { <figure class="media"><img src=src alt=cap.clone() loading="lazy"/>{(!cap.is_empty()).then(|| view! { <figcaption>{cap}</figcaption> })}</figure> }.into_any()
        }
        "video" => {
            let id = b.props["media_id"].as_str().unwrap_or("").to_string();
            let name = b.props["name"].as_str().unwrap_or("Video message").to_string();
            let by = b.props["by"].as_str().unwrap_or("").to_string();
            view! {
                <figure class="video-card">
                    <video controls=true preload="metadata" playsinline=true src=media_src(&id)></video>
                    <figcaption><Icon name="video" size=14/>" "{name}{(!by.is_empty()).then(|| format!(" · {by}"))}</figcaption>
                </figure>
            }
            .into_any()
        }
        "embed" => view! { <Embed block=b editable=editable on_change=on_change/> }.into_any(),
        "chart" => view! { <charts::Chart data=b.props.clone()/> }.into_any(),
        "flow" => view! { <charts::Flow data=b.props.clone()/> }.into_any(),
        "task" => {
            let title = b.props["title"].as_str().unwrap_or("").to_string();
            let url = b.props["url"].as_str().unwrap_or("").to_string();
            let integ = b.props["integration"].as_str().unwrap_or("").to_string();
            view! {
                <a class="task-chip" href=url target=if b.props["url"].as_str().map(|u| u.starts_with('#')).unwrap_or(false) { "_self" } else { "_blank" }>
                    <Icon name="check" size=14/><span class="grow">{title}</span><span class="chip xs">{integ}</span>
                </a>
            }
            .into_any()
        }
        "macro" => view! { <Macro block=b editable=editable on_change=on_change/> }.into_any(),
        "table" => {
            let rows: Vec<Vec<String>> = serde_json::from_value(b.props["rows"].clone()).unwrap_or_default();
            let header = b.props["header"].as_bool().unwrap_or(true);
            let (head, body) = if header && !rows.is_empty() { (rows[0].clone(), rows[1..].to_vec()) } else { (vec![], rows) };
            view! {
                <div class="blk-table-wrap">
                    <table class="data-table blk-table">
                        {(!head.is_empty()).then(|| view! { <thead><tr>{head.into_iter().map(|c| view! { <th>{c}</th> }).collect_view()}</tr></thead> })}
                        <tbody>{body.into_iter().map(|r| view! { <tr>{r.into_iter().map(|c| view! { <td>{c}</td> }).collect_view()}</tr> }).collect_view()}</tbody>
                    </table>
                </div>
            }
            .into_any()
        }
        "file" => {
            let id = b.props["media_id"].as_str().unwrap_or("").to_string();
            let name = b.props["name"].as_str().unwrap_or("File").to_string();
            let label = name.clone();
            view! {
                <a class="file-chip" href=media_src(&id) target="_blank" rel="noopener" download=name.clone()>
                    <Icon name="paperclip" size=14/><span class="grow">{label}</span>
                </a>
            }
            .into_any()
        }
        _ => view! { <div class="muted">{format!("[{}]", block.kind)}</div> }.into_any(),
    }
}

fn embed_iframe(url: &str) -> Option<String> {
    if let Some(id) = url.split("youtube.com/watch?v=").nth(1).map(|s| s.split('&').next().unwrap_or("")).or_else(|| url.split("youtu.be/").nth(1)) {
        return Some(format!("https://www.youtube-nocookie.com/embed/{id}"));
    }
    if url.contains("loom.com/share/") {
        return Some(url.replace("/share/", "/embed/"));
    }
    if url.contains("figma.com/") {
        return Some(format!("https://www.figma.com/embed?embed_host=codex&url={}", api::enc(url)));
    }
    if url.contains("docs.google.com/") || url.contains("vimeo.com/video") || url.contains("codepen.io") {
        return Some(url.to_string());
    }
    None
}

#[component]
fn Embed(block: Block, editable: bool, on_change: Option<Callback<Block>>) -> impl IntoView {
    let url = block.props["url"].as_str().unwrap_or("").to_string();
    if url.is_empty() {
        if !editable {
            return ().into_any();
        }
        let input = RwSignal::new(String::new());
        let b = block.clone();
        let submit = move || {
            let u = input.get_untracked().trim().to_string();
            if u.is_empty() {
                return;
            }
            let mut b = b.clone();
            let cb = on_change;
            spawn(async move {
                b.props = serde_json::json!({ "url": u });
                if !u.starts_with('#') {
                    if let Ok(meta) = api::get::<Unfurl>(&format!("/api/unfurl?url={}", api::enc(&u))).await {
                        b.props = serde_json::to_value(&meta).unwrap_or(b.props.clone());
                    }
                }
                if let Some(cb) = cb {
                    cb.run(b);
                }
                Ok(())
            });
        };
        return view! {
            <div class="embed-input">
                <Icon name="link"/>
                <input class="input" placeholder="Paste a link (YouTube, Loom, Figma, Google Docs, any website…) and press Enter" prop:value=move || input.get()
                    on:input=move |ev| input.set(event_target_value(&ev)) on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); submit() }/>
            </div>
        }
        .into_any();
    }
    let p = block.props.clone();
    let title = p["title"].as_str().unwrap_or(&url).to_string();
    let desc = p["description"].as_str().unwrap_or("").to_string();
    let image = p["image"].as_str().unwrap_or("").to_string();
    let site = p["site"].as_str().unwrap_or("").to_string();
    let iframe = embed_iframe(&url);
    view! {
        <div class="embed">
            {iframe.map(|src| view! { <div class="embed-frame"><iframe src=src allowfullscreen=true referrerpolicy="no-referrer"></iframe></div> })}
            <a class="unfurl" href=url.clone() target="_blank" rel="noopener">
                <div class="grow min0">
                    <div class="unfurl-site">{site}</div>
                    <div class="unfurl-title">{title}</div>
                    {(!desc.is_empty()).then(|| view! { <div class="unfurl-desc clamp-2">{desc}</div> })}
                </div>
                {(!image.is_empty()).then(|| view! { <img class="unfurl-img" src=image alt=""/> })}
            </a>
        </div>
    }
    .into_any()
}

#[component]
fn Macro(block: Block, editable: bool, on_change: Option<Callback<Block>>) -> impl IntoView {
    let doc = use_context::<DocCtx>();
    let kind = block.props["macro"].as_str().unwrap_or("").to_string();
    match kind.as_str() {
        "status" => {
            let value = block.props["value"].as_str().unwrap_or("Status").to_string();
            let color = block.props["color"].as_str().unwrap_or("gray").to_string();
            let b = block.clone();
            let cycle = move |_| {
                if !editable {
                    return;
                }
                let opts = [("Proposed", "yellow"), ("In progress", "blue"), ("On track", "green"), ("At risk", "orange"), ("Blocked", "red"), ("Accepted", "green"), ("Done", "purple")];
                let cur = b.props["value"].as_str().unwrap_or("");
                let i = opts.iter().position(|o| o.0 == cur).map(|i| (i + 1) % opts.len()).unwrap_or(0);
                let mut nb = b.clone();
                nb.props = serde_json::json!({"macro": "status", "value": opts[i].0, "color": opts[i].1});
                if let Some(cb) = on_change {
                    cb.run(nb);
                }
            };
            view! { <div class="macro-status"><button class=format!("lozenge {color}") class:clickable=editable on:click=cycle title=if editable { "Click to change status" } else { "" }>{value}</button></div> }.into_any()
        }
        "children" => {
            let Some(d) = doc else { return ().into_any() };
            view! {
                <div class="macro-children">
                    {move || {
                        let kids = d.children.get();
                        if kids.is_empty() { return view! { <div class="muted sm">"No child pages yet."</div> }.into_any(); }
                        kids.into_iter().map(|p| view! {
                            <a class="child-card" href=format!("#/page/{}", p.id)><span>{page_icon(&p)}</span><span class="truncate">{p.title.clone()}</span></a>
                        }).collect_view().into_any()
                    }}
                </div>
            }
            .into_any()
        }
        "toc" => {
            let Some(d) = doc else { return ().into_any() };
            view! {
                <nav class="macro-toc">
                    <div class="label-sm">"Contents"</div>
                    {move || d.blocks.get().into_iter().filter(|b| matches!(b.kind.as_str(), "h1" | "h2" | "h3")).map(|b| {
                        let id = b.id.clone();
                        view! { <a class=format!("toc-{}", b.kind) href="javascript:void(0)" on:click=move |_| scroll_to_block(&id)>{text::strip_html(&b.text)}</a> }
                    }).collect_view()}
                </nav>
            }
            .into_any()
        }
        "date" => view! { <span class="lozenge gray">"📅 "{block.props["value"].as_str().unwrap_or("").to_string()}</span> }.into_any(),
        _ => view! { <div class="muted">"Unknown macro"</div> }.into_any(),
    }
}

pub fn scroll_to_block(id: &str) {
    if let Some(el) = document().get_element_by_id(&format!("b-{id}")) {
        let opts = web_sys::ScrollIntoViewOptions::new();
        opts.set_behavior(web_sys::ScrollBehavior::Smooth);
        opts.set_block(web_sys::ScrollLogicalPosition::Start);
        el.scroll_into_view_with_scroll_into_view_options(&opts);
    }
}

/// Sticky floating table of contents for long documents.
#[component]
pub fn FloatingToc(blocks: Signal<Vec<Block>>) -> impl IntoView {
    use wasm_bindgen::{closure::Closure, JsCast};
    let heads = Memo::new(move |_| blocks.get().into_iter().filter(|b| matches!(b.kind.as_str(), "h1" | "h2" | "h3")).map(|b| (b.id, b.kind, text::strip_html(&b.text))).collect::<Vec<_>>());
    // The section being read: the last heading above a line near the top of the view.
    let active = RwSignal::new(None::<String>);
    let update = move || {
        let mut cur = None;
        for (id, _, _) in heads.get_untracked() {
            let Some(el) = document().get_element_by_id(&format!("b-{id}")) else { continue };
            if el.get_bounding_client_rect().top() < 140.0 {
                cur = Some(id);
            } else {
                break;
            }
        }
        if cur.is_none() {
            cur = heads.get_untracked().first().map(|h| h.0.clone());
        }
        if active.get_untracked() != cur {
            active.set(cur);
        }
    };
    let on_scroll = Closure::<dyn FnMut()>::new(update);
    let scroller = document().query_selector(".content").ok().flatten();
    if let Some(sc) = &scroller {
        let _ = sc.add_event_listener_with_callback("scroll", on_scroll.as_ref().unchecked_ref());
    }
    let handle = send_wrapper::SendWrapper::new((scroller, on_scroll));
    on_cleanup(move || {
        let (sc, cb) = &*handle;
        if let Some(sc) = sc {
            let _ = sc.remove_event_listener_with_callback("scroll", cb.as_ref().unchecked_ref());
        }
    });
    Effect::new(move |_| {
        heads.track();
        request_animation_frame(update);
    });
    view! {
        <Show when={move || heads.get().len() >= 2}>
            <nav class="floating-toc" aria-label="On this page">
                <div class="label-sm">"On this page"</div>
                {move || heads.get().into_iter().map(|(id, kind, t)| {
                    let (id2, id3) = (id.clone(), id.clone());
                    view! {
                        <a class=format!("toc-{kind}") class:active=move || active.get().as_deref() == Some(id2.as_str())
                            aria-current=move || (active.get().as_deref() == Some(id3.as_str())).then_some("location")
                            href="javascript:void(0)" on:click=move |_| scroll_to_block(&id)>{t}</a>
                    }
                }).collect_view()}
            </nav>
        </Show>
    }
}

pub fn value_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
