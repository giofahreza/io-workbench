include!("terminals.rs");

async fn list_processes(State(state): State<AppState>) -> Json<Vec<iowb_protocol::ProcessInfo>> {
    Json(state.processes.list().await)
}

async fn start_process(
    State(state): State<AppState>,
    Json(request): Json<ProcessStartRequest>,
) -> Result<Json<ProcessStartResponse>> {
    Ok(Json(state.processes.start(request).await?))
}

async fn abort_process(
    State(state): State<AppState>,
    AxumPath(process_id): AxumPath<String>,
) -> Result<Json<PlaceholderResponse>> {
    state.processes.abort(&process_id).await?;
    Ok(Json(PlaceholderResponse {
        implemented: true,
        message: "process abort requested".to_string(),
    }))
}

async fn write_process_input(
    State(state): State<AppState>,
    AxumPath(process_id): AxumPath<String>,
    Json(request): Json<ProcessInputRequest>,
) -> Result<Json<PlaceholderResponse>> {
    state
        .processes
        .write_input(&process_id, terminal_input_bytes(request)?)
        .await?;
    Ok(Json(PlaceholderResponse {
        implemented: true,
        message: "process input written".to_string(),
    }))
}

async fn resize_process(
    State(state): State<AppState>,
    AxumPath(process_id): AxumPath<String>,
    Json(request): Json<ProcessResizeRequest>,
) -> Result<Json<PlaceholderResponse>> {
    state
        .processes
        .resize_terminal(&process_id, request.cols, request.rows)
        .await?;
    Ok(Json(PlaceholderResponse {
        implemented: true,
        message: "process resize accepted".to_string(),
    }))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let token = request_token(&headers, uri.query());
    let auth_changes = state.auth.subscribe_auth_changes();
    let user = match state.auth.require_user(token.as_deref()) {
        Ok(user) => user,
        Err(error) => return ServerError::from(error).into_response(),
    };

    ws.on_upgrade(move |socket| handle_socket(socket, state, user, token, auth_changes))
        .into_response()
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    user: iowb_protocol::UserProfile,
    auth_token: Option<String>,
    mut auth_changes: tokio::sync::watch::Receiver<u64>,
) {
    let connection_id = new_id("conn");
    let (mut sender, mut receiver) = socket.split();
    let (command_tx, mut command_rx) =
        mpsc::channel::<WsClientCommand>(WS_COMMAND_CHANNEL_CAPACITY);
    let (direct_tx, mut direct_rx) =
        mpsc::channel::<WsServerEvent>(iowb_protocol::WS_EVENT_CHANNEL_CAPACITY);
    let mut hub_rx = state.ws_hub.subscribe();
    let mut chat_session_subscriptions: Option<HashSet<String>> = None;
    let mut terminal_process_subscriptions: Option<HashSet<String>> = None;
    let mut inbox_subscribed = false;
    let mut auth_recheck = tokio::time::interval(Duration::from_secs(30));
    auth_recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let reader_connection_id = connection_id.clone();
    tokio::spawn(async move {
        while let Some(message) = receiver.next().await {
            match message {
                Ok(Message::Text(text)) => match serde_json::from_str::<WsClientCommand>(&text) {
                    Ok(command) => {
                        if command_tx.send(command).await.is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        warn!(
                            connection_id = %reader_connection_id,
                            error = %error,
                            "invalid websocket command"
                        );
                    }
                },
                Ok(Message::Close(_)) => break,
                Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Binary(_)) => {}
                Err(error) => {
                    warn!(connection_id = %reader_connection_id, error = %error, "websocket read failed");
                    break;
                }
            }
        }
    });

    let _ = direct_tx
        .send(WsServerEvent::Connected {
            connection_id: connection_id.clone(),
            server_time: Utc::now(),
        })
        .await;
    let _ = direct_tx
        .send(WsServerEvent::ActiveSessions {
            sessions: state.sessions.list_active().await,
        })
        .await;

    loop {
        tokio::select! {
            _ = auth_recheck.tick() => {
                if !websocket_user_is_current(&state, auth_token.as_deref(), &user.id) {
                    let _ = send_ws_event(&mut sender, WsServerEvent::Error {
                        history_message: None,
                        message: "Authentication expired or was revoked. Reconnect to continue.".into(),
                        details: None,
                        session_id: None,
                    }).await;
                    break;
                }
            }
            changed = auth_changes.changed() => {
                if changed.is_ok()
                    && !websocket_user_is_current(&state, auth_token.as_deref(), &user.id)
                {
                    let _ = send_ws_event(&mut sender, WsServerEvent::Error {
                        history_message: None,
                        message: "Authentication expired or was revoked. Reconnect to continue.".into(),
                        details: None,
                        session_id: None,
                    }).await;
                    break;
                }
            }
            Some(command) = command_rx.recv() => {
                if !websocket_user_is_current(&state, auth_token.as_deref(), &user.id) {
                    let _ = send_ws_event(&mut sender, WsServerEvent::Error {
                        history_message: None,
                        message: "Authentication expired or was revoked. Reconnect to continue.".into(),
                        details: None,
                        session_id: None,
                    }).await;
                    break;
                }
                if let WsClientCommand::Subscribe { topics, .. } = &command {
                    inbox_subscribed = topics.iter().any(|topic| topic == "inbox");
                }
                handle_ws_command(
                    &state,
                    &direct_tx,
                    &user,
                    auth_token.as_deref(),
                    command,
                    &mut chat_session_subscriptions,
                    &mut terminal_process_subscriptions,
                ).await;
                let mut socket_closed = false;
                for event in drain_ready_direct_events(&mut direct_rx) {
                    if !websocket_user_is_current(&state, auth_token.as_deref(), &user.id) {
                        let _ = send_ws_event(&mut sender, WsServerEvent::Error {
                            history_message: None,
                            message: "Authentication expired or was revoked. Reconnect to continue.".into(),
                            details: None,
                            session_id: None,
                        }).await;
                        socket_closed = true;
                        break;
                    }
                    let event = state.ws_hub.prepare_event(event);
                    if (matches!(&event, WsServerEvent::Error { .. } | WsServerEvent::ChatSetupRequired { .. } | WsServerEvent::ChatRecoveryRequired { .. }) || ws_event_visible_to_user(
                        &event,
                        &chat_session_subscriptions,
                        &user.id,
                    )) && terminal_event_visible_to_connection(
                        &event,
                        &terminal_process_subscriptions,
                    ) && send_ws_event(&mut sender, event).await.is_err() {
                        socket_closed = true;
                        break;
                    }
                }
                if socket_closed {
                    break;
                }
            }
            Some(event) = direct_rx.recv() => {
                let event = state.ws_hub.prepare_event(event);
                // Direct failures acknowledge this connection's command;
                // streaming/replayed chat events still require subscriptions.
                if (matches!(&event, WsServerEvent::Error { .. } | WsServerEvent::ChatSetupRequired { .. } | WsServerEvent::ChatRecoveryRequired { .. }) || ws_event_visible_to_user(
                    &event,
                    &chat_session_subscriptions,
                    &user.id,
                )) && terminal_event_visible_to_connection(
                    &event,
                    &terminal_process_subscriptions,
                ) && send_ws_event(&mut sender, event).await.is_err() {
                    break;
                }
            }
            event = hub_rx.recv() => {
                match event {
                    Ok(event) => {
                        if (inbox_subscribed || !matches!(event, WsServerEvent::InboxChanged { .. }))
                            && ws_event_visible_to_user(
                            &event,
                            &chat_session_subscriptions,
                            &user.id,
                        ) && terminal_event_visible_to_connection(
                            &event,
                            &terminal_process_subscriptions,
                        ) && send_ws_event(&mut sender, event).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let warning = WsServerEvent::Error {
                            history_message: None,
                            message: "websocket client fell behind".to_string(),
                            details: Some(format!("skipped {skipped} events")),
                            session_id: None,
                        };
                        if send_ws_event(&mut sender, warning).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            else => break,
        }
    }

    debug!(%connection_id, "websocket disconnected");
}

fn drain_ready_direct_events(direct_rx: &mut mpsc::Receiver<WsServerEvent>) -> Vec<WsServerEvent> {
    let mut events = Vec::new();
    while let Ok(event) = direct_rx.try_recv() {
        events.push(event);
    }
    events
}

fn queue_interaction_snapshot(
    direct_tx: &mpsc::Sender<WsServerEvent>,
    user_id: &str,
    session_ids: &[String],
    interactions: Vec<iowb_protocol::InteractionRequest>,
) -> bool {
    let mut pending_interaction_ids = Vec::with_capacity(interactions.len());
    for interaction in interactions {
        pending_interaction_ids.push(interaction.interaction_id.clone());
        if direct_tx
            .try_send(WsServerEvent::InteractionRequired {
                interaction,
                owner_user_id: Some(user_id.to_string()),
            })
            .is_err()
        {
            return false;
        }
    }
    direct_tx
        .try_send(WsServerEvent::InteractionSnapshotComplete {
            session_ids: session_ids.to_vec(),
            pending_interaction_ids,
            owner_user_id: Some(user_id.to_string()),
        })
        .is_ok()
}

async fn handle_ws_command(
    state: &AppState,
    direct_tx: &mpsc::Sender<WsServerEvent>,
    user: &iowb_protocol::UserProfile,
    auth_token: Option<&str>,
    command: WsClientCommand,
    chat_session_subscriptions: &mut Option<HashSet<String>>,
    terminal_process_subscriptions: &mut Option<HashSet<String>>,
) {
    match command {
        WsClientCommand::Ping { nonce } => {
            let _ = direct_tx
                .send(WsServerEvent::Pong {
                    nonce,
                    server_time: Utc::now(),
                })
                .await;
        }
        WsClientCommand::Subscribe {
            chat_session_ids,
            process_ids,
            ..
        } => {
            if chat_session_subscription_limit_exceeded(chat_session_ids.as_deref()) {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "A websocket subscription can include at most 64 chat sessions."
                            .into(),
                        details: None,
                        session_id: None,
                    })
                    .await;
                return;
            }
            *chat_session_subscriptions = validated_chat_session_subscriptions(chat_session_ids);
            *terminal_process_subscriptions = process_ids.as_ref().map(|process_ids| {
                process_ids
                    .iter()
                    .map(|id| id.trim().to_string())
                    .filter(|id| !id.is_empty())
                    .collect()
            });
            if let Some(session_ids) = chat_session_subscriptions.as_ref() {
                let session_ids = session_ids.iter().cloned().collect::<Vec<_>>();
                let interactions = state
                    .agents
                    .pending_interactions_for_user(&user.id, &session_ids)
                    .await;
                if !queue_interaction_snapshot(direct_tx, &user.id, &session_ids, interactions) {
                    tracing::error!(
                        user_id = %user.id,
                        session_count = session_ids.len(),
                        "could not queue pending interaction snapshot"
                    );
                }
                for session_id in session_ids {
                    let Ok(prompts) = state
                        .storage
                        .list_queued_chat_prompts(&user.id, &session_id)
                    else {
                        continue;
                    };
                    for prompt in prompts.into_iter().take(50) {
                        let action = prompt.action;
                        let status = if action == "queue" && prompt.status == "dispatching" {
                            "queued".to_string()
                        } else {
                            prompt.status
                        };
                        if direct_tx
                            .try_send(WsServerEvent::PromptQueueStatus {
                                session_id: session_id.clone(),
                                request_id: prompt.request_id,
                                action,
                                prompt: prompt
                                    .payload
                                    .get("prompt")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default()
                                    .to_string(),
                                status,
                                error: prompt.error,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let _ = direct_tx
                .send(WsServerEvent::ActiveSessions {
                    sessions: state.sessions.list_active().await,
                })
                .await;
            for event in state.replay_agent_events().await {
                if ws_event_visible_to_user(&event, chat_session_subscriptions, &user.id) {
                    // This command is handled by the same task that drains
                    // `direct_tx`. Waiting on a full channel here would
                    // deadlock a reconnect with many active replays.
                    if direct_tx.try_send(event).is_err() {
                        break;
                    }
                }
            }
            // Terminal output is transient, but a mobile Activity may be
            // recreated while its long-lived Termux PTY survives. Replay a
            // small bounded tail only for the explicit process ids the
            // authenticated client says it owns. Live output still comes via
            // the regular hub subscription below.
            let mut replayed_processes = HashSet::new();
            for process_id in process_ids
                .unwrap_or_default()
                .into_iter()
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
                .filter(|id| replayed_processes.insert(id.clone()))
                .take(TERMINAL_REPLAY_MAX_PROCESSES)
            {
                let owner_user_id = state
                    .terminal_workspaces
                    .owner_for_process(&process_id)
                    .await;
                if owner_user_id
                    .as_deref()
                    .is_some_and(|owner| owner != user.id)
                {
                    continue;
                }
                let Ok(chunks) = state.processes.output_snapshot(&process_id).await else {
                    continue;
                };
                for chunk in chunks {
                    if direct_tx
                        .try_send(WsServerEvent::ProcessOutput {
                            process_id: process_id.clone(),
                            stream: chunk.stream,
                            data: chunk.data,
                            data_base64: chunk.data_base64,
                            sequence: Some(chunk.sequence),
                            cwd: None,
                            owner_user_id: owner_user_id.clone(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        WsClientCommand::StartSession {
            provider,
            request_id,
            runtime: requested_runtime,
            project_path,
            prompt,
            session_id,
            model,
            effort,
            effort_override,
            mode,
            thinking,
            fast,
        } => {
            let session_id = Some(session_id.unwrap_or_else(|| new_id("session")));
            let imported = state
                .native_chat_configuration(provider, session_id.as_deref())
                .await;
            let runtime = requested_chat_runtime(
                state,
                &user.id,
                provider,
                session_id.as_deref(),
                requested_runtime,
                imported.as_ref(),
            );
            // Context recovery takes precedence over unrelated setup checks.
            if let Some(id) = session_id.as_deref()
                && let Ok(Some(recovery)) = state.context_recovery(id).await
            {
                let _ = direct_tx
                    .send(WsServerEvent::ChatRecoveryRequired {
                        provider,
                        session_id: id.to_string(),
                        response_id: None,
                        recovery,
                    })
                    .await;
                return;
            }
            let Some(runtime) = runtime else {
                let session_id = session_id.as_deref().unwrap_or_default().to_string();
                let message = unknown_claude_route_message();
                let event = if request_id.is_none() {
                    WsServerEvent::Error {
                        history_message: None,
                        message,
                        details: None,
                        session_id: Some(session_id),
                    }
                } else {
                    WsServerEvent::ChatSetupRequired {
                        history_message: None,
                        provider,
                        session_id,
                        request_id,
                        code: "chat_route_unknown".into(),
                        message,
                        action: "choose_route".into(),
                        docs_url: None,
                    }
                };
                let _ = direct_tx.send(event).await;
                return;
            };
            let mut model = model
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty());
            let inherit_native = runtime == ChatRuntime::NativeCli
                && imported.as_ref().is_some_and(|session| {
                    model
                        .as_deref()
                        .is_none_or(|model| session.model.as_deref() == Some(model))
                });
            if inherit_native {
                model = None;
            }
            let mut problem = native_model_problem(runtime, model.as_deref());
            if let Some(value) = effort_override.as_deref()
                && (!matches!(provider, Provider::Codex | Provider::Claude)
                    || !match provider {
                        Provider::Codex => matches!(
                            value,
                            "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
                        ),
                        Provider::Claude => {
                            matches!(value, "low" | "medium" | "high" | "xhigh" | "max")
                        }
                        _ => false,
                    })
            {
                problem = Some(chat_setup_problem(
                    "chat_effort_unavailable",
                    "This effort override is unavailable for the selected chat route.",
                    "recheck",
                    None,
                ));
            }
            if let Some(session) = session_id
                .as_deref()
                .and_then(|id| state.storage.get_session_summary(id).ok().flatten())
                && session.provider != provider
            {
                problem = Some(chat_setup_problem(
                    "chat_provider_mismatch",
                    "This chat belongs to a different provider. Start a new chat to change providers.",
                    "choose_route",
                    None,
                ));
            }
            if problem.is_none() {
                let mut catalog =
                    chat_route_catalog(state, &user.id, provider, runtime, true).await;
                apply_imported_chat_catalog(&mut catalog, imported.as_ref(), runtime);
                problem = catalog.get("problem").filter(|v| !v.is_null()).cloned();
                if problem.is_none()
                    && let Some(requested) = effort_override.as_deref()
                    && let Some(levels) = catalog["models"].as_array().and_then(|models| {
                        models
                            .iter()
                            .find(|option| {
                                option["value"].as_str() == Some(model.as_deref().unwrap_or(""))
                            })
                            .and_then(|option| option["supportedEfforts"].as_array())
                    })
                    && !levels.iter().any(|level| level.as_str() == Some(requested))
                {
                    problem = Some(chat_setup_problem(
                        "chat_effort_unavailable",
                        "The selected model does not advertise this effort level. Recheck and select a supported level.",
                        "recheck",
                        None,
                    ));
                }
                if problem.is_none() {
                    let stored = session_id
                        .as_deref()
                        .and_then(|id| state.storage.get_session_summary(id).ok().flatten());
                    match checked_route_model(
                        runtime,
                        model.as_deref(),
                        &catalog,
                        stored.as_ref().and_then(|session| session.model.as_deref()),
                    ) {
                        Ok(canonical) => model = canonical,
                        Err(error) => problem = Some(error),
                    }
                }
            }
            if let Some(problem) = problem {
                let history_message = match persist_rejected_chat_send(
                    state,
                    &user.id,
                    provider,
                    runtime,
                    session_id.as_deref().unwrap(),
                    request_id.as_deref(),
                    &project_path,
                    &prompt,
                    &problem,
                )
                .await
                {
                    Ok(message) => Some(message),
                    Err(error) => {
                        warn!(error = %error.body.error, "could not persist rejected chat send");
                        None
                    }
                };
                let event = if request_id.is_none() {
                    WsServerEvent::Error {
                        history_message,
                        message: problem["message"]
                            .as_str()
                            .unwrap_or("Check provider setup.")
                            .to_string(),
                        details: None,
                        session_id: session_id.clone(),
                    }
                } else {
                    WsServerEvent::ChatSetupRequired {
                        history_message,
                        provider,
                        session_id: session_id.clone().unwrap_or_default(),
                        request_id,
                        code: problem["code"]
                            .as_str()
                            .unwrap_or("chat_setup_required")
                            .to_string(),
                        message: problem["message"]
                            .as_str()
                            .unwrap_or("Check provider setup.")
                            .to_string(),
                        action: problem["action"].as_str().unwrap_or("recheck").to_string(),
                        docs_url: problem["docsUrl"].as_str().map(str::to_string),
                    }
                };
                let _ = direct_tx.send(event).await;
                return;
            }
            let (model, effort, mode, thinking) = if runtime == ChatRuntime::NativeCli
                && model.as_deref().is_none_or(|model| model.trim().is_empty())
            {
                // Native Claude inherits its model and effort from the CLI
                // transcript, but an explicitly selected setting must still
                // reach the attached-session guard. Clearing these options
                // here would silently turn a rejected override into a sent
                // prompt. Codex otherwise inherits, but keeps an explicit plan
                // choice: only its Plan mode can ask the user questions.
                if provider == Provider::Claude {
                    (None, None, mode, thinking)
                } else {
                    (None, None, mode.filter(|mode| mode == "plan"), None)
                }
            } else {
                (model, effort, mode, thinking)
            };
            let effort = effort_override.or(effort);
            let fast = if inherit_native && provider != Provider::Claude {
                None
            } else {
                fast
            };
            let direct_ai_config = (runtime == ChatRuntime::IoGateway)
                .then(|| direct_ai_runtime_config_for_user(state, &user.id, provider))
                .flatten();
            let requested_session_id = session_id.clone();
            if let Err(error) = state
                .start_agent_session_with_request(
                    provider,
                    project_path.clone(),
                    prompt.clone(),
                    session_id,
                    model,
                    effort,
                    mode,
                    thinking,
                    fast,
                    runtime,
                    direct_ai_config,
                    Some(user.id.clone()),
                    request_id.clone(),
                )
                .await
            {
                let mut recovery_sent = false;
                if let Some(session_id) = requested_session_id.as_deref() {
                    match state.context_recovery(session_id).await {
                        Ok(Some(recovery)) => {
                            recovery_sent = direct_tx
                                .send(WsServerEvent::ChatRecoveryRequired {
                                    provider,
                                    session_id: session_id.to_string(),
                                    response_id: None,
                                    recovery,
                                })
                                .await
                                .is_ok();
                        }
                        Ok(None) => {}
                        Err(recovery_error) => {
                            warn!(
                                session_id,
                                error = %recovery_error,
                                "failed to inspect chat context recovery after session start error"
                            );
                        }
                    }
                }
                if !recovery_sent {
                    let explanation = if matches!(error, iowb_core::CoreError::Conflict(_)) {
                        error.to_string()
                    } else {
                        "Failed to start session.".into()
                    };
                    let problem = serde_json::json!({ "code": "chat_start_failed", "message": explanation, "action": "retry" });
                    let history_message = persist_rejected_chat_send(
                        state,
                        &user.id,
                        provider,
                        runtime,
                        requested_session_id.as_deref().unwrap(),
                        request_id.as_deref(),
                        &project_path,
                        &prompt,
                        &problem,
                    )
                    .await
                    .ok();
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message,
                            message: "failed to start session".to_string(),
                            details: Some(error.to_string()),
                            session_id: requested_session_id,
                        })
                        .await;
                }
            }
        }
        WsClientCommand::QueueSessionPrompt { request } => {
            let request_id = request.request_id.trim();
            let prompt = request.prompt.trim();
            let session_id = request.session_id.trim();
            if request_id.is_empty() || prompt.is_empty() || session_id.is_empty() {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "A queued prompt needs a request id, chat session, and prompt."
                            .into(),
                        details: None,
                        session_id: Some(session_id.to_string()),
                    })
                    .await;
                return;
            }
            if prompt.len() > 256 * 1024 {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "Queued prompts cannot exceed 256 KiB.".into(),
                        details: None,
                        session_id: Some(session_id.to_string()),
                    })
                    .await;
                return;
            }
            let session = match state.sessions.get(session_id).await {
                Ok(session) if session.provider == request.provider => session,
                Ok(_) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "This chat belongs to a different provider.".into(),
                            details: None,
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
                Err(error) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "Could not queue a prompt for this chat.".into(),
                            details: Some(error.to_string()),
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
            };
            if session.project_path != request.project_path {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "The queued prompt project does not match this chat.".into(),
                        details: None,
                        session_id: Some(session_id.to_string()),
                    })
                    .await;
                return;
            }
            let payload = match serde_json::to_value(&request) {
                Ok(payload) => payload,
                Err(error) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "Could not save this queued prompt.".into(),
                            details: Some(error.to_string()),
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
            };
            let queued = match state
                .storage
                .enqueue_chat_prompt(&user.id, session_id, request_id, &payload)
            {
                Ok(queued)
                    if queued.user_id == user.id
                        && queued.session_id == session_id
                        && queued.action == "queue"
                        && queued.payload == payload =>
                {
                    queued
                }
                Ok(_) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message:
                                "This request id was already used for a different queued prompt."
                                    .into(),
                            details: None,
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
                Err(error) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "Could not save this queued prompt.".into(),
                            details: Some(error.to_string()),
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
            };
            let _ = direct_tx
                .send(WsServerEvent::PromptQueueStatus {
                    session_id: session_id.to_string(),
                    request_id: request_id.to_string(),
                    action: "queue".into(),
                    prompt: prompt.to_string(),
                    status: queued.status.clone(),
                    error: queued.error.clone(),
                })
                .await;
            spawn_queued_prompt_worker(state.clone(), user.id.clone(), session_id.to_string())
                .await;
        }
        WsClientCommand::SteerSessionPrompt { request } => {
            let request_id = request.request_id.trim();
            let prompt = request.prompt.trim();
            let session_id = request.session_id.trim();
            if request_id.is_empty() || prompt.is_empty() || session_id.is_empty() {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "A steer request needs a request id, chat session, and prompt."
                            .into(),
                        details: None,
                        session_id: Some(session_id.to_string()),
                    })
                    .await;
                return;
            }
            if prompt.len() > 256 * 1024 {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "Steered prompts cannot exceed 256 KiB.".into(),
                        details: None,
                        session_id: Some(session_id.to_string()),
                    })
                    .await;
                return;
            }
            let session = match state.sessions.get(session_id).await {
                Ok(session) if matches!(session.provider, Provider::Codex | Provider::Claude) => {
                    session
                }
                Ok(_) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message:
                                "Steering is currently supported only for Codex and Claude chats."
                                    .into(),
                            details: None,
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
                Err(error) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "Could not steer this chat.".into(),
                            details: Some(error.to_string()),
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
            };
            let payload = match serde_json::to_value(&request) {
                Ok(payload) => payload,
                Err(error) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "Could not record this steer request.".into(),
                            details: Some(error.to_string()),
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
            };
            let (delivery, created) = match state
                .storage
                .begin_steer_chat_prompt(&user.id, session_id, request_id, &payload)
            {
                Ok(delivery)
                    if delivery.0.user_id == user.id
                        && delivery.0.session_id == session_id
                        && delivery.0.action == "steer"
                        && delivery.0.payload == payload =>
                {
                    delivery
                }
                Ok(_) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "This request id was already used for a different prompt."
                                .into(),
                            details: None,
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
                Err(error) => {
                    let _ = direct_tx
                        .send(WsServerEvent::Error {
                            history_message: None,
                            message: "Could not record this steer request.".into(),
                            details: Some(error.to_string()),
                            session_id: Some(session_id.to_string()),
                        })
                        .await;
                    return;
                }
            };
            if !created {
                let _ = direct_tx
                    .send(WsServerEvent::PromptQueueStatus {
                        session_id: session_id.to_string(),
                        request_id: request_id.to_string(),
                        action: "steer".into(),
                        prompt: prompt.to_string(),
                        status: delivery.status,
                        error: delivery.error,
                    })
                    .await;
                return;
            }
            state.ws_hub.publish(WsServerEvent::PromptQueueStatus {
                session_id: session_id.to_string(),
                request_id: request_id.to_string(),
                action: "steer".into(),
                prompt: prompt.to_string(),
                status: "steering".into(),
                error: None,
            });
            let result = match session.provider {
                Provider::Codex => {
                    state
                        .steer_codex_session_prompt(session_id, request_id, prompt, Some(&user.id))
                        .await
                }
                Provider::Claude => {
                    state
                        .steer_claude_session_prompt(session_id, request_id, prompt)
                        .await
                }
                Provider::Gemini => unreachable!("provider is validated above"),
            };
            let (status, error) = match result {
                Ok(()) => ("steered", None),
                Err(error) => {
                    let status = if matches!(
                        error,
                        iowb_core::CoreError::Conflict(_) | iowb_core::CoreError::InvalidInput(_)
                    ) {
                        "failed"
                    } else {
                        "uncertain"
                    };
                    (status, Some(error.to_string()))
                }
            };
            let status = if state
                .storage
                .update_queued_chat_prompt(request_id, status, error.as_deref())
                .is_err()
            {
                "uncertain"
            } else {
                status
            };
            state.ws_hub.publish(WsServerEvent::PromptQueueStatus {
                session_id: session.id,
                request_id: request_id.to_string(),
                action: "steer".into(),
                prompt: prompt.to_string(),
                status: status.into(),
                error,
            });
        }
        WsClientCommand::ResolveInteraction { request } => {
            let interaction_id = request.interaction_id.clone();
            let session_id = request.session_id.clone();
            let result = if websocket_user_is_current(state, auth_token, &user.id) {
                state.agents.resolve_interaction(&user.id, request).await
            } else {
                Err(CoreError::AuthenticationFailed)
            };
            if let Err(error) = result {
                let _ = direct_tx
                    .send(WsServerEvent::InteractionDecisionRejected {
                        interaction_id,
                        session_id,
                        message: error.to_string(),
                        owner_user_id: Some(user.id.clone()),
                    })
                    .await;
            }
        }
        WsClientCommand::AbortSession {
            provider,
            session_id,
        } => match state.abort_agent_session(provider, &session_id).await {
            Ok(_) => {}
            Err(error) => {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "failed to abort session".to_string(),
                        details: Some(error.to_string()),
                        session_id: Some(session_id),
                    })
                    .await;
            }
        },
        WsClientCommand::ProcessInput {
            process_id,
            data,
            data_base64,
        } => {
            let bytes = match data_base64 {
                Some(encoded) => match STANDARD.decode(encoded) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let _ = direct_tx
                            .send(WsServerEvent::Error {
                                history_message: None,
                                message: "terminal input bytes are invalid".into(),
                                details: Some(error.to_string()),
                                session_id: None,
                            })
                            .await;
                        return;
                    }
                },
                None => data.into_bytes(),
            };
            if let Err(error) = state
                .processes
                .write_input(&process_id, bytes)
                .await
            {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "failed to write process input".to_string(),
                        details: Some(error.to_string()),
                        session_id: None,
                    })
                    .await;
            }
        }
        WsClientCommand::ResizeTerminal {
            process_id,
            cols,
            rows,
        } => {
            if let Err(error) = state
                .processes
                .resize_terminal(&process_id, cols, rows)
                .await
            {
                let _ = direct_tx
                    .send(WsServerEvent::Error {
                        history_message: None,
                        message: "failed to resize process".to_string(),
                        details: Some(error.to_string()),
                        session_id: None,
                    })
                    .await;
            }
        }
    }
}

