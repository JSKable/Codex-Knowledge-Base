use codex_server::{spawn, Config};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let cfg = Config::from_env();
    match spawn(cfg.clone()).await {
        Ok(addr) => {
            tracing::info!("Codex is running at http://{addr} (data: {})", cfg.data_dir.display());
            if cfg.anthropic_key.is_none() {
                tracing::info!("AI: local engine (set ANTHROPIC_API_KEY to use Claude)");
            }
        }
        Err(e) => {
            eprintln!("failed to start: {e}");
            std::process::exit(1);
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutting down");
}
