use anyhow::{Context, Result};
use axum::serve::ListenerExt;
use opnrelai::{app, config::Config, mcp::script, state::AppState};
use std::time::Duration;
use tracing_subscriber::EnvFilter;

fn main() -> Result<()> {
    // Before anything else starts, as this process has little memory to spend.
    if std::env::args().nth(1).as_deref() == Some(script::COMMAND) {
        return script::run();
    }
    serve()
}

#[tokio::main]
async fn serve() -> Result<()> {
    let config = Config::from_env()?;
    // The container image has no shell or curl, so the binary checks itself.
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        let url = format!("http://127.0.0.1:{}/healthz", config.listen.port());
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?
            .get(url)
            .send()
            .await?
            .error_for_status()?;
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("OPNRELAI_LOG").unwrap_or_else(|_| EnvFilter::new("info")))
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    let address = listener.local_addr()?;
    // Without this, the system holds small chunks back to send them together, and streams stutter.
    let listener = listener.tap_io(|io| drop(io.set_nodelay(true)));
    let state = AppState::start(config).await?;
    tracing::info!("OpnRelAI is listening on http://{address}");

    let (tx, rx) = tokio::sync::oneshot::channel();
    let drain = state.config.drain_timeout;
    let logs = state.clone();
    let closing = state.clone();
    let server = axum::serve(listener, app(state)).with_graceful_shutdown(async move {
        shutdown_signal().await;
        tracing::info!("shutting down, letting running requests finish");
        closing.closing.cancel();
        let _ = tx.send(());
    });
    tokio::select! {
        r = server => r?,
        _ = async { let _ = rx.await; tokio::time::sleep(drain).await } => {
            tracing::warn!("some requests were still running after {drain:?} and were cut off");
        }
    }
    logs.logs.close(Duration::from_secs(5)).await;
    logs.limits.close(Duration::from_secs(3)).await;
    Ok(())
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
