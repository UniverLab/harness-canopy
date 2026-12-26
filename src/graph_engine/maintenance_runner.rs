//! Production runner for the maintenance pipeline: runs one prompt on the
//! harness and model that the internal-model configuration resolved for the
//! planner or the reviewer. Unlike the gardener crew runner, the platform and
//! model arguments are honoured.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{anyhow, Result};

use crate::domain::canopy_config::CanopyConfig;
use crate::domain::cli_strategy::CliStrategy;
use crate::graph_engine::maintenance::MaintenanceRunner;

/// Floor on the timeout, matching the gardener's.
const MIN_TIMEOUT_SECS: u64 = 30;

pub fn production_runner(cfg: CanopyConfig) -> MaintenanceRunner {
    Arc::new(move |platform: String, model: String, prompt: String| {
        let cfg = cfg.clone();
        Box::pin(async move { invoke(&cfg, &platform, &model, &prompt).await })
            as Pin<Box<dyn Future<Output = Result<String>> + Send>>
    })
}

async fn invoke(cfg: &CanopyConfig, platform: &str, model: &str, prompt: &str) -> Result<String> {
    let model = Some(model.trim()).filter(|m| !m.is_empty());
    let Some(cli_config) = cfg.get_cli(platform.trim()) else {
        return Err(anyhow!("maintenance platform '{platform}' not configured"));
    };
    let strategy = CliStrategy::from_cli_config(cli_config);
    let mut cmd = strategy.build_command(prompt, model, None, None)?;
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    let child = cmd.spawn()?;
    let secs = cfg.gardener.timeout_seconds.max(MIN_TIMEOUT_SECS);
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(secs),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| anyhow!("maintenance timed out after {secs} s"))??;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if !output.status.success() && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow!("maintenance failed: {}", stderr.trim()));
    }
    Ok(stdout)
}
