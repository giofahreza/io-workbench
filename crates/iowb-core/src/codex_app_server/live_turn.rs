async fn initialize_app_server(
    stdin: &mut AppServerWriter,
    lines: &mut AppServerLines,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    shared: bool,
    codex_home: Option<&std::path::Path>,
) -> Result<()> {
    write_json_line(
        stdin,
        &json!({
            "method": "initialize",
            "id": 1,
            "params": {
                "clientInfo": {
                    "name": "io_workbench",
                    "title": "io-workbench",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "experimentalApi": true,
                    "optOutNotificationMethods": ["thread/started"],
                },
            },
        }),
    )
    .await?;
    let result = read_response_with_events(lines, stdin, 1, events, None, shared).await?;
    if shared {
        validate_shared_codex_home(&result, codex_home)?;
    }
    write_json_line(stdin, &json!({ "method": "initialized", "params": {} })).await
}

async fn start_or_resume_thread(
    stdin: &mut AppServerWriter,
    lines: &mut AppServerLines,
    params: &mut CodexAppServerLiveTurnParams,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    shared: bool,
) -> Result<String> {
    let existing_thread_id = params
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|thread_id| !thread_id.is_empty());
    let inherit = shared && existing_thread_id.is_some();
    let mut request_params = json!({});
    if !inherit {
        request_params["cwd"] = json!(params.cwd);
    }
    if !inherit && let Some(policy) = params.approval_policy.as_ref() {
        request_params["approvalPolicy"] = policy.clone();
    }
    if !inherit {
        insert_optional_string(&mut request_params, "model", params.model.as_deref());
        insert_optional_string(
            &mut request_params,
            "modelProvider",
            params.model_provider.as_deref(),
        );
        // Thread start/resume accepts effort through config; only turn/start has
        // an `effort` field. Explicit config also overrides saved resume settings.
        if let Some(effort) = params.effort.as_deref() {
            request_params["config"] = json!({"model_reasoning_effort": effort});
        }
        insert_optional_string(
            &mut request_params,
            "serviceTier",
            params.service_tier.as_deref(),
        );
    }
    if let Some(thread_id) = existing_thread_id {
        request_params["threadId"] = Value::String(thread_id.to_string());
        // Live turns only need the thread id. Returning the entire saved
        // transcript can make resuming a long-lived chat exceed setup timeouts.
        request_params["excludeTurns"] = Value::Bool(true);
    } else {
        // Workbench sessions must be written to Codex's persistent history so
        // the CLI can discover them with `/resume` after the app-server turn.
        request_params["ephemeral"] = Value::Bool(false);
    }
    let method = if existing_thread_id.is_some() {
        "thread/resume"
    } else {
        "thread/start"
    };
    write_json_line(
        stdin,
        &json!({
            "method": method,
            "id": 2,
            "params": request_params,
        }),
    )
    .await?;
    let result =
        read_response_with_events(lines, stdin, 2, events, existing_thread_id, shared).await?;
    if shared
        && params.recovery.is_none()
        && result
            .pointer("/thread/status/type")
            .and_then(Value::as_str)
            == Some("active")
    {
        return Err(CoreError::Conflict("Codex is still running a turn in this chat. Wait for it to finish, then retry; your CLI can stay open.".into()));
    }
    params.collaboration_mode = collaboration_mode(params, &result);
    extract_thread_id(&result)
        .or_else(|| existing_thread_id.map(str::to_string))
        .ok_or_else(|| {
            CoreError::InvalidInput("Codex app-server did not return a thread id".to_string())
        })
}

