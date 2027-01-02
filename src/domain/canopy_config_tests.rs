//! Tests for `canopy_config`, kept in their own file to hold the source file under the size gate.

use super::*;
use tempfile::TempDir;

#[test]
fn test_default_config() {
    let config = CanopyConfig::default();
    assert!(!config.is_configured());
    assert!(config.clis.is_empty());
    assert_eq!(config.temperature_unit, TemperatureUnit::Celsius);
    assert_eq!(config.embeddings_model, "");
    assert_eq!(config.similarity_threshold, 0.25);
    assert_eq!(config.theme, "classic");
    assert_eq!(config.rag_max_file_mb, 10);
    assert_eq!(
        config.rag_vector_cache_entries,
        crate::rag::vector_store::DEFAULT_INDEX_CACHE_ENTRIES
    );
}

#[test]
fn test_config_without_theme_field_uses_classic_default() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Simulates a config written before the `theme` field existed.
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.theme, "classic");
}

#[test]
fn rag_max_file_mb_defaults_to_10_when_absent_from_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Simulates a config written before this field existed.
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.rag_max_file_mb, 10);
    assert_eq!(loaded.rag_max_file_bytes(), 10 * 1024 * 1024);
}

#[test]
fn rag_max_file_mb_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let config = CanopyConfig {
        rag_max_file_mb: 25,
        ..Default::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.rag_max_file_mb, 25);
    assert_eq!(loaded.rag_max_file_bytes(), 25 * 1024 * 1024);
}

#[test]
fn retention_graph_runs_days_defaults_to_60_and_round_trips() {
    assert_eq!(CanopyConfig::default().retention.graph_runs_days, 60);

    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let config = CanopyConfig {
        retention: RetentionConfig {
            graph_runs_days: 30,
        },
        ..Default::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.retention.graph_runs_days, 30);
}

#[test]
fn validate_rag_max_file_mb_rejects_zero() {
    assert!(validate_rag_max_file_mb(0).is_err());
}

#[test]
fn validate_rag_max_file_mb_rejects_above_ceiling() {
    let err = validate_rag_max_file_mb(RAG_MAX_FILE_MB_CEILING + 1)
        .expect_err("value above the ceiling must be rejected");
    assert!(err.contains(&RAG_MAX_FILE_MB_CEILING.to_string()));
}

#[test]
fn validate_rag_max_file_mb_accepts_the_ceiling_itself() {
    assert!(validate_rag_max_file_mb(RAG_MAX_FILE_MB_CEILING).is_ok());
}

#[test]
fn validate_rag_max_file_mb_accepts_ordinary_values() {
    assert!(validate_rag_max_file_mb(1).is_ok());
    assert!(validate_rag_max_file_mb(10).is_ok());
    assert!(validate_rag_max_file_mb(50).is_ok());
}

/// `rag_max_file_bytes` is the one place an invalid persisted value
/// actually becomes a byte limit — it must fall back to the default
/// rather than honor an out-of-range hand-edited config.toml, since a
/// single oversized cap risks exhausting memory during extraction.
#[test]
fn rag_max_file_bytes_falls_back_to_default_when_configured_value_is_invalid() {
    let mut config = CanopyConfig {
        rag_max_file_mb: RAG_MAX_FILE_MB_CEILING + 50,
        ..Default::default()
    };
    assert_eq!(config.rag_max_file_bytes(), 10 * 1024 * 1024);

    config.rag_max_file_mb = 0;
    assert_eq!(config.rag_max_file_bytes(), 10 * 1024 * 1024);
}

#[test]
fn models_config_defaults_to_24h_catalog_and_1h_native_ttl() {
    let config = ModelsConfig::default();
    assert_eq!(config.catalog_ttl_minutes, 24 * 60);
    assert_eq!(config.native_ttl_minutes, 60);
    assert_eq!(
        config.catalog_ttl(),
        std::time::Duration::from_secs(24 * 60 * 60)
    );
    assert_eq!(config.native_ttl(), std::time::Duration::from_secs(60 * 60));
}

#[test]
fn models_ttl_defaults_when_absent_from_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Simulates a config written before the `[models]` table existed.
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.models.catalog_ttl_minutes, 24 * 60);
    assert_eq!(loaded.models.native_ttl_minutes, 60);
}

#[test]
fn models_ttl_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let config = CanopyConfig {
        models: ModelsConfig {
            catalog_ttl_minutes: 120,
            native_ttl_minutes: 5,
        },
        ..Default::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.models.catalog_ttl_minutes, 120);
    assert_eq!(loaded.models.native_ttl_minutes, 5);
    assert_eq!(
        loaded.models.catalog_ttl(),
        std::time::Duration::from_secs(120 * 60)
    );
}

#[test]
fn models_ttl_floors_a_zero_configured_value_at_one_minute() {
    let config = ModelsConfig {
        catalog_ttl_minutes: 0,
        native_ttl_minutes: 0,
    };
    assert_eq!(config.catalog_ttl(), std::time::Duration::from_secs(60));
    assert_eq!(config.native_ttl(), std::time::Duration::from_secs(60));
}

