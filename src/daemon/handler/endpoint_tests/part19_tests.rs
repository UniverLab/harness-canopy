//! Part 19 of `endpoint_tests` (split from `part09_tests.rs`, pure move).
use super::*;

// ── project_search / project_update ─────────────────────────

#[tokio::test]
async fn project_search_and_update() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let project_dir = base.path().join("searchable-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = db.register_project_path(&project_dir).unwrap();

    let no_match = call_resource_action(
        &handler,
        "project",
        "search",
        params_id(ProjectSearchParams {
            query: "nothing-matches-this-xyz".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(text(&no_match).contains("No projects found"));

    let found = call_resource_action(
        &handler,
        "project",
        "search",
        params_id(ProjectSearchParams {
            query: "searchable-project".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(raw_text(&found).contains(&project.hash));

    let updated = call_resource_action(
        &handler,
        "project",
        "update",
        params_id(ProjectUpdateParams {
            project_hash: project.hash.clone(),
            description: Some("A test project".to_string()),
            tags: Some(vec!["rust".to_string()]),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));

    let missing = call_resource_action(
        &handler,
        "project",
        "update",
        params_id(ProjectUpdateParams {
            project_hash: "not-a-real-hash".to_string(),
            description: Some("x".to_string()),
            tags: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&missing));
}

#[tokio::test]
async fn project_update_unlocks_gardener_after_five_projects() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let mut hashes = Vec::new();
    for i in 0..5 {
        let dir = base.path().join(format!("gardener-project-{i}"));
        std::fs::create_dir_all(&dir).unwrap();
        let project = db.register_project_path(&dir).unwrap();
        hashes.push(project.hash);
    }

    // The same project twice counts once.
    for _ in 0..2 {
        let updated = call_resource_action(
            &handler,
            "project",
            "update",
            params_id(ProjectUpdateParams {
                project_hash: hashes[0].clone(),
                description: Some("A tended garden".to_string()),
                tags: None,
            }),
        )
        .await
        .unwrap();
        assert!(!is_err(&updated), "{}", text(&updated));
    }
    assert_eq!(db.count_gardener_projects().unwrap(), 1);

    // Tags-only updates count too; four more distinct projects unlock.
    for hash in hashes.iter().skip(1) {
        let updated = call_resource_action(
            &handler,
            "project",
            "update",
            params_id(ProjectUpdateParams {
                project_hash: hash.clone(),
                description: None,
                tags: Some(vec!["tended".to_string()]),
            }),
        )
        .await
        .unwrap();
        assert!(!is_err(&updated), "{}", text(&updated));
    }
    assert_eq!(db.count_gardener_projects().unwrap(), 5);
}

// ── project_remap ─────────────────────────────────────────────

#[tokio::test]
async fn project_remap_moves_project_to_new_path() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let old_dir = base.path().join("cadforge");
    let new_dir = base.path().join("cadspec");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();
    let project = db.register_project_path(&old_dir).unwrap();
    db.insert_terminal_session("t-1", "t-1", "bash", &project.path)
        .unwrap();

    let result = call_resource_action(
        &handler,
        "project",
        "remap",
        params_id(ProjectRemapParams {
            project_hash: project.hash.clone(),
            new_path: new_dir.to_string_lossy().to_string(),
            dry_run: None,
            force: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    let body = raw_text(&result);
    assert!(body.contains("\"kind\": \"move\""));
    assert!(body.contains("\"rows_moved\": 2"));

    assert!(db.get_project(&project.hash).unwrap().is_none());
    let new_canonical = std::fs::canonicalize(&new_dir).unwrap();
    let moved = db
        .get_project_by_path(&new_canonical)
        .unwrap()
        .expect("project moved to new path");
    assert_eq!(
        db.project_dependent_counts(&moved.path)
            .unwrap()
            .terminal_sessions,
        1
    );
}

#[tokio::test]
async fn project_remap_dry_run_changes_nothing() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let old_dir = base.path().join("old-loc");
    let new_dir = base.path().join("new-loc");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();
    let project = db.register_project_path(&old_dir).unwrap();

    let result = call_resource_action(
        &handler,
        "project",
        "remap",
        params_id(ProjectRemapParams {
            project_hash: project.hash.clone(),
            new_path: new_dir.to_string_lossy().to_string(),
            dry_run: Some(true),
            force: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    assert!(raw_text(&result).contains("\"dry_run\": true"));

    // Nothing actually moved.
    assert!(db.get_project(&project.hash).unwrap().is_some());
}

#[tokio::test]
async fn project_remap_refuses_missing_path_without_force() {
    let (_dir, db, handler) = endpoint_test_handler();
    let base = tempdir().unwrap();
    let old_dir = base.path().join("still-here");
    std::fs::create_dir_all(&old_dir).unwrap();
    let project = db.register_project_path(&old_dir).unwrap();

    let result = call_resource_action(
        &handler,
        "project",
        "remap",
        params_id(ProjectRemapParams {
            project_hash: project.hash.clone(),
            new_path: "/definitely/does/not/exist/anywhere".to_string(),
            dry_run: None,
            force: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&result));
    assert!(db.get_project(&project.hash).unwrap().is_some());
}

// ── intelligence prefix resolution + created field ──────────────

#[tokio::test]
async fn intelligence_upsert_returns_created_true_for_new_node() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let _agent_guard = AgentIdVar::set("agent-intel-created-1");

    let result = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("brand-new-node-1".to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("First time".to_string()),
                    body: Some("body".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    let body = raw_text(&result);
    assert!(
        body.contains("\"created\": true"),
        "expected created:true in: {body}"
    );
    // An explicit id that matched nothing must produce a loud warning, not
    // just `created: true` (which also fires on the auto-id path).
    assert!(
        body.contains("\"warning\":") && body.contains("brand-new-node-1"),
        "explicit unknown id should warn about creating a new node: {body}"
    );
}

#[tokio::test]
async fn intelligence_upsert_returns_created_false_for_update() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let _agent_guard = AgentIdVar::set("agent-intel-created-2");

    let first = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("update-me-1".to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("Original".to_string()),
                    body: Some("v1".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&first), "{}", text(&first));
    assert!(
        raw_text(&first).contains("\"created\": true"),
        "first upsert should be created:true: {}",
        raw_text(&first)
    );

    let second = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("update-me-1".to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("Updated".to_string()),
                    body: Some("v2".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&second), "{}", text(&second));
    assert!(
        raw_text(&second).contains("\"created\": false"),
        "second upsert should be created:false: {}",
        raw_text(&second)
    );
    // Updating an existing node must not carry the "created a new node"
    // warning.
    assert!(
        !raw_text(&second).contains("\"warning\":"),
        "update path should not warn: {}",
        raw_text(&second)
    );
}

#[tokio::test]
async fn intelligence_upsert_with_prefix_updates_existing() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let _agent_guard = AgentIdVar::set("agent-intel-prefix-1");

    let full_id = "3a476c63-6b4a-4860-9c18-1c784b40a4b2";
    let create = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some(full_id.to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("Original".to_string()),
                    body: Some("v1".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&create), "{}", text(&create));

    let via_prefix = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("3a476c63".to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("Updated via prefix".to_string()),
                    body: Some("v2".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&via_prefix), "{}", text(&via_prefix));
    let body = raw_text(&via_prefix);
    assert!(
        body.contains("\"created\": false"),
        "prefix upsert should update, not create: {body}"
    );
    assert!(
        body.contains(full_id),
        "response should contain the full UUID: {body}"
    );
    assert!(
        body.contains("Updated via prefix"),
        "response should contain the new title: {body}"
    );

    let searched = handler
        .intelligence_search(
            Parameters(IntelligenceSearchParams {
                include_inactive: false,
                query: "Updated via prefix".to_string(),
                kind: Some("fact".to_string()),
                limit: Some(10),
                project_hash: None,
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    let search_body = raw_text(&searched);
    assert!(
        search_body.contains(full_id),
        "the node should exist with updated title: {search_body}"
    );
    assert!(
            search_body.contains("\"count\": 1"),
            "exactly one node must match — the prefix upsert must not have created a duplicate: {search_body}"
        );
}

#[tokio::test]
async fn intelligence_upsert_with_ambiguous_prefix_errors() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let _agent_guard = AgentIdVar::set("agent-intel-prefix-ambig");

    let id1 = "abc12300-0000-0000-0000-000000000001";
    let id2 = "abc45600-0000-0000-0000-000000000002";
    for id in [id1, id2] {
        let r = handler
            .intelligence_upsert(
                Parameters(IntelligenceUpsertParams {
                    node_data: IntelligenceNodeParams {
                        id: Some(id.to_string()),
                        kind: Some("fact".to_string()),
                        status: None,
                        title: Some(format!("Node {id}")),
                        body: Some("body".to_string()),
                        body_replace: None,
                        metadata: None,
                        project_hash: None,
                        session_id: None,
                        relations: None,
                    },
                }),
                OptionalExtension(None),
            )
            .await
            .unwrap();
        assert!(!is_err(&r), "{}", text(&r));
    }

    let ambiguous = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some("abc".to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("Should fail".to_string()),
                    body: Some("body".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(
        is_err(&ambiguous),
        "ambiguous prefix should error: {}",
        text(&ambiguous)
    );
    let err_body = raw_text(&ambiguous);
    assert!(
        err_body.contains("Ambiguous"),
        "error should mention Ambiguous: {err_body}"
    );
    assert!(
        err_body.contains(id1),
        "error should list candidate {id1}: {err_body}"
    );
    assert!(
        err_body.contains(id2),
        "error should list candidate {id2}: {err_body}"
    );
}

#[tokio::test]
async fn intelligence_graph_walk_with_prefix() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let _agent_guard = AgentIdVar::set("agent-intel-walk-prefix");

    let full_id = "deadbeef-0000-0000-0000-000000000001";
    let created = handler
        .intelligence_upsert(
            Parameters(IntelligenceUpsertParams {
                node_data: IntelligenceNodeParams {
                    id: Some(full_id.to_string()),
                    kind: Some("fact".to_string()),
                    status: None,
                    title: Some("Walk me".to_string()),
                    body: Some("body".to_string()),
                    body_replace: None,
                    metadata: None,
                    project_hash: None,
                    session_id: None,
                    relations: None,
                },
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&created), "{}", text(&created));

    let walked = call_resource_action(
        &handler,
        "intelligence_admin",
        "walk",
        params_id(IntelligenceGraphWalkParams {
            include_inactive: false,
            node_id: "deadbeef".to_string(),
            depth: Some(1),
            compact: None,
        }),
    )
    .await
    .unwrap();
    assert!(
        !is_err(&walked),
        "prefix walk should succeed: {}",
        text(&walked)
    );
    let body = raw_text(&walked);
    assert!(
        body.contains(full_id),
        "walk response should contain the full UUID: {body}"
    );
}

#[tokio::test]
async fn intelligence_get_context_has_no_seed_identity_injection() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = handler
        .intelligence_get_context(
            crate::daemon::params_extract::Parameters(IntelligenceGetContextParams {
                include_inactive: false,
                scope: "full".to_string(),
                project_hash: None,
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&out), "{}", text(&out));
    let body = raw_text(&out);
    let v: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert!(
        v.get("seed_identity").is_none(),
        "context must not inject seed_identity: {body}"
    );
}

#[tokio::test]
async fn resume_without_injection() {
    let (dir, db, handler) = endpoint_test_handler();
    let config_dir = tempdir().unwrap();
    std::fs::write(
        config_dir.path().join("config.toml"),
        "[[clis]]\nname = \"cat\"\n",
    )
    .expect("write config");
    let config = crate::domain::canopy_config::CanopyConfig::load(config_dir.path());
    let hub = crate::sessions::SessionHub::with_broadcast_capacity(
        Arc::clone(&db),
        "test-host".to_string(),
        256,
    );

    db.insert_interactive_session(
        "resume-no-seed",
        "resume-no-seed",
        "cat",
        dir.path().to_str().unwrap(),
        None,
        None,
        "interactive",
        None,
    )
    .unwrap();
    db.mark_session_closed("resume-no-seed").unwrap();
    let row = db
        .get_interactive_session("resume-no-seed")
        .unwrap()
        .expect("finished row exists");

    crate::sessions::resume::resume_recorded_session(&hub, &row, &config, None)
        .expect("resume starts a process");

    let resumed = hub.get("resume-no-seed").expect("session resumed");
    assert_eq!(resumed.name(), "resume-no-seed");
    assert_eq!(
        db.get_interactive_session_status("resume-no-seed")
            .unwrap()
            .as_deref(),
        Some("active")
    );

    let out = handler
        .intelligence_get_context(
            crate::daemon::params_extract::Parameters(IntelligenceGetContextParams {
                include_inactive: false,
                scope: "full".to_string(),
                project_hash: None,
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&out), "{}", text(&out));
    let body = raw_text(&out);
    let v: serde_json::Value = serde_json::from_str(&body).expect("json");
    for key in ["seed_identity", "identity", "seed_name", "seed_prompt"] {
        assert!(
            v.get(key).is_none(),
            "resumed session must not inject {key}: {body}"
        );
    }

    let _ = hub.kill("resume-no-seed");
}

// ── project registry health warnings ──────────────────────────────

/// A healthy registry omits `health_warnings` entirely — the key must not
/// appear just because the feature exists.
#[tokio::test]
async fn intelligence_get_context_omits_health_warnings_on_healthy_registry() {
    let (_dir, db, handler) = endpoint_test_handler();
    let live = tempdir().unwrap();
    db.register_project_path(live.path()).unwrap();
    db.check_project_health(&[]).unwrap();

    for scope in ["light", "full"] {
        let out = handler
            .intelligence_get_context(
                Parameters(IntelligenceGetContextParams {
                    include_inactive: false,
                    scope: scope.to_string(),
                    project_hash: None,
                    depth: None,
                }),
                OptionalExtension(None),
            )
            .await
            .unwrap();
        assert!(!is_err(&out), "{}", text(&out));
        let body = raw_text(&out);
        let v: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert!(
            v.get("health_warnings").is_none(),
            "{scope} context on a healthy registry must omit health_warnings: {body}"
        );
    }
}

/// A missing project surfaces one warning entry unscoped, only its own
/// entry when scoped to it, and none when scoped elsewhere.
#[tokio::test]
async fn intelligence_get_context_warns_for_missing_project() {
    let (_dir, db, handler) = endpoint_test_handler();
    let _agent_guard = AgentIdVar::set("agent-health-warn-1");
    let live = tempdir().unwrap();
    db.register_project_path(live.path()).unwrap();
    let gone = crate::domain::project::Project {
        hash: "deadbee1".to_string(),
        path: "/gone/missing-proj".to_string(),
        name: "missing-proj".to_string(),
        description: None,
        tags: None,
        indexed_at: None,
        created_at: chrono::Utc::now().timestamp(),
        health_status: "ok".to_string(),
        last_checked_at: None,
        remap_candidate: None,
    };
    db.upsert_project(&gone).unwrap();
    db.check_project_health(&[]).unwrap();

    let scoped_other = handler
        .intelligence_get_context(
            Parameters(IntelligenceGetContextParams {
                include_inactive: false,
                scope: "light".to_string(),
                project_hash: Some("other000".to_string()),
                depth: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&scoped_other), "{}", text(&scoped_other));
    let v: serde_json::Value = serde_json::from_str(&raw_text(&scoped_other)).expect("json");
    assert!(
        v.get("health_warnings").is_none(),
        "scoped to a healthy project, a missing sibling must not warn"
    );

    for (scope, hash) in [
        ("light", None),
        ("full", None),
        ("light", Some("deadbee1".to_string())),
    ] {
        let out = handler
            .intelligence_get_context(
                Parameters(IntelligenceGetContextParams {
                    include_inactive: false,
                    scope: scope.to_string(),
                    project_hash: hash.clone(),
                    depth: None,
                }),
                OptionalExtension(None),
            )
            .await
            .unwrap();
        assert!(!is_err(&out), "{}", text(&out));
        let body = raw_text(&out);
        let v: serde_json::Value = serde_json::from_str(&body).expect("json");
        let warnings = v
            .get("health_warnings")
            .unwrap_or_else(|| panic!("{scope} context must warn: {body}"));
        let warnings = warnings.as_array().expect("array");
        assert_eq!(warnings.len(), 1, "{body}");
        let entry = &warnings[0];
        assert_eq!(entry["project_hash"], "deadbee1", "{body}");
        assert_eq!(entry["path"], "/gone/missing-proj", "{body}");
        assert_eq!(entry["status"], "missing_path", "{body}");
        assert!(entry["remap_candidate"].is_null(), "{body}");
        assert!(
            entry["hint"]
                .as_str()
                .unwrap_or_default()
                .contains("project remap deadbee1"),
            "hint must name the remap command: {body}"
        );
    }
}
