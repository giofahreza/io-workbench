use super::*;

#[test]
fn ready_direct_snapshot_events_are_drained_before_buffered_live_events() {
    let (direct_tx, mut direct_rx) = tokio::sync::mpsc::channel(2);
    direct_tx
        .try_send(WsServerEvent::InteractionSnapshotComplete {
            session_ids: vec!["session-a".into()],
            pending_interaction_ids: Vec::new(),
            owner_user_id: Some("owner".into()),
        })
        .expect("snapshot is queued directly");
    let (hub_tx, mut hub_rx) = tokio::sync::broadcast::channel(2);
    hub_tx
        .send(WsServerEvent::InteractionUpdated {
            interaction_id: "interaction-a".into(),
            session_id: "session-a".into(),
            status: iowb_protocol::InteractionStatus::Approved,
            action: Some(iowb_protocol::InteractionAction::Allow),
            revision: 2,
            message: None,
            owner_user_id: Some("owner".into()),
        })
        .expect("live event is buffered");

    let direct_events = drain_ready_direct_events(&mut direct_rx);
    let buffered_live_event = hub_rx.try_recv().expect("live event remains buffered");

    assert!(matches!(
        direct_events.as_slice(),
        [WsServerEvent::InteractionSnapshotComplete { .. }]
    ));
    assert!(matches!(
        buffered_live_event,
        WsServerEvent::InteractionUpdated { .. }
    ));
}