/// Codex only offers `request_user_input` in its Plan collaboration mode, which
/// the sandbox policy does not select. The mode sticks to the thread, so a
/// thread left in Plan mode is switched back; other turns are left alone.
fn collaboration_mode(params: &CodexAppServerLiveTurnParams, thread: &Value) -> Option<Value> {
    let mode = if params.plan_mode {
        "plan"
    } else if thread.pointer("/collaborationMode/mode").and_then(Value::as_str) == Some("plan") {
        "default"
    } else {
        return None;
    };
    let model = params
        .model
        .as_deref()
        .or_else(|| thread.get("model").and_then(Value::as_str))?;
    // These settings replace the turn's model and effort, so repeat both.
    let effort = params
        .effort
        .as_deref()
        .or_else(|| thread.get("reasoningEffort").and_then(Value::as_str));
    Some(json!({
        "mode": mode,
        "settings": {"model": model, "reasoning_effort": effort, "developer_instructions": null},
    }))
}

async fn start_turn(
    stdin: &mut AppServerWriter,
    lines: &mut AppServerLines,
    params: &CodexAppServerLiveTurnParams,
    thread_id: &str,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    shared: bool,
    request_timeout: Duration,
    abort_rx: &mut oneshot::Receiver<()>,
) -> Result<(Option<String>, Option<Value>)> {
    if shared {
        return start_shared_turn(
            stdin,
            lines,
            params,
            thread_id,
            events,
            request_timeout,
            abort_rx,
        )
        .await;
    }
    persist_submission_intent(params, events).await?;
    let mut request_params = json!({
        "threadId": thread_id,
        "input": params.input,
        "cwd": params.cwd.display().to_string(),
    });
    if let Some(policy) = params.approval_policy.as_ref() {
        request_params["approvalPolicy"] = policy.clone();
    }
    insert_optional_string(
        &mut request_params,
        "clientUserMessageId",
        params.client_user_message_id.as_deref(),
    );
    insert_optional_string(&mut request_params, "model", params.model.as_deref());
    insert_optional_string(&mut request_params, "effort", params.effort.as_deref());
    insert_optional_string(
        &mut request_params,
        "serviceTier",
        params.service_tier.as_deref(),
    );
    if let Some(sandbox_policy) = params.sandbox_policy.clone() {
        request_params["sandboxPolicy"] = sandbox_policy;
    }
    if let Some(mode) = params.collaboration_mode.clone() {
        request_params["collaborationMode"] = mode;
    }
    write_json_line(
        stdin,
        &json!({
            "method": "turn/start",
            "id": 3,
            "params": request_params,
        }),
    )
    .await?;
    let result = read_response_with_events(lines, stdin, 3, events, None, shared).await?;
    Ok((
        result
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .map(str::to_string),
        None,
    ))
}

fn insert_optional_string(target: &mut Value, key: &str, value: Option<&str>) {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    target[key] = Value::String(value.to_string());
}

fn extract_thread_id(result: &Value) -> Option<String> {
    result
        .pointer("/thread/id")
        .or_else(|| result.get("threadId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|thread_id| !thread_id.is_empty())
        .map(str::to_string)
}

async fn unsubscribe_completed_shared_thread(
    stdin: &mut AppServerWriter,
    lines: &mut AppServerLines,
    thread_id: &str,
) -> Result<()> {
    const REQUEST_ID: i64 = i64::MAX;
    const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

    write_json_line(
        stdin,
        &json!({
            "method": "thread/unsubscribe",
            "id": REQUEST_ID,
            "params": { "threadId": thread_id },
        }),
    )
    .await?;
    let response = timeout(
        CLEANUP_TIMEOUT,
        read_response(lines, REQUEST_ID),
    )
    .await
    .map_err(|_| {
        CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Codex app-server did not acknowledge thread/unsubscribe",
        ))
    })??;
    match response.get("status").and_then(Value::as_str) {
        Some("unsubscribed" | "notSubscribed" | "notLoaded") => Ok(()),
        Some(status) => Err(CoreError::InvalidInput(format!(
            "Codex app-server returned unexpected thread/unsubscribe status: {status}"
        ))),
        None => Err(CoreError::InvalidInput(
            "Codex app-server thread/unsubscribe response omitted status".into(),
        )),
    }
}

