//! Collaborative block editor. Each block is an independently-synchronised contenteditable
//! (last-writer-wins per block, server-ordered), with a slash menu, markdown shortcuts,
//! floating formatting palette, collapsible headings and live presence markers.

use crate::{
    api,
    blocks_view::{hidden_by_collapse, numbering, BlockWidget, DocCtx},
    icons::Icon,
    realtime::Live,
    state::*,
};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;
use std::collections::HashMap;
use wasm_bindgen::JsCast;
use web_sys::HtmlElement;

pub const TEXT_KINDS: &[&str] = &["p", "h1", "h2", "h3", "bullet", "numbered", "todo", "toggle", "quote", "callout", "code"];

pub fn is_text(kind: &str) -> bool {
    TEXT_KINDS.contains(&kind)
}

/// Shared editor operations, cheap to copy into closures.
#[derive(Clone, Copy)]
pub struct Ed {
    pub doc: DocCtx,
    pub live: Live,
    pub focused: RwSignal<Option<String>>,
    pub slash: RwSignal<Option<SlashState>>,
    pub toolbar: RwSignal<Option<(f64, f64)>>,
    pub collapsed: RwSignal<Vec<String>>,
    pub gens: StoredValue<HashMap<String, u32>>,
    pub focus_req: RwSignal<Option<(String, bool)>>,
    pub on_comment: Callback<(String, String)>,
    pub on_task: Callback<(String, String)>,
    pub recorder: RwSignal<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlashState {
    pub block: String,
    pub filter: String,
    pub x: f64,
    pub y: f64,
    pub sel: usize,
}

impl Ed {
    pub fn page_id(&self) -> String {
        self.doc.page_id.try_get_value().unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Block> {
        self.doc.blocks.try_with_untracked(|v| v.iter().find(|b| b.id == id).cloned()).flatten()
    }

    /// Apply a block locally (replace or insert, keep sorted).
    pub fn apply_local(&self, b: Block) {
        self.doc.blocks.update(|v| {
            match v.iter_mut().find(|x| x.id == b.id) {
                Some(x) => *x = b,
                None => v.push(b),
            }
            v.sort_by(|a, b| a.pos.partial_cmp(&b.pos).unwrap_or(std::cmp::Ordering::Equal));
        });
    }

    pub fn upsert(&self, mut b: Block) {
        b.ts = 0; // server orders writes (LWW by arrival)
        self.apply_local(b.clone());
        self.live.send(&WsMsg::Block { from: String::new(), block: b });
    }

    pub fn delete(&self, id: &str) {
        self.doc.blocks.update(|v| v.retain(|b| b.id != id));
        self.live.send(&WsMsg::BlockDel { from: String::new(), id: id.to_string() });
    }

    /// Debounced send of a text edit (local state updates immediately).
    pub fn edit_text(&self, id: &str, html: String) {
        let Some(mut b) = self.get(id) else { return };
        if b.text == html {
            return;
        }
        b.text = html;
        self.apply_local(b);
        let mut gen = 0;
        self.gens.update_value(|m| {
            let e = m.entry(id.to_string()).or_insert(0);
            *e += 1;
            gen = *e;
        });
        let me = *self;
        let id = id.to_string();
        set_timeout(
            move || {
                if me.gens.try_with_value(|m| m.get(&id).cloned()).flatten() == Some(gen) {
                    me.flush(&id);
                }
            },
            std::time::Duration::from_millis(250),
        );
    }

    pub fn flush(&self, id: &str) {
        self.gens.try_update_value(|m| {
            m.insert(id.to_string(), m.get(id).cloned().unwrap_or(0) + 1);
        });
        if let Some(b) = self.get(id) {
            self.live.send(&WsMsg::Block { from: String::new(), block: b });
        }
    }

    /// Move a block and what's nested in it to just after `target` and its nested blocks,
    /// on `target`'s level.
    pub fn move_after(&self, src: &str, target: &str) {
        let plan = self.doc.blocks.with_untracked(|v| {
            let s = v.iter().position(|b| b.id == src)?;
            let t = v.iter().position(|b| b.id == target)?;
            let s_end = outline::subtree_end(v, s);
            if t >= s && t < s_end {
                return None; // into itself
            }
            let t_end = outline::subtree_end(v, t);
            let after = v[t_end - 1].pos;
            let before = v.get(t_end).filter(|b| b.id != src).map(|b| b.pos);
            let delta = outline::indent(&v[t]) as i64 - outline::indent(&v[s]) as i64;
            Some((v[s..s_end].to_vec(), after, before, delta))
        });
        let Some((moving, after, before, delta)) = plan else { return };
        let n = moving.len() as f64;
        let hi = before.unwrap_or(after + 1024.0 * (n + 1.0));
        let step = (hi - after) / (n + 1.0);
        for (k, mut b) in moving.into_iter().enumerate() {
            b.pos = after + step * (k as f64 + 1.0);
            let d = (outline::indent(&b) as i64 + delta).max(0) as usize;
            outline::set_indent(&mut b.props, d);
            self.upsert(b);
        }
    }

    /// Move a block (with what's nested in it) one level in or out. Returns false when
    /// that isn't possible.
    pub fn shift(&self, id: &str, deeper: bool) -> bool {
        let changes = self.doc.blocks.with_untracked(|v| {
            let Some(i) = v.iter().position(|b| b.id == id) else { return vec![] };
            outline::shift(v, i, deeper).into_iter().map(|(j, n)| (v[j].clone(), n)).collect::<Vec<_>>()
        });
        if changes.is_empty() {
            return false;
        }
        for (mut b, n) in changes {
            outline::set_indent(&mut b.props, n);
            self.upsert(b);
        }
        true
    }

    pub fn neighbors(&self, id: &str) -> (Option<Block>, Option<Block>) {
        self.doc.blocks.with_untracked(|v| {
            let i = v.iter().position(|b| b.id == id);
            match i {
                Some(i) => (if i > 0 { v.get(i - 1).cloned() } else { None }, v.get(i + 1).cloned()),
                None => (None, None),
            }
        })
    }

    pub fn insert_after(&self, after: Option<&str>, kind: &str, html: &str, props: serde_json::Value) -> String {
        let (pos_a, pos_b) = match after {
            Some(id) => {
                let cur = self.get(id).map(|b| b.pos);
                let (_, next) = self.neighbors(id);
                (cur, next.map(|b| b.pos))
            }
            None => (self.doc.blocks.with_untracked(|v| v.last().map(|b| b.pos)), None),
        };
        let b = Block {
            id: uid(),
            page_id: self.page_id(),
            pos: text::pos_between(pos_a, pos_b),
            kind: kind.into(),
            text: html.into(),
            props,
            ts: 0,
            updated_by: String::new(),
        };
        let id = b.id.clone();
        self.upsert(b);
        id
    }

    pub fn focus(&self, id: &str, at_end: bool) {
        self.focus_req.set(Some((id.to_string(), at_end)));
    }
}

// ------------------------------------------------------------------ DOM helpers

fn selection() -> Option<web_sys::Selection> {
    window().get_selection().ok().flatten()
}

fn caret_at_start(el: &HtmlElement) -> bool {
    let Some(sel) = selection() else { return false };
    if sel.range_count() == 0 || !sel.is_collapsed() {
        return false;
    }
    let Ok(r) = sel.get_range_at(0) else { return false };
    let Ok(pre) = document().create_range() else { return false };
    let _ = pre.select_node_contents(el);
    let _ = pre.set_end(&r.start_container().unwrap(), r.start_offset().unwrap_or(0));
    String::from(pre.to_string()).is_empty()
}

fn caret_at_end(el: &HtmlElement) -> bool {
    let Some(sel) = selection() else { return false };
    if sel.range_count() == 0 || !sel.is_collapsed() {
        return false;
    }
    let Ok(r) = sel.get_range_at(0) else { return false };
    let Ok(post) = document().create_range() else { return false };
    let _ = post.select_node_contents(el);
    let _ = post.set_start(&r.end_container().unwrap(), r.end_offset().unwrap_or(0));
    String::from(post.to_string()).is_empty()
}

pub fn place_caret(el: &HtmlElement, at_end: bool) {
    let _ = el.focus();
    if let (Some(sel), Ok(r)) = (selection(), document().create_range()) {
        let _ = r.select_node_contents(el);
        r.collapse_with_to_start(!at_end);
        let _ = sel.remove_all_ranges();
        let _ = sel.add_range(&r);
    }
}

/// Split the element's HTML at the caret: (before, after). Mutates the element to hold `before`.
fn split_at_caret(el: &HtmlElement) -> (String, String) {
    let Some(sel) = selection() else { return (el.inner_html(), String::new()) };
    if sel.range_count() == 0 {
        return (el.inner_html(), String::new());
    }
    let Ok(r) = sel.get_range_at(0) else { return (el.inner_html(), String::new()) };
    let _ = r.delete_contents();
    let Ok(after) = document().create_range() else { return (el.inner_html(), String::new()) };
    let _ = after.set_start(&r.end_container().unwrap(), r.end_offset().unwrap_or(0));
    let _ = after.set_end(el, el.child_nodes().length());
    let frag = after.extract_contents().ok();
    let tmp = document().create_element("div").unwrap();
    if let Some(f) = frag {
        let _ = tmp.append_child(&f);
    }
    (clean_html(&el.inner_html()), clean_html(&tmp.inner_html()))
}

fn clean_html(s: &str) -> String {
    let t = s.trim();
    if t == "<br>" || t.is_empty() {
        String::new()
    } else {
        s.to_string()
    }
}

pub fn exec(cmd: &str, value: &str) {
    if let Ok(doc) = document().dyn_into::<web_sys::HtmlDocument>() {
        let _ = doc.exec_command_with_show_ui_and_value(cmd, false, value);
    }
}

fn selected_text() -> String {
    selection().and_then(|s| s.to_string().as_string()).unwrap_or_default()
}

fn caret_rect() -> Option<(f64, f64)> {
    let sel = selection()?;
    if sel.range_count() == 0 {
        return None;
    }
    let r = sel.get_range_at(0).ok()?;
    let rect = r.get_bounding_client_rect();
    if rect.width() == 0.0 && rect.height() == 0.0 {
        let el = r.start_container().ok()?.dyn_into::<web_sys::Element>().ok()?;
        let rr = el.get_bounding_client_rect();
        return Some((rr.left(), rr.bottom()));
    }
    Some((rect.left(), rect.bottom()))
}

// ------------------------------------------------------------------ slash commands

pub struct SlashItem {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub icon: &'static str,
}

pub const SLASH: &[SlashItem] = &[
    SlashItem { key: "p", label: "Text", hint: "Plain paragraph", icon: "¶" },
    SlashItem { key: "h1", label: "Heading 1", hint: "Big section heading", icon: "H1" },
    SlashItem { key: "h2", label: "Heading 2", hint: "Medium heading", icon: "H2" },
    SlashItem { key: "h3", label: "Heading 3", hint: "Small heading", icon: "H3" },
    SlashItem { key: "bullet", label: "Bulleted list", hint: "Simple list", icon: "•" },
    SlashItem { key: "numbered", label: "Numbered list", hint: "Ordered steps", icon: "1." },
    SlashItem { key: "todo", label: "To-do", hint: "Track tasks", icon: "☑" },
    SlashItem { key: "toggle", label: "Toggle list", hint: "Hide content inside", icon: "▸" },
    SlashItem { key: "columns", label: "Columns", hint: "Two columns side by side", icon: "▥" },
    SlashItem { key: "quote", label: "Quote", hint: "Capture a quote", icon: "❝" },
    SlashItem { key: "callout", label: "Callout", hint: "Highlight info", icon: "💡" },
    SlashItem { key: "code", label: "Code", hint: "Code snippet", icon: "</>" },
    SlashItem { key: "divider", label: "Divider", hint: "Visual separator", icon: "—" },
    SlashItem { key: "image", label: "Image", hint: "Upload an image", icon: "🖼" },
    SlashItem { key: "video", label: "Video message", hint: "Record screen or camera", icon: "🎥" },
    SlashItem { key: "embed", label: "Embed / link", hint: "YouTube, Loom, Figma, any URL", icon: "🔗" },
    SlashItem { key: "status", label: "Status", hint: "Status lozenge macro", icon: "🏷" },
    SlashItem { key: "children", label: "Child pages", hint: "List pages under this one", icon: "🗂" },
    SlashItem { key: "toc", label: "Table of contents", hint: "Headings on this page", icon: "📑" },
    SlashItem { key: "date", label: "Date", hint: "Today's date", icon: "📅" },
    SlashItem { key: "ai-draft", label: "AI: draft", hint: "Generate content from a prompt", icon: "✨" },
    SlashItem { key: "ai-summary", label: "AI: summarize page", hint: "Insert a TL;DR", icon: "🧠" },
    SlashItem { key: "ai-chart", label: "AI: chart from text", hint: "Numbers → chart", icon: "📊" },
    SlashItem { key: "ai-flow", label: "AI: flow from text", hint: "Steps → process diagram", icon: "🔀" },
];

pub fn slash_filtered(filter: &str) -> Vec<&'static SlashItem> {
    let f = filter.to_lowercase();
    let ai = ctx().ai_enabled_untracked();
    SLASH
        .iter()
        .filter(|s| ai || !s.key.starts_with("ai-"))
        .filter(|s| f.is_empty() || s.label.to_lowercase().contains(&f) || s.key.contains(&f))
        .collect()
}

/// Convert "# Heading\n- item\n…" text into blocks.
pub fn lines_to_blocks(text: &str) -> Vec<(String, String, serde_json::Value)> {
    let mut out = vec![];
    for line in text.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() || l.trim_start().starts_with("```") {
            continue;
        }
        let esc = |s: &str| {
            let e = text::escape_html(s.trim());
            // **bold** → <b>
            let mut res = String::new();
            for (i, part) in e.split("**").enumerate() {
                if i % 2 == 1 {
                    res.push_str(&format!("<b>{part}</b>"));
                } else {
                    res.push_str(part);
                }
            }
            res
        };
        let t = l.trim_start();
        let (kind, rest, props) = if let Some(r) = t.strip_prefix("### ") {
            ("h3", r, json!({}))
        } else if let Some(r) = t.strip_prefix("## ") {
            ("h2", r, json!({}))
        } else if let Some(r) = t.strip_prefix("# ") {
            ("h1", r, json!({}))
        } else if let Some(r) = t.strip_prefix("[ ] ").or_else(|| t.strip_prefix("- [ ] ")) {
            ("todo", r, json!({"checked": false}))
        } else if let Some(r) = t.strip_prefix("[x] ").or_else(|| t.strip_prefix("- [x] ")) {
            ("todo", r, json!({"checked": true}))
        } else if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("• ")) {
            ("bullet", r, json!({}))
        } else if let Some(r) = t.strip_prefix("> ") {
            ("quote", r, json!({}))
        } else if t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) && t.contains(". ") && t.find(". ").unwrap() <= 3 {
            ("numbered", &t[t.find(". ").unwrap() + 2..], json!({}))
        } else {
            ("p", t, json!({}))
        };
        out.push((kind.to_string(), esc(rest), props));
    }
    out
}

