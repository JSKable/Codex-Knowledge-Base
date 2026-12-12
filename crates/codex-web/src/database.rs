//! Relational databases: table, cards and kanban views over typed properties, with
//! bidirectional relations, AI summary columns, property-level restrictions and live sync.

use crate::{api, icons::Icon, realtime::Room, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::{json, Value};

pub const PROP_KINDS: [(&str, &str); 10] = [
    ("text", "Text"),
    ("number", "Number"),
    ("select", "Select"),
    ("multi", "Multi-select"),
    ("checkbox", "Checkbox"),
    ("date", "Date"),
    ("person", "Person"),
    ("url", "URL"),
    ("relation", "Relation"),
    ("ai_summary", "AI summary"),
];

const OPTION_COLORS: [&str; 8] = ["gray", "blue", "green", "yellow", "red", "purple", "pink", "teal"];

fn prop_icon(kind: &str) -> &'static str {
    match kind {
        "title" => "Aa",
        "text" => "≡",
        "number" => "#",
        "select" => "◉",
        "multi" => "☰",
        "checkbox" => "☑",
        "date" => "📅",
        "person" => "👤",
        "url" => "🔗",
        "relation" => "↗",
        "ai_summary" => "✨",
        _ => "•",
    }
}

fn option_color(p: &DbProp, name: &str) -> String {
    p.options["options"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["name"].as_str() == Some(name)))
        .and_then(|o| o["color"].as_str())
        .unwrap_or("gray")
        .to_string()
}

fn options_of(p: &DbProp) -> Vec<String> {
    p.options["options"].as_array().map(|a| a.iter().filter_map(|o| o["name"].as_str().map(String::from)).collect()).unwrap_or_default()
}

fn title_of(data: &DbData, row: &DbRow) -> String {
    data.props
        .iter()
        .find(|p| p.kind == "title")
        .and_then(|p| row.values.get(&p.id))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .to_string()
}

fn sort_key(v: Option<&Value>) -> (u8, f64, String) {
    match v {
        None | Some(Value::Null) => (1, 0.0, String::new()),
        Some(Value::Number(n)) => (0, n.as_f64().unwrap_or(0.0), String::new()),
        Some(Value::Bool(b)) => (0, if *b { 1.0 } else { 0.0 }, String::new()),
        Some(Value::String(s)) => (0, 0.0, s.to_lowercase()),
        Some(other) => (0, 0.0, other.to_string()),
    }
}

#[derive(Clone, Copy)]
struct DbCtx {
    id: StoredValue<String>,
    data: RwSignal<DbData>,
    can_edit: bool,
    reload: RwSignal<u32>,
    open_row: RwSignal<Option<String>>,
}

impl DbCtx {
    fn set_value(&self, rid: &str, pid: &str, v: Value) {
        // optimistic
        self.data.update(|d| {
            if let Some(r) = d.rows.iter_mut().find(|r| r.id == rid) {
                r.values.insert(pid.to_string(), v.clone());
            }
        });
        let (id, rid, pid) = (self.id.get_value(), rid.to_string(), pid.to_string());
        let reload = self.reload;
        spawn(async move {
            let mut vals = serde_json::Map::new();
            vals.insert(pid, v);
            let _: DbRow = api::put(&format!("/api/db/{id}/rows/{rid}"), &json!({ "values": vals })).await?;
            reload.update(|r| *r += 1);
            Ok(())
        });
    }

    fn add_row(&self, preset: serde_json::Map<String, Value>, open: bool) {
        let id = self.id.get_value();
        let me = *self;
        spawn(async move {
            let r: DbRow = api::post(&format!("/api/db/{id}/rows"), &json!({ "values": preset })).await?;
            me.data.update(|d| d.rows.push(r.clone()));
            if open {
                me.open_row.set(Some(r.id));
            }
            Ok(())
        });
    }

    fn delete_row(&self, rid: &str) {
        let (id, rid) = (self.id.get_value(), rid.to_string());
        self.data.update(|d| d.rows.retain(|r| r.id != rid));
        let reload = self.reload;
        spawn(async move {
            let _: Value = api::del(&format!("/api/db/{id}/rows/{rid}")).await?;
            reload.update(|r| *r += 1);
            Ok(())
        });
    }
}

