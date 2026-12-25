#[test]
fn claude_prefixed_minimax_model_uses_cli_runtime_with_gateway_env() {
    assert_eq!(
        effective_agent_command_provider(Provider::Claude, Some("min:MiniMax-M3")),
        Provider::Claude
    );
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("min:MiniMax-M3")
    ));
    assert!(should_force_claude_cli_io_gateway(
        Provider::Claude,
        Some("min:MiniMax-M3")
    ));

    let args = default_agent_args_with(
        Provider::Claude,
        "pwd",
        Some("bypass"),
        None,
        None,
        Some("min:MiniMax-M3"),
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--model", "min:MiniMax-M3"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--setting-sources", "user,project,local"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "bypassPermissions"]),
        "args: {args:?}"
    );
}

#[test]
fn claude_unprefixed_model_uses_local_cli_runtime() {
    assert_eq!(
        effective_agent_command_provider(Provider::Claude, Some("claude-sonnet-4-5")),
        Provider::Claude
    );
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("claude-sonnet-4-5")
    ));

    let args = default_agent_args_with(
        Provider::Claude,
        "inspect the repo",
        Some("accept-edits"),
        Some("high"),
        None,
        Some("claude-sonnet-4-5"),
    );
    assert!(args.contains(&"--print".to_string()), "args: {args:?}");
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--model", "claude-sonnet-4-5"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "acceptEdits"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--input-format", "stream-json"])
    );
    assert!(args.iter().any(|arg| arg == "--replay-user-messages"));
    assert!(!args.iter().any(|arg| arg == "inspect the repo"));
}

#[test]
fn claude_read_only_mode_uses_cross_version_plan_permission_mode() {
    let args = default_agent_args_with(
        Provider::Claude,
        "inspect the repository without making changes",
        Some("read-only"),
        None,
        None,
        None,
    );

    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "plan"]),
        "args: {args:?}"
    );
    assert!(
        !args
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "readonly"]),
        "args: {args:?}"
    );
}

#[test]
fn claude_prefixed_model_uses_cli_runtime_with_prefixed_gateway_model_arg() {
    assert_eq!(
        effective_agent_command_provider(Provider::Claude, Some("cld:claude-sonnet-5")),
        Provider::Claude
    );
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("cld:claude-sonnet-5")
    ));
    assert!(should_force_claude_cli_io_gateway(
        Provider::Claude,
        Some("cld:claude-sonnet-5")
    ));

    let args = default_agent_args_with(
        Provider::Claude,
        "pwd",
        Some("bypass"),
        None,
        None,
        Some("cld:claude-sonnet-5"),
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--model", "cld:claude-sonnet-5"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--setting-sources", "user,project,local"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "bypassPermissions"]),
        "args: {args:?}"
    );
    assert!(
        args.windows(2).any(|pair| pair == ["--tools", "default"]),
        "args: {args:?}"
    );
    assert!(
        args.iter().any(|arg| arg == "cld:claude-sonnet-5"),
        "args: {args:?}"
    );
}

#[test]
fn claude_bypass_permissions_alias_enables_bypass_mode() {
    let args = default_agent_args_with(
        Provider::Claude,
        "pwd",
        Some("bypass-permissions"),
        None,
        None,
        Some("cld:claude-sonnet-5"),
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "bypassPermissions"]),
        "args: {args:?}"
    );
    assert!(
        args.contains(&"--dangerously-skip-permissions".to_string()),
        "args: {args:?}"
    );
    assert!(
        args.windows(2).any(|pair| pair == ["--tools", "default"]),
        "args: {args:?}"
    );
}

#[test]
fn claude_unprefixed_alias_uses_local_cli_runtime() {
    let args = default_agent_args_with(
        Provider::Claude,
        "pwd",
        Some("bypass"),
        None,
        None,
        Some("sonnet"),
    );
    assert!(
        args.windows(2).any(|pair| pair == ["--model", "sonnet"]),
        "args: {args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg == "--setting-sources"),
        "args: {args:?}"
    );
    assert!(
        !should_use_direct_ai_gateway_runtime(Provider::Claude, Some("sonnet")),
        "args: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--input-format", "stream-json"])
    );
    assert!(args.iter().any(|arg| arg == "--replay-user-messages"));
    assert!(!args.iter().any(|arg| arg == "pwd"));
}

