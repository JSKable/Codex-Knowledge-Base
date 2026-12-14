//! Unified comments: inline (anchored to a block + quote) and page-level, threaded, with
//! filters, @mentions, reactions, attachments and assignable follow-ups.

use crate::{api, blocks_view::scroll_to_block, icons::Icon, realtime::Room, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen::JsCast;

const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "🎉", "😂", "👀", "✅"];
/// The full reaction picker, after the quick row.
const MORE_REACTIONS: [&str; 24] = [
    "🙏", "🔥", "💯", "🚀", "👏", "🙌", "🤔", "😮", "😢", "😅", "🤝", "💡",
    "⚠️", "❌", "⭐", "📌", "🐛", "🛠️", "📈", "🧪", "☕", "🎯", "👋", "💬",
];

#[component]
pub fn CommentsPanel(
    page_id: String,
    can_comment: bool,
    #[prop(default = None)] focus: Option<String>,
    rev: RwSignal<u32>,
    pending: RwSignal<Option<(String, String)>>,
    room: Room,
    on_close: Callback<()>,
) -> impl IntoView {
    let c = ctx();
    let pid = StoredValue::new(page_id);
    let list = RwSignal::new(None::<Vec<Comment>>);
    let filter = RwSignal::new("open".to_string());
    let focus = RwSignal::new(focus);
    Effect::new(move |_| {
        rev.track();
        let id = pid.get_value();
        leptos::task::spawn_local(async move {
            if let Ok(v) = api::get::<Vec<Comment>>(&format!("/api/pages/{id}/comments")).await {
                list.set(Some(v));
            }
        });
    });
    // after a change: refresh ourselves and tell everyone else in the room
    let changed = Callback::new(move |_: ()| {
        // the page refreshes its highlights from `rev` (the server doesn't echo our own changes)
        rev.update(|r| *r += 1);
        room.live.send(&WsMsg::CommentsChanged { from: String::new() });
    });
    Effect::new(move |_| {
        if let Some(f) = focus.get() {
            if list.with(|l| l.is_some()) {
                request_animation_frame(move || {
                    if let Some(el) = document().get_element_by_id(&format!("c-{f}")) {
                        el.scroll_into_view();
                    }
                });
            }
        }
    });
    let me = c.me().id;
    let me2 = me.clone();
    let visible = Memo::new(move |_| {
        let all = list.get().unwrap_or_default();
        let f = filter.get();
        let tops: Vec<Comment> = all
            .iter()
            .filter(|cm| cm.parent_id.is_none())
            .filter(|cm| match f.as_str() {
                "open" => !cm.resolved,
                "resolved" => cm.resolved,
                "mine" => cm.author_id == me2 || all.iter().any(|r| r.parent_id.as_deref() == Some(&cm.id) && r.author_id == me2),
                "assigned" => cm.assignee_id.as_deref() == Some(me2.as_str()) && !cm.done,
                "inline" => cm.block_id.is_some(),
                "page" => cm.block_id.is_none(),
                _ => true,
            })
            .cloned()
            .collect();
        tops.into_iter()
            .map(|t| {
                let replies: Vec<Comment> = all.iter().filter(|r| r.parent_id.as_deref() == Some(&t.id)).cloned().collect();
                (t, replies)
            })
            .collect::<Vec<_>>()
    });
    let counts = Memo::new(move |_| {
        let all = list.get().unwrap_or_default();
        let open = all.iter().filter(|c| c.parent_id.is_none() && !c.resolved).count();
        let resolved = all.iter().filter(|c| c.parent_id.is_none() && c.resolved).count();
        (open, resolved)
    });
    let _ = me;
    view! {
        <div class="panel-head">
            <h3>"Comments"</h3>
            <div class="grow"></div>
            // One compact filter instead of a row of chips, so the comment box comes first.
            <select class="input sm comment-filter" aria-label="Show comments" prop:value=move || filter.get() on:change=move |ev| filter.set(event_target_value(&ev))>
                {move || {
                    let (open, resolved) = counts.get();
                    [("open", format!("Open ({open})")), ("resolved", format!("Resolved ({resolved})")), ("all", "All".to_string()), ("mine", "Involving me".to_string()),
                     ("assigned", "Assigned to me".to_string()), ("inline", "On text".to_string()), ("page", "On the page".to_string())]
                        .into_iter()
                        .map(|(k, l)| view! { <option value=k selected=move || filter.get() == k>{l}</option> })
                        .collect_view()
                }}
            </select>
            <button class="icon-btn" aria-label="Close comments" on:click=move |_| on_close.run(())><Icon name="x"/></button>
        </div>
        {can_comment.then(|| view! {
            {move || pending.get().map(|(block, quote)| view! {
                <div class="comment-compose inline">
                    <blockquote class="quote">{quote.clone()}</blockquote>
                    <Composer page_id=pid.get_value() parent=None block=Some(block.clone()) quote=quote.clone() autofocus=true
                        on_done=Callback::new(move |_| { pending.set(None); filter.set("open".into()); changed.run(()); })
                        on_cancel=Some(Callback::new(move |_| pending.set(None)))/>
                </div>
            })}
            <Show when=move || pending.get().is_none()>
                <div class="comment-compose">
                    <Composer page_id=pid.get_value() parent=None block=None quote=String::new() autofocus=false on_done=changed on_cancel=None/>
                </div>
            </Show>
        })}
        <div class="comment-list">
            {move || match list.get() {
                None => view! { <Skeleton kind="list" rows=3/> }.into_any(),
                Some(_) if visible.get().is_empty() => view! {
                    <div class="empty sm">{move || match filter.get().as_str() {
                        "open" if counts.get().1 > 0 => "No open comments. Resolved ones are under “Resolved”.",
                        "open" => "No comments yet. Start the conversation above, or select text in the page to comment on it.",
                        _ => "No comments match this filter.",
                    }}</div>
                }.into_any(),
                Some(_) => visible.get().into_iter().map(|(t, replies)| view! {
                    <Thread top=t replies=replies page_id=pid.get_value() can_comment=can_comment focus=focus changed=changed/>
                }).collect_view().into_any(),
            }}
        </div>
    }
}

