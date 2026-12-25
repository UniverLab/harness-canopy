//! The origin → destination header the engine stamps on every message it
//! delivers to an interactive session.
//!
//! One place owns the wording: scheduled prompts, graph hooks, spec review
//! notices and handoffs all enqueue through the same scheduled-send path and
//! the delivery task calls [`delivered_text`] once per send. Raw sends, which
//! must be typed exactly as written, are returned untouched.

use super::delivery_merge::ResolvedPart;
use crate::db::scheduled_prompts::ScheduledPromptProvenance;
use crate::sessions::SessionHub;

/// Shown in place of a session that has no name. Ids are never displayed.
pub(crate) const UNNAMED_SESSION: &str = "unnamed session";

/// The name shown for a session: its current name, or [`UNNAMED_SESSION`]
/// when it is empty or the session is no longer in the hub.
pub(crate) fn session_display_name(hub: &SessionHub, id: &str) -> String {
    display_or_unnamed(hub.get(id).map(|session| session.name()).as_deref())
}

/// `name` when non-empty, otherwise [`UNNAMED_SESSION`].
fn display_or_unnamed(name: Option<&str>) -> String {
    name.filter(|n| !n.is_empty())
        .unwrap_or(UNNAMED_SESSION)
        .to_string()
}

/// The origin of a part, by provenance kind. A send without provenance, or a
/// waiting spawn prompt, is the user's own prompt.
pub(crate) fn origin_name(part: &ResolvedPart<'_>) -> String {
    let send = part.send;
    let event = send.provenance.as_ref().map(|p| p.event.as_str());
    match send.provenance.as_ref().map(|p| p.kind.as_str()) {
        None | Some("first_prompt") => "you".to_string(),
        // A subagent's completion notice travels as a `hook` with no graph.
        Some("hook") if event == Some("subagent") => "subagent".to_string(),
        Some("hook" | "deliver") => format!(
            "graph {}",
            non_empty_or(part.graph_name.as_deref(), "unnamed graph")
        ),
        Some("spec_review") => "spec review".to_string(),
        Some("agent") => display_or_unnamed(part.session_name.as_deref()),
        Some("agent_trigger") => format!(
            "background agent {}",
            non_empty_or(part.agent_name.as_deref(), "unnamed agent")
        ),
        Some(_) => "you".to_string(),
    }
}

fn non_empty_or<'a>(name: Option<&'a str>, fallback: &'a str) -> &'a str {
    name.filter(|n| !n.is_empty()).unwrap_or(fallback)
}