fn websocket_user_is_current(state: &AppState, token: Option<&str>, user_id: &str) -> bool {
    state
        .auth
        .require_user(token)
        .is_ok_and(|current_user| current_user.id == user_id)
}

fn validated_chat_session_subscriptions(
    session_ids: Option<Vec<String>>,
) -> Option<HashSet<String>> {
    session_ids.map(|session_ids| {
        session_ids
            .into_iter()
            .map(|session_id| session_id.trim().to_string())
            .filter(|session_id| !session_id.is_empty())
            .collect()
    })
}

fn chat_session_subscription_limit_exceeded(session_ids: Option<&[String]>) -> bool {
    session_ids.is_some_and(|session_ids| session_ids.len() > MAX_CHAT_SESSION_SUBSCRIPTIONS)
}

const MAX_CHAT_SESSION_SUBSCRIPTIONS: usize = 64;

fn ws_event_session_id(event: &WsServerEvent) -> Option<&str> {
    match event {
        WsServerEvent::Error {
            session_id: Some(session_id),
            ..
        }
        | WsServerEvent::ChatRecoveryRequired { session_id, .. }
        | WsServerEvent::ChatSetupRequired { session_id, .. }
        | WsServerEvent::SessionStatus { session_id, .. }
        | WsServerEvent::SessionMetadata { session_id, .. }
        | WsServerEvent::Output { session_id, .. } => Some(session_id),
        WsServerEvent::PromptQueueStatus { session_id, .. }
        | WsServerEvent::InteractionUpdated { session_id, .. }
        | WsServerEvent::InteractionDecisionRejected { session_id, .. } => Some(session_id),
        WsServerEvent::InteractionRequired { interaction, .. } => Some(&interaction.session_id),
        _ => None,
    }
}

