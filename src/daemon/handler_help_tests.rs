//! Tests for the `help` tool: lane routing, the docs answer without and with
//! a model, sources, the experience lane's delegation to the advisor, and the
//! refusal of operation requests. Tempdirs only; no real `~/.canopy`.
use super::*;
use crate::daemon::handler_advisor::gardener_line;
use crate::daemon::help_model::build_prompt;
use crate::db::gardener_state::GardenerProposal;
use crate::db::intelligence::IntelligenceNodeInput;
use crate::domain::advisor::{ADVISOR_NO_OPS, ADVISOR_SYSTEM};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn test_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

fn cfg_without_help() -> CanopyConfig {
    toml::from_str("").expect("empty TOML parses")
}

fn cfg_with_help(timeout_secs: Option<u64>) -> CanopyConfig {
    let mut cfg = cfg_without_help();
    cfg.internal_model.default.harness = "fake-harness".to_string();
    cfg.internal_model.default.timeout_secs = timeout_secs;
    cfg
}

fn fake_runner(reply: Result<&str, &str>, delay_ms: u64) -> (MaintenanceRunner, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let reply: Result<String, String> = reply.map(str::to_string).map_err(str::to_string);
    let runner: MaintenanceRunner = Arc::new(move |_platform, _model, _prompt| {
        counter.fetch_add(1, Ordering::SeqCst);
        let reply = reply.clone();
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            reply.map_err(|e| anyhow::anyhow!(e))
        }) as Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send>>
    });
    (runner, calls)
}

fn help(question: &str, lane: Option<&str>) -> HelpParams {
    HelpParams {
        question: question.to_string(),
        topic: None,
        lane: lane.map(str::to_string),
        project_hash: None,
    }
}

#[tokio::test]
async fn forced_and_automatic_lanes_are_reported_in_the_answer() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let cfg = cfg_without_help();
    let forced = answer_help(
        &db,
        &cfg,
        &runner,
        &help("¿Cómo configuro X?", Some("experience")),
    )
    .await
    .unwrap();
    assert_eq!(
        forced["lane"], "docs",
        "an empty experience answer falls back"
    );
    assert_eq!(forced["note"], FALLBACK_NOTE_ES);
    let auto_docs = answer_help(&db, &cfg, &runner, &help("¿Cómo configuro X?", None))
        .await
        .unwrap();
    assert_eq!(auto_docs["lane"], "docs");
    seed_node(
        &db,
        "worktree",
        "Worktree conviene",
        "Conviene usar un worktree por grafo.",
    );
    let auto_judgment = answer_help(
        &db,
        &cfg,
        &runner,
        &help("¿Conviene usar un worktree?", None),
    )
    .await
    .unwrap();
    assert_eq!(auto_judgment["lane"], "experience");
}

#[tokio::test]
async fn an_unknown_forced_lane_is_an_error() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let err = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("hola", Some("bogus")),
    )
    .await
    .unwrap_err();
    assert!(err.contains("bogus"), "{err}");
}

#[tokio::test]
async fn an_empty_question_is_an_error() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let err = answer_help(&db, &cfg_without_help(), &runner, &help("   ", None))
        .await
        .unwrap_err();
    assert!(err.contains("question"), "{err}");
}

#[tokio::test]
async fn the_docs_lane_without_a_model_never_calls_the_runner() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("¿Cómo configuro X?", None),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(out["model_used"], false);
    assert!(out["answer"].is_null());
    assert!(!out["excerpts"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_spanish_docs_question_always_carries_non_empty_sources() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("¿Cómo configuro el modelo y los agentes del grafo?", None),
    )
    .await
    .unwrap();
    let sources = out["sources"].as_array().unwrap();
    assert!(!sources.is_empty());
    assert!(sources
        .iter()
        .all(|s| s.as_str().unwrap().starts_with("docs/")));
}

#[tokio::test]
async fn how_to_open_a_session_with_a_first_prompt_finds_its_section_first() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help(
            "How do I open a session from an agent and give it a first prompt?",
            None,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        out["sources"][0],
        "docs/mcp-tools.md#open-a-session-from-an-agent-with-a-first-prompt"
    );
}

#[tokio::test]
async fn how_to_turn_each_phone_notification_on_or_off_finds_its_section_first() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help(
            "How do I turn each kind of phone notification on or off?",
            None,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        out["sources"][0],
        "docs/network-and-privacy.md#turn-each-kind-of-phone-notification-on-or-off"
    );
}

#[tokio::test]
async fn a_working_model_synthesizes_the_docs_answer() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("Configura el modelo con help."), 0);
    let out = answer_help(
        &db,
        &cfg_with_help(None),
        &runner,
        &help("How do I configure X?", None),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(out["model_used"], true);
    assert_eq!(out["answer"], "Configura el modelo con help.");
}

