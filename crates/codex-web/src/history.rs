//! Version history: list of published versions, side-by-side word-level diff, restore.

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;

#[component]
pub fn HistoryPanel(page_id: String, can_edit: bool, on_restore: Callback<()>, on_close: Callback<()>) -> impl IntoView {
    let pid = StoredValue::new(page_id);
    let versions = RwSignal::new(None::<Vec<Version>>);
    let from = RwSignal::new(-1i64);
    let to = RwSignal::new(0i64); // 0 = current draft
    let diff = RwSignal::new(None::<DiffResult>);
    let only_changes = RwSignal::new(true);
    leptos::task::spawn_local(async move {
        let id = pid.get_value();
        if let Ok(v) = api::get::<Vec<Version>>(&format!("/api/pages/{id}/versions")).await {
            if let Some(latest) = v.first() {
                from.set(latest.version);
            }
            versions.set(Some(v));
        }
    });
    Effect::new(move |_| {
        let (f, t) = (from.get(), to.get());
        if f < 0 {
            return;
        }
        let id = pid.get_value();
        leptos::task::spawn_local(async move {
            match api::get::<DiffResult>(&format!("/api/pages/{id}/diff?from={f}&to={t}")).await {
                Ok(d) => diff.set(Some(d)),
                Err(e) => ctx().err(e),
            }
        });
    });
    let restore = move |v: i64| {
        if !confirm(&format!("Restore version {v}? The current content becomes a draft based on that version; nothing is lost — the current state stays in history.")) {
            return;
        }
        let id = pid.get_value();
        spawn(async move {
            let _: PageMeta = api::post(&format!("/api/pages/{id}/versions/{v}/restore"), &json!({})).await?;
            ctx().ok(format!("Restored version {v}"));
            on_restore.run(());
            Ok(())
        });
    };
    let label = |v: i64| if v == 0 { "Current draft".to_string() } else { format!("Version {v}") };
    view! {
        <div class="panel-head">
            <h3>"Version history"</h3>
            <div class="grow"></div>
            <button class="icon-btn" on:click=move |_| on_close.run(())><Icon name="x"/></button>
        </div>
        {move || match versions.get() {
            None => view! { <Skeleton kind="list" rows=5/> }.into_any(),
            Some(v) if v.is_empty() => view! { <div class="empty sm">"No published versions yet. Publish the page to start its history."</div> }.into_any(),
            Some(v) => {
                let v2 = v.clone();
                let v3 = v.clone();
                view! {
                    <div class="history-list">
                        {v.into_iter().map(|ver| {
                            let n = ver.version;
                            view! {
                                <div class="version" class:active=move || from.get() == n || to.get() == n>
                                    <div class="row gap">
                                        {
                                            let color = ctx().users.get_untracked().into_iter().find(|u| u.name == ver.created_by_name).map(|u| u.color).unwrap_or_else(|| "#888".into());
                                            view! { <crate::shell::Avatar name=ver.created_by_name.clone() color=color size=22/> }
                                        }
                                        <b>{format!("v{}", ver.version)}</b>
                                        <span class="muted xs" title=ago(ver.created_at)>{fmt_date(ver.created_at)}</span>
                                        <div class="grow"></div>
                                        <button class="link-btn xs" on:click=move |_| { from.set(n); to.set(0); }>"Compare to draft"</button>
                                        {can_edit.then(|| view! { <button class="link-btn xs" on:click=move |_| restore(n)>"Restore"</button> })}
                                    </div>
                                    <div class="muted sm version-msg">{ver.created_by_name.clone()}{if ver.message.is_empty() { String::new() } else { format!(" — {}", ver.message) }}</div>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                    <div class="diff-controls row gap">
                        <select class="input sm" prop:value=move || from.get().to_string() on:change=move |ev| from.set(event_target_value(&ev).parse().unwrap_or(0))>
                            {v2.iter().map(|x| view! { <option value=x.version.to_string()>{format!("v{}", x.version)}</option> }).collect_view()}
                        </select>
                        <Icon name="arrow" size=14/>
                        <select class="input sm" prop:value=move || to.get().to_string() on:change=move |ev| to.set(event_target_value(&ev).parse().unwrap_or(0))>
                            <option value="0">"Current draft"</option>
                            {v3.iter().map(|x| view! { <option value=x.version.to_string()>{format!("v{}", x.version)}</option> }).collect_view()}
                        </select>
                        <label class="row gap xs"><input type="checkbox" prop:checked=move || only_changes.get() on:change=move |_| only_changes.update(|x| *x = !*x)/>"Changes only"</label>
                    </div>
                }.into_any()
            }
        }}
        {move || diff.get().map(|d| view! {
            <div class="diff-summary">
                {(d.added + d.removed + d.changed == 0).then(|| view! { <span class="muted sm">"No differences."</span> })}
                {(d.added > 0).then(|| view! { <span class="chip ok">{format!("+ {} added", d.added)}</span> })}
                {(d.removed > 0).then(|| view! { <span class="chip danger">{format!("− {} removed", d.removed)}</span> })}
                {(d.changed > 0).then(|| view! { <span class="chip warn">{format!("~ {} changed", d.changed)}</span> })}
            </div>
            <div class="diff-grid" class:hidden=d.added + d.removed + d.changed == 0 && d.title_from == d.title_to>
                <div class="diff-col-head">{label(d.from)}</div>
                <div class="diff-col-head">{label(d.to)}</div>
                {(d.title_from != d.title_to).then(|| view! {
                    <div class="diff-cell del title">{d.title_from.clone()}</div>
                    <div class="diff-cell add title">{d.title_to.clone()}</div>
                })}
                // A block that exists on one side only leaves a gap on the other,
                // rather than an empty coloured box.
                {d.rows.into_iter().filter(|r| !only_changes.get() || r.op != "same").map(|r| {
                    let (lcls, rcls) = match r.op.as_str() {
                        "add" => ("diff-cell gap".to_string(), format!("diff-cell add k-{}", r.kind)),
                        "del" => (format!("diff-cell del k-{}", r.kind), "diff-cell gap".to_string()),
                        op => (format!("diff-cell {op} k-{}", r.kind), format!("diff-cell {op} k-{}", r.kind)),
                    };
                    view! {
                        <div class=lcls><Segs segs=r.left/></div>
                        <div class=rcls><Segs segs=r.right/></div>
                    }
                }).collect_view()}
            </div>
        })}
    }
}

#[component]
fn Segs(segs: Vec<DiffSeg>) -> impl IntoView {
    segs.into_iter()
        .map(|s| match s.op.as_str() {
            "add" => view! { <ins>{s.text}</ins> }.into_any(),
            "del" => view! { <del>{s.text}</del> }.into_any(),
            _ => view! { <span>{s.text}</span> }.into_any(),
        })
        .collect_view()
}
