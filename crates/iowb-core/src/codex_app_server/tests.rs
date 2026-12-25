use super::*;

#[derive(Clone)]
struct CapturedSubscriber(Arc<std::sync::Mutex<Vec<String>>>);

#[derive(Default)]
struct CapturedFields(Vec<String>);

impl tracing::field::Visit for CapturedFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push(format!("{}={value:?}", field.name()));
    }
}

impl tracing::Subscriber for CapturedSubscriber {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = CapturedFields::default();
        event.record(&mut fields);
        self.0
            .lock()
            .expect("captured events lock")
            .extend(fields.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test(flavor = "current_thread")]
async fn captured_stderr_diagnostics_omit_provider_supplied_contents() {
    let stderr = "authorization=secret-token\nuser answer: private text";
    let summary = captured_stderr_summary(stderr);
    assert_eq!(
        summary,
        format!("{} bytes omitted for privacy", stderr.len())
    );

    let output = Arc::new(std::sync::Mutex::new(Vec::new()));
    let subscriber = CapturedSubscriber(output.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    let captured = Arc::new(Mutex::new(stderr.to_string()));
    log_captured_stderr(&captured, "privacy_test").await;

    let log = output.lock().expect("captured events lock").join(" ");
    assert!(log.contains("bytes omitted for privacy"));
    assert!(!log.contains("secret-token"));
    assert!(!log.contains("private text"));
}

#[test]
fn parses_thread_turn_ids_and_user_items() {
    let turns = vec![
        json!({"id":"turn-1", "status":"completed", "itemsView":"notLoaded", "items":[]}),
        json!({"id":"turn-2", "status":"inProgress", "itemsView":"notLoaded", "items":[]}),
    ];
    let items = vec![
        json!({
            "turnId":"turn-1",
            "item":{
                "type":"userMessage",
                "id":"item-1",
                "content":[{"type":"text", "text":"first prompt"}]
            }
        }),
        json!({
            "turnId":"turn-1",
            "item":{
                "type":"userMessage",
                "id":"item-1",
                "content":[{"type":"text", "text":"duplicate page entry"}]
            }
        }),
    ];
    let snapshot = parse_thread_snapshot("thread-1".into(), &turns, &items).expect("snapshot");

    assert_eq!(snapshot.id, "thread-1");
    assert_eq!(snapshot.turns[0].user_item_ids, ["item-1"]);
    assert_eq!(snapshot.turns[0].user_text, "first prompt");
    assert_eq!(snapshot.latest_forkable_turn_id(), Some("turn-1"));
    assert_eq!(snapshot.active_turn_id(), Some("turn-2"));
}

#[test]
fn latest_forkable_turn_keeps_failed_or_interrupted_boundaries() {
    let turns = vec![
        json!({"id":"turn-failed", "status":"failed"}),
        json!({"id":"turn-interrupted", "status":"interrupted"}),
        json!({"id":"turn-running", "status":"inProgress"}),
    ];
    let snapshot = parse_thread_snapshot("thread-1".into(), &turns, &[]).expect("snapshot");

    assert_eq!(snapshot.latest_forkable_turn_id(), Some("turn-interrupted"));
}

#[cfg(unix)]
#[tokio::test]
async fn performs_initialize_and_read_handshake() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("fake-codex.sh");
    let log = root.join("requests.log");
    let script_contents = r###"#!/bin/sh
read first
printf '%s\n' "$first" >> '__LOG__'
printf '%s\n' '{"id":1,"result":{"userAgent":"test","codexHome":"/tmp","platformFamily":"unix","platformOs":"linux"}}'
read second
printf '%s\n' "$second" >> '__LOG__'
read request
printf '%s\n' "$request" >> '__LOG__'
case "$request" in
  *thread/read*)
    result='{"thread":{"id":"thread-1"}}'
    ;;
  *thread/turns/list*turn-page-2*)
    result='{"data":[{"id":"turn-2","status":"inProgress"}],"nextCursor":null}'
    ;;
  *thread/turns/list*)
    result='{"data":[{"id":"turn-1","status":"completed"}],"nextCursor":"turn-page-2"}'
    ;;
  *thread/items/list*item-page-2*)
    result='{"data":[{"turnId":"turn-2","item":{"id":"item-2","type":"userMessage","content":[{"type":"text","text":"second prompt"}]}}],"nextCursor":null}'
    ;;
  *thread/items/list*)
    result='{"data":[{"turnId":"turn-1","item":{"id":"item-1","type":"userMessage","content":[{"type":"text","text":"first prompt"}]}}],"nextCursor":"item-page-2"}'
    ;;
  *)
    result='{}'
    ;;
