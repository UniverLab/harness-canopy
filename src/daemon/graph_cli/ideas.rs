//! `canopy graph enqueue` / `ideas` / `skip-idea` / `remove-idea`.
//!
//! Mutations delegate to the daemon's `graph_control` MCP tool (never the
//! local database); `ideas` reads the local database like `list`/`info`.
use anyhow::Result;

use super::resolve::resolve_graph;
use super::GraphAction;
use crate::daemon::cli_daemon::call_tool;
use crate::db::Database;
use crate::domain::graphs::GraphIdeaStatus;

/// The idea-queue verbs handled ahead of `handle_graph_action`'s main
/// match, mirroring `handle_graph_lifecycle_action`. Returns `true` when
/// `action` was one of them.
pub(crate) fn try_handle_graph_idea_action(
    db: &Database,
    port_override: Option<u16>,
    action: &GraphAction,
) -> Result<bool> {
    match action {
        GraphAction::Enqueue {
            id_or_name,
            idea,
            title,
            no_start,
        } => {
            handle_graph_enqueue(
                db,
                port_override,
                id_or_name,
                idea,
                title.as_deref(),
                *no_start,
            )?;
        }
        GraphAction::Ideas {
            id_or_name,
            status,
            json,
        } => {
            handle_graph_ideas(db, id_or_name, status.as_deref(), *json)?;
        }
        GraphAction::SkipIdea {
            id_or_name,
            idea_id,
        } => {
            handle_graph_skip_idea(db, port_override, id_or_name, idea_id)?;
        }
        GraphAction::RemoveIdea {
            id_or_name,
            idea_id,
        } => {
            handle_graph_remove_idea(db, port_override, id_or_name, idea_id)?;
        }
        GraphAction::CancelIdea {
            id_or_name,
            idea_id,
            reason,
        } => {
            handle_graph_cancel_idea(db, port_override, id_or_name, idea_id, reason.as_deref())?;
        }
        GraphAction::EditIdea {
            id_or_name,
            idea_id,
            idea,
            title,
        } => {
            handle_graph_edit_idea(
                db,
                port_override,
                id_or_name,
                idea_id,
                idea.as_deref(),
                title.as_deref(),
            )?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

pub(crate) fn handle_graph_enqueue(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    idea: &str,
    title: Option<&str>,
    no_start: bool,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;
    let mut args = serde_json::json!({ "action": "enqueue_idea", "graph_id": lp.id, "idea": idea });
    if let Some(title) = title {
        args["title"] = serde_json::json!(title);
    }
    if no_start {
        args["auto_start"] = serde_json::json!(false);
    }
    println!("{}", call_tool(port_override, "graph_control", &args)?);
    Ok(())
}

pub(crate) fn handle_graph_ideas(
    db: &Database,
    id_or_name: &str,
    status: Option<&str>,
    json: bool,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;
    let filter = match status.map(str::trim) {
        None | Some("") => None,
        Some(raw) => match raw.to_lowercase().as_str() {
            "pending" => Some(GraphIdeaStatus::Pending),
            "running" => Some(GraphIdeaStatus::Running),
            "completed" => Some(GraphIdeaStatus::Completed),
            "failed" => Some(GraphIdeaStatus::Failed),
            "skipped" => Some(GraphIdeaStatus::Skipped),
            _ => anyhow::bail!("Unknown idea status '{raw}'."),
        },
    };
    let ideas = db.list_graph_ideas(&lp.id, filter)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&ideas)?);
        return Ok(());
    }
    if ideas.is_empty() {
        println!(" (no ideas queued)");
        return Ok(());
    }
    for idea in &ideas {
        let title = idea
            .title
            .as_deref()
            .map(|t| format!(" \"{t}\""))
            .unwrap_or_default();
        println!(
            " {} {}{}  {}",
            idea.status.as_str(),
            &idea.id[..idea.id.len().min(8)],
            title,
            idea.idea.lines().next().unwrap_or("")
        );
    }
    Ok(())
}

