//! `canopy remote mcp token create|list|revoke`: the local side of scoped
//! Remote MCP tokens.
//!
//! `create` mints a 256-bit secret, prints it once, and stores only its
//! SHA-256 hash with the public `token_id`, scopes and expiry. `list` never
//! shows a secret and shows both origins (`cli` and `oauth`). `revoke` marks
//! the row revoked; the tunnel refuses a revoked token from the next request
//! on, and the daemon's token sync tells the room on its next tick.

use anyhow::{bail, Context as _, Result};
use chrono::{DateTime, Duration, Utc};
use clap::Subcommand;
use rand::RngExt as _;

use super::mcp_client_name::clean_client_name;
use super::mcp_scope;
use super::mcp_token_sync::{queue_revocations, MAX_ACTIVE_TOKENS};
use crate::db::remote_mcp_tokens::{hash_token, RemoteMcpToken, ORIGIN_CLI, ORIGIN_OAUTH};
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::settings::writer::write_keys;

/// Shortest lifetime `--ttl` accepts: 5 minutes.
const MIN_TTL_SECS: i64 = 5 * 60;
/// Longest lifetime `--ttl` accepts: 90 days.
const MAX_TTL_SECS: i64 = 90 * 24 * 60 * 60;
/// Tokens this short or shorter get the `short-lived token` hint on create.
const SHORT_LIVED_SECS: i64 = 24 * 60 * 60;

/// `canopy remote mcp …`
#[derive(Subcommand, Debug)]
pub enum McpAction {
    /// Manage scoped bearer tokens for Remote MCP.
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
    /// Approve, reject, or trust the `workspace` tool's exec requests.
    Workspace {
        #[command(subcommand)]
        action: super::workspace::owner::OwnerAction,
    },
    /// Keep the daemon connected to the relay for Remote MCP without a QR session.
    Autoconnect {
        #[command(subcommand)]
        action: super::mcp_autoconnect::AutoconnectAction,
    },
    /// Let OAuth grants from the relay use scopes here: `off`, `status`, or a
    /// comma-separated list of `read` and `orchestrate`. Off by default.
    Oauth {
        /// `off`, `status`, or scopes such as `read,orchestrate`.
        target: String,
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
        /// Comma-separated scopes: `read`, `orchestrate`, and `workspace`
        /// (opt-in, needs `--allow-workspace-risk`).
        #[arg(long, value_delimiter = ',', required = true)]
        scopes: Vec<String>,
        /// How long the token lives: a number and `m`, `h` or `d`, from 5m to
        /// 90d (`30m`, `2h`, `24h`, `30d`).
        #[arg(long, default_value = "30d")]
        ttl: String,
        /// Old spelling of `--ttl N` in days. Hidden; use `--ttl`.
        #[arg(long, hide = true, conflicts_with = "ttl")]
        ttl_days: Option<i64>,
        /// Required with the `workspace` scope: confirms that cloud agents
        /// may run unsandboxed commands under this owner's account.
        #[arg(long)]
        allow_workspace_risk: bool,
    },
    /// List tokens with their origin and status. Secrets are never shown.
    List,
    /// Revoke a token by its `token_id`, or every active token with `--all`.
    Revoke {
        /// The public id printed by `create` and shown by `list`.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        token_id: Option<String>,
        /// Revoke every active Remote MCP token, of both origins.
        #[arg(long)]
        all: bool,
    },
}

/// Handle one `canopy remote mcp` subcommand.
pub fn handle_mcp_action(action: McpAction) -> Result<()> {
    let action = match action {
        McpAction::Autoconnect { action } => {
            return super::mcp_autoconnect::handle_autoconnect(action);
        }
        McpAction::Oauth { target } => {
            let data_dir = crate::ensure_data_dir()?;
            return handle_oauth(&data_dir, &target);
        }
        McpAction::Token { action } => action,
        McpAction::Workspace { action } => {
            let data_dir = crate::ensure_data_dir()?;
            let db = super::cli::open_db(&data_dir)?;
            return super::workspace::owner::handle(&db, action, Utc::now());
        }
    };
    let data_dir = crate::ensure_data_dir()?;
    let db = super::cli::open_db(&data_dir)?;
    match action {
        TokenAction::Create {
            label,
            scopes,
            ttl,
            ttl_days,
            allow_workspace_risk,
        } => {
            require_workspace_risk_ack(&scopes, allow_workspace_risk)?;
            let lifetime = resolve_ttl(&ttl, ttl_days)?;
            let Some(identity) = crate::remote::auth::load_identity(&data_dir) else {
                bail!(
                    "not signed in: run `canopy remote login` first, then create the token again"
                );
            };
            create(&db, &label, &scopes, lifetime, Utc::now(), identity.id)
        }
        TokenAction::List => list(&db, Utc::now()),
        TokenAction::Revoke { token_id, all } => match (token_id, all) {
            (_, true) => revoke_all(&db, Utc::now()),
            (Some(id), false) => revoke(&db, &id, Utc::now()),
            (None, false) => bail!("name a token id to revoke, or pass --all"),
        },
    }
}