#[component]
fn Thread(top: Comment, replies: Vec<Comment>, page_id: String, can_comment: bool, focus: RwSignal<Option<String>>, changed: Callback<()>) -> impl IntoView {
    let replying = RwSignal::new(false);
    let tid = top.id.clone();
    let resolved = top.resolved;
    let set_resolved = {
        let id = top.id.clone();
        move |value: bool| {
            let id = id.clone();
            spawn(async move {
                let _: Comment = api::put(&format!("/api/comments/{id}"), &json!({ "resolved": value })).await?;
                changed.run(());
                if value {
                    // a few seconds to take it back
                    ctx().toast_action("ok", "Thread resolved", "Undo", Callback::new(move |_| {
                        let id = id.clone();
                        spawn(async move {
                            let _: Comment = api::put(&format!("/api/comments/{id}"), &json!({ "resolved": false })).await?;
                            changed.run(());
                            Ok(())
                        });
                    }));
                }
                Ok(())
            });
        }
    };
    let toggle_resolve = { let f = set_resolved.clone(); move |_| f(!resolved) };
    let block = top.block_id.clone();
    view! {
        <div class="thread" class:resolved=resolved class:focused=move || focus.get().as_deref() == Some(tid.as_str())>
            {(!top.quote.is_empty()).then(|| {
                let b = block.clone();
                view! { <blockquote class="quote clickable" title="Jump to text" on:click=move |_| { if let Some(b) = &b { scroll_to_block(b); } }>{top.quote.clone()}</blockquote> }
            })}
            {(resolved && !top.resolved_by_name.is_empty()).then(|| view! {
                <div class="resolved-by muted xs"><Icon name="check" size=12/>{format!(" Resolved by {} · {}", top.resolved_by_name, ago(top.resolved_at))}</div>
            })}
            <CommentItem cm=top.clone() can_comment=can_comment changed=changed/>
            {replies.into_iter().map(|r| view! { <div class="reply"><CommentItem cm=r can_comment=can_comment changed=changed/></div> }).collect_view()}
            {can_comment.then(|| view! {
                <div class="thread-actions">
                    <Show when=move || !replying.get()>
                        <button class="link-btn" on:click=move |_| replying.set(true)>"Reply"</button>
                    </Show>
                    <button class="link-btn" on:click=toggle_resolve.clone()>{if resolved { "Reopen" } else { "Resolve" }}</button>
                </div>
                <Show when=move || replying.get()>
                    <div class="reply">
                        <Composer page_id=page_id.clone() parent=Some(top.id.clone()) block=None quote=String::new() autofocus=true
                            on_done=Callback::new(move |_| { replying.set(false); changed.run(()); })
                            on_cancel=Some(Callback::new(move |_| replying.set(false)))/>
                    </div>
                </Show>
            })}
        </div>
    }
}