esac
printf '{"id":2,"result":%s}\n' "$result"
"###
    .replace("__LOG__", &log.display().to_string());
    std::fs::write(&script, script_contents).expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let snapshot = client.read_thread("thread-1").await.expect("read thread");
    assert_eq!(snapshot.id, "thread-1");
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(snapshot.turns[0].user_item_ids, ["item-1"]);
    assert_eq!(snapshot.turns[0].user_text, "first prompt");
    assert_eq!(snapshot.turns[1].user_item_ids, ["item-2"]);
    assert_eq!(snapshot.turns[1].user_text, "second prompt");
    assert_eq!(snapshot.latest_forkable_turn_id(), Some("turn-1"));
    assert_eq!(snapshot.active_turn_id(), Some("turn-2"));
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(snapshot.turns[0].user_item_ids, ["item-1"]);
    assert_eq!(snapshot.turns[0].user_text, "first prompt");
    assert_eq!(snapshot.turns[1].user_item_ids, ["item-2"]);
    assert_eq!(snapshot.turns[1].user_text, "second prompt");
    assert_eq!(snapshot.latest_forkable_turn_id(), Some("turn-1"));
    assert_eq!(snapshot.active_turn_id(), Some("turn-2"));
    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"method\":\"initialize\""));
    assert!(requests.contains("\"method\":\"initialized\""));
    assert!(requests.contains("\"method\":\"thread/read\""));
    assert!(requests.contains("\"method\":\"thread/turns/list\""));
    assert!(requests.contains("\"method\":\"thread/items/list\""));
    assert!(requests.contains("\"cursor\":\"turn-page-2\""));
    assert!(requests.contains("\"cursor\":\"item-page-2\""));
    assert!(requests.contains("\"method\":\"thread/turns/list\""));
    assert!(requests.contains("\"method\":\"thread/items/list\""));
    assert!(requests.contains("\"cursor\":\"turn-page-2\""));
    assert!(requests.contains("\"cursor\":\"item-page-2\""));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn read_thread_falls_back_to_embedded_turns_on_older_app_servers() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("codex-legacy-history.sh");
    std::fs::write(
        &script,
        r###"#!/bin/sh
read first
printf '%s\n' '{"id":1,"result":{"userAgent":"test","codexHome":"/tmp","platformFamily":"unix","platformOs":"linux"}}'
read second
read request
case "$request" in
  *thread/turns/list*)
    printf '%s\n' '{"id":2,"error":{"code":-32601,"message":"list_turns is not supported yet"}}'
    ;;
  *includeTurns*)
    printf '%s\n' '{"id":2,"result":{"thread":{"id":"thread-1","turns":[{"id":"turn-1","status":"completed","items":[{"id":"user-1","type":"userMessage","content":[{"type":"text","text":"prompt"}]},{"id":"assistant-1","type":"agentMessage","text":"answer"}]},{"id":"turn-2","status":"inProgress","items":[{"id":"user-2","type":"userMessage","content":[{"type":"text","text":"next prompt"}]}]}]}}}'
    ;;
  *thread/read*)
    printf '%s\n' '{"id":2,"result":{"thread":{"id":"thread-1"}}}'
    ;;
  *)
    printf '%s\n' '{"id":2,"error":{"code":-32601,"message":"unexpected request"}}'
    ;;
esac
"###,
    )
    .expect("write script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let snapshot = client.read_thread("thread-1").await.expect("read thread");

    assert_eq!(snapshot.id, "thread-1");
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(snapshot.turns[0].user_text, "prompt");
    assert_eq!(snapshot.turns[1].user_text, "next prompt");
    assert_eq!(snapshot.latest_forkable_turn_id(), Some("turn-1"));
    assert_eq!(snapshot.active_turn_id(), Some("turn-2"));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
async fn run_active_steer_fixture(
    thread_loaded: bool,
) -> (Result<()>, Vec<Value>, PathBuf, tokio::task::JoinHandle<()>) {
    let root = std::env::temp_dir().join(format!("iowb-app-server-steer-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let socket = root.join("codex.sock");
    let listener = tokio::net::UnixListener::bind(&socket).expect("socket");
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = requests.clone();
    let home = root.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept socket");
        let mut websocket = tokio_tungstenite::accept_async(stream)
            .await
            .expect("websocket handshake");
        while let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(message))) =
            websocket.next().await
        {
            let request: Value = serde_json::from_str(&message).expect("request json");
            recorded.lock().await.push(request.clone());
            let method = request["method"].as_str().expect("method");
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            if method == "initialized" {
                continue;
            }
            let result = match method {
                "initialize" => json!({
                    "userAgent":"test",
                    "codexHome":home,
                    "platformFamily":"unix",
                    "platformOs":"linux"
                }),
                "thread/loaded/list" => json!({
                    "data": if thread_loaded { vec![json!("thread-1")] } else { Vec::new() }
                }),
                "turn/steer" if thread_loaded => json!({"turnId":"turn-active"}),
                "turn/steer" => {
                    panic!("the client must not steer an unloaded thread")
                }
                _ => panic!("unexpected method: {method}"),
            };
            websocket
                .send(tokio_tungstenite::tungstenite::Message::Text(
                    json!({"id":id,"result":result}).to_string().into(),
                ))
                .await
                .expect("send response");
        }
    });
    let options = CodexAppServerLaunchOptions {
        transport: CodexAppServerTransport::UnixSocket(socket),
        codex_home: Some(root.clone()),
        ..Default::default()
    };
    let client = CodexAppServerClient::new("unused-command", Duration::from_secs(2));
    let result = client
        .steer_active_turn_with_options(
            "thread-1",
            "turn-active",
            "request-1",
            "Use the smaller fix",
            Some(&options),
        )
        .await;
    let requests = requests.lock().await.clone();
    (result, requests, root, server)
}