/// The risk banner printed before a `workspace` token is minted.
pub(crate) const WORKSPACE_RISK_BANNER: &str = "WARNING: a `workspace` token lets remote cloud agents run shell commands \
on this machine under your account. Commands are NOT sandboxed. Each exec needs your approval unless you enable trust mode.";

/// A token with the `workspace` scope is refused unless the owner passed
/// `--allow-workspace-risk`. Other scope sets pass untouched.
pub(crate) fn require_workspace_risk_ack(scopes: &[String], allowed: bool) -> Result<()> {
    if !scopes.iter().any(|scope| scope == mcp_scope::WORKSPACE) {
        return Ok(());
    }
    if !allowed {
        bail!("the workspace scope needs --allow-workspace-risk: {WORKSPACE_RISK_BANNER}");
    }
    eprintln!("{WORKSPACE_RISK_BANNER}");
    Ok(())
}

/// The lifetime for `create`: the hidden `--ttl-days N` when given, else
/// `--ttl`. Both are checked against the same 5m..=90d bounds.
pub(crate) fn resolve_ttl(ttl: &str, ttl_days: Option<i64>) -> Result<Duration> {
    match ttl_days {
        Some(days) if days <= 0 => bail!("--ttl-days must be at least 1"),
        Some(days) => parse_ttl(&format!("{days}d")),
        None => parse_ttl(ttl),
    }
}

/// Parse `30m`, `2h`, `24h` or `30d` into a lifetime. Accepts 5 minutes to 90
/// days; anything else, including a zero or unitless value, is an error.
pub(crate) fn parse_ttl(raw: &str) -> Result<Duration> {
    let raw = raw.trim();
    let Some(unit) = raw.chars().last() else {
        bail!("--ttl needs a number and a unit: 30m, 2h, 24h or 30d");
    };
    let digits = raw.get(..raw.len() - unit.len_utf8()).unwrap_or_default();
    let factor: i64 = match unit {
        'm' => 60,
        'h' => 60 * 60,
        'd' => 24 * 60 * 60,
        _ => bail!("--ttl unit must be m, h or d: got {raw:?}"),
    };
    let amount: i64 = digits
        .parse()
        .map_err(|_| anyhow::anyhow!("--ttl needs a whole number before the unit: got {raw:?}"))?;
    let secs = amount.checked_mul(factor).unwrap_or(i64::MAX);
    if !(MIN_TTL_SECS..=MAX_TTL_SECS).contains(&secs) {
        bail!("--ttl must be between 5m and 90d: got {raw:?}");
    }
    Ok(Duration::seconds(secs))
}

/// Mint, store and print one token. `owner_uid` is the GitHub id of this
/// host's owner, embedded in the token so the room can tell whose host it is.
pub(crate) fn create(
    db: &Database,
    label: &str,
    scopes: &[String],
    lifetime: Duration,
    now: DateTime<Utc>,
    owner_uid: u64,
) -> Result<()> {
    if !mcp_scope::known_scopes(scopes) {
        bail!("unknown scope: use read, orchestrate or both");
    }
    if lifetime <= Duration::zero() {
        bail!("--ttl must be at least 5m");
    }
    if active_count(db, now)? >= MAX_ACTIVE_TOKENS {
        bail!("this host already holds {MAX_ACTIVE_TOKENS} active Remote MCP tokens; revoke one first");
    }
    let (secret, token_id) = mint(owner_uid);
    let expires = now + lifetime;
    let token = RemoteMcpToken {
        token_id: token_id.clone(),
        label: label.to_string(),
        token_hash: hash_token(&secret),
        scopes: scopes.join(","),
        created_at: now.to_rfc3339(),
        expires_at: Some(expires.to_rfc3339()),
        revoked_at: None,
        origin: ORIGIN_CLI.to_string(),
        client_name: None,
    };
    db.insert_remote_mcp_token(&token)
        .context("cannot store the token")?;
    println!("token_id: {token_id}");
    println!("token: {secret}");
    if lifetime <= Duration::seconds(SHORT_LIVED_SECS) {
        println!("short-lived token: expires {}", expires.to_rfc3339());
    }
    println!("This token is shown once. Store it now; it cannot be recovered.");
    eprintln!("note: the relay learns of this token while Remote is on and connected.");
    Ok(())
}

/// How many tokens are active now (neither revoked nor expired).
fn active_count(db: &Database, now: DateTime<Utc>) -> Result<usize> {
    Ok(db
        .list_remote_mcp_tokens()?
        .iter()
        .filter(|token| token.origin == ORIGIN_CLI)
        .filter(|token| status_of(token, now) == "active")
        .count())
}

/// Print every token, newest first, with its origin and status. No secret is
/// read.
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

