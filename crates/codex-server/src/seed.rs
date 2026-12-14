//! Demo workspace created on first launch (disable with CODEX_NO_SEED=1).

use crate::{api_db, api_pages::insert_block, db, search, templates};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

fn space(conn: &Connection, key: &str, name: &str, icon: &str, desc: &str) -> rusqlite::Result<String> {
    let id = db::uid();
    conn.execute(
        "INSERT INTO spaces(id,key,name,description,icon,region,created_by,created_at) VALUES(?1,?2,?3,?4,?5,'us','seed',?6)",
        params![id, key, name, desc, icon, db::now()],
    )?;
    Ok(id)
}

fn page(conn: &Connection, space: &str, parent: Option<&str>, title: &str, icon: &str, kind: &str, pos: f64, blocks: &[(&str, &str, Value)]) -> rusqlite::Result<String> {
    let id = db::uid();
    let now = db::now();
    conn.execute(
        "INSERT INTO pages(id,space_id,parent_id,title,icon,kind,status,pos,created_by,created_at,updated_by,updated_at) VALUES(?1,?2,?3,?4,?5,?6,'draft',?7,'seed',?8,'seed',?8)",
        params![id, space, parent, title, icon, kind, pos, now],
    )?;
    for (i, (k, t, p)) in blocks.iter().enumerate() {
        insert_block(conn, &id, (i as f64 + 1.0) * 1024.0, k, t, p, "seed")?;
    }
    Ok(id)
}

fn publish(conn: &Connection, id: &str, msg: &str) {
    let _ = crate::api_pages::snapshot(conn, id, "seed", msg);
}