fn ws_event_visible_to_connection(
    event: &WsServerEvent,
    chat_session_subscriptions: &Option<HashSet<String>>,
) -> bool {
    let Some(session_id) = ws_event_session_id(event) else {
        return true;
    };
    match event {
        WsServerEvent::Output { .. }
        | WsServerEvent::ChatRecoveryRequired { .. }
        | WsServerEvent::ChatSetupRequired { .. }
        | WsServerEvent::PromptQueueStatus { .. }
        | WsServerEvent::InteractionRequired { .. }
        | WsServerEvent::InteractionUpdated { .. }
        | WsServerEvent::InteractionDecisionRejected { .. }
        | WsServerEvent::InteractionSnapshotComplete { .. } => chat_session_subscriptions
            .as_ref()
            .map_or(true, |session_ids| session_ids.contains(session_id)),
        _ => true,
    }
}

fn ws_event_visible_to_user(
    event: &WsServerEvent,
    chat_session_subscriptions: &Option<HashSet<String>>,
    user_id: &str,
) -> bool {
    let owner = match event {
        WsServerEvent::InboxChanged { owner_user_id } => Some(owner_user_id.as_str()),
        WsServerEvent::ProcessOutput {
            owner_user_id: Some(owner_user_id),
            ..
        }
        | WsServerEvent::ProcessExited {
            owner_user_id: Some(owner_user_id),
            ..
        } => Some(owner_user_id.as_str()),
        WsServerEvent::InteractionRequired { owner_user_id, .. }
        | WsServerEvent::InteractionUpdated { owner_user_id, .. }
        | WsServerEvent::InteractionDecisionRejected { owner_user_id, .. }
        | WsServerEvent::InteractionSnapshotComplete { owner_user_id, .. } => {
            owner_user_id.as_deref()
        }
        _ => return ws_event_visible_to_connection(event, chat_session_subscriptions),
    };
    owner == Some(user_id) && ws_event_visible_to_connection(event, chat_session_subscriptions)
}

