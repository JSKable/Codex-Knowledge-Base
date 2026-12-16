//! Shared data model for Codex: used by the server (Axum) and the client (Leptos/WASM).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub mod markdown;
pub mod outline;
pub mod text;

// ---------------------------------------------------------------- identity

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub handle: String,
    /// org role: admin | member | guest
    pub role: String,
    pub color: String,
    /// release ring: stable | preview | canary
    pub ring: String,
    pub disabled: bool,
    pub created_at: i64,
}

/// One row of the admin People list (`GET /api/admin/users`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct AdminUserRow {
    pub user: User,
    /// When they last viewed a page (ms), or `None` if they never have, e.g. a new account.
    #[serde(default)]
    pub last_seen: Option<i64>,
    /// Created by SCIM / SSO provisioning rather than locally.
    #[serde(default)]
    pub provisioned: bool,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
    pub fn initials(&self) -> String {
        self.name
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>()
            .to_uppercase()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: User,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LoginReq {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub has_users: bool,
    /// Whether the login screen may offer "Create an account". False once an admin exists;
    /// defaults to true so clients talking to older servers keep their previous behaviour.
    #[serde(default = "default_true")]
    pub registration_open: bool,
    pub sso_enabled: bool,
    pub ai_provider: String,
    pub flags: Vec<String>,
}

// ---------------------------------------------------------------- spaces & pages

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Space {
    pub id: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub region: String,
    pub default_role: String,
    pub archived: bool,
    pub created_at: i64,
    /// caller's effective role: admin | editor | commenter | viewer
    pub my_role: String,
    pub page_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PageMeta {
    pub id: String,
    pub space_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub icon: String,
    /// page | live | whiteboard | database
    pub kind: String,
    /// draft | published
    pub status: String,
    pub pos: f64,
    pub archived: bool,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub updated_by: String,
    pub version: i64,
    pub published_at: i64,
    pub labels: Vec<String>,
    pub restricted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Block {
    pub id: String,
    pub page_id: String,
    pub pos: f64,
    /// p h1 h2 h3 bullet numbered todo quote callout code divider toggle
    /// image video embed macro chart flow task columns column table file.
    /// Nesting is `props.indent`; see [`outline`].
    pub kind: String,
    /// sanitized inline HTML (b, i, u, s, code, a, mark, br)
    pub text: String,
    pub props: Value,
    /// Lamport-ish timestamp used for last-writer-wins merge
    pub ts: i64,
    pub updated_by: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Crumb {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PageFull {
    pub meta: PageMeta,
    pub blocks: Vec<Block>,
    /// last published snapshot for structured pages
    pub published: Option<Vec<Block>>,
    pub can_edit: bool,
    pub can_comment: bool,
    pub can_admin: bool,
    pub starred: bool,
    pub crumbs: Vec<Crumb>,
    pub children: Vec<PageMeta>,
    pub space: Space,
    pub author_name: String,
    pub editor_name: String,
    pub elevated: bool,
    /// Page layout: `width` ("narrow" | "normal" | "full") and `cover` (a media id, or a
    /// gradient name like "g:aurora"; empty for none).
    #[serde(default)]
    pub layout: PageLayout,
    /// You get notified when this page is published or commented on.
    #[serde(default)]
    pub watching: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct PageLayout {
    #[serde(default)]
    pub width: String,
    #[serde(default)]
    pub cover: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct NewPage {
    pub space_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub kind: String,
    #[serde(default)]
    pub template: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Version {
    pub id: String,
    pub page_id: String,
    pub version: i64,
    pub title: String,
    pub message: String,
    pub created_by: String,
    pub created_by_name: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DiffSeg {
    /// same | add | del
    pub op: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DiffRow {
    /// same | add | del | mod
    pub op: String,
    pub kind: String,
    pub left: Vec<DiffSeg>,
    pub right: Vec<DiffSeg>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DiffResult {
    pub from: i64,
    pub to: i64,
    pub title_from: String,
    pub title_to: String,
    pub rows: Vec<DiffRow>,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
}

// ---------------------------------------------------------------- comments

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Reaction {
    pub emoji: String,
    pub count: i64,
    pub mine: bool,
    pub names: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Attachment {
    pub media_id: String,
    pub name: String,
    pub mime: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Comment {
    pub id: String,
    pub page_id: String,
    pub parent_id: Option<String>,
    pub block_id: Option<String>,
    pub quote: String,
    pub body: String,
    pub author_id: String,
    pub author_name: String,
    pub author_color: String,
    pub created_at: i64,
    pub resolved: bool,
    pub assignee_id: Option<String>,
    pub assignee_name: Option<String>,
    pub due: Option<String>,
    pub done: bool,
    pub attachments: Vec<Attachment>,
    pub reactions: Vec<Reaction>,
    pub page_title: String,
    /// Who resolved the thread, and when (0 if open).
    #[serde(default)]
    pub resolved_by_name: String,
    #[serde(default)]
    pub resolved_at: i64,
}

/// Someone asking for access to a page they can't open.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct AccessRequest {
    pub id: String,
    pub page_id: String,
    pub user_id: String,
    pub user_name: String,
    pub user_email: String,
    pub message: String,
    pub created_at: i64,
}

/// Your email notification settings.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct NotificationSettings {
    /// "off" | "daily"
    pub digest: String,
    pub email_mentions: bool,
    /// Whether this server can send email at all.
    #[serde(default)]
    pub email_available: bool,
    pub email: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct NewComment {
    pub parent_id: Option<String>,
    pub block_id: Option<String>,
    #[serde(default)]
    pub quote: String,
    pub body: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub assignee_id: Option<String>,
    #[serde(default)]
    pub due: Option<String>,
}

// ---------------------------------------------------------------- whiteboards

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct WbElement {
    pub id: String,
    pub page_id: String,
    /// sticky rect ellipse diamond text arrow sticker pen video frame
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub text: String,
    pub color: String,
    pub props: Value,
    pub z: f64,
    pub ts: i64,
}

// ---------------------------------------------------------------- databases

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct DbProp {
    pub id: String,
    pub db_id: String,
    pub name: String,
    /// title text number select multi checkbox date person url relation ai_summary
    pub kind: String,
    /// select: {"options":[{"name","color"}]}; relation: {"target": db_id, "reverse": prop_id}
    pub options: Value,
    pub pos: f64,
    pub restricted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct DbRow {
    pub id: String,
    pub db_id: String,
    pub values: serde_json::Map<String, Value>,
    pub pos: f64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DbData {
    pub props: Vec<DbProp>,
    pub rows: Vec<DbRow>,
    /// row id -> title for rows referenced by relation properties
    pub titles: HashMap<String, String>,
    pub default_view: String,
    /// Property a board groups by when it opens (empty: the first select).
    #[serde(default)]
    pub default_group: String,
    /// Saved views (filters, sorts, grouping, column widths…), as the client stores them.
    #[serde(default)]
    pub views: Value,
}

// ---------------------------------------------------------------- media

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Media {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub region: String,
    pub created_at: i64,
}

// ---------------------------------------------------------------- discovery

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SearchHit {
    pub page_id: String,
    pub title: String,
    pub kind: String,
    pub space_name: String,
    pub snippet: String,
    pub score: f64,
    /// page | row | attachment | comment
    pub source: String,
    pub labels: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub updated_by_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Activity {
    pub page_id: String,
    pub title: String,
    pub kind: String,
    pub space_name: String,
    pub who: String,
    pub action: String,
    pub at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Announcement {
    pub id: String,
    pub title: String,
    pub body: String,
    /// info | notice | critical
    pub severity: String,
    pub author_name: String,
    pub created_at: i64,
    pub pinned: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub link: String,
    pub created_at: i64,
    pub read: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct HomeData {
    pub drafts: Vec<PageMeta>,
    pub starred: Vec<PageMeta>,
    pub recent: Vec<PageMeta>,
    pub feed: Vec<Activity>,
    pub followups: Vec<Comment>,
    pub announcements: Vec<Announcement>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PortalData {
    pub announcements: Vec<Announcement>,
    pub spaces: Vec<Space>,
    pub popular: Vec<(PageMeta, i64)>,
    pub new_pages: Vec<PageMeta>,
}

// ---------------------------------------------------------------- analytics

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PageStats {
    pub views: i64,
    pub unique_viewers: i64,
    pub comments: i64,
    pub reactions: i64,
    pub versions: i64,
    pub daily: Vec<(String, i64)>,
    pub viewers: Vec<(String, i64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SpaceStats {
    pub space_id: String,
    pub name: String,
    pub icon: String,
    pub pages: i64,
    pub created_30d: i64,
    pub views_30d: i64,
    pub unique_30d: i64,
    pub comments_30d: i64,
    pub archived_30d: i64,
    pub archived_total: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct OrgStats {
    pub users: i64,
    pub active_7d: i64,
    pub pages: i64,
    pub views_30d: i64,
    pub daily_views: Vec<(String, i64)>,
    pub daily_active: Vec<(String, i64)>,
    pub daily_edits: Vec<(String, i64)>,
    pub spaces: Vec<SpaceStats>,
    pub top_pages: Vec<(String, String, i64)>,
}

// ---------------------------------------------------------------- AI

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AiReq {
    /// ask | summarize | draft | improve | continue | chart | flow | define | agent
    pub op: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub page_id: Option<String>,
    #[serde(default)]
    pub text: String,
    /// Earlier questions and answers in this conversation, oldest first (for follow-ups).
    #[serde(default)]
    pub history: Vec<AiTurn>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct AiTurn {
    pub q: String,
    pub a: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AiSource {
    pub page_id: String,
    pub title: String,
    pub snippet: String,
    /// The block on the page that best matches the question, for jumping straight to it.
    #[serde(default)]
    pub block: Option<String>,
}

/// One line of the streamed answer from `POST /api/ai/stream` (newline-delimited JSON).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum AiChunk {
    Start { sources: Vec<AiSource>, provider: String },
    Delta { text: String },
    Done { resp: AiResp },
    Error { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AiFeedback {
    pub question: String,
    pub answer: String,
    pub provider: String,
    pub helpful: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AiResp {
    pub text: String,
    pub sources: Vec<AiSource>,
    pub provider: String,
    /// structured payload for chart/flow ops
    pub data: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct GlossaryTerm {
    pub id: String,
    pub term: String,
    pub definition: String,
    pub aliases: Vec<String>,
}

// ---------------------------------------------------------------- automation

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct RuleCondition {
    /// space | label | title_contains | kind | stale_days | status
    pub field: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct RuleAction {
    /// notify | add_label | remove_label | archive | publish | webhook | move
    pub kind: String,
    /// notify: "author" | "admins" | "@handle"; add_label: label; webhook: url; move: space id
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// page_created | page_updated | page_published | comment_added | label_added | row_created | schedule
    pub trigger: String,
    pub conditions: Vec<RuleCondition>,
    pub actions: Vec<RuleAction>,
    pub source_text: String,
    pub created_at: i64,
    pub last_run: i64,
    pub run_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RuleRun {
    pub id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub at: i64,
    pub affected: i64,
    pub status: String,
    pub detail: String,
}

// ---------------------------------------------------------------- sharing & governance

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ShareLink {
    pub token: String,
    pub page_id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub include_children: bool,
    pub views: i64,
    /// Name of the person who created the link.
    #[serde(default)]
    pub created_by: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Restriction {
    pub user_id: String,
    pub name: String,
    pub can_edit: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SpaceMember {
    pub user_id: String,
    pub name: String,
    pub email: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AuditEntry {
    pub id: i64,
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub detail: String,
    pub ip: String,
    pub hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AuditVerify {
    pub ok: bool,
    pub entries: i64,
    pub first_bad: Option<i64>,
}

/// A database snapshot in the server's backups folder.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct BackupFile {
    pub name: String,
    pub size: i64,
    pub created_at: i64,
}

/// Backup status for the admin screen.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BackupStatus {
    /// Where snapshots are written on the server (or this device, in the native app).
    pub folder: String,
    /// Hours between scheduled snapshots; 0 means scheduled backups are off.
    pub every_hours: u64,
    /// How many snapshots are kept.
    pub keep: usize,
    /// Newest first.
    pub files: Vec<BackupFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Elevation {
    pub id: String,
    pub user_name: String,
    pub page_id: String,
    pub page_title: String,
    pub justification: String,
    pub granted_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct OrgSettings {
    pub org_name: String,
    pub ip_allowlist: Vec<String>,
    pub regions: Vec<String>,
    pub default_region: String,
    pub oidc_issuer: String,
    pub oidc_client_id: String,
    pub oidc_client_secret: String,
    pub sso_enforced: bool,
    pub scim_enabled: bool,
    pub public_links_enabled: bool,
    pub public_link_max_days: i64,
    pub guest_access_enabled: bool,
    /// Workspace-wide switch for AI features (Ask AI, summaries, drafting, AI database
    /// columns, natural-language automations). On unless an admin turns it off.
    #[serde(default = "ai_enabled_default")]
    pub ai_enabled: bool,
    /// Whether AI assistants (Claude and other MCP clients) can connect at `/mcp`. On
    /// unless an admin turns it off.
    #[serde(default = "ai_enabled_default")]
    pub connectors_enabled: bool,
}

fn ai_enabled_default() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Integration {
    pub id: String,
    pub name: String,
    /// webhook | jira | linear | github | slack
    pub kind: String,
    pub url: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TaskLink {
    pub id: String,
    pub page_id: String,
    pub quote: String,
    pub title: String,
    pub integration: String,
    pub external_url: String,
    pub status: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ApiToken {
    pub token: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Unfurl {
    pub url: String,
    pub title: String,
    pub description: String,
    pub image: String,
    pub site: String,
}

// ---------------------------------------------------------------- import

/// A platform that pages can be imported from (Notion, ...).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ImportSource {
    /// Stable id used in `POST /api/import/{id}`.
    pub id: String,
    pub name: String,
    pub description: String,
    /// File extensions accepted by the file picker, e.g. ".zip,.md".
    pub accept: String,
    /// Short how-to shown next to the file picker.
    pub help: String,
    /// "file": upload an export; "token": connect with an API token and pick pages.
    #[serde(default)]
    pub mode: String,
}

/// A running or finished import. Every import runs on the server in the background, so it
/// keeps going when the client that started it closes, and any client can see it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ImportJob {
    pub id: String,
    /// running | done | failed | interrupted (the server stopped while it ran)
    pub status: String,
    /// What the import is doing now, e.g. "Reading “Roadmap”" or "Saving pages".
    pub step: String,
    /// Pages and databases read from the source so far.
    pub fetched: usize,
    pub report: Option<ImportReport>,
    pub error: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    pub finished_at: Option<i64>,
    /// Importer id, e.g. "notion" or "notion-api".
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub space_id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Short description: the file name, or the titles of the chosen items.
    #[serde(default)]
    pub label: String,
    /// Items chosen for an API import, kept so the import can be resumed.
    #[serde(default)]
    pub items: Vec<RemoteItem>,
    #[serde(default)]
    pub publish: bool,
    /// Re-reads pages that were already imported (see `RemoteImportReq::refresh`).
    #[serde(default)]
    pub refresh: bool,
    /// The import can be continued: an API import that stopped before finishing.
    #[serde(default)]
    pub resumable: bool,
}

/// Continue a stopped API import. The token is never stored, so it is asked for again.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ResumeImportReq {
    pub token: String,
}

/// A page or database visible through a connected platform's API.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct RemoteItem {
    pub id: String,
    pub title: String,
    pub icon: String,
    /// page | database
    pub kind: String,
    /// Parent item id when the parent is also visible, for showing a tree.
    pub parent_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RemoteListReq {
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RemoteImportReq {
    pub token: String,
    pub space_id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Items to import; their subpages come along.
    pub items: Vec<RemoteItem>,
    #[serde(default = "yes")]
    pub publish: bool,
    /// Read pages that an earlier run already imported again, replacing their content.
    #[serde(default)]
    pub refresh: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ImportReport {
    /// Top-level pages created by the import, in source order.
    pub root_ids: Vec<String>,
    pub pages: usize,
    pub databases: usize,
    pub rows: usize,
    pub files: usize,
    /// Pages and databases skipped because an earlier run already imported them.
    #[serde(default)]
    pub skipped: usize,
    /// Things that could not be imported faithfully (missing files, unsupported content).
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------- realtime

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Peer {
    pub cid: String,
    pub user_id: String,
    pub name: String,
    pub color: String,
    pub block: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

/// Messages exchanged over `/ws/:page_id`. Client → server and server → client share the type;
/// the server stamps `from` (connection id) when relaying.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum WsMsg {
    Welcome { cid: String, peers: Vec<Peer> },
    Join { peer: Peer },
    Leave { cid: String },
    Presence { #[serde(default)] from: String, block: Option<String>, x: Option<f64>, y: Option<f64> },
    Block { #[serde(default)] from: String, block: Block },
    BlockDel { #[serde(default)] from: String, id: String },
    Title { #[serde(default)] from: String, title: String },
    El { #[serde(default)] from: String, el: WbElement },
    ElDel { #[serde(default)] from: String, id: String },
    Burst { #[serde(default)] from: String, emoji: String, x: f64, y: f64 },
    /// Whiteboard laser pointer position (world coordinates).
    Laser { #[serde(default)] from: String, x: f64, y: f64 },
    /// The visible area of a whiteboard (world coordinates), so others can follow along.
    /// `present` asks everyone to follow this person.
    View { #[serde(default)] from: String, x: f64, y: f64, w: f64, h: f64, #[serde(default)] present: bool },
    DbChanged { #[serde(default)] from: String },
    CommentsChanged { #[serde(default)] from: String },
    Reload { #[serde(default)] from: String },
}

pub const PRESENCE_COLORS: [&str; 10] = [
    "#7c5cff", "#ff5c8a", "#14b8a6", "#f59e0b", "#3b82f6", "#ef4444", "#22c55e", "#a855f7", "#ec4899", "#0ea5e9",
];

pub const STICKY_COLORS: [&str; 6] = ["#fde68a", "#fbcfe8", "#bfdbfe", "#bbf7d0", "#ddd6fe", "#fed7aa"];

pub const MAX_BATCH: usize = 1500;

fn default_true() -> bool {
    true
}

impl Default for ServerInfo {
    fn default() -> Self {
        ServerInfo {
            name: String::new(),
            version: String::new(),
            has_users: false,
            registration_open: true,
            sso_enabled: false,
            ai_provider: String::new(),
            flags: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_user_row_accepts_null_last_seen() {
        // A user who has never viewed a page: the server sends an explicit null.
        let json = r##"{"user":{"id":"u1","email":"a@b.c","name":"A","handle":"a","role":"member","color":"#fff","ring":"stable","disabled":false,"created_at":1},"last_seen":null,"provisioned":false}"##;
        let row: AdminUserRow = serde_json::from_str(json).unwrap();
        assert_eq!(row.last_seen, None);
        assert_eq!(row.user.id, "u1");
    }

    #[test]
    fn admin_user_row_round_trips() {
        for last_seen in [None, Some(1_700_000_000_000)] {
            let row = AdminUserRow { user: User { id: "u".into(), ..Default::default() }, last_seen, provisioned: true };
            let back: AdminUserRow = serde_json::from_str(&serde_json::to_string(&row).unwrap()).unwrap();
            assert_eq!(back, row);
        }
    }

    #[test]
    fn admin_user_row_tolerates_missing_fields() {
        let row: AdminUserRow = serde_json::from_str(r#"{"user":{"id":"u","email":"","name":"","handle":"","role":"","color":"","ring":"","disabled":false,"created_at":0}}"#).unwrap();
        assert_eq!(row.last_seen, None);
        assert!(!row.provisioned);
    }
}