#[component]
fn CommentItem(cm: Comment, can_comment: bool, changed: Callback<()>) -> impl IntoView {
    let c = ctx();
    let me = c.me();
    let mine = cm.author_id == me.id;
    let can_mod = mine || me.is_admin();
    let id = StoredValue::new(cm.id.clone());
    let editing = RwSignal::new(false);
    let body = RwSignal::new(cm.body.clone());
    let picker = RwSignal::new(false);
    let react = move |emoji: String| {
        picker.set(false);
        let id = id.get_value();
        spawn(async move {
            let _: serde_json::Value = api::post(&format!("/api/comments/{id}/react"), &json!({ "emoji": emoji })).await?;
            changed.run(());
            Ok(())
        });
    };
    let save = move |_| {
        let id = id.get_value();
        let b = body.get_untracked();
        spawn(async move {
            let _: Comment = api::put(&format!("/api/comments/{id}"), &json!({ "body": b })).await?;
            editing.set(false);
            changed.run(());
            Ok(())
        });
    };
    let remove = move |_| {
        if !confirm("Delete this comment?") {
            return;
        }
        let id = id.get_value();
        spawn(async move {
            let _: serde_json::Value = api::del(&format!("/api/comments/{id}")).await?;
            changed.run(());
            Ok(())
        });
    };
    let toggle_done = {
        let done = cm.done;
        move |_| {
            let id = id.get_value();
            spawn(async move {
                let _: Comment = api::put(&format!("/api/comments/{id}"), &json!({ "done": !done })).await?;
                changed.run(());
                Ok(())
            });
        }
    };
    let assign = move |_| {
        let users = ctx().users.get_untracked();
        let list = users.iter().map(|u| format!("@{}", u.handle)).collect::<Vec<_>>().join(" ");
        let Some(h) = prompt(&format!("Assign follow-up to (handle, blank to clear): {list}"), "") else { return };
        let h = h.trim().trim_start_matches('@').to_lowercase();
        let assignee = if h.is_empty() { None } else { users.iter().find(|u| u.handle.to_lowercase() == h).map(|u| u.id.clone()) };
        if !h.is_empty() && assignee.is_none() {
            ctx().err("No user with that handle");
            return;
        }
        let due = if assignee.is_some() { prompt("Due date (YYYY-MM-DD, optional)", "").filter(|s| !s.trim().is_empty()) } else { None };
        let id = id.get_value();
        spawn(async move {
            let _: Comment = api::put(&format!("/api/comments/{id}"), &json!({ "assignee_id": assignee, "due": due })).await?;
            changed.run(());
            Ok(())
        });
    };
    let html = render_body(&cm.body);
    view! {
        <div class="comment" id=format!("c-{}", cm.id)>
            <div class="comment-head">
                <Avatar name=cm.author_name.clone() color=cm.author_color.clone() size=24/>
                <b>{cm.author_name.clone()}</b>
                <span class="muted xs" title=fmt_date(cm.created_at)>{ago(cm.created_at)}</span>
                <div class="grow"></div>
                {can_mod.then(|| view! {
                    {mine.then(|| view! { <button class="icon-btn xs" title="Edit" on:click=move |_| editing.set(true)><Icon name="edit" size=12/></button> })}
                    <button class="icon-btn xs" title="Delete" on:click=remove><Icon name="trash" size=12/></button>
                })}
            </div>
            {move || if editing.get() {
                view! {
                    <textarea class="input" rows="3" prop:value=move || body.get() on:input=move |ev| body.set(event_target_value(&ev))></textarea>
                    <div class="row gap end"><button class="btn ghost xs" on:click=move |_| editing.set(false)>"Cancel"</button><button class="btn primary xs" on:click=save>"Save"</button></div>
                }.into_any()
            } else {
                view! { <div class="comment-body" inner_html=html.clone()></div> }.into_any()
            }}
            {(!cm.attachments.is_empty()).then(|| view! {
                <div class="attachments">
                    {cm.attachments.iter().map(|a| {
                        let src = api::media_url(&a.media_id);
                        if a.mime.starts_with("image/") {
                            let src2 = src.clone();
                            view! { <a href=src2 target="_blank"><img class="att-img" src=src alt=a.name.clone()/></a> }.into_any()
                        } else {
                            view! { <a class="att-file" href=src target="_blank"><Icon name="paperclip" size=12/>{a.name.clone()}</a> }.into_any()
                        }
                    }).collect_view()}
                </div>
            })}
            {cm.assignee_name.clone().map(|n| view! {
                <div class="followup" class:done=cm.done>
                    <input type="checkbox" prop:checked=cm.done on:change=toggle_done/>
                    <span>"Follow-up for "<b>{n}</b>{cm.due.clone().map(|d| format!(" · due {d}"))}</span>
                </div>
            })}
            <div class="reactions">
                {cm.reactions.iter().map(|r| {
                    let e = r.emoji.clone();
                    view! { <button class="reaction" class:mine=r.mine title=r.names.join(", ") disabled=!can_comment on:click=move |_| react(e.clone())>{r.emoji.clone()}" "{r.count}</button> }
                }).collect_view()}
                {can_comment.then(|| view! {
                    <div class="menu-wrap">
                        <button class="reaction add" title="Add reaction" on:click=move |_| picker.update(|p| *p = !*p)><Icon name="smile" size=12/></button>
                        <Show when=move || picker.get()>
                            <div class="emoji-picker">
                                {QUICK_REACTIONS.iter().map(|e| view! { <button aria-label=format!("React {e}") on:click=move |_| react(e.to_string())>{*e}</button> }).collect_view()}
                                <div class="emoji-more">
                                    {MORE_REACTIONS.iter().map(|e| view! { <button aria-label=format!("React {e}") on:click=move |_| react(e.to_string())>{*e}</button> }).collect_view()}
                                </div>
                            </div>
                        </Show>
                    </div>
                    <button class="link-btn xs" on:click=assign>{if cm.assignee_id.is_some() { "Reassign" } else { "Assign follow-up" }}</button>
                })}
            </div>
        </div>
    }
}