fn terminal_event_visible_to_connection(
    event: &WsServerEvent,
    process_subscriptions: &Option<HashSet<String>>,
) -> bool {
    let process_id = match event {
        WsServerEvent::ProcessOutput { process_id, .. }
        | WsServerEvent::ProcessExited { process_id, .. } => process_id,
        _ => return true,
    };
    process_subscriptions
        .as_ref()
        .is_none_or(|process_ids| process_ids.contains(process_id))
}

#[cfg(test)]
mod terminal_subscription_tests {
    use super::*;
    use iowb_protocol::ProcessStream;

    #[test]
    fn ac_004_terminal_input_decodes_original_pty_bytes() {
        let bytes = terminal_input_bytes(iowb_protocol::ProcessInputRequest {
            data: "�".into(),
            data_base64: Some("AP8=".into()),
        })
        .expect("decode Base64 PTY input");
        assert_eq!(bytes, [0, 0xff]);
    }

    #[test]
    fn terminal_events_follow_the_explicit_process_subscription() {
        let output = WsServerEvent::ProcessOutput {
            process_id: "pane-process-a".into(),
            stream: ProcessStream::Stdout,
            data: "hello".into(),
            data_base64: None,
            sequence: Some(1),
            cwd: None,
            owner_user_id: Some("owner".into()),
        };
        let exited = WsServerEvent::ProcessExited {
            process_id: "pane-process-b".into(),
            code: Some(0),
            owner_user_id: Some("owner".into()),
        };
        let mut subscribed = HashSet::new();
        subscribed.insert("pane-process-a".to_string());

        assert!(terminal_event_visible_to_connection(
            &output,
            &Some(subscribed.clone())
        ));
        assert!(!terminal_event_visible_to_connection(
            &exited,
            &Some(subscribed)
        ));
        assert!(terminal_event_visible_to_connection(&exited, &None));
    }
}