#[test]
fn pending_interaction_snapshot_is_queued_before_prompt_replay_can_fill_channel() {
    let (direct_tx, mut direct_rx) =
        tokio::sync::mpsc::channel(iowb_protocol::WS_EVENT_CHANNEL_CAPACITY);
    direct_tx
        .try_send(WsServerEvent::Connected {
            connection_id: "connection-a".into(),
            server_time: chrono::Utc::now(),
        })
        .expect("connection event is queued");
    direct_tx
        .try_send(WsServerEvent::ActiveSessions {
            sessions: Vec::new(),
        })
        .expect("active-session event is queued");

    let session_ids = vec!["session-a".to_string()];
    let interactions = (0..64)
        .map(|index| iowb_protocol::InteractionRequest {
            interaction_id: format!("interaction-{index}"),
            session_id: "session-a".into(),
            provider: Provider::Codex,
            kind: iowb_protocol::InteractionKind::CommandApproval,
            title: "Approval request".into(),
            detail: None,
            command: Some("printf harmless".into()),
            cwd: Some("/tmp/project".into()),
            diff: None,
            questions: Vec::new(),
            fields: Vec::new(),
            review_incomplete: false,
            actions: vec![iowb_protocol::InteractionAction::Allow],
            revision: 1,
            created_at: chrono::Utc::now(),
        })
        .collect();
    assert!(queue_interaction_snapshot(
        &direct_tx,
        "user-a",
        &session_ids,
        interactions,
    ));

    let queued_prompts = (0..1000)
        .take_while(|index| {
            direct_tx
                .try_send(WsServerEvent::PromptQueueStatus {
                    session_id: "session-a".into(),
                    request_id: format!("prompt-{index}"),
                    action: "queue".into(),
                    prompt: "queued fixture".into(),
                    status: "queued".into(),
                    error: None,
                })
                .is_ok()
        })
        .count();
    assert!(queued_prompts > 0);

    let events = drain_ready_direct_events(&mut direct_rx);
    let snapshot_index = events
        .iter()
        .position(|event| matches!(event, WsServerEvent::InteractionSnapshotComplete { .. }))
        .expect("snapshot completion is queued");
    assert_eq!(snapshot_index, 66);
    assert_eq!(
        events[..snapshot_index]
            .iter()
            .filter(|event| matches!(event, WsServerEvent::InteractionRequired { .. }))
            .count(),
        64,
    );
    assert!(matches!(
        &events[snapshot_index],
        WsServerEvent::InteractionSnapshotComplete {
            pending_interaction_ids,
            ..
        } if pending_interaction_ids.len() == 64
    ));
    assert!(matches!(
        events.get(snapshot_index + 1),
        Some(WsServerEvent::PromptQueueStatus { .. })
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn revoked_websocket_auth_token_is_not_current_for_approval_actions() {
    let root = std::env::temp_dir().join(format!(
        "iowb-server-revoked-approval-token-{}",
        uuid::Uuid::new_v4()
    ));
    let config_dir = root.join("config");
    let state = AppState::initialize(AppConfig {
        host: "127.0.0.1".parse().expect("host"),
        port: 0,
        config_dir: config_dir.clone(),
        database_path: config_dir.join("test.db"),
        workspace_root: root.clone(),
        auth_required: true,
        local_token: None,
        otp_secret: None,
        max_sessions: 10,
        max_scan_depth: 2,
        max_file_read_bytes: 1024 * 1024,
    })
    .await
    .expect("state initializes");
    let login = state
        .auth
        .register("approval-user", "correct horse battery")
        .expect("user registers");
    let another_login = state
        .auth
        .login("approval-user", "correct horse battery")
        .expect("second token is issued");
    let mut auth_changes = state.auth.subscribe_auth_changes();

    assert!(websocket_user_is_current(
        &state,
        Some(&login.token),
        &login.user.id
    ));
    assert!(state.auth.logout(Some(&login.token)).expect("logout"));
    auth_changes.changed().await.expect("revocation notification");
    assert!(!websocket_user_is_current(
        &state,
        Some(&login.token),
        &login.user.id
    ));
    assert!(websocket_user_is_current(
        &state,
        Some(&another_login.token),
        &login.user.id
    ));

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test(flavor = "current_thread")]
async fn logged_out_websocket_is_closed_before_further_commands() {
    let root = std::env::temp_dir().join(format!(
        "iowb-server-revoked-websocket-{}",
        uuid::Uuid::new_v4()
    ));
    let config_dir = root.join("config");
    let state = AppState::initialize(AppConfig {
        host: "127.0.0.1".parse().expect("host"),
        port: 0,
        config_dir: config_dir.clone(),
        database_path: config_dir.join("test.db"),
        workspace_root: root.clone(),
        auth_required: true,
        local_token: None,
        otp_secret: None,
        max_sessions: 10,
        max_scan_depth: 2,
        max_file_read_bytes: 1024 * 1024,
    })
    .await
    .expect("state initializes");
    let login = state
        .auth
        .register("websocket-user", "correct horse battery")
        .expect("user registers");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let address = listener.local_addr().expect("listener address");
    let server_state = state.clone();
    let server = tokio::spawn(async move { axum::serve(listener, build_router(server_state)).await });
    let (mut socket, _) = tokio_tungstenite::connect_async(format!(
        "ws://{address}/ws?token={}",
        login.token
    ))
    .await
    .expect("websocket connects with a valid token");

    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&WsClientCommand::Ping {
                nonce: Some("before-logout".into()),
            })
            .expect("ping serializes")
            .into(),
        ))
        .await
        .expect("ping sends");
    let pong = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) =
                socket.next().await
            {
                let event: Value = serde_json::from_str(text.as_str()).expect("event JSON");
                if event["type"] == "pong" && event["nonce"] == "before-logout" {
                    return event;
                }
            }
        }
    })
    .await
    .expect("active websocket responds before logout");
    assert_eq!(pong["nonce"], "before-logout");

    assert!(state.auth.logout(Some(&login.token)).expect("logout"));
    let revoked = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) =
                socket.next().await
            {
                let event: Value = serde_json::from_str(text.as_str()).expect("event JSON");
                if event["type"] == "error"
                    && event["message"] == "Authentication expired or was revoked. Reconnect to continue."
                {
                    return event;
                }
            }
        }
    })
    .await
    .expect("revoked websocket receives an auth error");
    assert_eq!(
        revoked["message"],
        "Authentication expired or was revoked. Reconnect to continue."
    );

    server.abort();
    let _ = server.await;
    let _ = std::fs::remove_dir_all(root);
}