#[component]
pub fn DatabaseView(page: PageFull, room: Room, #[prop(default = None)] open_row: Option<String>) -> impl IntoView {
    let c = ctx();
    let id = page.meta.id.clone();
    let db = DbCtx { id: StoredValue::new(id.clone()), data: RwSignal::new(DbData::default()), can_edit: page.can_edit, reload: RwSignal::new(0), open_row: RwSignal::new(open_row) };
    let view_kind = RwSignal::new(String::new());
    let filter = RwSignal::new(String::new());
    let sort = RwSignal::new(None::<(String, bool)>);
    let group_by = RwSignal::new(String::new());
    let add_prop = RwSignal::new(false);
    let loaded = RwSignal::new(false);
    let seq = StoredValue::new(0u32);

    Effect::new(move |_| {
        db.reload.track();
        seq.update_value(|s| *s += 1);
        let my = seq.get_value();
        let id = db.id.get_value();
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(if loaded.get_untracked() { 120 } else { 0 }).await;
            if seq.get_value() != my {
                return;
            }
            match api::get::<DbData>(&format!("/api/db/{id}")).await {
                Ok(d) => {
                    if view_kind.get_untracked().is_empty() {
                        view_kind.set(if d.default_view.is_empty() { "table".into() } else { d.default_view.clone() });
                    }
                    if group_by.get_untracked().is_empty() {
                        let saved = d.props.iter().find(|p| p.id == d.default_group && matches!(p.kind.as_str(), "select" | "person"));
                        if let Some(p) = saved.or_else(|| d.props.iter().find(|p| p.kind == "select")) {
                            group_by.set(p.id.clone());
                        }
                    }
                    db.data.set(d);
                    loaded.set(true);
                }
                Err(e) => ctx().err(e),
            }
        });
    });
    room.subscribe(move |m| {
        if let WsMsg::DbChanged { .. } = m {
            db.reload.update(|r| *r += 1);
        }
    });

    let set_view = move |v: &'static str| {
        view_kind.set(v.into());
        if db.can_edit {
            let id = db.id.get_value();
            spawn(async move {
                let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ "view": v })).await?;
                Ok(())
            });
        }
    };

    let rows = Memo::new(move |_| {
        let d = db.data.get();
        let f = filter.get().to_lowercase();
        let mut rows: Vec<DbRow> = d
            .rows
            .iter()
            .filter(|r| {
                f.is_empty()
                    || r.values.values().any(|v| match v {
                        Value::String(s) => s.to_lowercase().contains(&f),
                        Value::Array(a) => a.iter().any(|x| x.as_str().map(|s| s.to_lowercase().contains(&f)).unwrap_or(false)),
                        other => other.to_string().to_lowercase().contains(&f),
                    })
            })
            .cloned()
            .collect();
        if let Some((pid, asc)) = sort.get() {
            rows.sort_by(|a, b| {
                let o = sort_key(a.values.get(&pid)).partial_cmp(&sort_key(b.values.get(&pid))).unwrap_or(std::cmp::Ordering::Equal);
                if asc {
                    o
                } else {
                    o.reverse()
                }
            });
        }
        rows
    });

    view! {
        <div class="db-wrap">
            <div class="db-toolbar">
                <div class="seg">
                    <button class:active=move || view_kind.get() == "table" on:click=move |_| set_view("table")><Icon name="table" size=14/>"Table"</button>
                    <button class:active=move || view_kind.get() == "board" on:click=move |_| set_view("board")><Icon name="kanban" size=14/>"Board"</button>
                    <button class:active=move || view_kind.get() == "cards" on:click=move |_| set_view("cards")><Icon name="cards" size=14/>"Cards"</button>
                </div>
                <div class="search-mini"><Icon name="search" size=14/><input placeholder="Filter rows…" prop:value=move || filter.get() on:input=move |ev| filter.set(event_target_value(&ev))/></div>
                <select class="input sm" title="Sort" on:change=move |ev| {
                    let v = event_target_value(&ev);
                    sort.set(if v.is_empty() { None } else { let (p, d) = v.split_once(':').unwrap_or((&v, "asc")); Some((p.to_string(), d == "asc")) });
                }>
                    <option value="">"Sort: manual"</option>
                    {move || db.data.get().props.into_iter().filter(|p| p.kind != "relation").map(|p| view! {
                        <option value=format!("{}:asc", p.id)>{format!("{} ↑", p.name)}</option>
                        <option value=format!("{}:desc", p.id)>{format!("{} ↓", p.name)}</option>
                    }).collect_view()}
                </select>
                <Show when=move || view_kind.get() == "board">
                    <select class="input sm" title="Group by" prop:value=move || group_by.get() on:change=move |ev| group_by.set(event_target_value(&ev))>
                        {move || db.data.get().props.into_iter().filter(|p| p.kind == "select" || p.kind == "person").map(|p| view! { <option value=p.id.clone()>{format!("Group: {}", p.name)}</option> }).collect_view()}
                    </select>
                </Show>
                <div class="grow"></div>
                <span class="muted xs">{move || format!("{} rows", rows.get().len())}</span>
                {db.can_edit.then(|| view! {
                    <button class="btn sm" on:click=move |_| add_prop.set(true)><Icon name="plus" size=14/>"Property"</button>
                    <button class="btn primary sm" on:click=move |_| db.add_row(Default::default(), true)><Icon name="plus" size=14/>"New row"</button>
                })}
            </div>
            {move || if !loaded.get() {
                view! { <div class="skeleton"></div><div class="skeleton"></div> }.into_any()
            } else {
                match view_kind.get().as_str() {
                    "board" => view! { <BoardView db=db rows=rows group_by=group_by/> }.into_any(),
                    "cards" => view! { <CardsView db=db rows=rows/> }.into_any(),
                    _ => view! { <TableView db=db rows=rows sort=sort/> }.into_any(),
                }
            }}
            <p class="muted xs api-hint">"Read API: "<code>{format!("GET {}/api/v1/databases/{}/rows", origin(), id)}</code>" (Bearer API token)"</p>
        </div>
        <Show when=move || add_prop.get()>
            <AddProp db=db on_close=Callback::new(move |_| add_prop.set(false))/>
        </Show>
        {move || db.open_row.get().map(|rid| view! { <RowModal db=db rid=rid/> })}
        {move || { let _ = c; }}
    }
}