#[cfg(unix)]
#[tokio::test]
async fn steers_a_specific_active_codex_turn_on_its_loaded_shared_runtime() {
    let (result, requests, root, server) = run_active_steer_fixture(true).await;
    result.expect("steer active turn");
    let methods = requests
        .iter()
        .filter_map(|request| request["method"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        [
            "initialize",
            "initialized",
            "thread/loaded/list",
            "turn/steer"
        ]
    );
    let steer = requests
        .iter()
        .find(|request| request["method"] == "turn/steer")
        .expect("steer request");
    assert_eq!(steer["id"], 3);
    assert_eq!(steer["params"]["threadId"], "thread-1");
    assert_eq!(steer["params"]["expectedTurnId"], "turn-active");
    assert_eq!(steer["params"]["clientUserMessageId"], "request-1");
    assert_eq!(steer["params"]["input"][0]["text"], "Use the smaller fix");
    server.abort();
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn does_not_send_a_steer_when_the_shared_runtime_no_longer_has_the_thread_loaded() {
    let (result, requests, root, server) = run_active_steer_fixture(false).await;
    let error = result.expect_err("an unloaded thread cannot be steered");
    assert!(error.to_string().contains("no steer prompt was sent"));
    let methods = requests
        .iter()
        .filter_map(|request| request["method"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(methods, ["initialize", "initialized", "thread/loaded/list"]);
    server.abort();
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn waits_for_context_compaction_completion_notification() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("compact-codex.sh");
    let log = root.join("requests.log");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 read first\nprintf '%s\\n' \"$first\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":1,\"result\":{{\"userAgent\":\"test\"}}}}'\n\
                 read second\nprintf '%s\\n' \"$second\" >> '{}'\n\
                 read third\nprintf '%s\\n' \"$third\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-1\"}}}}}}'\n\
                 read fourth\nprintf '%s\\n' \"$fourth\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":3,\"result\":{{}}}}'\n\
                 printf '%s\\n' '{{\"method\":\"item/started\",\"params\":{{\"threadId\":\"thread-1\",\"item\":{{\"type\":\"contextCompaction\",\"id\":\"item-compact\"}}}}}}'\n\
                 printf '%s\\n' '{{\"method\":\"item/completed\",\"params\":{{\"threadId\":\"thread-1\",\"item\":{{\"type\":\"contextCompaction\",\"id\":\"item-compact\"}}}}}}'\n",
                log.display(),
                log.display(),
                log.display(),
                log.display(),
            ),
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    client
        .compact_thread_and_wait_with_options("thread-1", None)
        .await
        .expect("compact thread");
    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"method\":\"initialize\""));
    assert!(requests.contains("\"method\":\"thread/resume\""));
    assert!(requests.contains("\"method\":\"thread/compact/start\""));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn reports_app_server_errors_and_timeouts() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let error_script = root.join("error-codex.sh");
    std::fs::write(
            &error_script,
            "#!/bin/sh\nread first\nprintf '%s\\n' '{\"id\":1,\"result\":{}}'\nprintf '%s\\n' 'diagnostic secret' >&2\nread second\nread third\nprintf '%s\\n' '{\"id\":2,\"error\":{\"code\":-32600,\"message\":\"bad boundary\"}}'\n",
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&error_script)
        .expect("metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&error_script, permissions).expect("permissions");
    let error_client = CodexAppServerClient::new(error_script.as_os_str(), Duration::from_secs(2));
    let error = error_client
        .fork_thread("thread-1", "turn-1")
        .await
        .expect_err("fork should fail");
    assert!(error.to_string().contains("bad boundary"));
    assert!(!error.to_string().contains("diagnostic secret"));

    let timeout_script = root.join("timeout-codex.sh");
    std::fs::write(&timeout_script, "#!/bin/sh\nsleep 2\n").expect("script");
    let mut permissions = std::fs::metadata(&timeout_script)
        .expect("metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&timeout_script, permissions).expect("permissions");
    let timeout_client =
        CodexAppServerClient::new(timeout_script.as_os_str(), Duration::from_millis(30));
    let error = timeout_client
        .read_thread("thread-1")
        .await
        .expect_err("read should time out");
    assert!(error.to_string().contains("timed out"));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn ac_001_new_live_codex_threads_are_persistent_for_cli_resume() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("live-codex.sh");
    let log = root.join("requests.log");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 read first\nprintf '%s\\n' \"$first\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":1,\"result\":{{\"userAgent\":\"test\"}}}}'\n\
                 read second\nprintf '%s\\n' \"$second\" >> '{}'\n\
                 read third\nprintf '%s\\n' \"$third\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-live\"}}}}}}'\n\
                 read fourth\nprintf '%s\\n' \"$fourth\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"turn-live\",\"status\":\"inProgress\",\"items\":[],\"error\":null}}}}}}'\n\
                 printf '%s\\n' '{{\"method\":\"item/agentMessage/delta\",\"params\":{{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\",\"itemId\":\"msg-1\",\"delta\":\"hello\"}}}}'\n\
                 printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-live\",\"turn\":{{\"id\":\"turn-live\",\"status\":\"completed\",\"items\":[{{\"type\":\"agentMessage\",\"id\":\"msg-1\",\"text\":\"hello\",\"phase\":\"final_answer\"}}],\"error\":null}}}}}}'\n",
                log.display(),
                log.display(),
                log.display(),
                log.display(),
            ),
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let mut params = live_turn_params(&root, None);
    params.effort = Some("medium".to_string());
    params.sandbox_policy = Some(json!({ "type": "dangerFullAccess" }));
    let outcome = client
        .run_live_turn_with_options(params, None, abort_rx, event_tx)
        .await
        .expect("live turn");

    assert_eq!(outcome.thread_id, "thread-live");
    assert_eq!(outcome.turn_id.as_deref(), Some("turn-live"));
    assert_eq!(outcome.status, CodexAppServerTurnTerminalStatus::Completed);
    let mut saw_delta = false;
    while let Some(event) = event_rx.recv().await {
        if let CodexAppServerLiveTurnEvent::Notification { method, params } = event
            && method == "item/agentMessage/delta"
            && params.get("delta").and_then(Value::as_str) == Some("hello")
        {
            saw_delta = true;
        }
    }
    assert!(saw_delta);
    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"method\":\"initialize\""));
    assert!(requests.contains("\"method\":\"initialized\""));
    assert!(requests.contains("\"method\":\"thread/start\""));
    assert!(requests.contains("\"method\":\"turn/start\""));
    assert!(requests.contains("\"input\":[{\"text\":\"hello\",\"type\":\"text\"}]"));
    let thread_start: Value = requests
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value["method"] == "thread/start")
        .unwrap();
    assert_eq!(thread_start["params"]["ephemeral"], false);
    assert_eq!(thread_start["params"]["modelProvider"], "test-provider");
    assert_eq!(
        thread_start["params"]["config"]["model_reasoning_effort"],
        "medium"
    );
    assert!(thread_start["params"].get("effort").is_none());
    let turn_start: Value = requests
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value["method"] == "turn/start")
        .unwrap();
    assert_eq!(turn_start["params"]["approvalPolicy"], "never");
    assert_eq!(
        turn_start["params"]["sandboxPolicy"],
        json!({ "type": "dangerFullAccess" }),
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn steers_a_live_turn_over_its_active_connection() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "iowb-app-server-steer-live-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("live-codex.sh");
    std::fs::write(
            &script,
            r#"#!/bin/sh
read first
printf '%s\n' '{"id":1,"result":{"userAgent":"test"}}'
read second
read third
printf '%s\n' '{"id":2,"result":{"thread":{"id":"thread-live"}}}'
read fourth
printf '%s\n' '{"id":3,"result":{"turn":{"id":"turn-live","status":"inProgress","items":[]}}}'
read steer
case "$steer" in
  *'"method":"turn/steer"'*'"clientUserMessageId":"steer-message-1"'*'"expectedTurnId":"turn-live"'*'Continue with the smaller change'*'"threadId":"thread-live"'*) ;;
  *) exit 1 ;;
