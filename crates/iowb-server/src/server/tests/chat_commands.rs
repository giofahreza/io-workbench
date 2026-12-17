#[test]
fn chat_command_query_decodes_optional_context_and_refresh() {
    let uri: Uri = "/api/chat/commands?provider=claude&projectPath=%2Ftmp%2Fproject&refresh=true"
        .parse()
        .unwrap();
    let Query(query) = Query::<ChatCommandsQuery>::try_from_uri(&uri).unwrap();
    assert_eq!(query.context.provider, Provider::Claude);
    assert_eq!(query.context.project_path, "/tmp/project");
    assert!(query.refresh);
    assert!(query.context.session_id.is_none());
}

#[tokio::test]
async fn chat_command_api_discovers_and_validates_without_creating_sessions() {
    let (root, state) = test_app_state().await;
    let commands = root.join(".claude/commands");
    std::fs::create_dir_all(&commands).unwrap();
    std::fs::write(
        commands.join("inspect-fixture.md"),
        "---\ndescription: Inspect fixture\n---\n$ARGUMENTS",
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = build_router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let client = reqwest::Client::new();
    let url = format!("http://{address}/api/chat/commands");
    let response = client
        .get(&url)
        .query(&[
            ("provider", "claude"),
            ("projectPath", root.to_str().unwrap()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let catalog: iowb_protocol::ChatCommandCatalog = response.json().await.unwrap();
    assert!(
        catalog
            .commands
            .iter()
            .any(|command| command.name == "inspect-fixture")
    );
    for (prompt, expected) in [
        ("/help", StatusCode::OK),
        ("/model extra", StatusCode::BAD_REQUEST),
        ("/compact", StatusCode::CONFLICT),
    ] {
        let response = client
            .post(format!("{url}/prepare"))
            .json(&serde_json::json!({"provider":"claude", "projectPath":root, "prompt":prompt}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{prompt}");
    }
    // A fresh chat has no provider-reported command list, so unknown names
    // are forwarded to the CLI and `/mcp` explains that status is not known yet.
    for (prompt, action, message) in [
        ("/unknown-fixture-command", "prompt", None),
        (
            "/mcp",
            "mcp",
            Some("MCP status is reported after the first message in this chat."),
        ),
    ] {
        let prepared: serde_json::Value = client
            .post(format!("{url}/prepare"))
            .json(&serde_json::json!({"provider":"claude", "projectPath":root, "prompt":prompt}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(prepared["action"], action, "{prompt}");
        assert_eq!(prepared["message"].as_str(), message, "{prompt}");
    }
    assert!(state.storage.list_sessions().unwrap().is_empty());
    server.abort();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn chat_goal_api_requires_a_codex_native_goal_command() {
    let (root, state) = test_app_state().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = build_router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let response = reqwest::Client::new()
        .post(format!("http://{address}/api/chat/commands/goal"))
        .json(&serde_json::json!({
            "provider": "claude",
            "projectPath": root.display().to_string(),
            "prompt": "/goal build a feature",
            "commandId": "claude:goal"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(state.storage.list_sessions().unwrap().is_empty());
    server.abort();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn ac_015_codex_goal_catalog_allows_io_gateway_sessions() {
    let (root, state) = test_app_state().await;
    let project = root.join("gateway-project");
    std::fs::create_dir_all(&project).unwrap();
    state
        .storage
        .set_setting(
            &user_setting_key("local", "direct-ai"),
            &serde_json::json!({
                "mode": "aiproxy",
                "gatewayUrl": "http://127.0.0.1:1/codex",
                "gatewayApiKey": "fixture-gateway-secret",
                "chatRuntime": "io_gateway"
            }),
        )
        .unwrap();
    let session = state
        .sessions
        .create_or_update(
            iowb_protocol::Provider::Codex,
            project.display().to_string(),
            None,
            false,
            Some("cod:gpt-5.3-codex".into()),
            Some(iowb_protocol::ChatRuntime::IoGateway),
            Some("high".into()),
            Some("accept-edits".into()),
            Some(false),
            Some(true),
        )
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = build_router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let client = reqwest::Client::new();
    let url = format!("http://{address}/api/chat/commands");
    let catalog: iowb_protocol::ChatCommandCatalog = client
        .get(&url)
        .query(&[
            ("provider", "codex"),
            ("projectPath", project.to_str().unwrap()),
            ("sessionId", session.id.as_str()),
        ])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let goal = catalog
        .commands
        .iter()
        .find(|command| command.name == "goal")
        .expect("Codex goal command remains discoverable");
    assert!(goal.available);
    assert_eq!(goal.reason, None);
    assert!(
        !serde_json::to_string(&catalog)
            .unwrap()
            .contains("fixture-gateway-secret")
    );

    let response = client
        .post(format!("{url}/prepare"))
        .json(&serde_json::json!({
            "provider": "codex",
            "projectPath": project,
            "sessionId": session.id,
            "prompt": "/goal",
            "commandId": "codex:goal"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let prepared: serde_json::Value = response.json().await.unwrap();
    assert_eq!(prepared["action"], "goal");

    state
        .storage
        .set_setting(
            &user_setting_key("local", "direct-ai"),
            &serde_json::json!({ "mode": "off", "chatRuntime": "io_gateway" }),
        )
        .unwrap();
    let unconfigured: iowb_protocol::ChatCommandCatalog = client
        .get(&url)
        .query(&[
            ("provider", "codex"),
            ("projectPath", project.to_str().unwrap()),
            ("sessionId", session.id.as_str()),
            ("refresh", "true"),
        ])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let unavailable_goal = unconfigured
        .commands
        .iter()
        .find(|command| command.id == "codex:goal")
        .unwrap();
    assert!(!unavailable_goal.available);
    assert_eq!(
        unavailable_goal.reason.as_deref(),
        Some("Configure IO Gateway URL and credentials to use Codex /goal on this route.")
    );

    let response = client
        .post(format!("{url}/prepare"))
        .json(&serde_json::json!({
            "provider": "codex",
            "projectPath": project,
            "sessionId": session.id,
            "prompt": "/goal",
            "commandId": "codex:goal"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let error = response.text().await.unwrap();
    assert!(error.contains("Configure IO Gateway URL and credentials"));

    let response = client
        .post(format!("{url}/goal"))
        .json(&serde_json::json!({
            "provider": "codex",
            "projectPath": project,
            "sessionId": session.id,
            "prompt": "/goal write 1-50",
            "commandId": "codex:goal"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error = response.text().await.unwrap();
    assert!(error.contains("IO Gateway is not configured for Codex app-server use"));

    server.abort();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