pub fn insert_lines_after(ed: Ed, after: &str, text: &str) {
    let mut cur = after.to_string();
    for (k, html, props) in lines_to_blocks(text) {
        cur = ed.insert_after(Some(&cur), &k, &html, props);
    }
}

fn run_slash(ed: Ed, block_id: String, key: &str) {
    ed.slash.set(None);
    let Some(mut b) = ed.get(&block_id) else { return };
    let el = document().get_element_by_id(&format!("e-{block_id}")).and_then(|e| e.dyn_into::<HtmlElement>().ok());
    // strip the "/filter" text the user typed
    let cleaned = {
        let t = b.text.clone();
        match t.rfind('/') {
            Some(i) => clean_html(&t[..i]),
            None => t,
        }
    };
    b.text = cleaned.clone();
    if let Some(el) = &el {
        el.set_inner_html(&cleaned);
    }
    let empty = text::strip_html(&cleaned).trim().is_empty();
    let set_widget = |kind: &str, props: serde_json::Value| {
        let mut nb = b.clone();
        if empty {
            nb.kind = kind.into();
            nb.text = String::new();
            nb.props = props;
            ed.upsert(nb.clone());
            let next = ed.insert_after(Some(&nb.id), "p", "", json!({}));
            ed.focus(&next, false);
        } else {
            ed.upsert(nb.clone());
            let w = ed.insert_after(Some(&nb.id), kind, "", props);
            let next = ed.insert_after(Some(&w), "p", "", json!({}));
            ed.focus(&next, false);
        }
    };
    match key {
        k if is_text(k) => {
            let ind = outline::indent(&b);
            b.kind = k.into();
            b.props = match k {
                "todo" => json!({"checked": false}),
                "callout" => json!({"tone": "info", "emoji": "💡"}),
                _ => json!({}),
            };
            outline::set_indent(&mut b.props, ind);
            ed.upsert(b.clone());
            ed.focus(&b.id, true);
        }
        "divider" => set_widget("divider", json!({})),
        "columns" => {
            // columns > column > text, twice
            let d = outline::indent(&b);
            let at = |n: usize| {
                let mut p = json!({});
                outline::set_indent(&mut p, d + n);
                p
            };
            let first_after = if empty {
                let mut nb = b.clone();
                nb.kind = "columns".into();
                nb.text = String::new();
                nb.props = at(0);
                ed.upsert(nb.clone());
                nb.id
            } else {
                ed.upsert(b.clone());
                ed.insert_after(Some(&b.id), "columns", "", at(0))
            };
            let c1 = ed.insert_after(Some(&first_after), "column", "", at(1));
            let t1 = ed.insert_after(Some(&c1), "p", "", at(2));
            let c2 = ed.insert_after(Some(&t1), "column", "", at(1));
            ed.insert_after(Some(&c2), "p", "", at(2));
            ed.focus(&t1, false);
        }
        "embed" => set_widget("embed", json!({})),
        "status" => set_widget("macro", json!({"macro": "status", "value": "In progress", "color": "blue"})),
        "children" => set_widget("macro", json!({"macro": "children"})),
        "toc" => set_widget("macro", json!({"macro": "toc"})),
        "date" => {
            let d = js_sys::Date::new_0();
            let s = format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date());
            set_widget("macro", json!({"macro": "date", "value": s}))
        }
        "image" => pick_image(ed, b.id.clone()),
        "video" => {
            ed.upsert(b.clone());
            ed.recorder.set(true);
        }
        "ai-draft" => {
            ed.upsert(b.clone());
            let Some(p) = prompt("What should I draft? (e.g. “launch plan for the mobile app”)", "") else { return };
            let after = b.id.clone();
            spawn(async move {
                ctx().toast("info", "✨ Drafting…");
                let r: AiResp = api::post("/api/ai", &AiReq { op: "draft".into(), prompt: p, ..Default::default() }).await?;
                insert_lines_after(ed, &after, &r.text);
                Ok(())
            });
        }
        "ai-summary" => {
            ed.upsert(b.clone());
            let after = b.id.clone();
            let pid = ed.page_id();
            spawn(async move {
                let r: AiResp = api::post("/api/ai", &AiReq { op: "summarize".into(), page_id: Some(pid), ..Default::default() }).await?;
                let html = text::escape_html(&r.text).replace('\n', "<br>");
                ed.insert_after(Some(&after), "callout", &format!("<b>TL;DR</b> {html}"), json!({"tone": "info", "emoji": "🧠"}));
                Ok(())
            });
        }
        "ai-chart" | "ai-flow" => {
            ed.upsert(b.clone());
            let label = if key == "ai-chart" { "Paste data (e.g. “Q1: 120, Q2: 180”)" } else { "Describe the steps (one per line, or “do X then Y”)" };
            // default to text of the previous block
            let (prev, _) = ed.neighbors(&b.id);
            let seed = prev.map(|p| text::strip_html(&p.text)).unwrap_or_default();
            let Some(t) = prompt(label, &seed) else { return };
            let op = if key == "ai-chart" { "chart" } else { "flow" };
            let after = b.id.clone();
            spawn(async move {
                let r: AiResp = api::post("/api/ai", &AiReq { op: op.into(), text: t, ..Default::default() }).await?;
                ed.insert_after(Some(&after), op, "", r.data);
                Ok(())
            });
        }
        _ => {}
    }
}

