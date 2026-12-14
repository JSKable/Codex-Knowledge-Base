use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

#[derive(Clone, PartialEq)]
struct Item {
    icon: String,
    title: String,
    sub: String,
    href: String,
}

#[component]
pub fn Palette() -> impl IntoView {
    let c = ctx();
    api::store_set("codex.tried.search", "1");
    let q = RwSignal::new(String::new());
    let hits = RwSignal::new(Vec::<SearchHit>::new());
    let sel = RwSignal::new(0usize);
    let seq = StoredValue::new(0u32);
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            let _ = i.focus();
        }
    });
    Effect::new(move |_| {
        let text = q.get();
        sel.set(0);
        seq.update_value(|s| *s += 1);
        let my = seq.get_value();
        if text.trim().len() < 2 {
            hits.set(vec![]);
            return;
        }
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(140).await;
            if seq.get_value() != my {
                return;
            }
            if let Ok(h) = api::get::<Vec<SearchHit>>(&format!("/api/search?q={}", api::enc(&text))).await {
                if seq.get_value() == my {
                    hits.set(h);
                }
            }
        });
    });
    let items = Memo::new(move |_| {
        let text = q.get();
        let mut v: Vec<Item> = vec![];
        if !text.trim().is_empty() && c.ai_enabled() {
            v.push(Item { icon: "✨".into(), title: format!("Ask AI: “{}”", text.trim()), sub: "Answer from your knowledge base".into(), href: format!("#/ai?q={}", api::enc(text.trim())) });
        }
        for h in hits.get().into_iter().take(8) {
            v.push(Item { icon: kind_icon(&h.kind).into(), title: h.title, sub: format!("{} · {}", h.space_name, h.snippet), href: format!("#/page/{}", h.page_id) });
        }
        if !text.trim().is_empty() {
            v.push(Item { icon: "🔎".into(), title: format!("See all results for “{}”", text.trim()), sub: "Full search with filters".into(), href: format!("#/search?q={}", api::enc(text.trim())) });
        } else {
            let ai = c.ai_enabled();
            for (i, t, h) in [("🏠", "Go to Home", "#/"), ("🧭", "Open Portal", "#/portal"), ("✨", "Ask AI", "#/ai"), ("📖", "Glossary", "#/glossary"), ("⚙️", "Settings", "#/settings")] {
                if h == "#/ai" && !ai {
                    continue;
                }
                v.push(Item { icon: i.into(), title: t.into(), sub: String::new(), href: h.into() });
            }
            for s in c.spaces.get() {
                v.push(Item { icon: s.icon.clone(), title: s.name.clone(), sub: "Space".into(), href: format!("#/space/{}", s.id) });
            }
        }
        v
    });
    let go = move |href: String| {
        c.palette.set(false);
        navigate(&href);
    };
    view! {
        <div class="modal-backdrop top" on:click=move |_| c.palette.set(false)>
            <div class="palette" on:click=|ev| ev.stop_propagation()>
                <div class="palette-input">
                    <Icon name="search" size=18/>
                    <input node_ref=input placeholder="Search pages, whiteboards, databases… or ask a question" prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            let n = items.get_untracked().len();
                            match ev.key().as_str() {
                                "ArrowDown" => { ev.prevent_default(); sel.update(|s| *s = (*s + 1).min(n.saturating_sub(1))); }
                                "ArrowUp" => { ev.prevent_default(); sel.update(|s| *s = s.saturating_sub(1)); }
                                "Enter" => { if let Some(it) = items.get_untracked().get(sel.get_untracked()) { go(it.href.clone()); } }
                                _ => {}
                            }
                        }/>
                    <kbd>"esc"</kbd>
                </div>
                <div class="palette-results">
                    {move || items.get().into_iter().enumerate().map(|(i, it)| {
                        let href = it.href.clone();
                        view! {
                            <button class="palette-item" class:selected=move || sel.get() == i on:mouseenter=move |_| sel.set(i) on:click=move |_| go(href.clone())>
                                <span class="palette-icon">{it.icon.clone()}</span>
                                <span class="grow min0">
                                    <div class="truncate">{it.title.clone()}</div>
                                    {(!it.sub.is_empty()).then(|| view! { <div class="muted xs truncate">{it.sub.clone()}</div> })}
                                </span>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <div class="palette-foot muted xs">"↑↓ to navigate · ↵ to open · Hybrid keyword + semantic search across pages, rows, comments and attachments"</div>
            </div>
        </div>
    }
}

#[component]
pub fn SearchPage(q: String) -> impl IntoView {
    let c = ctx();
    let query = RwSignal::new(q);
    let space = RwSignal::new(String::new());
    let kind = RwSignal::new(String::new());
    let label = RwSignal::new(String::new());
    let labels = RwSignal::new(Vec::<(String, i64)>::new());
    let hits = RwSignal::new(None::<Vec<SearchHit>>);
    leptos::task::spawn_local(async move {
        if let Ok(l) = api::get::<Vec<(String, i64)>>("/api/labels").await {
            labels.set(l);
        }
    });
    Effect::new(move |_| {
        let (q, s, k, l) = (query.get(), space.get(), kind.get(), label.get());
        if q.trim().is_empty() && l.is_empty() {
            hits.set(Some(vec![]));
            return;
        }
        leptos::task::spawn_local(async move {
            let url = format!("/api/search?q={}&space={}&kind={}&label={}", api::enc(&q), s, k, api::enc(&l));
            match api::get::<Vec<SearchHit>>(&url).await {
                Ok(h) => hits.set(Some(h)),
                Err(e) => c.err(e),
            }
        });
    });
    view! {
        <div class="page-wrap">
            <h1>"Search"</h1>
            <div class="search-bar">
                <Icon name="search" size=18/>
                <input class="grow" placeholder="Search everything…" prop:value=move || query.get() on:change=move |ev| query.set(event_target_value(&ev))/>
                <Show when=move || c.ai_enabled()>
                    <a class="btn sm" href=move || format!("#/ai?q={}", api::enc(&query.get()))><Icon name="sparkles"/>"Ask AI instead"</a>
                </Show>
            </div>
            <div class="row gap wrap filter-row">
                <select class="input sm" on:change=move |ev| space.set(event_target_value(&ev))>
                    <option value="">"All spaces"</option>
                    {move || c.spaces.get().into_iter().map(|s| view! { <option value=s.id.clone()>{s.name.clone()}</option> }).collect_view()}
                </select>
                <select class="input sm" on:change=move |ev| kind.set(event_target_value(&ev))>
                    <option value="">"All types"</option>
                    {["page", "live", "whiteboard", "database"].into_iter().map(|k| view! { <option value=k>{kind_label(k)}</option> }).collect_view()}
                </select>
                <Show when=move || !labels.get().is_empty()>
                    <select class="input sm" aria-label="Label" prop:value=move || label.get() on:change=move |ev| label.set(event_target_value(&ev))>
                        <option value="">"All labels"</option>
                        {move || labels.get().into_iter().map(|(l, n)| view! { <option value=l.clone()>{format!("#{l} ({n})")}</option> }).collect_view()}
                    </select>
                </Show>
            </div>
            <div class="results">
                {move || match hits.get() {
                    None => view! { <div class="skeleton"></div> }.into_any(),
                    Some(h) if h.is_empty() => view! { <div class="empty">"No results yet — try different words, or ask AI."</div> }.into_any(),
                    Some(h) => h.into_iter().map(|h| view! {
                        <a class="result" href=format!("#/page/{}", h.page_id)>
                            <div class="row gap">
                                <span>{kind_icon(&h.kind)}</span>
                                <span class="result-title">{h.title.clone()}</span>
                                <span class="chip xs">{h.space_name.clone()}</span>
                                {(h.source != "page").then(|| view! { <span class="chip xs accent">{"match in "}{h.source.clone()}</span> })}
                            </div>
                            <div class="muted sm snippet">{highlight(&h.snippet, &query.get_untracked())}</div>
                            <div class="row gap">{h.labels.iter().map(|l| view! { <span class="label sm">"#"{l.clone()}</span> }).collect_view()}</div>
                        </a>
                    }).collect_view().into_any(),
                }}
            </div>
        </div>
    }
}

/// The text with every query word wrapped in <mark>, matched case-insensitively.
pub fn highlight(text: &str, q: &str) -> AnyView {
    let words: Vec<String> = q.split_whitespace().filter(|w| w.chars().count() > 1).map(str::to_lowercase).collect();
    if words.is_empty() {
        return text.to_string().into_any();
    }
    let mut parts: Vec<AnyView> = vec![];
    let mut rest = text;
    loop {
        let next = words.iter().filter_map(|w| codex_core::text::find_ignore_case(rest, w)).min_by_key(|m| m.0);
        let Some((a, b)) = next else { break };
        if b <= a {
            break;
        }
        parts.push(rest[..a].to_string().into_any());
        parts.push(view! { <mark>{rest[a..b].to_string()}</mark> }.into_any());
        rest = &rest[b..];
    }
    parts.push(rest.to_string().into_any());
    parts.into_iter().collect_view().into_any()
}