#[tokio::test]
async fn a_question_no_passage_covers_says_so_and_returns_no_excerpts() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("Where is the blorf nixie?", Some("docs")),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(out["model_used"], false);
    assert_eq!(
        out["answer"],
        "La documentación no cubre esta pregunta. / The documentation does not cover this question."
    );
    assert!(out["excerpts"].as_array().unwrap().is_empty());
    assert!(out["sources"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_spanish_docs_question_buys_one_translation_call_before_the_answer() {
    let (_dir, db) = test_db();
    let (runner, calls) = fake_runner(Ok("schedule graph cron pause"), 0);
    let out = answer_help(
        &db,
        &cfg_with_help(None),
        &runner,
        &help("¿Cómo programo un grafo?", None),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(out["model_used"], true);
}

#[tokio::test]
async fn a_failing_slow_or_empty_model_falls_back_to_excerpts() {
    let (_dir, db) = test_db();
    let question = help("¿Cómo configuro X?", None);
    let (failing, _) = fake_runner(Err("boom"), 0);
    let (empty, _) = fake_runner(Ok("  "), 0);
    let (slow, _) = fake_runner(Ok("late"), 5_000);
    for (runner, cfg) in [
        (failing, cfg_with_help(None)),
        (empty, cfg_with_help(None)),
        (slow, cfg_with_help(Some(1))),
    ] {
        let out = answer_help(&db, &cfg, &runner, &question).await.unwrap();
        assert_eq!(out["model_used"], false);
        assert!(out["answer"].is_null());
        assert!(!out["sources"].as_array().unwrap().is_empty());
    }
}

fn seed_node(db: &Database, id: &str, title: &str, body: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some("decision".to_string()),
        status: None,
        title: Some(title.to_string()),
        body: Some(body.to_string()),
        body_replace: None,
        metadata: None,
        project_hash: None,
        session_id: None,
        relations: None,
    })
    .unwrap();
}

const FALLBACK_NOTE_EN: &str =
    "Intelligence has nothing on this question; the passages come from the documentation.";
const FALLBACK_NOTE_ES: &str =
    "Intelligence no tiene nada sobre esta pregunta; los pasajes vienen de la documentación.";

const EXAMPLE_QUESTION: &str = "Should Canopy's engine infer quota from an agent's behaviour?";

fn long_rule_body() -> String {
    let filler = format!("{}. ", "Lorem ipsum dolor sit amet ".repeat(16).trim_end());
    format!(
        "{filler}Standing rule: the engine never infers quota from behaviour. {}",
        "Other notes about nothing relevant here at all. ".repeat(6)
    )
}

async fn experience(db: &Database, question: &str) -> Value {
    let (runner, calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        db,
        &cfg_with_help(None),
        &runner,
        &help(question, Some("experience")),
    )
    .await
    .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "experience never calls the model"
    );
    out
}

#[tokio::test]
async fn the_experience_lane_extracts_the_passage_that_answers_the_question() {
    let (_dir, db) = test_db();
    seed_node(&db, "0eaffad2", "Regla del motor", &long_rule_body());
    let out = experience(&db, EXAMPLE_QUESTION).await;
    assert_eq!(out["lane"], "experience");
    assert_eq!(out["scope"], "lab");
    let advice = out["advice"].as_str().unwrap();
    assert!(
        advice.contains("Standing rule: the engine never infers quota from behaviour"),
        "{advice}"
    );
    assert_eq!(out["citations"][0]["id"], "0eaffad2");
}

#[tokio::test]
async fn a_node_sharing_one_term_of_several_is_left_out() {
    let (_dir, db) = test_db();
    seed_node(&db, "only-engine", "Motor", "The engine has a warm start.");
    seed_node(
        &db,
        "both",
        "Cuota",
        "Canopy's engine must never infer quota from an agent's behaviour.",
    );
    let out = experience(&db, EXAMPLE_QUESTION).await;
    let ids: Vec<&str> = out["citations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["both"]);
}

#[tokio::test]
async fn a_question_with_no_match_falls_back_to_the_docs_with_a_note() {
    let (_dir, db) = test_db();
    seed_node(&db, "n1", "Otra cosa", "Nothing related lives here.");
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("Which color is the sky above Mars?", Some("experience")),
    )
    .await
    .unwrap();
    assert_eq!(out["lane"], "docs", "{out}");
    assert_eq!(out["note"], FALLBACK_NOTE_EN, "{out}");
}

#[tokio::test]
async fn the_experience_answer_has_no_system_prompt_anywhere() {
    let (_dir, db) = test_db();
    seed_node(&db, "0eaffad2", "Regla del motor", &long_rule_body());
    let out = experience(&db, EXAMPLE_QUESTION).await;
    assert!(out.get("system").is_none());
    let text = serde_json::to_string(&out).unwrap();
    assert!(!text.contains(ADVISOR_SYSTEM), "{text}");
}