fn pick_image(ed: Ed, after: String) {
    let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
    input.set_type("file");
    input.set_accept("image/*");
    let inp = input.clone();
    let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
        let Some(f) = inp.files().and_then(|l| l.get(0)) else { return };
        let after = after.clone();
        spawn(async move {
            let m = api::upload(&f, &f.name(), &f.type_(), None).await?;
            let id = ed.insert_after(Some(&after), "image", "", json!({"media_id": m.id, "caption": ""}));
            let _ = id;
            Ok(())
        });
    });
    input.set_onchange(Some(cb.as_ref().unchecked_ref()));
    cb.forget();
    input.click();
}

// ------------------------------------------------------------------ editor component

#[component]
pub fn Editor(ed: Ed, can_edit: bool) -> impl IntoView {
    let nums = Memo::new(move |_| {
        let v = ed.doc.blocks.get();
        let n = numbering(&v);
        v.iter().zip(n).map(|(b, n)| (b.id.clone(), n)).collect::<HashMap<_, _>>()
    });
    let hidden = Memo::new(move |_| {
        let v = ed.doc.blocks.get();
        let h = hidden_by_collapse(&v, &ed.collapsed.get());
        v.iter().zip(h).filter(|(_, h)| *h).map(|(b, _)| b.id.clone()).collect::<Vec<_>>()
    });
    // focus requests (after a new block renders)
    Effect::new(move |_| {
        if let Some((id, at_end)) = ed.focus_req.get() {
            request_animation_frame(move || {
                if let Some(el) = document().get_element_by_id(&format!("e-{id}")).and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
                    place_caret(&el, at_end);
                }
            });
        }
    });
    let check_selection = move || {
        if !can_edit {
            return;
        }
        let sel = selection();
        let has = sel.as_ref().map(|s| !s.is_collapsed() && s.range_count() > 0).unwrap_or(false);
        if has {
            if let Some(r) = sel.and_then(|s| s.get_range_at(0).ok()) {
                let rect = r.get_bounding_client_rect();
                ed.toolbar.set(Some((rect.left() + rect.width() / 2.0, rect.top())));
                return;
            }
        }
        ed.toolbar.set(None);
    };
    let add_end = move |_| {
        let last = ed.doc.blocks.with_untracked(|v| v.last().cloned());
        match last {
            Some(b) if is_text(&b.kind) && text::strip_html(&b.text).trim().is_empty() => ed.focus(&b.id, true),
            _ => {
                let id = ed.insert_after(None, "p", "", json!({}));
                ed.focus(&id, false);
            }
        }
    };
    view! {
        <div class="doc editing" on:mouseup=move |_| check_selection() on:keyup=move |_| check_selection()>
            <For each=move || ed.doc.blocks.get() key=|b| b.id.clone() let:b>
                <BlockRow ed=ed id=b.id.clone() can_edit=can_edit nums=nums hidden=hidden/>
            </For>
            {can_edit.then(|| view! { <div class="doc-tail" on:click=add_end><span class="muted">"Click to add a block, or type / for commands"</span></div> })}
        </div>
        <SlashMenu ed=ed/>
        <FormatToolbar ed=ed/>
    }
}