esac
printf '%s\n' '{"id":5,"result":{}}'
printf '%s\n' '{"method":"turn/completed","params":{"threadId":"thread-live","turn":{"id":"turn-live","status":"completed","items":[]}}}'
"#,
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let (steer_tx, steer_rx) = mpsc::channel(1);
    let params = live_turn_params(&root, None);
    let live_turn_client = client.clone();
    let live_turn = tokio::spawn(async move {
        live_turn_client
            .run_live_turn_with_steering(params, None, abort_rx, event_tx, steer_rx)
            .await
    });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match event_rx.recv().await {
                Some(CodexAppServerLiveTurnEvent::TurnAssociated { turn_id }) => {
                    assert_eq!(turn_id, "turn-live");
                    break;
                }
                Some(_) => {}
                None => panic!("live turn ended before starting"),
            }
        }
    })
    .await
    .expect("turn start");
    let (accepted, receipt) = oneshot::channel();
    steer_tx
        .send(CodexAppServerSteerRequest {
            expected_thread_id: "thread-live".into(),
            request_id: "steer-message-1".into(),
            prompt: "Continue with the smaller change".into(),
            accepted,
        })
        .await
        .expect("send steer request");
    receipt
        .await
        .expect("steer receipt")
        .expect("steer accepted");

    let outcome = live_turn.await.expect("live turn task").expect("live turn");
    assert_eq!(outcome.status, CodexAppServerTurnTerminalStatus::Completed);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_late_steers_after_stop_is_sent() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "iowb-app-server-steer-after-stop-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("live-codex.sh");
    let stop_seen = root.join("stop-seen");
    let finish_server = root.join("finish-server");
    let extra_request = root.join("extra-request");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
