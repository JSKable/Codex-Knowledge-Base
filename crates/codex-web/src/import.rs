//! Import pages from other knowledge-base platforms (Notion first). The list of platforms
//! comes from the server (`GET /api/import/sources`), so a new importer shows up here
//! without client changes. A source either takes an uploaded export (`mode: "file"`) or
//! connects with an API token and lets you pick pages (`mode: "token"`).

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use std::collections::HashSet;
use wasm_bindgen::JsCast;

/// Items in tree order with their depth, for the picker.
fn tree_order(items: &[RemoteItem]) -> Vec<(RemoteItem, usize)> {
    fn add(items: &[RemoteItem], parent: Option<&str>, depth: usize, out: &mut Vec<(RemoteItem, usize)>) {
        for it in items.iter().filter(|i| i.parent_id.as_deref() == parent) {
            out.push((it.clone(), depth));
            if depth < 12 {
                add(items, Some(&it.id), depth + 1, out);
            }
        }
    }
    let mut out = vec![];
    add(items, None, 0, &mut out);
    out
}

/// Drop chosen items whose ancestor is also chosen: subpages come along with their parent.
fn top_selected(items: &[RemoteItem], chosen: &HashSet<String>) -> Vec<RemoteItem> {
    let parent_of = |id: &str| items.iter().find(|i| i.id == id).and_then(|i| i.parent_id.clone());
    items
        .iter()
        .filter(|i| chosen.contains(&i.id))
        .filter(|i| {
            let mut p = i.parent_id.clone();
            let mut hops = 0;
            while let Some(pid) = p {
                if chosen.contains(&pid) || hops > 50 {
                    return false;
                }
                p = parent_of(&pid);
                hops += 1;
            }
            true
        })
        .cloned()
        .collect()
}

