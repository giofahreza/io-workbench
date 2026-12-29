use super::{
    AUTO_SESSION_TITLE_MAX_CHARS, ForkSessionRequest, ProcessInputRequest, ProcessStream,
    SessionLifetimeTokenUsage, SessionMode, SessionSpentTokenUsage, SessionSummary,
    TerminalPaneLayout, TerminalSplitDirection, WsClientCommand, WsServerEvent,
    gateway_model_namespace, is_gateway_model_id, session_title_from_prompt,
};
use chrono::{DateTime, Utc};
use serde_json::json;

#[test]
fn ac_020_shared_gateway_model_id_classifier_covers_known_namespaces() {
    for prefix in [
        "agw", "cod", "proxy", "gateway", "aiproxy", "cld", "gem", "cop", "ctm", "dsk", "glm",
        "grk", "min",
    ] {
        let model = format!("{prefix}:provider-model-4");
        assert!(is_gateway_model_id(&model), "{model}");
        assert_eq!(gateway_model_namespace(&model), Some(prefix));
    }
    assert_eq!(
        gateway_model_namespace("AGW:claude-sonnet-4-5"),
        Some("agw")
    );
    for model in [
        "claude-sonnet-4-5",
        "unknown:model-4",
        "agw:",
        "not-a-model",
    ] {
        assert!(!is_gateway_model_id(model), "{model}");
        assert_eq!(gateway_model_namespace(model), None, "{model}");
    }
}

#[test]
fn start_session_fast_round_trips_and_defaults_to_unspecified() {
    let enabled: WsClientCommand = serde_json::from_value(json!({
        "type": "start_session",
        "provider": "codex",
        "projectPath": "/tmp/project",
        "prompt": "ship it",
        "fast": true
    }))
    .expect("deserialize fast start session");
    match enabled {
        WsClientCommand::StartSession { fast, .. } => assert_eq!(fast, Some(true)),
        _ => panic!("expected start_session"),
    }

    let legacy: WsClientCommand = serde_json::from_value(json!({
        "type": "start_session",
        "provider": "codex",
        "projectPath": "/tmp/project",
        "prompt": "ship it"
    }))
    .expect("deserialize legacy start session");
    match legacy {
        WsClientCommand::StartSession { fast, .. } => assert_eq!(fast, None),
        _ => panic!("expected start_session"),
    }
}

#[test]
fn subscribe_chat_and_process_scopes_use_camel_case_and_default_empty() {
    let ordinary: WsClientCommand = serde_json::from_value(json!({
        "type": "subscribe",
        "topics": ["sessions"]
    }))
    .expect("deserialize ordinary subscription");
    match ordinary {
        WsClientCommand::Subscribe {
            topics,
            chat_session_ids,
            process_ids,
        } => {
            assert_eq!(topics, ["sessions"]);
            assert_eq!(chat_session_ids, None);
            assert_eq!(process_ids, None);
        }
        _ => panic!("expected subscribe"),
    }

    let mobile_scoped: WsClientCommand = serde_json::from_value(json!({
        "type": "subscribe",
        "topics": ["sessions"],
        "chatSessionIds": ["ordinary-session"]
    }))
    .expect("deserialize mobile-scoped subscription");
    match mobile_scoped {
        WsClientCommand::Subscribe {
            chat_session_ids, ..
        } => assert_eq!(chat_session_ids, Some(vec!["ordinary-session".to_string()])),
        _ => panic!("expected subscribe"),
    }

    let mobile_hidden: WsClientCommand = serde_json::from_value(json!({
        "type": "subscribe",
        "topics": ["sessions"],
        "chatSessionIds": []
    }))
    .expect("deserialize hidden mobile subscription");
    match mobile_hidden {
        WsClientCommand::Subscribe {
            chat_session_ids, ..
        } => assert_eq!(chat_session_ids, Some(Vec::new())),
        _ => panic!("expected subscribe"),
    }

    let terminal_replay: WsClientCommand = serde_json::from_value(json!({
        "type": "subscribe",
        "topics": ["processes"],
        "processIds": ["proc-terminal"]
    }))
    .expect("deserialize terminal replay subscription");
    match terminal_replay {
        WsClientCommand::Subscribe { process_ids, .. } => {
            assert_eq!(process_ids, Some(vec!["proc-terminal".to_string()]));
        }
        _ => panic!("expected subscribe"),
    }
}

#[test]
fn session_summary_serializes_explicit_fast_state() {
    let enabled = SessionSummary {
        fast: Some(true),
        ..Default::default()
    };
    let disabled = SessionSummary {
        fast: Some(false),
        ..Default::default()
    };
    let unspecified = SessionSummary::default();

    assert_eq!(
        serde_json::to_value(enabled).expect("serialize enabled")["fast"],
        true
    );
    assert_eq!(
        serde_json::to_value(disabled).expect("serialize disabled")["fast"],
        false
    );
    assert!(
        serde_json::to_value(unspecified)
            .expect("serialize unspecified")
            .get("fast")
            .is_none()
    );
}

#[test]
fn session_summary_serializes_native_session_id_in_camel_case() {
    let summary = SessionSummary {
        native_session_id: Some("native-1".to_string()),
        ..Default::default()
    };
    let value = serde_json::to_value(summary).expect("serialize session");
    assert_eq!(value["nativeSessionId"], "native-1");
}