fn resolve_session_chat_runtime(
    state: &AppState,
    user_id: &str,
    provider: Provider,
    session_id: Option<&str>,
    _model: Option<&str>,
) -> ChatRuntime {
    if let Some(session) = session_id
        .and_then(|session_id| state.storage.get_session_summary(session_id).ok().flatten())
    {
        return session.runtime.unwrap_or_else(|| {
            if provider == Provider::Gemini {
                ChatRuntime::NativeCli
            } else if session.model.as_deref().is_some_and(is_io_gateway_model) {
                ChatRuntime::IoGateway
            } else {
                // A new default cannot safely identify an old CLI thread's
                // origin. Only a saved gateway model is evidence for gateway
                // routing; otherwise keep legacy chats on Native CLI. The
                // first successful start persists this inferred route.
                ChatRuntime::NativeCli
            }
        });
    }
    if provider == Provider::Gemini {
        ChatRuntime::NativeCli
    } else {
        configured_chat_runtime(state, user_id)
    }
}

fn is_unknown_imported_claude_route(session: &SessionSummary) -> bool {
    session.provider == Provider::Claude
        && session.external
        && !session.runtime_pinned
        && session.runtime.is_none()
}

fn pinned_session_runtime(session: &SessionSummary) -> Option<ChatRuntime> {
    session
        .runtime
        .filter(|_| session.runtime_pinned || !session.external)
}

