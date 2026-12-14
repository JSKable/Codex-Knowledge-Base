//! AI workspace: grounded Q&A with citations, a multi-hop research agent, and drafting
//! straight into a new page. Also hosts the global "AI result" dialog.

use crate::{api, editor::lines_to_blocks, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;
use std::cell::RefCell;

thread_local! {
    static RESULT: RefCell<Option<RwSignal<Option<(String, AiResp)>>>> = const { RefCell::new(None) };
}

/// Show an AI response in a dialog from anywhere.
pub fn show_result(title: &str, r: AiResp) {
    RESULT.with(|s| {
        if let Some(sig) = *s.borrow() {
            sig.set(Some((title.to_string(), r)));
        }
    });
}

#[component]
pub fn AiResultHost() -> impl IntoView {
    let sig = RwSignal::new(None::<(String, AiResp)>);
    RESULT.with(|s| *s.borrow_mut() = Some(sig));
    view! {
        {move || sig.get().map(|(title, r)| {
            let text = r.text.clone();
            view! {
                <div class="modal-backdrop" on:click=move |_| sig.set(None)>
                    <div class="modal" on:click=|ev| ev.stop_propagation()>
                        <div class="panel-head"><h3>"✨ "{title}</h3><div class="grow"></div><button class="icon-btn" on:click=move |_| sig.set(None)><Icon name="x"/></button></div>
                        <div class="ai-answer">{render_answer(&r.text, "dlg")}</div>
                        <Sources sources=r.sources.clone() prefix="dlg".to_string()/>
                        <div class="row gap end">
                            <span class="grow"><ProviderBadge provider=r.provider.clone()/></span>
                            <button class="btn sm" on:click=move |_| { copy_text(&text); ctx().ok("Copied"); }>"Copy"</button>
                        </div>
                    </div>
                </div>
            }
        })}
    }
}

/// Paragraphs + bullets, with [n] citation markers that jump to their source. `prefix`
/// keeps the source ids of different answers apart.
pub fn render_answer(text: &str, prefix: &str) -> impl IntoView {
    text.split("\n\n")
        .map(|para| {
            let lines: Vec<&str> = para.lines().collect();
            if lines.iter().all(|l| l.trim_start().starts_with("- ") || l.trim_start().starts_with("• ") || l.trim_start().starts_with("* ")) && !lines.is_empty() {
                view! { <ul>{lines.iter().map(|l| view! { <li>{cite(l.trim_start().trim_start_matches(['-', '•', '*']).trim(), prefix)}</li> }).collect_view()}</ul> }.into_any()
            } else {
                view! { <p>{lines.iter().enumerate().map(|(i, l)| view! { {(i > 0).then(|| view! { <br/> })}{cite(l, prefix)} }).collect_view()}</p> }.into_any()
            }
        })
        .collect_view()
}

/// Scroll to source `n` of an answer and flash it.
fn jump_to_source(prefix: &str, n: &str) {
    let Some(el) = document().get_element_by_id(&format!("src-{prefix}-{n}")) else { return };
    let o = web_sys::ScrollIntoViewOptions::new();
    o.set_block(web_sys::ScrollLogicalPosition::Center);
    o.set_behavior(web_sys::ScrollBehavior::Smooth);
    el.scroll_into_view_with_scroll_into_view_options(&o);
    let _ = el.class_list().add_1("flash");
    set_timeout(move || { let _ = el.class_list().remove_1("flash"); }, std::time::Duration::from_millis(1400));
}

fn cite(line: &str, prefix: &str) -> impl IntoView {
    // split "[n]" markers into chips
    let mut out = vec![];
    let mut rest = line;
    while let Some(i) = rest.find('[') {
        if let Some(j) = rest[i..].find(']') {
            let inner = &rest[i + 1..i + j];
            if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || c == ',' || c == ' ') {
                out.push(view! { <span>{rest[..i].to_string()}</span> }.into_any());
                for n in inner.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    let (p, n2) = (prefix.to_string(), n.to_string());
                    out.push(view! { <button class="cite" title=format!("Go to source {n}") on:click=move |_| jump_to_source(&p, &n2)>{n.to_string()}</button> }.into_any());
                }
                rest = &rest[i + j + 1..];
                continue;
            }
            out.push(view! { <span>{rest[..i + j + 1].to_string()}</span> }.into_any());
            rest = &rest[i + j + 1..];
        } else {
            break;
        }
    }
    out.push(view! { <span>{rest.to_string()}</span> }.into_any());
    out.collect_view()
}