#[component]
pub fn ImportModal(space_id: String, pages: Signal<Vec<PageMeta>>, on_close: Callback<()>) -> impl IntoView {
    let c = ctx();
    let sources = RwSignal::new(Vec::<ImportSource>::new());
    let source = RwSignal::new(String::new());
    let parent = RwSignal::new(String::new());
    let publish = RwSignal::new(true);
    let file = RwSignal::new(None::<send_wrapper::SendWrapper<web_sys::File>>);
    let token = RwSignal::new(String::new());
    let remote = RwSignal::new(None::<Vec<RemoteItem>>);
    let chosen = RwSignal::new(HashSet::<String>::new());
    let busy = RwSignal::new(false);
    let report = RwSignal::new(None::<ImportReport>);
    let job = RwSignal::new(None::<ImportJob>);
    leptos::task::spawn_local(async move {
        match api::get::<Vec<ImportSource>>("/api/import/sources").await {
            Ok(list) => {
                if let Some(f) = list.first() {
                    source.set(f.id.clone());
                }
                sources.set(list);
            }
            Err(e) => c.err(e),
        }
    });
    let current = move || sources.get().into_iter().find(|s| s.id == source.get());
    let is_token = move || current().map(|s| s.mode == "token").unwrap_or(false);
    let pick_file = move |_| {
        let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
        input.set_type("file");
        input.set_accept(&current().map(|s| s.accept).unwrap_or_default());
        let inp = input.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            if let Some(f) = inp.files().and_then(|l| l.get(0)) {
                file.set(Some(send_wrapper::SendWrapper::new(f)));
            }
        });
        input.set_onchange(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
        input.click();
    };
    let connect = move |_| {
        let src = source.get_untracked();
        let body = RemoteListReq { token: token.get_untracked() };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match api::post::<_, Vec<RemoteItem>>(&format!("/api/import/{}/items", api::enc(&src)), &body).await {
                Ok(items) => {
                    if items.is_empty() {
                        c.err("Connected, but nothing is shared with this connection yet. Share pages with it in Notion, then connect again.");
                    }
                    chosen.set(HashSet::new());
                    remote.set(Some(items));
                }
                Err(e) => c.err(e),
            }
            busy.set(false);
        });
    };
    let sid = StoredValue::new(space_id);
    let finish = move |r: Result<ImportReport, String>| {
        match r {
            Ok(r) => {
                c.tree_rev.update(|v| *v += 1);
                c.ok(format!("Imported {} page(s)", r.pages + r.databases));
                report.set(Some(r));
            }
            Err(e) => c.err(e),
        }
        busy.set(false);
    };
    let start = move |_| {
        let p = parent.get_untracked();
        let src = source.get_untracked();
        if is_token() {
            let items = remote.get_untracked().unwrap_or_default();
            let req = RemoteImportReq {
                token: token.get_untracked(),
                space_id: sid.get_value(),
                parent_id: (!p.is_empty()).then_some(p),
                items: top_selected(&items, &chosen.get_untracked()),
                publish: publish.get_untracked(),
            };
            busy.set(true);
            leptos::task::spawn_local(async move {
                // The import runs on the server in the background; poll until it's done.
                let started = match api::post::<_, ImportJob>(&format!("/api/import/{}/fetch", api::enc(&src)), &req).await {
                    Ok(j) => j,
                    Err(e) => return finish(Err(e)),
                };
                let id = started.id.clone();
                job.set(Some(started));
                let mut misses = 0;
                loop {
                    gloo_timers::future::TimeoutFuture::new(1500).await;
                    match api::get::<ImportJob>(&format!("/api/import/jobs/{}", api::enc(&id))).await {
                        Ok(j) => {
                            misses = 0;
                            match j.status.as_str() {
                                "done" => {
                                    job.set(None);
                                    return finish(j.report.ok_or_else(|| "The import finished without a report".to_string()));
                                }
                                "failed" => {
                                    job.set(None);
                                    return finish(Err(j.error.unwrap_or_else(|| "The import failed".into())));
                                }
                                _ => job.set(Some(j)),
                            }
                        }
                        // brief network blips (e.g. a phone switching networks) shouldn't lose the import
                        Err(e) => {
                            misses += 1;
                            if misses >= 20 {
                                job.set(None);
                                return finish(Err(format!("Lost contact with the server while importing: {e}")));
                            }
                        }
                    }
                }
            });
            return;
        }
        let Some(f) = file.get_untracked() else { return };
        let f: web_sys::File = (*f).clone();
        let mut path = format!(
            "/api/import/{}?space={}&name={}&publish={}",
            api::enc(&src),
            api::enc(&sid.get_value()),
            api::enc(&f.name()),
            publish.get_untracked()
        );
        if !p.is_empty() {
            path.push_str(&format!("&parent={}", api::enc(&p)));
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            finish(api::post_blob::<ImportReport>(&path, &f).await);
        });
    };
    let can_start = move || {
        !busy.get() && !source.get().is_empty() && if is_token() { !chosen.get().is_empty() } else { file.get().is_some() }
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| if !busy.get_untracked() { on_close.run(()) }>
            <div class="modal import-modal" on:click=|ev| ev.stop_propagation()>
                <h3>"Import pages"</h3>
                {move || match report.get() {
                    Some(r) => {
                        let first = r.root_ids.first().cloned();
                        view! {
                            <div class="import-done">
                                <p><b>"Import finished."</b></p>
                                <ul class="import-counts">
                                    <li>{format!("{} page(s)", r.pages)}</li>
                                    {(r.databases > 0).then(|| view! { <li>{format!("{} database(s) with {} row(s)", r.databases, r.rows)}</li> })}
                                    {(r.files > 0).then(|| view! { <li>{format!("{} image(s) and file(s)", r.files)}</li> })}
                                </ul>
                                {(!r.warnings.is_empty()).then(|| view! {
                                    <div class="callout warning"><span class="callout-emoji">"⚠️"</span>
                                        <div>{r.warnings.iter().map(|w| view! { <div>{w.clone()}</div> }).collect_view()}</div>
                                    </div>
                                })}
                                <div class="row gap end">
                                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Close"</button>
                                    {first.map(|id| view! {
                                        <a class="btn primary" href=format!("#/page/{id}") on:click=move |_| on_close.run(())>"Open imported page"</a>
                                    })}
                                </div>
                            </div>
                        }.into_any()
                    }
                    None => view! {
                        <label class="field">"Import from"
                            <select class="input" prop:value=move || source.get() on:change=move |ev| {
                                source.set(event_target_value(&ev));
                                file.set(None);
                                remote.set(None);
                                chosen.set(HashSet::new());
                            }>
                                {move || sources.get().into_iter().map(|s| view! { <option value=s.id.clone()>{s.name.clone()}</option> }).collect_view()}
                            </select>
                        </label>
                        {move || current().map(|s| view! {
                            <p class="muted sm">{s.description.clone()}</p>
                            <p class="muted sm import-help">{s.help.clone()}</p>
                        })}
                        <Show when=is_token fallback=move || view! {
                            <div class="field">"File"
                                <div class="row gap">
                                    <button class="btn" on:click=pick_file disabled=move || busy.get()><Icon name="upload"/>"Choose file…"</button>
                                    <span class="muted sm grow">{move || file.get().map(|f| f.name()).unwrap_or_else(|| "No file chosen".into())}</span>
                                </div>
                            </div>
                        }>
                            <div class="field">"API token"
                                <div class="row gap">
                                    <input class="input grow" type="password" autocomplete="off" placeholder="ntn_…"
                                        prop:value=move || token.get() on:input=move |ev| token.set(event_target_value(&ev))/>
                                    <button class="btn" disabled=move || busy.get() || token.get().trim().is_empty() on:click=connect>
                                        <Icon name="link"/>{move || if remote.get().is_some() { "Reconnect" } else { "Connect" }}
                                    </button>
                                </div>
                            </div>
                            {move || remote.get().map(|items| {
                                let rows = tree_order(&items);
                                let all_ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
                                let total = all_ids.len();
                                let all_ids = StoredValue::new(all_ids);
                                let all_checked = move || total > 0 && chosen.get().len() == total;
                                view! {
                                    <div class="field">
                                        <div class="row between">
                                            <span>"Pages to import"</span>
                                            <span class="muted xs">"Subpages are included automatically"</span>
                                        </div>
                                        <div class="import-pick">
                                            {(total > 0).then(|| view! {
                                                <label class="row gap import-pick-row import-pick-all">
                                                    <input type="checkbox" prop:checked=all_checked
                                                        prop:indeterminate=move || !chosen.get().is_empty() && !all_checked()
                                                        on:change=move |_| {
                                                            if all_checked() {
                                                                chosen.set(HashSet::new());
                                                            } else {
                                                                chosen.set(all_ids.get_value().into_iter().collect());
                                                            }
                                                        }/>
                                                    <b class="grow">{format!("Select all ({total})")}</b>
                                                </label>
                                            })}
                                            {if rows.is_empty() { Some(view! { <div class="empty sm">"Nothing is shared with this connection yet."</div> }) } else { None }}
                                            {rows.into_iter().map(|(it, depth)| {
                                                let id = it.id.clone();
                                                let id2 = it.id.clone();
                                                let icon = if !it.icon.is_empty() { it.icon.clone() } else if it.kind == "database" { "🗃️".into() } else { "📄".into() };
                                                view! {
                                                    <label class="row gap import-pick-row" style=format!("padding-left:{}px", 8 + depth * 18)>
                                                        <input type="checkbox" prop:checked=move || chosen.get().contains(&id)
                                                            on:change=move |_| chosen.update(|s| if !s.remove(&id2) { s.insert(id2.clone()); })/>
                                                        <span>{icon}</span><span class="grow">{it.title.clone()}</span>
                                                    </label>
                                                }
                                            }).collect_view()}
                                        </div>
                                    </div>
                                }
                            })}
                        </Show>
                        <label class="field">"Place under"
                            <select class="input" prop:value=move || parent.get() on:change=move |ev| parent.set(event_target_value(&ev))>
                                <option value="">"Top level of this space"</option>
                                {move || pages.get().into_iter().filter(|p| p.kind == "page" || p.kind == "live").map(|p| view! {
                                    <option value=p.id.clone()>{format!("{} {}", page_icon(&p), p.title)}</option>
                                }).collect_view()}
                            </select>
                        </label>
                        <label class="row gap sm">
                            <input type="checkbox" prop:checked=move || publish.get() on:change=move |_| publish.update(|v| *v = !*v)/>
                            "Publish imported pages so everyone with access can read them"
                        </label>
                        {move || job.get().map(|j| view! {
                            <div class="import-progress">
                                <span class="spinner"></span>
                                <div class="grow">
                                    <div>{j.step.clone()}</div>
                                    <div class="muted xs">{format!("{} page(s) read so far. Large workspaces can take several minutes because Notion limits how fast pages can be read.", j.fetched)}</div>
                                </div>
                            </div>
                        })}
                        <div class="row gap end">
                            <button class="btn ghost" disabled=move || busy.get() on:click=move |_| on_close.run(())>"Cancel"</button>
                            <button class="btn primary" disabled=move || !can_start() on:click=start>
                                {move || if busy.get() { "Working…" } else { "Import" }}
                            </button>
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}
