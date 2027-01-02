//! `canopy session` CLI subcommands.

use anyhow::Result;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum SessionAction {
    /// Rename a live interactive session.
    Rename {
        /// Live session id or name.
        target: String,
        /// New session name (1-32 chars, lowercase a-z, digits, '-').
        new_name: String,
    },
    /// Set the harness conversation id of a stored interactive session.
    SetConversation {
        /// Stored session id or name.
        target: String,
        /// Harness conversation id to bind.
        conversation_id: String,
    },
}

pub(crate) fn handle_session_action(action: SessionAction, port: Option<u16>) -> Result<()> {
    match action {
        SessionAction::Rename { target, new_name } => handle_rename(port, &target, &new_name),
        SessionAction::SetConversation {
            target,
            conversation_id,
        } => handle_set_conversation(port, &target, &conversation_id),
    }
}

fn handle_rename(port: Option<u16>, target: &str, new_name: &str) -> Result<()> {
    call_session_tool(
        port,
        "session",
        &serde_json::json!({ "action": "rename", "target": target, "new_name": new_name }),
        print_rename_result,
        || handle_rename_offline(target, new_name),
    )
}

fn handle_set_conversation(port: Option<u16>, target: &str, conversation_id: &str) -> Result<()> {
    call_session_tool(
        port,
        "session",
        &serde_json::json!({ "action": "set_conversation", "target": target, "conversation_id": conversation_id }),
        print_set_conversation_result,
        || handle_set_conversation_offline(target, conversation_id),
    )
}

fn call_session_tool(
    port: Option<u16>,
    tool: &str,
    args: &serde_json::Value,
    print_online: fn(&str) -> Result<()>,
    run_offline: impl FnOnce() -> Result<()>,
) -> Result<()> {
    match crate::daemon::cli_daemon::call_tool(port, tool, args) {
        Ok(text) => print_online(&text),
        Err(err) => {
            if err
                .to_string()
                .contains("could not reach the daemon on port")
            {
                return run_offline();
            }
            Err(err)
        }
    }
}

fn print_rename_result(text: &str) -> Result<()> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        let old = v.get("old_name").and_then(|v| v.as_str()).unwrap_or("?");
        let new = v.get("new_name").and_then(|v| v.as_str()).unwrap_or("?");
        println!("{old} -> {new}");
        return Ok(());
    }
    println!("{text}");
    Ok(())
}

fn print_set_conversation_result(text: &str) -> Result<()> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        let name = v.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let old = v
            .get("old_conversation_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("none");
        let new = v
            .get("new_conversation_id")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        println!("{name}: {old} -> {new}");
        return Ok(());
    }
    println!("{text}");
    Ok(())
}

fn open_offline_db() -> Result<crate::db::Database> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("No home directory"))?;
    let canopy_dir = home.join(".canopy");
    let db_path = crate::domain::db_paths::live_database_path(&canopy_dir);
    // `new_safe`, not `new`: on a pre-rename installation this must migrate
    // `background_agents.db` instead of creating an empty `canopy.db`
    // alongside it (a populated `canopy.db` would then win at startup and
    // strand the legacy data).
    crate::db::Database::new_safe(&db_path, &canopy_dir)
}

fn handle_rename_offline(target: &str, new_name: &str) -> Result<()> {
    let db = open_offline_db()?;
    let result = crate::sessions::rename::rename_live_session(&db, None, target, new_name)
        .map_err(|e| anyhow::anyhow!(e))?;
    println!("{} -> {}", result.old_name, result.new_name);
    Ok(())
}

fn handle_set_conversation_offline(target: &str, conversation_id: &str) -> Result<()> {
    let db = open_offline_db()?;
    let result =
        crate::sessions::conversation_id::set_session_conversation(&db, target, conversation_id)
            .map_err(|e| anyhow::anyhow!(e))?;
    let old = result
        .old_conversation_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("none");
    println!("{}: {old} -> {}", result.name, result.new_conversation_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::SessionAction;
    use clap::{Parser, Subcommand};

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        cmd: Cmd,
    }

    #[derive(Debug, Subcommand)]
    enum Cmd {
        Session {
            #[command(subcommand)]
            action: SessionAction,
        },
    }

    #[test]
    fn parses_session_rename() {
        let cli = Cli::try_parse_from(["canopy", "session", "rename", "alpha", "beta"]).unwrap();
        match cli.cmd {
            Cmd::Session {
                action: SessionAction::Rename { target, new_name },
            } => {
                assert_eq!(target, "alpha");
                assert_eq!(new_name, "beta");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn parses_session_set_conversation() {
        let cli = Cli::try_parse_from([
            "canopy",
            "session",
            "set-conversation",
            "alpha",
            "11111111-1111-4111-8111-111111111111",
        ])
        .unwrap();
        match cli.cmd {
            Cmd::Session {
                action:
                    SessionAction::SetConversation {
                        target,
                        conversation_id,
                    },
            } => {
                assert_eq!(target, "alpha");
                assert_eq!(conversation_id, "11111111-1111-4111-8111-111111111111");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
}