#[component]
fn BlockRow(ed: Ed, id: String, can_edit: bool, nums: Memo<HashMap<String, usize>>, hidden: Memo<Vec<String>>) -> impl IntoView {
    let idv = StoredValue::new(id.clone());
    let data = Memo::new(move |_| ed.doc.blocks.with(|v| v.iter().find(|b| b.id == idv.get_value()).cloned()));
    let kind = Memo::new(move |_| data.get().map(|b| b.kind).unwrap_or_default());
    let peers_here = Memo::new(move |_| {
        let me = ed.live.cid.get();
        ed.live.peers.get().into_iter().filter(|p| p.cid != me && p.block.as_deref() == Some(idv.get_value().as_str())).collect::<Vec<_>>()
    });
    let is_hidden = move || hidden.get().contains(&idv.get_value());
    let is_heading = move || matches!(kind.get().as_str(), "h1" | "h2" | "h3");
    let is_toggle_heading = move || data.get().map(|b| outline::is_heading(&b.kind) && outline::is_toggle(&b)).unwrap_or(false);
    let depth = move || data.get().map(|b| outline::indent(&b)).unwrap_or(0);
    let color = move || data.get().and_then(|b| b.props["color"].as_str().map(|c| format!(" bc-{c}"))).unwrap_or_default();
    let drag_over = RwSignal::new(false);
    view! {
        <div class=move || format!("blk blk-{}{}", kind.get(), color()) id=format!("b-{}", id)
            class:hidden=is_hidden
            class:peer-editing=move || !peers_here.get().is_empty()
            class:drag-over=move || drag_over.get()
            style=move || format!("--indent:{};{}", depth(), peers_here.get().first().map(|p| format!("--peer:{}", p.color)).unwrap_or_default())
            on:dragover=move |ev| { if can_edit { ev.prevent_default(); drag_over.set(true); } }
            on:dragleave=move |_| drag_over.set(false)
            on:drop=move |ev| {
                ev.prevent_default();
                drag_over.set(false);
                let Some(src) = ev.data_transfer().and_then(|d| d.get_data("text/codex-block").ok()) else { return };
                let target = idv.get_value();
                if src.is_empty() || src == target { return; }
                ed.move_after(&src, &target);
            }
        >
            {can_edit.then(|| view! {
                <div class="blk-handle" draggable="true" title="Drag to move · click for options"
                    on:dragstart=move |ev| { if let Some(dt) = ev.data_transfer() { let _ = dt.set_data("text/codex-block", &idv.get_value()); } }
                    on:click=move |_| {
                        let id = idv.get_value();
                        if confirm("Delete this block?") { ed.delete(&id); }
                    }>
                    <Icon name="drag" size=14/>
                </div>
            })}
            <Show when=is_heading>
                <button class="collapse-btn" class:collapsed=move || ed.collapsed.get().contains(&idv.get_value()) != is_toggle_heading()
                    on:click=move |_| { let id = idv.get_value(); ed.collapsed.update(|c| if c.contains(&id) { c.retain(|x| x != &id) } else { c.push(id.clone()) }); }>
                    <Icon name="chev-down" size=14/>
                </button>
            </Show>
            {move || {
                let k = kind.get();
                if k.is_empty() { return ().into_any(); }
                if is_text(&k) {
                    view! { <TextBlock ed=ed id=idv.get_value() kind=k can_edit=can_edit data=data nums=nums/> }.into_any()
                } else {
                    let b = data.get_untracked().unwrap_or_default();
                    let cb = Callback::new(move |nb: Block| ed.upsert(nb));
                    view! { <div class="widget" contenteditable="false"><BlockWidget block=b editable=can_edit on_change=cb/></div> }.into_any()
                }
            }}
            {move || peers_here.get().into_iter().take(1).map(|p| view! { <span class="peer-tag" style=format!("background:{}", p.color)>{p.name.clone()}</span> }).collect_view()}
        </div>
    }
}