/// Escape, then linkify @mentions and URLs, keep line breaks.
fn render_body(body: &str) -> String {
    let esc = text::escape_html(body);
    let mut out = String::new();
    for (li, line) in esc.lines().enumerate() {
        if li > 0 {
            out.push_str("<br>");
        }
        for (wi, w) in line.split(' ').enumerate() {
            if wi > 0 {
                out.push(' ');
            }
            if w.starts_with('@') && w.len() > 1 {
                out.push_str(&format!("<span class=\"mention\">{w}</span>"));
            } else if w.starts_with("https://") || w.starts_with("http://") {
                out.push_str(&format!("<a href=\"{w}\" target=\"_blank\" rel=\"noopener\">{w}</a>"));
            } else {
                out.push_str(w);
            }
        }
    }
    out
}

#[component]
fn Composer(page_id: String, parent: Option<String>, block: Option<String>, quote: String, autofocus: bool, on_done: Callback<()>, on_cancel: Option<Callback<()>>) -> impl IntoView {
    let c = ctx();
    let body = RwSignal::new(String::new());
    let atts = RwSignal::new(Vec::<Attachment>::new());
    let busy = RwSignal::new(false);
    let mention = RwSignal::new(None::<String>);
    let ta = NodeRef::<leptos::html::Textarea>::new();
    let assignee = RwSignal::new(String::new());
    let due = RwSignal::new(String::new());
    let followup = RwSignal::new(false);
    if autofocus {
        Effect::new(move |_| {
            if let Some(t) = ta.get() {
                let _ = t.focus();
            }
        });
    }
    let (pid, parent, block, quote) = (StoredValue::new(page_id), StoredValue::new(parent), StoredValue::new(block), StoredValue::new(quote));
    let submit = move || {
        let b = body.get_untracked();
        if b.trim().is_empty() && atts.get_untracked().is_empty() {
            return;
        }
        busy.set(true);
        let n = NewComment {
            parent_id: parent.get_value(),
            block_id: block.get_value(),
            quote: quote.get_value(),
            body: b,
            attachments: atts.get_untracked(),
            assignee_id: Some(assignee.get_untracked()).filter(|s| !s.is_empty() && followup.get_untracked()),
            due: Some(due.get_untracked()).filter(|s| !s.is_empty() && followup.get_untracked()),
        };
        let id = pid.get_value();
        spawn(async move {
            let r = api::post::<_, Comment>(&format!("/api/pages/{id}/comments"), &n).await;
            busy.set(false);
            r?;
            body.set(String::new());
            atts.set(vec![]);
            followup.set(false);
            on_done.run(());
            Ok(())
        });
    };
    let on_input = move |ev: leptos::ev::Event| {
        let v = event_target_value(&ev);
        // @mention autocomplete on the word under the caret
        let last = v.rsplit(|ch: char| ch.is_whitespace()).next().unwrap_or("");
        mention.set(last.strip_prefix('@').map(|s| s.to_lowercase()));
        body.set(v);
    };
    let pick_mention = move |handle: String| {
        body.update(|b| {
            if let Some(i) = b.rfind('@') {
                b.truncate(i);
                b.push_str(&format!("@{handle} "));
            }
        });
        mention.set(None);
        if let Some(t) = ta.get_untracked() {
            let _ = t.focus();
        }
    };
    let attach = move |_| {
        let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
        input.set_type("file");
        let inp = input.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            let Some(f) = inp.files().and_then(|l| l.get(0)) else { return };
            spawn(async move {
                let m = api::upload(&f, &f.name(), &f.type_(), None).await?;
                atts.update(|a| a.push(Attachment { media_id: m.id, name: m.name, mime: m.mime }));
                Ok(())
            });
        });
        input.set_onchange(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
        input.click();
    };
    view! {
        <div class="composer">
            <textarea node_ref=ta class="input" rows="2" placeholder=if parent.get_value().is_some() { "Reply… (@ to mention)" } else { "Add a comment… (@ to mention, ⌘↵ to send)" }
                prop:value=move || body.get() on:input=on_input
                on:keydown=move |ev| { if ev.key() == "Enter" && (ev.meta_key() || ev.ctrl_key()) { ev.prevent_default(); submit(); } }></textarea>
            {move || mention.get().map(|q| {
                let users: Vec<User> = c.users.get().into_iter().filter(|u| u.handle.to_lowercase().starts_with(&q) || u.name.to_lowercase().contains(&q)).take(5).collect();
                (!users.is_empty()).then(|| view! {
                    <div class="mention-pop">
                        {users.into_iter().map(|u| { let h = u.handle.clone(); view! {
                            <button class="menu-item" on:mousedown=move |ev| { ev.prevent_default(); pick_mention(h.clone()); }>
                                <Avatar name=u.name.clone() color=u.color.clone() size=20/>{u.name.clone()}<span class="muted xs">"@"{u.handle.clone()}</span>
                            </button>
                        } }).collect_view()}
                    </div>
                })
            })}
            {move || (!atts.get().is_empty()).then(|| view! {
                <div class="attachments">{atts.get().into_iter().map(|a| view! { <span class="att-file"><Icon name="paperclip" size=12/>{a.name}</span> }).collect_view()}</div>
            })}
            <Show when=move || followup.get()>
                <div class="row gap followup-row">
                    <select class="input sm" on:change=move |ev| assignee.set(event_target_value(&ev))>
                        <option value="">"Assign to…"</option>
                        {move || c.users.get().into_iter().map(|u| view! { <option value=u.id.clone()>{u.name.clone()}</option> }).collect_view()}
                    </select>
                    <input class="input sm" type="date" on:change=move |ev| due.set(event_target_value(&ev))/>
                </div>
            </Show>
            <div class="row gap">
                <button class="icon-btn" title="Attach file" on:click=attach><Icon name="paperclip" size=14/></button>
                {parent.get_value().is_none().then(|| view! { <button class="icon-btn" class:active=move || followup.get() title="Make this an assignable follow-up" on:click=move |_| followup.update(|f| *f = !*f)><Icon name="check" size=14/></button> })}
                <div class="grow"></div>
                {on_cancel.map(|cb| view! { <button class="btn ghost xs" on:click=move |_| cb.run(())>"Cancel"</button> })}
                <button class="btn primary xs" disabled=move || busy.get() || (body.get().trim().is_empty() && atts.get().is_empty()) on:click=move |_| submit()><Icon name="send" size=12/>"Send"</button>
            </div>
        </div>
    }
}
