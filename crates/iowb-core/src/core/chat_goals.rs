use std::path::{Path, PathBuf};

use iowb_protocol::{
    ChatCommandAction, ChatGoalCommandRequest, ChatGoalCommandResponse, PrepareChatCommandRequest,
    Provider, SessionSummary, leading_chat_command,
};
use serde_json::{Value, json};

use crate::{
    AppState, CodexAppServerLaunchOptions, CoreError, DirectAiRuntimeConfig, Result,
    agent_cli_model_arg, codex_app_server_launch_options, effective_codex_reasoning_effort,
    normalize_agent_mode, stored_codex_profile_for_user,
};

impl AppState {
    pub async fn chat_goal_command(
        &self,
        request: &ChatGoalCommandRequest,
        user: &str,
    ) -> Result<ChatGoalCommandResponse> {
        self.chat_goal_command_with_gateway_config(request, user, None)
            .await
    }

    pub async fn chat_goal_command_with_gateway_config(
        &self,
        request: &ChatGoalCommandRequest,
        user: &str,
        gateway_config: Option<DirectAiRuntimeConfig>,
    ) -> Result<ChatGoalCommandResponse> {
        if request.context.provider != Provider::Codex {
            return Err(CoreError::InvalidInput(
                "Codex goal operations require a Codex chat.".into(),
            ));
        }

        let cwd = self
            .path_validator
            .validate_path(PathBuf::from(&request.context.project_path), false)
            .await?;
        if !cwd.is_dir() {
            return Err(CoreError::InvalidInput(
                "project path must be a directory".into(),
            ));
        }

        self.chat_command_catalog(&request.context, user, true)
            .await?;
        let prepared = self
            .prepare_chat_command(
                &PrepareChatCommandRequest {
                    context: request.context.clone(),
                    prompt: request.prompt.clone(),
                    command_id: request.command_id.clone(),
                },
                user,
            )
            .await?;
        if prepared.action != ChatCommandAction::Goal {
            return Err(CoreError::InvalidInput(
                "Expected a Codex /goal command.".into(),
            ));
        }

        let (_, arguments) = leading_chat_command(&request.prompt)
            .ok_or_else(|| CoreError::InvalidInput("Expected a Codex /goal command.".into()))?;
        let args = arguments.trim();
        let session = match request.context.session_id.as_deref() {
            Some(id) => Some(self.sessions.get(id).await?),
            None => None,
        };
        let selected_model = session
            .as_ref()
            .and_then(|session| session.model.as_deref())
            .or(request.context.model.as_deref());
        let thread_id = session
            .as_ref()
            .and_then(|session| session.native_session_id.clone());
        let mut _thread_mutation = match thread_id.as_deref() {
            Some(thread_id) => Some(self.codex_thread_mutation_lock(thread_id).await),
            None => None,
        };
        let gateway_runtime_key = thread_id
            .as_deref()
            .filter(|_| request.context.runtime == iowb_protocol::ChatRuntime::IoGateway)
            .map(|thread_id| gateway_goal_runtime_key(user, thread_id));

        let native_codex_profile =
            if request.context.runtime == iowb_protocol::ChatRuntime::NativeCli {
                stored_codex_profile_for_user(&self.storage, Some(user))?
            } else {
                None
            };
        let launch_options = codex_app_server_launch_options(
            request.context.runtime,
            gateway_config.as_ref(),
            native_codex_profile.as_deref(),
        )?
        .ok_or_else(|| CoreError::InvalidInput("Codex app-server is unavailable.".into()))?;

        if request.edited_objective.is_some() && args != "edit" {
            return Err(CoreError::InvalidInput(
                "An edited objective is valid only for `/goal edit`.".into(),
            ));
        }
        if args == "edit" && request.edited_objective.is_none() {
            let goal = self
                .read_session_goal(
                    thread_id.as_deref(),
                    &launch_options,
                    gateway_runtime_key.as_deref(),
                )
                .await?;
            return Ok(match goal {
                Some(goal) => input_goal_response(
                    &format!("Edit the current goal.\n\n{}", codex_goal_summary(&goal)),
                    goal.get("objective")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    goal.get("updatedAt").and_then(Value::as_i64),
                    session.map(|session| session.id),
                ),
                None => input_goal_response(
                    "No goal is set. Enter an objective to create one.",
                    "",
                    None,
                    session.map(|session| session.id),
                ),
            });
        }

        match args {
            "" => {
                let goal = self
                    .read_session_goal(
                        thread_id.as_deref(),
                        &launch_options,
                        gateway_runtime_key.as_deref(),
                    )
                    .await?;
                return Ok(match goal {
                    Some(goal) => {
                        goal_response(codex_goal_summary(&goal), session.map(|session| session.id))
                    }
                    None => input_goal_response(
                        "No goal is set. Enter an objective to create one.",
                        "",
                        None,
                        session.map(|session| session.id),
                    ),
                });
            }
            "pause" => {
                let Some(thread_id) = thread_id.as_deref() else {
                    return Ok(goal_response(
                        "No goal is set.",
                        session.map(|session| session.id),
                    ));
                };
                let Some(goal) = self
                    .codex_app_server
                    .get_thread_goal(
                        thread_id,
                        Some(&launch_options),
                        gateway_runtime_key.as_deref(),
                    )
                    .await?
                else {
                    return Ok(goal_response(
                        "No goal is set.",
                        session.map(|session| session.id),
                    ));
                };
                return match goal.get("status").and_then(Value::as_str) {
                    Some("paused") => Ok(goal_response(
                        "Goal is already paused.",
                        session.map(|session| session.id),
                    )),
                    Some("active") => {
                        let updated = self
                            .codex_app_server
                            .set_thread_goal(
                                thread_id,
                                None,
                                Some("paused"),
                                None,
                                Some(&launch_options),
                                gateway_runtime_key.as_deref(),
                            )
                            .await?;
                        Ok(goal_response(
                            codex_goal_summary(&updated),
                            session.map(|session| session.id),
                        ))
                    }
                    status => Err(CoreError::Conflict(format!(
                        "Cannot pause a goal in {} status.",
                        status.unwrap_or("unknown")
                    ))),
                };
            }
            "resume" => {
                let Some(thread_id) = thread_id.as_deref() else {
                    return Ok(goal_response(
                        "No goal is set.",
                        session.map(|session| session.id),
                    ));
                };
                let Some(goal) = self
                    .codex_app_server
                    .get_thread_goal(
                        thread_id,
                        Some(&launch_options),
                        gateway_runtime_key.as_deref(),
                    )
                    .await?
                else {
                    return Ok(goal_response(
                        "No goal is set.",
                        session.map(|session| session.id),
                    ));
                };
                return match goal.get("status").and_then(Value::as_str) {
                    Some("active") => Ok(goal_response(
                        "Goal is already active.",
                        session.map(|session| session.id),
                    )),
                    Some("paused") => {
                        let updated = self
                            .codex_app_server
                            .set_thread_goal(
                                thread_id,
                                None,
                                Some("active"),
                                None,
                                Some(&launch_options),
                                gateway_runtime_key.as_deref(),
                            )
                            .await?;
                        Ok(goal_response(
                            codex_goal_summary(&updated),
                            session.map(|session| session.id),
                        ))
                    }
                    status => Err(CoreError::Conflict(format!(
                        "Cannot resume a goal in {} status.",
                        status.unwrap_or("unknown")
                    ))),
                };
            }
            "clear" => {
                let Some(thread_id) = thread_id.as_deref() else {
                    return Ok(goal_response(
                        "No goal is set.",
                        session.map(|session| session.id),
                    ));
                };
                let cleared = self
                    .codex_app_server
                    .clear_thread_goal(
                        thread_id,
                        Some(&launch_options),
                        gateway_runtime_key.as_deref(),
                    )
                    .await?;
                return Ok(goal_response(
                    if cleared {
                        "Goal cleared."
                    } else {
                        "No goal is set."
                    },
                    session.map(|session| session.id),
                ));
            }
            _ => {}
        }

        let (objective, edit_existing) =
            if let Some(objective) = request.edited_objective.as_deref() {
                (validate_goal_objective(objective)?, true)
            } else if let Some(objective) = args.strip_prefix("edit ") {
                (validate_goal_objective(objective)?, true)
            } else {
                (validate_goal_objective(args)?, false)
            };
        let current_goal = self
            .read_session_goal(
                thread_id.as_deref(),
                &launch_options,
                gateway_runtime_key.as_deref(),
            )
            .await?;

        if edit_existing {
            if request.confirm_replace {
                return Err(CoreError::InvalidInput(
                    "Replacement confirmation is not valid for an edit.".into(),
                ));
            }
            if request.edited_objective.is_some() {
                if let Some(current) = current_goal.as_ref() {
                    check_expected_goal_version(current, request.expected_goal_updated_at)?;
                } else if request.expected_goal_updated_at.is_some() {
                    return Err(CoreError::Conflict(
                        "The goal changed after the edit prompt. View it again before saving."
                            .into(),
                    ));
                }
            } else if request.expected_goal_updated_at.is_some() {
                return Err(CoreError::InvalidInput(
                    "Edit version data must accompany an edited objective.".into(),
                ));
            }
        } else if let Some(current) = current_goal.as_ref() {
            if current.get("status").and_then(Value::as_str) != Some("complete") {
                let updated_at = goal_updated_at(current)?;
                if !request.confirm_replace {
                    return Ok(ChatGoalCommandResponse {
                        message: Some(format!(
                            "Replace this unfinished goal?\n\n{}",
                            codex_goal_summary(current)
                        )),
                        input_required: false,
                        input_value: None,
                        confirmation_required: true,
                        replacement_objective: Some(objective),
                        expected_goal_updated_at: Some(updated_at),
                        session_id: session.as_ref().map(|session| session.id.clone()),
                    });
                }
                if request.expected_goal_updated_at != Some(updated_at) {
                    return Err(CoreError::Conflict(
                        "The goal changed after the replacement prompt. View it again before confirming.".into(),
                    ));
                }
            } else if request.confirm_replace || request.expected_goal_updated_at.is_some() {
                return Err(CoreError::Conflict(
                    "The goal changed after the replacement prompt. View it again before confirming.".into(),
                ));
            }
        } else if request.confirm_replace || request.expected_goal_updated_at.is_some() {
            return Err(CoreError::Conflict(
                "The goal changed after the replacement prompt. View it again before confirming."
                    .into(),
            ));
        }

        let (thread_id, created_thread) = match thread_id {
            Some(thread_id) => (thread_id, false),
            None => {
                let start_session = goal_thread_settings(
                    session.as_ref(),
                    request,
                    selected_model,
                    &cwd.display().to_string(),
                )?;
                let params = codex_goal_thread_start_params(
                    &start_session,
                    &cwd,
                    start_session.model.as_deref(),
                );
                (
                    self.codex_app_server
                        .start_thread_for_goal(params, Some(&launch_options))
                        .await?,
                    true,
                )
            }
        };
        if _thread_mutation.is_none() {
            _thread_mutation = Some(self.codex_thread_mutation_lock(&thread_id).await);
        }

        let gateway_runtime_key = (request.context.runtime
            == iowb_protocol::ChatRuntime::IoGateway)
            .then(|| gateway_goal_runtime_key(user, &thread_id));

        let goal = self
            .codex_app_server
            .set_thread_goal(
                &thread_id,
                Some(&objective),
                if edit_existing && !created_thread {
                    None
                } else {
                    Some("active")
                },
                None,
                Some(&launch_options),
                gateway_runtime_key.as_deref(),
            )
            .await?;

        let session_id = if created_thread {
            let start_session = goal_thread_settings(
                session.as_ref(),
                request,
                selected_model,
                &cwd.display().to_string(),
            )?;
            let saved = match session {
                Some(session) => session,
                None => {
                    self.sessions
                        .create_or_update(
                            Provider::Codex,
                            cwd.display().to_string(),
                            None,
                            false,
                            start_session.model.clone(),
                            Some(request.context.runtime),
                            start_session.effort.clone(),
                            start_session.mode.clone(),
                            start_session.thinking,
                            start_session.fast,
                        )
                        .await?
                }
            };
            self.sessions
                .set_native_session_id(&saved.id, thread_id.clone())
                .await?;
            self.sessions
                .set_native_rollout_owned_by_provider(&saved.id, true)
                .await?;
            if request.context.session_id.is_none() {
                self.sessions.set_active(&saved.id, false).await?;
            }
            Some(saved.id)
        } else {
            session.map(|session| session.id)
        };

        Ok(goal_response(codex_goal_summary(&goal), session_id))
    }

