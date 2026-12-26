//! Which Intelligence decisions a spec review is shown (see `decision_rank`).

use std::sync::{Arc, Mutex};

use crate::db::intelligence::{IntelligenceNodeInput, IntelligenceRelationInput};
use crate::db::Database;
use crate::domain::graphs::{GraphSpec, GraphSpecStatus, SpecReviewState, SpecType};
use crate::domain::project::{workdir_hash, Project};
use crate::graph_engine::decision_rank::{self, MAX_BODY_CHARS, MAX_SENT};
use crate::graph_engine::spec_review;

const PARENT: &str = "/tmp/ws/parent";
const CHILD: &str = "/tmp/ws/parent/child";
const OTHER: &str = "/tmp/ws/other";

/// Points `HOME` at a temp dir, as `spec_review_tests` does: the reviewer
/// config is read from `$HOME/.canopy`.
struct HomeGuard(Option<String>);
impl HomeGuard {
    fn set(path: &std::path::Path) -> Self {
        let old = std::env::var("HOME").ok();
        std::env::set_var("HOME", path);
        Self(old)
    }
}
impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(v) = &self.0 {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }
}

fn test_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, Arc::new(db))
}

fn write_config(home: &std::path::Path) {
    let dir = home.join(".canopy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[spec_review]\nenabled = true\nplatform = \"stub\"\nmodel = \"m\"\nmax_parallel = 1\n",
    )
    .unwrap();
}

/// Register a project and its intelligence root node; returns its hash.
fn register(db: &Database, path: &str) -> String {
    let hash = workdir_hash(path);
    let project = Project {
        hash: hash.clone(),
        path: path.to_string(),
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        description: None,
        tags: None,
        indexed_at: None,
        health_status: "ok".to_string(),
        last_checked_at: None,
        remap_candidate: None,
        created_at: 1_700_000_000,
    };
    db.upsert_project(&project).unwrap();
    db.ensure_project_node(&project).unwrap();
    hash
}

fn seed(db: &Database, id: &str, status: &str, title: &str, body: &str, hash: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("decision".to_string()),
        status: Some(status.to_string()),
        title: Some(title.to_string()),
        body: Some(body.to_string()),
        body_replace: None,
        project_hash: Some(Some(hash.to_string())),
        session_id: None,
        metadata: None,
        relations: None,
    })
    .unwrap();
}

fn spec(name: &str, intent: Option<&str>, workdir: &str) -> GraphSpec {
    GraphSpec {
        id: "s1".to_string(),
        graph_id: None,
        name: name.to_string(),
        description: None,
        intent: intent.map(str::to_string),
        position: 0,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: Some(workdir.to_string()),
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: Some(SpecType::Feat),
        spec_scope: None,
        spec_code: None,
        review_state: SpecReviewState::Unreviewed,
        review_findings: None,
        created_by_session: None,
    }
}

fn quota_spec(workdir: &str) -> GraphSpec {
    spec(
        "infer quota from behaviour",
        Some("make the engine infer quota from behaviour"),
        workdir,
    )
}

fn sent_ids(selection: &decision_rank::Selection) -> Vec<&str> {
    selection
        .sent
        .iter()
        .map(|(node, _)| node.id.as_str())
        .collect()
}

/// Run one review of `spec` against a runner that answers `reply`; returns
/// the prompt the reviewer was sent and the stored spec.
async fn review_with_reply(
    db: &Arc<Database>,
    spec: GraphSpec,
    reply: &'static str,
) -> (String, GraphSpec) {
    let seen = Arc::new(Mutex::new(String::new()));
    let seen2 = Arc::clone(&seen);
    spec_review::set_review_runner_for_tests(Arc::new(move |_, _, prompt| {
        let seen = Arc::clone(&seen2);
        Box::pin(async move {
            *seen.lock().unwrap() = prompt;
            Ok(reply.to_string())
        })
    }));
    let id = spec.id.clone();
    db.insert_graph_spec(&spec).unwrap();
    let claimed = db.claim_next_unreviewed_spec().unwrap().unwrap();
    spec_review::review_one(Arc::clone(db), claimed)
        .await
        .unwrap();
    spec_review::clear_review_runner_for_tests();
    let prompt = seen.lock().unwrap().clone();
    (prompt, db.get_graph_spec(&id).unwrap().unwrap())
}

