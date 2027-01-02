//! Sandbox mode is removed. `canopy sandbox` keeps its subcommand name so
//! old invocations fail with a redirect instead of an unknown-command
//! error; the protocol now lives in each harness global instruction file
//! (see `docs/global-harness-pil.md`).

use anyhow::{bail, Result};
use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum SandboxAction {
    /// List every sandbox worktree canopy created.
    List {
        /// Print JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Land one sandbox's work onto the graph's base branch.
    Land {
        /// Full sandbox id or an unambiguous id prefix.
        sandbox_id: String,
    },
    /// Discard one sandbox: worktree removed, branch deleted.
    Discard {
        /// Full sandbox id or an unambiguous id prefix.
        sandbox_id: String,
        /// Explicit consent to delete commits that exist only in this
        /// sandbox. Without it, unique work is never deleted.
        #[arg(long = "discard-unique-commits")]
        discard_unique: bool,
    },
}

pub(crate) async fn handle_sandbox_action(_action: SandboxAction) -> Result<()> {
    bail!(crate::domain::instruction_file::SANDBOX_REMOVED_REDIRECT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sandbox_cli_errors_with_redirect() {
        for action in [
            SandboxAction::List { json: false },
            SandboxAction::Land {
                sandbox_id: "abc".to_string(),
            },
            SandboxAction::Discard {
                sandbox_id: "abc".to_string(),
                discard_unique: false,
            },
        ] {
            let err = handle_sandbox_action(action)
                .await
                .expect_err("sandbox mode is removed");
            let message = format!("{err:#}");
            assert!(
                message.contains(crate::domain::instruction_file::SANDBOX_REMOVED_REDIRECT),
                "unexpected message: {message}"
            );
            assert!(message.contains("global-harness-pil"), "{message}");
        }
    }
}