    async fn read_session_goal(
        &self,
        thread_id: Option<&str>,
        launch_options: &CodexAppServerLaunchOptions,
        gateway_runtime_key: Option<&str>,
    ) -> Result<Option<Value>> {
        let Some(thread_id) = thread_id else {
            return Ok(None);
        };
        self.codex_app_server
            .get_thread_goal(thread_id, Some(launch_options), gateway_runtime_key)
            .await
    }
}

fn gateway_goal_runtime_key(user: &str, thread_id: &str) -> String {
    format!("{user}:{thread_id}")
}

fn validate_goal_objective(value: &str) -> Result<String> {
    let objective = value.trim();
    if objective.is_empty() {
        return Err(CoreError::InvalidInput(
            "Goal objective must not be empty.".into(),
        ));
    }
    if objective.chars().count() > 4_000 {
        return Err(CoreError::InvalidInput(
            "Goal objective must be 4,000 characters or fewer.".into(),
        ));
    }
    Ok(objective.to_string())
}

fn goal_updated_at(goal: &Value) -> Result<i64> {
    goal.get("updatedAt")
        .and_then(Value::as_i64)
        .ok_or_else(|| CoreError::InvalidInput("Codex returned a goal without a version.".into()))
}

fn check_expected_goal_version(goal: &Value, expected: Option<i64>) -> Result<()> {
    if expected != Some(goal_updated_at(goal)?) {
        return Err(CoreError::Conflict(
            "The goal changed after the edit prompt. View it again before saving.".into(),
        ));
    }
    Ok(())
}

