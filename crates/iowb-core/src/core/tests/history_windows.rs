#[tokio::test(flavor = "current_thread")]
async fn history_descriptors_reuse_warm_cache_and_invalidate_rewrites() {
    let (state, root, project) = temporary_app_state("history-descriptor-cache").await;
    let session = state
        .sessions
        .create_or_update(
            Provider::Codex,
            project.display().to_string(),
            None,
            false,
            None,
            Some(ChatRuntime::NativeCli),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("session");
    let timestamp = Utc::now();
    let first = ChatMessage {
        id: "history-first".to_string(),
        role: MessageRole::User,
        content: "first prompt".to_string(),
        timestamp,
        metadata: Value::Null,
    };
    state
        .storage
        .append_message(&session.id, &first)
        .expect("first");
    let version = state.storage.message_history_version(&session.id).unwrap();
    let initial = state
        .sessions
        .stored_context_history(&session.id, None, &version)
        .await
        .unwrap()
        .unwrap();
    let warm = state
        .sessions
        .stored_context_history(&session.id, None, &version)
        .await
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&initial, &warm));
    assert_eq!(initial.len(), 1);

    let second = ChatMessage {
        id: "history-second".to_string(),
        timestamp: timestamp + chrono::Duration::seconds(1),
        content: "second prompt".to_string(),
        ..first.clone()
    };
    state.storage.append_message(&session.id, &second).unwrap();
    let appended_version = state.storage.message_history_version(&session.id).unwrap();
    assert_eq!(version.rewrite_revision, appended_version.rewrite_revision);
    let appended = state
        .sessions
        .stored_context_history(&session.id, None, &appended_version)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(appended.len(), 2);
    assert_eq!(initial.len(), 1);

    let backfill = ChatMessage {
        id: "history-backfill".to_string(),
        timestamp: timestamp - chrono::Duration::seconds(1),
        ..first.clone()
    };
    state
        .storage
        .append_message(&session.id, &backfill)
        .unwrap();
    let backfill_version = state.storage.message_history_version(&session.id).unwrap();
    let rebuilt = state
        .sessions
        .stored_context_history(&session.id, None, &backfill_version)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rebuilt.len(), 3);
    assert!(
        matches!(&rebuilt[0].source, ActiveContextMessageSource::Stored(id) if id == &backfill.id)
    );

    state
        .storage
        .replace_session_messages(&session.id, &[second])
        .unwrap();
    let replaced_version = state.storage.message_history_version(&session.id).unwrap();
    let replaced = state
        .sessions
        .stored_context_history(&session.id, None, &replaced_version)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replaced.len(), 1);
    assert!(
        matches!(&replaced[0].source, ActiveContextMessageSource::Stored(id) if id == "history-second")
    );
    drop(state);
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test(flavor = "current_thread")]
async fn external_history_cache_invalidates_when_file_changes_without_mtime_change() {
    let root = std::env::temp_dir().join(format!("iowb-external-cache-{}", Uuid::new_v4()));
    let project = root.join("project");
    let config_dir = root.join("config");
    std::fs::create_dir_all(&project).expect("project dir");
    std::fs::create_dir_all(&config_dir).expect("config dir");

    let native_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let rollout = root
        .join(".codex/sessions/2026/12/12")
        .join(format!("rollout-2026-12-12T00-00-00-{native_id}.jsonl"));
    std::fs::create_dir_all(rollout.parent().expect("rollout parent")).expect("rollout dir");
    let initial_lines = [
        serde_json::json!({
            "timestamp": now,
            "type": "session_meta",
            "payload": {"id": native_id, "cwd": project, "thread_source": "user"}
        }),
        serde_json::json!({
            "timestamp": now,
            "type": "event_msg",
            "payload": {"type": "user_message", "message": "first prompt", "kind": "plain"}
        }),
        serde_json::json!({
            "timestamp": now,
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "first answer"}]
            }
        }),
    ];
    std::fs::write(
        &rollout,
        initial_lines
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("initial rollout");

    let original_modified = std::fs::metadata(&rollout)
        .expect("initial metadata")
        .modified()
        .expect("initial modified time");
    let storage = Storage::open(config_dir.join("test.db")).expect("storage");
    let session_id = format!("new-session-{}", Uuid::new_v4());
    storage
        .upsert_session(&SessionSummary {
            id: session_id.clone(),
            provider: Provider::Codex,
            external: false,
            project_path: project.display().to_string(),
            title: "Mapped native Codex session".to_string(),
            last_activity: now,
            runtime: Some(ChatRuntime::NativeCli),
            native_session_id: Some(native_id.clone()),
            native_rollout_owned_by_provider: true,
            ..Default::default()
        })
        .expect("mapped Workbench session");
    let mut sessions = SessionManager::load(storage, 10).expect("sessions");
    sessions.external_home = Arc::new(root.clone());

    let (initial_messages, initial_count) = sessions
        .messages_tail_including_external(&session_id, 100)
        .await
        .expect("initial external history");
    assert_eq!(initial_count, 2);
    assert_eq!(initial_messages.len(), 2);

    let appended_lines = [
        serde_json::json!({
            "timestamp": now + chrono::Duration::seconds(1),
            "type": "event_msg",
            "payload": {"type": "user_message", "message": "second prompt", "kind": "plain"}
        }),
        serde_json::json!({
            "timestamp": now + chrono::Duration::seconds(2),
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "second answer"}]
            }
        }),
    ];
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&rollout)
        .expect("open rollout for append")
        .write_all(format!("{}\n{}\n", appended_lines[0], appended_lines[1]).as_bytes())
        .expect("append native turns");
    std::fs::File::open(&rollout)
        .expect("open rollout to restore mtime")
        .set_times(std::fs::FileTimes::new().set_modified(original_modified))
        .expect("restore original mtime");
    assert_eq!(
        std::fs::metadata(&rollout)
            .expect("updated metadata")
            .modified()
            .expect("updated modified time"),
        original_modified,
        "the fixture must isolate file-size/fingerprint invalidation from mtime"
    );

    let (updated_messages, updated_count) = sessions
        .messages_tail_including_external(&session_id, 100)
        .await
        .expect("updated external history");
    assert_eq!(updated_count, 4);
    assert_eq!(
        updated_messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>(),
        [
            "first prompt",
            "first answer",
            "second prompt",
            "second answer"
        ]
    );

    drop(sessions);
    std::fs::remove_dir_all(root).ok();
}
