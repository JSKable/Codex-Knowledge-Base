//! Import pages from other knowledge-base platforms (Notion first). The list of platforms
//! comes from the server (`GET /api/import/sources`), so a new importer shows up here
//! without client changes.

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

#[component]
pub fn ImportModal(space_id: String, pages: Signal<Vec<PageMeta>>, on_close: Callback<()>) -> impl IntoView {
    let c = ctx();
    let sources = RwSignal::new(Vec::<ImportSource>::new());
    let source = RwSignal::new(String::new());
    let parent = RwSignal::new(String::new());
    let publish = RwSignal::new(true);
    let file = RwSignal::new(None::<send_wrapper::SendWrapper<web_sys::File>>);
    let busy = RwSignal::new(false);
    let report = RwSignal::new(None::<ImportReport>);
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
    let sid = StoredValue::new(space_id);
    let start = move |_| {
        let Some(f) = file.get_untracked() else { return };
        let f: web_sys::File = (*f).clone();
        let mut path = format!(
            "/api/import/{}?space={}&name={}&publish={}",
            api::enc(&source.get_untracked()),
            api::enc(&sid.get_value()),
            api::enc(&f.name()),
            publish.get_untracked()
        );
        let p = parent.get_untracked();
        if !p.is_empty() {
            path.push_str(&format!("&parent={}", api::enc(&p)));
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            match api::post_blob::<ImportReport>(&path, &f).await {
                Ok(r) => {
                    c.tree_rev.update(|v| *v += 1);
                    c.ok(format!("Imported {} page(s)", r.pages + r.databases));
                    report.set(Some(r));
                }
                Err(e) => c.err(e),
            }
            busy.set(false);
        });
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
                            <select class="input" prop:value=move || source.get() on:change=move |ev| { source.set(event_target_value(&ev)); file.set(None); }>
                                {move || sources.get().into_iter().map(|s| view! { <option value=s.id.clone()>{s.name.clone()}</option> }).collect_view()}
                            </select>
                        </label>
                        {move || current().map(|s| view! {
                            <p class="muted sm">{s.description.clone()}</p>
                            <p class="muted sm import-help">{s.help.clone()}</p>
                        })}
                        <div class="field">"File"
                            <div class="row gap">
                                <button class="btn" on:click=pick_file disabled=move || busy.get()><Icon name="upload"/>"Choose file…"</button>
                                <span class="muted sm grow">{move || file.get().map(|f| f.name()).unwrap_or_else(|| "No file chosen".into())}</span>
                            </div>
                        </div>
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
                        <div class="row gap end">
                            <button class="btn ghost" disabled=move || busy.get() on:click=move |_| on_close.run(())>"Cancel"</button>
                            <button class="btn primary" disabled=move || busy.get() || file.get().is_none() || source.get().is_empty() on:click=start>
                                {move || if busy.get() { "Importing…" } else { "Import" }}
                            </button>
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}
