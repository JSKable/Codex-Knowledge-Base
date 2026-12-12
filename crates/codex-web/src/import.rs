//! Import pages from other knowledge-base platforms (Notion first). The list of platforms
//! comes from the server (`GET /api/import/sources`), so a new importer shows up here
//! without client changes. A source either takes an uploaded export (`mode: "file"`) or
//! connects with an API token and lets you pick pages (`mode: "token"`).
//!
//! Imports run on the server as background jobs: the dialog can close (or the app quit)
//! and the import carries on. The "Imports" tab lists recent imports from any client and
//! resumes one that stopped.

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
    let reread = RwSignal::new(false);
    let file = RwSignal::new(None::<send_wrapper::SendWrapper<web_sys::File>>);
    let token = RwSignal::new(String::new());
    let remote = RwSignal::new(None::<Vec<RemoteItem>>);
    let chosen = RwSignal::new(HashSet::<String>::new());
    // a request is in flight (connecting, uploading, starting)
    let busy = RwSignal::new(false);
    let report = RwSignal::new(None::<ImportReport>);
    let tab = RwSignal::new("new");
    let jobs = RwSignal::new(Vec::<ImportJob>::new());
    // the import started from this dialog: show its report when it finishes
    let watching = RwSignal::new(None::<String>);
    // the stopped import whose "Resume" form is open
    let resume_for = RwSignal::new(None::<String>);
    let sid = StoredValue::new(space_id);
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let flag = alive.clone();
        on_cleanup(move || flag.store(false, std::sync::atomic::Ordering::Relaxed));
    }
    let refresh = move || async move {
        let Ok(list) = api::get::<Vec<ImportJob>>("/api/import/jobs").await else {
            return;
        };
        let list: Vec<ImportJob> = list
            .into_iter()
            .filter(|j| j.space_id == sid.get_value())
            .collect();
        if let Some(id) = watching.get_untracked() {
            if let Some(j) = list.iter().find(|j| j.id == id) {
                match j.status.as_str() {
                    "done" => {
                        watching.set(None);
                        c.tree_rev.update(|v| *v += 1);
                        if let Some(r) = j.report.clone() {
                            c.ok(format!("Imported {} page(s)", r.pages + r.databases));
                            report.set(Some(r));
                        }
                    }
                    "failed" | "interrupted" => {
                        watching.set(None);
                        c.tree_rev.update(|v| *v += 1);
                        c.err(
                            j.error
                                .clone()
                                .unwrap_or_else(|| "The import stopped".into()),
                        );
                    }
                    _ => {}
                }
            }
        }
        if jobs.get_untracked() != list {
            jobs.set(list);
        }
    };
    // Keep the list fresh while something is running. The server does the work; this only
    // watches, so a network blip or closing the dialog doesn't affect the import.
    {
        let flag = alive.clone();
        let live = move || flag.load(std::sync::atomic::Ordering::Relaxed);
        leptos::task::spawn_local(async move {
            refresh().await;
            if jobs.get_untracked().iter().any(|j| j.status == "running") {
                tab.set("jobs");
            }
            let mut n = 0u32;
            while live() {
                gloo_timers::future::TimeoutFuture::new(1500).await;
                if !live() {
                    break;
                }
                let running = watching.get_untracked().is_some()
                    || jobs.get_untracked().iter().any(|j| j.status == "running");
                if running {
                    refresh().await;
                    n += 1;
                    // let new pages show up in the sidebar as they arrive
                    if n % 6 == 0 {
                        c.tree_rev.update(|v| *v += 1);
                    }
                }
            }
        });
    }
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
        let input: web_sys::HtmlInputElement =
            document().create_element("input").unwrap().unchecked_into();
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
        let body = RemoteListReq {
            token: token.get_untracked(),
        };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match api::post::<_, Vec<RemoteItem>>(
                &format!("/api/import/{}/items", api::enc(&src)),
                &body,
            )
            .await
            {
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
    let started = move |r: Result<ImportJob, String>| {
        busy.set(false);
        match r {
            Ok(j) => {
                watching.set(Some(j.id.clone()));
                resume_for.set(None);
                jobs.update(|l| {
                    l.retain(|x| x.id != j.id);
                    l.insert(0, j);
                });
                tab.set("jobs");
            }
            Err(e) => c.err(e),
        }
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
                refresh: reread.get_untracked(),
            };
            busy.set(true);
            leptos::task::spawn_local(async move {
                started(
                    api::post::<_, ImportJob>(
                        &format!("/api/import/{}/fetch", api::enc(&src)),
                        &req,
                    )
                    .await,
                );
            });
            return;
        }
        let Some(f) = file.get_untracked() else {
            return;
        };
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
            // only the upload needs this window; once the file is on the server it imports there
            started(api::post_blob::<ImportJob>(&path, &f).await);
        });
    };
    let resume = move |id: String| {
        let req = ResumeImportReq {
            token: token.get_untracked(),
        };
        busy.set(true);
        leptos::task::spawn_local(async move {
            started(
                api::post::<_, ImportJob>(
                    &format!("/api/import/jobs/{}/resume", api::enc(&id)),
                    &req,
                )
                .await,
            );
        });
    };
    let can_start = move || {
        !busy.get()
            && !source.get().is_empty()
            && if is_token() {
                !chosen.get().is_empty()
            } else {
                file.get().is_some()
            }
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
                                    {(r.skipped > 0).then(|| view! { <li>{format!("{} already imported earlier, skipped", r.skipped)}</li> })}
                                </ul>
                                {(!r.warnings.is_empty()).then(|| view! {
                                    <div class="callout warning"><span class="callout-emoji">"⚠️"</span>
                                        <div>{r.warnings.iter().map(|w| view! { <div>{w.clone()}</div> }).collect_view()}</div>
                                    </div>
                                })}
                                <div class="row gap end">
                                    <button class="btn ghost" on:click=move |_| { report.set(None); tab.set("jobs"); }>"All imports"</button>
                                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Close"</button>
                                    {first.map(|id| view! {
                                        <a class="btn primary" href=format!("#/page/{id}") on:click=move |_| on_close.run(())>"Open imported page"</a>
                                    })}
                                </div>
                            </div>
                        }.into_any()
                    }
                    None if tab.get() == "jobs" => view! {
                        <Tabs tab=tab jobs=jobs/>
                        <p class="muted sm">{where_it_runs()}</p>
                        <div class="import-jobs">
                            {move || {
                                let list = jobs.get();
                                if list.is_empty() {
                                    return view! { <div class="empty sm">"No imports into this space yet."</div> }.into_any();
                                }
                                list.into_iter().map(|j| {
                                    let id = StoredValue::new(j.id.clone());
                                    let running = j.status == "running";
                                    let mark = match j.status.as_str() { "running" => "", "done" => "✓", _ => "⚠️" };
                                    let detail = job_detail(&j);
                                    let first = j.report.as_ref().and_then(|r| r.root_ids.first().cloned());
                                    let resumable = j.resumable;
                                    view! {
                                        <div class="import-job" class:running=running>
                                            <div class="row gap">
                                                {if running { view! { <span class="spinner"></span> }.into_any() } else { view! { <span class="import-job-mark">{mark}</span> }.into_any() }}
                                                <div class="grow">
                                                    <div class="import-job-title">{if j.label.is_empty() { j.source_name.clone() } else { j.label.clone() }}</div>
                                                    <div class="muted xs">{format!("{} · started {}", j.source_name, ago(j.started_at))}</div>
                                                </div>
                                                {first.map(|pid| view! {
                                                    <a class="btn sm ghost" href=format!("#/page/{pid}") on:click=move |_| on_close.run(())>"Open"</a>
                                                })}
                                                {resumable.then(|| view! {
                                                    <button class="btn sm" on:click=move |_| resume_for.set(Some(id.get_value()))>"Resume"</button>
                                                })}
                                            </div>
                                            <div class="muted sm import-job-detail">{detail}</div>
                                            {move || (resume_for.get().as_deref() == Some(id.get_value().as_str())).then(|| view! {
                                                <div class="row gap import-resume">
                                                    <input class="input grow" type="password" autocomplete="off" placeholder="Paste the API token again (ntn_…)"
                                                        prop:value=move || token.get() on:input=move |ev| token.set(event_target_value(&ev))/>
                                                    <button class="btn primary" disabled=move || busy.get() || token.get().trim().is_empty()
                                                        on:click=move |_| resume(id.get_value())>"Continue import"</button>
                                                </div>
                                                <p class="muted xs import-resume-note">"Pages that are already imported are skipped, so nothing is duplicated. The token isn't saved, so it's needed again."</p>
                                            })}
                                        </div>
                                    }
                                }).collect_view().into_any()
                            }}
                        </div>
                        <div class="row gap end">
                            <button class="btn ghost" on:click=move |_| on_close.run(())>"Close"</button>
                            <button class="btn" on:click=move |_| tab.set("new")>"New import"</button>
                        </div>
                    }.into_any(),
                    None => view! {
                        <Tabs tab=tab jobs=jobs/>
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
                        <Show when=is_token>
                            <label class="row gap sm">
                                <input type="checkbox" prop:checked=move || reread.get() on:change=move |_| reread.update(|v| *v = !*v)/>
                                "Read pages that were already imported again, replacing their content (any edits made in Codex since are lost)"
                            </label>
                        </Show>
                        <p class="muted xs">{where_it_runs()}</p>
                        <div class="row gap end">
                            <button class="btn ghost" disabled=move || busy.get() on:click=move |_| on_close.run(())>"Cancel"</button>
                            <button class="btn primary" disabled=move || !can_start() on:click=start>
                                {move || if busy.get() { "Starting…" } else { "Import" }}
                            </button>
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}