#[component]
fn TableView(db: DbCtx, rows: Memo<Vec<DbRow>>, sort: RwSignal<Option<(String, bool)>>) -> impl IntoView {
    let props = Memo::new(move |_| db.data.get().props);
    view! {
        <div class="db-table-wrap">
            <table class="db-table">
                <thead>
                    <tr>
                        {move || props.get().into_iter().map(|p| view! { <PropHeader db=db prop=p sort=sort/> }).collect_view()}
                        <th class="db-th-tail"></th>
                    </tr>
                </thead>
                <tbody>
                    <For each=move || rows.get() key=|r| format!("{}:{}", r.id, r.updated_at) let:r>
                        <tr>
                            {let r2 = r.clone(); move || {
                                let r = r2.clone();
                                props.get().into_iter().map(move |p| {
                                    let r = r.clone();
                                    let cls = format!("db-td kind-{}", p.kind);
                                    view! { <td class=cls><Cell db=db row=r prop=p/></td> }
                                }).collect_view()
                            }}
                            <td class="db-td-tail">
                                <button class="icon-btn xs" title="Open" on:click={ let id = r.id.clone(); move |_| db.open_row.set(Some(id.clone())) }><Icon name="eye" size=14/></button>
                            </td>
                        </tr>
                    </For>
                </tbody>
            </table>
            {db.can_edit.then(|| view! { <button class="db-add-row" on:click=move |_| db.add_row(Default::default(), false)><Icon name="plus" size=14/>"New row"</button> })}
        </div>
    }
}