#[test]
fn session_summary_serializes_spent_token_usage_scope_fields() {
    let summary = SessionSummary {
        spent_token_usage: Some(SessionSpentTokenUsage {
            whole_session: SessionLifetimeTokenUsage {
                total: 1_000,
                input: 700,
                output: 300,
                ..Default::default()
            },
            since_compact: Some(SessionLifetimeTokenUsage {
                total: 250,
                input: 175,
                output: 75,
                ..Default::default()
            }),
            compacted_at: Some(
                DateTime::parse_from_rfc3339("2026-08-16T00:00:00Z")
                    .expect("timestamp")
                    .with_timezone(&Utc),
            ),
        }),
        ..Default::default()
    };
    let value = serde_json::to_value(summary).expect("serialize session");
    assert_eq!(value["spentTokenUsage"]["wholeSession"]["total"], 1_000);
    assert_eq!(value["spentTokenUsage"]["sinceCompact"]["total"], 250);
    assert_eq!(
        value["spentTokenUsage"]["compactedAt"],
        "2026-08-16T00:00:00Z"
    );
}

#[test]
fn fork_session_request_defaults_to_non_replacing_and_accepts_edited_draft() {
    let legacy: ForkSessionRequest = serde_json::from_value(json!({
        "beforeMessageId": "message-1",
        "requestId": "request-1"
    }))
    .expect("legacy fork request");
    assert!(!legacy.replace);
    assert_eq!(legacy.draft_content, None);

    let replacement: ForkSessionRequest = serde_json::from_value(json!({
        "beforeMessageId": "message-1",
        "requestId": "request-2",
        "replace": true,
        "draftContent": "edited prompt"
    }))
    .expect("replacement fork request");
    assert!(replacement.replace);
    assert_eq!(replacement.draft_content.as_deref(), Some("edited prompt"));
}

#[test]
fn session_mode_parse_accepts_bypass_permissions_alias() {
    assert_eq!(
        SessionMode::parse(Some("bypass-permissions")),
        SessionMode::Bypass
    );
    assert_eq!(
        SessionMode::parse(Some("bypassPermissions")),
        SessionMode::Bypass
    );
}

#[test]
fn session_title_normalizes_multiline_unicode_prompt() {
    assert_eq!(
        session_title_from_prompt("  Build a café page\n\nwith responsive cards  "),
        Some("Build a café page with responsive cards".to_string())
    );
}

#[test]
fn session_title_truncates_by_unicode_characters() {
    let prompt = "界".repeat(110);
    assert_eq!(
        session_title_from_prompt(&prompt),
        Some(format!("{}...", "界".repeat(AUTO_SESSION_TITLE_MAX_CHARS)))
    );
}

#[test]
fn session_title_preserves_two_line_display_budget() {
    let prompt = "Design a compact mobile chat session list title that uses the full two line area before truncating";
    assert_eq!(session_title_from_prompt(prompt), Some(prompt.to_string()));
}

#[test]
fn session_title_replaces_inline_image_payload() {
    assert_eq!(
        session_title_from_prompt("![diagram.png](data:image/png;base64,QUJDRA==)"),
        Some("Attached image: diagram.png".to_string())
    );
    assert_eq!(
        session_title_from_prompt("Review this\n\n![screen](data:image/png;base64,QUJDRA==)"),
        Some("Review this Attached image: screen".to_string())
    );
}

#[test]
fn terminal_output_sequence_is_optional_for_legacy_peers() {
    let legacy = serde_json::json!({"type":"process_output", "processId":"terminal", "stream":"stdout", "data":"prompt"});
    let event: WsServerEvent = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), legacy);
    let event = WsServerEvent::ProcessOutput {
        process_id: "terminal".into(),
        stream: ProcessStream::Stdout,
        data: "prompt".into(),
        data_base64: None,
        sequence: Some(42),
        cwd: None,
        owner_user_id: None,
    };
    assert_eq!(serde_json::to_value(event).unwrap()["sequence"], 42);
}

#[test]
fn ac_004_terminal_input_and_output_keep_base64_byte_fields() {
    let input: ProcessInputRequest = serde_json::from_value(json!({
        "data": "�",
        "dataBase64": "AP8="
    }))
    .expect("decode byte-preserving terminal input");
    assert_eq!(input.data_base64.as_deref(), Some("AP8="));

    let output = WsServerEvent::ProcessOutput {
        process_id: "pane-process".into(),
        stream: ProcessStream::Stdout,
        data: "�".into(),
        data_base64: Some("AP8=".into()),
        sequence: Some(9),
        cwd: None,
        owner_user_id: Some("terminal-user".into()),
    };
    let encoded = serde_json::to_value(output).expect("encode terminal output");
    assert_eq!(encoded["dataBase64"], "AP8=");
    assert_eq!(encoded["sequence"], 9);
}

#[test]
fn terminal_output_can_include_a_changed_workspace_folder() {
    let output = WsServerEvent::ProcessOutput {
        process_id: "pane-process".into(),
        stream: ProcessStream::Stdout,
        data: "prompt".into(),
        data_base64: None,
        sequence: Some(10),
        cwd: Some("/workspace/project".into()),
        owner_user_id: Some("terminal-user".into()),
    };
    let encoded = serde_json::to_value(output).expect("encode terminal output");
    assert_eq!(encoded["cwd"], "/workspace/project");
}

#[test]
fn ac_002_terminal_split_layout_round_trips_with_arbitrary_precision() {
    let layout = TerminalPaneLayout::Split {
        direction: TerminalSplitDirection::Vertical,
        ratio: 0.5,
        first: Box::new(TerminalPaneLayout::Pane {
            pane_id: "pane-left".into(),
        }),
        second: Box::new(TerminalPaneLayout::Pane {
            pane_id: "pane-right".into(),
        }),
    };
    let encoded = serde_json::to_string(&layout).expect("encode split layout");
    let decoded: TerminalPaneLayout =
        serde_json::from_str(&encoded).expect("decode split layout with JSON number handling");
    assert_eq!(decoded, layout);
}