#[component]
fn Tabs(tab: RwSignal<&'static str>, jobs: RwSignal<Vec<ImportJob>>) -> impl IntoView {
    let running = move || jobs.get().iter().filter(|j| j.status == "running").count();
    view! {
        <div class="tabs import-tabs">
            <button class:active=move || tab.get() == "new" on:click=move |_| tab.set("new")>"New import"</button>
            <button class:active=move || tab.get() == "jobs" on:click=move |_| tab.set("jobs")>
                "Imports"
                {move || (running() > 0).then(|| view! { <span class="badge">{format!("{} running", running())}</span> })}
            </button>
        </div>
    }
}

/// Where the import runs. In the desktop and mobile apps the default server is built into
/// the app, so the import runs on this device and stops if the app is closed.
fn where_it_runs() -> String {
    let base = api::base();
    let local = base.contains("127.0.0.1") || base.contains("localhost");
    if api::is_native_shell() && local {
        "Imports run on this device's built-in server: keep the app open until they finish. To run them on your Codex server instead, sign in to it under Server.".into()
    } else {
        "Imports run on the server, so you can close this window, or the app, and check progress here from any device.".into()
    }
}

fn job_detail(j: &ImportJob) -> String {
    let counts = |r: &ImportReport| {
        let mut parts = vec![format!("{} page(s)", r.pages)];
        if r.databases > 0 {
            parts.push(format!("{} database(s), {} row(s)", r.databases, r.rows));
        }
        if r.files > 0 {
            parts.push(format!("{} file(s)", r.files));
        }
        if r.skipped > 0 {
            parts.push(format!("{} already imported", r.skipped));
        }
        parts.join(", ")
    };
    match j.status.as_str() {
        "running" => format!("{} · {} read so far", j.step, j.fetched),
        "done" => format!(
            "Finished {}: {}",
            ago(j.finished_at.unwrap_or(j.started_at)),
            j.report.as_ref().map(counts).unwrap_or_default()
        ),
        "interrupted" => format!(
            "Stopped when the server restarted after {} item(s).{}",
            j.fetched,
            if j.resumable {
                " Resume to continue where it left off."
            } else {
                " Import the file again."
            }
        ),
        _ => {
            let saved = j
                .report
                .as_ref()
                .filter(|r| r.pages + r.databases > 0)
                .map(|r| format!(" Saved before stopping: {}.", counts(r)))
                .unwrap_or_default();
            format!(
                "Stopped: {}.{}{}",
                j.error.clone().unwrap_or_default().trim_end_matches('.'),
                saved,
                if j.resumable {
                    " Resume to continue where it left off."
                } else {
                    ""
                }
            )
        }
    }
}