pub(crate) fn handle_graph_skip_idea(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    idea_id: &str,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;
    println!(
        "{}",
        call_tool(
            port_override,
            "graph_control",
            &serde_json::json!({
                "action": "skip_idea",
                "graph_id": lp.id,
                "idea_id": idea_id,
            }),
        )?
    );
    Ok(())
}

pub(crate) fn handle_graph_remove_idea(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    idea_id: &str,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;
    println!(
        "{}",
        call_tool(
            port_override,
            "graph_control",
            &serde_json::json!({
                "action": "remove_idea",
                "graph_id": lp.id,
                "idea_id": idea_id,
            }),
        )?
    );
    Ok(())
}

pub(crate) fn handle_graph_cancel_idea(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    idea_id: &str,
    reason: Option<&str>,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;
    let mut args = serde_json::json!({
        "action": "cancel_idea",
        "graph_id": lp.id,
        "idea_id": idea_id,
    });
    if let Some(reason) = reason {
        args["reason"] = serde_json::json!(reason);
    }
    println!("{}", call_tool(port_override, "graph_control", &args)?);
    Ok(())
}

pub(crate) fn handle_graph_edit_idea(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    idea_id: &str,
    idea: Option<&str>,
    title: Option<&str>,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;
    let mut args = serde_json::json!({
        "action": "edit_idea",
        "graph_id": lp.id,
        "idea_id": idea_id,
    });
    if let Some(idea) = idea {
        args["idea"] = serde_json::json!(idea);
    }
    if let Some(title) = title {
        args["title"] = serde_json::json!(title);
    }
    println!("{}", call_tool(port_override, "graph_control", &args)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::GraphAction;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(subcommand)]
        action: GraphAction,
    }

    #[test]
    fn idea_queue_subcommands_parse_arguments_and_options() {
        let cli = TestCli::try_parse_from([
            "canopy",
            "enqueue",
            "graph-id",
            "plain text idea",
            "--title",
            "Short title",
            "--no-start",
        ])
        .expect("enqueue parses");
        assert!(matches!(
            cli.action,
            GraphAction::Enqueue {
                id_or_name,
                idea,
                title: Some(title),
                no_start: true,
            } if id_or_name == "graph-id" && idea == "plain text idea" && title == "Short title"
        ));

        let cli = TestCli::try_parse_from([
            "canopy", "ideas", "graph-id", "--status", "pending", "--json",
        ])
        .expect("ideas parses");
        assert!(matches!(
            cli.action,
            GraphAction::Ideas {
                id_or_name,
                status: Some(status),
                json: true,
            } if id_or_name == "graph-id" && status == "pending"
        ));

        let cli = TestCli::try_parse_from(["canopy", "skip-idea", "graph-id", "idea-prefix"])
            .expect("skip-idea parses");
        assert!(matches!(
            cli.action,
            GraphAction::SkipIdea { id_or_name, idea_id }
                if id_or_name == "graph-id" && idea_id == "idea-prefix"
        ));

        let cli = TestCli::try_parse_from(["canopy", "remove-idea", "graph-id", "idea-prefix"])
            .expect("remove-idea parses");
        assert!(matches!(
            cli.action,
            GraphAction::RemoveIdea { id_or_name, idea_id }
                if id_or_name == "graph-id" && idea_id == "idea-prefix"
        ));

        let cli = TestCli::try_parse_from([
            "canopy",
            "cancel-idea",
            "graph-id",
            "idea-prefix",
            "--reason",
            "new direction",
        ])
        .expect("cancel-idea parses");
        assert!(matches!(
            cli.action,
            GraphAction::CancelIdea { id_or_name, idea_id, reason: Some(reason) }
                if id_or_name == "graph-id" && idea_id == "idea-prefix" && reason == "new direction"
        ));

        let cli = TestCli::try_parse_from([
            "canopy",
            "edit-idea",
            "graph-id",
            "idea-prefix",
            "--idea",
            "new brief",
            "--title",
            "New title",
        ])
        .expect("edit-idea parses");
        assert!(matches!(
            cli.action,
            GraphAction::EditIdea { id_or_name, idea_id, idea: Some(idea), title: Some(title) }
                if id_or_name == "graph-id" && idea_id == "idea-prefix"
                    && idea == "new brief" && title == "New title"
        ));
    }
}
