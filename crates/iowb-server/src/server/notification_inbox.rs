// The in-app notification list and its phone pushes. The server is the only
// store: Android does not run app code for notifications received in the
// background, so a client cannot be relied on to keep a copy.

const FCM_ANDROID_OPEN_NOTIFICATION_ACTION: &str = "io.workbench.mobile.OPEN_NOTIFICATION";
const NOTIFICATION_LIST_LIMIT: usize = 200;
const NOTIFICATION_SUMMARY_CHARS: usize = 180;

fn publish_inbox_changed(state: &AppState, user_id: &str) {
    state.ws_hub.publish(WsServerEvent::InboxChanged {
        owner_user_id: user_id.to_string(),
    });
}

fn deliver_notification(
    state: &AppState,
    notification: iowb_storage::InboxNotification,
) -> Result<()> {
    state.storage.put_notification(&notification)?;
    publish_inbox_changed(state, &notification.user_id);
    let preferences = state.storage.get_setting(&user_setting_key(
        &notification.user_id,
        "notification-preferences",
    ))?;
    let push_enabled = preferences
        .as_ref()
        .and_then(|value| value.pointer("/channels/fcm"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if push_enabled && let Some(config) = fcm_config_from_env() {
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = push_notification(&state, &config, &notification).await {
                warn!(error = %error, notification_id = %notification.id, "failed to push notification");
            }
        });
    }
    Ok(())
}

async fn push_notification(
    state: &AppState,
    config: &FcmConfig,
    notification: &iowb_storage::InboxNotification,
) -> anyhow::Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let tokens = state
        .storage
        .list_fcm_tokens_for_user(&notification.user_id)?;
    let server_id = state.config.server_id();
    send_fcm_push(
        state,
        &client,
        config,
        tokens,
        &inbox_push(notification, &server_id),
    )
    .await
}

fn inbox_push<'a>(
    notification: &'a iowb_storage::InboxNotification,
    server_id: &str,
) -> FcmPush<'a> {
    let quiet = notification.level == "info";
    FcmPush {
        title: &notification.title,
        body: &notification.summary,
        data: serde_json::json!({
            "event": "notification",
            "notificationId": notification.id,
            "serverId": server_id,
            "quiet": quiet.to_string(),
        }),
        tap_action: FCM_ANDROID_OPEN_NOTIFICATION_ACTION,
        quiet,
    }
}

fn notification_not_found() -> ServerError {
    ServerError::new(StatusCode::NOT_FOUND, "Notification not found")
}

async fn list_notifications(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Result<Json<Value>> {
    let mut notifications = serde_json::to_value(
        state
            .storage
            .list_notifications(&user.0.id, NOTIFICATION_LIST_LIMIT)?,
    )
    .unwrap_or_default();
    for notification in notifications.as_array_mut().into_iter().flatten() {
        if let Some(fields) = notification.as_object_mut() {
            fields.remove("body");
        }
    }
    Ok(Json(serde_json::json!({
        "notifications": notifications,
        "unread": state.storage.unread_notification_count(&user.0.id)?,
    })))
}

async fn get_notification(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    let notification = state
        .storage
        .get_notification(&user.0.id, &id)?
        .ok_or_else(notification_not_found)?;
    let mut blocked_tools = Vec::new();
    if let (Some(schedule_id), Some(run_id)) = (&notification.source_id, &notification.run_id)
        && let Some(schedule) = state.storage.get_schedule(&user.0.id, schedule_id)?
        && let Some(run) = state.storage.get_schedule_run(run_id)?
    {
        blocked_tools = blocked_tool_choices(&schedule, &run);
    }
    Ok(Json(serde_json::json!({
        "notification": notification,
        "blockedTools": blocked_tools,
    })))
}

async fn delete_notification(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    if !state.storage.delete_notification(&user.0.id, &id)? {
        return Err(notification_not_found());
    }
    publish_inbox_changed(&state, &user.0.id);
    Ok(Json(serde_json::json!({ "success": true })))
}

async fn read_notification(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    if state.storage.get_notification(&user.0.id, &id)?.is_none() {
        return Err(notification_not_found());
    }
    if state
        .storage
        .mark_notifications_read(&user.0.id, Some(&id))?
        > 0
    {
        publish_inbox_changed(&state, &user.0.id);
    }
    Ok(Json(serde_json::json!({ "success": true })))
}

async fn read_all_notifications(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Result<Json<Value>> {
    if state.storage.mark_notifications_read(&user.0.id, None)? > 0 {
        publish_inbox_changed(&state, &user.0.id);
    }
    Ok(Json(serde_json::json!({ "success": true })))
}
