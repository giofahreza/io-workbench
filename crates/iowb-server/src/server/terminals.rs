use base64::{Engine as _, engine::general_purpose::STANDARD};

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TerminalSnapshotQuery {
    #[serde(default)]
    after_sequence: u64,
}

async fn start_terminal(
    State(state): State<AppState>,
    Json(request): Json<iowb_protocol::TerminalStartRequest>,
) -> Result<Json<iowb_protocol::TerminalStartResponse>> {
    if let Some(cwd) = request.cwd.as_ref() {
        let path = state
            .path_validator
            .validate_path(PathBuf::from(cwd), false)
            .await?;
        if !path.is_dir() {
            return Err(CoreError::InvalidInput(
                "terminal working directory must be a directory".into(),
            )
            .into());
        }
    }
    Ok(Json(state.processes.start_terminal(request).await?))
}

async fn terminal_snapshot(
    State(state): State<AppState>,
    AxumPath(process_id): AxumPath<String>,
    Query(query): Query<TerminalSnapshotQuery>,
) -> Result<Json<iowb_protocol::TerminalSnapshotResponse>> {
    Ok(Json(
        state
            .processes
            .terminal_snapshot(&process_id, query.after_sequence)
            .await?,
    ))
}

async fn terminal_workspace(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    Ok(Json(
        state.terminal_workspaces.load_workspace(&user.0.id).await?,
    ))
}

async fn create_terminal_tab(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(mut request): Json<iowb_protocol::TerminalTabCreateRequest>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    request.cwd = validate_terminal_workspace_cwd(&state, &request.cwd).await?;
    Ok(Json(
        state
            .terminal_workspaces
            .create_tab(&user.0.id, request)
            .await?,
    ))
}

async fn rename_terminal_tab(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(tab_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::TerminalTabRenameRequest>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    Ok(Json(
        state
            .terminal_workspaces
            .rename_tab(&user.0.id, &tab_id, &request.title)
            .await?,
    ))
}

async fn close_terminal_tab(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(tab_id): AxumPath<String>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    Ok(Json(
        state
            .terminal_workspaces
            .close_tab(&user.0.id, &tab_id)
            .await?,
    ))
}

async fn split_terminal_pane(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(tab_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::TerminalPaneSplitRequest>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    let cwd = state
        .terminal_workspaces
        .pane_cwd(&user.0.id, &request.pane_id)
        .await?;
    validate_terminal_workspace_cwd(&state, &cwd).await?;
    Ok(Json(
        state
            .terminal_workspaces
            .split_pane(&user.0.id, &tab_id, request)
            .await?,
    ))
}

async fn close_terminal_pane(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath((tab_id, pane_id)): AxumPath<(String, String)>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    Ok(Json(
        state
            .terminal_workspaces
            .close_pane(&user.0.id, &tab_id, &pane_id)
            .await?,
    ))
}

async fn update_terminal_layout(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(tab_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::TerminalPaneLayoutRequest>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    Ok(Json(
        state
            .terminal_workspaces
            .set_layout(&user.0.id, &tab_id, request)
            .await?,
    ))
}

async fn restart_terminal_pane(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(pane_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::ProcessResizeRequest>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    let cwd = state
        .terminal_workspaces
        .pane_cwd(&user.0.id, &pane_id)
        .await?;
    validate_terminal_workspace_cwd(&state, &cwd).await?;
    Ok(Json(
        state
            .terminal_workspaces
            .restart_pane(&user.0.id, &pane_id, request.cols, request.rows)
            .await?,
    ))
}

async fn set_terminal_pane_cwd(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(pane_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::TerminalPaneCwdRequest>,
) -> Result<Json<iowb_protocol::TerminalWorkspaceResponse>> {
    let cwd = validate_terminal_workspace_cwd(&state, &request.cwd).await?;
    Ok(Json(
        state
            .terminal_workspaces
            .set_pane_cwd(&user.0.id, &pane_id, &cwd)
            .await?,
    ))
}

async fn terminal_pane_snapshot(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(pane_id): AxumPath<String>,
    Query(query): Query<TerminalSnapshotQuery>,
) -> Result<Json<iowb_protocol::TerminalSnapshotResponse>> {
    let process_id = state
        .terminal_workspaces
        .process_for_pane(&user.0.id, &pane_id)
        .await?;
    Ok(Json(
        state
            .processes
            .terminal_snapshot(&process_id, query.after_sequence)
            .await?,
    ))
}

async fn terminal_pane_input(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(pane_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::ProcessInputRequest>,
) -> Result<Json<iowb_protocol::PlaceholderResponse>> {
    let process_id = state
        .terminal_workspaces
        .process_for_pane(&user.0.id, &pane_id)
        .await?;
    let snapshot = state.processes.terminal_snapshot(&process_id, 0).await?;
    if !snapshot.running {
        return Err(CoreError::Conflict("terminal pane is stopped".into()).into());
    }
    state
        .processes
        .write_input(&process_id, terminal_input_bytes(request)?)
        .await?;
    Ok(Json(iowb_protocol::PlaceholderResponse {
        implemented: true,
        message: "terminal input sent".into(),
    }))
}

fn terminal_input_bytes(request: iowb_protocol::ProcessInputRequest) -> Result<Vec<u8>> {
    match request.data_base64 {
        Some(encoded) => STANDARD
            .decode(encoded)
            .map_err(|error| CoreError::InvalidInput(format!("terminal input bytes are invalid: {error}")).into()),
        None => Ok(request.data.into_bytes()),
    }
}

async fn terminal_pane_resize(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(pane_id): AxumPath<String>,
    Json(request): Json<iowb_protocol::ProcessResizeRequest>,
) -> Result<Json<iowb_protocol::PlaceholderResponse>> {
    state
        .terminal_workspaces
        .resize_pane(
            &user.0.id,
            &pane_id,
            request.cols.clamp(2, 300) as u16,
            request.rows.clamp(2, 160) as u16,
        )
        .await?;
    Ok(Json(iowb_protocol::PlaceholderResponse {
        implemented: true,
        message: "terminal pane resized".into(),
    }))
}

async fn validate_terminal_workspace_cwd(state: &AppState, cwd: &str) -> Result<String> {
    let path = state
        .path_validator
        .validate_path(PathBuf::from(cwd.trim()), false)
        .await?;
    if !path.is_dir() {
        return Err(CoreError::InvalidInput(
            "terminal working directory must be a directory".into(),
        )
        .into());
    }
    path.to_str().map(str::to_string).ok_or_else(|| {
        CoreError::InvalidInput("terminal working directory is not UTF-8".into()).into()
    })
}