#[tokio::test]
async fn a_node_of_600_chars_or_fewer_returns_its_whole_text() {
    let (_dir, db) = test_db();
    let body = format!(
        "The engine infers quota from behaviour. {}",
        "note ".repeat(70)
    )
    .trim_end()
    .to_string();
    assert!(body.chars().count() > 300);
    assert!(body.chars().count() <= 600);
    seed_node(&db, "short", "Corto", &body);
    let out = experience(&db, EXAMPLE_QUESTION).await;
    assert!(out["advice"].as_str().unwrap().ends_with(&body));
}

#[tokio::test]
async fn a_tie_returns_the_earlier_run() {
    let (_dir, db) = test_db();
    let body = format!(
        "Alpha engine quota note. {} Beta engine quota note.",
        "Filler words here. ".repeat(30)
    );
    seed_node(
        &db,
        "tie",
        "Canopy engine: infer quota from an agent's behaviour",
        &body,
    );
    let out = experience(&db, EXAMPLE_QUESTION).await;
    assert!(out["advice"]
        .as_str()
        .unwrap()
        .contains("Alpha engine quota note."));
}

#[tokio::test]
async fn an_operation_request_is_refused_on_the_experience_lane() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let err = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("crea una spec para el grafo", Some("experience")),
    )
    .await
    .unwrap_err();
    assert!(err.contains(ADVISOR_NO_OPS), "{err}");
}

#[tokio::test]
async fn a_should_question_routes_to_the_experience_lane_and_is_answered() {
    let (_dir, db) = test_db();
    seed_node(
        &db,
        "reviewer",
        "Reviewer model",
        "The reviewer of a graph runs on the same model as the implementer.",
    );
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help(
            "Should a graph's reviewer run on the same model as the implementer?",
            None,
        ),
    )
    .await
    .unwrap();
    assert_eq!(out["lane"], "experience", "{out}");
}

#[tokio::test]
async fn an_english_order_on_the_experience_lane_is_refused_in_english() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let err = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help("please merge the branch", Some("experience")),
    )
    .await
    .unwrap_err();
    assert!(err.contains("I only advise"), "{err}");
}

#[test]
fn the_synthesis_prompt_is_built_from_the_excerpts_only() {
    let prompt = build_prompt("¿Qué es un nodo?", &[]);
    assert!(prompt.contains("SOLO los extractos"));
}

fn remote_cfg(transcriber: &[&str]) -> CanopyConfig {
    let mut cfg = cfg_with_help(None);
    cfg.remote.enabled = true;
    cfg.remote.transcribe_command = transcriber.iter().map(|s| s.to_string()).collect();
    cfg
}

fn seed_device(db: &Database) {
    db.upsert_remote_device(&crate::db::remote_devices::RemoteDevice {
        id: "dev1".to_string(),
        spki: vec![1, 2, 3],
        label: "phone".to_string(),
        github_login: "owner".to_string(),
        paired_at: "2026-01-01T00:00:00Z".to_string(),
        last_seen: None,
    })
    .unwrap();
}

fn suggestion_of(out: &Value) -> &str {
    out["suggestion"].as_str().expect("a suggestion field")
}

#[tokio::test]
async fn the_experience_lane_ends_its_advice_with_one_dictation_tip() {
    let (_dir, db) = test_db();
    seed_device(&db);
    seed_node(
        &db,
        "dictation",
        "Dictate a voice note",
        "To dictate a voice note, configure the transcriber of the remote.",
    );
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let question = help("How do I dictate a voice note?", Some("experience"));
    let out = answer_help(&db, &remote_cfg(&[]), &runner, &question)
        .await
        .unwrap();
    let tip = suggestion_of(&out).to_string();
    assert!(tip.contains("transcribe_command"), "{tip}");
    let advice = out["advice"].as_str().unwrap();
    assert!(advice.ends_with(&format!("\n{tip}")), "{advice}");
    assert_eq!(advice.matches("Tip:").count(), 1);
}

#[tokio::test]
async fn the_docs_lane_ends_its_answer_with_the_pairing_tip() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("Respuesta."), 0);
    let question = help("¿Qué puedo hacer con mi teléfono?", Some("docs"));
    let out = answer_help(&db, &cfg_with_help(None), &runner, &question)
        .await
        .unwrap();
    let tip = suggestion_of(&out).to_string();
    assert!(tip.contains("canopy remote pair"), "{tip}");
    assert_eq!(out["answer"], format!("Respuesta.\n\n{tip}"));
}

