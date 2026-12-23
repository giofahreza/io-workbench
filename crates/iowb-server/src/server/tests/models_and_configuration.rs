    #[test]
    fn bounds_pathological_history_for_clients_and_prioritizes_newest_messages() {
        let now = Utc::now();
        let messages = vec![
            ChatMessage {
                id: "older-tool".to_string(),
                role: MessageRole::Tool,
                content: format!("<style>bad</style>\0{}", "a".repeat(900_000)),
                timestamp: now,
                metadata: serde_json::json!({"huge": "m".repeat(100_000)}),
            },
            ChatMessage {
                id: "latest-assistant".to_string(),
                role: MessageRole::Assistant,
                content: format!("{}FINAL-TAIL", "b".repeat(600_000)),
                timestamp: now,
                metadata: Value::Null,
            },
        ];

        let bounded = bound_session_messages_for_response(messages);
        assert_eq!(bounded.len(), 2);
        assert!(
            bounded
                .iter()
                .map(|message| message.content.len())
                .sum::<usize>()
                <= SESSION_RESPONSE_MAX_CONTENT_BYTES
        );
        assert!(bounded[0].content.len() <= SESSION_RESPONSE_TOOL_MAX_BYTES);
        assert!(bounded[1].content.len() <= SESSION_RESPONSE_ASSISTANT_MAX_BYTES);
        assert!(bounded[1].content.contains("FINAL-TAIL"));
        assert!(!bounded[0].content.contains('\0'));
        assert!(bounded.iter().all(|message| {
            message
                .content
                .lines()
                .all(|line| line.chars().count() <= SESSION_RESPONSE_MAX_LINE_CHARS + 80)
        }));
        assert_eq!(
            bounded[0]
                .metadata
                .get("contentTruncated")
                .and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            bounded[0]
                .metadata
                .get("metadataTruncated")
                .and_then(Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn io_gateway_config_uses_provider_specific_endpoint_without_env_key() {
        let mut config = serde_json::json!({
            "mode": "anthropic",
            "gatewayUrl": "https://gateway.example.com",
            "apiKeyEnv": "ANTHROPIC_API_KEY",
            "maxTokens": 1234,
        });

        apply_io_gateway_config(&mut config, Provider::Claude);

        assert_eq!(config.get("mode").and_then(Value::as_str), Some("aiproxy"));
        assert_eq!(
            config.get("baseUrl").and_then(Value::as_str),
            Some("https://gateway.example.com/claude")
        );
        assert!(config.get("apiKeyEnv").is_none());
        assert_eq!(config.get("maxTokens").and_then(Value::as_u64), Some(1234));
        apply_io_gateway_config(&mut config, Provider::Codex);
        assert_eq!(
            config.get("baseUrl").and_then(Value::as_str),
            Some("https://gateway.example.com/codex")
        );
    }

    #[test]
    fn io_gateway_config_does_not_duplicate_endpoint_inclusive_urls() {
        let mut codex = serde_json::json!({
            "gatewayUrl": "https://ai.qif.us/codex/",
        });
        apply_io_gateway_config(&mut codex, Provider::Codex);
        assert_eq!(
            codex.get("baseUrl").and_then(Value::as_str),
            Some("https://ai.qif.us/codex")
        );

        let mut claude = serde_json::json!({
            "gatewayUrl": "https://ai.qif.us/claude",
        });
        apply_io_gateway_config(&mut claude, Provider::Claude);
        assert_eq!(
            claude.get("baseUrl").and_then(Value::as_str),
            Some("https://ai.qif.us/claude")
        );

        let mut legacy_base = serde_json::json!({
            "baseUrl": "https://gateway.example.com/api/codex/",
        });
        apply_io_gateway_config(&mut legacy_base, Provider::Codex);
        assert_eq!(
            legacy_base.get("baseUrl").and_then(Value::as_str),
            Some("https://gateway.example.com/api/codex")
        );
    }

    #[test]
    fn io_gateway_config_preserves_custom_and_absolute_endpoint_overrides() {
        let mut relative = serde_json::json!({
            "gatewayUrl": "https://gateway.example.com/root",
            "codexEndpoint": "api/codex",
        });
        apply_io_gateway_config(&mut relative, Provider::Codex);
        assert_eq!(
            relative.get("baseUrl").and_then(Value::as_str),
            Some("https://gateway.example.com/root/api/codex")
        );

        let mut absolute = serde_json::json!({
            "gatewayUrl": "https://gateway.example.com/root",
            "codexEndpoint": "https://codex.example.com/custom/",
        });
        apply_io_gateway_config(&mut absolute, Provider::Codex);
        assert_eq!(
            absolute.get("baseUrl").and_then(Value::as_str),
            Some("https://codex.example.com/custom")
        );

        assert_eq!(
            join_io_gateway_endpoint_url("https://gateway.example.com/mycodex", "codex"),
            "https://gateway.example.com/mycodex/codex"
        );
    }

    #[test]
    fn io_gateway_runtime_does_not_fall_back_to_environment_credentials() {
        let config = serde_json::json!({
            "mode": "aiproxy",
            "baseUrl": "https://gateway.example.com/claude",
            "apiKeyEnv": "PATH",
        });

        assert_eq!(direct_ai_endpoint_config(&config), None);
    }

    #[test]
    fn parses_supported_chat_runtime_values() {
        assert_eq!(
            parse_chat_runtime("native_cli"),
            Some(ChatRuntime::NativeCli)
        );
        assert_eq!(
            parse_chat_runtime("io_gateway"),
            Some(ChatRuntime::IoGateway)
        );
        assert_eq!(parse_chat_runtime("invalid"), None);
    }

    #[test]
    fn claude_fallback_models_include_local_cli_aliases() {
        let models = fallback_models(Provider::Claude);

        for alias in ["sonnet", "opus", "haiku", "fable"] {
            assert!(
                models.iter().any(|model| model == alias),
                "models: {models:?}"
            );
        }
    }

    #[test]
    fn detects_file_backed_claude_settings_auth_without_returning_the_secret() {
        let root = std::env::temp_dir().join(format!(
            "iowb-claude-settings-auth-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).expect("temporary directory");
        let settings = root.join("settings.json");

        std::fs::write(
            &settings,
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://api.example.test","ANTHROPIC_AUTH_TOKEN":"test-only-token"}}"#,
        )
        .expect("settings");
        assert!(claude_settings_has_auth_token(&settings));
        assert_eq!(
            auth_method(Provider::Claude, Some("Configured in Claude settings")),
            Some("settings_file")
        );

        std::fs::write(
            &settings,
            r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"   "}}"#,
        )
        .expect("empty token settings");
        assert!(!claude_settings_has_auth_token(&settings));

        std::fs::write(&settings, r#"{"env":{"ANTHROPIC_BASE_URL":"https://api.example.test"}}"#)
            .expect("settings without auth");
        assert!(!claude_settings_has_auth_token(&settings));

        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn recognizes_anthropic_auth_token_as_a_claude_environment_credential() {
        assert_eq!(
            first_present_auth_key(CLAUDE_AUTH_ENV_KEYS, |key| key == "ANTHROPIC_AUTH_TOKEN"),
            Some("ANTHROPIC_AUTH_TOKEN")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn io_gateway_chat_models_returns_empty_success_when_catalog_unavailable() {
        let root =
            std::env::temp_dir().join(format!("iowb-server-chat-models-{}", uuid::Uuid::new_v4()));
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
        let user_id = "model-test-user";
        state
            .storage
            .set_setting(
                &user_setting_key(user_id, "direct-ai"),
                &serde_json::json!({
                    "chatRuntime": "io_gateway",
                    "mode": "aiproxy",
                    "gatewayUrl": "http://127.0.0.1:1",
                    "gatewayApiKey": "test-key",
                }),
            )
            .expect("setting");

        let body = chat_route_catalog_with_status(
            &state, user_id, Provider::Codex, ChatRuntime::IoGateway,
            serde_json::json!({"installed": true, "nativeReady": false}),
        ).await;

        assert_eq!(body.get("success").and_then(Value::as_bool), Some(true));
        assert_eq!(
            body.get("gatewayAvailable").and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(
            body.get("models").and_then(Value::as_array).map(Vec::len),
            Some(0)
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn io_gateway_codex_chat_models_preserve_slug_ids_and_prefixed_aliases() {
        async fn models(headers: HeaderMap) -> impl IntoResponse {
            let bearer = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok());
            let api_key = headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok());
            if bearer != Some("Bearer stored-key") || api_key != Some("stored-key") {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            Json(serde_json::json!({
                "models": [
                    {"slug": "gpt-5.6-sol", "display_name": "GPT-5.6-Sol"},
                    {"slug": "cod:gpt-5.6-sol", "display_name": "GPT-5.6-Sol (alias)"},
                    {
                        "slug": "gpt-5.6-sol-wm",
                        "display_name": "GPT-5.6-Sol-WM",
                        "visibility": "hide"
                    }
                ]
            }))
            .into_response()
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/codex/models", get(models))).await
        });

        let root = std::env::temp_dir().join(format!(
            "iowb-server-codex-chat-models-{}",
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
        let user_id = "codex-model-test-user";
        state
            .storage
            .set_setting(
                &user_setting_key(user_id, "direct-ai"),
                &serde_json::json!({
                    "chatRuntime": "io_gateway",
                    "mode": "aiproxy",
                    "gatewayUrl": format!("http://{address}"),
                    "gatewayApiKey": "stored-key",
                }),
            )
            .expect("setting");

        let body = chat_route_catalog_with_status(
            &state, user_id, Provider::Codex, ChatRuntime::IoGateway,
            serde_json::json!({"installed": true, "nativeReady": false}),
        ).await;

        let model_values: Vec<_> = body
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|model| {
                Some((model.get("value")?.as_str()?, model.get("label")?.as_str()?))
            })
            .collect();
        assert_eq!(
            model_values,
            [
                ("gpt-5.6-sol", "gpt-5.6-sol"),
                ("cod:gpt-5.6-sol", "cod:gpt-5.6-sol"),
            ],
            "gateway model ids must remain byte-for-byte visible and selectable"
        );
        assert_eq!(
            body.get("gatewayAvailable").and_then(Value::as_bool),
            Some(true)
        );

        server.abort();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_chat_models_merge_local_and_gateway_models() {
        let mut models = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let base_models = vec![
            "gpt-5".to_string(),
            "gpt-5.4".to_string(),
            "cod:gpt-5.5".to_string(),
            "min:MiniMax-M3".to_string(),
            "gpt-5-codex".to_string(),
        ];

        push_codex_chat_models(&mut models, &mut seen, base_models);
        for model in ["cod:gpt-5.5", "min:MiniMax-M3", "unknown:model"] {
            if is_io_gateway_model(model) {
                push_chat_model(&mut models, &mut seen, model);
            }
        }

        assert_eq!(
            models,
            vec![
                "gpt-5".to_string(),
                "gpt-5.4".to_string(),
                "cod:gpt-5.5".to_string(),
                "min:MiniMax-M3".to_string(),
            ]
        );
    }

    #[test]
    fn io_gateway_config_replaces_legacy_env_reference() {
        let mut config = serde_json::json!({
            "mode": "aiproxy",
            "baseUrl": "http://127.0.0.1:8319/claude",
            "apiKeyEnv": "WRONG_KEY",
        });

        apply_io_gateway_config(&mut config, Provider::Claude);

        assert_eq!(
            config.get("baseUrl").and_then(Value::as_str),
            Some("http://127.0.0.1:8319/claude")
        );
        assert!(config.get("apiKeyEnv").is_none());
    }

    #[test]
    fn forced_io_gateway_config_uses_stored_gateway_url() {
        let mut config = serde_json::json!({
            "mode": "aiproxy",
            "gatewayUrl": "https://gateway.example.com/root/",
            "gatewayApiKey": "stored-key",
        });

        apply_io_gateway_config(&mut config, Provider::Claude);

        assert_eq!(
            config.get("baseUrl").and_then(Value::as_str),
            Some("https://gateway.example.com/root/claude")
        );
        assert_eq!(
            direct_ai_endpoint_config(&config),
            Some((
                "https://gateway.example.com/root/claude".to_string(),
                "stored-key".to_string(),
            ))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn io_gateway_model_discovery_requests_compact_codex_catalog_and_preserves_ids() {
        async fn models(
            axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
            headers: HeaderMap,
        ) -> impl IntoResponse {
            assert_eq!(uri.query(), Some("view=discovery"));
            assert_eq!(headers[header::AUTHORIZATION], "Bearer stored-key");
            assert_eq!(headers["x-api-key"], "stored-key");
            Json(serde_json::json!({"models": [
                {"slug": "gpt-test", "display_name": "Test"},
                {"id": "cod:gpt-test", "slug": "cod:gpt-test", "display_name": "Test alias"},
                {"slug": "ctm:custom-test", "display_name": "Custom"},
                {"slug": "cod:hidden", "visibility": "HIDE"}
            ]}))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route("/root/codex/models", get(models)),
            )
            .await
        });
        let result = fetch_direct_ai_models(&serde_json::json!({
            "mode": "aiproxy",
            "baseUrl": format!("http://{address}/root/codex"),
            "gatewayApiKey": "stored-key",
        }))
        .await
        .unwrap();
        assert_eq!(
            result,
            vec![
                serde_json::json!({"value":"gpt-test", "label":"Test"}),
                serde_json::json!({"value":"cod:gpt-test", "label":"Test alias"}),
                serde_json::json!({"value":"ctm:custom-test", "label":"Custom"}),
            ]
        );
        server.abort();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn direct_provider_codex_catalog_does_not_request_gateway_discovery_view() {
        async fn models(
            axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
        ) -> impl IntoResponse {
            assert!(uri.query().is_none());
            Json(serde_json::json!({"models": [{"slug":"direct-test"}]}))
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/codex/models", get(models))).await
        });
        let result = fetch_direct_ai_models(&serde_json::json!({
            "mode": "direct",
            "baseUrl": format!("http://{address}/codex"),
            "gatewayApiKey": "stored-key",
        }))
        .await
        .unwrap();
        assert_eq!(
            result,
            vec![serde_json::json!({"value":"direct-test", "label":"direct-test"})]
        );
        server.abort();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn io_gateway_model_catalog_uses_stored_key_and_keeps_full_list() {
        async fn models(headers: HeaderMap) -> impl IntoResponse {
            let bearer = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok());
            let api_key = headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok());
            if bearer != Some("Bearer stored-key") || api_key != Some("stored-key") {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            Json(serde_json::json!({
                "data": [
                    {"id": "gpt-5.4"},
                    {"id": "claude-sonnet-4-5"},
                    {"id": "minimax-m3"}
                ]
            }))
            .into_response()
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/claude/models", get(models))).await
        });
        let config = serde_json::json!({
            "mode": "aiproxy",
            "baseUrl": format!("http://{address}/claude"),
            "gatewayApiKey": "stored-key",
        });

        let models = fetch_direct_ai_models(&config).await.expect("models");
        let values: Vec<_> = models
            .iter()
            .filter_map(|model| model.get("value").and_then(Value::as_str))
            .collect();
        assert_eq!(values, ["gpt-5.4", "claude-sonnet-4-5", "minimax-m3"]);

        server.abort();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn codex_context_limit_setting_defaults_on_and_persists_per_user() {
        let root =
            std::env::temp_dir().join(format!("iowb-context-limit-{}", uuid::Uuid::new_v4()));
        let config_dir = root.join("config");
        let state = AppState::initialize(AppConfig {
            host: "127.0.0.1".parse().unwrap(),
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
        .unwrap();
        let user = iowb_protocol::UserProfile {
            id: "context-limit-user".to_string(),
            username: "context-limit-user".to_string(),
            email: None,
            created_at: chrono::Utc::now(),
        };
        let defaults = io_gateway_settings_status(&state, &user.id).unwrap();
        assert_eq!(defaults["config"]["codexContextLimitEnabled"], true);
        assert_eq!(defaults["effective"]["codexContextLimitEnabled"], true);

        for (config, expected) in [
            (
                serde_json::json!({"mode": "off", "codexContextLimitEnabled": false}),
                false,
            ),
            // An old client saving other settings must retain the disabled guard.
            (
                serde_json::json!({"mode": "off", "model": "gpt-test"}),
                false,
            ),
            (
                serde_json::json!({"mode": "off", "codexContextLimitEnabled": true}),
                true,
            ),
        ] {
            let Json(saved) = set_direct_ai(
                State(state.clone()),
                Extension(AuthenticatedUser(user.clone())),
                Json(config),
            )
            .await
            .unwrap();
            assert_eq!(saved["config"]["codexContextLimitEnabled"], expected);
            let stored = state
                .storage
                .get_setting(&user_setting_key(&user.id, "direct-ai"))
                .unwrap()
                .unwrap();
            assert_eq!(stored["codexContextLimitEnabled"], expected);
            let status = io_gateway_settings_status(&state, &user.id).unwrap();
            assert_eq!(status["config"]["codexContextLimitEnabled"], expected);
            assert_eq!(status["effective"]["codexContextLimitEnabled"], expected);
            assert_eq!(
                io_gateway_settings_status(&state, "other-user").unwrap()["effective"]["codexContextLimitEnabled"],
                true
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_context_limit_setting_requires_a_boolean() {
        for invalid in [
            Value::Null,
            serde_json::json!("false"),
            serde_json::json!(0),
        ] {
            let error = validate_direct_ai_config(&serde_json::json!({
                "codexContextLimitEnabled": invalid,
            }))
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);
        }
        assert!(validate_direct_ai_config(&serde_json::json!({})).is_ok());
        assert_eq!(
            public_direct_ai_config(&serde_json::json!({}))["codexContextLimitEnabled"],
            true
        );
    }

    #[test]
    fn codex_profile_overview_returns_only_valid_file_names() {
        let root = std::env::temp_dir().join(format!("iowb-codex-profiles-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create Codex home");
        std::fs::write(
            root.join("work.config.toml"),
            "model = 'private-model'\napi_key = 'private-key'\n",
        )
        .expect("write profile fixture");
        std::fs::write(root.join("local_2.config.toml"), "model = 'other'\n")
            .expect("write second profile");
        std::fs::write(root.join("invalid name.config.toml"), "model = 'ignored'\n")
            .expect("write invalid name fixture");
        std::fs::write(root.join("not-a-profile.toml"), "model = 'ignored'\n")
            .expect("write unrelated fixture");

        let overview = codex_profile_overview_at(Some(&root));
        assert_eq!(overview["baseConfig"], true);
        assert_eq!(overview["profiles"], serde_json::json!(["local_2", "work"]));
        let encoded = overview.to_string();
        assert!(!encoded.contains("private-model"));
        assert!(!encoded.contains("private-key"));

        std::fs::remove_dir_all(root).expect("remove Codex home");
    }

    #[test]
    fn native_codex_profile_settings_validate_and_preserve_permission_mode() {
        let root = std::env::temp_dir().join(format!("iowb-codex-profile-save-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create Codex home");
        std::fs::write(root.join("work.config.toml"), "model = 'gpt-test'\n")
            .expect("write profile fixture");
        let current = serde_json::json!({
            "permissionMode": "read-only",
            "existingPreference": true,
        });
        let saved = codex_agent_settings_for_save(
            serde_json::json!({"nativeCliProfile": " work "}),
            current.clone(),
            Some(&root),
        )
        .expect("save selected profile");
        assert_eq!(saved["nativeCliProfile"], "work");
        assert_eq!(saved["permissionMode"], "read-only");
        assert_eq!(saved["existingPreference"], true);

        let cleared = codex_agent_settings_for_save(
            serde_json::json!({"nativeCliProfile": null}),
            saved,
            Some(&root),
        )
        .expect("clear selected profile");
        assert!(cleared["nativeCliProfile"].is_null());
        assert_eq!(cleared["permissionMode"], "read-only");

        for invalid in [
            serde_json::json!({"nativeCliProfile": "missing"}),
            serde_json::json!({"nativeCliProfile": "../work"}),
            serde_json::json!({"nativeCliProfile": 3}),
        ] {
            assert_eq!(
                codex_agent_settings_for_save(invalid, current.clone(), Some(&root))
                    .unwrap_err()
                    .status,
                StatusCode::BAD_REQUEST,
            );
        }

        std::fs::remove_dir_all(root).expect("remove Codex home");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn codex_profile_settings_are_saved_per_authenticated_user() {
        let (root, state) = test_app_state().await;
        let user = iowb_protocol::UserProfile {
            id: "profile-settings-user".to_string(),
            username: "profile-settings-user".to_string(),
            email: None,
            created_at: chrono::Utc::now(),
        };
        state
            .storage
            .set_setting(
                &user_setting_key(&user.id, "codex-settings"),
                &serde_json::json!({"permissionMode": "accept-edits", "nativeCliProfile": "old"}),
            )
            .unwrap();
        let Json(response) = set_agent_preferences(
            State(state.clone()),
            Extension(AuthenticatedUser(user.clone())),
            AxumPath("codex".to_string()),
            Json(serde_json::json!({"nativeCliProfile": null})),
        )
        .await
        .expect("clear Native CLI profile");
        assert_eq!(response["settings"]["permissionMode"], "accept-edits");
        assert!(response["settings"]["nativeCliProfile"].is_null());
        assert_eq!(
            state
                .storage
                .get_setting(&user_setting_key(&user.id, "codex-settings"))
                .unwrap()
                .unwrap()["nativeCliProfile"],
            Value::Null
        );
        assert_eq!(
            state
                .storage
                .get_setting(&user_setting_key("other-profile-user", "codex-settings"))
                .unwrap(),
            None
        );
        std::fs::remove_dir_all(root).expect("remove server fixture");
    }

    #[test]
    fn public_direct_ai_config_redacts_stored_secrets() {
        let config = serde_json::json!({
            "mode": "aiproxy",
            "gatewayUrl": "https://gateway.example.com",
            "gatewayApiKey": "private-key",
            "gatewayOtpSecret": "PRIVATEOTP",
        });

        let public = public_direct_ai_config(&config);

        assert!(public.get("gatewayApiKey").is_none());
        assert!(public.get("gatewayOtpSecret").is_none());
        assert_eq!(
            public
                .get("gatewayApiKeyConfigured")
                .and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            public.get("gatewayOtpConfigured").and_then(Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn direct_ai_secret_reveal_is_explicit_and_scoped() {
        let resolved = serde_json::json!({
            "gatewayApiKey": "private-key",
            "gatewayOtpSecret": "PRIVATEOTP",
        });
        let mut status = serde_json::json!({"success": true});

        assert!(status.get("secrets").is_none());
        add_direct_ai_secrets(&mut status, &resolved);

        assert_eq!(
            status
                .get("secrets")
                .and_then(|secrets| secrets.get("gatewayApiKey"))
                .and_then(Value::as_str),
            Some("private-key")
        );
        assert_eq!(
            status
                .get("secrets")
                .and_then(|secrets| secrets.get("gatewayOtpSecret"))
                .and_then(Value::as_str),
            Some("PRIVATEOTP")
        );
    }

    #[test]
    fn direct_ai_updates_preserve_omitted_stored_secrets() {
        let stored = serde_json::json!({
            "gatewayApiKey": "private-key",
            "gatewayOtpSecret": "PRIVATEOTP",
        });
        let mut update = serde_json::json!({
            "mode": "aiproxy",
            "gatewayUrl": "https://new-gateway.example.com",
        });

        preserve_direct_ai_settings(&stored, &mut update);

        assert_eq!(
            update.get("gatewayApiKey").and_then(Value::as_str),
            Some("private-key")
        );
        assert_eq!(
            update.get("gatewayOtpSecret").and_then(Value::as_str),
            Some("PRIVATEOTP")
        );
    }

    #[test]
    fn parses_total_claude_usage_without_double_counting_stream_updates() {
        let content = r#"
{"type":"assistant","message":{"id":"msg-1","usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0}}}
{"type":"assistant","message":{"id":"msg-1","usage":{"input_tokens":10,"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"output_tokens":40}}}
{"type":"assistant","message":{"id":"msg-2","usage":{"input_tokens":1,"cache_creation_input_tokens":2,"cache_read_input_tokens":3,"output_tokens":4}}}
"#;

        let usage = parse_claude_usage(content);
        assert_eq!(usage.used, 110);
        assert_eq!(usage.input, 11);
        assert_eq!(usage.output, 44);
        assert_eq!(usage.cache_creation, 22);
        assert_eq!(usage.cache_read, 33);
    }

    #[test]
    fn ac_025_claude_config_directory_prefers_configured_history_root() {
        let configured = std::path::PathBuf::from("/tmp/claude-custom-config");
        let cli_home = std::path::PathBuf::from("/tmp/iowb-cli-home");
        let home = std::path::PathBuf::from("/tmp/user-home");

        assert_eq!(
            Some(configured.clone()),
            resolve_claude_config_directory(
                Some(configured.clone()),
                Some(cli_home.clone()),
                Some(home.clone()),
            ),
        );
        assert_eq!(
            Some(cli_home.join(".claude")),
            resolve_claude_config_directory(None, Some(cli_home), Some(home.clone())),
        );
        assert_eq!(
            Some(home.join(".claude")),
            resolve_claude_config_directory(None, None, Some(home)),
        );
    }

    #[tokio::test]
    async fn ac_025_claude_token_usage_reads_custom_config_history_directory() {
        let root = std::env::temp_dir().join(format!("iowb-claude-usage-{}", uuid::Uuid::new_v4()));
        let project_path = "/synthetic/configured-project";
        let session_id = "ac025-claude-session";
        let session_file = claude_session_file(&root, project_path, session_id);
        std::fs::create_dir_all(session_file.parent().expect("Claude project directory"))
            .expect("create Claude project directory");
        std::fs::write(
            &session_file,
            r#"{"type":"assistant","message":{"id":"msg-custom","usage":{"input_tokens":11,"output_tokens":7}}}"#,
        )
        .expect("write Claude session fixture");

        let snapshot = claude_token_usage_from_config_dir(&root, project_path, session_id)
            .await
            .expect("read usage from configured Claude directory");
        assert_eq!(18, snapshot.usage.used);
        assert_eq!(11, snapshot.usage.input);
        assert_eq!(7, snapshot.usage.output);

        std::fs::remove_dir_all(root).expect("remove Claude usage fixture");
    }

    #[test]
    fn parses_latest_codex_usage() {
        let content = r#"
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"cached_input_tokens":4,"cache_write_input_tokens":2,"output_tokens":2,"total_tokens":12},"model_context_window":1000}}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":30,"cached_input_tokens":12,"cache_write_input_tokens":3,"output_tokens":12,"total_tokens":42},"model_context_window":2000}}}
"#;

        let snapshot = parse_codex_usage(content);
        assert_eq!(snapshot.usage.used, 42);
        assert_eq!(snapshot.usage.input, 30);
        assert_eq!(snapshot.usage.output, 12);
        assert_eq!(snapshot.usage.cache_creation, 3);
        assert_eq!(snapshot.usage.cache_read, 12);
        assert_eq!(snapshot.total, 2000);
    }

    #[test]
    fn bounded_codex_tail_keeps_complete_recent_token_record() {
        let root =
            std::env::temp_dir().join(format!("iowb-codex-token-tail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("temporary directory");
        let path = root.join("rollout.jsonl");
        let token_line = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":30,"output_tokens":12,"total_tokens":42},"model_context_window":2000}}}"#;
        std::fs::write(
            &path,
            format!("{}\n{token_line}\n{{}}\n", "x".repeat(32 * 1024)),
        )
        .expect("rollout");

        let tail = read_file_tail(&path, token_line.len() as u64 + 128).expect("tail");
        assert!(tail.len() < 1024);
        let snapshot = parse_codex_usage(&tail);
        assert_eq!(snapshot.usage.used, 42);
        assert_eq!(snapshot.total, 2000);

        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn sanitizes_repository_names() {
        assert_eq!(
            repository_name("https://github.com/example/io-workbench.git"),
            "io-workbench"
        );
        assert_eq!(repository_name("git@github.com:example/repo.git"), "repo");
        assert_eq!(
            repository_name("https://example.com/a bad repo.git"),
            "abadrepo"
        );
        assert_eq!(
            repository_name_from_remote("git@github.com:example/mobile-app.git").as_deref(),
            Some("mobile-app")
        );
    }

    #[test]
    fn normalizes_project_watch_paths_and_ignores_git_metadata() {
        let root = "/tmp/project";
        assert_eq!(
            project_relative_watch_path(root, Path::new("/tmp/project/src/main.rs")).as_deref(),
            Some("src/main.rs"),
        );
        assert_eq!(
            project_relative_watch_path(root, Path::new("/tmp/project")).as_deref(),
            Some("."),
        );
        assert_eq!(
            project_relative_watch_path(root, Path::new("/tmp/project/.git/index")),
            None,
        );
        assert_eq!(
            project_relative_watch_path(root, Path::new("/tmp/another/file.txt")),
            None,
        );
    }

    #[test]
    fn project_watcher_bounds_home_and_generated_directories() {
        let home = Path::new("/home/tester");
        assert!(project_watch_is_broad_root(home, home, Some(home)));
        assert!(project_watch_is_broad_root(
            Path::new("/home"),
            home,
            Some(home),
        ));
        assert!(!project_watch_is_broad_root(
            Path::new("/home/tester/project"),
            home,
            Some(home),
        ));
        assert!(project_relative_path_is_excluded(
            Path::new("/work/project"),
            Path::new("/work/project/target/debug/build"),
        ));
        assert!(project_relative_path_is_excluded(
            Path::new("/work/project"),
            Path::new("/work/project/web/node_modules/package"),
        ));
        assert!(!project_relative_path_is_excluded(
            Path::new("/work/project"),
            Path::new("/work/project/src/features"),
        ));
    }
