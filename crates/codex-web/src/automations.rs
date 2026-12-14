//! Automation rules: write them in plain language or build them from triggers, conditions
//! and actions. Scheduled sweeps process at most 1,500 items per run.

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;

pub const TRIGGERS: [(&str, &str); 7] = [
    ("page_created", "When a page is created"),
    ("page_updated", "When a page is updated"),
    ("page_published", "When a page is published"),
    ("comment_added", "When a comment is added"),
    ("label_added", "When a label is added"),
    ("row_created", "When a database row is created"),
    ("schedule", "On a schedule (hourly sweep)"),
];
pub const CONDITIONS: [(&str, &str); 7] = [
    ("space", "Space is"),
    ("label", "Has label"),
    ("title_contains", "Title contains"),
    ("kind", "Type is"),
    ("status", "Status is"),
    ("stale_days", "Not updated for N days"),
    ("text_contains", "Comment/label text contains"),
];
pub const ACTIONS: [(&str, &str); 7] = [
    ("notify", "Notify someone"),
    ("add_label", "Add label"),
    ("remove_label", "Remove label"),
    ("archive", "Archive page"),
    ("publish", "Publish page"),
    ("move", "Move to space (key)"),
    ("webhook", "Send webhook (URL)"),
];

/// A rule's action as a short sentence ("Notify the author", "Add label #roadmap").
fn describe_action(kind: &str, value: &str) -> String {
    let v = value.trim();
    match kind {
        "notify" => match v {
            "" | "author" | "owner" => "Notify the author".into(),
            "admins" => "Notify admins".into(),
            "watchers" => "Notify people who starred the page".into(),
            h => format!("Notify @{}", h.trim_start_matches('@')),
        },
        "add_label" => format!("Add label #{v}"),
        "remove_label" => format!("Remove label #{v}"),
        "archive" => "Archive the page".into(),
        "publish" => "Publish the page".into(),
        "move" => format!("Move to space {v}"),
        "webhook" => format!("Send a webhook to {}", v.split('/').nth(2).unwrap_or(v)),
        other => format!("{} {v}", label_of(&ACTIONS, other)),
    }
}

fn describe_condition(field: &str, value: &str) -> String {
    let v = value.trim();
    match field {
        "space" => format!("in space {v}"),
        "label" => format!("labeled #{v}"),
        "title_contains" => format!("title contains “{v}”"),
        "kind" => format!("is a {}", kind_label(v).to_lowercase()),
        "status" => format!("status is {v}"),
        "stale_days" => format!("not updated for {v} days"),
        "text_contains" => format!("text contains “{v}”"),
        other => format!("{} {v}", label_of(&CONDITIONS, other)),
    }
}

fn label_of(list: &[(&str, &str)], k: &str) -> String {
    list.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_else(|| k.to_string())
}

