//! Relational databases: table, cards and kanban views over typed properties, with
//! bidirectional relations, AI summary columns, property-level restrictions and live sync.

use crate::{api, icons::Icon, realtime::Room, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// A saved view of a database: how it's shown, filtered, sorted and laid out. Saved on the
/// database page (props.db_views) whenever someone who can edit changes it.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct SavedView {
    pub id: String,
    pub name: String,
    /// table | board | cards | calendar | timeline
    pub kind: String,
    #[serde(default)]
    pub filters: Vec<Filter>,
    #[serde(default)]
    pub sort: Option<(String, bool)>,
    #[serde(default)]
    pub group_by: String,
    /// column widths in px, by property id
    #[serde(default)]
    pub widths: HashMap<String, f64>,
    /// keep the first column in view while scrolling sideways
    #[serde(default)]
    pub frozen: bool,
    /// compact | normal | tall
    #[serde(default)]
    pub row_height: String,
    /// board: collapsed columns and work-in-progress limits, by column key
    #[serde(default)]
    pub collapsed: Vec<String>,
    #[serde(default)]
    pub wip: HashMap<String, u32>,
    /// board/cards: a URL property whose image is shown on cards
    #[serde(default)]
    pub cover_prop: String,
    /// calendar/timeline: the date property (and timeline end date)
    #[serde(default)]
    pub date_prop: String,
    #[serde(default)]
    pub end_prop: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Filter {
    pub prop: String,
    /// contains | is | is_not | empty | not_empty | gt | lt | before | after | checked | unchecked
    pub op: String,
    #[serde(default)]
    pub value: String,
}

pub const VIEW_KINDS: [(&str, &str, &str); 5] =
    [("table", "Table", "table"), ("board", "Board", "kanban"), ("cards", "Cards", "cards"), ("calendar", "Calendar", "calendar"), ("timeline", "Timeline", "timeline")];

/// The filter operators offered for a property type.
fn ops_for(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "number" => &[("is", "="), ("gt", ">"), ("lt", "<"), ("empty", "is empty"), ("not_empty", "is not empty")],
        "select" | "person" => &[("is", "is"), ("is_not", "is not"), ("empty", "is empty"), ("not_empty", "is not empty")],
        "multi" | "relation" => &[("contains", "includes"), ("empty", "is empty"), ("not_empty", "is not empty")],
        "checkbox" => &[("checked", "is checked"), ("unchecked", "is not checked")],
        "date" => &[("is", "is on"), ("before", "is before"), ("after", "is after"), ("empty", "is empty"), ("not_empty", "is not empty")],
        _ => &[("contains", "contains"), ("is", "is"), ("empty", "is empty"), ("not_empty", "is not empty")],
    }
}

fn is_blank(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

/// Whether a row passes one filter.
pub fn passes(f: &Filter, row: &DbRow) -> bool {
    let v = row.values.get(&f.prop);
    let want = f.value.trim().to_lowercase();
    let text = v.map(|v| crate::blocks_view::value_str(v).to_lowercase()).unwrap_or_default();
    match f.op.as_str() {
        "empty" => is_blank(v),
        "not_empty" => !is_blank(v),
        "checked" => v.and_then(|v| v.as_bool()).unwrap_or(false),
        "unchecked" => !v.and_then(|v| v.as_bool()).unwrap_or(false),
        "contains" => match v {
            Some(Value::Array(a)) => a.iter().any(|x| x.as_str().is_some_and(|s| s.to_lowercase() == want)),
            _ => want.is_empty() || text.contains(&want),
        },
        "is" => match v.and_then(|v| v.as_f64()) {
            Some(n) => want.parse::<f64>().is_ok_and(|w| (w - n).abs() < 1e-9),
            None => want.is_empty() || text == want,
        },
        "is_not" => text != want,
        "gt" | "after" => match (v.and_then(|v| v.as_f64()), want.parse::<f64>()) {
            (Some(n), Ok(w)) => n > w,
            _ => !is_blank(v) && text.as_str() > want.as_str(),
        },
        "lt" | "before" => match (v.and_then(|v| v.as_f64()), want.parse::<f64>()) {
            (Some(n), Ok(w)) => n < w,
            _ => !is_blank(v) && text.as_str() < want.as_str(),
        },
        _ => true,
    }
}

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
    views: RwSignal<Vec<SavedView>>,
    active: RwSignal<String>,
    save_seq: StoredValue<u32>,
    /// rows ticked in the table, for bulk changes
    selected: RwSignal<HashSet<String>>,
}

impl DbCtx {
    /// The view being shown (tracked).
    fn view(&self) -> SavedView {
        let a = self.active.get();
        self.views.with(|v| v.iter().find(|x| x.id == a).or(v.first()).cloned()).unwrap_or_default()
    }

    fn view_untracked(&self) -> SavedView {
        let a = self.active.get_untracked();
        self.views.with_untracked(|v| v.iter().find(|x| x.id == a).or(v.first()).cloned()).unwrap_or_default()
    }

    /// Change the current view; saved shortly after (for people who can edit).
    fn update_view(&self, f: impl FnOnce(&mut SavedView)) {
        let a = self.active.get_untracked();
        self.views.update(|v| {
            let i = v.iter().position(|x| x.id == a).unwrap_or(0);
            if let Some(x) = v.get_mut(i) {
                f(x);
            }
        });
        self.save_views();
    }

    fn save_views(&self) {
        if !self.can_edit {
            return;
        }
        self.save_seq.update_value(|s| *s += 1);
        let my = self.save_seq.get_value();
        let me = *self;
        set_timeout(
            move || {
                if me.save_seq.try_get_value() != Some(my) {
                    return;
                }
                let id = me.id.get_value();
                let views = me.views.get_untracked();
                let kind = me.view_untracked().kind;
                spawn(async move {
                    let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ "db_views": views, "view": kind })).await?;
                    Ok(())
                });
            },
            std::time::Duration::from_millis(600),
        );
    }

    fn bulk(&self, ids: Vec<String>, values: serde_json::Map<String, Value>, delete: bool) {
        let id = self.id.get_value();
        let me = *self;
        if delete {
            self.data.update(|d| d.rows.retain(|r| !ids.contains(&r.id)));
        }
        spawn(async move {
            let r: Value = api::post(&format!("/api/db/{id}/rows/bulk"), &json!({ "ids": ids, "values": values, "delete": delete })).await?;
            ctx().ok(format!("{} {} row{}", if delete { "Deleted" } else { "Updated" }, r["changed"], if r["changed"] == 1 { "" } else { "s" }));
            me.selected.set(HashSet::new());
            me.reload.update(|x| *x += 1);
            Ok(())
        });
    }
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
        let gone = self.data.with_untracked(|d| d.rows.iter().find(|r| r.id == rid).cloned());
        self.data.update(|d| d.rows.retain(|r| r.id != rid));
        let reload = self.reload;
        let me = *self;
        spawn(async move {
            let _: Value = api::del(&format!("/api/db/{id}/rows/{rid}")).await?;
            reload.update(|r| *r += 1);
            if let Some(row) = gone {
                let values: serde_json::Map<String, Value> = row.values.clone().into_iter().collect();
                ctx().toast_action("ok", "Row deleted", "Undo", Callback::new(move |_| me.add_row(values.clone(), false)));
            }
            Ok(())
        });
    }
}

