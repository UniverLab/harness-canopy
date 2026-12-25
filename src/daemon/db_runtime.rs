//! Dedicated runtime for database and file work done on behalf of MCP
//! handlers, graph execution and daemon background tasks.
//!
//! Most MCP handlers are async functions that call the synchronous database
//! directly, so every commit's wait on the disk ran on the runtime threads
//! that also carry session output and input. The single common point is
//! here: [`run_on_db_runtime`] moves each MCP request onto this runtime
//! (nested `tokio::spawn` calls inside handlers inherit it), and [`entered`]
//! moves the daemon background tasks started in its scope onto it too.
//!
//! Measurement showed daemon runtime threads waiting on the disk while
//! session traffic shared those threads. That is not proven to be the only
//! cause of the micro-freezes the owner sees; nothing here claims it.

use std::sync::OnceLock;

use axum::response::IntoResponse;

static DB_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn runtime() -> &'static tokio::runtime::Runtime {
    DB_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("canopy-db")
            .enable_all()
            .build()
            .expect("canopy-db runtime builds")
    })
}

/// Handle of the dedicated database runtime: four `canopy-db` workers.
pub(crate) fn handle() -> tokio::runtime::Handle {
    runtime().handle().clone()
}

/// Enter the database runtime for a scope, so tasks spawned inside it start
/// there. The daemon wraps `start_background_tasks` in this guard.
pub(crate) fn entered() -> tokio::runtime::EnterGuard<'static> {
    runtime().enter()
}

/// Axum middleware: run the whole downstream stack on the database runtime
/// and hand its response back, so synchronous database and file work inside
/// MCP handlers never runs on the threads that carry session output and
/// input.
pub(crate) async fn run_on_db_runtime(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    match handle().spawn(async move { next.run(request).await }).await {
        Ok(response) => response,
        Err(join_error) => {
            tracing::error!("database runtime task failed: {join_error}");
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "database runtime unavailable",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