async fn read_response_with_events(
    lines: &mut AppServerLines,
    stdin: &mut AppServerWriter,
    expected_id: i64,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    baseline_thread_id: Option<&str>,
    shared: bool,
) -> Result<Value> {
    let mut deferred = Vec::new();
    let mut deferred_bytes = 0usize;
    while let Some(line) = lines.next_line().await? {
        let value: Value = serde_json::from_str(&line)?;
        if value.get("method").is_none()
            && value.get("id").and_then(Value::as_i64) == Some(expected_id)
        {
            lines.prepend(deferred);
            if let Some(error) = value.get("error") {
                return Err(app_server_response_error(error));
            }
            let result = value.get("result").cloned().ok_or_else(|| {
                CoreError::InvalidInput(
                    "Codex app-server response did not contain a result".to_string(),
                )
            });
            return result;
        }
        if shared && matches!(expected_id, 10..=15) {
            deferred_bytes = deferred_bytes.saturating_add(line.len());
            if deferred_bytes > 8 * 1024 * 1024 {
                return Err(CoreError::InvalidInput("Codex produced too many notifications before acknowledging the request; it was not resubmitted".into()));
            }
            deferred.push(line);
            continue;
        }
        handle_nonmatching_jsonrpc_message(&value, stdin, events, baseline_thread_id, shared)
            .await?;
    }
    Err(CoreError::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "Codex app-server closed before replying",
    )))
}

async fn handle_nonmatching_jsonrpc_message(
    value: &Value,
    stdin: &mut AppServerWriter,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    baseline_thread_id: Option<&str>,
    shared: bool,
) -> Result<()> {
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return Ok(());
    };
    if let Some(id) = value.get("id").cloned() {
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if shared
            && baseline_thread_id.is_some_and(|thread_id| {
                server_request_thread_id(&params).is_some_and(|request_thread_id| {
                    request_thread_id != thread_id
                })
            })
        {
            return Ok(());
        }
        let thread_matches = baseline_thread_id
            .is_some_and(|thread_id| server_request_thread_id(&params) == Some(thread_id));
        if supported_interaction_method(method) && thread_matches {
            queue_server_interaction(stdin, events, method, id, params).await?;
        } else {
            respond_to_server_request(stdin, id, method).await?;
        }
        return Ok(());
    }
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    if let Some(thread_id) = baseline_thread_id
        && method == "thread/tokenUsage/updated"
    {
        if !notification_matches_thread(&params, thread_id) {
            return Ok(());
        }
        if let Some(token_usage) = params
            .get("tokenUsage")
            .or_else(|| params.get("token_usage"))
        {
            let _ = events
                .send(CodexAppServerLiveTurnEvent::UsageBaseline {
                    token_usage: token_usage.clone(),
                })
                .await;
        }
        return Ok(());
    }
    if shared {
        return Ok(());
    }
    let _ = events
        .send(CodexAppServerLiveTurnEvent::Notification {
            method: method.to_string(),
            params,
        })
        .await;
    Ok(())
}

