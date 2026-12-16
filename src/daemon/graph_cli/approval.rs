//! `canopy graph approve` / `canopy graph reject` (FEAT-98): settle a graph
//! parked on an `awaiting_approval` gate by delegating to the daemon's
//! `graph_control` MCP tool, matching `pause`/`continue`/`reset`.

use anyhow::Result;

use super::resolve::resolve_graph;
use crate::daemon::cli_daemon::call_tool;
use crate::db::Database;

fn handle_graph_decision(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    decision: &str,
    comment: Option<&str>,
) -> Result<()> {
    let graphs = db.list_graphs(None, true)?;
    let lp = resolve_graph(&graphs, id_or_name)?;

    let mut args = serde_json::json!({ "graph_id": lp.id, "action": decision });
    if let Some(comment) = comment {
        args["comment"] = serde_json::json!(comment);
    }
    println!("{}", call_tool(port_override, "graph_control", &args)?);
    Ok(())
}

pub(super) fn handle_graph_approve(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    comment: Option<&str>,
) -> Result<()> {
    handle_graph_decision(db, port_override, id_or_name, "approve", comment)
}

pub(super) fn handle_graph_reject(
    db: &Database,
    port_override: Option<u16>,
    id_or_name: &str,
    comment: Option<&str>,
) -> Result<()> {
    handle_graph_decision(db, port_override, id_or_name, "reject", comment)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{db_with_graph, StdoutCapture, TestCli};
    use super::super::GraphAction;
    use super::*;
    use crate::daemon::test_stdout::lock_test_stdout;
    use crate::domain::graphs::GraphStatus;
    use crate::tui::mcp_client::test_support::spawn_fake_daemon;
    use clap::Parser;

    #[test]
    fn approve_and_reject_parse_id_and_optional_comment() {
        assert!(TestCli::try_parse_from(["test", "approve"]).is_err());
        assert!(TestCli::try_parse_from(["test", "reject"]).is_err());

        let cli = TestCli::try_parse_from(["test", "approve", "my-graph"]).expect("approve parses");
        match cli.action {
            GraphAction::Approve {
                id_or_name,
                comment,
            } => {
                assert_eq!(id_or_name, "my-graph");
                assert!(comment.is_none());
            }
            other => panic!("expected Approve, got {other:?}"),
        }

        let cli =
            TestCli::try_parse_from(["test", "reject", "my-graph", "--comment", "needs tests"])
                .expect("reject --comment parses");
        match cli.action {
            GraphAction::Reject {
                id_or_name,
                comment,
            } => {
                assert_eq!(id_or_name, "my-graph");
                assert_eq!(comment.as_deref(), Some("needs tests"));
            }
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn handle_graph_approve_and_reject_forward_to_graph_control() {
        let _stdout_guard = lock_test_stdout();
        let (_dir, db) = db_with_graph("graph-apr-1", "apr-graph", GraphStatus::AwaitingApproval);

        let fake = spawn_fake_daemon(serde_json::json!({
            "content": [{"type": "text", "text": "Graph 'graph-apr-1' approved."}],
            "isError": false
        }));
        let port: u16 = fake.port.parse().unwrap();

        let cap = StdoutCapture::start();
        handle_graph_approve(&db, Some(port), "apr-graph", Some("looks good"))
            .expect("approve should succeed");
        let out = cap.stop();
        assert!(out.contains("approved"), "{out}");

        let cap = StdoutCapture::start();
        handle_graph_reject(&db, Some(port), "graph-apr-1", None).expect("reject should succeed");
        let _ = cap.stop();

        let calls = fake.recorded_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["name"], "graph_control");
        assert_eq!(calls[0]["arguments"]["action"], "approve");
        assert_eq!(calls[0]["arguments"]["graph_id"], "graph-apr-1");
        assert_eq!(calls[0]["arguments"]["comment"], "looks good");
        assert_eq!(calls[1]["name"], "graph_control");
        assert_eq!(calls[1]["arguments"]["action"], "reject");
        assert_eq!(calls[1]["arguments"]["graph_id"], "graph-apr-1");
        assert!(calls[1]["arguments"].get("comment").is_none());
    }
}
