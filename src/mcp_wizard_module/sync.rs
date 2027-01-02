use anyhow::Result;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use crate::setup_module::adapt_checked::{
    adapt_config_checked, has_command_or_url, AdaptOutcome, SkipReason,
};
use crate::setup_module::neutral_server::{filter_shared_extras, normalize_from_platform};
use crate::setup_module::Platform;

use super::platform_config::{
    apply_server_to_platform, collect_all_platform_configs, existing_server_names,
    resolve_platform_config_path,
};
use super::render::print_mcp_table_checked;
use super::{confirm, show_updated_table_checked};
use super::{MissingServers, PlatformConfigs, UnifiedServers};

/// Result of replicating unified MCP servers across detected platforms.
#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub applied: usize,
    pub skipped: Vec<(String, String, SkipReason)>,
    pub errors: Vec<(String, String, String)>,
}

/// Collect all MCP servers from every platform then replicate each missing one
/// to every platform that does not yet have it.
pub fn run_sync(home: &Path, detected: &[&Platform]) -> Result<()> {
    print_sync_header();

    let all_configs = collect_all_platform_configs(home, detected);
    let unified = build_unified_servers_normalized(detected, &all_configs);
    if unified.is_empty() {
        println!("  \x1b[33m⚠\x1b[0m  No MCP servers found in any platform config.");
        return Ok(());
    }

    println!();
    print_mcp_table_checked(detected, &all_configs, &unified);

    let missing = collect_missing_servers(detected, &all_configs, &unified);
    if missing.is_empty() {
        println!("  \x1b[32m✓\x1b[0m All platforms already in sync.");
        return Ok(());
    }

    let missing_count = missing.len();
    if !confirm(&format!(
        "\x1b[33m{missing_count}\x1b[0m server(s) to replicate. Proceed?"
    ))? {
        println!("  Cancelled.");
        return Ok(());
    }

    let report = apply_sync_to_platforms(home, detected, &all_configs, &unified);
    print_sync_report(&report);

    println!();
    show_updated_table_checked(home, detected, &unified);
    Ok(())
}

pub(super) fn print_sync_header() {
    println!();
    println!("  \x1b[1mGlobal MCP Sync\x1b[0m");
    println!("  ─────────────────────────────────────────────");
    println!("  Scanning platform configs…");
}

#[cfg(test)]
pub(super) fn build_unified_servers(all_configs: &PlatformConfigs) -> UnifiedServers<'_> {
    let mut unified = BTreeMap::new();

    for (platform, servers) in all_configs {
        for (name, config) in servers {
            unified
                .entry(name.clone())
                .or_insert_with(|| (config.clone(), platform.as_str()));
        }
    }

    unified
}

/// Build the unified server map after undoing each source platform's dialect
/// and dropping extra fields not supported by every target platform.
///
/// An empty entry (no `command` or `url`) never shadows a complete entry from
/// another platform, while a standalone empty entry is retained so sync skips
/// and reports it explicitly.
pub(super) fn build_unified_servers_normalized<'a>(
    detected: &[&Platform],
    all_configs: &'a PlatformConfigs,
) -> UnifiedServers<'a> {
    let platforms_by_name: HashMap<&str, &Platform> =
        detected.iter().map(|p| (p.name.as_str(), *p)).collect();
    let mut unified: UnifiedServers<'a> = BTreeMap::new();

    for (platform_name, servers) in all_configs {
        let source = platforms_by_name.get(platform_name.as_str()).copied();
        for (name, raw) in servers {
            let neutral = match source {
                Some(src) => {
                    let normalized = normalize_from_platform(raw, src, name);
                    filter_shared_extras(&normalized, detected)
                }
                None => raw.clone(),
            };
            let is_complete_shape = neutral.as_object().is_some_and(has_command_or_url);
            match unified.get(name) {
                Some((existing, _)) => {
                    let existing_ok = existing.as_object().is_some_and(has_command_or_url);
                    if !existing_ok && is_complete_shape {
                        unified.insert(name.clone(), (neutral, platform_name.as_str()));
                    }
                }
                None => {
                    unified.insert(name.clone(), (neutral, platform_name.as_str()));
                }
            }
        }
    }

    unified
}

pub(super) fn collect_missing_servers(
    detected: &[&Platform],
    all_configs: &PlatformConfigs,
    unified: &UnifiedServers<'_>,
) -> MissingServers {
    let mut missing = Vec::new();

    for platform in detected {
        let existing = existing_server_names(all_configs, &platform.name);
        for name in unified.keys() {
            if !existing.contains(name) {
                missing.push((platform.name.clone(), name.clone()));
            }
        }
    }

    missing
}

pub(super) fn apply_sync_to_platforms(
    home: &Path,
    detected: &[&Platform],
    all_configs: &PlatformConfigs,
    unified: &UnifiedServers<'_>,
) -> SyncReport {
    let mut report = SyncReport::default();

    for platform in detected {
        let config_path = resolve_platform_config_path(home, platform);
        let existing = existing_server_names(all_configs, &platform.name);

        for (server_name, (config, _)) in unified {
            if existing.contains(server_name) {
                continue;
            }

            let adapted = match adapt_config_checked(config, platform, server_name) {
                AdaptOutcome::Ok(adapted) => adapted,
                AdaptOutcome::Skip(reason) => {
                    println!(
                        "    \x1b[33m–\x1b[0m {}/{}: skipped ({})",
                        platform.name, server_name, reason
                    );
                    report
                        .skipped
                        .push((platform.name.clone(), server_name.clone(), reason));
                    continue;
                }
            };
            match apply_server_to_platform(platform, &config_path, server_name, &adapted) {
                Ok(_) => report.applied += 1,
                Err(error) => {
                    eprintln!(
                        "    \x1b[31m✗\x1b[0m {}/{}: {}",
                        platform.name, server_name, error
                    );
                    report.errors.push((
                        platform.name.clone(),
                        server_name.clone(),
                        error.to_string(),
                    ));
                }
            }
        }
    }

    report
}

/// Format a [`SyncReport`] counting synced, skipped, and failed separately.
pub fn format_sync_report(report: &SyncReport) -> String {
    let mut out = String::from("\n");
    let skipped = report.skipped.len();
    let errors = report.errors.len();
    if skipped == 0 && errors == 0 {
        writeln!(
            out,
            "  \x1b[32m✓\x1b[0m Sync complete — {} server(s) synced.",
            report.applied
        )
        .unwrap();
        return out;
    }

    writeln!(
        out,
        "  \x1b[33m⚠\x1b[0m Sync partial — {} synced, {} skipped, {} failed.",
        report.applied, skipped, errors
    )
    .unwrap();
    for (platform, server, reason) in &report.skipped {
        writeln!(
            out,
            "    \x1b[33m–\x1b[0m {platform}/{server}: skipped ({reason})"
        )
        .unwrap();
    }
    for (platform, server, error) in &report.errors {
        writeln!(out, "    \x1b[31m✗\x1b[0m {platform}/{server}: {error}").unwrap();
    }
    out
}

pub fn print_sync_report(report: &SyncReport) {
    print!("{}", format_sync_report(report));
}

#[cfg(test)]
pub fn print_sync_summary(applied: usize, errors: usize) {
    println!();
    if errors == 0 {
        println!("  \x1b[32m✓\x1b[0m Sync complete — {applied} server(s) replicated.");
        return;
    }

    println!("  \x1b[33m⚠\x1b[0m Sync partial — {applied} synced, {errors} failed.");
}