#[component]
fn TextBlock(ed: Ed, id: String, kind: String, can_edit: bool, data: Memo<Option<Block>>, nums: Memo<HashMap<String, usize>>) -> impl IntoView {
    let el_ref = NodeRef::<leptos::html::Div>::new();
    let idv = StoredValue::new(id.clone());
    // keep DOM in sync with remote/local state unless the user is typing in it
    Effect::new(move |_| {
        let text = data.get().map(|b| b.text).unwrap_or_default();
        if let Some(el) = el_ref.get() {
            let el: HtmlElement = el.into();
            let focused = document().active_element().map(|a| a.is_same_node(Some(&el))).unwrap_or(false);
            if !focused && el.inner_html() != text {
                el.set_inner_html(&text);
            }
        }
    });
    let on_input = move |_| {
        let Some(el) = el_ref.get_untracked() else { return };
        let el: HtmlElement = el.into();
        let html = clean_html(&el.inner_html());
        let plain = el.inner_text();
        let id = idv.get_value();
        // slash menu
        if let Some(i) = plain.rfind('/') {
            let after = &plain[i + 1..];
            let before_ok = i == 0 || plain[..i].ends_with(char::is_whitespace);
            if before_ok && !after.contains(' ') && after.len() <= 20 {
                let (x, y) = caret_rect().unwrap_or((0.0, 0.0));
                let prev_sel = ed.slash.get_untracked().filter(|s| s.block == id).map(|s| s.sel).unwrap_or(0);
                ed.slash.set(Some(SlashState { block: id.clone(), filter: after.to_string(), x, y, sel: prev_sel.min(slash_filtered(after).len().saturating_sub(1)) }));
            } else if ed.slash.get_untracked().is_some() {
                ed.slash.set(None);
            }
        } else if ed.slash.get_untracked().is_some() {
            ed.slash.set(None);
        }
        // markdown shortcuts at the start of a paragraph
        if let Some(b) = ed.get(&id) {
            if b.kind == "p" {
                let shortcuts: [(&str, &str); 9] = [("# ", "h1"), ("## ", "h2"), ("### ", "h3"), ("- ", "bullet"), ("* ", "bullet"), ("1. ", "numbered"), ("[] ", "todo"), ("> ", "quote"), ("``` ", "code")];
                let norm = plain.replace('\u{a0}', " ");
                for (pfx, k) in shortcuts {
                    if norm.starts_with(pfx) {
                        let rest = text::escape_html(&norm[pfx.len()..]);
                        let mut nb = b.clone();
                        nb.kind = k.into();
                        nb.text = rest.clone();
                        nb.props = if k == "todo" { json!({"checked": false}) } else { json!({}) };
                        ed.upsert(nb);
                        ed.focus(&id, true);
                        return;
                    }
                }
            }
        }
        ed.edit_text(&id, html);
    };
    let on_keydown = move |ev: web_sys::KeyboardEvent| {
        let Some(el) = el_ref.get_untracked() else { return };
        let el: HtmlElement = el.into();
        let id = idv.get_value();
        let Some(b) = ed.get(&id) else { return };
        // slash menu navigation
        if let Some(s) = ed.slash.get_untracked().filter(|s| s.block == id) {
            let items = slash_filtered(&s.filter);
            match ev.key().as_str() {
                "ArrowDown" => {
                    ev.prevent_default();
                    ed.slash.update(|x| if let Some(x) = x { x.sel = (x.sel + 1).min(items.len().saturating_sub(1)) });
                    return;
                }
                "ArrowUp" => {
                    ev.prevent_default();
                    ed.slash.update(|x| if let Some(x) = x { x.sel = x.sel.saturating_sub(1) });
                    return;
                }
                "Enter" | "Tab" => {
                    ev.prevent_default();
                    if let Some(item) = items.get(s.sel) {
                        ed.edit_text(&id, clean_html(&el.inner_html()));
                        run_slash(ed, id.clone(), item.key);
                    }
                    return;
                }
                "Escape" => {
                    ed.slash.set(None);
                    return;
                }
                _ => {}
            }
        }
        let key = ev.key();
        if key == "Tab" && b.kind != "code" {
            ev.prevent_default();
            ed.flush(&id);
            ed.shift(&id, !ev.shift_key());
            ed.focus(&id, true);
            return;
        }
        if key == "Enter" && !ev.shift_key() {
            if b.kind == "code" && !(ev.meta_key() || ev.ctrl_key()) {
                ev.prevent_default();
                exec("insertText", "\n");
                return;
            }
            ev.prevent_default();
            let list = matches!(b.kind.as_str(), "bullet" | "numbered" | "todo" | "toggle");
            if list && text::strip_html(&el.inner_html()).trim().is_empty() {
                // an empty nested item moves out a level; an empty top-level one ends the list
                if outline::indent(&b) > 0 && ed.shift(&id, false) {
                    ed.focus(&id, false);
                    return;
                }
                let mut nb = b.clone();
                nb.kind = "p".into();
                let ind = outline::indent(&b);
                nb.props = json!({});
                outline::set_indent(&mut nb.props, ind);
                ed.upsert(nb);
                ed.focus(&id, false);
                return;
            }
            let (before, after) = split_at_caret(&el);
            let mut cur = b.clone();
            cur.text = before;
            ed.flush(&id);
            ed.upsert(cur);
            // the new line goes after what's nested in this block when that's hidden (a closed
            // toggle), else first inside it, else right after it
            let last_kid = ed.doc.blocks.with_untracked(|v| {
                let i = v.iter().position(|x| x.id == id)?;
                outline::has_children(v, i).then(|| v[outline::subtree_end(v, i) - 1].id.clone())
            });
            let closed = outline::is_toggle(&b) && !ed.collapsed.get_untracked().contains(&id);
            let same = if list { b.kind.as_str() } else { "p" };
            let (anchor, depth, next_kind) = match last_kid {
                Some(last) if closed => (last, outline::indent(&b), same),
                Some(_) => (id.clone(), outline::indent(&b) + 1, if b.kind == "toggle" { "p" } else { same }),
                None => (id.clone(), outline::indent(&b), same),
            };
            let mut props = if next_kind == "todo" { json!({"checked": false}) } else { json!({}) };
            outline::set_indent(&mut props, depth);
            let nid = ed.insert_after(Some(&anchor), next_kind, &after, props);
            ed.focus(&nid, false);
            return;
        }
        if key == "Backspace" && caret_at_start(&el) {
            let sel_empty = selection().map(|s| s.is_collapsed()).unwrap_or(true);
            if !sel_empty {
                return;
            }
            if b.kind == "p" && outline::indent(&b) > 0 {
                ev.prevent_default();
                ed.shift(&id, false);
                ed.focus(&id, false);
                return;
            }
            if b.kind != "p" {
                ev.prevent_default();
                let mut nb = b.clone();
                nb.kind = "p".into();
                let ind = outline::indent(&b);
                nb.props = json!({});
                outline::set_indent(&mut nb.props, ind);
                nb.text = clean_html(&el.inner_html());
                ed.upsert(nb);
                ed.focus(&id, false);
                return;
            }
            let (prev, _) = ed.neighbors(&id);
            if let Some(mut p) = prev {
                ev.prevent_default();
                if is_text(&p.kind) {
                    p.text = format!("{}{}", p.text, clean_html(&el.inner_html()));
                    let pid = p.id.clone();
                    ed.delete(&id);
                    ed.upsert(p.clone());
                    if let Some(pel) = document().get_element_by_id(&format!("e-{pid}")).and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
                        pel.set_inner_html(&p.text);
                    }
                    ed.focus(&pid, true);
                } else if text::strip_html(&el.inner_html()).is_empty() {
                    ed.delete(&id);
                    ed.delete(&p.id);
                }
            }
            return;
        }
        if key == "ArrowUp" && caret_at_start(&el) {
            if let (Some(p), _) = ed.neighbors(&id) {
                if is_text(&p.kind) {
                    ev.prevent_default();
                    ed.focus(&p.id, true);
                }
            }
        }
        if key == "ArrowDown" && caret_at_end(&el) {
            if let (_, Some(n)) = ed.neighbors(&id) {
                if is_text(&n.kind) {
                    ev.prevent_default();
                    ed.focus(&n.id, false);
                }
            }
        }
        if (ev.meta_key() || ev.ctrl_key()) && key.eq_ignore_ascii_case("k") && !selected_text().is_empty() {
            ev.prevent_default();
            ev.stop_propagation();
            if let Some(url) = prompt("Link URL", "https://") {
                exec("createLink", &url);
            }
        }
    };
    let on_paste = move |ev: web_sys::ClipboardEvent| {
        let Some(text) = ev.clipboard_data().and_then(|d| d.get_data("text/plain").ok()) else { return };
        ev.prevent_default();
        let id = idv.get_value();
        let trimmed = text.trim();
        let is_url = (trimmed.starts_with("https://") || trimmed.starts_with("http://")) && !trimmed.contains(char::is_whitespace);
        let cur_empty = ed.get(&id).map(|b| text::strip_html(&b.text).trim().is_empty()).unwrap_or(false);
        if is_url && cur_empty {
            // live link unfurl
            let url = trimmed.to_string();
            let mut b = ed.get(&id).unwrap();
            spawn(async move {
                let meta = api::get::<Unfurl>(&format!("/api/unfurl?url={}", api::enc(&url))).await.unwrap_or(Unfurl { url: url.clone(), title: url.clone(), ..Default::default() });
                b.kind = "embed".into();
                b.text = String::new();
                b.props = serde_json::to_value(meta).unwrap_or(json!({"url": url}));
                ed.upsert(b.clone());
                let n = ed.insert_after(Some(&b.id), "p", "", json!({}));
                ed.focus(&n, false);
                Ok(())
            });
            return;
        }
        let mut lines = text.lines();
        if let Some(first) = lines.next() {
            exec("insertText", first);
        }
        let rest: Vec<&str> = lines.collect();
        if !rest.is_empty() {
            let el: HtmlElement = el_ref.get_untracked().unwrap().into();
            ed.edit_text(&id, clean_html(&el.inner_html()));
            ed.flush(&id);
            insert_lines_after(ed, &id, &rest.join("\n"));
        }
    };
    let on_focus = move |_| {
        let Some(id) = idv.try_get_value() else { return };
        ed.focused.set(Some(id.clone()));
        ed.live.send(&WsMsg::Presence { from: String::new(), block: Some(id), x: None, y: None });
    };
    let on_blur = move |_| {
        // blur also fires while the editor is being torn down
        let Some(id) = idv.try_get_value() else { return };
        ed.flush(&id);
        // let slash-menu clicks land before hiding
        set_timeout(move || {
            if ed.focused.try_get_untracked().flatten().as_deref() == Some(id.as_str()) {
                ed.focused.set(None);
            }
        }, std::time::Duration::from_millis(200));
    };
    let placeholder = match kind.as_str() {
        "h1" => "Heading 1",
        "h2" => "Heading 2",
        "h3" => "Heading 3",
        "todo" => "To-do",
        "quote" => "Quote",
        "code" => "Code",
        "callout" => "Callout",
        "bullet" | "numbered" => "List item",
        "toggle" => "Toggle",
        _ => "Type '/' for commands",
    };
    let editable = view! {
        <div class=format!("editable ed-{kind}") id=format!("e-{}", id) node_ref=el_ref contenteditable=if can_edit { "true" } else { "false" }
            spellcheck=if kind == "code" { "false" } else { "true" }
            data-placeholder=placeholder on:input=on_input on:keydown=on_keydown on:paste=on_paste on:focus=on_focus on:blur=on_blur></div>
    };
    let wrap = match kind.as_str() {
        "bullet" => view! { <div class="li"><span class="bullet">"•"</span>{editable}</div> }.into_any(),
        "numbered" => view! { <div class="li"><span class="num">{move || format!("{}.", nums.get().get(&idv.get_value()).cloned().unwrap_or(1))}</span>{editable}</div> }.into_any(),
        "todo" => {
            let checked = move || data.get().map(|b| b.props["checked"].as_bool().unwrap_or(false)).unwrap_or(false);
            view! {
                <div class="li todo" class:done=checked>
                    <input type="checkbox" prop:checked=checked disabled=!can_edit on:change=move |_| {
                        if let Some(mut b) = ed.get(&idv.get_value()) {
                            let c = b.props["checked"].as_bool().unwrap_or(false);
                            b.props["checked"] = json!(!c);
                            ed.upsert(b);
                        }
                    }/>
                    {editable}
                </div>
            }
            .into_any()
        }
        "callout" => {
            let emoji = move || data.get().and_then(|b| b.props["emoji"].as_str().map(String::from)).unwrap_or_else(|| "💡".into());
            let tone = move || data.get().and_then(|b| b.props["tone"].as_str().map(String::from)).unwrap_or_else(|| "info".into());
            view! {
                <div class=move || format!("callout {}", tone())>
                    <button class="callout-emoji" title="Change style" on:click=move |_| {
                        if !can_edit { return; }
                        if let Some(mut b) = ed.get(&idv.get_value()) {
                            let tones = [("info", "💡"), ("success", "✅"), ("warning", "⚠️"), ("danger", "🚨")];
                            let cur = b.props["tone"].as_str().unwrap_or("info").to_string();
                            let i = tones.iter().position(|t| t.0 == cur).map(|i| (i + 1) % tones.len()).unwrap_or(0);
                            b.props["tone"] = json!(tones[i].0);
                            b.props["emoji"] = json!(tones[i].1);
                            ed.upsert(b);
                        }
                    }>{emoji}</button>
                    {editable}
                </div>
            }
            .into_any()
        }
        "toggle" => {
            let open = move || ed.collapsed.get().contains(&idv.get_value());
            view! {
                <div class="li toggle-li">
                    <button class="toggle-btn" class:open=open title="Open or close"
                        on:click=move |_| { let id = idv.get_value(); ed.collapsed.update(|c| if c.contains(&id) { c.retain(|x| x != &id) } else { c.push(id.clone()) }); }>
                        <Icon name="chev-down" size=14/>
                    </button>
                    {editable}
                </div>
            }
            .into_any()
        }
        "quote" => view! { <blockquote>{editable}</blockquote> }.into_any(),
        "code" => view! { <pre class="code">{editable}</pre> }.into_any(),
        _ => editable.into_any(),
    };
    wrap
}