async fn handle_live_jsonrpc_line(
    line: &str,
    stdin: &mut AppServerWriter,
    expected_thread_id: &str,
    turn_id: &mut Option<String>,
    saw_current_turn_notification: &mut bool,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    shared: bool,
    pending_steers: &mut HashMap<i64, oneshot::Sender<Result<()>>>,
) -> Result<Option<CodexAppServerLiveTurnOutcome>> {
    let value: Value = serde_json::from_str(line)?;
    if value.get("method").is_none()
        && let Some(request_id) = value.get("id").and_then(Value::as_i64)
        && let Some(accepted) = pending_steers.remove(&request_id)
    {
        let result = if let Some(error) = value.get("error") {
            Err(app_server_response_error(error))
        } else if value.get("result").is_some() {
            Ok(())
        } else {
            Err(CoreError::InvalidInput(
                "Codex app-server did not confirm the steer request".into(),
            ))
        };
        let _ = accepted.send(result);
        return Ok(None);
    }
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return Ok(None);
    };
    if let Some(id) = value.get("id").cloned() {
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if shared
            && server_request_thread_id(&params)
                .is_some_and(|request_thread_id| request_thread_id != expected_thread_id)
        {
            return Ok(None);
        }
        if supported_interaction_method(method)
            && server_request_matches_turn(&params, expected_thread_id, turn_id.as_deref(), method)
        {
            queue_server_interaction(stdin, events, method, id, params).await?;
        } else {
            respond_to_server_request(stdin, id, method).await?;
        }
        return Ok(None);
    }
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let matches_thread = notification_matches_thread(&params, expected_thread_id);
    if matches_thread {
        if turn_id.is_none()
            && let Some(observed_turn_id) = notification_turn_id(&params).map(str::to_string)
        {
            *turn_id = Some(observed_turn_id.clone());
            let _ = events
                .send(CodexAppServerLiveTurnEvent::TurnAssociated {
                    turn_id: observed_turn_id,
                })
                .await;
        }
    }
    let matches_turn = notification_matches_turn(&params, turn_id.as_deref());
    let is_thread_level = notification_is_thread_level(method);
    let has_notification_turn_id = notification_turn_id(&params).is_some();
    let should_forward = if is_thread_level {
        // A billed response can arrive before any visible assistant output.
        (method == "thread/tokenUsage/updated" && matches_turn && has_notification_turn_id)
            || (*saw_current_turn_notification && (matches_turn || !has_notification_turn_id))
    } else {
        matches_turn
    };
    if matches_thread && should_forward {
        let _ = events
            .send(CodexAppServerLiveTurnEvent::Notification {
                method: method.to_string(),
                params: params.clone(),
            })
            .await;
    }
    if matches_thread
        && matches_turn
        && has_notification_turn_id
        && notification_confirms_current_turn_activity(method, &params)
    {
        *saw_current_turn_notification = true;
    }
    if method != "turn/completed" || !matches_thread || !matches_turn {
        return Ok(None);
    }
    let turn = params.get("turn").cloned().unwrap_or(Value::Null);
    let status = match turn
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed")
    {
        "completed" => CodexAppServerTurnTerminalStatus::Completed,
        "interrupted" => CodexAppServerTurnTerminalStatus::Interrupted,
        _ => CodexAppServerTurnTerminalStatus::Failed,
    };
    Ok(Some(CodexAppServerLiveTurnOutcome {
        thread_id: expected_thread_id.to_string(),
        turn_id: turn_id.clone(),
        status,
        turn: Some(turn),
    }))
}

async fn queue_server_interaction(
    stdin: &mut AppServerWriter,
    events: &mpsc::Sender<CodexAppServerLiveTurnEvent>,
    method: &str,
    request_id: Value,
    params: Value,
) -> Result<()> {
    let (responder, response_rx) = oneshot::channel();
    let mut response_writer = stdin.clone();
    let fallback_id = request_id.clone();
    let fallback_method = method.to_string();
    tokio::spawn(async move {
        let response = response_rx.await.unwrap_or_else(|_| {
            let (acknowledgement, _) = oneshot::channel();
            CodexAppServerServerResponse {
                response: Some(rejected_server_request(&fallback_id, &fallback_method)),
                acknowledgement,
            }
        });
        let result = match response.response {
            Some(response) => write_json_line(&mut response_writer, &response)
                .await
                .map_err(|error| error.to_string()),
            None => Ok(()),
        };
        let _ = response.acknowledgement.send(result);
    });
    let event = CodexAppServerLiveTurnEvent::InteractionRequired {
        method: method.to_string(),
        request_id,
        params,
        responder,
    };
    events
        .send(event)
        .await
        .map_err(|_| CoreError::InvalidInput("Codex interaction broker is unavailable".into()))
}