#[test]
    fn parses_file_ranges_for_media_streaming() {
        assert_eq!(
            parse_file_range(Some("bytes=10-19"), 100).unwrap(),
            Some(FileByteRange { start: 10, end: 19 })
        );
        assert_eq!(
            parse_file_range(Some("bytes=90-"), 100).unwrap(),
            Some(FileByteRange { start: 90, end: 99 })
        );
        assert_eq!(
            parse_file_range(Some("bytes=-12"), 100).unwrap(),
            Some(FileByteRange { start: 88, end: 99 })
        );
        assert_eq!(parse_file_range(None, 100).unwrap(), None);
    }

    #[test]
    fn rejects_unsatisfiable_file_ranges() {
        assert!(parse_file_range(Some("bytes=100-120"), 100).is_err());
        assert!(parse_file_range(Some("bytes=20-10"), 100).is_err());
        assert!(parse_file_range(Some("items=0-10"), 100).is_err());
        assert!(parse_file_range(Some("bytes=-0"), 100).is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn clone_remote_validation_accepts_supported_transports_and_blocks_option_injection() {
        for remote in [
            "https://example.test/team/repository.git",
            "http://example.test/team/repository.git",
            "ssh://git@example.test/team/repository.git",
            "git://example.test/team/repository.git",
            "git@example.test:team/repository.git",
        ] {
            assert_eq!(validate_clone_remote_url(remote).unwrap(), remote, "{remote}");
        }

        for remote in [
            "",
            "--upload-pack=evil",
            "https://example.test/team/repository.git\n--upload-pack=evil",
            "https://token@example.test/team/repository.git",
            "https://example.test/team/repository.git?access_token=secret",
            "https://example.test/team/repository.git#secret",
            "file:///tmp/repository",
            "example.test/team/repository.git",
            "ssh://example.test",
            "git@example.test:",
            "git://example.test/.",
            "git@example.test:..",
        ] {
            assert!(validate_clone_remote_url(remote).is_err(), "{remote}");
        }

        let args = clone_command_args(
            "--upload-pack=evil",
            std::path::Path::new("/workspace/repository"),
        );
        assert_eq!(args[2], "--");
        assert_eq!(args[3], "--upload-pack=evil");

        // The actual server clone helper validates before inspecting the
        // destination or spawning Git, so direct HTTP callers cannot bypass
        // the same protection that the mobile form applies locally.
        let error = clone_repository(
            "--upload-pack=evil",
            std::path::Path::new("/workspace/not-used"),
            None,
        )
        .await
        .expect_err("option-like clone input is rejected before Git runs");
        assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn streams_project_file_with_byte_ranges() {
        let root =
            std::env::temp_dir().join(format!("iowb-server-media-stream-{}", uuid::Uuid::new_v4()));
        let project = root.join("project");
        let config_dir = root.join("config");
        std::fs::create_dir_all(&project).expect("project directory");
        std::fs::write(project.join("clip.mp3"), b"0123456789").expect("media file");
        let state = AppState::initialize(AppConfig {
            host: "127.0.0.1".parse().expect("host"),
            port: 0,
            config_dir: config_dir.clone(),
            database_path: config_dir.join("test.db"),
            workspace_root: root.clone(),
            auth_required: false,
            local_token: None,
            otp_secret: None,
            max_sessions: 10,
            max_scan_depth: 2,
            max_file_read_bytes: 4,
        })
        .await
        .expect("state initializes");
        state.projects.add_project(&project).expect("add project");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("listener address");
        let server_state = state.clone();
        let server =
            tokio::spawn(async move { axum::serve(listener, build_router(server_state)).await });
        let response = reqwest::Client::new()
            .get(format!(
                "http://{address}/api/projects/project/files/raw?filePath=clip.mp3"
            ))
            .header(reqwest::header::RANGE, "bytes=2-5")
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .expect("stream response");

        assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok()),
            Some("bytes 2-5/10")
        );
        assert_eq!(
            response
                .headers()
                .get(reqwest::header::ACCEPT_RANGES)
                .and_then(|value| value.to_str().ok()),
            Some("bytes")
        );
        assert_eq!(
            response.bytes().await.expect("body bytes").as_ref(),
            b"2345"
        );

        server.abort();
        drop(state);
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    async fn test_app_state() -> (PathBuf, AppState) {
        let root = std::env::temp_dir().join(format!(
            "iowb-server-test-state-{}",
            uuid::Uuid::new_v4()
        ));
        let config_dir = root.join("config");
        std::fs::create_dir_all(&config_dir).expect("config directory");
        let state = AppState::initialize(AppConfig {
            host: "127.0.0.1".parse().expect("host"),
            port: 0,
            config_dir: config_dir.clone(),
            database_path: config_dir.join("test.db"),
            workspace_root: root.clone(),
            auth_required: false,
            local_token: None,
            otp_secret: None,
            max_sessions: 10,
            max_scan_depth: 2,
            max_file_read_bytes: 1024 * 1024,
        })
        .await
        .expect("state initializes");
        (root, state)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn project_registration_returns_while_session_publication_is_blocked() {
        let (root, state) = test_app_state().await;
        let project_path = root.join("registered-with-slow-sessions");
        std::fs::create_dir_all(&project_path).expect("project directory");
        let (started_tx, mut started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();

        let registration = create_project_with_publisher(
            state.clone(),
            CreateProjectRequest {
                path: project_path.display().to_string(),
            },
            move |_| async move {
                let _ = started_tx.send(());
                let _ = release_rx.await;
                let _ = finished_tx.send(());
            },
        );
        let project = tokio::select! {
            biased;
            response = registration => response.expect("project registration succeeds").0,
            _ = &mut started_rx => panic!("registration must return without awaiting global session publication"),
        };
        assert_eq!(project.name, "registered-with-slow-sessions");
        assert_eq!(
            state.projects.find_by_ref(&project.id).expect("durable project").path,
            project_path.display().to_string(),
        );
        started_rx.await.expect("publication is scheduled after durable registration");
        release_tx.send(()).expect("release publisher");
        finished_rx.await.expect("publisher is not cancelled when response returns");
        drop(state);
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn invalid_project_registration_does_not_publish_or_persist() {
        let (root, state) = test_app_state().await;
        let file = root.join("not-a-directory");
        std::fs::write(&file, "fixture").expect("file fixture");
        let (started_tx, mut started_rx) = tokio::sync::oneshot::channel();
        let error = create_project_with_publisher(
            state.clone(),
            CreateProjectRequest { path: file.display().to_string() },
            move |_| async move { let _ = started_tx.send(()); },
        )
        .await
        .expect_err("files cannot be registered as projects");
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(state.storage.list_projects().expect("projects").is_empty());
        assert!(started_rx.try_recv().is_err());
        drop(state);
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn websocket_chat_events_honor_validated_chat_subscriptions() {
        let ordinary_output = WsServerEvent::Output {
            provider: Provider::Codex,
            session_id: "ordinary-chat".to_string(),
            response_id: Some("response-ordinary".to_string()),
            sequence: Some(1),
            content: "ordinary output".to_string(),
            done: false,
        };
        let ordinary_status = WsServerEvent::SessionStatus {
            provider: Provider::Codex,
            session_id: "ordinary-chat".to_string(),
            status: iowb_protocol::SessionRuntimeStatus::Completed,
            response_id: Some("response-ordinary".to_string()),
            sequence: Some(2),
            latest_user_prompt: None,
        };
        let queued_prompt = WsServerEvent::PromptQueueStatus {
            session_id: "ordinary-chat".to_string(),
            request_id: "queue-1".to_string(),
            action: "queue".to_string(),
            prompt: "private follow-up".to_string(),
            status: "queued".to_string(),
            error: None,
        };

        // Clients that omit the list keep receiving every chat's output.
        assert!(ws_event_visible_to_connection(&ordinary_output, &None));

        // An explicit empty list hides chat output but not status events.
        let no_visible_chat = validated_chat_session_subscriptions(Some(Vec::new()));
        assert!(!ws_event_visible_to_connection(
            &ordinary_output,
            &no_visible_chat,
        ));
        assert!(!ws_event_visible_to_connection(&queued_prompt, &no_visible_chat));
        assert!(ws_event_visible_to_connection(
            &ordinary_status,
            &no_visible_chat,
        ));

        // Ids are trimmed and de-duplicated; unknown ids are harmless.
        let selected_chat = validated_chat_session_subscriptions(Some(vec![
            " ordinary-chat ".to_string(),
            "ordinary-chat".to_string(),
            "missing-chat".to_string(),
        ]));
        assert_eq!(
            selected_chat,
            Some(HashSet::from([
                "ordinary-chat".to_string(),
                "missing-chat".to_string(),
            ])),
        );
        assert!(ws_event_visible_to_connection(
            &ordinary_output,
            &selected_chat,
        ));
        assert!(ws_event_visible_to_connection(&queued_prompt, &selected_chat));

        let interaction = iowb_protocol::InteractionRequest {
            interaction_id: "interaction-1".into(),
            session_id: "ordinary-chat".into(),
            provider: Provider::Codex,
            kind: iowb_protocol::InteractionKind::CommandApproval,
            title: "Request approval".into(),
            detail: None,
            command: Some("printf safe".into()),
            cwd: Some("/tmp/project".into()),
            diff: None,
            questions: Vec::new(),
            fields: Vec::new(),
            review_incomplete: false,
            actions: vec![iowb_protocol::InteractionAction::Allow],
            revision: 1,
            created_at: chrono::Utc::now(),
        };
        let interaction_event = WsServerEvent::InteractionRequired {
            interaction,
            owner_user_id: Some("user-a".into()),
        };
        assert!(ws_event_visible_to_user(
            &interaction_event,
            &selected_chat,
            "user-a",
        ));
        assert!(!ws_event_visible_to_user(
            &interaction_event,
            &selected_chat,
            "user-b",
        ));
        assert!(!ws_event_visible_to_user(
            &interaction_event,
            &no_visible_chat,
            "user-a",
        ));

        let maximum = vec!["session".to_string(); MAX_CHAT_SESSION_SUBSCRIPTIONS];
        let excessive = vec!["session".to_string(); MAX_CHAT_SESSION_SUBSCRIPTIONS + 1];
        assert!(!chat_session_subscription_limit_exceeded(Some(&maximum)));
        assert!(chat_session_subscription_limit_exceeded(Some(&excessive)));
        assert!(!chat_session_subscription_limit_exceeded(None));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn blocked_websocket_send_returns_context_recovery_descriptor() {
        let root = std::env::temp_dir().join(format!(
            "iowb-server-context-recovery-ws-{}",
            uuid::Uuid::new_v4()
        ));
        let project = root.join("project");
        let config_dir = root.join("config");
        std::fs::create_dir_all(&project).expect("project directory");
        let state = AppState::initialize(AppConfig {
            host: "127.0.0.1".parse().expect("host"),
            port: 0,
            config_dir: config_dir.clone(),
            database_path: config_dir.join("test.db"),
            workspace_root: root.clone(),
            auth_required: false,
            local_token: None,
            otp_secret: None,
            max_sessions: 10,
            max_scan_depth: 2,
            max_file_read_bytes: 1024 * 1024,
        })
        .await
        .expect("state initializes");

        let now = Utc::now();
        let session_id = "session-needs-recovery";
        let failed_message_id = "message-failed";
        let session = SessionSummary {
            id: session_id.to_string(),
            provider: Provider::Codex,
            project_path: project.display().to_string(),
            title: "Recover this chat".to_string(),
            message_count: 1,
            last_activity: now,
            active: false,
            runtime: Some(ChatRuntime::IoGateway),
            ..Default::default()
        };
        state
            .storage
            .upsert_session(&session)
            .expect("persist session");
        state
            .sessions
            .remember_persisted_session(session)
            .await
            .expect("cache session");
        state
            .storage
            .append_message(
                session_id,
                &ChatMessage {
                    id: failed_message_id.to_string(),
                    role: MessageRole::User,
                    content: "continue".to_string(),
                    timestamp: now,
                    metadata: Value::Null,
                },
            )
            .expect("persist failed prompt");
        let mut failed_run = iowb_storage::StoredDurableChatRun::new(
            "run-failed",
            Some("user-1".to_string()),
            session_id,
            Provider::Codex.as_str(),
            "continue",
            project.display().to_string(),
        );
        failed_run.user_message_id = Some(failed_message_id.to_string());
        state
            .storage
            .create_durable_chat_run(&failed_run)
            .expect("persist failed run");
        state
            .storage
            .mark_durable_chat_run_failed(&failed_run.id, "invalid body")
            .expect("mark run failed");

        let (direct_tx, mut direct_rx) = mpsc::channel(4);
        let mut chat_session_subscriptions = None;
        handle_ws_command(
            &state,
            &direct_tx,
            &iowb_protocol::UserProfile {
                id: "user-1".to_string(),
                username: "test-user".to_string(),
                email: None,
                created_at: now,
            },
            None,
            WsClientCommand::StartSession {
                provider: Provider::Codex,
                request_id: None,
                runtime: None,
                project_path: project.display().to_string(),
                prompt: "another message".to_string(),
                session_id: Some(session_id.to_string()),
                model: Some("cod:gpt-5.6-sol".to_string()),
                effort: None,
                effort_override: None,
                mode: None,
                thinking: None,
                fast: None,
            },
            &mut chat_session_subscriptions,
        )
        .await;

        let event = direct_rx.recv().await.expect("recovery event");
        match event {
            WsServerEvent::ChatRecoveryRequired {
                provider,
                session_id: observed_session_id,
                response_id,
                recovery,
            } => {
                assert_eq!(provider, Provider::Codex);
                assert_eq!(observed_session_id, session_id);
                assert_eq!(response_id, None);
                assert_eq!(recovery.state, "required");
                assert_eq!(recovery.failed_message_id, failed_message_id);
            }
            other => panic!("expected chat recovery event, got {other:?}"),
        }
        assert!(
            direct_rx.try_recv().is_err(),
            "generic error must be suppressed"
        );

        drop(state);
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn chat_image_upload_writes_project_file_and_returns_path_only() {
        let root = std::env::temp_dir().join(format!(
            "iowb-server-chat-image-upload-{}",
            uuid::Uuid::new_v4()
        ));
        let project = root.join("project");
        let config_dir = root.join("config");
        std::fs::create_dir_all(&project).expect("project directory");
        let state = AppState::initialize(AppConfig {
            host: "127.0.0.1".parse().expect("host"),
            port: 0,
            config_dir: config_dir.clone(),
            database_path: config_dir.join("test.db"),
            workspace_root: root.clone(),
            auth_required: false,
            local_token: None,
            otp_secret: None,
            max_sessions: 10,
            max_scan_depth: 2,
            max_file_read_bytes: 1024 * 1024,
        })
        .await
        .expect("state initializes");
        state.projects.add_project(&project).expect("add project");
        let project_name = project
            .file_name()
            .and_then(|name| name.to_str())
            .expect("project name")
            .to_string();

        let boundary = "iowb-chat-image-boundary";
        let image_bytes = b"\x89PNG\r\n\x1a\nnot-real-but-path-safe";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"images\"; filename=\"screen.png\"\r\nContent-Type: image/png\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(image_bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("listener address");
        let server_state = state.clone();
        let server =
            tokio::spawn(async move { axum::serve(listener, build_router(server_state)).await });
        let response = reqwest::Client::new()
            .post(format!(
                "http://{address}/api/projects/{project_name}/upload-images"
            ))
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .expect("upload response");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let response_bytes = response.bytes().await.expect("response bytes");
        let payload: Value = serde_json::from_slice(&response_bytes).expect("response json");
        let images = payload
            .get("images")
            .and_then(Value::as_array)
            .expect("images array");
        assert_eq!(images.len(), 1);
        let image = &images[0];
        let returned_path = image
            .get("path")
            .and_then(Value::as_str)
            .expect("returned image path");
        assert!(returned_path.starts_with(".io-workbench/chat-images/chat-image_"));
        assert!(returned_path.ends_with(".png"));
        assert!(!returned_path.starts_with("data:"));
        assert!(image.get("data").is_none());
        assert!(image.get("base64").is_none());
        assert!(!String::from_utf8_lossy(&response_bytes).contains(";base64,"));
        assert_eq!(
            std::fs::read(project.join(returned_path)).expect("saved image"),
            image_bytes
        );

        server.abort();
        let _ = server.await;
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn sidebar_active_sessions_preserve_order_and_deduplicate_by_session_id() {
        let normalized = normalize_sidebar_active_sessions(serde_json::json!([
            {"sessionId": "session-b", "projectPath": "/work/b", "provider": "codex"},
            {"sessionId": "session-a", "projectPath": "/work/a", "provider": "claude"},
            {"sessionId": "session-b", "projectPath": "/other", "provider": "gemini"},
            {"projectPath": "/missing-id"},
            "session-c"
        ]));

        let sessions = normalized.as_array().expect("normalized pinned sessions");
        assert_eq!(sessions.len(), 3);
        assert_eq!(
            sessions
                .iter()
                .filter_map(sidebar_active_session_key)
                .collect::<Vec<_>>(),
            ["session-b", "session-a", "session-c"]
        );
        assert_eq!(
            sessions[0].get("projectPath").and_then(Value::as_str),
            Some("/work/b")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sidebar_active_sessions_treat_user_empty_as_authoritative() {
        let root = std::env::temp_dir().join(format!(
            "iowb-server-sidebar-active-sessions-{}",
            uuid::Uuid::new_v4()
        ));
        let config_dir = root.join("config");
        std::fs::create_dir_all(&config_dir).expect("config directory");
        let state = AppState::initialize(AppConfig {
            host: "127.0.0.1".parse().expect("host"),
            port: 0,
            config_dir: config_dir.clone(),
            database_path: config_dir.join("test.db"),
            workspace_root: root.clone(),
            auth_required: false,
            local_token: None,
            otp_secret: None,
            max_sessions: 10,
            max_scan_depth: 2,
            max_file_read_bytes: 1024 * 1024,
        })
        .await
        .expect("state initializes");
        state
            .storage
            .set_setting(
                SIDEBAR_ACTIVE_SESSIONS_KEY,
                &serde_json::json!([{"sessionId": "legacy-global"}]),
            )
            .expect("global setting");
        state
            .storage
            .set_setting(
                &user_setting_key("mobile-user", SIDEBAR_ACTIVE_SESSIONS_KEY),
                &serde_json::json!([]),
            )
            .expect("user setting");

        let (pinned_sessions, initialized) =
            load_sidebar_active_sessions(&state, "mobile-user").expect("pinned sessions");

        assert!(initialized);
        assert_eq!(pinned_sessions, serde_json::json!([]));

        let _ = std::fs::remove_dir_all(root);
    }