#[component]
fn SlashMenu(ed: Ed) -> impl IntoView {
    view! {
        {move || ed.slash.get().map(|s| {
            let items = slash_filtered(&s.filter);
            let top = (s.y + 6.0).min(window().inner_height().ok().and_then(|h| h.as_f64()).unwrap_or(800.0) - 340.0).max(8.0);
            if items.is_empty() {
                return view! { <div class="slash-menu" style=format!("left:{}px;top:{}px", s.x, top)><div class="empty sm">"No matching blocks"</div></div> }.into_any();
            }
            view! {
                <div class="slash-menu" style=format!("left:{}px;top:{}px", s.x, top) on:mousedown=|ev| ev.prevent_default()>
                    <div class="label-sm">"Blocks"</div>
                    {items.into_iter().enumerate().map(|(i, it)| {
                        let block = s.block.clone();
                        let key = it.key;
                        view! {
                            <button class="slash-item" class:selected=s.sel == i on:click=move |_| {
                                if let Some(el) = document().get_element_by_id(&format!("e-{block}")).and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
                                    ed.edit_text(&block, clean_html(&el.inner_html()));
                                }
                                run_slash(ed, block.clone(), key);
                            }>
                                <span class="slash-icon">{it.icon}</span>
                                <span class="grow"><div>{it.label}</div><div class="muted xs">{it.hint}</div></span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            }.into_any()
        })}
    }
}

#[component]
fn FormatToolbar(ed: Ed) -> impl IntoView {
    let c = ctx();
    let block_of_selection = move || -> Option<String> {
        let sel = selection()?;
        let node = sel.anchor_node()?;
        let el = if node.node_type() == web_sys::Node::ELEMENT_NODE { node.dyn_into::<web_sys::Element>().ok()? } else { node.parent_element()? };
        let ed_el = el.closest(".editable").ok()??;
        Some(ed_el.id().trim_start_matches("e-").to_string())
    };
    let wrap_html = move |tag: &str| {
        let t = selected_text();
        if !t.is_empty() {
            exec("insertHTML", &format!("<{tag}>{}</{tag}>", text::escape_html(&t)));
        }
    };
    let btn = move |label: &'static str, title: &'static str, f: Box<dyn Fn() + 'static>| {
        let f = send_wrapper::SendWrapper::new(f);
        view! { <button class="fmt-btn" title=title on:mousedown=|ev| ev.prevent_default() on:click=move |_| (f)()>{label}</button> }
    };
    view! {
        {move || ed.toolbar.get().map(|(x, y)| {
            let top = (y - 48.0).max(56.0);
            view! {
                <div class="fmt-toolbar" style=format!("left:{x}px;top:{top}px") on:mousedown=|ev| ev.prevent_default()>
                    {btn("B", "Bold (⌘B)", Box::new(|| exec("bold", "")))}
                    {btn("I", "Italic (⌘I)", Box::new(|| exec("italic", "")))}
                    {btn("U", "Underline (⌘U)", Box::new(|| exec("underline", "")))}
                    {btn("S", "Strikethrough", Box::new(|| exec("strikeThrough", "")))}
                    {btn("</>", "Inline code", Box::new(move || wrap_html("code")))}
                    {btn("🖍", "Highlight", Box::new(move || wrap_html("mark")))}
                    {btn("🔗", "Link (⌘K)", Box::new(|| { if let Some(u) = prompt("Link URL", "https://") { exec("createLink", &u); } }))}
                    <span class="fmt-sep"></span>
                    {btn("💬", "Comment on selection", Box::new(move || {
                        let q = selected_text();
                        if let Some(b) = block_of_selection() { ed.on_comment.run((b, q)); }
                        ed.toolbar.set(None);
                    }))}
                    {btn("✅", "Create task from selection", Box::new(move || {
                        let q = selected_text();
                        if let Some(b) = block_of_selection() { ed.on_task.run((b, q)); }
                        ed.toolbar.set(None);
                    }))}
                    {btn("📖", "Define term", Box::new(move || {
                        let q = selected_text();
                        let pid = ed.page_id();
                        spawn(async move {
                            let r: AiResp = api::post("/api/ai", &AiReq { op: "define".into(), text: q, page_id: Some(pid), ..Default::default() }).await?;
                            ctx().toast("info", r.text);
                            Ok(())
                        });
                    }))}
                    {ctx().ai_enabled().then(|| view! {
                        {btn("✨", "Improve writing with AI", Box::new(move || {
                            let q = selected_text();
                            if q.trim().is_empty() { return; }
                            spawn(async move {
                                let r: AiResp = api::post("/api/ai", &AiReq { op: "improve".into(), text: q, ..Default::default() }).await?;
                                exec("insertText", &r.text);
                                Ok(())
                            });
                        }))}
                        {btn("📊", "Turn numbers into a chart", Box::new(move || {
                            let q = selected_text();
                            let Some(b) = block_of_selection() else { return };
                            spawn(async move {
                                let r: AiResp = api::post("/api/ai", &AiReq { op: "chart".into(), text: q, ..Default::default() }).await?;
                                ed.insert_after(Some(&b), "chart", "", r.data);
                                Ok(())
                            });
                        }))}
                        {btn("🔀", "Turn steps into a flow diagram", Box::new(move || {
                            let q = selected_text();
                            let Some(b) = block_of_selection() else { return };
                            spawn(async move {
                                let r: AiResp = api::post("/api/ai", &AiReq { op: "flow".into(), text: q, ..Default::default() }).await?;
                                ed.insert_after(Some(&b), "flow", "", r.data);
                                Ok(())
                            });
                        }))}
                    })}
                </div>
            }
        })}
        {move || { let _ = c; }}
    }
}
