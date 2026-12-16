//! Who can see what, tested through the real HTTP API (router, auth, handlers, SQLite):
//! sign-up, space roles, guests, page restrictions, search and AI scope, public links and
//! break-glass access.

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower::ServiceExt;

struct App {
    router: Router,
    st: codex_server::S,
    _dir: TempDir,
}

struct TempDir(std::path::PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl App {
    fn new() -> App {
        Self::with_demo(false)
    }

    /// With the demo workspace a fresh install gets on first launch.
    fn with_demo(seed: bool) -> App {
        let dir = std::env::temp_dir().join(format!("codex-api-test-{}", codex_server::db::uid()));
        let mut cfg = codex_server::Config::for_tests(dir.clone());
        cfg.seed_demo = seed;
        let st = codex_server::build_state(cfg).unwrap();
        App { router: codex_server::router(st.clone()), st, _dir: TempDir(dir) }
    }

    async fn call(&self, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let mut req = req.body(body).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str, t: Option<&str>) -> (StatusCode, Value) {
        self.call(Method::GET, path, t, None).await
    }
    async fn post(&self, path: &str, t: Option<&str>, b: Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, t, Some(b)).await
    }
    async fn put(&self, path: &str, t: Option<&str>, b: Value) -> (StatusCode, Value) {
        self.call(Method::PUT, path, t, Some(b)).await
    }

    /// First account: becomes the organization admin.
    async fn admin(&self) -> (String, String) {
        let (s, v) = self
            .post("/api/auth/register", None, json!({"email": "admin@example.com", "name": "Ada Admin", "password": "supersecret1"}))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        (v["token"].as_str().unwrap().into(), v["user"]["id"].as_str().unwrap().into())
    }

    /// Another account, created by the admin, signed in. Returns (token, user id).
    async fn user(&self, admin: &str, email: &str, role: &str) -> (String, String) {
        let (s, v) = self
            .post("/api/admin/users", Some(admin), json!({"email": email, "name": email, "password": "supersecret1", "role": role}))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let id = v["user"]["id"].as_str().unwrap().to_string();
        let (s, v) = self.post("/api/auth/login", None, json!({"email": email, "password": "supersecret1"})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        (v["token"].as_str().unwrap().into(), id)
    }

    async fn space(&self, t: &str, name: &str) -> String {
        let (s, v) = self.post("/api/spaces", Some(t), json!({"name": name})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["id"].as_str().unwrap().into()
    }

    async fn page(&self, t: &str, space: &str, parent: Option<&str>, title: &str) -> String {
        let (s, v) = self
            .post("/api/pages", Some(t), json!({"space_id": space, "parent_id": parent, "title": title, "kind": "page"}))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let id = v["id"].as_str().unwrap().to_string();
        // give it some body text, so search and AI have something to find
        let block = json!({"id": format!("b{id}"), "page_id": id, "pos": 1.0, "kind": "p",
            "text": format!("{title} body text with the codeword zanzibar"), "props": {}, "ts": 1, "updated_by": ""});
        let (s, v) = self.post(&format!("/api/pages/{id}/blocks"), Some(t), json!({"upserts": [block]})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        id
    }

    async fn restrict(&self, t: &str, page: &str, people: &[(&str, bool)]) {
        let list: Vec<Value> = people.iter().map(|(u, e)| json!({"user_id": u, "name": "", "can_edit": e})).collect();
        let (s, v) = self.put(&format!("/api/pages/{page}/restrictions"), Some(t), json!(list)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    async fn can_view(&self, t: &str, page: &str) -> bool {
        self.get(&format!("/api/pages/{page}"), Some(t)).await.0 == StatusCode::OK
    }

    async fn can_edit(&self, t: &str, page: &str) -> bool {
        let block = json!({"id": format!("e{page}"), "page_id": page, "pos": 2.0, "kind": "p", "text": "edit", "props": {}, "ts": 2, "updated_by": ""});
        self.post(&format!("/api/pages/{page}/blocks"), Some(t), json!({"upserts": [block]})).await.0 == StatusCode::OK
    }

    async fn search_ids(&self, t: &str, q: &str) -> Vec<String> {
        let (s, v) = self.get(&format!("/api/search?q={q}"), Some(t)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v.as_array().unwrap().iter().map(|h| h["page_id"].as_str().unwrap().to_string()).collect()
    }

    async fn tree_ids(&self, t: &str, space: &str) -> Vec<String> {
        let (_, v) = self.get(&format!("/api/spaces/{space}/tree"), Some(t)).await;
        v.as_array().map(|a| a.iter().map(|p| p["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
    }

    /// Change organization settings (the endpoint takes the whole settings object).
    async fn settings(&self, admin: &str, change: Value) {
        let (_, mut cur) = self.get("/api/admin/settings", Some(admin)).await;
        for (k, v) in change.as_object().unwrap() {
            cur[k] = v.clone();
        }
        let (s, v) = self.put("/api/admin/settings", Some(admin), cur).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    async fn share(&self, t: &str, page: &str, include_children: bool) -> String {
        let (s, v) = self.post(&format!("/api/pages/{page}/shares"), Some(t), json!({"days": 7, "include_children": include_children})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["token"].as_str().unwrap().into()
    }
}

#[tokio::test]
async fn sign_up_closes_once_an_admin_exists() {
    let app = App::new();
    app.admin().await;
    let (s, _) = app.post("/api/auth/register", None, json!({"email": "x@example.com", "name": "X", "password": "supersecret1"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn requests_without_a_session_are_refused() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let sp = app.space(&admin, "Eng").await;
    let p = app.page(&admin, &sp, None, "Secret plan").await;
    assert_eq!(app.get(&format!("/api/pages/{p}"), None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.get(&format!("/api/pages/{p}"), Some("not-a-token")).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn members_follow_the_space_role() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (member, member_id) = app.user(&admin, "m@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let p = app.page(&admin, &sp, None, "Runbook").await;

    // spaces default to editor access for every member
    assert!(app.can_view(&member, &p).await);
    assert!(app.can_edit(&member, &p).await);

    // viewer: read, not write
    let (s, v) = app.put(&format!("/api/spaces/{sp}/members"), Some(&admin), json!({"user_id": member_id, "role": "viewer"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(app.can_view(&member, &p).await);
    assert!(!app.can_edit(&member, &p).await);
}

#[tokio::test]
async fn guests_only_see_spaces_they_are_invited_to() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    app.settings(&admin, json!({"guest_access_enabled": true})).await;
    let (guest, guest_id) = app.user(&admin, "g@example.com", "guest").await;
    let open = app.space(&admin, "Open").await;
    let invited = app.space(&admin, "Partner").await;
    let p_open = app.page(&admin, &open, None, "Internal").await;
    let p_inv = app.page(&admin, &invited, None, "Shared with partner").await;

    assert!(!app.can_view(&guest, &p_open).await, "guests get no default access");
    let (s, _) = app.put(&format!("/api/spaces/{invited}/members"), Some(&admin), json!({"user_id": guest_id, "role": "viewer"})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(app.can_view(&guest, &p_inv).await);
    assert!(!app.search_ids(&guest, "zanzibar").await.contains(&p_open));

    // guests cannot widen access
    assert_eq!(app.post("/api/spaces", Some(&guest), json!({"name": "Mine"})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        app.post(&format!("/api/pages/{p_inv}/shares"), Some(&guest), json!({"days": 1})).await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn restricted_pages_are_hidden_everywhere() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (alice, alice_id) = app.user(&admin, "alice@example.com", "member").await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let secret = app.page(&admin, &sp, None, "Layoffs draft").await;
    let child = app.page(&admin, &sp, Some(&secret), "Layoffs list").await;
    let open = app.page(&admin, &sp, None, "Team handbook").await;

    app.restrict(&admin, &secret, &[(&admin_id, true), (&alice_id, true)]).await;

    // the page and everything under it
    for p in [&secret, &child] {
        assert!(app.can_view(&alice, p).await);
        assert!(!app.can_view(&bob, p).await, "bob must not see {p}");
        assert!(!app.can_edit(&bob, p).await);
        assert_eq!(app.get(&format!("/api/pages/{p}/comments"), Some(&bob)).await.0, StatusCode::FORBIDDEN);
        assert_eq!(app.get(&format!("/api/pages/{p}/versions"), Some(&bob)).await.0, StatusCode::FORBIDDEN);
    }
    assert!(app.can_view(&bob, &open).await);

    // not in the sidebar tree, search or AI answers
    let tree = app.tree_ids(&bob, &sp).await;
    assert!(tree.contains(&open) && !tree.contains(&secret) && !tree.contains(&child), "{tree:?}");
    let hits = app.search_ids(&bob, "zanzibar").await;
    assert!(hits.contains(&open) && !hits.contains(&secret) && !hits.contains(&child), "{hits:?}");
    assert!(app.search_ids(&alice, "zanzibar").await.contains(&secret));
    let (s, v) = app.post("/api/ai", Some(&bob), json!({"op": "ask", "prompt": "What does zanzibar mean in the layoffs list?"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sources: Vec<&str> = v["sources"].as_array().unwrap().iter().map(|x| x["page_id"].as_str().unwrap()).collect();
    assert!(!sources.contains(&secret.as_str()) && !sources.contains(&child.as_str()), "{sources:?}");
    assert!(!v["text"].as_str().unwrap_or("").contains("Layoffs"), "{}", v["text"]);

    // nor through the read API with a personal API token
    let (_, tok) = app.post("/api/tokens", Some(&bob), json!({"name": "script"})).await;
    let api_token = tok["token"].as_str().unwrap();
    assert_ne!(app.get(&format!("/api/v1/pages/{secret}"), Some(api_token)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn view_only_restrictions_block_editing() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (alice, alice_id) = app.user(&admin, "alice@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let p = app.page(&admin, &sp, None, "Policy").await;
    app.restrict(&admin, &p, &[(&admin_id, true), (&alice_id, false)]).await;
    assert!(app.can_view(&alice, &p).await);
    assert!(!app.can_edit(&alice, &p).await);
    // and she cannot lift the restriction herself
    let (s, _) = app.put(&format!("/api/pages/{p}/restrictions"), Some(&alice), json!([])).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn public_links_respect_scope_expiry_and_revocation() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let sp = app.space(&admin, "Docs").await;
    let root = app.page(&admin, &sp, None, "Public guide").await;
    let child = app.page(&admin, &sp, Some(&root), "Chapter one").await;
    let other = app.page(&admin, &sp, None, "Internal notes").await;

    // without children: the root only
    let t = app.share(&admin, &root, false).await;
    let (s, v) = app.get(&format!("/api/public/{t}"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["meta"]["title"], "Public guide");
    assert!(v["children"].as_array().unwrap().is_empty());
    assert_eq!(app.get(&format!("/api/public/{t}?page={child}"), None).await.0, StatusCode::FORBIDDEN);

    // with children: descendants, but never pages outside the shared tree
    let t2 = app.share(&admin, &root, true).await;
    assert_eq!(app.get(&format!("/api/public/{t2}?page={child}"), None).await.0, StatusCode::OK);
    assert_eq!(app.get(&format!("/api/public/{t2}?page={other}"), None).await.0, StatusCode::FORBIDDEN);

    // revoked
    let (s, _) = app.call(Method::DELETE, &format!("/api/share/{t2}"), Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_ne!(app.get(&format!("/api/public/{t2}"), None).await.0, StatusCode::OK);

    // expired
    app.st.db().execute("UPDATE share_links SET expires_at=1 WHERE token=?1", [&t]).unwrap();
    assert_eq!(app.get(&format!("/api/public/{t}"), None).await.0, StatusCode::FORBIDDEN);

    // unknown token
    assert_ne!(app.get("/api/public/nope", None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn public_links_never_expose_restricted_child_pages() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let sp = app.space(&admin, "Docs").await;
    let root = app.page(&admin, &sp, None, "Public guide").await;
    let open_child = app.page(&admin, &sp, Some(&root), "Chapter one").await;
    let secret_child = app.page(&admin, &sp, Some(&root), "Unreleased chapter").await;
    let grandchild = app.page(&admin, &sp, Some(&secret_child), "Draft section").await;
    let t = app.share(&admin, &root, true).await;
    assert_eq!(app.get(&format!("/api/public/{t}?page={grandchild}"), None).await.0, StatusCode::OK);

    // a child restricted after the link was made stays private, with everything under it
    app.restrict(&admin, &secret_child, &[(&admin_id, true)]).await;
    let (s, v) = app.get(&format!("/api/public/{t}"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let kids: Vec<&str> = v["children"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert!(kids.contains(&open_child.as_str()), "{kids:?}");
    assert!(!kids.contains(&secret_child.as_str()), "restricted child listed publicly: {kids:?}");
    assert_eq!(app.get(&format!("/api/public/{t}?page={secret_child}"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&format!("/api/public/{t}?page={grandchild}"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&format!("/api/public/{t}?page={open_child}"), None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn public_links_follow_the_admin_switch() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let sp = app.space(&admin, "Docs").await;
    let p = app.page(&admin, &sp, None, "Guide").await;
    let t = app.share(&admin, &p, false).await;
    app.settings(&admin, json!({"public_links_enabled": false})).await;
    assert_eq!(app.get(&format!("/api/public/{t}"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.post(&format!("/api/pages/{p}/shares"), Some(&admin), json!({"days": 1})).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn break_glass_needs_a_reason_alerts_the_author_and_expires() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (alice, alice_id) = app.user(&admin, "alice@example.com", "member").await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    let (admin2, _) = app.user(&admin, "admin2@example.com", "admin").await;
    let sp = app.space(&admin, "HR").await;
    let p = app.page(&alice, &sp, None, "Investigation notes").await;
    app.restrict(&alice, &p, &[(&alice_id, true)]).await;

    // even an organization admin is locked out of someone else's restricted page
    assert!(!app.can_view(&admin2, &p).await);

    // only admins, and only with a real justification
    let ok_reason = json!({"justification": "Legal hold requested by counsel, ticket LEG-42"});
    assert_eq!(app.post(&format!("/api/pages/{p}/elevate"), Some(&bob), ok_reason.clone()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        app.post(&format!("/api/pages/{p}/elevate"), Some(&admin2), json!({"justification": "need it"})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(!app.can_view(&admin2, &p).await);

    let (s, v) = app.post(&format!("/api/pages/{p}/elevate"), Some(&admin2), ok_reason).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(app.can_view(&admin2, &p).await);
    assert!(!app.can_view(&bob, &p).await, "elevation is personal");

    // the author is alerted, with the justification
    let (_, notes) = app.get("/api/notifications", Some(&alice)).await;
    let alert = notes.as_array().unwrap().iter().find(|n| n["kind"] == "security").expect("author alerted");
    assert!(alert["body"].as_str().unwrap().contains("LEG-42"), "{alert}");

    // it is in the audit log
    let (_, log) = app.get("/api/admin/audit", Some(&admin)).await;
    assert!(log.as_array().unwrap().iter().any(|e| e["action"] == "breakglass.elevate" && e["target"] == p.as_str()));

    // and it runs out
    app.st.db().execute("UPDATE elevations SET expires_at=1", []).unwrap();
    assert!(!app.can_view(&admin2, &p).await);
}

#[tokio::test]
async fn admins_can_reset_a_password_and_it_signs_the_person_out() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (alice, alice_id) = app.user(&admin, "alice@example.com", "member").await;
    let (bob, bob_id) = app.user(&admin, "bob@example.com", "member").await;
    let path = format!("/api/admin/users/{alice_id}/reset-password");
    assert_eq!(app.post(&path, Some(&bob), json!({})).await.0, StatusCode::FORBIDDEN, "members can't reset passwords");
    let (s, v) = app.post(&path, Some(&admin), json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let temp = v["temporary_password"].as_str().unwrap().to_string();
    // old session gone, old password refused, new one works
    assert_eq!(app.get("/api/me", Some(&alice)).await.0, StatusCode::UNAUTHORIZED);
    assert_ne!(app.post("/api/auth/login", None, json!({"email": "alice@example.com", "password": "supersecret1"})).await.0, StatusCode::OK);
    assert_eq!(app.post("/api/auth/login", None, json!({"email": "alice@example.com", "password": temp})).await.0, StatusCode::OK);
    let _ = (bob_id, bob);
}

#[tokio::test]
async fn notifications_can_be_marked_read_one_at_a_time() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (alice, _) = app.user(&admin, "alice@example.com", "member").await;
    let (_, list) = app.get("/api/notifications", Some(&alice)).await;
    let first = list[0]["id"].as_str().unwrap().to_string();
    let unread = |l: &Value| l.as_array().unwrap().iter().filter(|n| n["read"] == false).count();
    let before = unread(&list);
    assert!(before >= 1);
    app.post("/api/notifications/read", Some(&alice), json!({ "id": first })).await;
    let (_, list) = app.get("/api/notifications", Some(&alice)).await;
    assert_eq!(unread(&list), before - 1);
    app.post("/api/notifications/read", Some(&alice), json!({})).await;
    let (_, list) = app.get("/api/notifications", Some(&alice)).await;
    assert_eq!(unread(&list), 0);
}

#[tokio::test]
async fn favorites_are_your_starred_pages_you_can_still_see() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (alice, _) = app.user(&admin, "alice@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let a = app.page(&admin, &sp, None, "Alpha").await;
    let b = app.page(&admin, &sp, None, "Beta").await;
    for p in [&a, &b] {
        app.post(&format!("/api/pages/{p}/star"), Some(&alice), json!({})).await;
    }
    let ids = |v: Value| v.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids(app.get("/api/favorites", Some(&alice)).await.1), [a.clone(), b.clone()]);
    // a favorite that becomes restricted drops out of her list
    app.restrict(&admin, &b, &[(&admin_id, true)]).await;
    assert_eq!(ids(app.get("/api/favorites", Some(&alice)).await.1), [a]);
}

#[tokio::test]
async fn page_width_and_cover_are_saved_and_checked() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (viewer, viewer_id) = app.user(&admin, "v@example.com", "member").await;
    let sp = app.space(&admin, "Docs").await;
    let p = app.page(&admin, &sp, None, "Guide").await;
    let path = format!("/api/pages/{p}");
    assert_eq!(app.put(&path, Some(&admin), json!({"width": "full", "cover": "g:ocean"})).await.0, StatusCode::OK);
    let (_, full) = app.get(&path, Some(&admin)).await;
    assert_eq!(full["layout"], json!({"width": "full", "cover": "g:ocean"}));
    assert_eq!(app.put(&path, Some(&admin), json!({"width": "huge"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.put(&path, Some(&admin), json!({"cover": "not-a-media-id"})).await.0, StatusCode::BAD_REQUEST);
    // only editors change the layout
    app.put(&format!("/api/spaces/{sp}/members"), Some(&admin), json!({"user_id": viewer_id, "role": "viewer"})).await;
    assert_eq!(app.put(&path, Some(&viewer), json!({"width": "narrow"})).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn people_can_ask_for_access_and_owners_grant_or_decline() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (owner, owner_id) = app.user(&admin, "owner@example.com", "member").await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    let (carol, _) = app.user(&admin, "carol@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let p = app.page(&owner, &sp, None, "Plan").await;
    app.restrict(&owner, &p, &[(&owner_id, true), (&admin_id, true)]).await;
    assert!(!app.can_view(&bob, &p).await);

    // asking twice makes one request; the owner hears about it
    for _ in 0..2 {
        let (s, v) = app.post(&format!("/api/pages/{p}/request-access"), Some(&bob), json!({"message": "For the Q3 review"})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    let (_, reqs) = app.get(&format!("/api/pages/{p}/access-requests"), Some(&owner)).await;
    let reqs = reqs.as_array().unwrap().clone();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0]["message"], "For the Q3 review");
    let (_, notes) = app.get("/api/notifications", Some(&owner)).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["kind"] == "access" && n["title"].as_str().unwrap().contains("asked for access")));
    // only people who can edit the page see and decide requests
    assert_eq!(app.get(&format!("/api/pages/{p}/access-requests"), Some(&carol)).await.0, StatusCode::FORBIDDEN);

    // grant view: bob can read, not edit
    let rid = reqs[0]["id"].as_str().unwrap();
    let (s, v) = app.post(&format!("/api/pages/{p}/access-requests/{rid}"), Some(&owner), json!({"decision": "view"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(app.can_view(&bob, &p).await);
    assert!(!app.can_edit(&bob, &p).await);
    assert!(app.get(&format!("/api/pages/{p}/access-requests"), Some(&owner)).await.1.as_array().unwrap().is_empty());

    // decline: carol stays out
    app.post(&format!("/api/pages/{p}/request-access"), Some(&carol), json!({})).await;
    let (_, reqs) = app.get(&format!("/api/pages/{p}/access-requests"), Some(&owner)).await;
    let rid = reqs[0]["id"].as_str().unwrap().to_string();
    app.post(&format!("/api/pages/{p}/access-requests/{rid}"), Some(&owner), json!({"decision": "decline"})).await;
    assert!(!app.can_view(&carol, &p).await);
    // someone who already has access can't file a request
    assert_eq!(app.post(&format!("/api/pages/{p}/request-access"), Some(&bob), json!({})).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn watchers_hear_about_comments_and_resolving_records_who() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (alice, _) = app.user(&admin, "alice@example.com", "member").await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let p = app.page(&admin, &sp, None, "RFC").await;
    let (_, w) = app.post(&format!("/api/pages/{p}/watch"), Some(&alice), json!({})).await;
    assert_eq!(w["watching"], true);
    assert_eq!(app.get(&format!("/api/pages/{p}"), Some(&alice)).await.1["watching"], true);
    let (_, c) = app.post(&format!("/api/pages/{p}/comments"), Some(&bob), json!({"body": "Looks good"})).await;
    let (_, notes) = app.get("/api/notifications", Some(&alice)).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["kind"] == "comment"), "{notes}");
    // commenting made bob a watcher
    assert_eq!(app.get(&format!("/api/pages/{p}"), Some(&bob)).await.1["watching"], true);
    // resolve records who and when; reopening clears it
    let cid = c["id"].as_str().unwrap();
    let (_, r) = app.put(&format!("/api/comments/{cid}"), Some(&alice), json!({"resolved": true})).await;
    assert_eq!(r["resolved_by_name"], "alice@example.com");
    assert!(r["resolved_at"].as_i64().unwrap() > 0);
    let (_, r) = app.put(&format!("/api/comments/{cid}"), Some(&alice), json!({"resolved": false})).await;
    assert_eq!(r["resolved_by_name"], "");
}

#[tokio::test]
async fn notification_settings_round_trip_and_say_if_email_is_off() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (_, s) = app.get("/api/me/notifications", Some(&admin)).await;
    assert_eq!(s["digest"], "off");
    assert_eq!(s["email_available"], false);
    let (st, s) = app.put("/api/me/notifications", Some(&admin), json!({"digest": "daily", "email_mentions": true, "email": ""})).await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["digest"], "daily");
    assert_eq!(s["email_mentions"], true);
}

/// Rows are reached through their database: editing rights on one database must not
/// reach rows of another (a row id from elsewhere in the URL).
#[tokio::test]
async fn rows_cannot_be_reached_through_another_database() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let mk_db = |title: &'static str| {
        let app = &app;
        let (admin, sp) = (admin.clone(), sp.clone());
        async move {
            let (_, v) = app.post("/api/pages", Some(&admin), json!({"space_id": sp, "parent_id": null, "title": title, "kind": "database"})).await;
            v["id"].as_str().unwrap().to_string()
        }
    };
    let secret_db = mk_db("Salaries").await;
    let bobs_db = mk_db("Bob's tasks").await;
    app.restrict(&admin, &secret_db, &[(&admin_id, true)]).await;
    let (_, row) = app.post(&format!("/api/db/{secret_db}/rows"), Some(&admin), json!({"values": {}})).await;
    let rid = row["id"].as_str().unwrap();
    // bob can edit his own database, but not the restricted one
    assert_eq!(app.call(Method::DELETE, &format!("/api/db/{bobs_db}/rows/{rid}"), Some(&bob), None).await.0, StatusCode::NOT_FOUND);
    let (s, _) = app.post(&format!("/api/db/{bobs_db}/rows/{rid}/summarize"), Some(&bob), json!({})).await;
    assert_ne!(s, StatusCode::OK);
    assert_ne!(app.put(&format!("/api/db/{bobs_db}/rows/{rid}"), Some(&bob), json!({"values": {}})).await.0, StatusCode::OK);
    let (_, v) = app.post(&format!("/api/db/{bobs_db}/rows/bulk"), Some(&bob), json!({"ids": [rid], "delete": true})).await;
    assert_eq!(v["changed"], 0);
    // the row is still there
    let (_, data) = app.get(&format!("/api/db/{secret_db}"), Some(&admin)).await;
    assert_eq!(data["rows"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn csv_import_matches_columns_and_types_new_ones() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let sp = app.space(&admin, "Eng").await;
    let (_, v) = app.post("/api/pages", Some(&admin), json!({"space_id": sp, "parent_id": null, "title": "Tasks", "kind": "database"})).await;
    let db = v["id"].as_str().unwrap().to_string();
    let (_, before) = app.get(&format!("/api/db/{db}"), Some(&admin)).await;
    let title_name = before["props"].as_array().unwrap().iter().find(|p| p["kind"] == "title").unwrap()["name"].as_str().unwrap().to_string();
    let csv = format!("{title_name},Effort,Deadline,Phase\nShip it,3,2026-12-20,Doing\nTest it,5,2026-12-22,Done\nDocs,1,2026-12-24,Doing\n");
    let (s, r) = app.post(&format!("/api/db/{db}/import-csv"), Some(&admin), json!({"csv": csv})).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["rows"], 3);
    assert_eq!(r["properties_created"], 3);
    let (_, d) = app.get(&format!("/api/db/{db}"), Some(&admin)).await;
    let kind = |name: &str| d["props"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["kind"].as_str().unwrap().to_string();
    assert_eq!((kind("Effort"), kind("Deadline"), kind("Phase")), ("number".into(), "date".into(), "select".into()));
    // a column whose name matches an existing property (any case) fills it instead
    let (_, r) = app.post(&format!("/api/db/{db}/import-csv"), Some(&admin), json!({"csv": format!("{},EFFORT\nMore,8\n", title_name.to_uppercase())})).await;
    assert_eq!((r["rows"].as_i64(), r["properties_created"].as_i64()), (Some(1), Some(0)));
    // saved views round-trip
    let views = json!([{"id": "v1", "name": "Doing", "kind": "table", "filters": [{"prop": "x", "op": "is", "value": "Doing"}]}]);
    assert_eq!(app.put(&format!("/api/pages/{db}"), Some(&admin), json!({"db_views": views})).await.0, StatusCode::OK);
    assert_eq!(app.get(&format!("/api/db/{db}"), Some(&admin)).await.1["views"], views);
}

impl App {
    /// A request whose reply is not one JSON value (e.g. a streamed answer): the raw text.
    async fn raw_post(&self, path: &str, token: &str, body: Value) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[tokio::test]
async fn search_filters_by_author_and_how_recently_it_changed() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (alice, alice_id) = app.user(&admin, "alice@example.com", "admin").await;
    let sp = app.space(&admin, "Eng").await;
    let mine = app.page(&admin, &sp, None, "Admin notes").await;
    let hers = app.page(&alice, &sp, None, "Alice notes").await;
    let ids = |v: &Value| v.as_array().unwrap().iter().map(|h| h["page_id"].as_str().unwrap().to_string()).collect::<Vec<_>>();

    let (s, v) = app.get(&format!("/api/search?q=zanzibar&author={alice_id}"), Some(&admin)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec![hers.clone()]);
    assert!(v[0]["updated_by_name"].as_str().unwrap().contains("alice"), "{v}");
    // no words: everything by that person
    let (_, v) = app.get(&format!("/api/search?q=&author={admin_id}"), Some(&admin)).await;
    assert!(ids(&v).contains(&mine) && !ids(&v).contains(&hers), "{v}");

    // make the admin's page a month old
    let month_ago = codex_server::db::now() - 31 * 86_400_000;
    app.st.db().execute("UPDATE pages SET updated_at=?1 WHERE id=?2", rusqlite::params![month_ago, mine]).unwrap();
    let (_, v) = app.get("/api/search?q=zanzibar&days=7", Some(&admin)).await;
    assert_eq!(ids(&v), vec![hers.clone()]);
    let (_, v) = app.get("/api/search?q=zanzibar&days=365", Some(&admin)).await;
    assert_eq!(ids(&v).len(), 2);
}

#[tokio::test]
async fn streamed_answers_arrive_in_pieces_and_respect_restrictions() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let open = app.page(&admin, &sp, None, "Deploy runbook").await;
    let secret = app.page(&admin, &sp, None, "Deploy secrets").await;
    app.restrict(&admin, &secret, &[(&admin_id, true)]).await;

    let (s, body) = app.raw_post("/api/ai/stream", &bob, json!({"op": "ask", "prompt": "What is the zanzibar deploy codeword?"})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let lines: Vec<Value> = body.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.first().unwrap()["t"], "start", "{body}");
    assert!(lines.iter().filter(|l| l["t"] == "delta").count() > 1, "answer should come in pieces: {body}");
    let done = lines.last().unwrap();
    assert_eq!(done["t"], "done", "{body}");
    let resp = &done["resp"];
    // the pieces add up to the answer
    let joined: String = lines.iter().filter(|l| l["t"] == "delta").map(|l| l["text"].as_str().unwrap()).collect();
    assert_eq!(joined, resp["text"].as_str().unwrap());
    let sources: Vec<&str> = resp["sources"].as_array().unwrap().iter().map(|x| x["page_id"].as_str().unwrap()).collect();
    assert!(sources.contains(&open.as_str()) && !sources.contains(&secret.as_str()), "{sources:?}");
    // citations point at the matching block, and there are follow-up suggestions
    assert_eq!(resp["sources"][0]["block"].as_str().map(|b| b.starts_with('b')), Some(true), "{resp}");
    assert!(!resp["data"]["followups"].as_array().unwrap().is_empty(), "{resp}");

    // a follow-up carries the conversation so far
    let (s, body) = app
        .raw_post("/api/ai/stream", &bob, json!({"op": "ask", "prompt": "and who wrote it?", "history": [{"q": "What is the zanzibar deploy codeword?", "a": resp["text"]}]}))
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains(&open), "follow-up should still find the runbook: {body}");

    // only questions stream, and AI off means off
    assert_eq!(app.raw_post("/api/ai/stream", &bob, json!({"op": "draft", "prompt": "x"})).await.0, StatusCode::BAD_REQUEST);
    app.settings(&admin, json!({"ai_enabled": false})).await;
    assert_eq!(app.raw_post("/api/ai/stream", &bob, json!({"op": "ask", "prompt": "zanzibar"})).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn answer_feedback_is_counted_for_admins() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (bob, _) = app.user(&admin, "bob@example.com", "member").await;
    for helpful in [true, true, false] {
        let (s, v) = app.post("/api/ai/feedback", Some(&bob), json!({"question": "Where is the runbook?", "answer": "…", "provider": "Codex local engine", "helpful": helpful})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    assert_eq!(app.get("/api/admin/ai-feedback", Some(&bob)).await.0, StatusCode::FORBIDDEN);
    let (s, v) = app.get("/api/admin/ai-feedback", Some(&admin)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["up"].as_i64(), v["down"].as_i64()), (Some(2), Some(1)));
    assert_eq!(v["recent"][0]["question"], "Where is the runbook?");
}

#[tokio::test]
async fn sample_content_can_be_removed_but_peoples_pages_stay() {
    let app = App::with_demo(true);
    let (admin, _) = app.admin().await;
    // the first admin takes ownership of the demo, so it's tracked separately
    let (s, v) = app.get("/api/admin/sample-content", Some(&admin)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let n = v["pages"].as_i64().unwrap();
    assert!(n > 3, "{v}");
    // someone writes a page under a demo page, and a page in their own space
    let (_, spaces) = app.get("/api/spaces", Some(&admin)).await;
    let demo_space = spaces.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    let (_, tree) = app.get(&format!("/api/spaces/{demo_space}/tree"), Some(&admin)).await;
    let demo_page = tree[0]["id"].as_str().unwrap().to_string();
    let mine = app.page(&admin, &demo_space, Some(&demo_page), "My real notes").await;
    let own_space = app.space(&admin, "Mine").await;
    let other = app.page(&admin, &own_space, None, "Other notes").await;

    let (_, bob) = (0, app.user(&admin, "bob@example.com", "member").await.0);
    assert_eq!(app.call(axum::http::Method::DELETE, "/api/admin/sample-content", Some(&bob), None).await.0, StatusCode::FORBIDDEN);
    let (s, v) = app.call(axum::http::Method::DELETE, "/api/admin/sample-content", Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pages"].as_i64(), Some(n));

    assert!(!app.can_view(&admin, &demo_page).await);
    assert!(app.can_view(&admin, &mine).await && app.can_view(&admin, &other).await);
    // the space with a real page in it stays; the page moved to its top level
    let (_, tree) = app.get(&format!("/api/spaces/{demo_space}/tree"), Some(&admin)).await;
    let ids: Vec<&str> = tree.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec![mine.as_str()]);
    assert!(tree[0]["parent_id"].is_null());
    let (_, v) = app.get("/api/admin/sample-content", Some(&admin)).await;
    assert_eq!(v["pages"].as_i64(), Some(0));
    // empty demo spaces are gone
    let (_, spaces) = app.get("/api/spaces", Some(&admin)).await;
    assert_eq!(spaces.as_array().unwrap().len(), 2, "{spaces}");
}

#[tokio::test]
async fn audit_log_filters_by_person_action_and_time() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (_, bob_id) = app.user(&admin, "bob@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    app.page(&admin, &sp, None, "Notes").await;
    let (s, v) = app.get(&format!("/api/admin/audit?actor={admin_id}"), Some(&admin)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v.as_array().unwrap().iter().all(|e| e["actor"] == "Ada Admin"), "{v}");
    let (_, v) = app.get("/api/admin/audit?action=user.", Some(&admin)).await;
    assert!(!v.as_array().unwrap().is_empty() && v.as_array().unwrap().iter().all(|e| e["action"].as_str().unwrap().starts_with("user.")), "{v}");
    let (_, acts) = app.get("/api/admin/audit/actions", Some(&admin)).await;
    assert!(acts.as_array().unwrap().iter().any(|a| a.as_str().unwrap().starts_with("user.")), "{acts}");
    let _ = bob_id;
    // nothing from the future
    let (_, v) = app.get("/api/admin/audit?days=1", Some(&admin)).await;
    assert!(!v.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn template_previews_show_the_starting_blocks() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    let (s, v) = app.get("/api/templates/meeting/preview", Some(&admin)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v.as_array().unwrap().iter().any(|b| b["text"] == "Agenda"), "{v}");
    assert_eq!(app.get("/api/templates/nope/preview", Some(&admin)).await.0, StatusCode::NOT_FOUND);
}

// ------------------------------------------------------------------ AI connectors (MCP)

impl App {
    /// POST a form; returns status, Location header and body.
    async fn form(&self, path: &str, pairs: &[(&str, &str)]) -> (StatusCode, String, String) {
        let body: String = pairs.iter().map(|(k, v)| format!("{k}={}", percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC))).collect::<Vec<_>>().join("&");
        let mut req = Request::builder().method(Method::POST).uri(path).header("content-type", "application/x-www-form-urlencoded").body(Body::from(body)).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let loc = res.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, loc, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A JSON-RPC call to /mcp; returns status, WWW-Authenticate and body.
    async fn mcp(&self, token: Option<&str>, msg: Value, extra: &[(&str, &str)]) -> (StatusCode, String, Value) {
        let mut req = Request::builder().method(Method::POST).uri("/mcp").header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let mut req = req.body(Body::from(msg.to_string())).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let www = res.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, www, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Register a client, sign in as `email` and swap the code for tokens.
    async fn connect(&self, email: &str, scope: &str) -> Value {
        let (s, reg) = self.post("/oauth/register", None, json!({"client_name": "Claude", "redirect_uris": ["https://claude.ai/api/mcp/auth_callback"]})).await;
        assert_eq!(s, StatusCode::CREATED, "{reg}");
        let client = reg["client_id"].as_str().unwrap().to_string();
        let verifier = "a-very-long-pkce-code-verifier-string-0123456789abcdefghij";
        let challenge = codex_server::oauth::s256(verifier);
        let q = [
            ("response_type", "code"),
            ("client_id", client.as_str()),
            ("redirect_uri", "https://claude.ai/api/mcp/auth_callback"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", "xyz"),
            ("scope", scope),
            ("resource", "http://localhost/mcp"),
        ];
        let mut allow = q.to_vec();
        allow.extend([("email", email), ("password", "supersecret1"), ("decision", "allow")]);
        let (s, loc, body) = self.form("/oauth/authorize", &allow).await;
        assert!(s.is_redirection(), "{s} {body}");
        assert!(loc.starts_with("https://claude.ai/api/mcp/auth_callback?code=") && loc.contains("state=xyz"), "{loc}");
        let code = loc.split("code=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let (s, _, body) = self
            .form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", "https://claude.ai/api/mcp/auth_callback"), ("client_id", &client), ("code_verifier", verifier), ("resource", "http://localhost/mcp")])
            .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        let mut v: Value = serde_json::from_str(&body).unwrap();
        v["client_id"] = json!(client);
        v
    }
}

fn tool_text(v: &Value) -> String {
    v["result"]["content"][0]["text"].as_str().unwrap_or("").to_string()
}

#[tokio::test]
async fn connectors_discover_sign_in_and_respect_permissions() {
    let app = App::new();
    let (admin, admin_id) = app.admin().await;
    let (_, _) = app.user(&admin, "bob@example.com", "member").await;
    let sp = app.space(&admin, "Eng").await;
    let open = app.page(&admin, &sp, None, "Team handbook").await;
    let secret = app.page(&admin, &sp, None, "Secret plan").await;
    app.restrict(&admin, &secret, &[(&admin_id, true)]).await;

    // discovery
    let (_, prm) = app.get("/.well-known/oauth-protected-resource", None).await;
    assert_eq!(prm["resource"], "http://localhost/mcp");
    let (_, asm) = app.get("/.well-known/oauth-authorization-server", None).await;
    assert_eq!(asm["code_challenge_methods_supported"], json!(["S256"]));
    assert!(asm["scopes_supported"].as_array().unwrap().iter().any(|s| s == "offline_access"));

    // no token: 401 pointing at the metadata
    let (s, www, _) = app.mcp(None, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(www.contains("resource_metadata=\"http://localhost/.well-known/oauth-protected-resource\""), "{www}");

    let t = app.connect("bob@example.com", "codex:read codex:write offline_access").await;
    let access = t["access_token"].as_str().unwrap();
    let (s, _, init) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}), &[]).await;
    assert_eq!(s, StatusCode::OK, "{init}");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    // notifications are acknowledged with no body
    assert_eq!(app.mcp(Some(access), json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &[]).await.0, StatusCode::ACCEPTED);

    // Bob's search and reads never include the restricted page
    let (_, _, r) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "search", "arguments": {"query": "zanzibar"}}}), &[]).await;
    let text = tool_text(&r);
    assert!(text.contains(&open) && !text.contains(&secret), "{text}");
    let (_, _, r) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "get_page", "arguments": {"page_id": secret}}}), &[]).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(!tool_text(&r).contains("zanzibar"));
    let (_, _, r) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "append_to_page", "arguments": {"page_id": secret, "content": "sneaky"}}}), &[]).await;
    assert_eq!(r["result"]["isError"], true, "{r}");

    // writes are recorded as Bob's
    let (_, _, r) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "add_comment", "arguments": {"page_id": open, "text": "From Claude"}}}), &[]).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let (_, comments) = app.get(&format!("/api/pages/{open}/comments"), Some(&admin)).await;
    assert_eq!(comments[0]["author_name"], "bob@example.com");

    // the token is for /mcp only
    assert_eq!(app.get("/api/spaces", Some(access)).await.0, StatusCode::UNAUTHORIZED);
    // unknown methods and protocol versions
    let (_, _, r) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 6, "method": "nope"}), &[]).await;
    assert_eq!(r["error"]["code"], -32601);
    assert_eq!(app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"}), &[("mcp-protocol-version", "1999-01-01")]).await.0, StatusCode::BAD_REQUEST);
    // browsers from other sites are refused
    assert_eq!(app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 8, "method": "tools/list"}), &[("origin", "https://evil.example")]).await.0, StatusCode::FORBIDDEN);

    // Bob sees the connection and can disconnect it
    let (_, bob) = app.post("/api/auth/login", None, json!({"email": "bob@example.com", "password": "supersecret1"})).await;
    let bob = bob["token"].as_str().unwrap();
    let (_, list) = app.get("/api/me/connections", Some(bob)).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let id = list[0]["id"].as_str().unwrap();
    assert_eq!(app.call(Method::DELETE, &format!("/api/me/connections/{id}"), Some(bob), None).await.0, StatusCode::OK);
    let (s, www, _) = app.mcp(Some(access), json!({"jsonrpc": "2.0", "id": 9, "method": "tools/list"}), &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(www.contains("invalid_token"), "{www}");
}

#[tokio::test]
async fn connector_codes_and_scopes_are_strict() {
    let app = App::new();
    let (admin, _) = app.admin().await;
    // read-only connections get no write tools
    let t = app.connect("admin@example.com", "codex:read").await;
    let (_, _, r) = app.mcp(t["access_token"].as_str(), json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), &[]).await;
    let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"search") && !names.contains(&"create_page"), "{names:?}");
    let (_, _, r) = app.mcp(t["access_token"].as_str(), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "create_page", "arguments": {}}}), &[]).await;
    assert_eq!(r["error"]["code"], -32602, "{r}");

    // registration only accepts https (or localhost) redirects
    let (s, _) = app.post("/oauth/register", None, json!({"redirect_uris": ["http://evil.example/cb"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // a wrong PKCE verifier, or a code used twice, gets nothing
    let (_, reg) = app.post("/oauth/register", None, json!({"redirect_uris": ["https://claude.ai/api/mcp/auth_callback"]})).await;
    let client = reg["client_id"].as_str().unwrap();
    let challenge = codex_server::oauth::s256("right-verifier-right-verifier-right-verifier-0000");
    let (_, loc, _) = app
        .form("/oauth/authorize", &[("response_type", "code"), ("client_id", client), ("redirect_uri", "https://claude.ai/api/mcp/auth_callback"), ("code_challenge", &challenge), ("code_challenge_method", "S256"), ("email", "admin@example.com"), ("password", "supersecret1"), ("decision", "allow")])
        .await;
    let code = loc.split("code=").nth(1).unwrap().split('&').next().unwrap().to_string();
    let swap = |v: &'static str| {
        let (code, client) = (code.clone(), client.to_string());
        let app = &app;
        async move { app.form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", "https://claude.ai/api/mcp/auth_callback"), ("client_id", &client), ("code_verifier", v)]).await.0 }
    };
    assert_eq!(swap("wrong-verifier-wrong-verifier-wrong-verifier-00000").await, StatusCode::BAD_REQUEST);
    // the failed attempt used the code up
    assert_eq!(swap("right-verifier-right-verifier-right-verifier-0000").await, StatusCode::BAD_REQUEST);
    // a redirect the client didn't register is never sent a code
    let (s, loc, _) = app
        .form("/oauth/authorize", &[("response_type", "code"), ("client_id", client), ("redirect_uri", "https://evil.example/cb"), ("code_challenge", &challenge), ("code_challenge_method", "S256"), ("email", "admin@example.com"), ("password", "supersecret1"), ("decision", "allow")])
        .await;
    assert_eq!((s, loc.as_str()), (StatusCode::BAD_REQUEST, ""));

    // personal API tokens work too (Claude's "API key" option)
    let (_, tok) = app.post("/api/tokens", Some(&admin), json!({"name": "claude"})).await;
    let (s, _, r) = app.mcp(tok["token"].as_str(), json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}), &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(r["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "create_page"));
    // but a browser session token does not
    assert_eq!(app.mcp(Some(&admin), json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}), &[]).await.0, StatusCode::UNAUTHORIZED);

    // the admin switch turns it all off
    app.settings(&admin, json!({"connectors_enabled": false})).await;
    assert_eq!(app.mcp(tok["token"].as_str(), json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list"}), &[]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.post("/oauth/register", None, json!({"redirect_uris": ["https://claude.ai/api/mcp/auth_callback"]})).await.0, StatusCode::FORBIDDEN);
}
