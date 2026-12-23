use anyhow::{Context, Result};
use std::{env, net::SocketAddr, path::PathBuf, time::Duration};

const PRICE_LIST: &str = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: SocketAddr,
    pub database_url: String,
    /// Shared by every node. Generated into `data_dir` when absent.
    pub master_key: Option<String>,
    pub data_dir: PathBuf,
    /// Set when users reach the UI over HTTPS, so session cookies are marked Secure.
    pub secure_cookies: bool,
    pub max_body_bytes: usize,
    /// How long an upstream may stay silent before we give up on it.
    pub upstream_idle_timeout: Duration,
    pub drain_timeout: Duration,
    /// A public price list in LiteLLM's format, fetched daily. None leaves the built-in one.
    pub price_list_url: Option<String>,
    /// This program, which runs code mode scripts in processes of their own.
    pub runner: PathBuf,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            listen: var("OPNRELAI_LISTEN")
                .unwrap_or_else(|| "0.0.0.0:8080".into())
                .parse()
                .context("OPNRELAI_LISTEN must look like 0.0.0.0:8080")?,
            database_url: var("DATABASE_URL")
                .unwrap_or_else(|| "postgres://opnrelai:opnrelai@localhost:5432/opnrelai".into()),
            master_key: var("OPNRELAI_MASTER_KEY"),
            data_dir: var("OPNRELAI_DATA_DIR").unwrap_or_else(|| "data".into()).into(),
            secure_cookies: var("OPNRELAI_SECURE_COOKIES").is_some_and(|v| v == "true" || v == "1"),
            max_body_bytes: number("OPNRELAI_MAX_BODY_MB", 64)? as usize * 1024 * 1024,
            upstream_idle_timeout: Duration::from_secs(number("OPNRELAI_UPSTREAM_IDLE_SECS", 600)?),
            drain_timeout: Duration::from_secs(number("OPNRELAI_DRAIN_SECS", 30)?),
            price_list_url: var("OPNRELAI_PRICE_LIST_URL").or_else(|| Some(PRICE_LIST.into())).filter(|u| u != "off"),
            // On Linux this still works after the file has been replaced by a newer version.
            runner: if cfg!(target_os = "linux") { "/proc/self/exe".into() } else { env::current_exe()? },
        })
    }
}

fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

fn number(name: &str, default: u64) -> Result<u64> {
    match var(name) {
        Some(v) => v.parse().with_context(|| format!("{name} must be a whole number")),
        None => Ok(default),
    }
}
