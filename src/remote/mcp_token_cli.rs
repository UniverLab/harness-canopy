//! `canopy remote mcp token create|list|revoke`: the local side of scoped
//! Remote MCP tokens.
//!
//! `create` mints a 256-bit secret, prints it once, and stores only its
//! SHA-256 hash with the public `token_id`, scopes and expiry. `list` never
//! shows a secret. `revoke` marks the row revoked; the tunnel refuses a
//! revoked token from the next request on.

use anyhow::{bail, Context as _, Result};
use chrono::{DateTime, Duration, Utc};
use clap::Subcommand;
use rand::RngExt as _;

use super::mcp_scope;
use super::mcp_token_sync::MAX_ACTIVE_TOKENS;
use crate::db::remote_mcp_tokens::{hash_token, RemoteMcpToken};
use crate::db::Database;

/// `canopy remote mcp …`
#[derive(Subcommand, Debug)]
pub enum McpAction {
    /// Manage scoped bearer tokens for Remote MCP.
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
}

/// `canopy remote mcp token …`
#[derive(Subcommand, Debug)]
pub enum TokenAction {
    /// Create a token. The secret is printed once and never stored.
    Create {
        /// Human label shown in `list`.
        #[arg(long)]
        label: String,
        /// Comma-separated scopes: `read`, `orchestrate` or both.
        #[arg(long, value_delimiter = ',', required = true)]
        scopes: Vec<String>,
        /// Days until the token expires.
        #[arg(long, default_value_t = 30)]
        ttl_days: i64,
    },
    /// List tokens with their status. Secrets are never shown.
    List,
    /// Revoke a token by its `token_id`.
    Revoke {
        /// The public id printed by `create` and shown by `list`.
        token_id: String,
    },
}

/// Handle one `canopy remote mcp` subcommand.
pub fn handle_mcp_action(action: McpAction) -> Result<()> {
    let McpAction::Token { action } = action;
    let data_dir = crate::ensure_data_dir()?;
    let db = super::cli::open_db(&data_dir)?;
    match action {
        TokenAction::Create {
            label,
            scopes,
            ttl_days,
        } => {
            let Some(identity) = crate::remote::auth::load_identity(&data_dir) else {
                bail!(
                    "not signed in: run `canopy remote login` first, then create the token again"
                );
            };
            create(&db, &label, &scopes, ttl_days, Utc::now(), identity.id)
        }
        TokenAction::List => list(&db, Utc::now()),
        TokenAction::Revoke { token_id } => revoke(&db, &token_id, Utc::now()),
    }
}

/// Mint, store and print one token. `owner_uid` is the GitHub id of this
/// host's owner, embedded in the token so the room can tell whose host it is.
pub(crate) fn create(
    db: &Database,
    label: &str,
    scopes: &[String],
    ttl_days: i64,
    now: DateTime<Utc>,
    owner_uid: u64,
) -> Result<()> {
    if !mcp_scope::known_scopes(scopes) {
        bail!("unknown scope: use read, orchestrate or both");
    }
    if ttl_days <= 0 {
        bail!("--ttl-days must be at least 1");
    }
    if active_count(db, now)? >= MAX_ACTIVE_TOKENS {
        bail!("this host already holds {MAX_ACTIVE_TOKENS} active Remote MCP tokens; revoke one first");
    }
    let (secret, token_id) = mint(owner_uid);
    let token = RemoteMcpToken {
        token_id: token_id.clone(),
        label: label.to_string(),
        token_hash: hash_token(&secret),
        scopes: scopes.join(","),
        created_at: now.to_rfc3339(),
        expires_at: Some((now + Duration::days(ttl_days)).to_rfc3339()),
        revoked_at: None,
    };
    db.insert_remote_mcp_token(&token)
        .context("cannot store the token")?;
    println!("token_id: {token_id}");
    println!("token: {secret}");
    println!("This token is shown once. Store it now; it cannot be recovered.");
    eprintln!("note: the relay learns of this token while Remote is on and connected.");
    Ok(())
}

/// How many tokens are active now (neither revoked nor expired).
fn active_count(db: &Database, now: DateTime<Utc>) -> Result<usize> {
    Ok(db
        .list_remote_mcp_tokens()?
        .iter()
        .filter(|token| status_of(token, now) == "active")
        .count())
}

/// Print every token, newest first, with its status. No secret is read.
fn list(db: &Database, now: DateTime<Utc>) -> Result<()> {
    let tokens = db.list_remote_mcp_tokens()?;
    if tokens.is_empty() {
        println!("no Remote MCP tokens");
        return Ok(());
    }
    for token in &tokens {
        println!("{}", format_row(token, now));
    }
    Ok(())
}

/// Mark one token revoked. Refuses an unknown or already revoked id.
fn revoke(db: &Database, token_id: &str, now: DateTime<Utc>) -> Result<()> {
    if !db.revoke_remote_mcp_token(token_id, &now.to_rfc3339())? {
        bail!("no active Remote MCP token with id {token_id}");
    }
    println!("revoked {token_id}");
    eprintln!("note: this host refuses the token now; the relay learns of the revocation while Remote is on and connected.");
    Ok(())
}

/// One `list` line: id, status, scopes, label. Holds no secret by construction.
pub(crate) fn format_row(token: &RemoteMcpToken, now: DateTime<Utc>) -> String {
    format!(
        "{}  {:<8}  scopes={}  label={}",
        token.token_id,
        status_of(token, now),
        token.scopes,
        token.label
    )
}

/// `active`, `expired` or `revoked`.
pub(crate) fn status_of(token: &RemoteMcpToken, now: DateTime<Utc>) -> &'static str {
    if token.revoked_at.is_some() {
        return "revoked";
    }
    let expired = token.expires_at.as_deref().is_some_and(|stamp| {
        DateTime::parse_from_rfc3339(stamp).map_or(true, |at| now >= at.with_timezone(&Utc))
    });
    if expired {
        "expired"
    } else {
        "active"
    }
}

/// A fresh `(secret, token_id)`. The secret is `cnpy_<owner_uid>_<64 hex>`:
/// 256 random bits after the owner's GitHub id. The public id is 64 random
/// bits, both from the thread RNG.
pub(crate) fn mint(owner_uid: u64) -> (String, String) {
    let mut rng = rand::rng();
    let secret_bytes: [u8; 32] = std::array::from_fn(|_| rng.random());
    let id_bytes: [u8; 8] = std::array::from_fn(|_| rng.random());
    (
        format!("cnpy_{owner_uid}_{}", to_hex(&secret_bytes)),
        to_hex(&id_bytes),
    )
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
