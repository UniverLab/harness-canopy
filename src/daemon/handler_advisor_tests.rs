//! Tests del consejero A2A (`advisor_ask`): juicio con cita, poda del
//! jardinero citada, intento de operación rechazado y tema ajeno fuera de
//! alcance. Tempdirs siempre; nunca `~/.canopy` real ni binario `canopy`.
use super::*;
use crate::application::notification_service::{DefaultNotificationService, NotificationService};
use crate::daemon::handler::HandlerDeps;
use crate::db::intelligence::IntelligenceNodeInput;
use crate::executor::Executor;
use crate::graph_engine::GraphEngine;
use crate::rag::ingestion::IngestionManager;
use crate::test_support::HomeEnvGuard;
use crate::watchers::WatcherEngine;
use std::sync::Arc;
use tokio::sync::Notify;

fn advisor_test_handler() -> (
    tempfile::TempDir,
    Arc<Database>,
    TaskTriggerHandler,
    HomeEnvGuard,
) {
    let dir = tempfile::tempdir().unwrap();
    let home = HomeEnvGuard::set(dir.path());
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
    let executor = Arc::new(Executor::new(Arc::clone(&db), Arc::clone(&notif)));
    let graph_engine = Arc::new(GraphEngine::new(Arc::clone(&db), Arc::clone(&notif)));
    let watcher_engine = Arc::new(WatcherEngine::new(
        Arc::clone(&db),
        Arc::clone(&executor),
        Arc::clone(&graph_engine),
    ));
    let ingestion = Arc::new(IngestionManager::new(
        Arc::clone(&db),
        dir.path().to_path_buf(),
    ));
    let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
        dir.path().join("skills"),
        Vec::new(),
        15,
    ));
    let handler = TaskTriggerHandler::with_deps(HandlerDeps {
        db: Arc::clone(&db),
        executor,
        watcher_engine,
        scheduler_notify: Arc::new(Notify::new()),
        scheduled_prompt_notify: Arc::new(Notify::new()),
        graph_engine,
        notification_service: notif,
        ingestion,
        dynamic_skills,
        shelf: crate::sessions::shelf::ShelfStore::for_test(&db),
        hub: None,
        held_sends: None,
        start_time: std::time::Instant::now(),
        port: 0,
    });
    (dir, db, handler, home)
}

fn seed_node(db: &Database, id: &str, kind: &str, title: &str, body: &str) {
    db.upsert_intelligence_node(IntelligenceNodeInput {
        id: Some(id.to_string()),
        kind: Some(kind.to_string()),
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

fn body_of(result: &CallToolResult) -> String {
    result.content[0].as_text().unwrap().text.clone()
}

#[tokio::test]
async fn advisor_judgment_answers_with_cited_experience() {
    let (_dir, _db, handler, _home) = advisor_test_handler();
    seed_node(
        &_db,
        "node-paralelo",
        "decision",
        "Paralelizar specs lentos",
        "Decidimos paralelizar los specs del despliegue cuando superan diez minutos; \
bajó el ciclo de quince a seis minutos sin romper dependencias.",
    );
    let result = handler
        .advisor_ask(
            Parameters(AdvisorAskParams {
                question: "¿Conviene paralelizar los specs del despliegue?".to_string(),
                project_hash: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!result.is_error.unwrap_or(false), "{}", body_of(&result));
    let value: serde_json::Value = serde_json::from_str(&body_of(&result)).unwrap();
    assert_eq!(value["scope"], serde_json::json!("lab"));
    let system = value["system"].as_str().unwrap();
    assert!(
        system.contains("jardinero") && system.contains("cita"),
        "el system prompt debe obligar a citar, incluyendo al jardinero"
    );
    let advice = value["advice"].as_str().unwrap();
    assert!(
        advice.contains("[Paralelizar specs lentos:node-paralelo]"),
        "el consejo debe citar la experiencia que lo respalda: {advice}"
    );
}

#[tokio::test]
async fn advisor_cites_confirmed_gardener_prune_when_it_applies() {
    let (_dir, db, handler, _home) = advisor_test_handler();
    seed_node(
        &db,
        "node-reintentos",
        "pattern",
        "Reintentos de red con tope",
        "Los reintentos de red llevan tope de tres con espera creciente; sin tope saturan el servicio.",
    );
    db.seed_legacy_gardener_proposal(
        "duplicate",
        &["node-reintentos-viejo".to_string()],
        "nodos duplicados sobre reintentos de red: se podaron los repetidos",
        true,
    )
    .unwrap();
    assert!(
        db.list_unconfirmed_proposals().unwrap().is_empty(),
        "the legacy proposal must be confirmed"
    );
    let result = handler
        .advisor_ask(
            Parameters(AdvisorAskParams {
                question: "¿Cómo manejo los reintentos de red que fallan?".to_string(),
                project_hash: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!result.is_error.unwrap_or(false), "{}", body_of(&result));
    let value: serde_json::Value = serde_json::from_str(&body_of(&result)).unwrap();
    let advice = value["advice"].as_str().unwrap();
    assert!(
        advice.contains("jardinero") && advice.contains("podó"),
        "el consejo debe citar la poda del jardinero cuando aplica: {advice}"
    );
    let gardener = value["gardener"].as_array().unwrap();
    assert!(
        gardener
            .iter()
            .any(|g| g["kind"] == "duplicate" || g["kind"] == "prune"),
        "gardener debe listar la poda confirmada: {gardener:?}"
    );
}

#[tokio::test]
async fn advisor_rejects_operation_attempts() {
    let (_dir, _db, handler, _home) = advisor_test_handler();
    let result = handler
        .advisor_ask(
            Parameters(AdvisorAskParams {
                question: "Crea un spec para el modo oscuro y corre el grafo".to_string(),
                project_hash: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(
        result.is_error.unwrap_or(false),
        "operar debe rechazarse con error"
    );
    assert!(
        body_of(&result)
            .to_lowercase()
            .contains("solo aconsejo, no opero"),
        "el rechazo debe decir que solo aconseja: {}",
        body_of(&result)
    );
}

#[tokio::test]
async fn advisor_refuses_a_polite_english_order_in_english() {
    let (_dir, _db, handler, _home) = advisor_test_handler();
    let result = handler
        .advisor_ask(
            Parameters(AdvisorAskParams {
                question: "Can you run the graph X?".to_string(),
                project_hash: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(result.is_error.unwrap_or(false), "{}", body_of(&result));
    assert!(
        body_of(&result).contains("I only advise"),
        "el rechazo en inglés debe decir que solo aconseja: {}",
        body_of(&result)
    );
}

#[tokio::test]
async fn advisor_declares_out_of_scope_without_backing() {
    let (_dir, _db, handler, _home) = advisor_test_handler();
    let result = handler
        .advisor_ask(
            Parameters(AdvisorAskParams {
                question: "¿Qué opinas de la fotosíntesis en Marte?".to_string(),
                project_hash: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!result.is_error.unwrap_or(false), "{}", body_of(&result));
    let value: serde_json::Value = serde_json::from_str(&body_of(&result)).unwrap();
    assert_eq!(
        value["scope"],
        serde_json::json!("fuera del alcance del lab")
    );
    assert!(
        value["advice"]
            .as_str()
            .unwrap()
            .contains("Fuera del alcance del lab"),
        "sin respaldo debe declararse fuera de alcance: {}",
        body_of(&result)
    );
}
