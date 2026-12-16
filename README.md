# Codex

A collaborative knowledge platform written in Rust: structured pages, live docs, whiteboards,
relational databases, video messages, comments and AI in one workspace. It runs as a hosted web app
and as a native app for macOS, Windows, Linux, Android and iOS.

![Editing a page](docs/screenshots/06-page-edit.png)

| | |
|---|---|
| ![Home](docs/screenshots/02-home.png) | ![Whiteboard with a live collaborator](docs/screenshots/21-wb-grace.png) |
| ![Database table](docs/screenshots/23-db-table.png) | ![Kanban board](docs/screenshots/24-db-board.png) |
| ![Version diff](docs/screenshots/09-history.png) | ![AI answers with sources](docs/screenshots/10-ai.png) |

## Architecture

The whole stack is Rust, organized as a Cargo workspace:

| Crate | What it is |
|---|---|
| `crates/codex-core` | Shared types (pages, blocks, whiteboard elements, database rows, realtime messages), used by server and client |
| `crates/codex-server` | Axum REST + WebSocket server on SQLite (FTS5 search, WAL). Library (`codex_server::spawn`) and binary |
| `crates/codex-web` | Leptos client compiled to WebAssembly with Trunk. The same UI serves browsers and the native apps |
| `crates/codex-desktop` | Tauri 2 shell for macOS, Windows, Linux, Android and iOS that embeds the full server |

**Hosted:** a single `codex-server` binary serves the web client, the API and WebSockets.

**Native:** the app starts a private Codex server on `127.0.0.1` with its data in the app data
directory, so it works offline as a personal workspace. Under **Settings → Server** you can point it
at a hosted team server instead.

## Features

### Content
- **Pages** made of blocks: headings, lists, to-dos, toggles, quotes, callouts, code, tables, dividers, images, video, embeds, charts and diagrams. Includes a slash menu, markdown shortcuts, drag-and-drop reordering and a floating format toolbar.
- **Draft → publish workflow** with **version history**: side-by-side diff between any two versions (or the draft), restore, archive, and move.
- **Live docs** are always-live, co-edited documents. They convert to and from structured pages in both directions.
- **Whiteboards**: stickies, shapes, text, connectors, pen, stickers, frames, images and video, with pan/zoom, live cursors and emoji reactions. A sticky converts into a task in an external tracker.
- **Databases**:
  - Table, board (kanban) and cards views.
  - Property types: text, number, select, multi-select, person, date, checkbox, URL, **relation** and **AI summary**.
  - Sort, filter, a row detail drawer, per-property restrictions, and a read API (`GET /api/v1/databases/{id}/rows`).
- **Video messages**: record screen, camera, or screen with a camera bubble, right in the browser. Insert them into pages or comments.
- **Templates**, page tree, child pages, starring, labels, and Markdown export.
- **Import from other tools**: bring pages in from **Notion** from a space's **Import** button, either by uploading its "Markdown & CSV" export zip or by connecting with a Notion API token and picking the pages to import (no export needed). Page hierarchy and sidebar order, formatting, links between pages, images, attachments and databases (with typed columns) come across. Imports run on the server in the background, so closing the browser or app doesn't stop them, and the **Imports** tab shows their progress from any device. A token import that stops (an error or a server restart) can be resumed: it skips everything already imported and never creates duplicates. In the desktop and mobile apps, imports run on whichever server the app is connected to: the built-in one by default, or your Codex server if you set one under Server. Importers share one interface (`crates/codex-server/src/import`), so more platforms can be added.