pub fn seed_if_empty(conn: &Connection) -> rusqlite::Result<()> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM spaces", [], |r| r.get(0))?;
    if n > 0 {
        return Ok(());
    }
    let e = json!({});
    let eng = space(conn, "ENG", "Engineering", "🛠️", "Architecture, runbooks and engineering practices")?;
    let prod = space(conn, "PROD", "Product", "🚀", "Roadmaps, specs and launch plans")?;
    let ppl = space(conn, "PPL", "People", "🌱", "Onboarding, policies and team rituals")?;

    let home = page(conn, &eng, None, "Engineering handbook", "📘", "page", 1024.0, &[
        ("callout", "Welcome! This space is the source of truth for how we build, ship and operate software.", json!({"tone":"info","emoji":"👋"})),
        ("h2", "How we work", e.clone()),
        ("p", "We ship small changes often. Every change is reviewed, tested in CI and released behind a feature flag. Our <b>SLO</b> for the public API is 99.9% monthly availability.", e.clone()),
        ("bullet", "Trunk-based development with short-lived branches", e.clone()),
        ("bullet", "Every service has an owner, a runbook and dashboards", e.clone()),
        ("bullet", "Architecture decisions are recorded as ADRs in this space", e.clone()),
        ("h2", "Release process", e.clone()),
        ("numbered", "Open a pull request and request review from the owning team", e.clone()),
        ("numbered", "Merge once CI is green; the deploy pipeline releases to canary", e.clone()),
        ("numbered", "Promote to 100% after 30 minutes without alerts", e.clone()),
        ("h2", "Quarterly metrics", e.clone()),
        ("p", "Deploys per quarter — Q1: 182, Q2: 240, Q3: 311, Q4: 356", e.clone()),
        ("chart", "", json!({"type":"bar","labels":["Q1","Q2","Q3","Q4"],"values":[182,240,311,356],"unit":"","title":"Deploys per quarter"})),
        ("h2", "In this space", e.clone()),
        ("macro", "", json!({"macro":"children"})),
    ])?;
    publish(conn, &home, "Initial version");
    let _ = conn.execute("UPDATE blocks SET text=text||' Error budgets are reviewed weekly.' WHERE page_id=?1 AND kind='p' AND text LIKE 'We ship%'", [&home]);
    publish(conn, &home, "Mention error budget review");

    let runbook = page(conn, &eng, Some(&home), "Runbook: API latency alerts", "🚨", "page", 1024.0, &[
        ("callout", "Severity: SEV-2 · On-call rotation: Platform team", json!({"tone":"danger","emoji":"🚨"})),
        ("h2", "Detection", e.clone()),
        ("p", "The <i>p99-latency</i> alert fires when p99 latency exceeds 800ms for 5 minutes on the public API gateway.", e.clone()),
        ("h2", "Mitigation", e.clone()),
        ("numbered", "Check the deploy log for a release in the last hour; roll back if one exists.", e.clone()),
        ("numbered", "Inspect database connection pool saturation on the service dashboard.", e.clone()),
        ("numbered", "Scale the API deployment horizontally if CPU is above 75%.", e.clone()),
        ("h2", "Verification", e.clone()),
        ("code", "curl -fsS https://api.example.com/healthz", json!({"lang":"bash"})),
    ])?;
    publish(conn, &runbook, "Initial runbook");
    let adr = page(conn, &eng, Some(&home), "ADR-012: Adopt event-driven notifications", "⚖️", "page", 2048.0, &[
        ("macro", "", json!({"macro":"status","value":"Accepted","color":"green"})),
        ("h2", "Context", e.clone()),
        ("p", "Polling for notifications costs us roughly 40% of read traffic and delays alerts by up to a minute.", e.clone()),
        ("h2", "Decision", e.clone()),
        ("callout", "We will publish domain events to a message bus and fan out notifications from a dedicated worker.", json!({"tone":"success","emoji":"⚖️"})),
        ("h2", "Consequences", e.clone()),
        ("bullet", "Lower read load and near-real-time alerts", e.clone()),
        ("bullet", "We must operate the message bus and monitor consumer lag", e.clone()),
    ])?;
    publish(conn, &adr, "Accepted by architecture review");

    let _live = page(conn, &eng, None, "Q3 hackathon ideas", "⚡", "live", 2048.0, &[
        ("callout", "Live doc — everyone can type at once, no publishing needed.", json!({"tone":"info","emoji":"⚡"})),
        ("h2", "Ideas", e.clone()),
        ("bullet", "Self-serve preview environments for every pull request", e.clone()),
        ("bullet", "Natural-language search over incident postmortems", e.clone()),
        ("bullet", "One-click rollback button in chat", e.clone()),
        ("h2", "Next steps", e.clone()),
        ("todo", "Form teams by Friday", json!({"checked": false})),
        ("todo", "Book the demo room", json!({"checked": true})),
    ])?;

    // whiteboard from the retro template
    let wb = page(conn, &eng, None, "Sprint 42 retro board", "🗂️", "whiteboard", 3072.0, &[])?;
    let now = db::now();
    for (i, (k, x, y, w, h, t, c, p)) in templates::board_elements("wb-retro").into_iter().enumerate() {
        let z = if k == "frame" { i as f64 - 1000.0 } else { i as f64 };
        conn.execute(
            "INSERT INTO wb_elements(id,page_id,kind,x,y,w,h,text,color,props,z,ts) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![db::uid(), wb, k, x, y, w, h, t, c, p.to_string(), z, now],
        )?;
    }

    // task database
    let tasks = page(conn, &eng, None, "Platform tasks", "✅", "database", 4096.0, &[])?;
    for (i, (name, k, opts)) in templates::db_props("db-tasks").into_iter().enumerate() {
        conn.execute(
            "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,?4,?5,?6)",
            params![db::uid(), tasks, name, k, opts.to_string(), (i as f64 + 1.0) * 1024.0],
        )?;
    }
    let props = api_db::load_props(conn, &tasks);
    let pid = |n: &str| props.iter().find(|p| p.name == n).map(|p| p.id.clone()).unwrap_or_default();
    let rows = [
        ("Migrate notifications to event bus", "In progress", "High", "2026-12-18", "Implements ADR-012; consumer lag dashboards needed."),
        ("Add p99 latency SLO dashboard", "To do", "Medium", "2026-12-22", "Needed for the API latency runbook."),
        ("Rotate database credentials", "Blocked", "High", "2026-12-12", "Waiting on vault upgrade."),
        ("Preview environments per PR", "To do", "Low", "2027-01-15", "Hackathon idea worth pursuing."),
        ("Upgrade CI runners", "Done", "Medium", "2026-12-01", "Builds are 35% faster."),
    ];
    for (t, s, pr, due, notes) in rows {
        let mut m = Map::new();
        m.insert(pid("Task"), json!(t));
        m.insert(pid("Status"), json!(s));
        m.insert(pid("Priority"), json!(pr));
        m.insert(pid("Due"), json!(due));
        m.insert(pid("Notes"), json!(notes));
        m.insert(pid("Summary"), json!(crate::ai::summarize_row_local(&format!("Task: {t}; Status: {s}; Priority: {pr}; Notes: {notes}"))));
        api_db::insert_row(conn, &tasks, &m, "seed")?;
    }
    let _ = conn.execute("UPDATE pages SET props='{\"view\":\"board\"}' WHERE id=?1", [&tasks]);

    let roadmap = page(conn, &prod, None, "2027 product roadmap", "🗺️", "page", 1024.0, &[
        ("macro", "", json!({"macro":"status","value":"On track","color":"green"})),
        ("h2", "Themes", e.clone()),
        ("bullet", "Collaboration everywhere: whiteboards, live docs and video in one place", e.clone()),
        ("bullet", "AI that understands our <b>ARR</b> drivers and customer language", e.clone()),
        ("bullet", "Enterprise readiness: SSO, SCIM, data residency", e.clone()),
        ("h2", "Launch process", e.clone()),
        ("p", "Draft the spec. Then review with design. If approved, build behind a flag. Then run a beta with five customers. Finally launch to everyone.", e.clone()),
        ("flow", "", json!({"nodes":[{"id":0,"label":"Draft the spec","kind":"terminal"},{"id":1,"label":"Review with design","kind":"process"},{"id":2,"label":"Approved?","kind":"decision"},{"id":3,"label":"Build behind a flag","kind":"process"},{"id":4,"label":"Beta with five customers","kind":"process"},{"id":5,"label":"Launch to everyone","kind":"terminal"}],"edges":[[0,1,""],[1,2,""],[2,3,"yes"],[3,4,""],[4,5,""]]})),
    ])?;
    publish(conn, &roadmap, "Roadmap kickoff");

    let onboard = page(conn, &ppl, None, "New hire onboarding guide", "🌱", "page", 1024.0, &[
        ("callout", "Welcome aboard! This guide covers your first two weeks.", json!({"tone":"success","emoji":"🎉"})),
        ("h2", "Week one", e.clone()),
        ("todo", "Set up your laptop and SSO account", json!({"checked": false})),
        ("todo", "Read the Engineering handbook", json!({"checked": false})),
        ("todo", "Meet your onboarding buddy", json!({"checked": false})),
        ("h2", "Benefits", e.clone()),
        ("p", "Health coverage starts on day one. Our learning budget is $1,500 per year and the home-office stipend is $500.", e.clone()),
        ("h2", "Time off", e.clone()),
        ("p", "We offer 25 days of paid time off plus public holidays. Request time off through the HR portal at least two weeks ahead.", e.clone()),
    ])?;
    publish(conn, &onboard, "Published for new hires");

    for (l, p) in [("handbook", &home), ("process", &home), ("runbook", &runbook), ("oncall", &runbook), ("adr", &adr), ("architecture", &adr), ("roadmap", &roadmap), ("onboarding", &onboard)] {
        let _ = conn.execute("INSERT OR IGNORE INTO labels(page_id,label) SELECT id, ?2 FROM pages WHERE id=?1", params![p, l]);
    }

    for (t, d, a) in [
        ("SLO", "Service Level Objective — the reliability target a service commits to, e.g. 99.9% monthly availability.", vec!["SLOs"]),
        ("ADR", "Architecture Decision Record — a short document capturing an important technical decision and its context.", vec!["ADRs"]),
        ("ARR", "Annual Recurring Revenue — the yearly value of active subscriptions.", vec![]),
        ("SEV-2", "Severity 2 incident — significant degradation affecting some customers; page on-call within 15 minutes.", vec![]),
        ("p99", "99th percentile latency — 99% of requests are faster than this value.", vec!["p99-latency"]),
    ] {
        conn.execute(
            "INSERT INTO glossary(id,term,definition,aliases) VALUES(?1,?2,?3,?4)",
            params![db::uid(), t, d, serde_json::to_string(&a).unwrap_or_default()],
        )?;
    }
    conn.execute(
        "INSERT INTO announcements(id,title,body,severity,author_id,created_at,pinned) VALUES(?1,?2,?3,'notice','seed',?4,1)",
        params![db::uid(), "Welcome to Codex", "Spaces, live docs, whiteboards, databases and video messages — all in one place. Press ⌘K to search or ask AI.", db::now()],
    )?;
    conn.execute(
        "INSERT INTO rules(id,name,enabled,trigger,conditions,actions,source_text,created_by,created_at) VALUES(?1,?2,1,'comment_added','[]',?3,?4,'seed',?5)",
        params![
            db::uid(),
            "Notify authors about new comments",
            json!([{"kind":"notify","value":"author"}]).to_string(),
            "When a comment is added, notify the author",
            db::now()
        ],
    )?;
    search::reindex_all(conn);
    // remember what the demo is, so an admin can remove it later (the first admin takes
    // ownership of it, so created_by can't tell)
    conn.execute_batch("INSERT OR IGNORE INTO sample_content (kind, id) SELECT 'space', id FROM spaces; INSERT OR IGNORE INTO sample_content (kind, id) SELECT 'page', id FROM pages;")?;
    Ok(())
}
