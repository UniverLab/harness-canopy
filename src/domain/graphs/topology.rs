use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphNodeKind {
    Agent,
    Check,
    Gate,
    /// A deterministic convergence node. Either engine-managed — the quorum
    /// of an ensemble, created only by `graph_ensemble`'s one-call
    /// expansion (waits for every member branch, consolidates outputs,
    /// routes onward; see [`crate::graph_engine::GraphEngine`]'s ensemble
    /// fan-out handling) — or user-authored, converging one structured
    /// parallel block: a wired `Router(subset|all)` fans out, every branch
    /// path converges exclusively onto this node, and it emits downstream
    /// per its `policy`/`output` (see `graphs::parallel_block`). A
    /// user-authored join is created via `graph_node` like any other node.
    Join,
    /// A branch point that declares named routes (see [`RouterRoute`])
    /// instead of the binary pass/fail an agent/check/gate node produces.
    /// Two orthogonal axes shape it: `decider` (`deterministic` reads a
    /// value, `stochastic` asks the model; legacy `mode` maps onto this)
    /// and `fanout` (`one` routes exclusively, `subset` fires a selected
    /// set, `all` broadcasts unconditionally). Model, persistence and
    /// validation only in this iteration — the engine never executes a
    /// router (see [`crate::graph_engine::GraphEngine::execute_node`]'s
    /// `Router` arm). Every wired `Router(subset|all)` must converge onto
    /// one paired structured `Join` (see `graphs::parallel_block`).
    Router,
    /// Deliver a rendered prompt to a live interactive session, the node
    /// form of a background agent with `AgentAction::SendToSession` (see
    /// [`crate::domain::models::AgentAction`]). Holds no platform, model
    /// or crew and counts for no quota; rendered with the router decision
    /// vocabulary and enqueued as a due-now scheduled send with `deliver`
    /// provenance (see [`crate::graph_engine::GraphEngine::execute_node`]'s
    /// `Deliver` arm).
    Deliver,
    /// A human approval gate: renders a review prompt and artifact paths,
    /// parks the graph in `awaiting_approval` until an operator settles the
    /// run via `graph_control approve`/`reject` (or the CLI), then routes
    /// on the settled `pass`/`fail` verdict. Holds no platform, model, cli
    /// or crew and counts for no quota.
    Approval,
}

impl GraphNodeKind {
    /// Serde/DB-safe kind string. Unchanged for all variants (keeps
    /// existing DB rows and `from_str` parsing intact).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Check => "check",
            Self::Gate => "gate",
            Self::Join => "join",
            Self::Router => "router",
            Self::Deliver => "deliver",
            Self::Approval => "approval",
        }
    }

    /// User-facing label for the node kind. Returns `"quorum"` for
    /// `Join` so user-facing surfaces (TUI, CLI, MCP descriptions)
    /// display the intent rather than the internal enum name.
    pub fn display_str(self) -> &'static str {
        match self {
            Self::Join => "quorum",
            other => other.as_str(),
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "agent" => Some(Self::Agent),
            "check" => Some(Self::Check),
            "gate" => Some(Self::Gate),
            "join" => Some(Self::Join),
            "router" => Some(Self::Router),
            "deliver" => Some(Self::Deliver),
            "approval" => Some(Self::Approval),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphEdgeCondition {
    Pass,
    Fail,
    Always,
    /// Router-only: this edge is taken when the router selects the named
    /// route. The label must match one of the router node's declared
    /// [`RouterRoute`]s — validated at edge add/update time (see
    /// `daemon::handler`'s `graph_edge`/`graph_edge`), never
    /// accepted free-form.
    Route(String),
    /// The node produced no verdict (infrastructure failure — crash,
    /// timeout, empty response). Emitted by the engine itself after retry
    /// exhaustion, never by a router. Falls back to [`Self::Fail`] when no
    /// `Error` edge exists, so graphs without one keep current behavior.
    #[serde(alias = "break")]
    Error,
}

impl GraphEdgeCondition {
    /// The DB/JSON tag for this condition. For `Route`, this is the fixed
    /// tag `"route"` — the label itself lives in [`Self::route_label`] (and,
    /// in storage, a sibling `route` column — see
    /// [`crate::db::Database::insert_graph_edge`]) so this stays a cheap
    /// `&str` borrow rather than an allocation.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Always => "always",
            Self::Route(_) => "route",
            Self::Error => "error",
        }
    }

    /// The route label this edge names, if this is a `Route` condition.
    pub fn route_label(&self) -> Option<&str> {
        match self {
            Self::Route(label) => Some(label),
            _ => None,
        }
    }

    /// Parses only the three condition kinds that round-trip through a
    /// single string — unchanged from before `Route` existed. A `Route`
    /// condition instead round-trips through [`Self::from_parts`], since it
    /// needs the sibling `route` column's label.
    ///
    /// Deliberately does **not** accept the retired `break` spelling — that
    /// only round-trips through serde's `#[serde(alias = "break")]` on
    /// `Error`, scoped to reading a pre-existing exported document (see
    /// `graph_transfer.rs`), never as a freshly-typed value on
    /// `graph_edge`/`graph_edge` or any other write path.
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "pass" => Some(Self::Pass),
            "fail" => Some(Self::Fail),
            "always" => Some(Self::Always),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    /// Reconstruct a condition from its DB-persisted `(tag, route_label)`
    /// pair — the inverse of [`Self::as_str`]/[`Self::route_label`]. `tag`
    /// `"route"` requires a non-empty `route_label`; every other tag falls
    /// back to [`Self::from_str`] and ignores `route_label`.
    pub fn from_parts(tag: &str, route_label: Option<String>) -> Option<Self> {
        match tag {
            "route" => route_label
                .filter(|label| !label.trim().is_empty())
                .map(Self::Route),
            other => Self::from_str(other),
        }
    }

    /// Storage form for the single-TEXT-column condition stores
    /// (`ensembles.entry_condition`,
    /// `ensemble_pending_entry_sources.condition`): the plain tag for
    /// simple conditions, `route:<label>` for a router route. The
    /// `graph_edges` table instead carries the label in its sibling
    /// `route` column (see [`Self::from_parts`]); these single-column
    /// stores predate it and cannot grow one without a migration.
    pub fn as_single_column(&self) -> String {
        match self {
            Self::Route(label) => format!("route:{label}"),
            other => other.as_str().to_string(),
        }
    }

    /// Parse [`Self::as_single_column`] back: `route:<label>` (non-empty
    /// label, which may itself contain `:`) becomes `Route`; anything else
    /// falls back to [`Self::from_str`]. Previously stored values
    /// (`pass`/`fail`/`always`/`error`) contain no `:` and parse exactly
    /// as before.
    pub fn from_single_column(value: &str) -> Option<Self> {
        match value.split_once(':') {
            Some(("route", label)) if !label.trim().is_empty() => {
                Some(Self::Route(label.to_string()))
            }
            _ => Self::from_str(value),
        }
    }
}