#[component]
pub fn Sources(sources: Vec<AiSource>, #[prop(optional)] prefix: String) -> impl IntoView {
    (!sources.is_empty()).then(|| {
        view! {
            <div class="sources">
                <div class="label-sm">"Sources"</div>
                {sources.into_iter().enumerate().map(|(i, s)| {
                    // straight to the passage when we know which block it was
                    let href = match &s.block { Some(b) => format!("#/page/{}?block={b}", s.page_id), None => format!("#/page/{}", s.page_id) };
                    view! {
                        <a class="source" id=format!("src-{prefix}-{}", i + 1) href=href>
                            <span class="source-n">{i + 1}</span>
                            <span class="grow min0"><div class="truncate"><b>{s.title.clone()}</b></div><div class="muted xs clamp2">{s.snippet.clone()}</div></span>
                        </a>
                    }
                }).collect_view()}
            </div>
        }
    })
}

/// Which engine wrote an answer: Claude, or the offline engine that quotes your pages.
#[component]
pub fn ProviderBadge(provider: String) -> impl IntoView {
    let local = !provider.starts_with("Claude");
    let tip = if local {
        "Written by Codex's built-in engine, which quotes the most relevant sentences from your pages. An admin can connect Claude for written answers."
    } else {
        "Written by Claude from the pages listed as sources. Check important details against them."
    };
    view! {
        <span class="provider-badge" class:local=local data-tip=tip tabindex="0">
            <Icon name=if local { "zap" } else { "sparkles" } size=12/>
            {if local { "Built-in engine".to_string() } else { provider }}
        </span>
    }
}

#[derive(Clone)]
struct Turn {
    mode: String,
    q: String,
    /// the answer so far (grows while streaming)
    text: RwSignal<String>,
    sources: RwSignal<Vec<AiSource>>,
    provider: RwSignal<String>,
    done: RwSignal<Option<AiResp>>,
    vote: RwSignal<Option<bool>>,
}

#[component]
pub fn AiPage(q: String) -> impl IntoView {
    let c = ctx();
    move || {
        if c.ai_enabled() {
            view! { <AiChat q=q.clone()/> }.into_any()
        } else {
            view! {
                <div class="page-wrap">
                    <div class="empty">
                        <Icon name="sparkles" size=26/>
                        <h2>"AI features are turned off"</h2>
                        <p class="muted">"A workspace admin has turned off AI features. Search and the glossary still work as usual."</p>
                    </div>
                </div>
            }
            .into_any()
        }
    }
}