#[component]
pub fn Automations() -> impl IntoView {
    let c = ctx();
    let rules = RwSignal::new(None::<Vec<Rule>>);
    let runs = RwSignal::new(Vec::<RuleRun>::new());
    let text = RwSignal::new(String::new());
    let draft = RwSignal::new(None::<Rule>);
    let rev = RwSignal::new(0u32);
    Effect::new(move |_| {
        rev.track();
        leptos::task::spawn_local(async move {
            match api::get::<Vec<Rule>>("/api/rules").await {
                Ok(r) => rules.set(Some(r)),
                Err(e) => ctx().err(e),
            }
            runs.set(api::get("/api/rules/runs").await.unwrap_or_default());
        });
    });
    let parse = move |_| {
        let t = text.get_untracked();
        if t.trim().is_empty() {
            return;
        }
        spawn(async move {
            let r: Rule = api::post("/api/rules/parse", &json!({ "text": t })).await?;
            draft.set(Some(r));
            Ok(())
        });
    };
    let blank = move |_| draft.set(Some(Rule { enabled: true, trigger: "page_created".into(), name: "New rule".into(), ..Default::default() }));
    view! {
        <div class="page-wrap wide">
            <div class="row gap">
                <h1 class="grow">"Automations"</h1>
                <button class="btn" on:click=blank><Icon name="plus"/>"Build a rule"</button>
            </div>
            <div class="card ai-rule">
                <div class="row gap"><Icon name="wand"/><b>"Describe a rule in plain language"</b></div>
                <div class="row gap">
                    <input class="input grow" placeholder="e.g. Archive pages in ENG not updated for 180 days and notify admins"
                        prop:value=move || text.get() on:input=move |ev| text.set(event_target_value(&ev))
                        on:keydown=move |ev| { if ev.key() == "Enter" { parse(()); } }/>
                    <button class="btn primary" on:click=move |_| parse(())><Icon name="sparkles"/>"Create"</button>
                </div>
                <div class="row gap wrap">
                    {["Notify admins when a page labeled “security” is published", "When a comment mentions “urgent”, notify the author", "Every day, archive pages not updated for 365 days", "When a page is created in PROD, add label “roadmap”"].into_iter().map(|s| view! {
                        <button class="suggestion sm" on:click=move |_| text.set(s.into())>{s}</button>
                    }).collect_view()}
                </div>
            </div>
            {move || draft.get().map(|r| view! { <RuleEditor rule=r on_close=Callback::new(move |_| draft.set(None)) on_saved=Callback::new(move |_| { draft.set(None); rev.update(|x| *x += 1); })/> })}
            <div class="rules">
                {move || match rules.get() {
                    None => view! { <Skeleton kind="list" rows=3/> }.into_any(),
                    Some(r) if r.is_empty() => view! { <div class="empty">"No rules yet."</div> }.into_any(),
                    Some(r) => r.into_iter().map(|rule| {
                        let r2 = rule.clone();
                        let id = rule.id.clone();
                        let id2 = rule.id.clone();
                        let toggled = Rule { enabled: !rule.enabled, ..rule.clone() };
                        view! {
                            <div class="rule-card" class:disabled=!rule.enabled>
                                <div class="row gap">
                                    <label class="switch"><input type="checkbox" prop:checked=rule.enabled on:change=move |_| {
                                        let t = toggled.clone();
                                        spawn(async move { let _: Rule = api::put(&format!("/api/rules/{}", t.id), &t).await?; rev.update(|x| *x += 1); Ok(()) });
                                    }/><span></span></label>
                                    <b class="grow">{rule.name.clone()}</b>
                                    <span class="muted xs">{match rule.run_count { 0 => "Hasn't run yet".to_string(), 1 => format!("Ran once · {}", ago(rule.last_run)), n => format!("Ran {n} times · last {}", ago(rule.last_run)) }}</span>
                                    <button class="btn xs" on:click=move |_| {
                                        let id = id.clone();
                                        spawn(async move { let r: serde_json::Value = api::post(&format!("/api/rules/{id}/run"), &json!({})).await?; ctx().ok(format!("Rule ran: {} item(s) affected", r["affected"].as_i64().unwrap_or(0))); rev.update(|x| *x += 1); Ok(()) });
                                    }><Icon name="play" size=12/>"Run now"</button>
                                    <button class="btn xs ghost" on:click=move |_| draft.set(Some(r2.clone()))><Icon name="edit" size=12/>"Edit"</button>
                                    <button class="icon-btn danger" on:click=move |_| {
                                        if !confirm("Delete this rule?") { return; }
                                        let id = id2.clone();
                                        spawn(async move { let _: serde_json::Value = api::del(&format!("/api/rules/{id}")).await?; rev.update(|x| *x += 1); Ok(()) });
                                    }><Icon name="trash" size=14/></button>
                                </div>
                                <div class="rule-flow">
                                    <span class="rule-step trigger"><Icon name="zap" size=12/>{label_of(&TRIGGERS, &rule.trigger)}</span>
                                    {rule.conditions.iter().map(|c| view! { <span class="rule-step cond">{describe_condition(&c.field, &c.value)}</span> }).collect_view()}
                                    {rule.actions.iter().map(|a| view! { <span class="rule-step act">{format!("→ {}", describe_action(&a.kind, &a.value))}</span> }).collect_view()}
                                </div>
                                {(!rule.source_text.is_empty()).then(|| view! { <div class="muted xs">"“"{rule.source_text.clone()}"”"</div> })}
                            </div>
                        }
                    }).collect_view().into_any(),
                }}
            </div>
            <h3>"Recent runs"</h3>
            <table class="data-table">
                <thead><tr><th>"When"</th><th>"Rule"</th><th class="num">"Affected"</th><th>"Status"</th><th>"Detail"</th></tr></thead>
                <tbody>
                    {move || runs.get().is_empty().then(|| view! {
                        <tr><td colspan="5" class="muted empty-row">"No runs yet. Runs appear here when a rule's trigger fires, or when you use Run now."</td></tr>
                    })}
                    {move || runs.get().into_iter().map(|r| view! {
                        <tr>
                            <td class="nowrap">{ago(r.at)}</td>
                            <td>{r.rule_name.clone()}</td>
                            <td class="num">{r.affected}</td>
                            <td><span class=format!("chip xs {}", if r.status == "ok" { "ok" } else { "warn" })>{r.status.clone()}</span></td>
                            <td class="muted xs">{r.detail.clone()}</td>
                        </tr>
                    }).collect_view()}
                </tbody>
            </table>
            <p class="muted xs">{format!("Scheduled rules sweep hourly; each run processes at most {} items.", MAX_BATCH)}</p>
            {move || { let _ = c; }}
        </div>
    }
}