fn goal_response(
    message: impl Into<String>,
    session_id: Option<String>,
) -> ChatGoalCommandResponse {
    ChatGoalCommandResponse {
        message: Some(message.into()),
        input_required: false,
        input_value: None,
        confirmation_required: false,
        replacement_objective: None,
        expected_goal_updated_at: None,
        session_id,
    }
}

fn input_goal_response(
    message: &str,
    input_value: &str,
    updated_at: Option<i64>,
    session_id: Option<String>,
) -> ChatGoalCommandResponse {
    ChatGoalCommandResponse {
        message: Some(message.to_string()),
        input_required: true,
        input_value: Some(input_value.to_string()),
        confirmation_required: false,
        replacement_objective: None,
        expected_goal_updated_at: updated_at,
        session_id,
    }
}

fn codex_goal_status_label(status: &str) -> &str {
    match status {
        "active" => "active",
        "paused" => "paused",
        "blocked" => "stalled",
        "usageLimited" => "usage limited",
        "budgetLimited" => "limited by budget",
        "complete" => "complete",
        _ => "unknown",
    }
}

fn codex_goal_summary(goal: &Value) -> String {
    let status = goal
        .get("status")
        .and_then(Value::as_str)
        .map(codex_goal_status_label)
        .unwrap_or("unknown");
    let objective = goal
        .get("objective")
        .and_then(Value::as_str)
        .unwrap_or("(empty objective)");
    let time_used = goal
        .get("timeUsedSeconds")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tokens_used = goal.get("tokensUsed").and_then(Value::as_u64).unwrap_or(0);
    let token_budget = goal
        .get("tokenBudget")
        .and_then(Value::as_u64)
        .map(|budget| format!(" / {budget}"))
        .unwrap_or_default();
    format!(
        "Goal {status}\n\n{objective}\n\nTime used: {time_used}s · Tokens: {tokens_used}{token_budget}"
    )
}