#[component]
fn AiChat(q: String) -> impl IntoView {
    let c = ctx();
    let mode = RwSignal::new("ask".to_string());
    let input = RwSignal::new(q.clone());
    let turns = RwSignal::new(Vec::<Turn>::new());
    let busy = RwSignal::new(false);
    let draft_space = RwSignal::new(String::new());
    let insert_for = RwSignal::new(None::<(String, Vec<AiSource>)>); // an answer waiting for a page to go into
    // a turn's signals belong to the chat, not to whichever button started it (a follow-up
    // button is re-rendered, and its scope disposed, as soon as the new turn appears)
    let owner = StoredValue::new(Owner::current().expect("AiChat runs inside a reactive owner"));

    let run = move || {
        let text = input.get_untracked();
        if text.trim().is_empty() || busy.get_untracked() {
            return;
        }
        let m = mode.get_untracked();
        // earlier finished questions in this conversation give follow-ups their context
        let history: Vec<AiTurn> = turns.with_untracked(|t| {
            t.iter().filter(|t| t.mode != "draft").filter_map(|t| t.done.get_untracked().map(|r| AiTurn { q: t.q.clone(), a: r.text })).collect()
        });
        busy.set(true);
        let turn = owner.get_value().with(|| Turn {
            mode: m.clone(),
            q: text.clone(),
            text: RwSignal::new(String::new()),
            sources: RwSignal::new(vec![]),
            provider: RwSignal::new(String::new()),
            done: RwSignal::new(None),
            vote: RwSignal::new(None),
        });
        turns.update(|t| t.push(turn.clone()));
        input.set(String::new());
        spawn(async move {
            let req = AiReq { op: m.clone(), prompt: text, history, ..Default::default() };
            let res = if m == "draft" {
                api::post::<_, AiResp>("/api/ai", &req).await.map(|r| {
                    turn.text.set(r.text.clone());
                    turn.done.set(Some(r));
                })
            } else {
                let mut failed = None;
                let r = api::post_stream::<_, AiChunk>("/api/ai/stream", &req, |chunk| match chunk {
                    AiChunk::Start { sources, provider } => {
                        turn.sources.set(sources);
                        turn.provider.set(provider);
                    }
                    AiChunk::Delta { text } => turn.text.update(|t| t.push_str(&text)),
                    AiChunk::Done { resp } => {
                        turn.text.set(resp.text.clone());
                        turn.sources.set(resp.sources.clone());
                        turn.done.set(Some(resp));
                    }
                    AiChunk::Error { message } => failed = Some(message),
                })
                .await;
                match failed {
                    Some(e) => Err(e),
                    None if r.is_ok() && turn.done.get_untracked().is_none() => Err("The answer was cut off. Try again.".to_string()),
                    None => r,
                }
            };
            busy.set(false);
            if res.is_err() && turn.text.get_untracked().is_empty() {
                turns.update(|t| {
                    t.pop();
                });
            }
            res
        });
    };
    if !q.trim().is_empty() {
        run();
    }

    let create_page = move |title: String, text: String| {
        let space = {
            let s = draft_space.get_untracked();
            if s.is_empty() {
                c.spaces.get_untracked().first().map(|s| s.id.clone()).unwrap_or_default()
            } else {
                s
            }
        };
        if space.is_empty() {
            c.err("Create a space first");
            return;
        }
        spawn(async move {
            let np = NewPage { space_id: space, parent_id: None, title: title.chars().take(80).collect(), kind: "page".into(), template: Some("blank".into()) };
            let meta: PageMeta = api::post("/api/pages", &np).await?;
            let mut pos = 0.0;
            let blocks: Vec<Block> = lines_to_blocks(&text)
                .into_iter()
                .map(|(k, html, props)| {
                    pos += 1024.0;
                    Block { id: uid(), page_id: meta.id.clone(), pos, kind: k, text: html, props, ts: 0, updated_by: String::new() }
                })
                .collect();
            let _: Vec<Block> = api::post(&format!("/api/pages/{}/blocks", meta.id), &json!({ "upserts": blocks, "replace_all": true })).await?;
            ctx().ok("Draft page created");
            ctx().tree_rev.update(|r| *r += 1);
            navigate(&format!("/page/{}", meta.id));
            Ok(())
        });
    };
    let vote = move |t: Turn, helpful: bool| {
        if t.vote.get_untracked().is_some() {
            return;
        }
        t.vote.set(Some(helpful));
        let fb = AiFeedback { question: t.q.clone(), answer: t.text.get_untracked(), provider: t.provider.get_untracked(), helpful };
        spawn(async move {
            let _: serde_json::Value = api::post("/api/ai/feedback", &fb).await?;
            ctx().ok(if helpful { "Thanks for the feedback" } else { "Thanks — this helps us improve answers" });
            Ok(())
        });
    };

    view! {
        <div class="page-wrap ai-page">
            <div class="ai-hero">
                <div class="ai-orb"><Icon name="sparkles" size=26/></div>
                <h1>"Ask Codex"</h1>
                <p class="muted row gap center">"Answers grounded in the pages you can access"{move || view! { <ProviderBadge provider=c.info.get().ai_provider/> }}</p>
            </div>
            <div class="seg center">
                <button class:active=move || mode.get() == "ask" on:click=move |_| mode.set("ask".into())><Icon name="message" size=14/>"Ask"</button>
                {move || {
                    let ring = c.user.get().map(|u| u.ring).unwrap_or_default();
                    let allowed = ring != "stable" || c.user.get().map(|u| u.is_admin()).unwrap_or(false);
                    view! {
                        <button class:active=move || mode.get() == "agent" disabled=!allowed
                            title=if allowed { "Multi-step research across spaces" } else { "Available to the preview and canary release rings" }
                            on:click=move |_| mode.set("agent".into())><Icon name="wand" size=14/>"Research agent"<span class="chip xs accent">"Preview"</span></button>
                    }
                }}
                <button class:active=move || mode.get() == "draft" on:click=move |_| mode.set("draft".into())><Icon name="edit" size=14/>"Draft"</button>
            </div>
            <div class="ai-thread" aria-live="polite">
                <For each={move || turns.get().into_iter().enumerate().collect::<Vec<_>>()} key=|(i, _)| *i children=move |it: (usize, Turn)| {
                        let (idx, t) = it;
                        let prefix = format!("t{idx}");
                        let q = t.q.clone();
                        let is_draft = t.mode == "draft";
                        let tt = t.clone();
                        view! {
                            <div class="ai-turn">
                                <div class="ai-q"><span class="chip xs">{match t.mode.as_str() { "agent" => "Agent", "draft" => "Draft", _ => "Ask" }}</span>{t.q.clone()}</div>
                                {move || {
                                    let text = t.text.get();
                                    let finished = t.done.get();
                                    if text.is_empty() && finished.is_none() {
                                        return view! { <div class="ai-a thinking"><span class="dots"><i></i><i></i><i></i></span>{if t.mode == "agent" { " Researching across your spaces…" } else { " Thinking…" }}</div> }.into_any();
                                    }
                                    let prefix = prefix.clone();
                                    let streaming = finished.is_none();
                                    let followups: Vec<String> = finished.as_ref().and_then(|r| serde_json::from_value(r.data["followups"].clone()).ok()).unwrap_or_default();
                                    let (text2, text3, q2) = (text.clone(), text.clone(), q.clone());
                                    let tv = tt.clone();
                                    let tv2 = tt.clone();
                                    let latest = turns.with(|v| v.len()) == idx + 1;
                                    view! {
                                        <div class="ai-a" class:streaming=streaming>
                                            {if is_draft {
                                                let bl: Vec<Block> = lines_to_blocks(&text).into_iter().enumerate().map(|(i, (k, html, props))| Block { id: format!("d{i}"), kind: k, text: html, props, pos: i as f64, ..Default::default() }).collect();
                                                view! { <div class="draft-preview"><crate::blocks_view::BlocksView blocks=bl/></div> }.into_any()
                                            } else {
                                                view! { <div class="ai-answer">{render_answer(&text, &prefix)}{streaming.then(|| view! { <span class="caret" aria-hidden="true"></span> })}</div> }.into_any()
                                            }}
                                            <Sources sources=t.sources.get() prefix=prefix.clone()/>
                                            {(!streaming).then(|| view! {
                                                <div class="row gap wrap ai-actions">
                                                    <span class="grow"><ProviderBadge provider=t.provider.get_untracked()/></span>
                                                    {(!is_draft).then(|| view! {
                                                        <button class="icon-btn" class:on=move || tv.vote.get() == Some(true) aria-label="Helpful" data-tip="Helpful" disabled=move || tv.vote.get().is_some()
                                                            on:click={ let tv = tv.clone(); move |_| vote(tv.clone(), true) }>"👍"</button>
                                                        <button class="icon-btn" class:on=move || tv2.vote.get() == Some(false) aria-label="Not helpful" data-tip="Not helpful" disabled=move || tv2.vote.get().is_some()
                                                            on:click={ let tv2 = tv2.clone(); move |_| vote(tv2.clone(), false) }>"👎"</button>
                                                    })}
                                                    <button class="btn xs ghost" on:click=move |_| { copy_text(&text2); ctx().ok("Copied"); }><Icon name="paperclip" size=12/>"Copy"</button>
                                                    {if is_draft {
                                                        let q = q2.clone();
                                                        view! {
                                                            <select class="input sm" aria-label="Space for the new page" on:change=move |ev| draft_space.set(event_target_value(&ev))>
                                                                {move || c.spaces.get().into_iter().map(|s| view! { <option value=s.id.clone()>{format!("{} {}", s.icon, s.name)}</option> }).collect_view()}
                                                            </select>
                                                            <button class="btn primary xs" on:click=move |_| create_page(q.clone(), text3.clone())><Icon name="plus" size=12/>"Create page"</button>
                                                        }.into_any()
                                                    } else {
                                                        view! { <button class="btn xs ghost" on:click=move |_| insert_for.set(Some((text3.clone(), t.sources.get_untracked())))><Icon name="plus" size=12/>"Insert into a page"</button> }.into_any()
                                                    }}
                                                </div>
                                                {(latest && !followups.is_empty()).then(|| view! {
                                                    <div class="followups">
                                                        <span class="muted xs">"Ask next"</span>
                                                        {followups.into_iter().map(|f| { let f2 = f.clone(); view! {
                                                            <button class="suggestion sm" on:click=move |_| { mode.set("ask".into()); input.set(f2.clone()); run(); }>{f}</button>
                                                        } }).collect_view()}
                                                    </div>
                                                })}
                                            })}
                                        </div>
                                    }.into_any()
                                }}
                            </div>
                        }
                    }/>

                <Show when=move || turns.get().is_empty()>
                    <div class="ai-suggestions">
                        {["How do we deploy to production?", "What decisions were made about the database?", "Summarize our onboarding process", "What does SEV-2 mean?"].into_iter().map(|s| view! {
                            <button class="suggestion" on:click=move |_| { input.set(s.into()); run(); }>{s}</button>
                        }).collect_view()}
                    </div>
                </Show>
            </div>
            <div class="ai-input">
                <textarea rows="2" aria-label="Your question" placeholder=move || match (mode.get().as_str(), turns.with(|t| t.is_empty())) { ("agent", _) => "Give the agent a research task… e.g. “Brief me on everything about our incident process”", ("draft", _) => "What should I write? e.g. “A launch plan for the mobile app”", (_, false) => "Ask a follow-up…", _ => "Ask anything about your company knowledge…" }
                    prop:value=move || input.get() on:input=move |ev| input.set(event_target_value(&ev))
                    on:keydown=move |ev| { if ev.key() == "Enter" && !ev.shift_key() { ev.prevent_default(); run(); } }></textarea>
                <button class="btn primary" aria-label="Send" disabled=move || busy.get() || input.get().trim().is_empty() on:click=move |_| run()><Icon name="send"/></button>
            </div>
            {move || insert_for.get().map(|(text, sources)| view! { <InsertIntoPage text=text sources=sources on_close=Callback::new(move |_| insert_for.set(None))/> })}
        </div>
    }
}

