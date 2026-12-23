//! Encryption of stored secrets, password hashing, and token generation.
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow, bail};
use argon2::{Argon2, PasswordHasher, PasswordVerifier, password_hash::phc::PasswordHash};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::Path, sync::LazyLock};
use tokio::sync::Semaphore;

const KEY_CHECK: &[u8] = b"opnrelai key check";
/// Every virtual key starts with this, which also lets the relay spot one in a forwarded header.
pub const VIRTUAL_KEY_PREFIX: &str = "sk-opn-";

pub fn random<const N: usize>() -> [u8; N] {
    let mut buf = [0; N];
    getrandom::fill(&mut buf).expect("the operating system provides randomness");
    buf
}

/// Hash for high-entropy tokens (sessions, virtual keys). Passwords use Argon2 instead.
pub fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub fn new_session_token() -> String {
    URL_SAFE_NO_PAD.encode(random::<32>())
}

pub fn new_virtual_key() -> String {
    format!("{VIRTUAL_KEY_PREFIX}{}", hex::encode(random::<24>()))
}

pub struct Vault(Aes256Gcm);

impl Vault {
    /// Uses the configured key, or the one in the data directory, creating it on first run.
    pub fn open(configured: Option<&str>, data_dir: &Path) -> Result<Self> {
        let encoded = match configured {
            Some(k) => k.to_owned(),
            None => load_or_create_key(&data_dir.join("master.key"))?,
        };
        let bytes = STANDARD
            .decode(encoded.trim())
            .ok()
            .filter(|b| b.len() == 32)
            .context("the master key must be 32 bytes in base64 (make one with: openssl rand -base64 32)")?;
        Ok(Self(Aes256Gcm::new_from_slice(&bytes).map_err(|e| anyhow!("{e}"))?))
    }

    /// `context` ties the ciphertext to its row, so it cannot be moved to another one.
    pub fn seal(&self, plain: &[u8], context: &[u8]) -> Vec<u8> {
        let nonce = random::<12>();
        let mut out = nonce.to_vec();
        out.extend(
            self.0
                .encrypt(&nonce.into(), Payload { msg: plain, aad: context })
                .expect("AES-GCM accepts any short message"),
        );
        out
    }

    pub fn unseal(&self, sealed: &[u8], context: &[u8]) -> Result<Vec<u8>> {
        let (nonce, body) = sealed.split_first_chunk::<12>().context("secret is truncated")?;
        self.0
            .decrypt(&(*nonce).into(), Payload { msg: body, aad: context })
            .map_err(|_| anyhow!("secret cannot be decrypted with this master key"))
    }

    /// Records the key on first run and refuses to start with a different one later.
    pub async fn verify(&self, db: &PgPool) -> Result<()> {
        sqlx::query("insert into instance (key_check) values ($1) on conflict do nothing")
            .bind(self.seal(KEY_CHECK, b"instance"))
            .execute(db)
            .await?;
        let stored: Vec<u8> = sqlx::query_scalar("select key_check from instance").fetch_one(db).await?;
        if self.unseal(&stored, b"instance").ok().as_deref() != Some(KEY_CHECK) {
            bail!(
                "this master key does not match the database. Every node must use the same key: \
                 set OPNRELAI_MASTER_KEY, or copy master.key from the first node's data directory"
            );
        }
        Ok(())
    }
}

fn load_or_create_key(path: &Path) -> Result<String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path) {
        Ok(mut f) => {
            let key = STANDARD.encode(random::<32>());
            f.write_all(key.as_bytes())?;
            f.sync_all()?;
            tracing::warn!(
                "generated a master key at {}. Back it up: stored provider keys cannot be read without it",
                path.display()
            );
            Ok(key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
        }
        Err(e) => Err(e).with_context(|| format!("cannot create {}", path.display())),
    }
}

/// Argon2 is deliberately expensive, so a burst of logins must not take over every core.
static HASHING: Semaphore = Semaphore::const_new(2);
/// Checked when the account does not exist, so response time does not reveal which emails do.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| hash_blocking("not a real password"));

fn hash_blocking(password: &str) -> String {
    Argon2::default().hash_password(password.as_bytes()).expect("default Argon2 settings are valid").to_string()
}

pub async fn hash_password(password: String) -> Result<String> {
    let _permit = HASHING.acquire().await?;
    Ok(tokio::task::spawn_blocking(move || hash_blocking(&password)).await?)
}

pub async fn verify_password(password: String, stored: Option<String>) -> Result<bool> {
    let _permit = HASHING.acquire().await?;
    Ok(tokio::task::spawn_blocking(move || {
        let exists = stored.is_some();
        let hash = stored.unwrap_or_else(|| DUMMY_HASH.clone());
        let ok =
            PasswordHash::new(&hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok());
        ok && exists
    })
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Vault {
        Vault::open(Some(&STANDARD.encode([7u8; 32])), Path::new("/nonexistent")).unwrap()
    }

    #[test]
    fn secrets_round_trip_and_are_bound_to_their_row() {
        let v = vault();
        let sealed = v.seal(b"sk-secret", b"row-a");
        assert_eq!(v.unseal(&sealed, b"row-a").unwrap(), b"sk-secret");
        assert!(v.unseal(&sealed, b"row-b").is_err());
        assert_ne!(sealed, v.seal(b"sk-secret", b"row-a"));
    }

    #[test]
    fn rejects_malformed_master_key() {
        assert!(Vault::open(Some("short"), Path::new("/nonexistent")).is_err());
    }

    #[tokio::test]
    async fn passwords_verify() {
        let h = hash_password("correct horse".into()).await.unwrap();
        assert!(verify_password("correct horse".into(), Some(h.clone())).await.unwrap());
        assert!(!verify_password("wrong".into(), Some(h)).await.unwrap());
        assert!(!verify_password("not a real password".into(), None).await.unwrap());
    }
}
