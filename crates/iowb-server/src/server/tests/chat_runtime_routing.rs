#[tokio::test(flavor = "current_thread")]
async fn chat_runtime_legacy_sessions_use_stored_models_not_global_defaults() {
    let (root, state) = test_app_state().await;
    let user_id = "runtime-routing-user";
    state
        .storage
        .set_setting(
            &user_setting_key(user_id, "direct-ai"),
            &serde_json::json!({ "chatRuntime": "io_gateway" }),
        )
        .unwrap();

    for (provider, model) in [(Provider::Codex, "gpt-6.1-sol"), (Provider::Claude, "opus")] {
        let session = SessionSummary {
            id: format!("legacy-{}", provider.as_str()),
            provider,
            project_path: root.display().to_string(),
            model: Some(model.to_string()),
            runtime: None,
            ..Default::default()
        };
        state.storage.upsert_session(&session).unwrap();
        for requested_model in [None, Some(model)] {
            assert_eq!(
                resolve_session_chat_runtime(
                    &state,
                    user_id,
                    provider,
                    Some(&session.id),
                    requested_model,
                ),
                ChatRuntime::NativeCli,
                "legacy {} chat must not be rerouted by a new default",
                provider.as_str(),
            );
        }
    }

    // A saved gateway prefix is evidence for a legacy gateway route. A newly
    // submitted model is not evidence for the old thread's origin.
    state
        .storage
        .set_setting(
            &user_setting_key(user_id, "direct-ai"),
            &serde_json::json!({ "chatRuntime": "native_cli" }),
        )
        .unwrap();
    assert_eq!(
        resolve_session_chat_runtime(
            &state,
            user_id,
            Provider::Codex,
            Some("legacy-codex"),
            Some("gpt-6.1-sol"),
        ),
        ChatRuntime::NativeCli,
    );
    assert_eq!(
        resolve_session_chat_runtime(
            &state,
            user_id,
            Provider::Codex,
            Some("legacy-codex"),
            Some("cod:gpt-6.1-sol"),
        ),
        ChatRuntime::NativeCli,
        "a newly submitted model must not change legacy route inference",
    );
    state
        .storage
        .upsert_session(&SessionSummary {
            id: "legacy-gateway".to_string(),
            provider: Provider::Codex,
            model: Some("cod:gpt-6.1-sol".to_string()),
            runtime: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        resolve_session_chat_runtime(
            &state,
            user_id,
            Provider::Codex,
            Some("legacy-gateway"),
            None
        ),
        ChatRuntime::IoGateway
    );

    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn chat_runtime_preserves_explicit_session_routes() {
    let (root, state) = test_app_state().await;
    let user_id = "runtime-routing-user";
    for (runtime, configured) in [
        (ChatRuntime::NativeCli, "io_gateway"),
        (ChatRuntime::IoGateway, "native_cli"),
    ] {
        state
            .storage
            .set_setting(
                &user_setting_key(user_id, "direct-ai"),
                &serde_json::json!({ "chatRuntime": configured }),
            )
            .unwrap();
        let session = SessionSummary {
            id: "pinned-runtime".to_string(),
            provider: Provider::Codex,
            project_path: root.display().to_string(),
            model: Some("gpt-6.1-sol".to_string()),
            runtime: Some(runtime),
            ..Default::default()
        };
        state.storage.upsert_session(&session).unwrap();
        assert_eq!(
            requested_chat_runtime(
                &state,
                user_id,
                Provider::Codex,
                Some(&session.id),
                Some(ChatRuntime::NativeCli),
                None
            ),
            Some(runtime)
        );
        assert_eq!(
            resolve_session_chat_runtime(
                &state,
                user_id,
                Provider::Codex,
                Some(&session.id),
                Some("gpt-6.1-sol"),
            ),
            runtime,
        );
    }

    assert_eq!(
        resolve_session_chat_runtime(&state, user_id, Provider::Gemini, None, None),
        ChatRuntime::NativeCli,
    );
    state
        .storage
        .upsert_session(&SessionSummary {
            id: "gemini-pinned".to_string(),
            provider: Provider::Gemini,
            runtime: Some(ChatRuntime::IoGateway),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        requested_chat_runtime(
            &state,
            user_id,
            Provider::Gemini,
            Some("gemini-pinned"),
            Some(ChatRuntime::NativeCli),
            None
        ),
        Some(ChatRuntime::IoGateway),
        "unsupported saved routes must be explained, never silently downgraded"
    );
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn ac_019_unknown_imported_claude_route_requires_explicit_session_choice() {
    let (root, state) = test_app_state().await;
    let imported = SessionSummary {
        id: "unknown-claude-route".into(),
        provider: Provider::Claude,
        external: true,
        runtime: None,
        ..Default::default()
    };
    assert_eq!(
        requested_chat_runtime(
            &state,
            "route-choice-user",
            Provider::Claude,
            Some(&imported.id),
            None,
            Some(&imported),
        ),
        None,
        "an unknown imported route must not use the global route"
    );
    assert_eq!(
        requested_chat_runtime(
            &state,
            "route-choice-user",
            Provider::Claude,
            Some(&imported.id),
            Some(ChatRuntime::IoGateway),
            Some(&imported),
        ),
        Some(ChatRuntime::IoGateway),
        "a session-scoped explicit choice resolves the unknown route"
    );

    let stale_candidate = SessionSummary {
        runtime: Some(ChatRuntime::NativeCli),
        ..imported.clone()
    };
    state.storage.upsert_session(&stale_candidate).unwrap();
    assert_eq!(
        requested_chat_runtime(
            &state,
            "route-choice-user",
            Provider::Claude,
            Some(&imported.id),
            None,
            Some(&imported),
        ),
        None,
        "an unpinned historical runtime candidate must not resolve unknown evidence"
    );

    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn ac_019_saved_native_and_gateway_routes_ignore_global_default_and_request() {
    let (root, state) = test_app_state().await;
    let user_id = "route-pin-user";
    for (runtime, global_default) in [
        (ChatRuntime::NativeCli, "io_gateway"),
        (ChatRuntime::IoGateway, "native_cli"),
    ] {
        state
            .storage
            .set_setting(
                &user_setting_key(user_id, "direct-ai"),
                &serde_json::json!({"chatRuntime": global_default}),
            )
            .unwrap();
        let session = SessionSummary {
            id: format!(
                "pinned-claude-{}",
                match runtime {
                    ChatRuntime::NativeCli => "native",
                    ChatRuntime::IoGateway => "gateway",
                }
            ),
            provider: Provider::Claude,
            external: true,
            runtime: Some(runtime),
            runtime_pinned: true,
            ..Default::default()
        };
        state.storage.upsert_session(&session).unwrap();
        let imported_conflict = SessionSummary {
            runtime: Some(if runtime == ChatRuntime::NativeCli {
                ChatRuntime::IoGateway
            } else {
                ChatRuntime::NativeCli
            }),
            ..session.clone()
        };
        assert_eq!(
            requested_chat_runtime(
                &state,
                user_id,
                Provider::Claude,
                Some(&session.id),
                imported_conflict.runtime,
                Some(&imported_conflict),
            ),
            Some(runtime),
            "a Workbench-pinned route must override transcript candidates, request choices, and global defaults"
        );
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn ac_019_pin_runtime_adopts_the_same_imported_claude_session() {
    let (root, state) = test_app_state().await;
    let session_id = "same-claude-session-uuid";
    let imported = SessionSummary {
        id: session_id.into(),
        provider: Provider::Claude,
        external: true,
        project_path: root.display().to_string(),
        message_count: 7,
        runtime: None,
        runtime_pinned: false,
        ..Default::default()
    };
    state.storage.upsert_session(&imported).unwrap();

    let adopted = state
        .sessions
        .pin_runtime(session_id, ChatRuntime::IoGateway)
        .await
        .unwrap();
    assert_eq!(adopted.id, session_id);
    assert_eq!(adopted.provider, Provider::Claude);
    assert!(adopted.external);
    assert_eq!(adopted.message_count, 7);
    assert_eq!(adopted.runtime, Some(ChatRuntime::IoGateway));
    assert!(adopted.runtime_pinned);

    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn ac_022_ws_attached_native_claude_accepts_defaults_and_rejects_all_explicit_overrides() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static ENVIRONMENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct RestoreEnvironment([(&'static str, Option<std::ffi::OsString>); 1]);
    impl Drop for RestoreEnvironment {
        fn drop(&mut self) {
            unsafe {
                for (key, value) in &self.0 {
                    if let Some(value) = value {
                        std::env::set_var(key, value);
                    } else {
                        std::env::remove_var(key);
                    }
                }
            }
        }
    }

    let _environment_lock = ENVIRONMENT_LOCK.lock().expect("environment lock");
    let environment = RestoreEnvironment([(
        "IO_WORKBENCH_CLAUDE_BRIDGE_DIR",
        std::env::var_os("IO_WORKBENCH_CLAUDE_BRIDGE_DIR"),
    )]);
    let (root, state) = test_app_state().await;
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("project directory");
    let bridge_dir = root.join("bridge-registry");
    unsafe { std::env::set_var("IO_WORKBENCH_CLAUDE_BRIDGE_DIR", &bridge_dir) };

    let session_id = uuid::Uuid::new_v4().to_string();
    let imported_session = SessionSummary {
        id: session_id.clone(),
        provider: Provider::Claude,
        project_path: project.display().to_string(),
        native_session_id: Some(session_id.clone()),
        native_rollout_owned_by_provider: true,
        model: Some("claude-sonnet-4-5".into()),
        runtime: Some(ChatRuntime::NativeCli),
        ..Default::default()
    };
    state
        .storage
        .upsert_session(&imported_session)
        .expect("persist Native Claude session");
    state
        .sessions
        .remember_persisted_session(imported_session)
        .await
        .expect("cache Native Claude session");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake Claude bridge");
    let address = listener.local_addr().expect("bridge address");
    let submissions = std::sync::Arc::new(AtomicUsize::new(0));
    let read_session = session_id.clone();
    let read_instance = "ac-022-instance".to_string();
    let submit_counter = submissions.clone();
    let app = axum::Router::new()
        .route(
            "/read",
            axum::routing::post(move || {
                let session_id = read_session.clone();
                let instance = read_instance.clone();
                async move {
                    axum::Json(serde_json::json!({
                        "sessionId": session_id,
                        "instance": instance,
                        "connected": true,
                        "busy": false,
                        "stopped": false
                    }))
                }
            }),
        )
        .route(
            "/submit",
            axum::routing::post(
                move |axum::Json(request): axum::Json<iowb_core::claude_bridge::Submission>| {
                    let counter = submit_counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        axum::Json(iowb_core::claude_bridge::Submission {
                            id: request.id,
                            prompt: request.prompt,
                            status: "completed".into(),
                            turn_id: Some("ac-022-fixture-turn".into()),
                            user_message_id: Some("ac-022-fixture-user".into()),
                            output: "fixture reply".into(),
                            answer: "fixture reply".into(),
                            ..Default::default()
                        })
                    }
                },
            ),
        );
    let bridge_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let manifest_dir = bridge_dir.join(&session_id);
    std::fs::create_dir_all(&manifest_dir).expect("bridge registry directory");
    let manifest_path = manifest_dir.join("connection.json");
    let manifest = iowb_core::claude_bridge::Manifest {
        protocol: 1,
        session_id: session_id.clone(),
        cwd: project.canonicalize().expect("canonical project path"),
        url: format!("http://{address}"),
        token: "ac-022-fixture-token".into(),
        instance: "ac-022-instance".into(),
        pid: std::process::id(),
    };
    std::fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("encode bridge manifest"),
    )
    .expect("write bridge manifest");
    std::fs::set_permissions(&manifest_path, std::fs::Permissions::from_mode(0o600))
        .expect("make bridge manifest private");

    let user_id = "ac-022-ws-user";
    state
        .storage
        .create_user(user_id, "ac-022-ws-user", "fixture-password-hash")
        .unwrap();
    let user = iowb_protocol::UserProfile {
        id: user_id.into(),
        username: "ac-022-ws-user".into(),
        email: None,
        created_at: chrono::Utc::now(),
    };
    let (direct_tx, mut direct_rx) = tokio::sync::mpsc::channel(4);
    let mut chat_session_subscriptions = None;
    let mut terminal_process_subscriptions = None;
    handle_ws_command(
        &state,
        &direct_tx,
        &user,
        None,
        WsClientCommand::StartSession {
            provider: Provider::Claude,
            request_id: Some("ac-022-attached-default-turn".into()),
            runtime: Some(ChatRuntime::NativeCli),
            project_path: project.display().to_string(),
            prompt: "ordinary attached Claude turn".into(),
            session_id: Some(session_id.clone()),
            model: Some("claude-sonnet-4-5".into()),
            effort: None,
            effort_override: None,
            mode: None,
            thinking: None,
            fast: None,
        },
        &mut chat_session_subscriptions,
        &mut terminal_process_subscriptions,
    )
    .await;

    let ordinary_turn_completed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let inactive = state
                .sessions
                .get(&session_id)
                .await
                .is_ok_and(|session| !session.active);
            if submissions.load(Ordering::SeqCst) == 1 && inactive {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();

    let unsupported_overrides = [
        (
            "mode",
            "explicit default mode must be rejected",
            Some("default".to_string()),
            None,
            None,
        ),
        (
            "thinking",
            "explicit false thinking override must be rejected",
            None,
            Some(false),
            None,
        ),
        (
            "fast",
            "explicit false fast override must be rejected",
            None,
            None,
            Some(false),
        ),
    ];
    let expected_rejected_prompts = unsupported_overrides
        .iter()
        .map(|(_, prompt, ..)| *prompt)
        .collect::<Vec<_>>();
    let mut clear_rejections = Vec::new();
    for (name, prompt, mode, thinking, fast) in unsupported_overrides {
        state
            .storage
            .set_session_draft(user_id, &session_id, prompt)
            .expect("save the active composer draft");
        handle_ws_command(
            &state,
            &direct_tx,
            &user,
            None,
            WsClientCommand::StartSession {
                provider: Provider::Claude,
                request_id: Some(format!("ac-022-explicit-{name}")),
                runtime: Some(ChatRuntime::NativeCli),
                project_path: project.display().to_string(),
                prompt: prompt.into(),
                session_id: Some(session_id.clone()),
                model: Some("claude-sonnet-4-5".into()),
                effort: None,
                effort_override: None,
                mode,
                thinking,
                fast,
            },
            &mut chat_session_subscriptions,
            &mut terminal_process_subscriptions,
        )
        .await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), direct_rx.recv())
            .await
            .ok()
            .flatten();
        clear_rejections.push(matches!(
            event,
            Some(WsServerEvent::Error { details: Some(details), .. })
                if details.contains("Keep native Claude session settings while attached")
                    && details.contains("no message was sent")
        ));
    }

    let submission_count = submissions.load(Ordering::SeqCst);
    let messages = state
        .sessions
        .messages_including_external(&session_id)
        .await
        .expect("session messages");
    let accepted_prompt_count = messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::User && message.content == "ordinary attached Claude turn"
        })
        .count();
    let rejected_prompt_count = messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::User
                && expected_rejected_prompts.contains(&message.content.as_str())
        })
        .count();
    let saved_draft = state
        .storage
        .get_session_draft(user_id, &session_id)
        .unwrap()
        .content;

    bridge_task.abort();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
    drop(environment);

    assert!(
        ordinary_turn_completed,
        "an attached Claude turn with no overrides is accepted"
    );
    assert_eq!(
        clear_rejections,
        vec![true; 3],
        "each explicit unsupported override is rejected clearly"
    );
    assert_eq!(
        submission_count, 1,
        "only the ordinary prompt reaches the bridge"
    );
    assert_eq!(accepted_prompt_count, 1, "the ordinary prompt appears once");
    assert_eq!(
        rejected_prompt_count, 0,
        "rejected prompts are not appended to transcript history"
    );
    assert_eq!(
        saved_draft, "explicit false fast override must be rejected",
        "the latest rejected prompt remains recoverable as a draft"
    );
}

#[test]
fn imported_codex_catalog_uses_native_auth_without_claiming_it_was_verified() {
    let imported = SessionSummary {
        provider: Provider::Codex,
        external: true,
        runtime: Some(ChatRuntime::NativeCli),
        ..Default::default()
    };
    let mut catalog = serde_json::json!({"ready":false, "models":[], "readiness":{"installed":true,"authenticated":false}, "problem":{"code":"provider_auth_required"}});
    apply_imported_chat_catalog(&mut catalog, Some(&imported), ChatRuntime::NativeCli);
    assert_eq!(catalog["ready"], true);
    assert_eq!(catalog["readiness"]["authenticated"], false);
    assert_eq!(catalog["readiness"]["authState"], "configured_unverified");
    assert_eq!(catalog["models"][0]["value"], "");
    let mut unavailable = serde_json::json!({"ready":false,"models":[],"readiness":{"installed":false},"problem":{"code":"provider_cli_unavailable"}});
    apply_imported_chat_catalog(&mut unavailable, Some(&imported), ChatRuntime::NativeCli);
    assert_eq!(unavailable["ready"], false);
    assert!(unavailable["models"].as_array().unwrap().is_empty());
}
