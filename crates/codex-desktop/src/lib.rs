//! Codex native shell. The app embeds a complete Codex server (SQLite + REST + WebSocket)
//! bound to the loopback interface, so it works fully offline as a personal workspace.
//! The bundled web client asks for that server's address through the `server_url`
//! command; from Settings a user can instead point the app at a hosted team server.

use std::{net::SocketAddr, path::PathBuf};
use tauri::Manager;

#[cfg(desktop)]
mod updates;

struct LocalServer(SocketAddr);

#[tauri::command]
fn server_url(state: tauri::State<'_, LocalServer>) -> String {
    format!("http://{}", state.0)
}

/// Settings → "Check for updates".
#[tauri::command]
async fn check_for_updates(app: tauri::AppHandle) -> Result<String, String> {
    #[cfg(desktop)]
    return updates::check(&app).await;
    #[cfg(mobile)]
    {
        let _ = app;
        Ok("Updates for this app come from your app store.".into())
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(48123)
}

fn start_server(data_dir: PathBuf) -> SocketAddr {
    let port = free_port();
    let bind: SocketAddr = ([127, 0, 0, 1], port).into();
    let cfg = codex_server::Config {
        data_dir,
        web_dir: None,
        bind,
        public_url: format!("http://127.0.0.1:{port}"),
        anthropic_key: std::env::var("ANTHROPIC_API_KEY").ok().filter(|k| !k.is_empty()),
        ai_model: std::env::var("CODEX_AI_MODEL").unwrap_or_else(|_| codex_server::Config::default_ai_model()),
        trust_proxy: false,
        seed_demo: true,
    };
    tauri::async_runtime::block_on(codex_server::spawn(cfg)).expect("failed to start the embedded Codex server")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("codex"));
            std::fs::create_dir_all(&dir)?;
            let addr = start_server(dir);
            app.manage(LocalServer(addr));
            #[cfg(desktop)]
            updates::init(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![server_url, check_for_updates])
        .run(tauri::generate_context!())
        .expect("error while running Codex");
}
