//! Inbox: every notification, filterable, with read state.

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

const FILTERS: [(&str, &str); 6] = [
    ("all", "All"),
    ("unread", "Unread"),
    ("mentions", "Mentions & replies"),
    ("assigned", "Assigned to me"),
    ("pages", "Page updates"),
    ("other", "Automations & security"),
];

fn matches(filter: &str, n: &Notification) -> bool {
    match filter {
        "unread" => !n.read,
        "mentions" => matches!(n.kind.as_str(), "mention" | "reply"),
        "assigned" => n.kind == "assignment",
        "pages" => matches!(n.kind.as_str(), "publish" | "comment" | "announcement" | "access"),
        "other" => matches!(n.kind.as_str(), "automation" | "security" | "welcome"),
        _ => true,
    }
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "mention" => "at",
        "reply" | "comment" => "message",
        "assignment" => "check",
        "publish" => "send",
        "automation" => "zap",
        "security" => "shield",
        "access" => "lock",
        "announcement" => "bell",
        _ => "bell",
    }
}

#[component]
pub fn Inbox() -> impl IntoView {
    let c = ctx();
    let list = RwSignal::new(None::<Vec<Notification>>);
    let filter = RwSignal::new("all".to_string());
    leptos::task::spawn_local(async move {
        match api::get::<Vec<Notification>>("/api/notifications").await {
            Ok(n) => list.set(Some(n)),
            Err(e) => c.err(e),
        }
    });
    let mark = move |id: Option<String>| {
        list.update(|l| {
            if let Some(l) = l {
                l.iter_mut().filter(|n| id.as_ref().is_none_or(|i| *i == n.id)).for_each(|n| n.read = true);
            }
        });
        c.unread.set(list.get_untracked().map(|l| l.iter().filter(|n| !n.read).count()).unwrap_or(0));
        let body = match id {
            Some(i) => serde_json::json!({ "id": i }),
            None => serde_json::json!({}),
        };
        leptos::task::spawn_local(async move {
            let _: Result<serde_json::Value, _> = api::post("/api/notifications/read", &body).await;
        });
    };
    view! {
        <div class="page-wrap">
            <div class="hero">
                <div>
                    <h1 class="hero-title">"Inbox"</h1>
                    <p class="muted">"Mentions, replies, follow-ups and updates to pages you follow."</p>
                </div>
                <div class="hero-actions">
                    <a class="btn ghost" href="#/settings"><Icon name="sliders"/>"Notification settings"</a>
                    <Show when=move || list.get().is_some_and(|l| l.iter().any(|n| !n.read))>
                        <button class="btn" on:click=move |_| mark(None)><Icon name="check"/>"Mark all as read"</button>
                    </Show>
                </div>
            </div>
            <div class="seg-tabs" role="tablist">
                {FILTERS.into_iter().map(|(k, l)| view! {
                    <button role="tab" aria-selected=move || (filter.get() == k).to_string() class:active=move || filter.get() == k on:click=move |_| filter.set(k.into())>
                        {l}
                        {move || {
                            let n = list.get().map(|l| l.iter().filter(|n| !n.read && matches(k, n)).count()).unwrap_or(0);
                            (n > 0 && k != "all").then(|| view! { <span class="count">{n}</span> })
                        }}
                    </button>
                }).collect_view()}
            </div>
            <div class="card list-card inbox-list">
                {move || match list.get() {
                    None => view! { <div class="skeleton"></div><div class="skeleton"></div> }.into_any(),
                    Some(l) => {
                        let f = filter.get();
                        let shown: Vec<Notification> = l.into_iter().filter(|n| matches(&f, n)).collect();
                        if shown.is_empty() {
                            return view! { <div class="empty">{if f == "unread" { "You're all caught up." } else { "Nothing here yet." }}</div> }.into_any();
                        }
                        shown.into_iter().map(|n| {
                            let (id, id2, unread) = (n.id.clone(), n.id.clone(), !n.read);
                            view! {
                                <div class="inbox-row" class:unread=unread>
                                    <span class="inbox-icon"><Icon name=kind_icon(&n.kind) size=15/></span>
                                    <a class="grow inbox-main" href=n.link.clone() on:click=move |_| if unread { mark(Some(id.clone())) }>
                                        <div class="inbox-title">{n.title.clone()}</div>
                                        {(!n.body.is_empty()).then(|| view! { <div class="muted sm clamp-2">{n.body.clone()}</div> })}
                                    </a>
                                    <span class="muted xs nowrap" title=fmt_date(n.created_at)>{ago(n.created_at)}</span>
                                    {unread.then(|| view! {
                                        <button class="icon-btn ghost sm" data-tip="Mark as read" aria-label="Mark as read" on:click=move |_| mark(Some(id2.clone()))><Icon name="check" size=14/></button>
                                    })}
                                </div>
                            }
                        }).collect_view().into_any()
                    }
                }}
            </div>
        </div>
    }
}