fn unknown_claude_route_message() -> String {
    "This imported Claude session's route is unknown. Choose Native CLI or IO Gateway for this session before continuing. Gateway continuation also requires compatible endpoint and credentials between the CLI and Workbench; the route category alone does not establish that compatibility.".to_string()
}

fn requested_chat_runtime(
    state: &AppState,
    user_id: &str,
    provider: Provider,
    session_id: Option<&str>,
    requested: Option<ChatRuntime>,
    imported: Option<&SessionSummary>,
) -> Option<ChatRuntime> {
    let stored = session_id.and_then(|id| state.storage.get_session_summary(id).ok().flatten());
    if let Some(runtime) = stored.as_ref().and_then(pinned_session_runtime) {
        return Some(runtime);
    }
    if let Some(runtime) = imported.and_then(|session| session.runtime) {
        return Some(runtime);
    }
    if imported.is_some_and(is_unknown_imported_claude_route) {
        return requested;
    }
    if stored.as_ref().is_some_and(|session| {
        session.provider == Provider::Claude && session.external && !session.runtime_pinned
    }) {
        return requested;
    }
    // A client may choose a route only before a session exists. Legacy runtime
    // inference uses stored metadata, never a newly submitted model.
    let exists = stored.is_some_and(|session| !rejected_chat_draft(state, &session));
    if exists || requested.is_none() {
        Some(resolve_session_chat_runtime(
            state, user_id, provider, session_id, None,
        ))
    } else {
        requested
    }
}