#[component]
fn RuleEditor(rule: Rule, on_close: Callback<()>, on_saved: Callback<()>) -> impl IntoView {
    let r = RwSignal::new(rule);
    let save = move |_| {
        let rule = r.get_untracked();
        spawn(async move {
            if rule.id.is_empty() {
                let _: Rule = api::post("/api/rules", &rule).await?;
            } else {
                let _: Rule = api::put(&format!("/api/rules/{}", rule.id), &rule).await?;
            }
            ctx().ok("Rule saved");
            on_saved.run(());
            Ok(())
        });
    };
    view! {
        <div class="card rule-editor">
            <div class="row gap"><input class="input grow title" prop:value=move || r.get().name on:input=move |ev| r.update(|x| x.name = event_target_value(&ev))/></div>
            <label class="field">"Trigger"
                <select class="input" on:change=move |ev| r.update(|x| x.trigger = event_target_value(&ev))>
                    {TRIGGERS.iter().map(|(k, l)| view! { <option value=*k selected=move || r.get().trigger == *k>{*l}</option> }).collect_view()}
                </select>
            </label>
            <div class="label-sm">"Conditions (all must match)"</div>
            {move || r.get().conditions.into_iter().enumerate().map(|(i, c)| view! {
                <div class="row gap">
                    <select class="input sm" on:change=move |ev| r.update(|x| x.conditions[i].field = event_target_value(&ev))>
                        {CONDITIONS.iter().map(|(k, l)| view! { <option value=*k selected=c.field == *k>{*l}</option> }).collect_view()}
                    </select>
                    <input class="input sm grow" prop:value=c.value.clone() on:change=move |ev| r.update(|x| x.conditions[i].value = event_target_value(&ev))/>
                    <button class="icon-btn" on:click=move |_| r.update(|x| { x.conditions.remove(i); })><Icon name="x" size=14/></button>
                </div>
            }).collect_view()}
            <button class="link-btn xs" on:click=move |_| r.update(|x| x.conditions.push(RuleCondition { field: "label".into(), value: String::new() }))>"+ Add condition"</button>
            <div class="label-sm">"Actions"</div>
            {move || r.get().actions.into_iter().enumerate().map(|(i, a)| view! {
                <div class="row gap">
                    <select class="input sm" on:change=move |ev| r.update(|x| x.actions[i].kind = event_target_value(&ev))>
                        {ACTIONS.iter().map(|(k, l)| view! { <option value=*k selected=a.kind == *k>{*l}</option> }).collect_view()}
                    </select>
                    <input class="input sm grow" prop:value=a.value.clone()
                        placeholder=match a.kind.as_str() { "notify" => "author, admins, watchers or @handle", "add_label" | "remove_label" => "label", "move" => "space key, e.g. ENG", "webhook" => "https://…", _ => "" }
                        on:change=move |ev| r.update(|x| x.actions[i].value = event_target_value(&ev))/>
                    <button class="icon-btn" on:click=move |_| r.update(|x| { x.actions.remove(i); })><Icon name="x" size=14/></button>
                </div>
            }).collect_view()}
            <button class="link-btn xs" on:click=move |_| r.update(|x| x.actions.push(RuleAction { kind: "notify".into(), value: "author".into() }))>"+ Add action"</button>
            <div class="row gap end">
                <button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button>
                <button class="btn primary" on:click=save>"Save rule"</button>
            </div>
        </div>
    }
}
