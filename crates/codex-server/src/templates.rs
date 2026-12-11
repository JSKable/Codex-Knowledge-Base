//! Built-in page, whiteboard and database templates plus default org settings.

use crate::db;
use codex_core::{Template, STICKY_COLORS};
use rusqlite::Connection;
use serde_json::{json, Value};

pub fn list() -> Vec<Template> {
    let t = |id: &str, name: &str, desc: &str, icon: &str, kind: &str| Template {
        id: id.into(),
        name: name.into(),
        description: desc.into(),
        icon: icon.into(),
        kind: kind.into(),
    };
    vec![
        t("blank", "Blank page", "Start from an empty structured page", "📄", "page"),
        t("meeting", "Meeting notes", "Agenda, attendees, decisions and action items", "🗓️", "page"),
        t("decision", "Decision record", "Context, options, outcome and owners", "⚖️", "page"),
        t("howto", "How-to guide", "Step-by-step instructions with prerequisites", "🧭", "page"),
        t("retro", "Retrospective", "What went well, what didn't, what to change", "🔁", "page"),
        t("plan", "Project plan", "Goals, milestones, risks and status", "🚀", "page"),
        t("runbook", "Runbook", "Operational procedure with escalation paths", "🛠️", "page"),
        t("live-blank", "Live doc", "Always-on co-editing canvas, no publishing", "⚡", "live"),
        t("brainstorm", "Brainstorm", "Fast collaborative ideation document", "💡", "live"),
        t("wb-blank", "Blank whiteboard", "Infinite canvas", "🧩", "whiteboard"),
        t("wb-retro", "Retro board", "Three-column sticky note retrospective", "🗂️", "whiteboard"),
        t("wb-swot", "SWOT analysis", "Strengths, weaknesses, opportunities, threats", "🧭", "whiteboard"),
        t("wb-flow", "Flowchart", "Start → process → decision → end", "🔀", "whiteboard"),
        t("wb-kanban", "Kanban", "To do / Doing / Done lanes", "📋", "whiteboard"),
        t("db-tasks", "Task tracker", "Status, owner, due date and AI summary", "✅", "database"),
        t("db-crm", "Customer list", "Accounts, stage, owner and notes", "🤝", "database"),
        t("db-blank", "Empty database", "Just a title column", "🗃️", "database"),
    ]
}

fn b(kind: &str, text: &str) -> (String, String, Value) {
    (kind.into(), text.into(), json!({}))
}
fn bp(kind: &str, text: &str, props: Value) -> (String, String, Value) {
    (kind.into(), text.into(), props)
}

/// Block content for a page template: (kind, html, props)
pub fn page_blocks(template: &str) -> Vec<(String, String, Value)> {
    match template {
        "meeting" => vec![
            bp("macro", "", json!({"macro":"status","value":"In progress","color":"blue"})),
            b("h2", "Attendees"),
            b("bullet", "@"),
            b("h2", "Agenda"),
            b("numbered", "Review last week's action items"),
            b("numbered", "Updates"),
            b("h2", "Notes"),
            b("p", ""),
            b("h2", "Decisions"),
            bp("callout", "Record decisions here so they're searchable later.", json!({"tone":"info","emoji":"✅"})),
            b("h2", "Action items"),
            bp("todo", "", json!({"checked":false})),
        ],
        "decision" => vec![
            bp("macro", "", json!({"macro":"status","value":"Proposed","color":"yellow"})),
            b("h2", "Context"),
            b("p", "What is the problem and why does it need a decision now?"),
            b("h2", "Options considered"),
            b("h3", "Option A"),
            b("bullet", "Pros:"),
            b("bullet", "Cons:"),
            b("h3", "Option B"),
            b("bullet", "Pros:"),
            b("bullet", "Cons:"),
            b("h2", "Decision"),
            bp("callout", "We decided to …", json!({"tone":"success","emoji":"⚖️"})),
            b("h2", "Consequences"),
            b("p", ""),
        ],
        "howto" => vec![
            bp("callout", "Use this guide when you need to …", json!({"tone":"info","emoji":"🧭"})),
            b("h2", "Prerequisites"),
            b("bullet", ""),
            b("h2", "Steps"),
            b("numbered", "First, …"),
            b("numbered", "Then, …"),
            b("numbered", "Finally, …"),
            b("h2", "Troubleshooting"),
            b("p", ""),
            bp("macro", "", json!({"macro":"children"})),
        ],
        "retro" => vec![
            b("h2", "😀 What went well"),
            b("bullet", ""),
            b("h2", "😕 What didn't go well"),
            b("bullet", ""),
            b("h2", "🔧 What we'll change"),
            bp("todo", "", json!({"checked":false})),
        ],
        "plan" => vec![
            bp("macro", "", json!({"macro":"status","value":"On track","color":"green"})),
            b("h2", "Goals"),
            b("bullet", ""),
            b("h2", "Milestones"),
            b("numbered", "Kickoff"),
            b("numbered", "Beta"),
            b("numbered", "Launch"),
            b("h2", "Risks"),
            bp("callout", "List risks with an owner and mitigation.", json!({"tone":"warning","emoji":"⚠️"})),
            b("h2", "Team"),
            b("p", ""),
        ],
        "runbook" => vec![
            bp("callout", "Severity: SEV-2 · On-call: @", json!({"tone":"danger","emoji":"🚨"})),
            b("h2", "Detection"),
            b("p", "Which alert fires and what it means."),
            b("h2", "Mitigation"),
            b("numbered", ""),
            b("h2", "Escalation"),
            b("bullet", ""),
            b("h2", "Verification"),
            bp("code", "curl -fsS https://service/healthz", json!({"lang":"bash"})),
        ],
        "brainstorm" => vec![
            bp("callout", "Everyone types at once — no publishing needed.", json!({"tone":"info","emoji":"⚡"})),
            b("h2", "Problem"),
            b("p", ""),
            b("h2", "Ideas"),
            b("bullet", ""),
            b("h2", "Next steps"),
            bp("todo", "", json!({"checked":false})),
        ],
        _ => vec![b("p", "")],
    }
}

