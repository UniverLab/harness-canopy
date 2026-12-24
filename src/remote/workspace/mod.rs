//! The `workspace` Remote MCP tool: `exec`, `read` and `edit` inside a
//! registered project, behind the jail and the owner's approval.
//!
//! `exec` runs in a persistent shell per token and project, behind trust
//! mode or the owner's approval. `read` and `edit` are jailed to the root.

pub mod activity;
pub mod approval;
pub mod edit;
pub mod exec;
pub mod handler;
pub mod jail;
pub mod owner;
pub mod trust;

#[cfg(test)]
mod tests;
