#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatCommandsQuery {
    #[serde(flatten)]
    context: iowb_protocol::ChatCommandContext,
    #[serde(default)]
    refresh: bool,
}

async fn resolve_command_context(
    state: &AppState,
    user_id: &str,
    context: &mut iowb_protocol::ChatCommandContext,
) -> Result<()> {
    if let Some(id) = context.session_id.as_deref() {
        validate_session_id(id)?;
    }
    let requested_runtime = context.requested_runtime.take();
    let imported = state
        .native_chat_configuration(context.provider, context.session_id.as_deref())
        .await;
    context.runtime = requested_chat_runtime(
        state,
        user_id,
        context.provider,
        context.session_id.as_deref(),
        requested_runtime,
        imported.as_ref(),
    )
    .ok_or_else(|| ServerError::new(StatusCode::CONFLICT, unknown_claude_route_message()))?;
    Ok(())
}

fn codex_goal_gateway_configuration_problem(
    state: &AppState,
    user_id: &str,
    context: &iowb_protocol::ChatCommandContext,
) -> Option<&'static str> {
    (context.provider == Provider::Codex
        && context.runtime == ChatRuntime::IoGateway
        && direct_ai_runtime_config_for_user(state, user_id, Provider::Codex).is_none())
    .then_some("Configure IO Gateway URL and credentials to use Codex /goal on this route.")
}

async fn chat_commands_catalog(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Query(mut query): Query<ChatCommandsQuery>,
) -> Result<Json<iowb_protocol::ChatCommandCatalog>> {
    resolve_command_context(&state, &user.0.id, &mut query.context).await?;
    let mut catalog = state
        .chat_command_catalog(&query.context, &user.0.id, query.refresh)
        .await?;
    if let Some(reason) =
        codex_goal_gateway_configuration_problem(&state, &user.0.id, &query.context)
        && let Some(goal) = catalog
            .commands
            .iter_mut()
            .find(|command| command.id == "codex:goal")
    {
        goal.available = false;
        goal.reason = Some(reason.into());
    }
    Ok(Json(catalog))
}

async fn prepare_chat_command(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(mut request): Json<iowb_protocol::PrepareChatCommandRequest>,
) -> Result<Json<iowb_protocol::PreparedChatCommand>> {
    if request.prompt.len() > 256 * 1024 {
        return Err(ServerError::new(
            StatusCode::BAD_REQUEST,
            "command input is too large",
        ));
    }
    resolve_command_context(&state, &user.0.id, &mut request.context).await?;
    state
        .chat_command_catalog(&request.context, &user.0.id, true)
        .await?;
    let prepared = state.prepare_chat_command(&request, &user.0.id).await?;
    if prepared.action == iowb_protocol::ChatCommandAction::Goal
        && let Some(reason) =
            codex_goal_gateway_configuration_problem(&state, &user.0.id, &request.context)
    {
        return Err(ServerError::new(StatusCode::CONFLICT, reason));
    }
    Ok(Json(prepared))
}

async fn execute_chat_goal_command(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(mut request): Json<iowb_protocol::ChatGoalCommandRequest>,
) -> Result<Json<iowb_protocol::ChatGoalCommandResponse>> {
    if request.prompt.len() > 256 * 1024 {
        return Err(ServerError::new(
            StatusCode::BAD_REQUEST,
            "goal command input is too large",
        ));
    }
    resolve_command_context(&state, &user.0.id, &mut request.context).await?;
    let gateway_config = (request.context.runtime == ChatRuntime::IoGateway)
        .then(|| direct_ai_runtime_config_for_user(&state, &user.0.id, Provider::Codex))
        .flatten();
    Ok(Json(
        state
            .chat_goal_command_with_gateway_config(&request, &user.0.id, gateway_config)
            .await?,
    ))
}