async fn respond_to_server_request(
    stdin: &mut AppServerWriter,
    id: Value,
    method: &str,
) -> Result<()> {
    let response = match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({ "id": id, "result": { "decision": "decline" } })
        }
        "execCommandApproval" | "applyPatchApproval" => json!({
            "id": id,
            "result": { "decision": { "denied": { "rejection": "Denied by io-workbench because the request could not be displayed safely." } } }
        }),
        "item/permissions/requestApproval" => {
            json!({ "id": id, "result": { "permissions": {}, "scope": "turn" } })
        }
        "item/tool/requestUserInput" => json!({
            "id": id,
            "error": {
                "code": -32000,
                "message": "Workbench could not present this user-input request",
            },
        }),
        "mcpServer/elicitation/request" => json!({
            "id": id,
            "result": { "action": "decline", "content": null },
        }),
        "item/tool/call" => json!({
            "id": id,
            "result": {
                "contentItems": [
                    {
                        "type": "inputText",
                        "text": "io-workbench does not provide client-side dynamic tools for this run",
                    }
                ],
                "success": false,
            },
        }),
        "account/chatgptAuthTokens/refresh" => {
            json!({
                "id": id,
                "error": {
                    "code": -32000,
                    "message": "io-workbench does not provide external ChatGPT auth tokens for Codex app-server",
                },
            })
        }
        "attestation/generate" => {
            json!({
                "id": id,
                "error": {
                    "code": -32000,
                    "message": "io-workbench does not provide client attestation for Codex app-server",
                },
            })
        }
        _ => rejected_server_request(&id, method),
    };
    write_json_line(stdin, &response).await
}

fn supported_interaction_method(method: &str) -> bool {
    matches!(
        method,
        "item/commandExecution/requestApproval"
            | "item/fileChange/requestApproval"
            | "item/permissions/requestApproval"
            | "item/tool/requestUserInput"
            | "mcpServer/elicitation/request"
            | "execCommandApproval"
            | "applyPatchApproval"
    )
}

fn server_request_matches_turn(
    params: &Value,
    expected_thread_id: &str,
    turn_id: Option<&str>,
    method: &str,
) -> bool {
    if server_request_thread_id(params) != Some(expected_thread_id) {
        return false;
    }
    let request_turn_id = notification_turn_id(params);
    if matches!(method, "execCommandApproval" | "applyPatchApproval") {
        return true;
    }
    match (turn_id, request_turn_id) {
        (Some(expected), Some(requested)) => expected == requested,
        (None, Some(_)) => true,
        (_, None) => method == "mcpServer/elicitation/request",
    }
}

fn server_request_thread_id(params: &Value) -> Option<&str> {
    params
        .get("threadId")
        .or_else(|| params.get("thread_id"))
        .or_else(|| params.get("conversationId"))
        .and_then(Value::as_str)
}

fn rejected_server_request(request_id: &Value, method: &str) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({ "id": request_id, "result": { "decision": "decline" } })
        }
        "execCommandApproval" | "applyPatchApproval" => json!({
            "id": request_id,
            "result": { "decision": { "denied": { "rejection": "Denied by io-workbench because the request could not be displayed safely." } } }
        }),
        "item/permissions/requestApproval" => {
            json!({ "id": request_id, "result": { "permissions": {}, "scope": "turn" } })
        }
        "mcpServer/elicitation/request" => json!({
            "id": request_id,
            "result": { "action": "decline", "content": null },
        }),
        "item/tool/requestUserInput" => json!({
            "id": request_id,
            "error": {
                "code": -32000,
                "message": "Workbench could not present this user-input request",
            },
        }),
        _ => json!({
            "id": request_id,
            "error": {
                "code": -32601,
                "message": format!("io-workbench cannot satisfy app-server request: {method}"),
            },
        }),
    }
}