/// Run `canopy remote mcp oauth <target>`: `off`, `status`, or a scope list.
pub(crate) fn handle_oauth(data_dir: &std::path::Path, target: &str) -> Result<()> {
    let target = target.trim();
    if target == "status" {
        let setting = CanopyConfig::load(data_dir).remote.mcp_oauth;
        let db = super::cli::open_db(data_dir)?;
        let tokens = db.list_remote_mcp_tokens()?;
        for line in oauth_status_lines(&setting, &tokens, Utc::now()) {
            println!("{line}");
        }
        return Ok(());
    }
    let scopes = oauth_scopes(target)?;
    let mut array = toml_edit::Array::new();
    for scope in &scopes {
        array.push(scope.as_str());
    }
    write_keys(
        data_dir,
        &[("remote.mcp_oauth", Some(toml_edit::Value::Array(array)))],
    )?;
    let shown = if scopes.is_empty() {
        "off".to_string()
    } else {
        scopes.join(",")
    };
    println!("mcp oauth: {shown}");
    Ok(())
}

/// The scopes named by an `oauth` target: `off` is none; otherwise a
/// comma-separated list where every entry is `read` or `orchestrate`.
pub(crate) fn oauth_scopes(target: &str) -> Result<Vec<String>> {
    if target == "off" {
        return Ok(Vec::new());
    }
    let scopes: Vec<String> = target
        .split(',')
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(unknown) = scopes
        .iter()
        .find(|scope| !mcp_scope::OAUTH_SCOPES.contains(&scope.as_str()))
    {
        bail!("unknown OAuth scope {unknown:?}: use read, orchestrate, or off");
    }
    if scopes.is_empty() {
        bail!("name the scopes OAuth grants may use: read, orchestrate, or off");
    }
    Ok(scopes)
}

/// Mark one token revoked, a host token first and then an OAuth grant. Refuses
/// an unknown or already revoked id. A grant's revoke names its origin.
pub(crate) fn revoke(db: &Database, token_id: &str, now: DateTime<Utc>) -> Result<()> {
    let stamp = now.to_rfc3339();
    let by_host = db.revoke_remote_mcp_token(token_id, &stamp)?;
    if !by_host && !db.revoke_remote_mcp_token_by_origin(ORIGIN_OAUTH, token_id, &stamp)? {
        bail!("no active Remote MCP token with id {token_id}");
    }
    queue_revocations(db, &[token_id.to_string()]);
    println!("revoked {token_id}");
    eprintln!("note: this host refuses the token now; the relay learns of the revocation within a second while Remote is on and connected.");
    Ok(())
}

/// Revoke every active token of both origins, then say how many went.
pub(crate) fn revoke_all(db: &Database, now: DateTime<Utc>) -> Result<()> {
    let ids = db.revoke_all_remote_mcp_tokens(&now.to_rfc3339())?;
    if ids.is_empty() {
        println!("no active Remote MCP tokens to revoke");
        return Ok(());
    }
    queue_revocations(db, &ids);
    println!("revoked {} token(s): {}", ids.len(), ids.join(" "));
    eprintln!("note: this host refuses these tokens now; the relay learns of each revocation within a second while Remote is on and connected.");
    Ok(())
}

/// One `list` line: id, origin, label or OAuth client, scopes, expiry and
/// status. Holds no secret by construction.
pub(crate) fn format_row(token: &RemoteMcpToken, now: DateTime<Utc>) -> String {
    let who = match token.client_name.as_deref() {
        Some(name) => clean_client_name(name),
        None => token.label.clone(),
    };
    let expires = token.expires_at.as_deref().unwrap_or("never");
    format!(
        "{}  {:<6}  {}  scopes={}  expires_at={}  {}",
        token.token_id,
        token.origin,
        who,
        token.scopes,
        expires,
        status_of(token, now)
    )
}

/// The `oauth status` lines: the valid scopes of the setting (or `off`), then
/// one line per live OAuth grant with the scopes that really apply to it.
pub(crate) fn oauth_status_lines(
    setting: &[String],
    tokens: &[RemoteMcpToken],
    now: DateTime<Utc>,
) -> Vec<String> {
    let valid = mcp_scope::valid_oauth_setting(setting);
    let mut lines = vec![format!("mcp oauth: {}", scopes_or_off(&valid))];
    for grant in tokens
        .iter()
        .filter(|token| token.origin == ORIGIN_OAUTH)
        .filter(|token| status_of(token, now) == "active")
    {
        let granted = mcp_scope::parse_scopes(&grant.scopes);
        let effective = mcp_scope::oauth_allowed(&granted, &valid);
        let name = grant.client_name.as_deref().unwrap_or(&grant.label);
        lines.push(format!(
            "  {}  {}  scopes={}",
            grant.token_id,
            clean_client_name(name),
            scopes_or_off(&effective)
        ));
    }
    lines
}

/// The scopes joined by commas, or `off` when there are none.
fn scopes_or_off(scopes: &[String]) -> String {
    if scopes.is_empty() {
        "off".to_string()
    } else {
        scopes.join(",")
    }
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