#[test]
fn parent_decision_ranks_first_and_unrelated_child_decisions_are_not_sent() {
    let (_dir, db) = test_db();
    let parent = register(&db, PARENT);
    let child = register(&db, CHILD);
    db.rebuild_containment_edges().unwrap();
    seed(
        &db,
        "6986cc61",
        "noted",
        "Never infer quota from behaviour",
        "Quota is declared by the operator, never inferred.",
        &parent,
    );
    seed(
        &db,
        "c1",
        "noted",
        "Prefer tabs",
        "Indentation uses tabs.",
        &child,
    );
    seed(
        &db,
        "c2",
        "noted",
        "Friday releases",
        "No releases on weekends.",
        &child,
    );
    seed(
        &db,
        "c3",
        "noted",
        "Blue accents",
        "Dashboards use blue accents.",
        &child,
    );
    let selection = decision_rank::select(&db, &quota_spec(CHILD)).unwrap();
    assert_eq!(sent_ids(&selection), vec!["6986cc61"]);
}

#[test]
fn decision_of_a_project_outside_the_scope_is_never_sent() {
    let (_dir, db) = test_db();
    register(&db, CHILD);
    let other = register(&db, OTHER);
    seed(
        &db,
        "other-1",
        "noted",
        "Never infer quota from behaviour",
        "Quota from behaviour is forbidden.",
        &other,
    );
    let selection = decision_rank::select(&db, &quota_spec(CHILD)).unwrap();
    assert!(!sent_ids(&selection).contains(&"other-1"));
}

#[test]
fn superseded_and_deprecated_decisions_are_never_sent() {
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    seed(
        &db,
        "live",
        "noted",
        "Infer quota from behaviour",
        "Quota.",
        &child,
    );
    seed(
        &db,
        "old-2",
        "deprecated",
        "Infer quota from behaviour",
        "Quota.",
        &child,
    );
    // A superseded status needs a `supersedes` edge to the replacing node.
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some("old-1".to_string()),
        kind: Some("decision".to_string()),
        status: Some("superseded".to_string()),
        title: Some("Infer quota from behaviour".to_string()),
        body: Some("Quota.".to_string()),
        body_replace: None,
        project_hash: Some(Some(child)),
        session_id: None,
        metadata: None,
        relations: Some(vec![IntelligenceRelationInput {
            to_node_id: "live".to_string(),
            relation: "supersedes".to_string(),
            weight: None,
        }]),
    })
    .unwrap();
    let selection = decision_rank::select(&db, &quota_spec(CHILD)).unwrap();
    assert_eq!(sent_ids(&selection), vec!["live"]);
}

#[test]
fn more_than_twenty_related_decisions_send_exactly_twenty_best_first() {
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    // Each term sits in at most half of the 25 decisions, so none is noise.
    for i in 0..25 {
        let mut words = vec!["note".to_string()];
        if i < 12 {
            words.extend(["alpha", "charlie"].map(str::to_string));
        }
        if (12..24).contains(&i) {
            words.extend(["bravo", "delta"].map(str::to_string));
        }
        if i < 6 {
            words.push("echo".to_string());
        }
        seed(
            &db,
            &format!("dec-{i:02}"),
            "noted",
            &format!("Note {i}"),
            &words.join(" "),
            &child,
        );
    }
    let wanted = spec("alpha bravo charlie delta echo", None, CHILD);
    let selection = decision_rank::select(&db, &wanted).unwrap();
    let ids = sent_ids(&selection);
    assert_eq!(ids.len(), MAX_SENT);
    let best: std::collections::HashSet<&str> = ids[..6].iter().copied().collect();
    let expected: std::collections::HashSet<&str> =
        ["dec-00", "dec-01", "dec-02", "dec-03", "dec-04", "dec-05"]
            .into_iter()
            .collect();
    assert_eq!(best, expected);
    assert!(!ids.contains(&"dec-24"), "{ids:?}");
}