#[test]
fn test_theme_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");

    let config = CanopyConfig {
        theme: "modern".to_string(),
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.theme, "modern");
}

#[test]
fn test_save_and_load() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");

    let mut config = CanopyConfig::default();
    config.mark_configured();
    config.mcp_filesystem_root = "/custom/path".to_string();
    config.temperature_unit = TemperatureUnit::Fahrenheit;
    config.embeddings_model = "custom-embed".to_string();
    config.similarity_threshold = 0.35;
    config.rag_personal_dirs = vec!["/rag/home".to_string(), "/rag/docs".to_string()];

    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert!(loaded.is_configured());
    assert_eq!(loaded.mcp_filesystem_root, "/custom/path");
    assert_eq!(loaded.temperature_unit, TemperatureUnit::Fahrenheit);
    assert_eq!(loaded.embeddings_model, "custom-embed");
    assert_eq!(loaded.rag_personal_dirs, vec!["/rag/home", "/rag/docs"]);
    // CM51 removed `projects_root`; it must never come back.
    let text = std::fs::read_to_string(canopy_dir.join("config.toml")).unwrap();
    assert!(!text.contains("projects_root"), "{text}");
}

#[test]
fn test_legacy_rag_personal_root_migration() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Write a config with the old single-root field.
    let toml = r#"rag_personal_root = "/old/rag""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.rag_personal_dirs, vec!["/old/rag"]);
}

#[test]
fn test_config_without_idle_unload_field_uses_default() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Simulates a config written before `embeddings_idle_unload_secs` existed.
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.embeddings_idle_unload_secs, 600);
}

#[test]
fn test_config_without_ensemble_cap_field_uses_default_of_four() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Simulates a config written before `ensemble_concurrency_cap` existed.
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.ensemble_concurrency_cap, 4);
}

#[test]
fn test_config_without_clean_section_uses_default_retention_of_seven_days() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    // Simulates a config written before the `[clean]` table existed.
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.clean.retention_days, 7);
}

#[test]
fn test_clean_retention_days_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let toml = "[clean]\nretention_days = 3\n";
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.clean.retention_days, 3);
}

#[test]
fn test_default_skills_config_has_one_source_and_15min_ttl() {
    let config = CanopyConfig::default();
    assert_eq!(config.skills.sources.len(), 1);
    assert_eq!(
        config.skills.sources[0].url,
        "https://github.com/UniverLab/skills"
    );
    assert_eq!(config.skills.sources[0].git_ref, None);
    assert_eq!(config.skills.ttl_minutes, 15);
}

#[test]
fn test_skills_config_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    let config = CanopyConfig {
        skills: SkillsConfig {
            sources: vec![
                SkillSourceConfig {
                    url: "https://example.com/skills-a".to_string(),
                    git_ref: None,
                },
                SkillSourceConfig {
                    url: "https://example.com/skills-b".to_string(),
                    git_ref: Some("v2".to_string()),
                },
            ],
            ttl_minutes: 30,
        },
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.skills.sources.len(), 2);
    assert_eq!(loaded.skills.sources[1].git_ref.as_deref(), Some("v2"));
    assert_eq!(loaded.skills.ttl_minutes, 30);
}

#[test]
fn test_config_without_skills_section_uses_default_source() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.skills.sources.len(), 1);
    assert_eq!(loaded.skills.ttl_minutes, 15);
}

#[test]
fn test_ensemble_concurrency_cap_round_trips() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");

    let config = CanopyConfig {
        ensemble_concurrency_cap: 8,
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.ensemble_concurrency_cap, 8);
}

#[test]
fn test_spec_attempt_limit_round_trips() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");

    let config = CanopyConfig {
        spec_attempt_limit: 5,
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.spec_attempt_limit, 5);
}

#[test]
fn test_spec_attempt_limit_defaults_to_three() {
    assert_eq!(CanopyConfig::default().spec_attempt_limit, 3);
}

#[test]
fn test_load_missing_returns_default() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");

    let config = CanopyConfig::load(&canopy_dir);
    assert!(!config.is_configured());
    assert!(config.clis.is_empty());
}

#[test]
fn test_get_cli() {
    let mut config = CanopyConfig::default();
    config.clis.push(CliConfig {
        name: "opencode".to_string(),
        binary: "opencode".to_string(),
        ..Default::default()
    });

    assert!(config.get_cli("opencode").is_some());
    assert!(config.get_cli("nonexistent").is_none());
}

#[test]
fn announcements_enabled_defaults_to_true() {
    let config = CanopyConfig::default();
    assert!(config.announcements_enabled);
}

#[test]
fn fresh_install_without_config_turns_announcements_on() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert!(
        loaded.announcements_enabled,
        "a fresh install, a silent setup, or any config that never recorded an answer has announcements on"
    );
}

#[test]
fn announcements_enabled_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let config = CanopyConfig {
        announcements_enabled: true,
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert!(loaded.announcements_enabled);
}

