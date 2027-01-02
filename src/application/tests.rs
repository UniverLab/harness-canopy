//! Unit tests for the application layer

use crate::application::ports::StateRepository;

#[cfg(test)]
mod test {
    use super::*;
    use crate::application::notification_service::{
        DefaultNotificationService, GraphFinishOutcome, NotificationService,
    };
    use crate::db::Database;
    use tempfile::tempdir;

    #[test]
    fn test_database_state_operations() {
        // Test basic database state operations
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::new(&db_path).unwrap();

        // Test set and get state
        assert!(db.set_state("test-key", "test-value").is_ok());
        let result = db.get_state("test-key").unwrap();
        assert_eq!(result, Some("test-value".to_string()));

        // Test getting missing state
        let result = db.get_state("missing-key").unwrap();
        assert!(result.is_none());

        // Test overwriting state
        assert!(db.set_state("test-key", "new-value").is_ok());
        let result = db.get_state("test-key").unwrap();
        assert_eq!(result, Some("new-value".to_string()));
    }

    #[test]
    fn test_notification_service_methods() {
        // Test that notification service trait methods work
        let service = DefaultNotificationService;

        // Test task failed notification (returns ())
        service.notify_task_failed("test-agent", 1, "error occurred");

        // Test agent failed notification (returns ())
        service.notify_agent_failed("test-agent", "opencode", 1, "error output");

        // Test task completed notification
        service.notify_task_completed("test-agent", true, Some(0));

        // Test graph lifecycle notifications (return ())
        service.notify_graph_started("R4 graph", 19, false, Some("R4"));
        service.notify_spec_completed("R4 graph", "R4", 11, 19, Some("R5"));
        service.notify_graph_finished(
            "R4 graph",
            GraphFinishOutcome::Completed {
                done: 19,
                total: 19,
                hook_launched: false,
            },
        );
        service.notify_graph_finished(
            "R4 graph",
            GraphFinishOutcome::Failed {
                spec_name: Some("R4"),
            },
        );
        service.notify_graph_finished(
            "R4 graph",
            GraphFinishOutcome::Blocked {
                node_name: Some("Fin"),
            },
        );

        // N2: post-completion hook failure notification.
        service.notify_graph_completion_hook_failed(
            "R4 graph",
            "on_completed hook exited with code 1.",
        );
    }

    #[test]
    fn outcome_body_names_what_failed_and_never_leaves_a_separator() {
        use crate::application::notification_service::outcome_body;

        assert_eq!(outcome_body("Failed", Some("spec-x")), "Failed · spec-x");
        assert_eq!(outcome_body("Failed", Some("Fin")), "Failed · Fin");
        assert_eq!(outcome_body("Failed", None), "Failed");
        assert_eq!(outcome_body("Failed", Some("")), "Failed");
        assert_eq!(
            outcome_body("Approval required", Some("review")),
            "Approval required · review"
        );
        assert_eq!(outcome_body("Blocked", Some("")), "Blocked");
        for body in [
            outcome_body("Failed", None),
            outcome_body("Failed", Some("")),
            outcome_body("Blocked", Some("")),
            outcome_body("Approval required", None),
        ] {
            assert!(!body.ends_with(" · "), "{body:?} ends with a separator");
            assert!(!body.starts_with(" · "), "{body:?} starts with a separator");
        }
    }
}