/// Whiteboard elements: (kind, x, y, w, h, text, color, props)
pub fn board_elements(template: &str) -> Vec<(String, f64, f64, f64, f64, String, String, Value)> {
    let frame = |x: f64, y: f64, w: f64, h: f64, t: &str| ("frame".to_string(), x, y, w, h, t.to_string(), "#f4f4f8".to_string(), json!({}));
    let sticky = |x: f64, y: f64, t: &str, c: usize| {
        ("sticky".to_string(), x, y, 180.0, 140.0, t.to_string(), STICKY_COLORS[c % STICKY_COLORS.len()].to_string(), json!({}))
    };
    let shape = |k: &str, x: f64, y: f64, w: f64, h: f64, t: &str| (k.to_string(), x, y, w, h, t.to_string(), "#ffffff".to_string(), json!({}));
    match template {
        "wb-retro" => vec![
            frame(0.0, 0.0, 420.0, 640.0, "😀 Went well"),
            frame(460.0, 0.0, 420.0, 640.0, "😕 To improve"),
            frame(920.0, 0.0, 420.0, 640.0, "🔧 Action items"),
            sticky(30.0, 70.0, "Shipped on time", 3),
            sticky(490.0, 70.0, "Too many meetings", 1),
            sticky(950.0, 70.0, "Async standups", 2),
        ],
        "wb-swot" => vec![
            frame(0.0, 0.0, 520.0, 400.0, "💪 Strengths"),
            frame(560.0, 0.0, 520.0, 400.0, "⚠️ Weaknesses"),
            frame(0.0, 440.0, 520.0, 400.0, "🚀 Opportunities"),
            frame(560.0, 440.0, 520.0, 400.0, "🌩️ Threats"),
        ],
        "wb-kanban" => vec![
            frame(0.0, 0.0, 360.0, 700.0, "To do"),
            frame(400.0, 0.0, 360.0, 700.0, "Doing"),
            frame(800.0, 0.0, 360.0, 700.0, "Done"),
            sticky(90.0, 70.0, "Draft proposal", 0),
            sticky(490.0, 70.0, "Review metrics", 2),
        ],
        "wb-flow" => {
            let mut v = vec![
                shape("ellipse", 0.0, 0.0, 180.0, 80.0, "Start"),
                shape("rect", 0.0, 160.0, 180.0, 90.0, "Process"),
                shape("diamond", -10.0, 330.0, 200.0, 130.0, "Decision?"),
                shape("ellipse", 0.0, 540.0, 180.0, 80.0, "End"),
            ];
            v.push(("arrow".into(), 0.0, 0.0, 0.0, 0.0, String::new(), "#64748b".into(), json!({"from":0,"to":1})));
            v.push(("arrow".into(), 0.0, 0.0, 0.0, 0.0, String::new(), "#64748b".into(), json!({"from":1,"to":2})));
            v.push(("arrow".into(), 0.0, 0.0, 0.0, 0.0, "yes".into(), "#64748b".into(), json!({"from":2,"to":3})));
            v
        }
        _ => vec![],
    }
}

/// Database properties: (name, kind, options)
pub fn db_props(template: &str) -> Vec<(String, String, Value)> {
    let select = |opts: &[(&str, &str)]| json!({"options": opts.iter().map(|(n, c)| json!({"name": n, "color": c})).collect::<Vec<_>>()});
    match template {
        "db-tasks" => vec![
            ("Task".into(), "title".into(), json!({})),
            ("Status".into(), "select".into(), select(&[("To do", "gray"), ("In progress", "blue"), ("Blocked", "red"), ("Done", "green")])),
            ("Owner".into(), "person".into(), json!({})),
            ("Due".into(), "date".into(), json!({})),
            ("Priority".into(), "select".into(), select(&[("Low", "gray"), ("Medium", "yellow"), ("High", "red")])),
            ("Notes".into(), "text".into(), json!({})),
            ("Summary".into(), "ai_summary".into(), json!({})),
        ],
        "db-crm" => vec![
            ("Account".into(), "title".into(), json!({})),
            ("Stage".into(), "select".into(), select(&[("Lead", "gray"), ("Qualified", "blue"), ("Proposal", "purple"), ("Won", "green"), ("Lost", "red")])),
            ("Owner".into(), "person".into(), json!({})),
            ("ARR".into(), "number".into(), json!({})),
            ("Website".into(), "url".into(), json!({})),
            ("Notes".into(), "text".into(), json!({})),
        ],
        _ => vec![("Name".into(), "title".into(), json!({})), ("Notes".into(), "text".into(), json!({}))],
    }
}

pub fn ensure_settings(conn: &Connection) {
    let defaults = [
        ("org_name", "\"Codex\""),
        ("ip_allowlist", "[]"),
        ("regions", "[\"us\",\"eu\",\"apac\"]"),
        ("default_region", "\"us\""),
        ("oidc_issuer", "\"\""),
        ("oidc_client_id", "\"\""),
        ("oidc_client_secret", "\"\""),
        ("sso_enforced", "false"),
        ("scim_enabled", "false"),
        ("public_links_enabled", "true"),
        ("public_link_max_days", "30"),
        ("guest_access_enabled", "true"),
        ("ai_enabled", "true"),
    ];
    for (k, v) in defaults {
        if db::get_setting(conn, k).is_none() {
            db::set_setting(conn, k, v);
        }
    }
}