async fn spawn_queued_prompt_worker(state: AppState, user_id: String, session_id: String) {
    if !state
        .claim_queued_prompt_worker(&user_id, &session_id)
        .await
    {
        return;
    }
    tokio::spawn(async move {
        loop {
            let session = match state.sessions.get(&session_id).await {
                Ok(session) => session,
                Err(_) => break,
            };
            if state.agents.is_running(session.provider, &session_id).await || session.active {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                continue;
            }
            let queued = match state.storage.claim_next_queued_chat_prompt(&session_id) {
                Ok(Some(queued)) => queued,
                Ok(None) | Err(_) => break,
            };
            let request: QueueSessionPromptRequest =
                match serde_json::from_value(queued.payload.clone()) {
                    Ok(request) => request,
                    Err(error) => {
                        let message = format!("Saved queued prompt is invalid: {error}");
                        let _ = state.storage.update_queued_chat_prompt(
                            &queued.request_id,
                            "failed",
                            Some(&message),
                        );
                        state.ws_hub.publish(WsServerEvent::PromptQueueStatus {
                            session_id: session_id.clone(),
                            request_id: queued.request_id,
                            action: "queue".into(),
                            prompt: String::new(),
                            status: "failed".into(),
                            error: Some(message),
                        });
                        continue;
                    }
                };
            let imported = state
                .native_chat_configuration(request.provider, Some(&session_id))
                .await;
            let Some(runtime) = requested_chat_runtime(
                &state,
                &user_id,
                request.provider,
                Some(&session_id),
                request.runtime,
                imported.as_ref(),
            ) else {
                let message = unknown_claude_route_message();
                let _ = state.storage.update_queued_chat_prompt(
                    &request.request_id,
                    "failed",
                    Some(&message),
                );
                state.ws_hub.publish(WsServerEvent::PromptQueueStatus {
                    session_id: session_id.clone(),
                    request_id: request.request_id,
                    action: "queue".into(),
                    prompt: request.prompt,
                    status: "failed".into(),
                    error: Some(message),
                });
                continue;
            };
            let direct_ai_config = (runtime == ChatRuntime::IoGateway)
                .then(|| direct_ai_runtime_config_for_user(&state, &user_id, request.provider))
                .flatten();
            let started = state
                .start_queued_agent_session_with_request(
                    request.provider,
                    request.project_path.clone(),
                    request.prompt.clone(),
                    session_id.clone(),
                    request.model.clone(),
                    request.effort_override.clone().or(request.effort.clone()),
                    request.mode.clone(),
                    request.thinking,
                    request.fast,
                    runtime,
                    direct_ai_config,
                    Some(user_id.clone()),
                    Some(request.request_id.clone()),
                )
                .await;
            match started {
                Ok(_) => {
                    let _ = state.storage.update_queued_chat_prompt(
                        &request.request_id,
                        "delivered",
                        None,
                    );
                    state.ws_hub.publish(WsServerEvent::PromptQueueStatus {
                        session_id: session_id.clone(),
                        request_id: request.request_id,
                        action: "queue".into(),
                        prompt: request.prompt,
                        status: "delivered".into(),
                        error: None,
                    });
                }
                Err(error) => {
                    let message = error.to_string();
                    let normalized = message.to_lowercase();
                    if [
                        "already has a running turn",
                        "still running",
                        "is busy",
                        "active turn",
                        "session_active",
                    ]
                    .iter()
                    .any(|needle| normalized.contains(needle))
                    {
                        let _ = state.storage.update_queued_chat_prompt(
                            &request.request_id,
                            "queued",
                            None,
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        continue;
                    }
                    let _ = state.storage.update_queued_chat_prompt(
                        &request.request_id,
                        "failed",
                        Some(&message),
                    );
                    state.ws_hub.publish(WsServerEvent::PromptQueueStatus {
                        session_id: session_id.clone(),
                        request_id: request.request_id,
                        action: "queue".into(),
                        prompt: request.prompt,
                        status: "failed".into(),
                        error: Some(message),
                    });
                }
            }
        }
        state
            .release_queued_prompt_worker(&user_id, &session_id)
            .await;
    });
}

async fn recover_queued_prompt_workers(state: &AppState) -> anyhow::Result<()> {
    state.storage.reset_dispatching_chat_prompts()?;
    for (user_id, session_id) in state.storage.list_queued_chat_prompt_sessions()? {
        spawn_queued_prompt_worker(state.clone(), user_id, session_id).await;
    }
    Ok(())
}

async fn send_ws_event(
    sender: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    event: WsServerEvent,
) -> std::result::Result<(), axum::Error> {
    let payload = serde_json::to_string(&event).unwrap_or_else(|error| {
        serde_json::json!({
            "type": "error",
            "message": "failed to serialize websocket event",
            "details": error.to_string(),
        })
        .to_string()
    });
    sender.send(Message::Text(payload.into())).await
}
const TERMINAL_REPLAY_MAX_PROCESSES: usize = 4;