read first
printf '%s\n' '{{"id":1,"result":{{"userAgent":"test"}}}}'
read second
read third
printf '%s\n' '{{"id":2,"result":{{"thread":{{"id":"thread-live"}}}}}}'
read fourth
printf '%s\n' '{{"id":3,"result":{{"turn":{{"id":"turn-live","status":"inProgress","items":[]}}}}}}'
read interrupt
case "$interrupt" in *'"method":"turn/interrupt"'*) ;; *) exit 1 ;; esac
touch '{}'
while [ ! -e '{}' ]; do sleep 0.01; done
printf '%s\n' '{{"id":4,"result":{{}}}}'
printf '%s\n' '{{"method":"turn/completed","params":{{"threadId":"thread-live","turn":{{"id":"turn-live","status":"interrupted","items":[]}}}}}}'
if IFS= read -r extra; then printf '%s\n' "$extra" > '{}'; fi
"#,
            stop_seen.display(),
            finish_server.display(),
            extra_request.display(),
        ),
    )
    .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let (steer_tx, steer_rx) = mpsc::channel(1);
    let params = live_turn_params(&root, None);
    let live_turn_client = client.clone();
    let live_turn = tokio::spawn(async move {
        live_turn_client
            .run_live_turn_with_steering(params, None, abort_rx, event_tx, steer_rx)
            .await
    });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match event_rx.recv().await {
                Some(CodexAppServerLiveTurnEvent::TurnAssociated { turn_id }) => {
                    assert_eq!(turn_id, "turn-live");
                    break;
                }
                Some(_) => {}
                None => panic!("live turn ended before starting"),
            }
        }
    })
    .await
    .expect("turn start");

    abort_tx.send(()).expect("request stop");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !stop_seen.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("server observed stop");

    let (accepted, receipt) = oneshot::channel();
    steer_tx
        .send(CodexAppServerSteerRequest {
            expected_thread_id: "thread-live".into(),
            request_id: "late-steer-message".into(),
            prompt: "Do one more thing".into(),
            accepted,
        })
        .await
        .expect("send late steer request");
    let error = receipt
        .await
        .expect("late steer receipt")
        .expect_err("late steer must be rejected");
    assert!(error.to_string().contains("Codex is stopping"));
    std::fs::write(&finish_server, "done").expect("release fake server");

    let outcome = tokio::time::timeout(Duration::from_secs(3), live_turn)
        .await
        .expect("live turn timeout")
        .expect("live turn task")
        .expect("live turn result");
    assert_eq!(
        outcome.status,
        CodexAppServerTurnTerminalStatus::Interrupted
    );
    assert!(
        !extra_request.exists(),
        "late turn/steer was written to Codex"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn pending_approval_does_not_block_live_event_reader() {
    let (writer, _reader) = tokio::io::duplex(8192);
    let mut writer = AppServerWriter::new(Box::new(writer));
    let (events_tx, mut events_rx) = mpsc::channel(8);
    let mut turn_id = Some("turn-1".to_string());
    let mut saw_current_turn_notification = false;
    let mut pending_steers = std::collections::HashMap::new();
    let approval = json!({
        "method":"item/commandExecution/requestApproval",
        "id":"approval-1",
        "params":{
            "threadId":"thread-1",
            "turnId":"turn-1",
            "itemId":"item-1",
            "command":"printf harmless",
            "cwd":"/tmp"
        }
    })
    .to_string();
    handle_live_jsonrpc_line(
        &approval,
        &mut writer,
        "thread-1",
        &mut turn_id,
        &mut saw_current_turn_notification,
        &events_tx,
        false,
        &mut pending_steers,
    )
    .await
    .expect("queue approval");
    assert!(matches!(
        events_rx.recv().await,
        Some(CodexAppServerLiveTurnEvent::InteractionRequired { .. })
    ));

    let update = json!({
        "method":"item/agentMessage/delta",
        "params":{"threadId":"thread-1","turnId":"turn-1","delta":"still responsive"}
    })
    .to_string();
    handle_live_jsonrpc_line(
        &update,
        &mut writer,
        "thread-1",
        &mut turn_id,
        &mut saw_current_turn_notification,
        &events_tx,
        false,
        &mut pending_steers,
    )
    .await
    .expect("process update while approval remains pending");
    assert!(matches!(
        events_rx.recv().await,
        Some(CodexAppServerLiveTurnEvent::Notification { .. })
    ));
}

#[tokio::test]
async fn app_server_reader_rejects_oversized_lines() {
    let (mut writer, reader) = tokio::io::duplex(APP_SERVER_MAX_LINE_BYTES + 32);
    let oversized = vec![b'x'; APP_SERVER_MAX_LINE_BYTES + 1];
    writer
        .write_all(&oversized)
        .await
        .expect("write oversized line");
    writer.write_all(b"\n").await.expect("write line ending");
    let mut lines = AppServerLines::new(Box::new(reader));
    let error = lines.next_line().await.expect_err("line limit");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[cfg(unix)]
#[tokio::test]
async fn resumes_slow_thread_without_returning_history() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("resume-codex.sh");
    let log = root.join("requests.log");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 read first\nprintf '%s\\n' \"$first\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":1,\"result\":{{\"userAgent\":\"test\"}}}}'\n\
                 read second\nprintf '%s\\n' \"$second\" >> '{}'\n\
                 read third\nprintf '%s\\n' \"$third\" >> '{}'\n\
                 sleep 1\n\
                 printf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-existing\"}}}}}}'\n\
                 read fourth\nprintf '%s\\n' \"$fourth\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"turn-resume\",\"status\":\"inProgress\",\"items\":[]}}}}}}'\n\
                 printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-existing\",\"turn\":{{\"id\":\"turn-resume\",\"status\":\"completed\",\"items\":[{{\"type\":\"agentMessage\",\"id\":\"msg-1\",\"text\":\"resumed\",\"phase\":\"final_answer\"}}]}}}}}}'\n",
                log.display(),
                log.display(),
                log.display(),
                log.display(),
            ),
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_millis(500));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, _event_rx) = mpsc::channel(16);
    let outcome = client
        .run_live_turn_with_options(
            live_turn_params(&root, Some("thread-existing")),
            None,
            abort_rx,
            event_tx,
        )
        .await
        .expect("live turn");

    assert_eq!(outcome.thread_id, "thread-existing");
    assert_eq!(outcome.turn_id.as_deref(), Some("turn-resume"));
    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"method\":\"thread/resume\""));
    assert!(!requests.contains("\"method\":\"thread/start\""));
    assert!(requests.contains("\"threadId\":\"thread-existing\""));
    let resume: Value = requests
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("request JSON"))
        .find(|request| request["method"] == "thread/resume")
        .expect("resume request");
    assert_eq!(resume["params"]["excludeTurns"], true);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn live_turn_filters_notifications_from_other_turns() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("demux-codex.sh");
    std::fs::write(
            &script,
            "#!/bin/sh\n\
             read first\nprintf '%s\\n' '{\"id\":1,\"result\":{\"userAgent\":\"test\"}}'\n\
             read second\n\
             read third\nprintf '%s\\n' '{\"id\":2,\"result\":{\"thread\":{\"id\":\"thread-live\"}}}'\n\
             read fourth\nprintf '%s\\n' '{\"id\":3,\"result\":{\"turn\":{\"id\":\"turn-live\",\"status\":\"inProgress\",\"items\":[]}}}'\n\
             printf '%s\\n' '{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"thread-live\",\"turnId\":\"turn-other\",\"itemId\":\"msg-other\",\"delta\":\"wrong\"}}'\n\
             printf '%s\\n' '{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thread-live\",\"turn\":{\"id\":\"turn-other\",\"status\":\"completed\",\"items\":[{\"type\":\"agentMessage\",\"id\":\"msg-other\",\"text\":\"wrong\",\"phase\":\"final_answer\"}]}}}'\n\
             printf '%s\\n' '{\"method\":\"turn/started\",\"params\":{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\"}}'\n\
             printf '%s\\n' '{\"method\":\"item/completed\",\"params\":{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\",\"item\":{\"type\":\"userMessage\",\"id\":\"user-live\",\"text\":\"hello\"}}}'\n\
             printf '%s\\n' '{\"method\":\"thread/tokenUsage/updated\",\"params\":{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\",\"tokenUsage\":{\"outputTokens\":111}}}'\n\
             printf '%s\\n' '{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\",\"itemId\":\"msg-live\",\"delta\":\"right\"}}'\n\
             printf '%s\\n' '{\"method\":\"thread/tokenUsage/updated\",\"params\":{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\",\"tokenUsage\":{\"outputTokens\":222}}}'\n\
             printf '%s\\n' '{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thread-live\",\"turn\":{\"id\":\"turn-live\",\"status\":\"completed\",\"items\":[{\"type\":\"agentMessage\",\"id\":\"msg-live\",\"text\":\"right\",\"phase\":\"final_answer\"}]}}}'\n",
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let outcome = client
        .run_live_turn_with_options(live_turn_params(&root, None), None, abort_rx, event_tx)
        .await
        .expect("live turn");

    assert_eq!(outcome.turn_id.as_deref(), Some("turn-live"));
    assert_eq!(outcome.status, CodexAppServerTurnTerminalStatus::Completed);
    let mut deltas = Vec::new();
    let mut output_tokens = Vec::new();
    while let Some(event) = event_rx.recv().await {
        if let CodexAppServerLiveTurnEvent::Notification { method, params } = event {
            if method == "item/agentMessage/delta"
                && let Some(delta) = params.get("delta").and_then(Value::as_str)
            {
                deltas.push(delta.to_string());
            }
            if method == "thread/tokenUsage/updated"
                && let Some(tokens) = params
                    .pointer("/tokenUsage/outputTokens")
                    .and_then(Value::as_i64)
            {
                output_tokens.push(tokens);
            }
        }
    }
    assert_eq!(deltas, ["right"]);
    assert_eq!(output_tokens, [111, 222]);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn live_turn_routes_approval_to_async_responder_and_completes() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("approval-codex.sh");
    let log = root.join("requests.log");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 read first\nprintf '%s\\n' '{{\"id\":1,\"result\":{{}}}}'\n\
                 read second\n\
                 read third\nprintf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-live\"}}}}}}'\n\
                 read fourth\nprintf '%s\\n' '{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"turn-live\",\"status\":\"inProgress\",\"items\":[]}}}}}}'\n\
                 printf '%s\\n' '{{\"id\":99,\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"thread-live\",\"turnId\":\"turn-live\",\"itemId\":\"cmd-1\"}}}}'\n\
                 read approval\nprintf '%s\\n' \"$approval\" >> '{}'\n\
                 printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-live\",\"turn\":{{\"id\":\"turn-live\",\"status\":\"completed\",\"items\":[{{\"type\":\"agentMessage\",\"id\":\"msg-1\",\"text\":\"done\",\"phase\":\"final_answer\"}}]}}}}}}'\n",
                log.display(),
            ),
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let run_root = root.clone();
    let run = tokio::spawn(async move {
        client
            .run_live_turn_with_options(live_turn_params(&run_root, None), None, abort_rx, event_tx)
            .await
    });
    loop {
        match event_rx.recv().await.expect("live turn event") {
            CodexAppServerLiveTurnEvent::InteractionRequired {
                request_id,
                responder,
                ..
            } => {
                assert_eq!(request_id, json!(99));
                let (acknowledgement, acknowledged) = oneshot::channel();
                responder
                    .send(CodexAppServerServerResponse {
                        response: Some(json!({"id":99,"result":{"decision":"decline"}})),
                        acknowledgement,
                    })
                    .expect("send explicit decision");
                assert!(acknowledged.await.expect("writer acknowledgement").is_ok());
                break;
            }
            _ => {}
        }
    }
    run.await.expect("run task").expect("live turn");

    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"id\":99"));
    assert!(requests.contains("\"decision\":\"decline\""));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn live_turn_rejects_chatgpt_token_refresh_without_hanging() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("auth-refresh-codex.sh");
    let log = root.join("requests.log");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 read first\nprintf '%s\\n' '{{\"id\":1,\"result\":{{}}}}'\n\
                 read second\n\
                 read third\nprintf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-live\"}}}}}}'\n\
                 read fourth\nprintf '%s\\n' '{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"turn-live\",\"status\":\"inProgress\",\"items\":[]}}}}}}'\n\
                 printf '%s\\n' '{{\"id\":99,\"method\":\"account/chatgptAuthTokens/refresh\",\"params\":{{\"reason\":\"expired\",\"previousAccountId\":\"acct-1\"}}}}'\n\
                 read refresh\nprintf '%s\\n' \"$refresh\" >> '{}'\n\
                 printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-live\",\"turn\":{{\"id\":\"turn-live\",\"status\":\"completed\",\"items\":[{{\"type\":\"agentMessage\",\"id\":\"msg-1\",\"text\":\"done\",\"phase\":\"final_answer\"}}]}}}}}}'\n",
                log.display(),
            ),
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, _event_rx) = mpsc::channel(16);
    client
        .run_live_turn_with_options(live_turn_params(&root, None), None, abort_rx, event_tx)
        .await
        .expect("live turn");

    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"id\":99"));
    assert!(requests.contains("\"code\":-32000"));
    assert!(requests.contains("does not provide external ChatGPT auth tokens"));
    assert!(!requests.contains("\"code\":-32601"));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn live_turn_abort_sends_turn_interrupt() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-app-server-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("abort-codex.sh");
    let log = root.join("requests.log");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 read first\nprintf '%s\\n' '{{\"id\":1,\"result\":{{}}}}'\n\
                 read second\n\
                 read third\nprintf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-live\"}}}}}}'\n\
                 read fourth\nprintf '%s\\n' '{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"turn-live\",\"status\":\"inProgress\",\"items\":[]}}}}}}'\n\
                 read interrupt\nprintf '%s\\n' \"$interrupt\" >> '{}'\n\
                 printf '%s\\n' '{{\"id\":4,\"result\":{{}}}}'\n\
                 printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-live\",\"turn\":{{\"id\":\"turn-live\",\"status\":\"interrupted\",\"items\":[]}}}}}}'\n",
                log.display(),
            ),
        )
        .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("permissions");

    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let task_root = root.clone();
    let task = tokio::spawn(async move {
        client
            .run_live_turn_with_options(
                live_turn_params(&task_root, None),
                None,
                abort_rx,
                event_tx,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match event_rx.recv().await {
                Some(CodexAppServerLiveTurnEvent::TurnAssociated { turn_id }) => {
                    assert_eq!(turn_id, "turn-live");
                    break;
                }
                Some(_) => {}
                None => panic!("live turn ended before starting"),
            }
        }
    })
    .await
    .expect("turn start");
    abort_tx.send(()).expect("send abort");
    let outcome = task.await.expect("join").expect("live turn");
    assert_eq!(
        outcome.status,
        CodexAppServerTurnTerminalStatus::Interrupted
    );
    let requests = std::fs::read_to_string(log).expect("requests");
    assert!(requests.contains("\"method\":\"turn/interrupt\""));
    assert!(requests.contains("\"turnId\":\"turn-live\""));
    let _ = std::fs::remove_dir_all(root);
}

