/// Merge the registry's detected CLIs into `config.clis` through the same
/// per-field three-way merge `apply_registry_refresh` uses (CB58), instead
/// of replacing the whole list outright. A key present locally and absent
/// from the registry survives.
///
/// `infra_retry_limit`, `infra_crash_max_seconds` and `infra_backoff_seconds`
/// are canopy-side settings the registry never publishes. The generic
/// per-field merge cannot tell "the registry doesn't own this field" apart
/// from "the registry wants it unset" when there is no baseline yet for a
/// CLI (first-ever refresh: `merge_cli_fields` treats every field as
/// user-untouched and adopts the registry's `null` outright) -- getting that
/// wrong here is the exact CB58 incident (`infra_retry_limit = 0` silently
/// dropped). So these three fields are restored to their pre-merge local
/// value unconditionally, after the generic merge runs, regardless of
/// baseline state.
///
/// Returns the registry-owned fields that actually changed
/// (`"{cli_name}.{field}"`), with any `infra_*` entries stripped back out
/// since those never really changed -- for the wizard's own-run summary.
/// Silence is the failure mode this fixes.
pub(crate) fn merge_cli_registry_into_config(
    config: &mut crate::domain::canopy_config::CanopyConfig,
    cli_registry: &crate::domain::cli_config::CliRegistry,
    platforms_with_cli: &[crate::setup_module::PlatformWithCli],
    baseline: Option<&crate::domain::registry_baseline::RegistryBaseline>,
    referenced: &std::collections::HashSet<String>,
) -> Vec<String> {
    let registry_by_name: std::collections::HashMap<String, crate::domain::cli_config::CliConfig> =
        cli_registry
            .available_clis
            .iter()
            .map(|c| (c.name.clone(), c.clone()))
            .collect();

    let mut changed_fields: Vec<String> = Vec::new();

    for existing in config.clis.iter_mut() {
        if let Some(registry_cli) = registry_by_name.get(&existing.name) {
            let baseline_cli = baseline.and_then(|b| b.get(&existing.name));
            let name = existing.name.clone();
            let pre_merge_infra_retry_limit = existing.infra_retry_limit;
            let pre_merge_infra_crash_max_seconds = existing.infra_crash_max_seconds;
            let pre_merge_infra_backoff_seconds = existing.infra_backoff_seconds;

            let mut merged = crate::setup_module::registry_fetch::merge_cli_fields(
                existing,
                baseline_cli,
                registry_cli,
                &name,
                &mut changed_fields,
                &mut Vec::new(),
            );

            // CM30 settings: canopy-side only, never registry-owned. Restore
            // regardless of what the generic merge just did.
            merged.infra_retry_limit = pre_merge_infra_retry_limit;
            merged.infra_crash_max_seconds = pre_merge_infra_crash_max_seconds;
            merged.infra_backoff_seconds = pre_merge_infra_backoff_seconds;
            changed_fields.retain(|f| {
                f != &format!("{name}.infra_retry_limit")
                    && f != &format!("{name}.infra_crash_max_seconds")
                    && f != &format!("{name}.infra_backoff_seconds")
            });

            *existing = merged;
        }
    }

    // Remove CLIs only when the registry explicitly knows the platform AND
    // the binary is confirmed missing -- same rule `apply_registry_refresh`
    // uses, so a manually-added CLI the registry has never heard of is kept.
    // An explicit setup run prunes on one sighting (no grace gate), except
    // harnesses something still references.
    let known_names: std::collections::HashSet<String> = platforms_with_cli
        .iter()
        .filter_map(|p| p.cli.as_ref().map(|c| c.name.clone()))
        .collect();
    let installed = crate::domain::cli_strategy::ownership::installed_names(&config.clis);
    config.clis.retain(|c| {
        if !known_names.contains(&c.name) || referenced.contains(c.name.as_str()) {
            return true;
        }
        installed.contains(&c.name)
    });

    // Add newly detected CLIs that aren't already in config.
    let existing_names: std::collections::HashSet<String> =
        config.clis.iter().map(|c| c.name.clone()).collect();
    for cli in cli_registry.available_clis.iter().cloned() {
        if !existing_names.contains(&cli.name) {
            config.clis.push(cli);
        }
    }

    changed_fields
}
