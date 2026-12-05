//! `stochastic + subset` routers: the multi-label prompt, its parser, and the
//! spawning executor. Split from [`gate_router`](super::gate_router) so that
//! file stays under the lab's 800-line limit; behaviour is unchanged.

use super::*;

/// Compose a `stochastic + subset` router's multi-label prompt: its input
/// plus every declared route with its description, instructing the model to
/// answer with a JSON array of the matching route labels (e.g. `["a", "b"]`).
pub(crate) fn render_subset_router_prompt(
    previous_output: Option<&Value>,
    routes: &[RouterRoute],
) -> String {
    let input = previous_output
        .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
        .unwrap_or_else(|| "(none)".to_string());
    let input = bound_previous_feedback(input);
    let route_list = routes
        .iter()
        .map(|route| format!("- {}: {}", route.label, route.description))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "# [INPUT]\n{input}\n\n# [ROUTES]\nPick every route below that applies and answer with ONLY a JSON array of their labels — e.g. `[\"a\", \"b\"]` — no punctuation, no explanation, nothing before or after it.\n\n{route_list}\n"
    )
}

/// Parse a `stochastic + subset` answer into declared route labels,
/// deduped in declaration order: either a JSON array of strings (keeping
/// the entries that exactly name declared routes) or newline-separated
/// exact route labels. Unparsable text or zero declared matches yield an
/// empty vec, so the caller falls back to the declared fallback route.
pub(crate) fn match_subset_tokens(raw_answer: &str, routes: &[RouterRoute]) -> Vec<String> {
    let candidates: Vec<String> = match serde_json::from_str::<Value>(raw_answer.trim()) {
        Ok(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .collect(),
        _ => raw_answer
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect(),
    };
    filter_declared_routes(&candidates, routes)
}

/// Execute a `stochastic + subset` router: spawn the configured
/// platform/model like an agent router, then parse its multi-label answer
/// into declared route labels. Unparsable output or zero declared matches
/// take the declared fallback route (validation requires one).
pub(crate) async fn execute_stochastic_subset(
    db: &Database,
    node: &GraphNode,
    previous_output: Option<&Value>,
    run_id: &str,
    workdir: &str,
) -> Result<NodeExecution> {
    let (routes, fallback) = parse_router_config(node)?;
    let cli_name = node
        .config
        .get("platform")
        .or_else(|| node.config.get("cli"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("Router node '{}' is missing a platform/cli.", node.name))?;
    let cli = Cli::resolve(Some(cli_name)).map_err(anyhow::Error::msg)?;
    let model = node.config.get("model").and_then(Value::as_str);
    let timeout_minutes = node
        .config
        .get("timeout_minutes")
        .and_then(Value::as_u64)
        .unwrap_or(30);
    let base_strategy = cli.strategy();
    let prompt = render_subset_router_prompt(previous_output, &routes);
    let strategy = sized_strategy(&base_strategy, &prompt);
    let execution = run_agent_process(
        db,
        run_id,
        &cli,
        &strategy,
        node,
        &prompt,
        model,
        None,
        workdir,
        timeout_minutes,
        None,
    )
    .await?;
    if execution.status != GraphRunStatus::Pass {
        return Ok(execution);
    }
    let raw_answer = execution
        .output
        .get("stdout")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut selected = match_subset_tokens(&raw_answer, &routes);
    let used_fallback = selected.is_empty();
    if used_fallback {
        selected.push(fallback.clone());
    }
    tracing::info!(
        run_id,
        node = %node.name,
        routes = ?selected,
        raw_answer = %raw_answer,
        used_fallback,
        "router node decided route subset"
    );
    Ok(NodeExecution {
        status: GraphRunStatus::Pass,
        output: serde_json::json!({
            "kind": "router",
            "decider": "stochastic",
            "fanout": "subset",
            "node_id": node.id,
            "cli": cli.as_str(),
            "model": model,
            "raw_answer": raw_answer,
            "routes": selected,
            "used_fallback": used_fallback,
        }),
        summary: format!(
            "Router node '{}' selected route(s) {}{}.",
            node.name,
            selected.join(", "),
            if used_fallback { " (fallback)" } else { "" }
        ),
    })
}