#[test]
fn announcements_enabled_false_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let config = CanopyConfig {
        announcements_enabled: false,
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert!(!loaded.announcements_enabled);
}

#[test]
fn config_without_announcements_field_defaults_to_true() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert!(loaded.announcements_enabled);
}

#[test]
fn pinned_panel_face_defaults_to_none_for_automatic_mode() {
    let config = CanopyConfig::default();
    assert_eq!(config.pinned_panel_face, None);
}

#[test]
fn pinned_panel_face_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();

    let config = CanopyConfig {
        pinned_panel_face: Some("knowledge".to_string()),
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.pinned_panel_face.as_deref(), Some("knowledge"));
}

#[test]
fn config_without_pinned_panel_face_field_stays_unpinned() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.pinned_panel_face, None);
}

#[test]
fn test_cli_names() {
    let mut config = CanopyConfig::default();
    config.clis.push(CliConfig {
        name: "opencode".to_string(),
        ..Default::default()
    });
    config.clis.push(CliConfig {
        name: "kiro".to_string(),
        ..Default::default()
    });

    let names = config.cli_names();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"opencode"));
    assert!(names.contains(&"kiro"));
}

#[test]
fn remote_defaults_carry_device_flow_client_id() {
    let remote = RemoteConfig::default();
    assert!(!remote.enabled);
    assert_eq!(remote.relay_url, "https://remote.univerlab.org");
    assert_eq!(remote.github_client_id, "Ov23liVCfE58kUb3ssDy");
    assert_eq!(remote.host_label, "");

    // A config predating the `[remote]` table still gets these.
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let toml = r#"embeddings_model = "intfloat/multilingual-e5-base""#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();
    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.remote.github_client_id, "Ov23liVCfE58kUb3ssDy");
    assert!(!loaded.remote.enabled);
}

#[test]
fn remote_stun_fallback_defaults_to_empty() {
    assert_eq!(RemoteConfig::default().stun_fallback, "");
    assert_eq!(CanopyConfig::default().remote.stun_fallback, "");
}

#[test]
fn remote_section_round_trips_via_config_toml() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");

    let config = CanopyConfig {
        remote: RemoteConfig {
            enabled: true,
            relay_url: "https://relay.example".to_string(),
            github_client_id: "custom-id".to_string(),
            host_label: "home-server".to_string(),
            shelf_max_file_mb: 20,
            stun_fallback: "stun:custom.example:3478".to_string(),
            mcp_autoconnect: false,
            transcribe_command: Vec::new(),
            mcp_oauth: Vec::new(),
        },
        ..CanopyConfig::default()
    };
    config.save_for_tests(&canopy_dir).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert!(loaded.remote.enabled);
    assert_eq!(loaded.remote.relay_url, "https://relay.example");
    assert_eq!(loaded.remote.github_client_id, "custom-id");
    assert_eq!(loaded.remote.host_label, "home-server");
    assert_eq!(loaded.remote.stun_fallback, "stun:custom.example:3478");
}

#[test]
fn calendar_feeds_parse_with_default_refresh_minutes() {
    let dir = TempDir::new().unwrap();
    let canopy_dir = dir.path().join(".canopy");
    std::fs::create_dir_all(&canopy_dir).unwrap();
    let toml = r#"
[[calendar.feeds]]
name = "Work"
source = "https://example.com/work.ics"

[[calendar.feeds]]
name = "Local"
source = "/tmp/local.ics"
refresh_minutes = 30
"#;
    std::fs::write(canopy_dir.join("config.toml"), toml).unwrap();

    let loaded = CanopyConfig::load(&canopy_dir);
    assert_eq!(loaded.calendar.feeds.len(), 2);
    assert_eq!(loaded.calendar.feeds[0].name, "Work");
    assert_eq!(loaded.calendar.feeds[0].refresh_minutes, 15);
    assert_eq!(loaded.calendar.feeds[1].name, "Local");
    assert_eq!(loaded.calendar.feeds[1].refresh_minutes, 30);
}

/// The automatic maintenance pass switch for a `config.toml` holding `text`,
/// read the way the loader reads it.
fn maintenance_pass_for(text: &str) -> bool {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("config.toml"), text).unwrap();
    crate::domain::config_cache::refresh(dir.path()).maintenance_pass_enabled()
}

#[test]
fn maintenance_pass_follows_what_config_toml_writes() {
    assert!(maintenance_pass_for(""), "nothing written: the pass runs");
    assert!(
        !maintenance_pass_for("[gardener]\nenabled = false\n"),
        "retired gardener.enabled = false keeps the pass off"
    );
    assert!(
        maintenance_pass_for("[gardener]\nenabled = false\n[maintenance]\nenabled = true\n"),
        "written maintenance.enabled = true decides alone"
    );
    assert!(
        !maintenance_pass_for("[gardener]\nenabled = true\n[maintenance]\nenabled = false\n"),
        "written maintenance.enabled = false decides alone"
    );
}