#[tokio::test]
async fn a_docs_answer_without_text_gets_only_the_field() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Err("boom"), 0);
    let question = help("¿Qué puedo hacer con mi teléfono?", Some("docs"));
    let out = answer_help(&db, &cfg_with_help(None), &runner, &question)
        .await
        .unwrap();
    assert!(out["answer"].is_null());
    assert!(suggestion_of(&out).contains("canopy remote pair"));
}

#[tokio::test]
async fn a_remote_with_a_transcriber_gets_no_suggestion_field() {
    let (_dir, db) = test_db();
    seed_device(&db);
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let question = help("How do I dictate a voice note?", Some("experience"));
    let out = answer_help(&db, &remote_cfg(&["/bin/stt"]), &runner, &question)
        .await
        .unwrap();
    assert!(out.get("suggestion").is_none());
    assert_eq!(out["lane"], "docs");
    assert_eq!(out["note"], FALLBACK_NOTE_EN);
}

#[test]
fn an_empty_answer_or_advice_gets_only_the_field_or_the_tip_alone() {
    let mut docs = json!({"answer": "", "lane": "docs"});
    attach_suggestion(Lane::Docs, &mut docs, "TIP");
    assert_eq!(docs["answer"], "");
    assert_eq!(docs["suggestion"], "TIP");

    let mut null_docs = json!({"answer": null});
    attach_suggestion(Lane::Docs, &mut null_docs, "TIP");
    assert!(null_docs["answer"].is_null());
    assert_eq!(null_docs["suggestion"], "TIP");

    let mut advice = json!({"advice": ""});
    attach_suggestion(Lane::Experience, &mut advice, "TIP");
    assert_eq!(advice["advice"], "TIP");
    assert_eq!(advice["suggestion"], "TIP");
}

#[tokio::test]
async fn the_docs_lane_ends_its_answer_with_the_dictation_tip_when_in_use() {
    let (_dir, db) = test_db();
    seed_device(&db);
    let (runner, _calls) = fake_runner(Ok("Respuesta."), 0);
    let question = help("¿Qué puedo hacer con mi teléfono?", Some("docs"));
    let out = answer_help(&db, &remote_cfg(&[]), &runner, &question)
        .await
        .unwrap();
    let tip = suggestion_of(&out).to_string();
    assert!(tip.contains("transcribe_command"), "{tip}");
    assert_eq!(out["answer"], format!("Respuesta.\n\n{tip}"));
}

#[tokio::test]
async fn an_empty_intelligence_answers_the_reviewer_question_from_the_docs_in_english() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help(
            "Should the reviewer use the same model as the implementer?",
            Some("experience"),
        ),
    )
    .await
    .unwrap();
    assert_eq!(out["lane"], "docs", "{out}");
    assert_eq!(out["note"], FALLBACK_NOTE_EN, "{out}");
    assert!(out["advice"].is_null(), "{out}");
}

#[tokio::test]
async fn an_empty_intelligence_answers_the_reviewer_question_from_the_docs_in_spanish() {
    let (_dir, db) = test_db();
    let (runner, _calls) = fake_runner(Ok("unused"), 0);
    let out = answer_help(
        &db,
        &cfg_without_help(),
        &runner,
        &help(
            "¿Debería el revisor usar el mismo modelo que el implementador?",
            Some("experience"),
        ),
    )
    .await
    .unwrap();
    assert_eq!(out["lane"], "docs", "{out}");
    assert_eq!(out["note"], FALLBACK_NOTE_ES, "{out}");
}

#[tokio::test]
async fn a_node_that_covers_the_question_is_cited_before_a_weaker_one() {
    let (_dir, db) = test_db();
    seed_node(
        &db,
        "weak",
        "Notes",
        "The reviewer uses the same model as the implementer.",
    );
    seed_node(
        &db,
        "strong",
        "Reviewer model same as implementer",
        "The reviewer uses the same model as the implementer.",
    );
    let out = experience(
        &db,
        "Should the reviewer use the same model as the implementer?",
    )
    .await;
    assert_eq!(out["citations"][0]["id"], "strong", "{out}");
}

fn proposal(kind: &str) -> GardenerProposal {
    GardenerProposal {
        id: 7,
        kind: kind.to_string(),
        node_ids: Vec::new(),
        rationale: "same rule twice".to_string(),
        confirmed: true,
    }
}

#[test]
fn the_gardener_line_is_in_the_language_of_the_question() {
    let merge = proposal("merge");
    assert_eq!(
        gardener_line(&merge, false),
        "- The gardener merged (confirmed proposal #7): same rule twice"
    );
    assert_eq!(
        gardener_line(&merge, true),
        "- El jardinero fusionó (propuesta #7 confirmada): same rule twice"
    );
    assert_eq!(
        gardener_line(&proposal("prune"), false),
        "- The gardener pruned (confirmed proposal #7): same rule twice"
    );
}
