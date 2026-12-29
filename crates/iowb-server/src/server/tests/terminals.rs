#[tokio::test(flavor = "current_thread")]
async fn terminal_workspace_route_is_not_captured_as_a_process_id() {
    let (root, state) = test_app_state().await;
    let login = state
        .auth
        .register("terminal-route-user", "correct horse battery")
        .expect("register route test user");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let address = listener.local_addr().expect("listener address");
    let server_state = state.clone();
    let server =
        tokio::spawn(async move { axum::serve(listener, build_router(server_state)).await });
    let client = reqwest::Client::new();

    let workspace_response = client
        .get(format!("http://{address}/api/terminal/workspace"))
        .bearer_auth(&login.token)
        .send()
        .await
        .expect("workspace response");
    assert_eq!(workspace_response.status(), reqwest::StatusCode::OK);
    let workspace = workspace_response
        .json::<iowb_protocol::TerminalWorkspaceResponse>()
        .await
        .expect("workspace JSON");
    assert_eq!(workspace.revision, 0);
    assert!(workspace.tabs.is_empty());

    let missing_process_response = client
        .get(format!(
            "http://{address}/api/terminal/missing-process-control"
        ))
        .bearer_auth(&login.token)
        .send()
        .await
        .expect("process snapshot response");
    assert_eq!(
        missing_process_response.status(),
        reqwest::StatusCode::NOT_FOUND
    );
    let error = missing_process_response
        .json::<serde_json::Value>()
        .await
        .expect("process error JSON");
    assert_eq!(error["error"], "process not found");

    server.abort();
    let _ = server.await;
    drop(state);
    std::fs::remove_dir_all(root).expect("cleanup route test state");
}
