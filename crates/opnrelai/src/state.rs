use crate::{
    balance::Health,
    config::Config,
    crypto::Vault,
    limits::{self, Limits},
    logs::{self, Logs},
    mcp::{self, Mcp},
    models,
    snapshot::{self, Snapshot},
};
use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use sqlx::{
    PgPool,
    postgres::{PgListener, PgPoolOptions},
};
use std::{ops::Deref, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub config: Config,
    pub db: PgPool,
    pub vault: Vault,
    pub http: reqwest::Client,
    pub snapshot: ArcSwap<Snapshot>,
    pub health: Health,
    pub logs: Logs,
    pub limits: Arc<Limits>,
    pub mcp: Mcp,
    /// The version of the snapshot in use, for those who want to know when it changes.
    pub changed: watch::Sender<i64>,
    /// Set when this node is about to stop, so endless streams can end.
    pub closing: CancellationToken,
    refreshing: Mutex<()>,
}

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub async fn start(config: Config) -> Result<Self> {
        let db = connect(&config.database_url).await?;
        // sqlx takes an advisory lock, so nodes starting together do not race.
        sqlx::migrate!("../../migrations").run(&db).await.context("database migration failed")?;
        let vault = Vault::open(config.master_key.as_deref(), &config.data_dir)?;
        vault.verify(&db).await?;
        logs::maintain(&db).await?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(config.upstream_idle_timeout)
            // Following a redirect could hand the provider key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let snapshot = ArcSwap::from_pointee(Snapshot::load(&db, &vault).await?);
        let (health, logs, refreshing) = (Health::default(), Logs::start(db.clone()), Mutex::new(()));
        let limits = Arc::new(Limits::new(db.clone()));
        limits.sync().await?;
        let changed = watch::Sender::new(snapshot.load().version);
        let (mcp, closing) = (Mcp::default(), CancellationToken::new());
        let state = Self(Arc::new(Inner {
            config,
            db,
            vault,
            http,
            snapshot,
            health,
            logs,
            limits,
            mcp,
            changed,
            closing,
            refreshing,
        }));
        tokio::spawn(limits::run(state.clone()));
        tokio::spawn(listen(state.clone()));
        tokio::spawn(poll(state.clone()));
        tokio::spawn(clean_up(state.clone()));
        tokio::spawn(mcp::catalog::run(state.clone()));
        tokio::spawn(models::run(state.clone()));
        Ok(state)
    }

    /// Reloads the snapshot if the database has moved on. On failure the old one stays in use.
    pub async fn refresh(&self) -> Result<()> {
        let _guard = self.refreshing.lock().await;
        if snapshot::current_version(&self.db).await? != self.snapshot.load().version {
            let snap = Snapshot::load(&self.db, &self.vault).await?;
            tracing::debug!(version = snap.version, "configuration reloaded");
            let version = snap.version;
            self.snapshot.store(Arc::new(snap));
            self.changed.send_replace(version);
        }
        Ok(())
    }
}

/// Postgres may still be starting, as in `compose up`, so keep trying for a while.
async fn connect(url: &str) -> Result<PgPool> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let options = PgPoolOptions::new().max_connections(10).acquire_timeout(Duration::from_secs(5));
    loop {
        match options.clone().connect(url).await {
            Ok(db) => return Ok(db),
            Err(e) if Instant::now() < deadline => {
                tracing::warn!("waiting for Postgres: {e}");
                sleep(Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e).context("cannot reach Postgres (check DATABASE_URL)"),
        }
    }
}

/// Picks up changes made through other nodes within milliseconds.
async fn listen(state: AppState) {
    loop {
        let result: Result<()> = async {
            let mut listener = PgListener::connect(&state.config.database_url).await?;
            listener.listen_all(["opnrelai_config", mcp::CHANNEL]).await?;
            state.refresh().await?;
            loop {
                // None means the connection dropped and notifications may have been missed;
                // refreshing covers both cases.
                match listener.try_recv().await? {
                    Some(n) if n.channel() == mcp::CHANNEL => state.mcp.hear(n.payload()),
                    Some(_) => state.refresh().await?,
                    None => {
                        state.mcp.forget_tokens();
                        state.refresh().await?;
                    }
                }
            }
        }
        .await;
        if let Err(e) = result {
            tracing::warn!("configuration listener lost Postgres, retrying: {e:#}");
        }
        sleep(Duration::from_secs(2)).await;
    }
}

/// Backstop for anything the listener misses.
async fn poll(state: AppState) {
    loop {
        sleep(Duration::from_secs(15)).await;
        if let Err(e) = state.refresh().await {
            tracing::warn!("serving from cached configuration: {e:#}");
        }
    }
}

/// Safe to run on every node at once.
async fn clean_up(state: AppState) {
    loop {
        if let Err(e) = sqlx::query("delete from sessions where expires_at < now()").execute(&state.db).await {
            tracing::warn!("could not clean up old sessions: {e}");
        }
        let old = "with a as (delete from limit_usage where window_start < now() - interval '62 days'),
            b as (delete from nodes where seen_at < now() - interval '1 hour'),
            c as (delete from mcp_logins where expires_at < now()),
            e as (delete from sign_in_tries where ends_at < now()),
            d as (delete from mcp_sessions where used_at < now() - interval '1 day')
            delete from invites where expires_at < now()";
        if let Err(e) = sqlx::query(old).execute(&state.db).await {
            tracing::warn!("could not clean up old records: {e}");
        }
        state.mcp.sweep();
        if let Err(e) = logs::maintain(&state.db).await {
            tracing::warn!("could not prepare log storage or drop old logs: {e}");
        }
        if let Err(e) = logs::trim(&state.db).await {
            tracing::warn!("could not delete old logs: {e}");
        }
        sleep(Duration::from_secs(3600)).await;
    }
}