/// The text delivered to the destination: `<origin> → <destination>` on its
/// own line, then the prompt body unchanged. Raw sends are returned as
/// written, without a header.
pub(crate) fn delivered_text(part: &ResolvedPart<'_>) -> String {
    if ScheduledPromptProvenance::is_raw(part.send) {
        return part.send.prompt.clone();
    }
    format!(
        "{} → {}\n{}",
        origin_name(part),
        part.destination_name,
        part.send.prompt
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::scheduled_prompts::ScheduledPrompt;

    fn send(prompt: &str, provenance: Option<ScheduledPromptProvenance>) -> ScheduledPrompt {
        let at = chrono::Utc::now();
        ScheduledPrompt {
            id: "send-id-0001".to_string(),
            prompt: prompt.to_string(),
            target_session_id: "target-id-0001".to_string(),
            workdir: None,
            fire_at: at,
            created_at: at,
            builder_state: None,
            provenance,
        }
    }

    fn part<'a>(
        owned: &'a ScheduledPrompt,
        destination: &str,
        graph: Option<&str>,
        session: Option<&str>,
        agent: Option<&str>,
    ) -> ResolvedPart<'a> {
        ResolvedPart {
            send: owned,
            destination_name: destination.to_string(),
            graph_name: graph.map(str::to_string),
            session_name: session.map(str::to_string),
            agent_name: agent.map(str::to_string),
        }
    }

    #[test]
    fn named_session_to_named_session_header() {
        let owned = send(
            "run the tests",
            Some(ScheduledPromptProvenance::agent("caller-id")),
        );
        let resolved = part(&owned, "reviewer", None, Some("planner"), None);
        assert_eq!(
            delivered_text(&resolved),
            "planner → reviewer\nrun the tests"
        );
    }

    #[test]
    fn graph_hook_is_stamped_with_the_graph_name() {
        let owned = send(
            "step failed",
            Some(ScheduledPromptProvenance::hook("g-1", "on_failed")),
        );
        let resolved = part(&owned, "worker", Some("canopy-next"), None, None);
        assert_eq!(
            delivered_text(&resolved),
            "graph canopy-next → worker\nstep failed"
        );
    }

    #[test]
    fn spec_review_notice_is_stamped_as_spec_review() {
        let owned = send(
            "review notes",
            Some(ScheduledPromptProvenance {
                kind: "spec_review".to_string(),
                graph_id: "g-9".to_string(),
                event: String::new(),
                session_id: None,
                agent_id: None,
                trigger: None,
                target_session_name: None,
                node_id: None,
                run_id: None,
                raw: false,
            }),
        );
        let resolved = part(&owned, "author", Some("review-graph"), None, None);
        assert_eq!(
            delivered_text(&resolved),
            "spec review → author\nreview notes"
        );
    }

    #[test]
    fn unnamed_origin_session_shows_unnamed_session() {
        let owned = send("ping", Some(ScheduledPromptProvenance::agent("caller-id")));
        let resolved = part(&owned, "reviewer", None, None, None);
        assert_eq!(
            delivered_text(&resolved),
            "unnamed session → reviewer\nping"
        );
    }

    #[test]
    fn empty_session_name_shows_unnamed_session() {
        assert_eq!(display_or_unnamed(Some("")), UNNAMED_SESSION);
        assert_eq!(display_or_unnamed(None), UNNAMED_SESSION);
        assert_eq!(display_or_unnamed(Some("work")), "work");
    }

    #[test]
    fn unnamed_background_agent_is_labelled_without_its_id() {
        let owned = send(
            "nudge",
            Some(ScheduledPromptProvenance::agent_trigger(
                "agent-id-77",
                "cron",
            )),
        );
        let resolved = part(&owned, "worker", None, None, None);
        let text = delivered_text(&resolved);
        assert_eq!(text, "background agent unnamed agent → worker\nnudge");
        assert!(!text.contains("agent-id-77"));
    }

    #[test]
    fn raw_delivery_is_left_untouched() {
        let owned = send(
            "/compact",
            Some(ScheduledPromptProvenance::agent("caller-id").with_raw()),
        );
        let resolved = part(&owned, "worker", None, Some("planner"), None);
        assert_eq!(delivered_text(&resolved), "/compact");
    }

    #[test]
    fn subagent_notice_is_stamped_as_subagent_not_as_a_graph() {
        let owned = send(
            "[subagent run-1] status: done",
            Some(ScheduledPromptProvenance::subagent("run-1")),
        );
        let resolved = part(&owned, "parent", None, None, None);
        assert_eq!(
            delivered_text(&resolved),
            "subagent → parent\n[subagent run-1] status: done"
        );
    }

    #[test]
    fn no_identifier_appears_in_any_header() {
        let owned = send(
            "body",
            Some(ScheduledPromptProvenance::hook(
                "graph-id-555",
                "on_completed",
            )),
        );
        let resolved = part(&owned, "dest-name", None, None, None);
        let text = delivered_text(&resolved);
        let header = text.lines().next().expect("header line");
        assert!(!header.contains("graph-id-555"));
        assert!(!header.contains("target-id-0001"));
        assert!(header.contains("graph unnamed graph → dest-name"));
    }

    #[test]
    fn send_without_provenance_is_from_you() {
        let owned = send("hello", None);
        let resolved = part(&owned, "worker", None, None, None);
        assert_eq!(delivered_text(&resolved), "you → worker\nhello");
    }
}
