//! Graph-engine tests (split from `src/graph_engine/mod.rs`, pure move).
mod approval_queue_tests;
mod approval_tests;
mod deliver_migrated_tests;
mod deliver_tests;
mod ensemble_pause_tests;
mod fixtures_a;
mod idea_queue_tests;
mod mutex_gate_tests;
mod parallel_block_tests;
mod parallel_block_unit_tests;
mod parked_resume_tests;
mod pause_reason_tests;
mod run_generation_tests;
mod settled_queue_resume_tests;
mod settled_resume_tests;
// Re-export helpers other modules reached as `graph_engine::tests::{…}`.
pub(crate) use fixtures_a::{graph_fixture, insert_run_row, HomeGuard, TEST_DB_FILENAME};
mod spec_review_decision_tests;
mod spec_review_tests;