#[test]
fn long_body_is_sent_as_the_stretch_holding_the_most_spec_terms() {
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    let body = format!("{}quota behaviour", "filler ".repeat(80));
    assert!(body.chars().count() > MAX_BODY_CHARS);
    seed(&db, "long", "noted", "Limits", &body, &child);
    let wanted = spec("quota behaviour", None, CHILD);
    let selection = decision_rank::select(&db, &wanted).unwrap();
    let excerpt = &selection.sent[0].1;
    assert!(excerpt.chars().count() <= MAX_BODY_CHARS, "{excerpt}");
    assert!(excerpt.ends_with("quota behaviour"), "{excerpt}");
}

#[test]
fn nothing_related_sends_an_empty_selection() {
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    seed(
        &db,
        "c1",
        "noted",
        "Prefer tabs",
        "Indentation uses tabs.",
        &child,
    );
    let selection = decision_rank::select(&db, &quota_spec(CHILD)).unwrap();
    assert!(selection.sent.is_empty());
}

#[tokio::test]
async fn unrelated_decisions_send_none_in_the_prompt() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path());
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    seed(
        &db,
        "c1",
        "noted",
        "Prefer tabs",
        "Indentation uses tabs.",
        &child,
    );
    let (prompt, _) = review_with_reply(
        &db,
        quota_spec(CHILD),
        r#"{"verdict":"approved","findings":[]}"#,
    )
    .await;
    assert!(
        prompt.contains("Active project decisions:\nnone"),
        "{prompt}"
    );
}

#[tokio::test]
async fn finding_citing_an_unsent_decision_is_kept_and_the_rejection_stands() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path());
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    seed(
        &db,
        "dec-sent",
        "noted",
        "Never infer quota from behaviour",
        "Quota is declared.",
        &child,
    );
    seed(
        &db,
        "dec-unsent",
        "noted",
        "Prefer tabs",
        "Indentation uses tabs.",
        &child,
    );
    let reply = r#"{"verdict":"rejected","findings":[{"severity":"high","text":"breaks [dec-sent] Never infer quota from behaviour"},{"severity":"low","text":"also against [dec-unsent] Prefer tabs"}]}"#;
    let (_, stored) = review_with_reply(&db, quota_spec(CHILD), reply).await;
    assert_eq!(
        stored.review_state,
        SpecReviewState::Rejected,
        "{:?}",
        stored.review_findings
    );
    let findings = stored.review_findings.unwrap();
    assert_eq!(findings.len(), 2);
    assert!(findings[0].text.contains("dec-sent"));
    assert!(findings[1].text.contains("dec-unsent"));
}

#[tokio::test]
async fn approval_stands_when_a_finding_cites_an_unsent_decision() {
    let home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(home.path());
    write_config(home.path());
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    seed(
        &db,
        "dec-unsent",
        "noted",
        "Prefer tabs",
        "Indentation uses tabs.",
        &child,
    );
    let reply = r#"{"verdict":"approved","findings":[{"severity":"low","text":"mentions [dec-unsent] Prefer tabs"}]}"#;
    let (_, stored) = review_with_reply(&db, quota_spec(CHILD), reply).await;
    assert_eq!(
        stored.review_state,
        SpecReviewState::Approved,
        "{:?}",
        stored.review_findings
    );
    assert_eq!(stored.review_findings.unwrap().len(), 1);
}

#[test]
fn citing_an_unsent_superseded_or_out_of_scope_decision_is_reported() {
    let (_dir, db) = test_db();
    let child = register(&db, CHILD);
    let other = register(&db, OTHER);
    seed(
        &db,
        "old-2",
        "deprecated",
        "Infer quota from behaviour",
        "Quota.",
        &child,
    );
    seed(
        &db,
        "other-1",
        "noted",
        "Infer quota from behaviour",
        "Quota.",
        &other,
    );
    let selection = decision_rank::select(&db, &quota_spec(CHILD)).unwrap();
    let texts = ["breaks [old-2] and [other-1]"];
    let mut cited = decision_rank::unsent_citations(&selection, texts);
    cited.sort();
    assert_eq!(cited, vec!["old-2", "other-1"]);
}