fn live_turn_params(
    root: &std::path::Path,
    thread_id: Option<&str>,
) -> CodexAppServerLiveTurnParams {
    CodexAppServerLiveTurnParams {
        model_provider: Some("test-provider".to_string()),
        thread_id: thread_id.map(str::to_string),
        cwd: root.to_path_buf(),
        input: vec![json!({ "type": "text", "text": "hello" })],
        client_user_message_id: None,
        model: None,
        effort: None,
        service_tier: None,
        approval_policy: Some(json!("never")),
        sandbox_policy: None,
        plan_mode: false,
        collaboration_mode: None,
        durable_submission: false,
        recovery: None,
    }
}

#[test]
fn bounded_stderr_keeps_recent_diagnostics_on_utf8_boundary() {
    let mut output = String::new();
    append_stderr_bounded(&mut output, &"a".repeat(APP_SERVER_STDERR_MAX_BYTES + 10));
    append_stderr_bounded(&mut output, "final");

    assert!(output.len() <= APP_SERVER_STDERR_MAX_BYTES);
    assert!(output.ends_with("final"));
}

#[cfg(unix)]
async fn turn_start_collaboration_mode(
    thread_id: Option<&str>,
    plan_mode: bool,
    current_mode: &str,
) -> Value {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("iowb-plan-mode-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let script = root.join("codex.sh");
    let log = root.join("turn.json");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             read line\nprintf '%s\\n' '{{\"id\":1,\"result\":{{}}}}'\n\
             read line\nread line\n\
             printf '%s\\n' '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"thread-1\"}},\"model\":\"thread-model\",\"collaborationMode\":{{\"mode\":\"{current_mode}\"}}}}}}'\n\
             read line\nprintf '%s\\n' \"$line\" > '{}'\n\
             printf '%s\\n' '{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"turn-1\"}}}}}}'\n\
             printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-1\",\"turn\":{{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}}}}}'\n",
            log.display()
        ),
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let client = CodexAppServerClient::new(script.as_os_str(), Duration::from_secs(2));
    let (_abort_tx, abort_rx) = oneshot::channel();
    let (event_tx, mut event_rx) = mpsc::channel(16);
    let drain = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });
    let mut params = live_turn_params(&root, thread_id);
    params.effort = Some("medium".to_string());
    params.plan_mode = plan_mode;
    client
        .run_live_turn_with_options(params, None, abort_rx, event_tx)
        .await
        .expect("live turn");
    drain.await.expect("events");
    let turn: Value =
        serde_json::from_str(&std::fs::read_to_string(log).expect("turn")).expect("json");
    let _ = std::fs::remove_dir_all(root);
    turn["params"]["collaborationMode"].clone()
}

#[cfg(unix)]
#[tokio::test]
async fn plan_mode_switches_codex_into_and_back_out_of_plan_collaboration() {
    let mode = |name: &str| {
        json!({"mode": name, "settings": {"model": "thread-model", "reasoning_effort": "medium", "developer_instructions": null}})
    };
    assert_eq!(turn_start_collaboration_mode(None, true, "default").await, mode("plan"));
    assert_eq!(
        turn_start_collaboration_mode(Some("thread-1"), false, "plan").await,
        mode("default")
    );
    assert_eq!(
        turn_start_collaboration_mode(Some("thread-1"), false, "default").await,
        Value::Null
    );
}
