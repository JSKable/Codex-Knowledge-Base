//! Company glossary. Terms are highlighted across pages with hover definitions; unknown
//! acronyms can be explained by AI from context.

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

#[component]
pub fn Glossary() -> impl IntoView {
    let c = ctx();
    let q = RwSignal::new(String::new());
    let term = RwSignal::new(String::new());
    let def = RwSignal::new(String::new());
    let aliases = RwSignal::new(String::new());
    let reload = move || {
        leptos::task::spawn_local(async move {
            if let Ok(g) = api::get::<Vec<GlossaryTerm>>("/api/glossary").await {
                ctx().glossary.set(g);
            }
        });
    };
    reload();
    let add = move |_| {
        let t = GlossaryTerm {
            term: term.get_untracked(),
            definition: def.get_untracked(),
            aliases: aliases.get_untracked().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            ..Default::default()
        };
        spawn(async move {
            let _: GlossaryTerm = api::post("/api/glossary", &t).await?;
            term.set(String::new());
            def.set(String::new());
            aliases.set(String::new());
            reload();
            Ok(())
        });
    };
    let suggest = move |_| {
        let t = term.get_untracked();
        if t.trim().is_empty() {
            return;
        }
        spawn(async move {
            let r: AiResp = api::post("/api/ai", &AiReq { op: "define".into(), text: t, ..Default::default() }).await?;
            def.set(r.text);
            Ok(())
        });
    };
    let can_edit = c.me().role != "guest";
    view! {
        <div class="page-wrap">
            <h1>"Glossary"</h1>
            <p class="muted">"Terms and acronyms defined here are underlined wherever they appear — hover to see the definition."</p>
            {can_edit.then(|| view! {
                <div class="card glossary-add">
                    <div class="row gap">
                        <input class="input" placeholder="Term or acronym (e.g. SLO)" prop:value=move || term.get() on:input=move |ev| term.set(event_target_value(&ev))/>
                        <input class="input grow" placeholder="Aliases, comma separated (optional)" prop:value=move || aliases.get() on:input=move |ev| aliases.set(event_target_value(&ev))/>
                    </div>
                    <textarea class="input" rows="2" placeholder="Definition" prop:value=move || def.get() on:input=move |ev| def.set(event_target_value(&ev))></textarea>
                    <div class="row gap end">
                        <button class="btn ghost sm" on:click=suggest><Icon name="sparkles" size=14/>"Suggest from our docs"</button>
                        <button class="btn primary sm" disabled=move || term.get().trim().is_empty() || def.get().trim().is_empty() on:click=add>"Add term"</button>
                    </div>
                </div>
            })}
            <div class="search-mini"><Icon name="search" size=14/><input placeholder="Filter terms…" prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev))/></div>
            <div class="glossary-list">
                {move || {
                    let f = q.get().to_lowercase();
                    let mut list = c.glossary.get();
                    list.sort_by(|a, b| a.term.to_lowercase().cmp(&b.term.to_lowercase()));
                    list.into_iter().filter(|t| f.is_empty() || t.term.to_lowercase().contains(&f) || t.definition.to_lowercase().contains(&f)).map(|t| {
                        let id = t.id.clone();
                        view! {
                            <div class="glossary-item">
                                <div class="row gap">
                                    <b class="term-name">{t.term.clone()}</b>
                                    {t.aliases.iter().map(|a| view! { <span class="chip xs">{a.clone()}</span> }).collect_view()}
                                    <div class="grow"></div>
                                    {can_edit.then(|| view! { <button class="icon-btn" on:click=move |_| {
                                        if !confirm("Delete this term?") { return; }
                                        let id = id.clone();
                                        spawn(async move { let _: serde_json::Value = api::del(&format!("/api/glossary/{id}")).await?; reload(); Ok(()) });
                                    }><Icon name="trash" size=14/></button> })}
                                </div>
                                <div class="muted">{t.definition.clone()}</div>
                            </div>
                        }
                    }).collect_view()
                }}
            </div>
        </div>
    }
}