#[tokio::test(flavor = "current_thread")]
async fn gemini_gateway_model_calls_direct_ai_api() {
    assert_gateway_model_calls_direct_ai_api(
        Provider::Gemini,
        "agw:gemini-3.6-flash-medium",
        "/v1/chat/completions",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn direct_ai_failure_persists_assistant_error_message() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake gateway");
    let gateway_addr = listener.local_addr().expect("gateway address");
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept gateway request");
        let mut buffer = [0u8; 1024];
        let _ = stream
            .read(&mut buffer)
            .await
            .expect("read gateway request");
        let body = r#"{"error":"upstream unavailable"}"#;
        let response = format!(
            "HTTP/1.1 502 Bad Gateway\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write gateway error response");
    });

    let root = std::env::temp_dir().join(format!("iowb-direct-ai-fail-{}", Uuid::new_v4()));
    let project = root.join("project");
    let config_dir = root.join("config");
    std::fs::create_dir_all(&project).expect("project dir");
    let state = AppState::initialize(AppConfig {
        host: IpAddr::V4(Ipv4Addr::LOCALHOST),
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

    let session = state
        .start_agent_session(
            Provider::Gemini,
            project.display().to_string(),
            "trigger failure",
            None,
            Some("agw:gemini-3.6-flash-medium".to_string()),
            None,
            None,
            None,
            None,
            ChatRuntime::NativeCli,
            Some(DirectAiRuntimeConfig {
                base_url: format!("http://{gateway_addr}"),
                api_key: "test-key".to_string(),
                max_tokens: Some(32),
            }),
            None,
        )
        .await
        .expect("direct gateway session starts");

    let mut persisted_error = None;
    for _ in 0..20 {
        let messages = state.sessions.messages(&session.id).expect("messages");
        persisted_error = messages.into_iter().find(|message| {
            message.role == MessageRole::Assistant
                && message.content.contains("Direct AI gateway request failed")
        });
        if persisted_error.is_some() {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }

    let assistant = persisted_error.expect("persisted assistant error");
    assert!(assistant.content.contains("502 Bad Gateway"));
    assert_eq!(assistant.metadata["status"], "failed");
    assert_eq!(assistant.metadata["cli"], "gemini");

    let _ = std::fs::remove_dir_all(root);
}

async fn assert_gateway_model_calls_direct_ai_api(
    provider: Provider,
    model: &str,
    expected_path: &str,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake gateway");
    let gateway_addr = listener.local_addr().expect("gateway address");
    let (request_tx, request_rx) = oneshot::channel::<String>();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept gateway request");
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        let mut header_end = None;
        let mut content_length = 0usize;
        loop {
            let read = stream.read(&mut chunk).await.expect("read gateway request");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if header_end.is_none() {
                if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    header_end = Some(index + 4);
                    let headers = String::from_utf8_lossy(&buffer[..index]);
                    content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                }
            }
            if let Some(end) = header_end {
                if buffer.len() >= end + content_length {
                    break;
                }
            }
        }

        let request = String::from_utf8_lossy(&buffer).to_string();
        let _ = request_tx.send(request);
        let body = r#"{"content":[{"type":"text","text":"direct:ok"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write gateway response");
    });

    let root = std::env::temp_dir().join(format!("iowb-direct-ai-test-{}", Uuid::new_v4()));
    let project = root.join("project");
    let config_dir = root.join("config");
    std::fs::create_dir_all(&project).expect("project dir");
    let state = AppState::initialize(AppConfig {
        host: IpAddr::V4(Ipv4Addr::LOCALHOST),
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

    let existing_session = state
        .sessions
        .create_or_update(
            provider,
            project.display().to_string(),
            None,
            false,
            Some(model.to_string()),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .expect("existing session");
    state
        .sessions
        .append_message(&existing_session.id, MessageRole::User, "earlier question")
        .await
        .expect("earlier user message");
    state
        .sessions
        .append_message(
            &existing_session.id,
            MessageRole::Assistant,
            "earlier answer",
        )
        .await
        .expect("earlier assistant message");

    let session = state
        .start_agent_session(
            provider,
            project.display().to_string(),
            "reply ok",
            Some(existing_session.id.clone()),
            Some(model.to_string()),
            None,
            None,
            None,
            None,
            ChatRuntime::NativeCli,
            Some(DirectAiRuntimeConfig {
                base_url: format!("http://{gateway_addr}"),
                api_key: "test-key".to_string(),
                max_tokens: Some(32),
            }),
            None,
        )
        .await
        .expect("direct gateway session starts");

    let request = request_rx.await.expect("captured gateway request");
    assert!(
        request.starts_with(&format!("POST {expected_path} ")),
        "{request}"
    );
    assert!(
        request.contains("authorization: Bearer test-key"),
        "{request}"
    );
    assert!(
        request.contains(&format!(r#""model":"{model}""#)),
        "{request}"
    );
    assert!(request.contains(r#""max_tokens":32"#), "{request}");
    let request_body = request
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .expect("request body");
    let request_body: Value = serde_json::from_str(request_body).expect("gateway request JSON");
    assert_eq!(
        request_body["messages"],
        serde_json::json!([
            {"role": "user", "content": "earlier question"},
            {"role": "assistant", "content": "earlier answer"},
            {"role": "user", "content": "reply ok"},
        ])
    );

    let mut saw_output = false;
    for _ in 0..20 {
        let messages = state.sessions.messages(&session.id).expect("messages");
        if messages.iter().any(|message| {
            message.role == MessageRole::Assistant && message.content.contains("direct:ok")
        }) {
            saw_output = true;
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }

    let messages = state.sessions.messages(&session.id).expect("messages");
    let assistant = messages
        .iter()
        .find(|message| {
            message.role == MessageRole::Assistant && message.content.contains("direct:ok")
        })
        .expect("assistant message");
    assert_eq!(assistant.metadata["cli"], provider.as_str());
    assert_eq!(assistant.metadata["model"], model);

    let _ = std::fs::remove_dir_all(root);
    assert!(saw_output);
}

#[test]
fn codex_accept_edits_uses_sandbox_flag() {
    let args = default_agent_args_with(
        Provider::Codex,
        "hi",
        Some("accept-edits"),
        None,
        None,
        None,
    );
    eprintln!("codex accept-edits args: {:?}", args);
    assert!(
        !args.iter().any(|a| a == "--approval-mode"),
        "must not pass --approval-mode: {:?}",
        args
    );
    assert!(args.contains(&"--sandbox".to_string()), "args: {:?}", args);
    assert!(
        args.contains(&"workspace-write".to_string()),
        "args: {:?}",
        args
    );
}

#[test]
fn external_provider_sessions_use_native_resume_arguments() {
    let session_id = "11111111-1111-4111-8111-111111111111";

    let claude = default_agent_args_with_resume(
        Provider::Claude,
        "continue",
        Some("plan"),
        None,
        None,
        None,
        None,
        Some(session_id),
        ChatRuntime::NativeCli,
    );
    assert!(
        claude
            .windows(2)
            .any(|args| args == ["--resume", session_id])
    );
    assert_eq!(
        &claude[..5],
        [
            "--print",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]
    );
    assert!(
        claude
            .windows(2)
            .any(|args| args == ["--input-format", "stream-json"])
    );
    assert!(claude.iter().any(|arg| arg == "--replay-user-messages"));
    assert!(!claude.iter().any(|arg| arg == "continue"));
    let resume_index = claude
        .windows(2)
        .position(|args| args == ["--resume", session_id])
        .unwrap();
    assert_eq!(&claude[resume_index..], ["--resume", session_id]);
    let permission_index = claude
        .windows(2)
        .position(|args| args == ["--permission-mode", "plan"])
        .unwrap();
    assert!(permission_index < resume_index, "claude args: {claude:?}");

    let codex = default_agent_args_with_resume(
        Provider::Codex,
        "continue",
        Some("plan"),
        None,
        None,
        None,
        None,
        Some(session_id),
        ChatRuntime::NativeCli,
    );
    let resume_index = codex.iter().position(|arg| arg == "resume").unwrap();
    let sandbox_index = codex.iter().position(|arg| arg == "--sandbox").unwrap();
    assert!(sandbox_index < resume_index, "codex args: {codex:?}");
    assert_eq!(&codex[resume_index..], ["resume", session_id, "continue"]);

    let gemini = default_agent_args_with_resume(
        Provider::Gemini,
        "continue",
        None,
        None,
        None,
        None,
        None,
        Some(session_id),
        ChatRuntime::NativeCli,
    );
    assert!(
        gemini
            .windows(2)
            .any(|args| args == ["--resume", session_id])
    );
    assert!(
        gemini
            .windows(2)
            .any(|args| args == ["--prompt", "continue"])
    );
}

#[test]
fn claude_realtime_input_is_version_gated_and_legacy_args_fall_back() {
    assert_eq!(
        parse_claude_code_version("2.1.335 (Claude Code)"),
        Some((2, 1, 335))
    );
    assert_eq!(parse_claude_code_version("2.1.286"), Some((2, 1, 286)));
    assert_eq!(parse_claude_code_version("2.1.285"), Some((2, 1, 285)));
    assert_eq!(parse_claude_code_version("Claude Code unknown"), None);

    let legacy = default_agent_args_with_resume_mode(
        Provider::Claude,
        "keep legacy mode",
        None,
        None,
        None,
        None,
        None,
        None,
        ChatRuntime::NativeCli,
        false,
    );
    assert!(!legacy.iter().any(|arg| arg == "--input-format"));
    assert!(!legacy.iter().any(|arg| arg == "--replay-user-messages"));
    assert_eq!(legacy.last().map(String::as_str), Some("keep legacy mode"));
}

#[test]
fn claude_permission_bridge_is_native_only_non_bypass_and_default_args_only() {
    assert!(claude_permission_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        None,
        false,
        true,
    ));
    assert!(!claude_permission_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        Some("danger"),
        false,
        true,
    ));
    assert!(!claude_permission_bridge_enabled(
        Provider::Claude,
        ChatRuntime::IoGateway,
        None,
        false,
        true,
    ));
    assert!(!claude_permission_bridge_enabled(
        Provider::Codex,
        ChatRuntime::NativeCli,
        None,
        false,
        true,
    ));
    assert!(!claude_permission_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        None,
        true,
        true,
    ));
    assert!(!claude_permission_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        None,
        false,
        false,
    ));
}

#[test]
fn claude_question_bridge_is_native_only_default_args_and_independent_of_permission_mode() {
    assert!(claude_question_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        false,
        true,
    ));
    assert!(claude_question_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        false,
        true,
    ));
    assert!(!claude_question_bridge_enabled(
        Provider::Claude,
        ChatRuntime::IoGateway,
        false,
        true,
    ));
    assert!(!claude_question_bridge_enabled(
        Provider::Codex,
        ChatRuntime::NativeCli,
        false,
        true,
    ));
    assert!(!claude_question_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        true,
        true,
    ));
    assert!(!claude_question_bridge_enabled(
        Provider::Claude,
        ChatRuntime::NativeCli,
        false,
        false,
    ));
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn claude_permission_prompt_cli_probe_checks_flags_without_running_a_model() {
    use std::os::unix::fs::PermissionsExt;

    let (_, root, _) = temporary_app_state("claude-permission-probe").await;
    let script = root.join("fake-claude-probe.sh");
    let script_body = |version: &str| {
        format!(
            "#!/bin/sh\n[ \"$1\" = \"--permission-prompts\" ] || exit 2\n[ \"$2\" = \"host\" ] || exit 3\n[ \"$3\" = \"--permission-prompt-tool\" ] || exit 4\n[ \"$4\" = \"mcp__workbench__permission_prompt\" ] || exit 5\n[ \"$5\" = \"--version\" ] || exit 6\necho 'Claude Code v{version}'\n",
        )
    };
    std::fs::write(&script, script_body("2.1.335")).expect("write supported fixture");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make supported fixture executable");
    assert!(claude_cli_supports_permission_prompt_tool(script.to_string_lossy().as_ref()).await);

    std::fs::write(&script, script_body("2.1.334")).expect("write older fixture");
    assert!(!claude_cli_supports_permission_prompt_tool(script.to_string_lossy().as_ref()).await);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn claude_question_tool_cli_probe_checks_prompt_and_native_tool_blocking_flags() {
    use std::os::unix::fs::PermissionsExt;

    let (_, root, _) = temporary_app_state("claude-question-probe").await;
    let script = root.join("fake-claude-question-probe.sh");
    let script_body = |version: &str| {
        format!(
            "#!/bin/sh\n[ \"$1\" = \"--disallowedTools\" ] || exit 2\n[ \"$2\" = \"AskUserQuestion\" ] || exit 3\n[ \"$3\" = \"--append-system-prompt\" ] || exit 4\n[ -n \"$4\" ] || exit 5\n[ \"$5\" = \"--version\" ] || exit 6\necho 'Claude Code v{version}'\n",
        )
    };
    std::fs::write(&script, script_body("2.1.335")).expect("write supported fixture");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make supported fixture executable");
    assert!(claude_cli_supports_workbench_question_tool(script.to_string_lossy().as_ref()).await);

    std::fs::write(&script, script_body("2.1.334")).expect("write older fixture");
    assert!(!claude_cli_supports_workbench_question_tool(script.to_string_lossy().as_ref()).await);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn claude_steer_waits_for_matching_delivery_acknowledgement() {
    let manager = AgentRuntimeManager::default();
    let session_id = "claude-steer-session";
    let key = agent_run_key(Provider::Claude, session_id);
    let (abort_tx, _abort_rx) = oneshot::channel();
    manager.register(key.clone(), abort_tx).await.unwrap();
    let (steer_tx, mut steer_rx) = mpsc::channel(1);
    manager.set_claude_steer_sender(&key, steer_tx).await;

    let manager_for_request = manager.clone();
    let delivery = tokio::spawn(async move {
        manager_for_request
            .steer_claude_session_prompt(session_id, "request-1", "redirect now")
            .await
    });
    let request = steer_rx.recv().await.unwrap();
    assert_eq!(request.request_id, "request-1");
    assert_eq!(request.prompt, "redirect now");
    assert!(!request.message_uuid.is_empty());
    request.accepted.send(Ok(())).unwrap();
    assert!(delivery.await.unwrap().is_ok());
    manager.mark_run_stopped(&key).await;
}

#[test]
fn claude_stream_input_uses_human_origin_and_now_priority_for_steering() {
    let initial = claude_stream_input_message("first prompt", "uuid-1", false);
    assert_eq!(initial["type"], "user");
    assert_eq!(initial["uuid"], "uuid-1");
    assert_eq!(initial["message"]["content"], "first prompt");
    assert_eq!(initial["parent_tool_use_id"], Value::Null);
    assert_eq!(initial["origin"]["kind"], "human");
    assert!(initial.get("priority").is_none());

    let steer = claude_stream_input_message("redirect", "uuid-2", true);
    assert_eq!(steer["priority"], "now");
    assert_eq!(steer["origin"]["kind"], "human");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn ac_023_detached_claude_native_and_gateway_settings_are_session_scoped() {
    let _environment_lock = ENVIRONMENT_LOCK.lock().expect("environment lock");
    use std::os::unix::fs::PermissionsExt;

    let (mut state, root, project) = temporary_app_state("ac-023-detached-claude-settings").await;
    let script = root.join("fake-claude-settings.sh");
    let capture = root.join("claude-launches.tsv");
    let script_body = r##"#!/bin/sh
case "$*" in
  *--version*|*--permission-prompts*|*--disallowedTools*)
    printf '%s\n' 'Claude Code v2.1.300'
    exit 0
    ;;
esac
api_key_state=absent
[ -n "$ANTHROPIC_API_KEY" ] && api_key_state=present
auth_token_state=absent
[ -n "$ANTHROPIC_AUTH_TOKEN" ] && auth_token_state=present
printf '%s\t%s\t%s\t%s\n' "$*" "$ANTHROPIC_BASE_URL" "$api_key_state" "$auth_token_state" >> "$CLAUDE_TEST_CAPTURE"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$CLAUDE_TEST_SESSION_ID"
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"AC-023 fixture reply"}]}}'
printf '%s\n' '{"type":"result","subtype":"success","result":"AC-023 fixture reply"}'
"##;
    std::fs::write(&script, script_body).expect("write fake Claude CLI");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make fake Claude CLI executable");

    const ENV_KEYS: [&str; 10] = [
        "IO_WORKBENCH_CLAUDE_COMMAND",
        "IO_WORKBENCH_CLAUDE_ARGS_JSON",
        "IO_WORKBENCH_AGENT_ARGS_JSON",
        "IO_WORKBENCH_CLAUDE_BRIDGE_DIR",
        "CLAUDE_TEST_CAPTURE",
        "CLAUDE_TEST_SESSION_ID",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ];
    struct RestoreEnvironment(Vec<(&'static str, Option<std::ffi::OsString>)>);
    impl Drop for RestoreEnvironment {
        fn drop(&mut self) {
            unsafe {
                for (key, value) in &self.0 {
                    if let Some(value) = value {
                        std::env::set_var(*key, value);
                    } else {
                        std::env::remove_var(*key);
                    }
                }
            }
        }
    }
    let _environment = RestoreEnvironment(
        ENV_KEYS
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect(),
    );
    unsafe {
        std::env::set_var("IO_WORKBENCH_CLAUDE_COMMAND", &script);
        std::env::remove_var("IO_WORKBENCH_CLAUDE_ARGS_JSON");
        std::env::remove_var("IO_WORKBENCH_AGENT_ARGS_JSON");
        std::env::set_var("IO_WORKBENCH_CLAUDE_BRIDGE_DIR", root.join("no-bridge"));
        std::env::set_var("CLAUDE_TEST_CAPTURE", &capture);
        std::env::remove_var("ANTHROPIC_BASE_URL");
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
        std::env::remove_var("CLAUDE_CODE_OAUTH_TOKEN");
    }
    state.sessions.external_home = Arc::new(root.join("isolated-cli-home"));

    let gateway_config = DirectAiRuntimeConfig {
        base_url: "https://gateway.fixture/v1".into(),
        api_key: "ac-023-fixture-key".into(),
        max_tokens: None,
    };
    let cases = [
        (ChatRuntime::NativeCli, Some("plan"), Some("high")),
        (ChatRuntime::NativeCli, None, None),
        (ChatRuntime::IoGateway, Some("accept-edits"), Some("low")),
        (ChatRuntime::IoGateway, None, None),
    ];
    let case_count = cases.len();
    let mut expected_session_ids = Vec::with_capacity(case_count);

    for (index, (runtime, mode, effort)) in cases.iter().copied().enumerate() {
        let session_id = Uuid::new_v4().to_string();
        expected_session_ids.push(session_id.clone());
        let native_session = SessionSummary {
            id: session_id.clone(),
            provider: Provider::Claude,
            external: true,
            project_path: project.display().to_string(),
            native_session_id: Some(session_id.clone()),
            native_rollout_owned_by_provider: true,
            model: Some(if runtime == ChatRuntime::IoGateway {
                "cld:claude-sonnet-4-5".into()
            } else {
                "claude-sonnet-4-5".into()
            }),
            runtime: Some(runtime),
            ..Default::default()
        };
        state
            .storage
            .upsert_session(&native_session)
            .expect("persist detached Claude session");
        state
            .sessions
            .remember_persisted_session(native_session)
            .await
            .expect("cache detached Claude session");
        unsafe {
            std::env::set_var("CLAUDE_TEST_SESSION_ID", &session_id);
        }

        let prompt = format!("AC-023 detached turn {index}");
        let session = state
            .start_agent_session(
                Provider::Claude,
                project.display().to_string(),
                prompt.clone(),
                Some(session_id.clone()),
                None,
                effort.map(str::to_string),
                mode.map(str::to_string),
                None,
                None,
                runtime,
                (runtime == ChatRuntime::IoGateway).then(|| gateway_config.clone()),
                Some("user-1".into()),
            )
            .await
            .expect("detached Claude turn starts");
        assert_eq!(session.id, session_id, "keep the imported Claude UUID");
        assert_eq!(session.runtime, Some(runtime));
        timeout(Duration::from_secs(5), async {
            loop {
                if !state
                    .sessions
                    .get(&session_id)
                    .await
                    .expect("chat session")
                    .active
                {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fake Claude turn finishes");
        let messages = state
            .sessions
            .messages_including_external(&session_id)
            .await
            .expect("read detached Claude transcript");
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == MessageRole::User && message.content == prompt)
                .count(),
            1,
            "each detached prompt is appended once"
        );
        assert_eq!(
            messages
                .iter()
                .filter(|message| {
                    message.role == MessageRole::Assistant
                        && message.content == "AC-023 fixture reply"
                })
                .count(),
            1,
            "each detached fixture reply appears once"
        );
    }

    let launch_log =
        std::fs::read_to_string(&capture).expect("fake Claude recorded all detached launches");
    let launches = launch_log
        .lines()
        .map(|line| {
            let fields = line.split('\t').collect::<Vec<_>>();
            assert_eq!(fields.len(), 4, "captured route-safe fields only: {line:?}");
            (fields[0], fields[1], fields[2], fields[3])
        })
        .collect::<Vec<_>>();
    assert_eq!(launches.len(), case_count);

    for (launch, expected_id) in launches.iter().zip(&expected_session_ids) {
        assert!(
            launch.0.contains(&format!("--resume {expected_id}")),
            "resume the same Claude UUID {expected_id}: {:?}",
            launch.0
        );
    }
    assert!(
        launches[0].0.contains("--permission-mode plan"),
        "args: {:?}",
        launches[0].0
    );
    assert!(
        launches[0].0.contains("--effort high"),
        "args: {:?}",
        launches[0].0
    );
    assert_eq!(launches[0].1, "", "Native CLI has no Gateway endpoint");
    assert_eq!(launches[0].2, "absent", "Native CLI has no Gateway key");

    assert!(
        !launches[1].0.contains("--permission-mode"),
        "args: {:?}",
        launches[1].0
    );
    assert!(
        !launches[1].0.contains("--effort"),
        "args: {:?}",
        launches[1].0
    );
    assert_eq!(launches[1].1, "", "Native CLI has no Gateway endpoint");

    assert!(
        launches[2].0.contains("--resume"),
        "args: {:?}",
        launches[2].0
    );
    assert!(
        launches[2].0.contains("--permission-mode acceptEdits"),
        "args: {:?}",
        launches[2].0
    );
    assert!(
        launches[2].0.contains("--effort low"),
        "args: {:?}",
        launches[2].0
    );
    assert!(
        launches[2]
            .0
            .contains("--setting-sources user,project,local"),
        "args: {:?}",
        launches[2].0
    );
    assert_eq!(launches[2].1, "https://gateway.fixture/v1");
    assert_eq!(launches[2].2, "present");
    assert_eq!(launches[2].3, "present");

    assert!(
        !launches[3].0.contains("--permission-mode"),
        "args: {:?}",
        launches[3].0
    );
    assert!(
        !launches[3].0.contains("--effort"),
        "args: {:?}",
        launches[3].0
    );
    assert!(
        launches[3]
            .0
            .contains("--setting-sources user,project,local"),
        "args: {:?}",
        launches[3].0
    );
    assert_eq!(launches[3].1, "https://gateway.fixture/v1");
    assert_eq!(launches[3].2, "present");

    drop(state);
    std::fs::remove_dir_all(root).expect("remove isolated AC-023 test directory");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn ac_001_native_claude_turn_and_abort_make_transcripts_resume_visible() {
    assert_claude_turn_and_abort_make_transcripts_resume_visible(ChatRuntime::NativeCli).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn gateway_claude_turn_and_abort_make_transcripts_resume_visible() {
    assert_claude_turn_and_abort_make_transcripts_resume_visible(ChatRuntime::IoGateway).await;
}

#[cfg(unix)]
async fn assert_claude_turn_and_abort_make_transcripts_resume_visible(runtime: ChatRuntime) {
    let _environment_lock = ENVIRONMENT_LOCK.lock().expect("environment lock");
    use std::os::unix::fs::PermissionsExt;

    let (mut state, root, project) = temporary_app_state("claude-resume-runtime").await;
    state.sessions.external_home = Arc::new(root.clone());
    let script = root.join("fake-claude-resume.sh");
    let project_path = project.display().to_string();
    let claude_config_path = root.join(".claude").display().to_string();
    let script_body = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ] || [ "$1" = "--permission-prompts" ] || [ "$1" = "--disallowedTools" ]; then
  echo 'Claude Code v2.1.335'
  exit 0
fi
encoded_project=$(printf '%s' "$PWD" | tr '/' '-')
transcript="{claude_config_path}/projects/$encoded_project/$CLAUDE_TEST_SESSION_ID.jsonl"
mkdir -p "$(dirname "$transcript")" || exit 10
printf '{{"type":"user","sessionId":"%s","cwd":"{project_path}","timestamp":"2026-12-09T12:00:00Z","entrypoint":"sdk-cli","uuid":"user-1","message":{{"role":"user","content":"Workbench prompt"}}}}\n' "$CLAUDE_TEST_SESSION_ID" > "$transcript"
printf '{{"type":"assistant","sessionId":"%s","cwd":"{project_path}","timestamp":"2026-12-09T12:00:01Z","entrypoint":"sdk-cli","message":{{"role":"assistant","content":[{{"type":"text","text":"Resume fixture answer"}}]}}}}\n' "$CLAUDE_TEST_SESSION_ID" >> "$transcript"
printf '{{"type":"system","subtype":"init","session_id":"%s"}}\n' "$CLAUDE_TEST_SESSION_ID"
if [ "$CLAUDE_TEST_ABORT" = "1" ]; then sleep 30; exit 0; fi
printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Resume fixture answer"}}]}}}}'
printf '%s\n' '{{"type":"result","subtype":"success","result":"Resume fixture answer"}}'
"#
    );
    std::fs::write(&script, script_body).expect("fake Claude script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make fake Claude executable");

    let keys = [
        "IO_WORKBENCH_CLAUDE_COMMAND",
        "IO_WORKBENCH_CLAUDE_ARGS_JSON",
        "IO_WORKBENCH_AGENT_ARGS_JSON",
        "CLAUDE_TEST_SESSION_ID",
        "CLAUDE_TEST_ABORT",
    ];
    let previous = keys.map(|key| (key, std::env::var_os(key)));
    let native_id = Uuid::new_v4().to_string();
    unsafe {
        std::env::set_var("IO_WORKBENCH_CLAUDE_COMMAND", &script);
        std::env::remove_var("IO_WORKBENCH_CLAUDE_ARGS_JSON");
        std::env::remove_var("IO_WORKBENCH_AGENT_ARGS_JSON");
        std::env::set_var("CLAUDE_TEST_SESSION_ID", &native_id);
        std::env::set_var("CLAUDE_TEST_ABORT", "0");
    }

    let session = state
        .start_agent_session(
            Provider::Claude,
            project_path,
            "Workbench prompt",
            None,
            None,
            None,
            None,
            None,
            None,
            runtime,
            (runtime == ChatRuntime::IoGateway).then(|| DirectAiRuntimeConfig {
                base_url: "https://gateway.fixture/v1".into(),
                api_key: "resume-fixture-key".into(),
                max_tokens: None,
            }),
            Some("user-1".to_string()),
        )
        .await
        .expect("Claude session starts");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !state.sessions.get(&session.id).await.unwrap().active {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Claude turn finishes");

    let transcript = root
        .join(".claude/projects")
        .join(project.display().to_string().replace('/', "-"))
        .join(format!("{native_id}.jsonl"));
    let read_entrypoints = |path: &std::path::Path| {
        std::fs::read_to_string(path)
            .expect("fake Claude wrote transcript")
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).expect("valid JSONL row")["entrypoint"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(read_entrypoints(&transcript), ["cli", "cli"]);
    assert_eq!(
        state
            .sessions
            .get(&session.id)
            .await
            .unwrap()
            .native_session_id
            .as_deref(),
        Some(native_id.as_str())
    );
    assert!(
        state
            .sessions
            .messages(&session.id)
            .expect("session messages")
            .iter()
            .any(|message| message.content == "Resume fixture answer")
    );

    let aborted_native_id = Uuid::new_v4().to_string();
    unsafe {
        std::env::set_var("CLAUDE_TEST_SESSION_ID", &aborted_native_id);
        std::env::set_var("CLAUDE_TEST_ABORT", "1");
    }
    let aborted_session = state
        .start_agent_session(
            Provider::Claude,
            project.display().to_string(),
            "Abort this fixture turn",
            None,
            None,
            None,
            None,
            None,
            None,
            runtime,
            (runtime == ChatRuntime::IoGateway).then(|| DirectAiRuntimeConfig {
                base_url: "https://gateway.fixture/v1".into(),
                api_key: "resume-fixture-key".into(),
                max_tokens: None,
            }),
            Some("user-1".to_string()),
        )
        .await
        .expect("second Claude session starts");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if state
                .sessions
                .get(&aborted_session.id)
                .await
                .unwrap()
                .native_session_id
                .as_deref()
                == Some(aborted_native_id.as_str())
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("aborted transcript session id is captured");
    assert!(
        state
            .abort_agent_session(Provider::Claude, &aborted_session.id)
            .await
            .expect("abort request")
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !state
                .sessions
                .get(&aborted_session.id)
                .await
                .unwrap()
                .active
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("aborted Claude process is reaped");
    let aborted_transcript = root
        .join(".claude/projects")
        .join(project.display().to_string().replace('/', "-"))
        .join(format!("{aborted_native_id}.jsonl"));
    assert_eq!(read_entrypoints(&aborted_transcript), ["cli", "cli"]);

    unsafe {
        for (key, value) in previous {
            if let Some(value) = value {
                std::env::set_var(key, value);
            } else {
                std::env::remove_var(key);
            }
        }
    }
    std::fs::remove_dir_all(root).expect("remove test root");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn ac_022_attached_native_claude_accepts_defaults_and_rejects_overrides_without_append() {
    let _environment_lock = ENVIRONMENT_LOCK.lock().expect("environment lock");
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (mut state, root, project) = temporary_app_state("claude-attached-settings").await;
    let config_dir = root.join("claude-config");
    let bridge_dir = root.join("bridge-registry");
    std::fs::create_dir_all(&config_dir).expect("Claude config dir");
    state.sessions.external_home = Arc::new(root.clone());

    let keys = ["CLAUDE_CONFIG_DIR", "IO_WORKBENCH_CLAUDE_BRIDGE_DIR"];
    let previous = keys.map(|key| (key, std::env::var_os(key)));
    unsafe {
        std::env::set_var("CLAUDE_CONFIG_DIR", &config_dir);
        std::env::set_var("IO_WORKBENCH_CLAUDE_BRIDGE_DIR", &bridge_dir);
    }

    let native_id = Uuid::new_v4().to_string();
    let project_key = project.display().to_string().replace('/', "-");
    let transcript = config_dir
        .join("projects")
        .join(project_key)
        .join(format!("{native_id}.jsonl"));
    std::fs::create_dir_all(transcript.parent().expect("transcript parent"))
        .expect("transcript directory");
    let entries = [
        serde_json::json!({"type":"user","sessionId":native_id,"cwd":project,"message":{"role":"user","content":"before Workbench"}}),
        serde_json::json!({"type":"api-request-route","sessionId":native_id,"provider":"anthropic","credential":"login"}),
        serde_json::json!({"type":"assistant","sessionId":native_id,"cwd":project,"message":{"role":"assistant","model":"claude-sonnet-4-5","content":"previous reply"}}),
    ];
    std::fs::write(
        &transcript,
        format!(
            "{}\n",
            entries
                .iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .expect("seed isolated Claude transcript");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake Claude bridge");
    let address = listener.local_addr().expect("bridge address");
    let submissions = Arc::new(AtomicUsize::new(0));
    let read_session = native_id.clone();
    let submit_counter = submissions.clone();
    let app = axum::Router::new()
        .route(
            "/read",
            axum::routing::post(move || {
                let session_id = read_session.clone();
                async move {
                    axum::Json(serde_json::json!({
                        "sessionId": session_id,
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
                move |axum::Json(request): axum::Json<claude_bridge::Submission>| {
                    let counter = submit_counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        axum::Json(claude_bridge::Submission {
                            id: request.id,
                            prompt: request.prompt,
                            status: "completed".into(),
                            turn_id: Some("fixture-turn-1".into()),
                            user_message_id: Some("fixture-user-1".into()),
                            output: "Attached Claude fixture reply".into(),
                            answer: "Attached Claude fixture reply".into(),
                            ..Default::default()
                        })
                    }
                },
            ),
        );
    let bridge_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let manifest_dir = bridge_dir.join(&native_id);
    std::fs::create_dir_all(&manifest_dir).expect("bridge registry directory");
    let manifest_path = manifest_dir.join("connection.json");
    let manifest = claude_bridge::Manifest {
        protocol: 1,
        session_id: native_id.clone(),
        cwd: project.canonicalize().expect("canonical project path"),
        url: format!("http://{address}"),
        token: "isolated-fixture-token".into(),
        instance: "isolated-fixture-instance".into(),
        pid: std::process::id(),
    };
    std::fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("encode bridge manifest"),
    )
    .expect("write bridge manifest");
    std::fs::set_permissions(&manifest_path, std::fs::Permissions::from_mode(0o600))
        .expect("make bridge manifest private");

    let session = state
        .start_agent_session(
            Provider::Claude,
            project.display().to_string(),
            "Workbench normal turn",
            Some(native_id.clone()),
            None,
            None,
            None,
            None,
            None,
            ChatRuntime::NativeCli,
            None,
            Some("user-1".into()),
        )
        .await
        .expect("normal attached Claude turn is accepted");
    assert_eq!(session.id, native_id, "continue the same Claude UUID");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if !state.sessions.get(&native_id).await.expect("session").active {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("attached Claude fixture turn completes");
    let before_rejections = state
        .sessions
        .messages_including_external(&native_id)
        .await
        .expect("messages before explicit override checks");
    assert_eq!(
        before_rejections
            .iter()
            .filter(|message| {
                message.role == MessageRole::User && message.content == "Workbench normal turn"
            })
            .count(),
        1,
        "the accepted prompt appears once"
    );
    assert_eq!(
        before_rejections
            .iter()
            .filter(|message| message.content == "Attached Claude fixture reply")
            .count(),
        1,
        "the accepted reply appears once"
    );
    let message_ids_before_rejections = before_rejections
        .iter()
        .map(|message| message.id.clone())
        .collect::<Vec<_>>();

    let unsupported_overrides = [
        (Some("default".to_string()), None, None),
        (None, Some(false), None),
        (None, None, Some(false)),
    ];
    for (index, (mode, thinking, fast)) in unsupported_overrides.into_iter().enumerate() {
        let error = state
            .start_agent_session(
                Provider::Claude,
                project.display().to_string(),
                format!("Unsupported override prompt {index}"),
                Some(native_id.clone()),
                None,
                None,
                mode,
                thinking,
                fast,
                ChatRuntime::NativeCli,
                None,
                Some("user-1".into()),
            )
            .await
            .expect_err("attached native Claude rejects deliberate overrides");
        assert!(
            error.to_string().contains("no message was sent"),
            "clear recoverable error: {error}"
        );
        assert_eq!(
            submissions.load(Ordering::SeqCst),
            1,
            "rejected prompts never reach the bridge"
        );
        let after_rejection = state
            .sessions
            .messages_including_external(&native_id)
            .await
            .expect("messages after explicit override rejection");
        assert_eq!(
            after_rejection
                .iter()
                .map(|message| message.id.clone())
                .collect::<Vec<_>>(),
            message_ids_before_rejections,
            "rejected prompt {index} is not appended or resent"
        );
    }

    bridge_task.abort();
    drop(state);
    unsafe {
        for (key, value) in previous {
            if let Some(value) = value {
                std::env::set_var(key, value);
            } else {
                std::env::remove_var(key);
            }
        }
    }
    std::fs::remove_dir_all(root).expect("remove isolated Claude bridge fixture");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn claude_streaming_cli_delivers_and_acknowledges_active_steer() {
    let _environment_lock = ENVIRONMENT_LOCK.lock().expect("environment lock");
    use std::os::unix::fs::PermissionsExt;

    let (state, root, project) = temporary_app_state("claude-steering-runtime").await;
    let script = root.join("fake-claude.sh");
    let input_log = root.join("claude-input.ndjson");
    std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = \"--version\" ]; then echo 'Claude Code v2.1.335'; exit 0; fi\n\
                 printf '%s\\n' \"$*\" > \"{}-args\"\n\
                 IFS= read -r initial || exit 2\n\
                 printf '%s\\n' \"$initial\" >> \"{}\"\n\
                 initial_uuid=$(printf '%s\\n' \"$initial\" | sed -E 's/.*\"uuid\":\"([^\"]+)\".*/\\1/')\n\
                 printf '{{\"type\":\"user\",\"uuid\":\"%s\",\"isReplay\":true,\"message\":{{\"role\":\"user\",\"content\":[]}}}}\\n' \"$initial_uuid\"\n\
                 printf '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Working\"}}]}}}}\\n'\n\
                 IFS= read -r steer || exit 3\n\
                 printf '%s\\n' \"$steer\" >> \"{}\"\n\
                 steer_uuid=$(printf '%s\\n' \"$steer\" | sed -E 's/.*\"uuid\":\"([^\"]+)\".*/\\1/')\n\
                 printf '{{\"type\":\"user\",\"uuid\":\"%s\",\"isReplay\":true,\"message\":{{\"role\":\"user\",\"content\":[]}}}}\\n' \"$steer_uuid\"\n\
                 printf '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"Steered final\",\"queued_turn_count\":0}}\\n'\n",
                input_log.display(),
                input_log.display(),
                input_log.display(),
            ),
        )
        .expect("fake Claude script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make fake Claude executable");

    let keys = [
        "IO_WORKBENCH_CLAUDE_COMMAND",
        "IO_WORKBENCH_CLAUDE_ARGS_JSON",
        "IO_WORKBENCH_AGENT_ARGS_JSON",
    ];
    let previous = keys.map(|key| (key, std::env::var_os(key)));
    unsafe {
        std::env::set_var("IO_WORKBENCH_CLAUDE_COMMAND", &script);
        std::env::remove_var("IO_WORKBENCH_CLAUDE_ARGS_JSON");
        std::env::remove_var("IO_WORKBENCH_AGENT_ARGS_JSON");
    }

    let session = state
        .start_agent_session(
            Provider::Claude,
            project.display().to_string(),
            "Initial prompt",
            None,
            None,
            None,
            None,
            None,
            None,
            ChatRuntime::NativeCli,
            None,
            Some("user-1".to_string()),
        )
        .await
        .expect("Claude session starts");

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if std::fs::read_to_string(&input_log)
                .is_ok_and(|contents| contents.lines().count() >= 1)
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake CLI receives initial message");

    state
        .steer_claude_session_prompt(&session.id, "steer-request", "Change direction")
        .await
        .expect("Claude acknowledges steered message");

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !state.sessions.get(&session.id).await.unwrap().active {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Claude turn finishes");

    let messages = state
        .sessions
        .messages(&session.id)
        .expect("session messages");
    assert!(messages.iter().any(|message| {
        message.role == MessageRole::Assistant && message.content == "Steered final"
    }));
    let inputs = std::fs::read_to_string(&input_log).expect("recorded stream input");
    let messages = inputs
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("valid stream input"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 2, "input log: {inputs}");
    assert_eq!(messages[0]["message"]["content"], "Initial prompt");
    assert!(messages[0].get("priority").is_none());
    assert_eq!(messages[1]["message"]["content"], "Change direction");
    assert_eq!(messages[1]["priority"], "now");
    assert_eq!(messages[1]["origin"]["kind"], "human");

    unsafe {
        for (key, value) in previous {
            if let Some(value) = value {
                std::env::set_var(key, value);
            } else {
                std::env::remove_var(key);
            }
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn claude_and_gemini_keep_native_slash_commands_unchanged() {
    for provider in [Provider::Claude, Provider::Gemini] {
        for prompt in ["/compact preserve decisions", "/goal review this project"] {
            assert_eq!(resolve_cli_slash_prompt(provider, prompt).unwrap(), prompt);
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn claude_goal_command_reaches_the_native_cli_unchanged() {
    let _environment_lock = ENVIRONMENT_LOCK.lock().expect("environment lock");
    use std::os::unix::fs::PermissionsExt;

    let (state, root, project) = temporary_app_state("claude-goal-command").await;
    let script = root.join("fake-claude.sh");
    let input_log = root.join("claude-input.ndjson");
    let gateway_env_log = root.join("claude-gateway-env.log");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Claude Code v2.1.341'; exit 0; fi\n\
             test \"${{ANTHROPIC_BASE_URL:-}}\" = \"https://gateway.fixture/claude\" && echo base-url-ok >> \"{}\"\n\
             test \"${{ANTHROPIC_API_KEY:-}}\" = \"fixture-claude-secret\" && echo api-key-ok >> \"{}\"\n\
             test \"${{ANTHROPIC_AUTH_TOKEN:-}}\" = \"fixture-claude-secret\" && echo auth-token-ok >> \"{}\"\n\
             test -z \"${{CLAUDE_CODE_OAUTH_TOKEN:-}}\" && echo oauth-removed >> \"{}\"\n\
             IFS= read -r initial || exit 2\n\
             printf '%s\\n' \"$initial\" >> \"{}\"\n\
             initial_uuid=$(printf '%s\\n' \"$initial\" | sed -E 's/.*\\\"uuid\\\":\\\"([^\\\"]+)\\\".*/\\1/')\n\
             printf '{{\"type\":\"user\",\"uuid\":\"%s\",\"isReplay\":true,\"message\":{{\"role\":\"user\",\"content\":[]}}}}\\n' \"$initial_uuid\"\n\
             printf '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"Fake CLI completed\",\"queued_turn_count\":0}}\\n'\n",
            gateway_env_log.display(),
            gateway_env_log.display(),
            gateway_env_log.display(),
            gateway_env_log.display(),
            input_log.display(),
        ),
    )
    .expect("fake Claude script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make fake Claude executable");

    let keys = [
        "IO_WORKBENCH_CLAUDE_COMMAND",
        "IO_WORKBENCH_CLAUDE_ARGS_JSON",
        "IO_WORKBENCH_AGENT_ARGS_JSON",
    ];
    let previous = keys.map(|key| (key, std::env::var_os(key)));
    unsafe {
        std::env::set_var("IO_WORKBENCH_CLAUDE_COMMAND", &script);
        std::env::remove_var("IO_WORKBENCH_CLAUDE_ARGS_JSON");
        std::env::remove_var("IO_WORKBENCH_AGENT_ARGS_JSON");
    }

    let prompt = "/goal review this project";
    let session = state
        .start_agent_session(
            Provider::Claude,
            project.display().to_string(),
            prompt,
            None,
            None,
            None,
            None,
            None,
            None,
            ChatRuntime::NativeCli,
            None,
            Some("user-1".to_string()),
        )
        .await
        .expect("Claude session starts");
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !state.sessions.get(&session.id).await.unwrap().active {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake Claude turn finishes");

    let input: Value = std::fs::read_to_string(&input_log)
        .expect("fake CLI captured its input")
        .lines()
        .next()
        .and_then(|line| serde_json::from_str(line).ok())
        .expect("Claude receives a streaming input message");
    assert_eq!(input["message"]["content"], prompt);
    let messages = state
        .sessions
        .messages(&session.id)
        .expect("session messages");
    assert!(
        messages
            .iter()
            .any(|message| { message.role == MessageRole::User && message.content == prompt })
    );

    let gateway_prompt = "/goal review through IO Gateway";
    let gateway_session = state
        .start_agent_session(
            Provider::Claude,
            project.display().to_string(),
            gateway_prompt,
            None,
            Some("sonnet".into()),
            None,
            None,
            None,
            None,
            ChatRuntime::IoGateway,
            Some(crate::DirectAiRuntimeConfig {
                base_url: "https://gateway.fixture/claude".into(),
                api_key: "fixture-claude-secret".into(),
                max_tokens: None,
            }),
            Some("user-1".to_string()),
        )
        .await
        .expect("Gateway Claude session starts");
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !state.sessions.get(&gateway_session.id).await.unwrap().active {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake Gateway Claude turn finishes");
    let inputs = std::fs::read_to_string(&input_log)
        .expect("fake CLI captured both routes")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("valid Claude input"))
        .collect::<Vec<_>>();
    assert_eq!(inputs[0]["message"]["content"], prompt);
    assert_eq!(inputs[1]["message"]["content"], gateway_prompt);
    let gateway_env = std::fs::read_to_string(&gateway_env_log).unwrap_or_default();
    for marker in ["base-url-ok", "api-key-ok", "auth-token-ok", "oauth-removed"] {
        assert!(gateway_env.lines().any(|line| line == marker), "missing {marker}");
    }
    assert!(!gateway_env.contains("fixture-claude-secret"));
    let gateway_messages = state
        .sessions
        .messages(&gateway_session.id)
        .expect("Gateway session messages");
    assert!(gateway_messages
        .iter()
        .any(|message| message.role == MessageRole::User && message.content == gateway_prompt));

    unsafe {
        for (key, value) in previous {
            if let Some(value) = value {
                std::env::set_var(key, value);
            } else {
                std::env::remove_var(key);
            }
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_expands_custom_slash_prompts_for_headless_exec() {
    let root =
        std::env::temp_dir().join(format!("iowb-codex-slash-prompt-{}", uuid::Uuid::new_v4()));
    let prompts = root.join("prompts");
    std::fs::create_dir_all(&prompts).expect("prompt directory");
    std::fs::write(
        prompts.join("draftpr.md"),
        "---\ndescription: Draft a PR\n---\nReview $1 for $FOCUS. Args: $ARGUMENTS. Cost: $$5.",
    )
    .expect("custom prompt");

    let expanded = resolve_codex_slash_prompt(
        "/prompts:draftpr src/lib.rs FOCUS=\"error handling\"",
        Some(&root),
    )
    .expect("slash prompt expands");

    assert_eq!(
        expanded,
        "Review src/lib.rs for error handling. Args: src/lib.rs FOCUS=\"error handling\". Cost: $5."
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_slash_skill_uses_headless_skill_mention() {
    let root =
        std::env::temp_dir().join(format!("iowb-codex-slash-skill-{}", uuid::Uuid::new_v4()));
    let skill = root.join("skills").join("security-review");
    std::fs::create_dir_all(&skill).expect("skill directory");
    std::fs::write(skill.join("SKILL.md"), "# Security review").expect("skill");

    assert_eq!(
        resolve_codex_slash_prompt("/security-review staged changes", Some(&root)).unwrap(),
        "$security-review staged changes"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_bypass_uses_bypass_flag() {
    let args = default_agent_args_with(Provider::Codex, "hi", Some("bypass"), None, None, None);
    eprintln!("codex bypass args: {:?}", args);
    assert!(args.contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
}

#[test]
fn codex_proxy_model_uses_isolated_gateway_cli_provider() {
    let args = default_agent_args_with(
        Provider::Codex,
        "hi",
        None,
        Some("medium"),
        None,
        Some("agw:claude-opus-4-6-thinking"),
    );
    eprintln!("codex proxy model args: {:?}", args);
    assert!(args.contains(&"--model".to_string()));
    assert!(args.contains(&"agw:claude-opus-4-6-thinking".to_string()));
    assert!(args.iter().any(|a| a == "model_provider=iowb_gateway"));
    assert!(!args.iter().any(|a| a == "model_provider=openai"));
}

#[test]
fn codex_minimax_alias_uses_isolated_gateway_cli_provider() {
    let args = default_agent_args_with(
        Provider::Codex,
        "hi",
        None,
        Some("medium"),
        None,
        Some("min:MiniMax-M3"),
    );
    assert!(args.iter().any(|arg| arg == "--model"));
    assert!(args.iter().any(|arg| arg == "model_provider=iowb_gateway"));
    assert!(!args.iter().any(|arg| arg == "model_provider=openai"));
    assert!(args.iter().any(|arg| arg == "min:MiniMax-M3"));
    assert!(!args.iter().any(|arg| arg == "model_provider=minimax"));
}

#[test]
fn codex_effort_uses_reasoning_config_without_forcing_an_old_model() {
    let args = default_agent_args_with(Provider::Codex, "hi", None, Some("medium"), None, None);
    assert!(!args.iter().any(|arg| arg == "model_provider=aiproxy"));
    assert!(!args.iter().any(|arg| arg.starts_with("model_provider=")));
    assert!(!args.iter().any(|arg| arg == "--model"));
    assert!(
        args.windows(2)
            .any(|pair| { pair == ["-c", "model_reasoning_effort=\"medium\""] })
    );

    let thinking_args = default_agent_args_with(
        Provider::Codex,
        "hi",
        None,
        Some("medium"),
        Some(true),
        None,
    );
    assert!(
        thinking_args
            .windows(2)
            .any(|pair| { pair == ["-c", "model_reasoning_effort=\"medium\""] })
    );
    assert!(!thinking_args.iter().any(|arg| arg == "--reasoning-effort"));
}

#[test]
fn codex_extended_efforts_are_forwarded_without_downgrade() {
    for effort in ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"] {
        let args = default_agent_args_with(
            Provider::Codex,
            "hi",
            None,
            Some(effort),
            Some(true),
            Some("gpt-5.6++"),
        );
        let expected = format!("model_reasoning_effort=\"{effort}\"");
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-c", expected.as_str()])
        );
        assert_eq!(
            args.iter()
                .filter(|arg| arg.starts_with("model_reasoning_effort="))
                .count(),
            1
        );
    }
}

#[test]
fn codex_unprefixed_model_uses_local_cli_provider() {
    let args = default_agent_args_with(Provider::Codex, "hi", None, None, None, Some("gpt-5.4"));
    eprintln!("codex real model args: {:?}", args);
    assert!(args.contains(&"gpt-5.4".to_string()));
    assert!(!args.iter().any(|a| a == "model_provider=aiproxy"));
    assert!(!args.iter().any(|arg| arg.starts_with("model_provider=")));
    assert!(args.contains(&"--skip-git-repo-check".to_string()));
}

#[test]
fn codex_legacy_model_is_ignored_for_local_cli() {
    let args =
        default_agent_args_with(Provider::Codex, "hi", None, None, None, Some("gpt-5-codex"));

    assert!(!args.iter().any(|arg| arg == "--model"));
    assert!(!args.iter().any(|arg| arg == "gpt-5-codex"));
    assert!(!args.iter().any(|arg| arg == "model_provider=aiproxy"));
    assert!(!args.iter().any(|arg| arg.starts_with("model_provider=")));
}

#[test]
fn gateway_model_routes_by_model_family_for_claude_and_gemini_selection() {
    assert_eq!(
        effective_agent_command_provider(Provider::Claude, Some("cod:gpt-5.5")),
        Provider::Codex
    );
    assert_eq!(
        effective_agent_command_provider(Provider::Gemini, Some("agw:gemini-3.6-flash-medium")),
        Provider::Gemini
    );
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("cod:gpt-5.5")
    ));
    assert!(should_use_direct_ai_gateway_runtime(
        Provider::Gemini,
        Some("agw:gemini-3.6-flash-medium")
    ));
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("cld:claude-haiku-4-5-20251001")
    ));
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("min:MiniMax-M3")
    ));
    assert!(should_force_claude_cli_io_gateway(
        Provider::Claude,
        Some("gateway:claude-haiku-4-5-20251001")
    ));
    assert!(should_force_claude_cli_io_gateway(
        Provider::Claude,
        Some("min:MiniMax-M3")
    ));
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        Some("claude-sonnet-4-5")
    ));
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Claude,
        None
    ));
    assert!(!should_use_direct_ai_gateway_runtime(
        Provider::Codex,
        Some("cod:gpt-5.5")
    ));
    assert!(should_force_codex_cli_io_gateway(Some("cod:gpt-5.5")));
    let args = default_agent_args_with(
        effective_agent_command_provider(Provider::Codex, Some("cod:gpt-5.5")),
        "hi",
        None,
        None,
        None,
        Some("cod:gpt-5.5"),
    );
    assert!(args.contains(&"exec".to_string()));
    assert!(args.contains(&"cod:gpt-5.5".to_string()));
    assert!(args.contains(&"--model".to_string()));
    assert!(args.iter().any(|a| a == "model_provider=iowb_gateway"));
    assert!(!args.iter().any(|a| a == "model_provider=openai"));
}

#[test]
fn codex_gateway_runtime_builds_complete_ephemeral_provider_config() {
    let mut args = default_agent_args_with_resume(
        Provider::Codex,
        "hi",
        None,
        None,
        None,
        None,
        Some("gpt-custom"),
        None,
        ChatRuntime::IoGateway,
    );
    apply_codex_cli_io_gateway_args(&mut args, "https://gateway.example.com/codex/");

    for expected in [
        "model_provider=iowb_gateway",
        "model_providers.iowb_gateway.name=\"IO Gateway\"",
        "model_providers.iowb_gateway.base_url=\"https://gateway.example.com/codex\"",
        "model_providers.iowb_gateway.env_key=\"IOWB_IO_GATEWAY_API_KEY\"",
        "model_providers.iowb_gateway.wire_api=\"responses\"",
    ] {
        assert!(args.iter().any(|arg| arg == expected), "args: {args:?}");
    }
}

#[test]
fn codex_gateway_unprefixed_sol_keeps_gateway_provider_and_fast_tier() {
    let mut args = default_agent_args_with_resume(
        Provider::Codex,
        "hi",
        None,
        Some("medium"),
        None,
        Some(true),
        Some("gpt-5.6-sol"),
        None,
        ChatRuntime::IoGateway,
    );
    apply_codex_cli_io_gateway_args(&mut args, "https://ai.qif.us/codex");

    let model_index = args
        .iter()
        .position(|arg| arg == "--model")
        .expect("model flag");
    assert_eq!(
        args.get(model_index + 1).map(String::as_str),
        Some("gpt-5.6-sol")
    );
    for expected in [
        "model_provider=iowb_gateway",
        "model_providers.iowb_gateway.base_url=\"https://ai.qif.us/codex\"",
        "features.fast_mode=true",
        "service_tier=\"fast\"",
    ] {
        assert!(args.iter().any(|arg| arg == expected), "args: {args:?}");
    }
}

#[test]
fn codex_gateway_provider_config_precedes_resume_positional() {
    let mut args = default_agent_args_with_resume(
        Provider::Codex,
        "continue",
        Some("bypass"),
        Some("medium"),
        None,
        None,
        Some("min:MiniMax-M3"),
        Some("native-session-id"),
        ChatRuntime::IoGateway,
    );
    apply_codex_cli_io_gateway_args(&mut args, "https://gateway.example.com/codex");

    let resume_index = args
        .iter()
        .position(|arg| arg == "resume")
        .expect("resume positional");
    for key in [
        "model_provider=",
        "model_providers.iowb_gateway.name=",
        "model_providers.iowb_gateway.base_url=",
        "model_providers.iowb_gateway.env_key=",
        "model_providers.iowb_gateway.wire_api=",
    ] {
        let config_index = args
            .iter()
            .position(|arg| arg.starts_with(key))
            .unwrap_or_else(|| panic!("missing {key} in {args:?}"));
        assert!(config_index < resume_index, "args: {args:?}");
    }
    assert_eq!(
        &args[resume_index..resume_index + 3],
        ["resume", "native-session-id", "continue"]
    );
}

#[test]
fn codex_fast_setting_selects_fast_or_standard_before_resume() {
    for (fast, expected_tier) in [(true, "\"fast\""), (false, "\"default\"")] {
        let args = default_agent_args_with_resume(
            Provider::Codex,
            "continue",
            None,
            Some("medium"),
            None,
            Some(fast),
            Some("cod:gpt-5.6-sol"),
            Some("native-session-id"),
            ChatRuntime::IoGateway,
        );

        let resume_index = args
            .iter()
            .position(|arg| arg == "resume")
            .expect("resume positional");
        let fast_feature_index = args
            .iter()
            .position(|arg| arg == "features.fast_mode=true")
            .unwrap_or_else(|| panic!("missing Fast feature override in {args:?}"));
        let tier = format!("service_tier={expected_tier}");
        let tier_index = args
            .iter()
            .position(|arg| arg == &tier)
            .unwrap_or_else(|| panic!("missing {tier} in {args:?}"));

        assert!(fast_feature_index < resume_index, "args: {args:?}");
        assert!(tier_index < resume_index, "args: {args:?}");
        assert_eq!(
            &args[resume_index..resume_index + 3],
            ["resume", "native-session-id", "continue"]
        );
    }
}

#[test]
fn codex_unspecified_fast_setting_inherits_cli_configuration() {
    let args = default_agent_args_with_resume(
        Provider::Codex,
        "hi",
        None,
        None,
        None,
        None,
        Some("gpt-5.6-sol"),
        None,
        ChatRuntime::NativeCli,
    );

    assert!(!args.iter().any(|arg| arg.starts_with("service_tier=")));
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("features.fast_mode="))
    );
}

#[test]
fn native_runtime_does_not_override_codex_provider() {
    let args = default_agent_args_with_resume(
        Provider::Codex,
        "hi",
        None,
        None,
        None,
        None,
        None,
        None,
        ChatRuntime::NativeCli,
    );

    assert!(!args.iter().any(|arg| arg.starts_with("model_provider=")));
    assert!(!args.iter().any(|arg| arg == "--model"));
}

#[test]
fn extracts_direct_ai_text_from_common_response_shapes() {
    let anthropic = serde_json::json!({
        "content": [{ "type": "text", "text": "hello" }]
    });
    assert_eq!(extract_direct_ai_response_text(&anthropic), "hello");

    let chat = serde_json::json!({
        "choices": [{ "message": { "content": "world" } }]
    });
    assert_eq!(extract_direct_ai_response_text(&chat), "world");

    let responses = serde_json::json!({
        "output": [{ "content": [{ "text": "done" }] }]
    });
    assert_eq!(extract_direct_ai_response_text(&responses), "done");
}

#[test]
fn extracts_direct_ai_stream_deltas_from_common_sse_shapes() {
    let chat = serde_json::json!({
        "choices": [{ "delta": { "content": "hel" } }]
    });
    assert_eq!(extract_direct_ai_stream_delta(&chat), "hel");

    let anthropic = serde_json::json!({
        "type": "content_block_delta",
        "delta": { "type": "text_delta", "text": "lo" }
    });
    assert_eq!(extract_direct_ai_stream_delta(&anthropic), "lo");

    let responses = serde_json::json!({
        "type": "response.output_text.delta",
        "delta": "!"
    });
    assert_eq!(extract_direct_ai_stream_delta(&responses), "!");
}

#[test]
fn direct_ai_display_chunks_round_trip_text() {
    let text = "alpha beta gamma\nSTREAM_MOBILE_LINE_1\nSTREAM_MOBILE_LINE_2\nunicode: cepat bisa";
    let chunks = direct_ai_display_chunks(text);
    assert!(chunks.len() > 1);
    assert_eq!(chunks.concat(), text);
}

#[test]
fn native_models_keep_selected_provider_runtime() {
    assert_eq!(
        effective_agent_command_provider(Provider::Claude, Some("claude-sonnet-4-5")),
        Provider::Claude
    );
    assert_eq!(
        effective_agent_command_provider(Provider::Gemini, Some("gemini-2.5-pro")),
        Provider::Gemini
    );
}

#[tokio::test(flavor = "current_thread")]
async fn replay_history_is_bounded_by_bytes() {
    let mut manager = AgentRuntimeManager::new(1);
    manager.max_replay_bytes = 900;
    let (abort_tx, _abort_rx) = oneshot::channel();
    let key = "codex:replay-test".to_string();
    manager
        .register(key.clone(), abort_tx)
        .await
        .expect("register run");
    let hub = WsHub::new();
    for sequence in 1..=4 {
        manager
            .publish(
                &hub,
                &key,
                WsServerEvent::Output {
                    provider: Provider::Codex,
                    session_id: "replay-test".to_string(),
                    response_id: Some("response-1".to_string()),
                    sequence: Some(sequence),
                    content: "x".repeat(400),
                    done: false,
                },
            )
            .await;
    }

    let replay = manager.replay_events().await;
    assert_eq!(replay.len(), 1);
    assert!(replay.iter().map(ws_event_estimated_bytes).sum::<usize>() <= manager.max_replay_bytes);
    assert!(matches!(
        replay.last(),
        Some(WsServerEvent::Output {
            sequence: Some(4),
            ..
        })
    ));
}

#[test]
fn looks_like_proxy_model_recognizes_known_prefixes() {
    assert!(looks_like_proxy_model("agw:claude-opus-4-6-thinking"));
    assert!(looks_like_proxy_model("cod:gpt-5.4-mini"));
    assert!(looks_like_proxy_model("AGW:foo"));
    assert!(looks_like_proxy_model("cld:claude-haiku-4-5-20251001"));
    assert!(looks_like_proxy_model("gem:gemini-2.5-pro"));
    assert!(looks_like_proxy_model("cop:gpt-4o"));
    assert!(looks_like_proxy_model("proxy:bar"));
    assert!(!looks_like_proxy_model("gpt-5-codex"));
    assert!(!looks_like_proxy_model("claude-sonnet-4-5"));
    assert!(!looks_like_proxy_model("o4-mini"));
    assert!(!looks_like_proxy_model("unknown:model"));
}

#[test]
fn server_id_is_persisted_per_config_directory() {
    let root = env::temp_dir().join(format!("iowb-server-id-{}", Uuid::new_v4()));
    let config_dir = root.join("config");
    let config = AppConfig {
        host: IpAddr::V4(Ipv4Addr::LOCALHOST),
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
    };

    let server_id = config.server_id();
    assert!(server_id.starts_with("iowb_"));
    assert_eq!(config.server_id(), server_id);
    assert!(config_dir.join("server-id").is_file());

    let second_config = AppConfig {
        config_dir: root.join("other-config"),
        database_path: root.join("other-config/test.db"),
        ..config
    };
    assert_ne!(second_config.server_id(), server_id);

    std::fs::remove_dir_all(root).expect("test config cleanup");
}