### Collaboration
- **Real-time co-editing** over WebSockets with presence avatars, per-block cursors and live whiteboard cursors. Conflicts resolve per block or element with last-writer-wins.
- **Unified comments**: page-level and inline (anchored to text) threads, replies, resolve, reactions, @mentions, attachments, follow-up assignments with due dates, and filters.
- **Notifications** for mentions, replies, assignments, shares and watched pages.
- **Spaces** with roles (admin / editor / commenter / viewer) and default access, **page restrictions** inherited by the subtree, **guests**, and **public links** with expiry, child-page inclusion, view counts and revocation.
- **Semantic search**: SQLite FTS5 ranking plus synonym/stem expansion, with a ⌘K palette.
- **Home dashboard** (recent, starred, assigned, activity, announcements) and a **portal** of spaces.
- **Analytics**: per-page views and readers, plus organization-wide activity, active users, top pages and space health.
- **Cross-tool**:
  - Create tasks in another tool from a text selection, a sticky or a page. Each tracker you add is an outgoing webhook that receives `{title, description, source, requested_by}`: point it at your tracker's inbound endpoint or at an automation bridge such as Zapier or n8n. There are no native Jira, Linear or GitHub API clients.
  - URL **unfurls**, and embeds for YouTube, Loom, Figma and others.
  - An iframe **embed** code for any page that respects permissions.

### AI
- **Q&A over your workspace** with cited sources. It only retrieves pages the asking user can read.
- A **research agent** (multi-step retrieval) that is gated to the preview/canary release rings.
- **Drafting** a new page, plus **summaries** of pages and database rows.
- **Improve writing**, a **glossary** with AI-suggested definitions, **text → chart** and **text → flow diagram**.
- **Plain-language automation rules**, e.g. "when a page is labeled incident, notify the owner".
- **Providers:** with `ANTHROPIC_API_KEY` set, AI features use Claude. Without a key, a built-in local engine (extractive retrieval, summarization and heuristics) keeps every AI feature working offline, with lower quality. Each answer shows which one wrote it.
- **Answers:** Ask AI answers stream in as they are written (`POST /api/ai/stream`, newline-delimited JSON), keep the conversation for follow-up questions, suggest what to ask next, and cite sources that link to the exact passage. People can rate answers; admins see the totals under Admin → Settings → AI features.

### Automation
- Event triggers: page created, updated or published; label added; comment added; database row changed. Scheduled sweeps cover all pages.
- Conditions on space, label, kind, title and staleness. Actions: label, notify, archive, move, comment, create a task, AI summary, webhook.
- Each run processes at most **1,500 items**. The rest continue on the next sweep, and every run is logged.

### Enterprise and security
- **Tamper-evident audit log**: every entry is hash-chained to the previous one. Admins can verify integrity in one click and export CSV.
- **Granular permissions**: org roles (admin / member / guest), space roles, page restrictions and database property restrictions.
- **Break-glass access**: an admin can open a restricted page only by giving a justification. That access is time-boxed, audited, and **alerts the page author**.
- **SSO via OpenID Connect** (Okta, Entra ID, Google and others), with optional enforcement.
- **SCIM 2.0** user provisioning at `/scim/v2/Users`, using a rotatable bearer token.
- **IP allowlist** (CIDR), **data residency** (region per space; media stored per region), and organization-wide sharing policy toggles.
- **Release rings** (stable / preview / canary) per user, gating preview features.
- Passwords are hashed with Argon2. API tokens are personal and revocable.

> **SAML is not built in.** Single sign-on uses OpenID Connect, which every major IdP that supports SAML also supports. If you need SAML specifically, put a SAML→OIDC bridge such as Keycloak or Dex in front of Codex.

## Running

### Hosted (Docker)

```sh
docker build -t codex .
docker run -p 8080:8080 -v codex-data:/data -e ANTHROPIC_API_KEY=... codex
```

Then open http://localhost:8080. The first account you register becomes the organization admin, and a demo workspace is seeded.

### From source