/// Pick a page you can edit and add an answer to the end of it.
#[component]
fn InsertIntoPage(text: String, sources: Vec<AiSource>, on_close: Callback<()>) -> impl IntoView {
    // start with the pages the answer came from, then recently viewed ones
    let from_sources: Vec<SearchHit> = sources.into_iter().map(|s| SearchHit { page_id: s.page_id, title: s.title, kind: "page".into(), space_name: "Source".into(), ..Default::default() }).collect();
    let from_sources = StoredValue::new(from_sources);
    let q = RwSignal::new(String::new());
    let hits = RwSignal::new(Vec::<SearchHit>::new());
    let text = StoredValue::new(text);
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            let _ = i.focus();
        }
    });
    Effect::new(move |_| {
        let t = q.get();
        leptos::task::spawn_local(async move {
            let url = if t.trim().is_empty() { "/api/home".to_string() } else { format!("/api/search?q={}&kind=page", api::enc(&t)) };
            if t.trim().is_empty() {
                // recent pages to start with
                if let Ok(v) = api::get::<serde_json::Value>(&url).await {
                    let mut list = from_sources.get_value();
                    for p in v["recent"].as_array().cloned().unwrap_or_default().into_iter().filter_map(|p| serde_json::from_value::<PageMeta>(p).ok()) {
                        if (p.kind == "page" || p.kind == "live") && !list.iter().any(|h| h.page_id == p.id) {
                            list.push(SearchHit { page_id: p.id, title: p.title, kind: p.kind, space_name: "Recent".into(), ..Default::default() });
                        }
                    }
                    let _ = hits.try_set(list);
                }
            } else if let Ok(h) = api::get::<Vec<SearchHit>>(&url).await {
                let _ = hits.try_set(h.into_iter().filter(|h| h.kind == "page" || h.kind == "live").collect());
            }
        });
    });
    let insert = move |page_id: String, title: String| {
        let text = text.get_value();
        spawn(async move {
            let full: PageFull = api::get(&format!("/api/pages/{page_id}")).await?;
            if !full.can_edit {
                return Err(format!("You can't edit “{title}”"));
            }
            if full.meta.kind != "page" && full.meta.kind != "live" {
                return Err(format!("“{title}” isn't a document — pick a page"));
            }
            let mut pos = full.blocks.iter().map(|b| b.pos).fold(0.0, f64::max);
            let blocks: Vec<Block> = lines_to_blocks(&text)
                .into_iter()
                .map(|(k, html, props)| {
                    pos += 1024.0;
                    Block { id: uid(), page_id: page_id.clone(), pos, kind: k, text: html, props, ts: 0, updated_by: String::new() }
                })
                .collect();
            let _: Vec<Block> = api::post(&format!("/api/pages/{page_id}/blocks"), &json!({ "upserts": blocks })).await?;
            on_close.run(());
            let href = format!("/page/{page_id}");
            ctx().toast_action("ok", format!("Added to “{title}”"), "Open", Callback::new(move |_| navigate(&href)));
            Ok(())
        });
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal" role="dialog" aria-label="Insert into a page" on:click=|ev| ev.stop_propagation()>
                <h3>"Insert into a page"</h3>
                <p class="muted sm">"The answer is added to the end of the page you pick."</p>
                <input node_ref=input class="input" placeholder="Find a page…" prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev))/>
                <div class="pick-list">
                    {move || {
                        let h = hits.get();
                        if h.is_empty() {
                            return view! { <div class="muted sm">"No pages found"</div> }.into_any();
                        }
                        h.into_iter().take(8).map(|h| { let (id, t) = (h.page_id.clone(), h.title.clone()); view! {
                            <button class="pick-item" on:click=move |_| insert(id.clone(), t.clone())>{kind_icon(&h.kind)}" "{h.title.clone()}{(!h.space_name.is_empty()).then(|| view! { <span class="muted xs">{h.space_name.clone()}</span> })}</button>
                        } }).collect_view().into_any()
                    }}
                </div>
                <div class="row end"><button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button></div>
            </div>
        </div>
    }
}