fn goal_thread_settings(
    existing: Option<&SessionSummary>,
    request: &ChatGoalCommandRequest,
    selected_model: Option<&str>,
    project_path: &str,
) -> Result<SessionSummary> {
    let mut session = existing.cloned().unwrap_or_else(|| SessionSummary {
        provider: Provider::Codex,
        project_path: project_path.to_string(),
        ..Default::default()
    });
    if session.model.as_deref().is_none_or(str::is_empty) {
        session.model = selected_model.map(str::to_string);
    }
    if existing.is_none() {
        session.effort = request.effort.clone();
        session.thinking = request.thinking;
        session.fast = request.fast;
        session.mode = request
            .mode
            .as_deref()
            .map(|mode| {
                normalize_agent_mode(mode)
                    .ok_or_else(|| {
                        CoreError::InvalidInput("Unsupported Codex sandbox mode.".into())
                    })
                    .map(str::to_string)
            })
            .transpose()?;
    }
    if let Some(mode) = session.mode.as_deref() {
        session.mode = Some(
            normalize_agent_mode(mode)
                .ok_or_else(|| CoreError::InvalidInput("Unsupported Codex sandbox mode.".into()))?
                .to_string(),
        );
    }
    Ok(session)
}

fn codex_goal_thread_start_params(
    session: &SessionSummary,
    cwd: &Path,
    model: Option<&str>,
) -> Value {
    let mut params = json!({
        "cwd": cwd.display().to_string(),
        "ephemeral": false,
    });
    if let Some(model) = model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .and_then(|model| agent_cli_model_arg(Provider::Codex, model))
    {
        params["model"] = json!(model);
    }
    if let Some(fast) = session.fast {
        params["serviceTier"] = json!(if fast { "fast" } else { "default" });
    }
    let mut config = json!({});
    if let Some(effort) = effective_codex_reasoning_effort(
        session.effort.as_deref(),
        session.thinking.unwrap_or(false),
    ) {
        config["model_reasoning_effort"] = json!(effort);
    }
    match session.mode.as_deref().and_then(normalize_agent_mode) {
        Some("plan") | Some("read-only") => params["sandbox"] = json!("read-only"),
        Some("accept-edits") => {
            params["sandbox"] = json!("workspace-write");
            config["sandbox_workspace_write"] = json!({"network_access": false});
        }
        Some("bypass") => params["sandbox"] = json!("danger-full-access"),
        _ => {}
    }
    if config.as_object().is_some_and(|values| !values.is_empty()) {
        params["config"] = config;
    }
    params
}