#[component]
pub fn DatabaseView(page: PageFull, room: Room, #[prop(default = None)] open_row: Option<String>) -> impl IntoView {
    let id = page.meta.id.clone();
    let db = DbCtx {
        id: StoredValue::new(id.clone()),
        data: RwSignal::new(DbData::default()),
        can_edit: page.can_edit,
        reload: RwSignal::new(0),
        open_row: RwSignal::new(open_row),
        views: RwSignal::new(vec![]),
        active: RwSignal::new(String::new()),
        save_seq: StoredValue::new(0),
        selected: RwSignal::new(HashSet::new()),
    };
    let search = RwSignal::new(String::new());
    let add_prop = RwSignal::new(false);
    let loaded = RwSignal::new(false);
    let seq = StoredValue::new(0u32);
    let filter_editor = RwSignal::new(None::<usize>);
    let more_open = RwSignal::new(false);

    Effect::new(move |_| {
        db.reload.track();
        seq.update_value(|s| *s += 1);
        let my = seq.get_value();
        let id = db.id.get_value();
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(if loaded.get_untracked() { 120 } else { 0 }).await;
            if seq.try_get_value() != Some(my) {
                return;
            }
            match api::get::<DbData>(&format!("/api/db/{id}")).await {
                Ok(d) => {
                    if db.views.get_untracked().is_empty() {
                        db.views.set(initial_views(&d));
                        db.active.set(db.views.get_untracked().first().map(|v| v.id.clone()).unwrap_or_default());
                    }
                    let _ = db.data.try_set(d);
                    let _ = loaded.try_set(true);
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

    let rows = Memo::new(move |_| {
        let d = db.data.get();
        let v = db.view();
        let q = search.get().to_lowercase();
        let mut rows: Vec<DbRow> = d
            .rows
            .iter()
            .filter(|r| v.filters.iter().all(|f| passes(f, r)))
            .filter(|r| {
                q.is_empty()
                    || r.values.values().any(|v| match v {
                        Value::String(s) => s.to_lowercase().contains(&q),
                        Value::Array(a) => a.iter().any(|x| x.as_str().map(|s| s.to_lowercase().contains(&q)).unwrap_or(false)),
                        other => other.to_string().to_lowercase().contains(&q),
                    })
            })
            .cloned()
            .collect();
        if let Some((pid, asc)) = v.sort {
            rows.sort_by(|a, b| {
                let o = sort_key(a.values.get(&pid)).partial_cmp(&sort_key(b.values.get(&pid))).unwrap_or(std::cmp::Ordering::Equal);
                if asc { o } else { o.reverse() }
            });
        }
        rows
    });
    let kind = Memo::new(move |_| db.view().kind);

    view! {
        <div class="db-wrap">
            <ViewTabs db=db/>
            <div class="db-toolbar">
                <div class="seg" role="tablist" aria-label="Layout">
                    {VIEW_KINDS.iter().map(|(k, label, icon)| {
                        let k = *k;
                        view! {
                            <button role="tab" aria-selected=move || (kind.get() == k).to_string() class:active=move || kind.get() == k
                                on:click=move |_| db.update_view(|v| v.kind = k.to_string())>
                                <Icon name=*icon size=14/><span class="seg-label">{*label}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <div class="search-mini"><Icon name="search" size=14/><input placeholder="Search rows…" aria-label="Search rows" prop:value=move || search.get() on:input=move |ev| search.set(event_target_value(&ev))/></div>
                <select class="input sm" aria-label="Sort" prop:value=move || db.view().sort.map(|(p, a)| format!("{p}:{}", if a { "asc" } else { "desc" })).unwrap_or_default()
                    on:change=move |ev| {
                        let v = event_target_value(&ev);
                        db.update_view(|x| x.sort = if v.is_empty() { None } else { let (p, d) = v.split_once(':').unwrap_or((&v, "asc")); Some((p.to_string(), d == "asc")) });
                    }>
                    <option value="">"Sort: manual"</option>
                    {move || db.data.get().props.into_iter().filter(|p| p.kind != "relation").map(|p| view! {
                        <option value=format!("{}:asc", p.id)>{format!("{} ↑", p.name)}</option>
                        <option value=format!("{}:desc", p.id)>{format!("{} ↓", p.name)}</option>
                    }).collect_view()}
                </select>
                <div class="grow"></div>
                <span class="muted xs">{move || { let n = rows.get().len(); let t = db.data.get().rows.len(); if n == t { format!("{n} rows") } else { format!("{n} of {t} rows") } }}</span>
                <div class="menu-wrap">
                    <button class="icon-btn" data-tip="More" aria-label="More database actions" on:click=move |_| more_open.update(|o| *o = !*o)><Icon name="more"/></button>
                    <Show when=move || more_open.get()>
                        <div class="backdrop-clear" on:click=move |_| more_open.set(false)></div>
                        <div class="menu db-more">
                            {move || (kind.get() == "table").then(|| view! {
                                <div class="menu-row">
                                    <span class="xs muted">"Rows"</span>
                                    <div class="seg mini">
                                        {[("compact", "Compact"), ("normal", "Normal"), ("tall", "Tall")].into_iter().map(|(k, l)| view! {
                                            <button class:active=move || { let h = db.view().row_height; h == k || (h.is_empty() && k == "normal") } on:click=move |_| db.update_view(|v| v.row_height = k.into())>{l}</button>
                                        }).collect_view()}
                                    </div>
                                </div>
                                <button class="menu-item" on:click=move |_| db.update_view(|v| v.frozen = !v.frozen)>
                                    <Icon name="columns"/>{move || if db.view().frozen { "Unfreeze first column" } else { "Freeze first column" }}
                                </button>
                            })}
                            <button class="menu-item" on:click=move |_| { more_open.set(false); export_csv(&db.data.get_untracked(), &rows.get_untracked(), &db.view_untracked().name); }><Icon name="download"/>"Export CSV"</button>
                            {db.can_edit.then(|| view! { <button class="menu-item" on:click=move |_| { more_open.set(false); import_csv(db); }><Icon name="upload"/>"Import CSV…"</button> })}
                        </div>
                    </Show>
                </div>
                {db.can_edit.then(|| view! {
                    <button class="btn primary sm" on:click=move |_| db.add_row(Default::default(), true)><Icon name="plus" size=14/>"New row"</button>
                })}
            </div>
            <div class="view-options">
                <FilterBar db=db editing=filter_editor/>
                <div class="grow"></div>
                {move || (kind.get() == "board").then(|| view! {
                    <select class="input sm" aria-label="Group by" prop:value=move || db.view().group_by on:change=move |ev| { let g = event_target_value(&ev); db.update_view(|v| v.group_by = g) }>
                        {move || db.data.get().props.into_iter().filter(|p| p.kind == "select" || p.kind == "person").map(|p| view! { <option value=p.id.clone()>{format!("Group: {}", p.name)}</option> }).collect_view()}
                    </select>
                })}
                {move || matches!(kind.get().as_str(), "board" | "cards").then(|| view! {
                    <select class="input sm" aria-label="Card cover" prop:value=move || db.view().cover_prop on:change=move |ev| { let g = event_target_value(&ev); db.update_view(|v| v.cover_prop = g) }>
                        <option value="">"Cover: none"</option>
                        {move || db.data.get().props.into_iter().filter(|p| p.kind == "url").map(|p| view! { <option value=p.id.clone()>{format!("Cover: {}", p.name)}</option> }).collect_view()}
                    </select>
                })}
                {move || matches!(kind.get().as_str(), "calendar" | "timeline").then(|| view! {
                    <select class="input sm" aria-label="Date property" prop:value=move || date_prop_of(&db.view(), &db.data.get())
                        on:change=move |ev| { let g = event_target_value(&ev); db.update_view(|v| v.date_prop = g) }>
                        {move || db.data.get().props.into_iter().filter(|p| p.kind == "date").map(|p| view! { <option value=p.id.clone()>{format!("Date: {}", p.name)}</option> }).collect_view()}
                    </select>
                })}
                {move || (kind.get() == "timeline").then(|| view! {
                    <select class="input sm" aria-label="End date property" prop:value=move || db.view().end_prop on:change=move |ev| { let g = event_target_value(&ev); db.update_view(|v| v.end_prop = g) }>
                        <option value="">"End: same day"</option>
                        {move || db.data.get().props.into_iter().filter(|p| p.kind == "date").map(|p| view! { <option value=p.id.clone()>{format!("End: {}", p.name)}</option> }).collect_view()}
                    </select>
                })}
            </div>
            <SelectionBar db=db/>
            {move || if !loaded.get() {
                view! { <Skeleton kind="table" rows=6/> }.into_any()
            } else {
                match kind.get().as_str() {
                    "board" => view! { <BoardView db=db rows=rows/> }.into_any(),
                    "cards" => view! { <CardsView db=db rows=rows/> }.into_any(),
                    "calendar" => view! { <CalendarView db=db rows=rows/> }.into_any(),
                    "timeline" => view! { <TimelineView db=db rows=rows/> }.into_any(),
                    _ => view! { <TableView db=db rows=rows on_add_prop=Callback::new(move |_| add_prop.set(true))/> }.into_any(),
                }
            }}
        </div>
        <Show when=move || add_prop.get()>
            <AddProp db=db on_close=Callback::new(move |_| add_prop.set(false))/>
        </Show>
        {move || db.open_row.get().map(|rid| view! { <RowModal db=db rid=rid/> })}
    }
}

/// Views on first open: the saved ones, or one built from the older single-view settings.
fn initial_views(d: &DbData) -> Vec<SavedView> {
    let saved: Vec<SavedView> = serde_json::from_value(d.views.clone()).unwrap_or_default();
    if !saved.is_empty() {
        return saved;
    }
    let kind = if d.default_view.is_empty() { "table".to_string() } else { d.default_view.clone() };
    let group = d
        .props
        .iter()
        .find(|p| p.id == d.default_group && matches!(p.kind.as_str(), "select" | "person"))
        .or_else(|| d.props.iter().find(|p| p.kind == "select"))
        .map(|p| p.id.clone())
        .unwrap_or_default();
    vec![SavedView { id: "all".into(), name: "All".into(), kind, group_by: group, ..Default::default() }]
}

fn date_prop_of(v: &SavedView, d: &DbData) -> String {
    if d.props.iter().any(|p| p.id == v.date_prop && p.kind == "date") {
        return v.date_prop.clone();
    }
    d.props.iter().find(|p| p.kind == "date").map(|p| p.id.clone()).unwrap_or_default()
}

/// Saved views as tabs: click to switch, double-click to rename, + to add.
#[component]
fn ViewTabs(db: DbCtx) -> impl IntoView {
    let add = move |_| {
        let Some(name) = prompt("Name the new view", "New view") else { return };
        let mut v = db.view_untracked();
        v.id = uid();
        v.name = if name.trim().is_empty() { "View".into() } else { name.trim().to_string() };
        let id = v.id.clone();
        db.views.update(|list| list.push(v));
        db.active.set(id);
        db.save_views();
    };
    view! {
        <div class="view-tabs" role="tablist" aria-label="Saved views">
            {move || db.views.get().into_iter().map(|v| {
                let (id, id2, id3) = (v.id.clone(), v.id.clone(), v.id.clone());
                let icon = VIEW_KINDS.iter().find(|k| k.0 == v.kind).map(|k| k.2).unwrap_or("table");
                view! {
                    <button class="view-tab" role="tab" aria-selected=move || (db.active.get() == id).to_string() class:active=move || db.active.get() == id2
                        title=if db.can_edit { "Double-click to rename" } else { "" }
                        on:click=move |_| { db.active.set(id3.clone()); db.selected.set(HashSet::new()); }
                        on:dblclick={
                            let (vid, name) = (v.id.clone(), v.name.clone());
                            move |_| {
                                if !db.can_edit { return; }
                                let Some(n) = prompt("Rename view", &name) else { return };
                                let vid = vid.clone();
                                db.views.update(|l| if let Some(x) = l.iter_mut().find(|x| x.id == vid) { x.name = n.trim().to_string() });
                                db.save_views();
                            }
                        }>
                        <Icon name=icon size=13/>{v.name.clone()}
                        {(db.can_edit && db.views.get_untracked().len() > 1).then(|| {
                            let vid = v.id.clone();
                            view! {
                                <span class="view-x" role="button" aria-label="Delete view" on:click=move |ev| {
                                    ev.stop_propagation();
                                    if !confirm("Delete this view? The data stays.") { return; }
                                    let vid = vid.clone();
                                    db.views.update(|l| l.retain(|x| x.id != vid));
                                    if db.active.get_untracked() == vid {
                                        db.active.set(db.views.get_untracked().first().map(|x| x.id.clone()).unwrap_or_default());
                                    }
                                    db.save_views();
                                }>"×"</span>
                            }
                        })}
                    </button>
                }
            }).collect_view()}
            {db.can_edit.then(|| view! { <button class="view-tab add" on:click=add><Icon name="plus" size=13/>"View"</button> })}
        </div>
    }
}

/// The current view's filters as chips, plus "+ Filter".
#[component]
fn FilterBar(db: DbCtx, editing: RwSignal<Option<usize>>) -> impl IntoView {
    let add = move |_| {
        let first = db.data.get_untracked().props.first().map(|p| (p.id.clone(), p.kind.clone()));
        let Some((pid, kind)) = first else { return };
        let op = ops_for(&kind)[0].0.to_string();
        db.update_view(|v| v.filters.push(Filter { prop: pid, op, value: String::new() }));
        editing.set(Some(db.view_untracked().filters.len() - 1));
    };
    view! {
        <div class="filter-bar">
            {move || {
                let v = db.view();
                let d = db.data.get();
                v.filters.iter().enumerate().map(|(i, f)| {
                    let prop = d.props.iter().find(|p| p.id == f.prop).cloned().unwrap_or_default();
                    let op_label = ops_for(&prop.kind).iter().find(|o| o.0 == f.op).map(|o| o.1).unwrap_or("");
                    let needs_value = !matches!(f.op.as_str(), "empty" | "not_empty" | "checked" | "unchecked");
                    let value = if prop.kind == "person" { ctx().user_name(&f.value) } else { f.value.clone() };
                    view! {
                        <span class="filter-chip">
                            <button class="filter-chip-main" on:click=move |_| editing.set(Some(i))>
                                <b>{prop.name.clone()}</b>" "{op_label}{needs_value.then(|| format!(" {value}"))}
                            </button>
                            <button class="filter-chip-x" aria-label="Remove filter" on:click=move |_| { editing.set(None); db.update_view(|v| { if i < v.filters.len() { v.filters.remove(i); } }) }>"×"</button>
                        </span>
                    }
                }).collect_view()
            }}
            <button class="link-btn xs add-filter" on:click=add><Icon name="sliders" size=13/>" Filter"</button>
            {move || editing.get().and_then(|i| db.view().filters.get(i).cloned().map(|f| view! { <FilterEditor db=db index=i filter=f on_close=Callback::new(move |_| editing.set(None))/> }))}
        </div>
    }
}

#[component]
fn FilterEditor(db: DbCtx, index: usize, filter: Filter, on_close: Callback<()>) -> impl IntoView {
    let f = RwSignal::new(filter);
    let commit = move || {
        let nf = f.get_untracked();
        db.update_view(|v| if let Some(x) = v.filters.get_mut(index) { *x = nf });
    };
    let prop = Memo::new(move |_| db.data.get().props.into_iter().find(|p| p.id == f.get().prop).unwrap_or_default());
    view! {
        <div class="backdrop-clear" on:click=move |_| on_close.run(())></div>
        <div class="popover filter-editor" on:keydown=move |ev| if ev.key() == "Escape" { on_close.run(()) }>
            <select class="input sm" aria-label="Property" prop:value=move || f.get().prop on:change=move |ev| {
                let pid = event_target_value(&ev);
                let kind = db.data.get_untracked().props.into_iter().find(|p| p.id == pid).map(|p| p.kind).unwrap_or_default();
                f.update(|x| { x.prop = pid; x.op = ops_for(&kind)[0].0.into(); x.value.clear(); });
                commit();
            }>
                {move || db.data.get().props.into_iter().map(|p| view! { <option value=p.id.clone()>{p.name.clone()}</option> }).collect_view()}
            </select>
            <select class="input sm" aria-label="Condition" prop:value=move || f.get().op on:change=move |ev| { let o = event_target_value(&ev); f.update(|x| x.op = o); commit(); }>
                {move || ops_for(&prop.get().kind).iter().map(|(k, l)| view! { <option value=*k>{*l}</option> }).collect_view()}
            </select>
            {move || {
                let p = prop.get();
                let op = f.get().op;
                if matches!(op.as_str(), "empty" | "not_empty" | "checked" | "unchecked") {
                    return ().into_any();
                }
                match p.kind.as_str() {
                    "select" | "multi" => view! {
                        <select class="input sm" aria-label="Value" prop:value=move || f.get().value on:change=move |ev| { let v = event_target_value(&ev); f.update(|x| x.value = v); commit(); }>
                            <option value="">"—"</option>
                            {options_of(&p).into_iter().map(|o| view! { <option value=o.clone()>{o.clone()}</option> }).collect_view()}
                        </select>
                    }.into_any(),
                    "person" => view! {
                        <select class="input sm" aria-label="Value" prop:value=move || f.get().value on:change=move |ev| { let v = event_target_value(&ev); f.update(|x| x.value = v); commit(); }>
                            <option value="">"—"</option>
                            {ctx().users.get_untracked().into_iter().map(|u| view! { <option value=u.id.clone()>{u.name.clone()}</option> }).collect_view()}
                        </select>
                    }.into_any(),
                    k => view! {
                        <input class="input sm" aria-label="Value" type=if k == "date" { "date" } else if k == "number" { "number" } else { "text" }
                            prop:value=move || f.get().value on:input=move |ev| { let v = event_target_value(&ev); f.update(|x| x.value = v); commit(); }/>
                    }.into_any(),
                }
            }}
            <button class="btn sm ghost" on:click=move |_| on_close.run(())>"Done"</button>
        </div>
    }
}

/// Appears when rows are ticked: set a field on all of them, or delete them.
#[component]
fn SelectionBar(db: DbCtx) -> impl IntoView {
    let prop = RwSignal::new(String::new());
    view! {
        {move || {
            let n = db.selected.get().len();
            (n > 0 && db.can_edit).then(|| {
                let props: Vec<DbProp> = db.data.get().props.into_iter().filter(|p| matches!(p.kind.as_str(), "select" | "checkbox" | "person" | "date" | "text" | "number")).collect();
                let current = props.iter().find(|p| p.id == prop.get()).cloned();
                view! {
                    <div class="selection-bar" role="region" aria-label="Selected rows">
                        <b>{format!("{n} selected")}</b>
                        <span class="muted sm">"Set"</span>
                        <select class="input sm" aria-label="Property to set" prop:value=move || prop.get() on:change=move |ev| prop.set(event_target_value(&ev))>
                            <option value="">"a field…"</option>
                            {props.iter().map(|p| view! { <option value=p.id.clone()>{p.name.clone()}</option> }).collect_view()}
                        </select>
                        {current.map(|p| {
                            let pid = p.id.clone();
                            let apply = move |v: Value| {
                                let mut m = serde_json::Map::new();
                                m.insert(pid.clone(), v);
                                db.bulk(db.selected.get_untracked().into_iter().collect(), m, false);
                            };
                            match p.kind.as_str() {
                                "select" => view! {
                                    <select class="input sm" aria-label="Value" on:change=move |ev| { let v = event_target_value(&ev); apply(if v.is_empty() { Value::Null } else { json!(v) }) }>
                                        <option value="">"to…"</option>
                                        {options_of(&p).into_iter().map(|o| view! { <option value=o.clone()>{o.clone()}</option> }).collect_view()}
                                    </select>
                                }.into_any(),
                                "person" => view! {
                                    <select class="input sm" aria-label="Value" on:change=move |ev| { let v = event_target_value(&ev); apply(if v.is_empty() { Value::Null } else { json!(v) }) }>
                                        <option value="">"to…"</option>
                                        {ctx().users.get_untracked().into_iter().map(|u| view! { <option value=u.id.clone()>{u.name.clone()}</option> }).collect_view()}
                                    </select>
                                }.into_any(),
                                "checkbox" => {
                                    let a2 = apply.clone();
                                    view! { <button class="btn sm" on:click=move |_| apply(json!(true))>"Checked"</button><button class="btn sm" on:click=move |_| a2(json!(false))>"Unchecked"</button> }.into_any()
                                }
                                k => {
                                    let ty = if k == "date" { "date" } else if k == "number" { "number" } else { "text" };
                                    view! { <input class="input sm" type=ty aria-label="Value" placeholder="value, then Enter" on:change=move |ev| {
                                        let v = event_target_value(&ev);
                                        apply(if ty == "number" { v.parse::<f64>().map(|n| json!(n)).unwrap_or(Value::Null) } else { json!(v) })
                                    }/> }.into_any()
                                }
                            }
                        })}
                        <div class="grow"></div>
                        <button class="btn sm ghost danger" on:click=move |_| {
                            let ids: Vec<String> = db.selected.get_untracked().into_iter().collect();
                            if confirm(&format!("Delete {} row{}?", ids.len(), if ids.len() == 1 { "" } else { "s" })) { db.bulk(ids, Default::default(), true); }
                        }><Icon name="trash" size=14/>"Delete"</button>
                        <button class="btn sm ghost" on:click=move |_| db.selected.set(HashSet::new())>"Clear"</button>
                    </div>
                }
            })
        }}
    }
}

/// Download the rows of the current view as CSV.
fn export_csv(d: &DbData, rows: &[DbRow], view_name: &str) {
    let users = ctx().users.get_untracked();
    let esc = |s: String| if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s };
    let mut out = d.props.iter().map(|p| esc(p.name.clone())).collect::<Vec<_>>().join(",");
    out.push('\n');
    for r in rows {
        let line = d
            .props
            .iter()
            .map(|p| {
                let v = r.values.get(&p.id).cloned().unwrap_or(Value::Null);
                let s = match p.kind.as_str() {
                    "person" => v.as_str().and_then(|id| users.iter().find(|u| u.id == id)).map(|u| u.name.clone()).unwrap_or_default(),
                    "relation" => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|id| d.titles.get(id).cloned().unwrap_or_default()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                    "multi" => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                    "checkbox" => (if v.as_bool().unwrap_or(false) { "Yes" } else { "No" }).to_string(),
                    _ => crate::blocks_view::value_str(&v),
                };
                esc(s)
            })
            .collect::<Vec<_>>()
            .join(",");
        out.push_str(&line);
        out.push('\n');
    }
    crate::page::download(&format!("{}.csv", if view_name.is_empty() { "export" } else { view_name }), &out, "text/csv");
}

/// Pick a CSV file and add its rows (matching columns by name, typing new ones).
fn import_csv(db: DbCtx) {
    use wasm_bindgen::JsCast;
    let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
    input.set_type("file");
    input.set_accept(".csv,text/csv");
    let inp = input.clone();
    let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
        let Some(f) = inp.files().and_then(|l| l.get(0)) else { return };
        let id = db.id.get_value();
        spawn(async move {
            let text = wasm_bindgen_futures::JsFuture::from(f.text()).await.map_err(|_| "Couldn't read the file".to_string())?.as_string().unwrap_or_default();
            let r: Value = api::post(&format!("/api/db/{id}/import-csv"), &json!({ "csv": text })).await?;
            ctx().ok(format!("Imported {} rows{}", r["rows"], match r["properties_created"].as_i64() { Some(n) if n > 0 => format!(" and {n} new properties"), _ => String::new() }));
            db.reload.update(|x| *x += 1);
            Ok(())
        });
    });
    input.set_onchange(Some(cb.as_ref().unchecked_ref()));
    cb.forget();
    input.click();
}

#[component]
fn TableView(db: DbCtx, rows: Memo<Vec<DbRow>>, on_add_prop: Callback<()>) -> impl IntoView {
    let props = Memo::new(move |_| db.data.get().props);
    // a rectangle of cells picked with Shift+click: (row index, column index) corners
    let range = RwSignal::new(None::<((usize, usize), (usize, usize))>);
    let anchor = StoredValue::new(None::<(usize, usize)>);
    let in_range = move |r: usize, c: usize| range.get().is_some_and(|((r0, c0), (r1, c1))| r >= r0.min(r1) && r <= r0.max(r1) && c >= c0.min(c1) && c <= c0.max(c1));
    let height = move || match db.view().row_height.as_str() { "compact" => "rows-compact", "tall" => "rows-tall", _ => "rows-normal" };
    // every column has a width (saved, or a default by type), and the table is as wide as
    // their sum, so dragging a column edge really changes that column
    let width_of = move |p: &DbProp| db.view().widths.get(&p.id).copied().unwrap_or(match p.kind.as_str() {
        "title" => 280.0,
        "checkbox" => 110.0,
        "number" | "date" => 150.0,
        "ai_summary" | "text" => 260.0,
        _ => 180.0,
    });
    let total_width = move || props.get().iter().map(width_of).sum::<f64>() + if db.can_edit { 36.0 } else { 0.0 } + 44.0;
    let all_ticked = move || { let r = rows.get(); !r.is_empty() && db.selected.with(|s| r.iter().all(|x| s.contains(&x.id))) };

    // ⌘C copies the picked cells as tab-separated text
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        let Some(((r0, c0), (r1, c1))) = range.get_untracked() else { return };
        if (ev.meta_key() || ev.ctrl_key()) && ev.key().eq_ignore_ascii_case("c") {
            let rs = rows.get_untracked();
            let ps = props.get_untracked();
            let d = db.data.get_untracked();
            let text: String = (r0.min(r1)..=r0.max(r1))
                .filter_map(|r| rs.get(r))
                .map(|row| {
                    (c0.min(c1)..=c0.max(c1)).filter_map(|c| ps.get(c)).map(|p| cell_text(&d, row, p)).collect::<Vec<_>>().join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n");
            copy_text(&text);
            ctx().ok("Copied cells");
            ev.prevent_default();
        } else if ev.key() == "Escape" {
            range.set(None);
        }
    });
    on_cleanup(move || handle.remove());

    // pasting several cells into one fills from there down and to the right
    let on_paste = move |ev: web_sys::ClipboardEvent, r: usize, c: usize| {
        let text = ev.clipboard_data().and_then(|d| d.get_data("text/plain").ok()).unwrap_or_default();
        if !text.contains('\t') && !text.trim_end().contains('\n') {
            return; // a single value: the input handles it
        }
        ev.prevent_default();
        let rs = rows.get_untracked();
        let ps = props.get_untracked();
        let mut n = 0;
        for (dr, line) in text.trim_end_matches('\n').lines().enumerate() {
            let Some(row) = rs.get(r + dr) else { break };
            for (dc, cell) in line.split('\t').enumerate() {
                let Some(p) = ps.get(c + dc) else { break };
                if let Some(v) = parse_cell(p, cell.trim()) {
                    db.set_value(&row.id, &p.id, v);
                    n += 1;
                }
            }
        }
        ctx().ok(format!("Pasted {n} cell{}", if n == 1 { "" } else { "s" }));
    };

    view! {
        <div class=move || format!("db-table-wrap {}", height()) class:frozen=move || db.view().frozen>
            <table class="db-table" style=move || format!("width:{}px", total_width())>
                <colgroup>
                    {db.can_edit.then(|| view! { <col style="width:36px"/> })}
                    {move || props.get().into_iter().map(|p| {
                        let w = width_of(&p);
                        view! { <col style=format!("width:{w}px")/> }
                    }).collect_view()}
                    <col style="width:44px"/>
                </colgroup>
                <thead>
                    <tr>
                        {db.can_edit.then(|| view! {
                            <th class="db-th db-check">
                                <input type="checkbox" aria-label="Select all rows" prop:checked=all_ticked on:change=move |_| {
                                    if all_ticked() { db.selected.set(HashSet::new()) } else { db.selected.set(rows.get_untracked().into_iter().map(|r| r.id).collect()) }
                                }/>
                            </th>
                        })}
                        {move || props.get().into_iter().map(|p| view! { <PropHeader db=db prop=p/> }).collect_view()}
                        <th class="db-th-tail">
                            {db.can_edit.then(|| view! {
                                <button class="icon-btn xs" data-tip="Add a property" aria-label="Add a property" on:click=move |_| on_add_prop.run(())><Icon name="plus" size=14/></button>
                            })}
                        </th>
                    </tr>
                </thead>
                <tbody>
                    <For each={move || rows.get().into_iter().enumerate().collect::<Vec<_>>()} key=|(i, r)| format!("{}:{}:{}", i, r.id, r.updated_at) children=move |item: (usize, DbRow)| {
                            let (ri, r) = item;
                            let rid = r.id.clone();
                            let rid2 = r.id.clone();
                            view! {
                                <tr class:ticked=move || db.selected.with(|s| s.contains(&rid))>
                                    {db.can_edit.then(|| view! {
                                        <td class="db-td db-check">
                                            <input type="checkbox" aria-label="Select row" prop:checked=move || db.selected.with(|s| s.contains(&rid2))
                                                on:change={ let id = r.id.clone(); move |_| db.selected.update(|s| if !s.remove(&id) { s.insert(id.clone()); }) }/>
                                        </td>
                                    })}
                                    {let r2 = r.clone(); move || {
                                        let r = r2.clone();
                                        props.get().into_iter().enumerate().map(move |(ci, p)| {
                                            let r = r.clone();
                                            let cls = format!("db-td kind-{}", p.kind);
                                            view! {
                                                <td class=cls data-r=ri data-c=ci class:in-range=move || in_range(ri, ci)
                                                    on:click=move |ev: leptos::ev::MouseEvent| {
                                                        if ev.shift_key() {
                                                            ev.prevent_default();
                                                            let a = anchor.get_value().unwrap_or((ri, ci));
                                                            range.set(Some((a, (ri, ci))));
                                                        } else {
                                                            anchor.set_value(Some((ri, ci)));
                                                            range.set(None);
                                                        }
                                                    }
                                                    on:keydown=move |ev| cell_nav(ev, ri, ci)
                                                    on:paste=move |ev| on_paste(ev, ri, ci)>
                                                    <Cell db=db row=r prop=p/>
                                                </td>
                                            }
                                        }).collect_view()
                                    }}
                                    <td class="db-td-tail">
                                        <button class="icon-btn xs" data-tip="Open" aria-label="Open row" on:click={ let id = r.id.clone(); move |_| db.open_row.set(Some(id.clone())) }><Icon name="eye" size=14/></button>
                                    </td>
                                </tr>
                            }
                        }/>
                </tbody>
            </table>
            {db.can_edit.then(|| view! { <button class="db-add-row" on:click=move |_| db.add_row(Default::default(), false)><Icon name="plus" size=14/>"New row"</button> })}
            <div class="db-hint muted xs">"↑ ↓ move between rows · Enter saves and moves down · Shift+click to pick cells, then ⌘C · paste copied cells to fill them in"</div>
        </div>
    }
}

/// Arrow keys between rows, Enter saves and moves down, Escape leaves the cell.
fn cell_nav(ev: leptos::ev::KeyboardEvent, r: usize, c: usize) {
    use wasm_bindgen::JsCast;
    let target = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
    let tag = target.as_ref().map(|t| t.tag_name().to_lowercase()).unwrap_or_default();
    let ty = target.as_ref().and_then(|t| t.get_attribute("type")).unwrap_or_default();
    let next = match ev.key().as_str() {
        "ArrowDown" if tag != "select" && ty != "number" => Some(r + 1),
        "ArrowUp" if tag != "select" && ty != "number" && r > 0 => Some(r - 1),
        "Enter" if tag == "input" && ty != "checkbox" => Some(r + 1),
        "Escape" => {
            if let Some(el) = target.clone().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()) {
                let _ = el.blur();
            }
            None
        }
        _ => None,
    };
    let Some(nr) = next else { return };
    ev.prevent_default();
    if let Some(el) = target.as_ref().and_then(|t| t.clone().dyn_into::<web_sys::HtmlElement>().ok()) {
        let _ = el.blur(); // commits an edited value (change event)
    }
    let sel = format!("td[data-r='{nr}'][data-c='{c}'] input, td[data-r='{nr}'][data-c='{c}'] select, td[data-r='{nr}'][data-c='{c}'] button");
    if let Some(el) = document().query_selector(&sel).ok().flatten().and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
        let _ = el.focus();
    }
}

/// A cell as plain text, for copying.
fn cell_text(d: &DbData, row: &DbRow, p: &DbProp) -> String {
    let v = row.values.get(&p.id).cloned().unwrap_or(Value::Null);
    match p.kind.as_str() {
        "person" => v.as_str().map(|id| ctx().user_name(id)).unwrap_or_default(),
        "relation" => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|id| d.titles.get(id).cloned().unwrap_or_default()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
        "multi" => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
        "checkbox" => (if v.as_bool().unwrap_or(false) { "Yes" } else { "No" }).into(),
        _ => crate::blocks_view::value_str(&v),
    }
}

/// A pasted value for a property, or None if it doesn't fit (skipped).
fn parse_cell(p: &DbProp, s: &str) -> Option<Value> {
    Some(match p.kind.as_str() {
        "title" | "text" | "url" => json!(s),
        "number" => s.replace(',', "").parse::<f64>().ok().map(|n| json!(n)).unwrap_or(Value::Null),
        "checkbox" => json!(matches!(s.to_lowercase().as_str(), "yes" | "true" | "x" | "1" | "checked")),
        "date" => json!(s),
        "select" => if s.is_empty() { Value::Null } else if options_of(p).iter().any(|o| o == s) { json!(s) } else { return None },
        "multi" => json!(s.split(',').map(|x| x.trim()).filter(|x| options_of(p).iter().any(|o| o == x)).collect::<Vec<_>>()),
        "person" => ctx().users.get_untracked().into_iter().find(|u| u.name.eq_ignore_ascii_case(s) || u.email.eq_ignore_ascii_case(s)).map(|u| json!(u.id))?,
        _ => return None,
    })
}

#[component]
fn PropHeader(db: DbCtx, prop: DbProp) -> impl IntoView {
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
                {move || db.view().sort.filter(|(id, _)| *id == p.get_value().id).map(|(_, asc)| if asc { "↑" } else { "↓" })}
            </button>
            <span class="col-resize" role="separator" aria-label=format!("Resize {}", prop.name) on:pointerdown=move |ev: leptos::ev::PointerEvent| {
                use wasm_bindgen::JsCast;
                ev.prevent_default();
                ev.stop_propagation();
                let th = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).and_then(|e| e.closest("th").ok().flatten());
                let w0 = th.map(|t| t.get_bounding_client_rect().width()).unwrap_or(160.0);
                let x0 = ev.client_x() as f64;
                let pid = p.get_value().id;
                let live = StoredValue::new(w0);
                let pid2 = pid.clone();
                let mv = window_event_listener(leptos::ev::pointermove, move |e| {
                    let w = (w0 + e.client_x() as f64 - x0).clamp(80.0, 640.0);
                    live.set_value(w);
                    db.views.update(|l| {
                        let a = db.active.get_untracked();
                        if let Some(v) = l.iter_mut().find(|v| v.id == a) { v.widths.insert(pid2.clone(), w); }
                    });
                });
                let mv = StoredValue::new(Some(mv));
                let up = StoredValue::new(None::<WindowListenerHandle>);
                up.set_value(Some(window_event_listener(leptos::ev::pointerup, move |_| {
                    let w = live.get_value();
                    let pid = pid.clone();
                    db.update_view(|v| { v.widths.insert(pid, w); });
                    if let Some(h) = mv.try_update_value(|h| h.take()).flatten() { h.remove(); }
                    if let Some(h) = up.try_update_value(|h| h.take()).flatten() { h.remove(); }
                })));
            }></span>
            <Show when=move || open.get()>
                <div class="menu" on:mouseleave=move |_| open.set(false)>
                    <button class="menu-item" on:click=move |_| { open.set(false); db.update_view(|v| v.sort = Some((p.get_value().id, true))); }>"Sort ascending"</button>
                    <button class="menu-item" on:click=move |_| { open.set(false); db.update_view(|v| v.sort = Some((p.get_value().id, false))); }>"Sort descending"</button>
                    <button class="menu-item" on:click=move |_| {
                        open.set(false);
                        let pid = p.get_value().id;
                        let kind = p.get_value().kind;
                        db.update_view(|v| v.filters.push(Filter { prop: pid, op: ops_for(&kind)[0].0.into(), value: String::new() }));
                    }>"Filter by this"</button>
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
fn BoardView(db: DbCtx, rows: Memo<Vec<DbRow>>) -> impl IntoView {
    let c = ctx();
    let dragging = RwSignal::new(None::<String>);
    let over = RwSignal::new(None::<String>);
    view! {
        <div class="kanban">{move || {
            let d = db.data.get();
            let v = db.view();
            let gid = if v.group_by.is_empty() { d.props.iter().find(|p| p.kind == "select").map(|p| p.id.clone()).unwrap_or_default() } else { v.group_by.clone() };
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
            let cover = d.props.iter().find(|p| p.id == v.cover_prop).map(|p| p.id.clone());
            columns.into_iter().filter(|(k, _, _)| !k.is_empty() || all.iter().any(|r| r.values.get(&gp.id).and_then(|v| v.as_str()).unwrap_or("").is_empty())).map(|(key, label, color)| {
                let in_col: Vec<DbRow> = all.iter().filter(|r| r.values.get(&gp2.id).and_then(|v| v.as_str()).unwrap_or("") == key).cloned().collect();
                let n = in_col.len();
                let collapsed = v.collapsed.contains(&key);
                let limit = v.wip.get(&key).copied();
                let over_limit = limit.is_some_and(|l| n as u32 > l);
                let (key2, key3, key4, key5, key6) = (key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
                let pid = gp2.id.clone();
                let pid2 = gp2.id.clone();
                let data = d.clone();
                let gid2 = gid.clone();
                let cover2 = cover.clone();
                let toggle = move |_| { let k = key5.clone(); db.update_view(|v| if v.collapsed.contains(&k) { v.collapsed.retain(|x| *x != k) } else { v.collapsed.push(k) }) };
                let set_limit = move |_| {
                    let k = key6.clone();
                    let cur = db.view_untracked().wip.get(&k).map(|n| n.to_string()).unwrap_or_default();
                    let Some(v) = prompt("Work-in-progress limit for this column (empty for none)", &cur) else { return };
                    let n = v.trim().parse::<u32>().ok().filter(|n| *n > 0);
                    db.update_view(|x| match n { Some(n) => { x.wip.insert(k, n); } None => { x.wip.remove(&k); } });
                };
                view! {
                    <div class="kanban-col" class:collapsed=collapsed class:over=move || over.get().as_deref() == Some(key2.as_str()) class:over-limit=over_limit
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
                        <div class="kanban-head">
                            <button class="icon-btn xs" aria-label=if collapsed { "Expand column" } else { "Collapse column" } data-tip=if collapsed { "Expand" } else { "Collapse" } on:click=toggle>
                                <Icon name=if collapsed { "chev-right" } else { "chev-down" } size=12/>
                            </button>
                            <span class=format!("pill c-{color}")>{label}</span>
                            <span class="grow"></span>
                            <button class="wip" class:over=over_limit title=if db.can_edit { "Set a work-in-progress limit" } else { "" } disabled=!db.can_edit on:click=set_limit>
                                {match limit { Some(l) => format!("{n}/{l}"), None => n.to_string() }}
                            </button>
                        </div>
                        {(!collapsed).then(|| view! {
                            {in_col.into_iter().map(|r| {
                                let rid = r.id.clone();
                                let rid2 = r.id.clone();
                                let img = cover2.as_ref().and_then(|c| r.values.get(c)).and_then(|v| v.as_str()).filter(|u| looks_like_image(u)).map(String::from);
                                view! {
                                    <div class="kanban-card" draggable=if db.can_edit { "true" } else { "false" }
                                        class:dragging=move || dragging.get().as_deref() == Some(rid.as_str())
                                        on:dragstart=move |_| dragging.set(Some(rid2.clone()))
                                        on:click={ let id = r.id.clone(); move |_| db.open_row.set(Some(id.clone())) }>
                                        {img.map(|u| view! { <div class="card-cover" style=format!("background-image:url('{}')", u.replace('\'', "%27"))></div> })}
                                        <CardBody data=data.clone() row=r.clone() skip=gid2.clone()/>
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
                        })}
                    </div>
                }
            }).collect_view().into_any()
        }}</div>
    }
}

fn looks_like_image(u: &str) -> bool {
    let l = u.to_lowercase();
    (l.starts_with("http://") || l.starts_with("https://")) && [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".avif"].iter().any(|e| l.split(['?', '#']).next().unwrap_or("").ends_with(e))
}

/// Month grid by a date property. Click a day to add a row on it.
#[component]
fn CalendarView(db: DbCtx, rows: Memo<Vec<DbRow>>) -> impl IntoView {
    let now = js_sys::Date::new_0();
    let month = RwSignal::new((now.get_full_year() as i32, now.get_month() as i32)); // month 0..11
    let today = format!("{:04}-{:02}-{:02}", now.get_full_year(), now.get_month() + 1, now.get_date());
    let shift = move |d: i32| month.update(|(y, m)| { let t = *y * 12 + *m + d; *y = t.div_euclid(12); *m = t.rem_euclid(12); });
    view! {
        {move || {
            let d = db.data.get();
            let pid = date_prop_of(&db.view(), &d);
            if pid.is_empty() {
                return view! { <div class="empty">"Add a Date property to see rows on a calendar."</div> }.into_any();
            }
            let (y, m) = month.get();
            let first = js_sys::Date::new_with_year_month_day(y as u32, m, 1);
            let lead = (first.get_day() + 6) % 7; // weeks start on Monday
            let days_in = js_sys::Date::new_with_year_month_day(y as u32, m + 1, 0).get_date();
            let cells = ((lead + days_in) as f64 / 7.0).ceil() as u32 * 7;
            let by_day: HashMap<String, Vec<DbRow>> = rows.get().into_iter().fold(HashMap::new(), |mut acc, r| {
                if let Some(day) = r.values.get(&pid).and_then(|v| v.as_str()).map(|s| s.chars().take(10).collect::<String>()) {
                    acc.entry(day).or_default().push(r);
                }
                acc
            });
            let title = js_sys::Date::new_with_year_month_day(y as u32, m, 1);
            let opts = js_sys::Object::new();
            let _ = js_sys::Reflect::set(&opts, &"month".into(), &"long".into());
            let _ = js_sys::Reflect::set(&opts, &"year".into(), &"numeric".into());
            let label = title.to_locale_date_string("en-US", &opts).as_string().unwrap_or_default();
            let today = today.clone();
            view! {
                <div class="calendar">
                    <div class="cal-head">
                        <button class="icon-btn" aria-label="Previous month" on:click=move |_| shift(-1)><Icon name="chev-right" size=14/></button>
                        <h3>{label}</h3>
                        <button class="icon-btn" aria-label="Next month" on:click=move |_| shift(1)><Icon name="chev-right" size=14/></button>
                        <button class="btn sm ghost" on:click=move |_| { let n = js_sys::Date::new_0(); month.set((n.get_full_year() as i32, n.get_month() as i32)); }>"Today"</button>
                    </div>
                    <div class="cal-grid">
                        {["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].into_iter().map(|w| view! { <div class="cal-dow">{w}</div> }).collect_view()}
                        {(0..cells).map(|i| {
                            let day = i as i32 - lead as i32 + 1;
                            if day < 1 || day > days_in as i32 {
                                return view! { <div class="cal-cell out"></div> }.into_any();
                            }
                            let iso = format!("{:04}-{:02}-{:02}", y, m + 1, day);
                            let items = by_day.get(&iso).cloned().unwrap_or_default();
                            let (iso2, pid2) = (iso.clone(), pid.clone());
                            view! {
                                <div class="cal-cell" class:today=iso == today>
                                    <div class="cal-day">
                                        <span>{day}</span>
                                        {db.can_edit.then(|| view! {
                                            <button class="icon-btn xs cal-add" aria-label=format!("Add a row on {iso2}") on:click=move |_| {
                                                let mut mm = serde_json::Map::new();
                                                mm.insert(pid2.clone(), json!(iso2.clone()));
                                                db.add_row(mm, true);
                                            }><Icon name="plus" size=12/></button>
                                        })}
                                    </div>
                                    {items.into_iter().map(|r| {
                                        let t = title_of(&d, &r);
                                        view! { <button class="cal-item" on:click=move |_| db.open_row.set(Some(r.id.clone()))>{t}</button> }
                                    }).collect_view()}
                                </div>
                            }.into_any()
                        }).collect_view()}
                    </div>
                </div>
            }.into_any()
        }}
    }
}

fn day_number(iso: &str) -> Option<i64> {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(&format!("{}T00:00:00Z", iso.get(..10)?)));
    let t = d.get_time();
    (!t.is_nan()).then(|| (t / 86_400_000.0).floor() as i64)
}

fn iso_of_day(n: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(n as f64 * 86_400_000.0));
    format!("{:04}-{:02}-{:02}", d.get_utc_full_year(), d.get_utc_month() + 1, d.get_utc_date())
}

/// Bars from a start date to an end date (or one day). Drag a bar to move it.
#[component]
fn TimelineView(db: DbCtx, rows: Memo<Vec<DbRow>>) -> impl IntoView {
    const DAY: f64 = 30.0;
    let drag = RwSignal::new(None::<(String, f64, i64)>); // row, start x, days moved
    view! {
        {move || {
            let d = db.data.get();
            let v = db.view();
            let sp = date_prop_of(&v, &d);
            if sp.is_empty() {
                return view! { <div class="empty">"Add a Date property to see rows on a timeline."</div> }.into_any();
            }
            let ep = d.props.iter().find(|p| p.id == v.end_prop && p.kind == "date").map(|p| p.id.clone());
            let items: Vec<(DbRow, i64, i64)> = rows
                .get()
                .into_iter()
                .filter_map(|r| {
                    let s = day_number(r.values.get(&sp)?.as_str()?)?;
                    let e = ep.as_ref().and_then(|ep| r.values.get(ep)).and_then(|v| v.as_str()).and_then(day_number).filter(|e| *e >= s).unwrap_or(s);
                    Some((r, s, e))
                })
                .collect();
            if items.is_empty() {
                return view! { <div class="empty">"No rows have a date yet."</div> }.into_any();
            }
            let lo = items.iter().map(|x| x.1).min().unwrap() - 3;
            let hi = (items.iter().map(|x| x.2).max().unwrap() + 7).min(lo + 370);
            let today = (js_sys::Date::now() / 86_400_000.0).floor() as i64;
            let days = (hi - lo + 1) as usize;
            let (sp2, ep2) = (sp.clone(), ep.clone());
            view! {
                <div class="timeline" on:pointerup=move |_| {
                    let Some((rid, _, moved)) = drag.get_untracked() else { return };
                    drag.set(None);
                    if moved == 0 { db.open_row.set(Some(rid)); return; }
                    let Some(r) = db.data.get_untracked().rows.into_iter().find(|r| r.id == rid) else { return };
                    if let Some(s) = r.values.get(&sp2).and_then(|v| v.as_str()).and_then(day_number) {
                        db.set_value(&rid, &sp2, json!(iso_of_day(s + moved)));
                    }
                    if let Some(ep) = &ep2 {
                        if let Some(e) = r.values.get(ep).and_then(|v| v.as_str()).and_then(day_number) {
                            db.set_value(&rid, ep, json!(iso_of_day(e + moved)));
                        }
                    }
                } on:pointermove=move |ev: leptos::ev::PointerEvent| {
                    if let Some((rid, x0, _)) = drag.get_untracked() {
                        let moved = ((ev.client_x() as f64 - x0) / DAY).round() as i64;
                        drag.set(Some((rid, x0, moved)));
                    }
                }>
                    <div class="tl-names">
                        <div class="tl-corner muted xs">{format!("{} {}", short_month(&iso_of_day(lo)), &iso_of_day(lo)[..4])}</div>
                        {items.iter().map(|(r, _, _)| { let t = title_of(&d, r); let t2 = t.clone(); view! { <div class="tl-name truncate" title=t2>{t}</div> } }).collect_view()}
                    </div>
                    <div class="tl-scroll">
                        <div class="tl-canvas" style=format!("width:{}px", days as f64 * DAY)>
                            <div class="tl-scale">
                                {(0..days).map(|i| {
                                    let n = lo + i as i64;
                                    let iso = iso_of_day(n);
                                    let dd: u32 = iso[8..10].parse().unwrap_or(1);
                                    view! { <div class="tl-day" class:month-start=dd == 1 class:today=n == today style=format!("left:{}px;width:{DAY}px", i as f64 * DAY)>
                                        {if dd == 1 { format!("{} {dd}", short_month(&iso)) } else { dd.to_string() }}
                                    </div> }
                                }).collect_view()}
                            </div>
                            {(today >= lo && today <= hi).then(|| view! { <div class="tl-today" style=format!("left:{}px", (today - lo) as f64 * DAY + DAY / 2.0)></div> })}
                            {items.iter().map(|(r, s, e)| {
                                let rid = r.id.clone();
                                let rid2 = r.id.clone();
                                let (s, e) = (*s, *e);
                                let t = title_of(&d, r);
                                view! {
                                    <div class="tl-row">
                                        <div class="tl-bar" role="button" tabindex="0" title=format!("{t}: {} → {}", iso_of_day(s), iso_of_day(e))
                                            style=move || {
                                                let shift = drag.get().filter(|x| x.0 == rid).map(|x| x.2).unwrap_or(0);
                                                format!("left:{}px;width:{}px", (s - lo + shift) as f64 * DAY + 2.0, (e - s + 1) as f64 * DAY - 4.0)
                                            }
                                            on:pointerdown=move |ev: leptos::ev::PointerEvent| {
                                                if db.can_edit { ev.prevent_default(); drag.set(Some((rid2.clone(), ev.client_x() as f64, 0))); }
                                                else { db.open_row.set(Some(rid2.clone())); }
                                            }
                                            on:keydown={ let id = r.id.clone(); move |ev| if ev.key() == "Enter" { db.open_row.set(Some(id.clone())) } }>
                                            <span class="truncate">{t.clone()}</span>
                                        </div>
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                </div>
            }.into_any()
        }}
    }
}

fn short_month(iso: &str) -> &'static str {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    iso.get(5..7).and_then(|m| m.parse::<usize>().ok()).and_then(|m| M.get(m.wrapping_sub(1))).copied().unwrap_or("")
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
                // A summary of the row's own fields repeats the card: it lives in the table
                // and the row drawer instead.
                "ai_summary" => return None,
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
            {move || { let d = db.data.get(); let cover = db.view().cover_prop; rows.get().into_iter().map(|r| {
                let id = r.id.clone();
                let img = r.values.get(&cover).and_then(|v| v.as_str()).filter(|u| looks_like_image(u)).map(String::from);
                view! { <div class="db-card" role="button" tabindex="0" on:click=move |_| db.open_row.set(Some(id.clone()))>
                    {img.map(|u| view! { <div class="card-cover" style=format!("background-image:url('{}')", u.replace('\'', "%27"))></div> })}
                    <CardBody data=d.clone() row=r/>
                </div> }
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
                                {db.can_edit.then(|| view! { <button class="icon-btn danger" title="Delete row" on:click=move |_| { db.delete_row(&ridv.get_value()); close(); }><Icon name="trash"/></button> })}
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