Requirements: Rust (stable), the `wasm32-unknown-unknown` target and [Trunk](https://trunkrs.dev).

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk --locked

# build the web client, then run the server, which serves it
(cd crates/codex-web && trunk build --release)
CODEX_WEB_DIR=crates/codex-web/dist cargo run --release -p codex-server
```

For a single self-contained binary with the client baked in, build with
`cargo build --release -p codex-server --features embed-web`.

| Variable | Default | Purpose |
|---|---|---|
| `CODEX_BIND` / `PORT` | `0.0.0.0:8080` | Listen address |
| `CODEX_DATA_DIR` | `./data` | SQLite database and uploaded media |
| `CODEX_WEB_DIR` | auto | Directory of the built web client |
| `CODEX_PUBLIC_URL` | `http://localhost:<port>` | External URL, used for links, SSO redirects and the AI connector (`<url>/mcp`) |
| `ANTHROPIC_API_KEY` | unset | Enables Claude for AI features |
| `CODEX_AI_MODEL` | built-in default | Override the Claude model |
| `CODEX_TRUST_PROXY` | unset | Trust `X-Forwarded-For` (needed for the IP allowlist behind a proxy) |
| `CODEX_NO_SEED` | unset | Skip the demo workspace |
| `CODEX_SMTP_URL` | unset | SMTP server for notification emails and daily digests, e.g. `smtps://user:pass@smtp.example.com` |
| `CODEX_MAIL_FROM` | `Codex <codex@localhost>` | Sender address for those emails |
| `CODEX_BACKUP_HOURS` | `24` | Hours between automatic database snapshots; `0` turns them off |
| `CODEX_BACKUP_KEEP` | `14` | How many snapshots to keep |
| `CODEX_NOTION_API_URL` | `https://api.notion.com/v1` | Notion API base for the Notion importer (for a proxy or a test mock) |

### Connect Claude (and other AI assistants)

Codex is a remote [MCP](https://modelcontextprotocol.io) server at `/mcp`. Add it to Claude as a custom connector and Claude can search, read and write your workspace **as you**: it sees only what you can see, and what it writes is recorded as yours.

1. Make the server reachable from the internet at an https address on port 443. Set `CODEX_PUBLIC_URL` to it (behind a proxy, `CODEX_TRUST_PROXY=1` also works). If you use the IP allowlist, allow [Anthropic's IP ranges](https://platform.claude.com/docs/en/api/ip-addresses).
2. In Claude, open **Settings → Connectors → Add custom connector** and paste `https://your-codex.example.com/mcp`. Codex shows the address to copy under **Settings → Connect to Claude**.
3. Sign in when Claude opens Codex's approval page, then choose **Allow**. If you're already signed in to Codex in that browser, it's one click. People who sign in with SSO can paste a personal API token instead.

Tools:
- `search`, `get_page`, `list_spaces`, `list_pages`, `get_comments` and `ask` (when AI is on) read the workspace.
- `create_page`, `append_to_page`, `add_comment` and `add_database_row` write to it.

How it works:
- **Transport:** Streamable HTTP with JSON responses.
- **OAuth 2.1:** Codex is its own authorization server.
  - Claude can identify itself by dynamic client registration or a client ID metadata document.
  - Sign-in uses PKCE (S256).
  - Access tokens last one hour and only work at `/mcp`.
  - Refresh tokens rotate and last 30 days.
- **API key instead:** in Claude, choose **API key** with `Authorization: Bearer` and paste a personal API token.
- **Managing access:** people see and disconnect their connections under **Settings → Connected apps**. Admins can turn connectors off for everyone under **Admin → Security → AI connectors**. Approvals and disconnections are recorded in the audit log.

### Backups

The server snapshots its database automatically, by default once a day, into `backups/` in the data directory, and keeps the newest 14. Snapshots are taken from a separate read connection, so they never pause editing.

Admins can also manage backups under **Admin → Backups**:
- take a snapshot on demand and download any snapshot;
- download a **full backup**: one zip with the database, every uploaded file and restore instructions.

To restore, stop the server, put the backup's `codex.db` (and `regions/` folder, for a full backup) into the data directory in place of the current ones, and start it again.

### Native apps (Tauri 2)

```sh
cargo install tauri-cli --version "^2" --locked
cd crates/codex-desktop

cargo tauri dev                     # desktop, hot reload
cargo tauri build                   # installers for the current OS (.dmg/.app, .msi/.exe, .deb/.rpm/.AppImage)

cargo tauri android init && ./android/patch-android.sh && cargo tauri android build    # needs the Android SDK + NDK
cargo tauri ios init && cargo tauri ios build            # needs macOS + Xcode + an Apple team
```

On Linux, install `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev` first.

The **Release** GitHub Actions workflow builds all of these: macOS (Apple Silicon and Intel), Windows, Linux, an Android APK/AAB, an iOS simulator build, and the server container. Publishing a release on GitHub (for example `v0.3.0`) runs it and attaches every build to that release. You can also run it manually: give the tag of an existing release to attach builds to it, or leave the tag empty to only build (the files then appear on the run page).

Signing is not configured for macOS, Windows or the app stores. Store releases (App Store, Play Store, notarized macOS, signed Windows) need your own certificates, added as repository secrets.

#### Automatic updates (desktop)

The desktop apps check for a new version when they start (Settings → **Check for updates** does it on demand). They ask before installing, verify the download's signature, then install and restart. This covers macOS, Windows and the Linux AppImage; `.deb`/`.rpm` installs and phones update the usual way.

It needs a signing key pair, set up once:
1. On your own machine: `cargo tauri signer generate -w ~/.tauri/codex.key`. Choose a password, and keep the key file and password safe: without them you can't ship updates to existing installs.
2. In the repository's **Settings → Secrets and variables → Actions**:
   - secret `TAURI_SIGNING_PRIVATE_KEY`: the contents of `~/.tauri/codex.key`;
   - secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: its password;
   - variable `TAURI_UPDATER_PUBKEY`: the contents of `~/.tauri/codex.key.pub`.

From the next release on, the Release workflow builds the public key into the apps, signs the update files and attaches `latest.json`, the update feed. Apps from earlier releases don't have the updater, so people install that release by hand once.

Apps download updates from the newest GitHub release (`plugins.updater.endpoints` in `crates/codex-desktop/tauri.conf.json`). That only works without signing in while the repository is public. For a private repository, publish releases somewhere public, such as a separate public repository for releases, and point the endpoint there.

## Testing

```sh
cargo test -p codex-core -p codex-server
```

Besides unit tests, this runs:
- `crates/codex-server/tests/api_access.rs`: who can see what, through the real HTTP API: sign-up, space roles, guests, page restrictions (including in search, AI answers and the read API), public links (scope, expiry, revocation, restricted child pages) and break-glass access.
- `crates/codex-server/tests/unicode_robustness.rs`: every text-processing function over awkward Unicode, so none can crash.

`tests/e2e/` holds the Playwright scripts used to drive the app end to end. `tests/e2e/run.sh` starts servers and runs them all; CI runs it on every pull request:
- `e2e.js`: registration, pages, comments, history, AI, admin.
- `e2e2.js`: two users co-editing live docs and whiteboards, databases, sharing and public links.
- `mobile.js`: phone layout: the sidebar drawer (swipes, scrim, Android Back button) and the Admin people list.
- `load.js`: whiteboard load test; fails if any of the 200 clients can't connect or drops, or if p99 edit latency is over 1 s.

`tests/scale/` seeds a workspace the size of a large Notion import (16,431 pages) and measures how long the app freezes while loading, opening pages and editing titles.

Whiteboard scale was measured with `load.js` against a release build. 200 concurrent collaborators each moved a cursor at 10 Hz and edited a sticky every 2 s:
- All 200 stayed connected, at about 400k messages/s fanned out.
- Edit latency to every peer: p50 24 ms, p95 75 ms, p99 102 ms.

A client that falls behind is told to resync from the server rather than silently missing updates.

## License

MIT