#[component]
fn PropHeader(db: DbCtx, prop: DbProp, sort: RwSignal<Option<(String, bool)>>) -> impl IntoView {
    let c = ctx();
    let open = RwSignal::new(false);
    let p = StoredValue::new(prop.clone());
    let rename = move |_| {
        open.set(false);
        let p = p.get_value();
        let Some(n) = prompt("Rename property", &p.name) else { return };
        let id = db.id.get_value();
        spawn(async move {
            let _: DbProp = api::put(&format!("/api/db/{id}/props/{}", p.id), &json!({ "name": n })).await?;
            db.reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let restrict = move |_| {
        open.set(false);
        let p = p.get_value();
        let id = db.id.get_value();
        spawn(async move {
            let _: DbProp = api::put(&format!("/api/db/{id}/props/{}", p.id), &json!({ "restricted": !p.restricted })).await?;
            ctx().ok(if p.restricted { "Property visible to everyone with access" } else { "Property restricted to editors (hidden from viewers, guests and the read API)" });
            db.reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let delete = move |_| {
        open.set(false);
        let p = p.get_value();
        if !confirm(&format!("Delete property “{}” and its values?", p.name)) {
            return;
        }
        let id = db.id.get_value();
        spawn(async move {
            let _: Value = api::del(&format!("/api/db/{id}/props/{}", p.id)).await?;
            db.reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let edit_options = move |_| {
        open.set(false);
        let p = p.get_value();
        let cur = options_of(&p).join(", ");
        let Some(v) = prompt("Options (comma separated)", &cur) else { return };
        let opts: Vec<Value> = v
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .enumerate()
            .map(|(i, n)| {
                let color = p.options["options"].as_array().and_then(|a| a.iter().find(|o| o["name"].as_str() == Some(n))).and_then(|o| o["color"].as_str()).map(String::from).unwrap_or_else(|| OPTION_COLORS[i % OPTION_COLORS.len()].to_string());
                json!({ "name": n, "color": color })
            })
            .collect();
        let id = db.id.get_value();
        spawn(async move {
            let _: DbProp = api::put(&format!("/api/db/{id}/props/{}", p.id), &json!({ "options": { "options": opts } })).await?;
            db.reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let is_admin = c.me().is_admin();
    view! {
        <th class="db-th">
            <button class="db-th-btn" on:click=move |_| open.update(|o| *o = !*o)>
                <span class="prop-icon">{prop_icon(&prop.kind)}</span>
                <span class="truncate">{prop.name.clone()}</span>
                {prop.restricted.then(|| view! { <span title="Restricted property"><Icon name="lock" size=11/></span> })}
                {move || sort.get().filter(|(id, _)| *id == p.get_value().id).map(|(_, asc)| if asc { "↑" } else { "↓" })}
            </button>
            <Show when=move || open.get()>
                <div class="menu" on:mouseleave=move |_| open.set(false)>
                    <button class="menu-item" on:click=move |_| { open.set(false); sort.set(Some((p.get_value().id, true))); }>"Sort ascending"</button>
                    <button class="menu-item" on:click=move |_| { open.set(false); sort.set(Some((p.get_value().id, false))); }>"Sort descending"</button>
                    {db.can_edit.then(|| view! {
                        <div class="menu-sep"></div>
                        <button class="menu-item" on:click=rename><Icon name="edit"/>"Rename"</button>
                        {matches!(p.get_value().kind.as_str(), "select" | "multi").then(|| view! { <button class="menu-item" on:click=edit_options><Icon name="list"/>"Edit options"</button> })}
                        {(is_admin && p.get_value().kind != "title").then(|| view! { <button class="menu-item" on:click=restrict><Icon name="lock"/>{if p.get_value().restricted { "Unrestrict property" } else { "Restrict property" }}</button> })}
                        {(p.get_value().kind != "title").then(|| view! { <button class="menu-item danger" on:click=delete><Icon name="trash"/>"Delete property"</button> })}
                    })}
                </div>
            </Show>
        </th>
    }
}

#[component]
fn Cell(db: DbCtx, row: DbRow, prop: DbProp) -> impl IntoView {
    let c = ctx();
    let v = row.values.get(&prop.id).cloned().unwrap_or(Value::Null);
    let rid = StoredValue::new(row.id.clone());
    let pid = StoredValue::new(prop.id.clone());
    let edit = db.can_edit;
    let setv = move |v: Value| db.set_value(&rid.get_value(), &pid.get_value(), v);
    match prop.kind.as_str() {
        "title" | "text" | "url" => {
            let s = v.as_str().unwrap_or("").to_string();
            let is_title = prop.kind == "title";
            let is_url = prop.kind == "url";
            if !edit {
                return if is_url && !s.is_empty() {
                    view! { <a href=s.clone() target="_blank" rel="noopener">{s.clone()}</a> }.into_any()
                } else if is_title {
                    view! { <button class="cell-title" on:click=move |_| db.open_row.set(Some(rid.get_value()))>{if s.is_empty() { "Untitled".to_string() } else { s }}</button> }.into_any()
                } else {
                    view! { <span>{s}</span> }.into_any()
                };
            }
            view! {
                <div class="cell-text">
                    <input class=if is_title { "cell-input title" } else { "cell-input" } prop:value=s.clone() placeholder=if is_title { "Untitled" } else { "" }
                        on:change=move |ev| setv(json!(event_target_value(&ev)))/>
                    {(is_url && !s.is_empty()).then(|| view! { <a class="cell-link" href=s.clone() target="_blank" rel="noopener">"↗"</a> })}
                </div>
            }
            .into_any()
        }
        "number" => {
            let s = v.as_f64().map(|n| if n.fract() == 0.0 { format!("{n:.0}") } else { n.to_string() }).unwrap_or_default();
            if !edit {
                return view! { <span class="num">{s}</span> }.into_any();
            }
            view! { <input class="cell-input num" type="number" prop:value=s on:change=move |ev| { let t = event_target_value(&ev); setv(t.parse::<f64>().map(|n| json!(n)).unwrap_or(Value::Null)) }/> }.into_any()
        }
        "checkbox" => {
            let b = v.as_bool().unwrap_or(false);
            view! { <input type="checkbox" class="cell-check" prop:checked=b disabled=!edit on:change=move |_| setv(json!(!b))/> }.into_any()
        }
        "date" => {
            let s = v.as_str().unwrap_or("").to_string();
            if !edit {
                return view! { <span>{s}</span> }.into_any();
            }
            view! { <input class="cell-input" type="date" prop:value=s on:change=move |ev| setv(json!(event_target_value(&ev)))/> }.into_any()
        }
        "select" => {
            let s = v.as_str().unwrap_or("").to_string();
            let p2 = prop.clone();
            if !edit {
                return (!s.is_empty()).then(|| view! { <span class=format!("pill c-{}", option_color(&p2, &s))>{s.clone()}</span> }).into_any();
            }
            let opts = options_of(&prop);
            let color = option_color(&prop, &s);
            view! {
                <select class=format!("cell-select pill c-{}", if s.is_empty() { "none".to_string() } else { color }) prop:value=s.clone() on:change=move |ev| {
                    let t = event_target_value(&ev);
                    setv(if t.is_empty() { Value::Null } else { json!(t) })
                }>
                    <option value="">"—"</option>
                    {opts.into_iter().map(|o| view! { <option value=o.clone() selected=o == s>{o.clone()}</option> }).collect_view()}
                </select>
            }
            .into_any()
        }
        "multi" => {
            let vals: Vec<String> = v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let p2 = prop.clone();
            let vals2 = vals.clone();
            let opts = options_of(&prop);
            view! {
                <div class="cell-multi">
                    {vals.iter().map(|x| view! { <span class=format!("pill c-{}", option_color(&p2, x))>{x.clone()}</span> }).collect_view()}
                    {edit.then(|| view! {
                        <button class="cell-add" on:click=move |_| {
                            let Some(t) = prompt(&format!("Values (comma separated). Options: {}", opts.join(", ")), &vals2.join(", ")) else { return };
                            let list: Vec<String> = t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                            setv(json!(list));
                        }>"+"</button>
                    })}
                </div>
            }
            .into_any()
        }
        "person" => {
            let s = v.as_str().unwrap_or("").to_string();
            let users = c.users.get_untracked();
            let who = users.iter().find(|u| u.id == s).cloned();
            if !edit {
                return who.map(|u| view! { <span class="person"><Avatar name=u.name.clone() color=u.color.clone() size=20/>{u.name.clone()}</span> }).into_any();
            }
            view! {
                <div class="cell-person">
                    {who.map(|u| view! { <Avatar name=u.name.clone() color=u.color.clone() size=20/> })}
                    <select class="cell-select" prop:value=s.clone() on:change=move |ev| { let t = event_target_value(&ev); setv(if t.is_empty() { Value::Null } else { json!(t) }) }>
                        <option value="">"—"</option>
                        {users.into_iter().filter(|u| !u.disabled).map(|u| view! { <option value=u.id.clone() selected=u.id == s>{u.name.clone()}</option> }).collect_view()}
                    </select>
                </div>
            }
            .into_any()
        }
        "relation" => {
            let ids: Vec<String> = v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let target = prop.options["target"].as_str().unwrap_or("").to_string();
            let titles = db.data.with_untracked(|d| d.titles.clone());
            let picker = RwSignal::new(false);
            let ids2 = ids.clone();
            let target2 = target.clone();
            view! {
                <div class="cell-multi">
                    {ids.iter().map(|i| view! { <a class="rel-chip" href=format!("#/page/{}?row={}", target, i)>"↗ "{titles.get(i).cloned().unwrap_or_else(|| "Untitled".into())}</a> }).collect_view()}
                    {edit.then(|| view! { <button class="cell-add" on:click=move |_| picker.set(true)>"+"</button> })}
                    <Show when=move || picker.get()>
                        <RelationPicker target=target2.clone() selected=ids2.clone() on_close=Callback::new(move |_| picker.set(false)) on_save=Callback::new(move |v: Vec<String>| { picker.set(false); setv(json!(v)); })/>
                    </Show>
                </div>
            }
            .into_any()
        }
        "ai_summary" => {
            let s = v.as_str().unwrap_or("").to_string();
            let busy = RwSignal::new(false);
            view! {
                <div class="cell-ai">
                    <span class="ai-text" title=s.clone()>{if s.is_empty() { "—".to_string() } else { s.clone() }}</span>
                    {(edit && ctx().ai_enabled_untracked()).then(|| view! {
                        <button class="icon-btn xs" title="Regenerate summary" class:spin=move || busy.get() on:click=move |_| {
                            busy.set(true);
                            let (id, rid) = (db.id.get_value(), rid.get_value());
                            spawn(async move {
                                let r = api::post::<_, DbRow>(&format!("/api/db/{id}/rows/{rid}/summarize"), &json!({})).await;
                                busy.set(false);
                                r?;
                                db.reload.update(|r| *r += 1);
                                Ok(())
                            });
                        }><Icon name="sparkles" size=12/></button>
                    })}
                </div>
            }
            .into_any()
        }
        _ => view! { <span>{crate::blocks_view::value_str(&v)}</span> }.into_any(),
    }
}

#[component]
fn RelationPicker(target: String, selected: Vec<String>, on_close: Callback<()>, on_save: Callback<Vec<String>>) -> impl IntoView {
    let data = RwSignal::new(None::<DbData>);
    let chosen = RwSignal::new(selected);
    let q = RwSignal::new(String::new());
    leptos::task::spawn_local(async move {
        if let Ok(d) = api::get::<DbData>(&format!("/api/db/{target}")).await {
            data.set(Some(d));
        }
    });
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal" on:click=|ev| ev.stop_propagation()>
                <h3>"Link rows"</h3>
                <input class="input" placeholder="Search rows…" prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev))/>
                <div class="picker-list">
                    {move || data.get().map(|d| {
                        let f = q.get().to_lowercase();
                        d.rows.iter().map(|r| (r.id.clone(), title_of(&d, r))).filter(|(_, t)| f.is_empty() || t.to_lowercase().contains(&f)).map(|(id, t)| {
                            let id2 = id.clone();
                            view! {
                                <label class="picker-item">
                                    <input type="checkbox" prop:checked=move || chosen.get().contains(&id2) on:change=move |_| {
                                        let id = id.clone();
                                        chosen.update(|c| if c.contains(&id) { c.retain(|x| *x != id) } else { c.push(id.clone()) });
                                    }/>
                                    {t}
                                </label>
                            }
                        }).collect_view()
                    })}
                </div>
                <p class="muted xs">"Relations are bidirectional — linked rows show this row too."</p>
                <div class="row gap end">
                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button>
                    <button class="btn primary" on:click=move |_| on_save.run(chosen.get_untracked())>"Save"</button>
                </div>
            </div>
        </div>
    }
}

#[component]
fn BoardView(db: DbCtx, rows: Memo<Vec<DbRow>>, group_by: RwSignal<String>) -> impl IntoView {
    let c = ctx();
    let dragging = RwSignal::new(None::<String>);
    let over = RwSignal::new(None::<String>);
    view! {
        <div class="kanban">{move || {
            let d = db.data.get();
            let gid = group_by.get();
            let Some(gp) = d.props.iter().find(|p| p.id == gid).cloned() else {
                return view! { <div class="empty">"Add a Select property to use the board view."</div> }.into_any();
            };
            let columns: Vec<(String, String, String)> = if gp.kind == "person" {
                let mut v: Vec<(String, String, String)> = c.users.get_untracked().into_iter().filter(|u| rows.get().iter().any(|r| r.values.get(&gp.id).and_then(|x| x.as_str()) == Some(&u.id))).map(|u| (u.id.clone(), u.name.clone(), "blue".to_string())).collect();
                v.insert(0, (String::new(), "Unassigned".into(), "gray".into()));
                v
            } else {
                let mut v: Vec<(String, String, String)> = options_of(&gp).into_iter().map(|o| (o.clone(), o.clone(), option_color(&gp, &o))).collect();
                v.insert(0, (String::new(), "No status".into(), "none".into()));
                v
            };
            let all = rows.get();
            let gp2 = gp.clone();
            columns.into_iter().filter(|(k, _, _)| !k.is_empty() || all.iter().any(|r| r.values.get(&gp.id).and_then(|v| v.as_str()).unwrap_or("").is_empty())).map(|(key, label, color)| {
                let in_col: Vec<DbRow> = all.iter().filter(|r| r.values.get(&gp2.id).and_then(|v| v.as_str()).unwrap_or("") == key).cloned().collect();
                let n = in_col.len();
                let key2 = key.clone();
                let key3 = key.clone();
                let key4 = key.clone();
                let pid = gp2.id.clone();
                let pid2 = gp2.id.clone();
                let data = d.clone();
                view! {
                    <div class="kanban-col" class:over=move || over.get().as_deref() == Some(key2.as_str())
                        on:dragover=move |ev| { ev.prevent_default(); over.set(Some(key3.clone())); }
                        on:dragleave=move |_| over.set(None)
                        on:drop=move |ev| {
                            ev.prevent_default();
                            over.set(None);
                            if let Some(rid) = dragging.get_untracked() {
                                db.set_value(&rid, &pid, if key4.is_empty() { Value::Null } else { json!(key4.clone()) });
                            }
                            dragging.set(None);
                        }>
                        <div class="kanban-head"><span class=format!("pill c-{color}")>{label}</span><span class="muted xs">{n}</span></div>
                        {in_col.into_iter().map(|r| {
                            let rid = r.id.clone();
                            let rid2 = r.id.clone();
                            view! {
                                <div class="kanban-card" draggable=if db.can_edit { "true" } else { "false" }
                                    class:dragging=move || dragging.get().as_deref() == Some(rid.as_str())
                                    on:dragstart=move |_| dragging.set(Some(rid2.clone()))
                                    on:click={ let id = r.id.clone(); move |_| db.open_row.set(Some(id.clone())) }>
                                    <CardBody data=data.clone() row=r.clone() skip=gid.clone()/>
                                </div>
                            }
                        }).collect_view()}
                        {db.can_edit.then(|| { let k = key.clone(); let pid = pid2.clone(); view! {
                            <button class="kanban-add" on:click=move |_| {
                                let mut m = serde_json::Map::new();
                                if !k.is_empty() { m.insert(pid.clone(), json!(k.clone())); }
                                db.add_row(m, true);
                            }><Icon name="plus" size=14/>"New"</button>
                        } })}
                    </div>
                }
            }).collect_view().into_any()
        }}</div>
    }
}

#[component]
fn CardBody(data: DbData, row: DbRow, #[prop(optional, into)] skip: String) -> impl IntoView {
    let c = ctx();
    let title = title_of(&data, &row);
    let users = c.users.get_untracked();
    let fields: Vec<_> = data
        .props
        .iter()
        .filter(|p| p.kind != "title" && p.id != skip)
        .filter_map(|p| {
            let v = row.values.get(&p.id)?;
            if v.is_null() || v.as_str() == Some("") || v.as_array().map(|a| a.is_empty()).unwrap_or(false) {
                return None;
            }
            Some(match p.kind.as_str() {
                "select" => {
                    let s = v.as_str().unwrap_or("").to_string();
                    let cls = format!("pill c-{}", option_color(p, &s));
                    view! { <span class=cls>{s}</span> }.into_any()
                }
                "multi" => v.as_array().unwrap().iter().filter_map(|x| x.as_str()).map(|s| view! { <span class=format!("pill c-{}", option_color(p, s))>{s.to_string()}</span> }).collect_view().into_any(),
                "person" => {
                    let u = users.iter().find(|u| Some(u.id.as_str()) == v.as_str()).cloned();
                    u.map(|u| view! { <span class="person xs"><Avatar name=u.name.clone() color=u.color.clone() size=18/>{u.name.clone()}</span> }).into_any()
                }
                "checkbox" => view! { <span class="xs">{if v.as_bool().unwrap_or(false) { "☑ " } else { "☐ " }}{p.name.clone()}</span> }.into_any(),
                "date" => view! { <span class="xs muted">"📅 "{v.as_str().unwrap_or("").to_string()}</span> }.into_any(),
                "ai_summary" => view! { <div class="card-ai xs">"✨ "{v.as_str().unwrap_or("").to_string()}</div> }.into_any(),
                "relation" => view! { <span class="xs muted">{format!("↗ {} linked", v.as_array().map(|a| a.len()).unwrap_or(0))}</span> }.into_any(),
                "text" => view! { <div class="xs muted clamp2">{v.as_str().unwrap_or("").to_string()}</div> }.into_any(),
                _ => view! { <span class="xs muted">{format!("{}: {}", p.name, crate::blocks_view::value_str(v))}</span> }.into_any(),
            })
        })
        .collect();
    view! {
        <div class="card-title">{title}</div>
        <div class="card-fields">{fields}</div>
    }
}

#[component]
fn CardsView(db: DbCtx, rows: Memo<Vec<DbRow>>) -> impl IntoView {
    view! {
        <div class="db-cards">
            {move || { let d = db.data.get(); rows.get().into_iter().map(|r| {
                let id = r.id.clone();
                view! { <div class="db-card" on:click=move |_| db.open_row.set(Some(id.clone()))><CardBody data=d.clone() row=r/></div> }
            }).collect_view() }}
            {db.can_edit.then(|| view! { <button class="db-card add" on:click=move |_| db.add_row(Default::default(), true)><Icon name="plus"/>"New row"</button> })}
        </div>
    }
}

#[component]
fn RowModal(db: DbCtx, rid: String) -> impl IntoView {
    let ridv = StoredValue::new(rid);
    let row = Memo::new(move |_| db.data.with(|d| d.rows.iter().find(|r| r.id == ridv.get_value()).cloned()));
    let close = move || {
        db.open_row.set(None);
        // drop ?row= from the URL
        let h = current_hash();
        if let Some((base, _)) = h.split_once("?row=") {
            navigate(base);
        }
    };
    view! {
        <div class="modal-backdrop right" on:click=move |_| close()>
            <div class="drawer" on:click=|ev| ev.stop_propagation()>
                {move || match row.get() {
                    None => view! { <div class="empty sm">"Row not found"</div> }.into_any(),
                    Some(r) => {
                        let d = db.data.get_untracked();
                        let title = title_of(&d, &r);
                        view! {
                            <div class="panel-head">
                                <h2 class="grow">{title}</h2>
                                {db.can_edit.then(|| view! { <button class="icon-btn danger" title="Delete row" on:click=move |_| { if confirm("Delete this row?") { db.delete_row(&ridv.get_value()); close(); } }><Icon name="trash"/></button> })}
                                <button class="icon-btn" on:click=move |_| close()><Icon name="x"/></button>
                            </div>
                            <div class="row-props">
                                {d.props.into_iter().map(|p| view! {
                                    <div class="row-prop">
                                        <div class="row-prop-name"><span class="prop-icon">{prop_icon(&p.kind)}</span>{p.name.clone()}{p.restricted.then(|| view! { <Icon name="lock" size=11/> })}</div>
                                        <div class=format!("row-prop-val kind-{}", p.kind.clone())><Cell db=db row=r.clone() prop=p.clone()/></div>
                                    </div>
                                }).collect_view()}
                            </div>
                            <div class="muted xs">{format!("Created {} · updated {}", ago(r.created_at), ago(r.updated_at))}</div>
                        }.into_any()
                    }
                }}
            </div>
        </div>
    }
}

#[component]
fn AddProp(db: DbCtx, on_close: Callback<()>) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("text".to_string());
    let options = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let dbs = RwSignal::new(Vec::<PageMeta>::new());
    leptos::task::spawn_local(async move {
        dbs.set(api::get("/api/databases").await.unwrap_or_default());
    });
    let create = move |_| {
        let k = kind.get_untracked();
        let opts = if k == "select" || k == "multi" {
            json!({ "options": options.get_untracked().split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).enumerate().map(|(i, n)| json!({ "name": n, "color": OPTION_COLORS[i % OPTION_COLORS.len()] })).collect::<Vec<_>>() })
        } else {
            json!({})
        };
        let n = name.get_untracked();
        let n = if n.trim().is_empty() { PROP_KINDS.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_default() } else { n };
        let body = json!({ "name": n, "kind": k, "options": opts, "target": if k == "relation" { Some(target.get_untracked()) } else { None } });
        let id = db.id.get_value();
        spawn(async move {
            let _: DbProp = api::post(&format!("/api/db/{id}/props"), &body).await?;
            db.reload.update(|r| *r += 1);
            on_close.run(());
            Ok(())
        });
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal" on:click=|ev| ev.stop_propagation()>
                <h3>"New property"</h3>
                <label class="field">"Name"<input class="input" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                <div class="kind-grid">
                    {PROP_KINDS.iter().filter(|(k, _)| *k != "ai_summary" || ctx().ai_enabled_untracked()).map(|(k, l)| view! {
                        <button class="kind-opt" class:active=move || kind.get() == *k on:click=move |_| kind.set(k.to_string())><span class="prop-icon">{prop_icon(k)}</span>{*l}</button>
                    }).collect_view()}
                </div>
                <Show when=move || matches!(kind.get().as_str(), "select" | "multi")>
                    <label class="field">"Options (comma separated)"<input class="input" placeholder="To do, Doing, Done" prop:value=move || options.get() on:input=move |ev| options.set(event_target_value(&ev))/></label>
                </Show>
                <Show when=move || kind.get() == "relation">
                    <label class="field">"Related database"
                        <select class="input" on:change=move |ev| target.set(event_target_value(&ev))>
                            <option value="">"Choose…"</option>
                            {move || dbs.get().into_iter().map(|d| view! { <option value=d.id.clone()>{format!("{} {}", page_icon(&d), d.title)}</option> }).collect_view()}
                        </select>
                    </label>
                    <p class="muted xs">"A matching property is added to the other database automatically, so the link works both ways."</p>
                </Show>
                <Show when=move || kind.get() == "ai_summary">
                    <p class="muted xs">"Each row gets an automatic summary of its other fields, refreshed whenever the row changes."</p>
                </Show>
                <div class="row gap end">
                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button>
                    <button class="btn primary" disabled=move || kind.get() == "relation" && target.get().is_empty() on:click=create>"Add property"</button>
                </div>
            </div>
        </div>
    }
}
