use crate::codex_app_server::CodexAppServerServerResponse;
use serde_json::json;

const AGENT_INTERACTION_MAX_PENDING: usize = 64;
const AGENT_INTERACTION_MAX_PENDING_PER_SESSION: usize = 8;
const AGENT_INTERACTION_MAX_REQUEST_BYTES: usize = 128 * 1024;
const AGENT_INTERACTION_MAX_FIELDS: usize = 24;
const AGENT_INTERACTION_MAX_CHOICES: usize = 48;
const AGENT_INTERACTION_MAX_TEXT_CHARS: usize = 8 * 1024;
const AGENT_INTERACTION_MAX_ANSWER_BYTES: usize = 32 * 1024;

enum InteractionProviderResponse {
    Codex(Value),
    Claude { result: Value, is_error: bool },
}

enum CodexProviderRequestClaim {
    New,
    DuplicatePending,
    DuplicateTerminal,
    Reused(Option<String>),
    Limit,
    Invalid,
}

fn pending_interaction_limit_reached(
    pending: &HashMap<String, PendingAgentInteraction>,
    session_id: &str,
) -> bool {
    pending.len() >= AGENT_INTERACTION_MAX_PENDING
        || pending
            .values()
            .filter(|entry| entry.request.session_id == session_id)
            .count()
            >= AGENT_INTERACTION_MAX_PENDING_PER_SESSION
}

impl AgentRuntimeManager {
    async fn register_codex_interaction(
        &self,
        context: &AgentStartContext,
        method: String,
        provider_request_id: Value,
        provider_params: Value,
        file_change_preview: Option<String>,
        responder: oneshot::Sender<CodexAppServerServerResponse>,
    ) {
        let owner_user_id = context
            .durable_run_id
            .as_deref()
            .and_then(|run_id| context.storage.get_durable_chat_run(run_id).ok().flatten())
            .and_then(|run| run.user_id);
        let Some(owner_user_id) = owner_user_id else {
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        };
        let provider_request_key = provider_request_id.to_string();
        match self
            .claim_codex_provider_request(
                &context.response_id,
                &provider_request_key,
                &method,
                &provider_params,
                file_change_preview.as_deref(),
            )
            .await
        {
            CodexProviderRequestClaim::New => {}
            CodexProviderRequestClaim::DuplicatePending => {
                suppress_codex_response(responder);
                return;
            }
            CodexProviderRequestClaim::DuplicateTerminal => {
                suppress_codex_response(responder);
                return;
            }
            CodexProviderRequestClaim::Reused(existing_interaction_id) => {
                if let Some(interaction_id) = existing_interaction_id {
                    self.cancel_interaction(
                        &interaction_id,
                        "Codex reused a pending request ID with conflicting content. The original request was denied.",
                    )
                    .await;
                }
                let mut request = unsupported_codex_interaction_request(
                    &method,
                    &provider_params,
                    file_change_preview.as_deref(),
                );
                request.session_id = context.session_id.clone();
                request.title = "Codex request ID conflict".into();
                request.interaction_id = new_id("interaction");
                request.revision = 1;
                self.publish_unsupported_interaction(
                    context,
                    &owner_user_id,
                    &request,
                    "Codex reused a provider request ID. Workbench rejected the replay and did not replace the original request.",
                )
                .await;
                suppress_codex_response(responder);
                return;
            }
            CodexProviderRequestClaim::Limit => {
                let mut request = unsupported_codex_interaction_request(
                    &method,
                    &provider_params,
                    file_change_preview.as_deref(),
                );
                request.session_id = context.session_id.clone();
                request.interaction_id = new_id("interaction");
                request.revision = 1;
                self.publish_unsupported_interaction(
                    context,
                    &owner_user_id,
                    &request,
                    "Codex exceeded Workbench's per-turn request-ID limit. This request was denied.",
                )
                .await;
                send_codex_rejection(responder, &provider_request_id, &method);
                return;
            }
            CodexProviderRequestClaim::Invalid => {
                let mut request = unsupported_codex_interaction_request(
                    &method,
                    &provider_params,
                    file_change_preview.as_deref(),
                );
                request.session_id = context.session_id.clone();
                request.interaction_id = new_id("interaction");
                request.revision = 1;
                self.publish_unsupported_interaction(
                    context,
                    &owner_user_id,
                    &request,
                    "Workbench could not safely fingerprint this Codex request. It was denied.",
                )
                .await;
                send_codex_rejection(responder, &provider_request_id, &method);
                return;
            }
        }
        let Some(mut request) =
            codex_interaction_request(&method, &provider_params, file_change_preview.as_deref())
        else {
            let mut request = unsupported_codex_interaction_request(
                &method,
                &provider_params,
                file_change_preview.as_deref(),
            );
            request.session_id = context.session_id.clone();
            request.interaction_id = new_id("interaction");
            request.revision = 1;
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "Workbench could not safely interpret this Codex request schema.",
            )
            .await;
            self.mark_codex_provider_request_terminal(&context.response_id, &provider_request_key)
                .await;
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        };
        request.session_id = context.session_id.clone();
        request.interaction_id = new_id("interaction");
        request.revision = 1;
        if serde_json::to_vec(&provider_params)
            .is_ok_and(|bytes| bytes.len() > AGENT_INTERACTION_MAX_REQUEST_BYTES)
        {
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "The provider request exceeded Workbench's safe size limit.",
            )
            .await;
            self.mark_codex_provider_request_terminal(&context.response_id, &provider_request_key)
                .await;
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        }
        if !serde_json::to_vec(&request)
            .is_ok_and(|bytes| bytes.len() <= AGENT_INTERACTION_MAX_REQUEST_BYTES)
        {
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "Workbench could not safely display this request within its size limit.",
            )
            .await;
            self.mark_codex_provider_request_terminal(&context.response_id, &provider_request_key)
                .await;
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        }
        if request.actions.is_empty() {
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "Workbench cannot safely present this request schema.",
            )
            .await;
            self.mark_codex_provider_request_terminal(&context.response_id, &provider_request_key)
                .await;
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        }

        let mut pending = self.pending_interactions.lock().await;
        if !self
            .runtime_accepts_interactions(context.provider, &context.session_id)
            .await
        {
            drop(pending);
            self.mark_codex_provider_request_terminal(&context.response_id, &provider_request_key)
                .await;
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        }
        if pending_interaction_limit_reached(&pending, &context.session_id) {
            drop(pending);
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "Too many requests are waiting for an answer. The new request was denied.",
            )
            .await;
            self.mark_codex_provider_request_terminal(&context.response_id, &provider_request_key)
                .await;
            send_codex_rejection(responder, &provider_request_id, &method);
            return;
        }
        pending.insert(
            request.interaction_id.clone(),
            PendingAgentInteraction {
                request: request.clone(),
                user_id: Some(owner_user_id.clone()),
                method,
                provider_request_id,
                provider_params,
                responder: PendingInteractionResponder::Codex(responder),
                hub: context.hub.clone(),
                response_id: context.response_id.clone(),
            },
        );
        drop(pending);
        self.mark_codex_provider_request_pending(
            &context.response_id,
            &provider_request_key,
            &request.interaction_id,
        )
        .await;
        tracing::info!(
            interaction_id = %request.interaction_id,
            session_id = %request.session_id,
            provider = request.provider.as_str(),
            kind = ?request.kind,
            state = "pending",
            "agent interaction state changed"
        );
        self.publish(
            &context.hub,
            &agent_run_key(context.provider, &context.session_id),
            WsServerEvent::InteractionRequired {
                interaction: request,
                owner_user_id: Some(owner_user_id),
            },
        )
        .await;
        self.publish(
            &context.hub,
            &agent_run_key(context.provider, &context.session_id),
            WsServerEvent::SessionStatus {
                provider: context.provider,
                session_id: context.session_id.clone(),
                status: iowb_protocol::SessionRuntimeStatus::WaitingForInput,
                response_id: Some(context.response_id.clone()),
                sequence: Some(context.next_sequence()),
                latest_user_prompt: Some(context.prompt.clone()),
            },
        )
        .await;
    }

    async fn register_claude_mcp_interaction(
        &self,
        context: &AgentStartContext,
        prompt: crate::claude_approval::ClaudeMcpPrompt,
    ) {
        let crate::claude_approval::ClaudeMcpPrompt {
            request_id,
            tool,
            input,
            response: responder,
            disconnected,
        } = prompt;
        let fail_closed_reply = || {
            let (acknowledgement, _) = oneshot::channel();
            match tool {
                crate::claude_approval::ClaudeMcpTool::PermissionPrompt => {
                    crate::claude_approval::ClaudeMcpReply {
                        result: json!({
                            "behavior":"deny",
                            "message":"Workbench could not confirm this permission request."
                        }),
                        is_error: false,
                        acknowledgement,
                    }
                }
                crate::claude_approval::ClaudeMcpTool::AskUserQuestion => {
                    crate::claude_approval::ClaudeMcpReply {
                        result: json!({
                            "message":"Workbench could not deliver this question to the user. No answer was provided."
                        }),
                        is_error: true,
                        acknowledgement,
                    }
                }
            }
        };
        let owner_user_id = context
            .durable_run_id
            .as_deref()
            .and_then(|run_id| context.storage.get_durable_chat_run(run_id).ok().flatten())
            .and_then(|run| run.user_id);
        let Some(owner_user_id) = owner_user_id else {
            let _ = responder.send(fail_closed_reply());
            return;
        };
        let mut request = match tool {
            crate::claude_approval::ClaudeMcpTool::PermissionPrompt => {
                claude_permission_interaction_request(
                    &input,
                    &context.session_id,
                    &context.project_path,
                )
            }
            crate::claude_approval::ClaudeMcpTool::AskUserQuestion => {
                claude_user_question_interaction_request(&input, &context.session_id)
            }
        };
        if !serde_json::to_vec(&input)
            .is_ok_and(|bytes| bytes.len() <= AGENT_INTERACTION_MAX_REQUEST_BYTES)
            || !serde_json::to_vec(&request)
                .is_ok_and(|bytes| bytes.len() <= AGENT_INTERACTION_MAX_REQUEST_BYTES)
        {
            request.actions.clear();
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "Claude's request exceeded Workbench's safe display limit.",
            )
            .await;
            let _ = responder.send(fail_closed_reply());
            return;
        }
        let mut pending = self.pending_interactions.lock().await;
        if !self
            .runtime_accepts_interactions(context.provider, &context.session_id)
            .await
        {
            drop(pending);
            let _ = responder.send(fail_closed_reply());
            return;
        }
        if pending_interaction_limit_reached(&pending, &context.session_id) {
            drop(pending);
            self.publish_unsupported_interaction(
                context,
                &owner_user_id,
                &request,
                "Too many requests are waiting for an answer. Claude's request was not approved or answered.",
            )
            .await;
            let _ = responder.send(fail_closed_reply());
            return;
        }
        let method = match tool {
            crate::claude_approval::ClaudeMcpTool::PermissionPrompt => "claude.permissionPrompt",
            crate::claude_approval::ClaudeMcpTool::AskUserQuestion => "claude.askUserQuestion",
        };
        pending.insert(
            request.interaction_id.clone(),
            PendingAgentInteraction {
                request: request.clone(),
                user_id: Some(owner_user_id.clone()),
                method: method.into(),
                provider_request_id: Value::String(request_id),
                provider_params: input,
                responder: PendingInteractionResponder::Claude(responder),
                hub: context.hub.clone(),
                response_id: context.response_id.clone(),
            },
        );
        drop(pending);
        let interaction_id = request.interaction_id.clone();
        let manager = self.clone();
        tokio::spawn(async move {
            if disconnected.await.is_ok() {
                manager
                    .cancel_interaction(
                        &interaction_id,
                        "Claude's Workbench interaction bridge disconnected before a response was delivered.",
                    )
                    .await;
            }
        });
        tracing::info!(
            interaction_id = %request.interaction_id,
            session_id = %request.session_id,
            provider = request.provider.as_str(),
            kind = ?request.kind,
            state = "pending",
            "agent interaction state changed"
        );
        let run_key = agent_run_key(context.provider, &context.session_id);
        self.publish(
            &context.hub,
            &run_key,
            WsServerEvent::InteractionRequired {
                interaction: request,
                owner_user_id: Some(owner_user_id),
            },
        )
        .await;
        self.publish(
            &context.hub,
            &run_key,
            WsServerEvent::SessionStatus {
                provider: context.provider,
                session_id: context.session_id.clone(),
                status: iowb_protocol::SessionRuntimeStatus::WaitingForInput,
                response_id: Some(context.response_id.clone()),
                sequence: Some(context.next_sequence()),
                latest_user_prompt: Some(context.prompt.clone()),
            },
        )
        .await;
    }

    async fn cancel_interaction(&self, interaction_id: &str, message: &str) {
        let Some(entry) = self
            .pending_interactions
            .lock()
            .await
            .remove(interaction_id)
        else {
            return;
        };
        tracing::info!(
            interaction_id = %entry.request.interaction_id,
            session_id = %entry.request.session_id,
            provider = entry.request.provider.as_str(),
            kind = ?entry.request.kind,
            state = "cancelled",
            "agent interaction state changed"
        );
        let key = agent_run_key(entry.request.provider, &entry.request.session_id);
        self.publish(
            &entry.hub,
            &key,
            WsServerEvent::InteractionUpdated {
                interaction_id: entry.request.interaction_id,
                session_id: entry.request.session_id,
                status: iowb_protocol::InteractionStatus::Cancelled,
                action: None,
                revision: entry.request.revision.saturating_add(1),
                message: Some(message.into()),
                owner_user_id: entry.user_id,
            },
        )
        .await;
    }

    async fn claim_codex_provider_request(
        &self,
        response_id: &str,
        provider_request_key: &str,
        method: &str,
        params: &Value,
        file_change_preview: Option<&str>,
    ) -> CodexProviderRequestClaim {
        let Some(fingerprint) =
            codex_provider_request_fingerprint(method, params, file_change_preview)
        else {
            return CodexProviderRequestClaim::Invalid;
        };
        let mut seen = self.seen_provider_interaction_ids.lock().await;
        let per_run = seen.entry(response_id.to_string()).or_default();
        if let Some(existing) = per_run.get_mut(provider_request_key) {
            let existing_interaction_id = existing
                .pending
                .then(|| existing.interaction_id.clone())
                .flatten();
            if existing.fingerprint == fingerprint {
                return if existing.pending {
                    CodexProviderRequestClaim::DuplicatePending
                } else {
                    CodexProviderRequestClaim::DuplicateTerminal
                };
            }
            existing.pending = false;
            return CodexProviderRequestClaim::Reused(existing_interaction_id);
        }
        if per_run.len() >= AGENT_INTERACTION_MAX_PENDING_PER_SESSION {
            return CodexProviderRequestClaim::Limit;
        }
        per_run.insert(
            provider_request_key.to_string(),
            SeenCodexProviderRequest {
                fingerprint,
                interaction_id: None,
                pending: true,
            },
        );
        CodexProviderRequestClaim::New
    }

    async fn mark_codex_provider_request_pending(
        &self,
        response_id: &str,
        provider_request_key: &str,
        interaction_id: &str,
    ) {
        if let Some(entry) = self
            .seen_provider_interaction_ids
            .lock()
            .await
            .get_mut(response_id)
            .and_then(|per_run| per_run.get_mut(provider_request_key))
        {
            entry.interaction_id = Some(interaction_id.to_string());
            entry.pending = true;
        }
    }

    async fn mark_codex_provider_request_terminal(
        &self,
        response_id: &str,
        provider_request_key: &str,
    ) {
        if let Some(entry) = self
            .seen_provider_interaction_ids
            .lock()
            .await
            .get_mut(response_id)
            .and_then(|per_run| per_run.get_mut(provider_request_key))
        {
            entry.pending = false;
        }
    }

    async fn publish_unsupported_interaction(
        &self,
        context: &AgentStartContext,
        owner_user_id: &str,
        request: &iowb_protocol::InteractionRequest,
        message: &str,
    ) {
        let mut request = request.clone();
        request.actions.clear();
        request.revision = 1;
        tracing::warn!(
            interaction_id = %request.interaction_id,
            session_id = %request.session_id,
            provider = request.provider.as_str(),
            kind = ?request.kind,
            state = "unsupported",
            "agent interaction cannot be presented safely"
        );
        let run_key = agent_run_key(context.provider, &context.session_id);
        self.publish(
            &context.hub,
            &run_key,
            WsServerEvent::InteractionRequired {
                interaction: request.clone(),
                owner_user_id: Some(owner_user_id.to_string()),
            },
        )
        .await;
        self.publish(
            &context.hub,
            &run_key,
            WsServerEvent::InteractionUpdated {
                interaction_id: request.interaction_id,
                session_id: request.session_id,
                status: iowb_protocol::InteractionStatus::Unsupported,
                action: None,
                revision: 2,
                message: Some(message.to_string()),
                owner_user_id: Some(owner_user_id.to_string()),
            },
        )
        .await;
    }

    pub async fn pending_interactions_for_user(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Vec<iowb_protocol::InteractionRequest> {
        let requested_sessions = session_ids.iter().collect::<HashSet<_>>();
        let pending = self.pending_interactions.lock().await;
        let mut requests = pending
            .values()
            .filter(|entry| {
                entry.user_id.as_deref() == Some(user_id)
                    && requested_sessions.contains(&entry.request.session_id)
            })
            .map(|entry| entry.request.clone())
            .collect::<Vec<_>>();
        requests.sort_by(|left, right| left.created_at.cmp(&right.created_at));
        requests
    }

    async fn runtime_accepts_interactions(&self, provider: Provider, session_id: &str) -> bool {
        let key = agent_run_key(provider, session_id);
        self.runs
            .read()
            .await
            .get(&key)
            .is_some_and(|record| record.running && record.abort_tx.is_some())
    }

    async fn runtime_is_stopping(&self, provider: Provider, session_id: &str) -> bool {
        let key = agent_run_key(provider, session_id);
        self.runs
            .read()
            .await
            .get(&key)
            .is_some_and(|record| record.running && record.abort_tx.is_none())
    }

    async fn cancel_pending_interactions_for_session(&self, provider: Provider, session_id: &str) {
        let cancelled = {
            let mut pending = self.pending_interactions.lock().await;
            let ids = pending
                .iter()
                .filter(|(_, entry)| {
                    entry.request.provider == provider && entry.request.session_id == session_id
                })
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| pending.remove(&id))
                .collect::<Vec<_>>()
        };
        let cancellations = cancelled.into_iter().map(|entry| async move {
            let request = entry.request;
            let delivery = match entry.responder {
                PendingInteractionResponder::Codex(responder) => {
                    self.mark_codex_provider_request_terminal(
                        &entry.response_id,
                        &entry.provider_request_id.to_string(),
                    )
                    .await;
                    send_codex_rejection_and_wait(
                        responder,
                        &entry.provider_request_id,
                        &entry.method,
                    )
                    .await
                }
                PendingInteractionResponder::Claude(responder) => {
                    let (result, is_error) = if entry.method == "claude.askUserQuestion" {
                        (
                            json!({"message":"Workbench stopped the chat before this question was answered. Do not assume an answer."}),
                            true,
                        )
                    } else {
                        (
                            json!({
                                "behavior":"deny",
                                "message":"The chat was stopped before this permission request was answered."
                            }),
                            false,
                        )
                    };
                    let (acknowledgement, acknowledged) = oneshot::channel();
                    match responder.send(crate::claude_approval::ClaudeMcpReply {
                        result,
                        is_error,
                        acknowledgement,
                    }) {
                        Err(_) => Err("The Claude interaction bridge is unavailable.".to_string()),
                        Ok(()) => match tokio::time::timeout(Duration::from_secs(5), acknowledged)
                            .await
                        {
                            Ok(Ok(Ok(()))) => Ok(()),
                            Ok(Ok(Err(error))) => Err(error),
                            Ok(Err(_)) => Err(
                                "The Claude interaction bridge closed before confirming cancellation.".into(),
                            ),
                            Err(_) => Err(
                                "The Claude interaction bridge did not confirm cancellation before timeout.".into(),
                            ),
                        },
                    }
                }
            };
            let (status, message) = match delivery {
                Ok(()) => (
                    iowb_protocol::InteractionStatus::Cancelled,
                    "The chat was stopped and cancellation was sent to the provider.".to_string(),
                ),
                Err(error) => (
                    iowb_protocol::InteractionStatus::Uncertain,
                    format!(
                        "The chat stopped, but provider cancellation could not be confirmed. Inspect the provider session before continuing. {error}"
                    ),
                ),
            };
            entry.hub.publish(WsServerEvent::InteractionUpdated {
                interaction_id: request.interaction_id,
                session_id: request.session_id,
                status,
                action: None,
                revision: request.revision.saturating_add(1),
                message: Some(message),
                owner_user_id: entry.user_id,
            });
        });
        futures_util::future::join_all(cancellations).await;
    }

    pub async fn resolve_interaction(
        &self,
        user_id: &str,
        decision: iowb_protocol::ResolveInteractionRequest,
    ) -> Result<()> {
        if serde_json::to_vec(&decision.answers)?.len() > AGENT_INTERACTION_MAX_ANSWER_BYTES {
            return Err(CoreError::InvalidInput(
                "Answers exceed Workbench's size limit.".into(),
            ));
        }
        if decision.action != iowb_protocol::InteractionAction::Answer
            && !decision.answers.is_empty()
        {
            return Err(CoreError::InvalidInput(
                "Answers are only accepted for question requests.".into(),
            ));
        }
        let (response, pending) = {
            let mut interactions = self.pending_interactions.lock().await;
            let Some(entry) = interactions.get(&decision.interaction_id) else {
                return Err(CoreError::Conflict(
                    "This interaction is no longer pending.".into(),
                ));
            };
            if entry.user_id.as_deref() != Some(user_id)
                || entry.request.session_id != decision.session_id
            {
                return Err(CoreError::Forbidden(
                    "This interaction does not belong to this user or session.".into(),
                ));
            }
            if self
                .runtime_is_stopping(entry.request.provider, &entry.request.session_id)
                .await
            {
                return Err(CoreError::Conflict(
                    "The chat is stopping; this interaction is no longer actionable.".into(),
                ));
            }
            if !entry.request.actions.contains(&decision.action) {
                return Err(CoreError::InvalidInput(
                    "That action is not available for this interaction.".into(),
                ));
            }
            let response = match &entry.responder {
                PendingInteractionResponder::Codex(_) => InteractionProviderResponse::Codex(
                    codex_interaction_response(entry, &decision)?,
                ),
                PendingInteractionResponder::Claude(_) => {
                    use iowb_protocol::{InteractionAction, InteractionKind};
                    let (result, is_error) = match (entry.request.kind, decision.action) {
                        (InteractionKind::ClaudePermission, InteractionAction::Allow) => {
                            (json!({"behavior":"allow"}), false)
                        }
                        (InteractionKind::ClaudePermission, InteractionAction::Deny) => (
                            json!({"behavior":"deny","message":"Denied in io-workbench."}),
                            false,
                        ),
                        (InteractionKind::UserInput, InteractionAction::Answer)
                            if entry.method == "claude.askUserQuestion" =>
                        {
                            (
                                claude_user_question_answers(
                                    &entry.request.questions,
                                    &decision.answers,
                                )?,
                                false,
                            )
                        }
                        (InteractionKind::UserInput, InteractionAction::Cancel)
                            if entry.method == "claude.askUserQuestion" =>
                        {
                            (
                                json!({"message":"The user cancelled this question. Do not assume an answer."}),
                                true,
                            )
                        }
                        _ => {
                            return Err(CoreError::InvalidInput(
                                "This Claude interaction does not accept that response.".into(),
                            ));
                        }
                    };
                    InteractionProviderResponse::Claude { result, is_error }
                }
            };
            let pending = interactions
                .remove(&decision.interaction_id)
                .expect("interaction remains present while locked");
            (response, pending)
        };

        let request = pending.request.clone();
        tracing::info!(
            interaction_id = %request.interaction_id,
            session_id = %request.session_id,
            provider = request.provider.as_str(),
            kind = ?request.kind,
            action = ?decision.action,
            state = "answering",
            "agent interaction decision accepted"
        );
        if matches!(&pending.responder, PendingInteractionResponder::Codex(_)) {
            self.mark_codex_provider_request_terminal(
                &pending.response_id,
                &pending.provider_request_id.to_string(),
            )
            .await;
        }
        let provider = request.provider;
        let session_id = request.session_id.clone();
        let response_id = pending.response_id.clone();
        let hub = pending.hub.clone();
        let owner_user_id = pending.user_id.clone();
        let answering_revision = request.revision.saturating_add(1);
        hub.publish(WsServerEvent::InteractionUpdated {
            interaction_id: request.interaction_id.clone(),
            session_id: request.session_id.clone(),
            status: iowb_protocol::InteractionStatus::Answering,
            action: Some(decision.action),
            revision: answering_revision,
            message: None,
            owner_user_id: owner_user_id.clone(),
        });

        let result = match (pending.responder, response) {
            (
                PendingInteractionResponder::Codex(responder),
                InteractionProviderResponse::Codex(response),
            ) => {
                let (acknowledgement, acknowledged) = oneshot::channel();
                let response = CodexAppServerServerResponse {
                    response: Some(response),
                    acknowledgement,
                };
                if responder.send(response).is_err() {
                    Err("The provider connection closed before the response was sent.".to_string())
                } else {
                    match tokio::time::timeout(Duration::from_secs(5), acknowledged).await {
                        Ok(Ok(Ok(()))) => Ok(()),
                        Ok(Ok(Err(error))) => Err(error),
                        Ok(Err(_)) => Err(
                            "The provider connection closed without confirming the response."
                                .to_string(),
                        ),
                        Err(_) => Err(
                            "The provider response could not be confirmed before timeout."
                                .to_string(),
                        ),
                    }
                }
            }
            (
                PendingInteractionResponder::Claude(responder),
                InteractionProviderResponse::Claude { result, is_error },
            ) => {
                let (acknowledgement, acknowledged) = oneshot::channel();
                if responder
                    .send(crate::claude_approval::ClaudeMcpReply {
                        result,
                        is_error,
                        acknowledgement,
                    })
                    .is_err()
                {
                    Err(
                        "Claude's permission bridge disconnected before the response was sent."
                            .to_string(),
                    )
                } else {
                    match tokio::time::timeout(Duration::from_secs(5), acknowledged).await {
                        Ok(Ok(Ok(()))) => Ok(()),
                        Ok(Ok(Err(error))) => Err(error),
                        Ok(Err(_)) => Err(
                            "Claude's permission bridge closed without confirming the response."
                                .to_string(),
                        ),
                        Err(_) => Err(
                            "Claude's permission response could not be confirmed before timeout."
                                .to_string(),
                        ),
                    }
                }
            }
            _ => {
                Err("The stored provider response type did not match its interaction.".to_string())
            }
        };

        let (status, message) = if let Err(error) = &result {
            (
                iowb_protocol::InteractionStatus::Uncertain,
                Some(format!("Response delivery is uncertain: {error}")),
            )
        } else {
            (
                match decision.action {
                    iowb_protocol::InteractionAction::Allow => {
                        iowb_protocol::InteractionStatus::Approved
                    }
                    iowb_protocol::InteractionAction::Deny => {
                        iowb_protocol::InteractionStatus::Denied
                    }
                    iowb_protocol::InteractionAction::Cancel => {
                        iowb_protocol::InteractionStatus::Cancelled
                    }
                    iowb_protocol::InteractionAction::Answer => {
                        iowb_protocol::InteractionStatus::Answered
                    }
                },
                Some(if provider == Provider::Claude {
                    if request.kind == iowb_protocol::InteractionKind::UserInput {
                        "Your answer was delivered to Claude's question tool; Claude's continuation is reported separately.".into()
                    } else {
                        "Decision sent to Claude's permission tool; tool execution outcome is reported separately by Claude.".into()
                    }
                } else {
                    "Decision sent to Codex; execution outcome is reported separately by the provider.".into()
                }),
            )
        };
        if result.is_ok() {
            tracing::info!(
                interaction_id = %request.interaction_id,
                session_id = %request.session_id,
                provider = request.provider.as_str(),
                kind = ?request.kind,
                action = ?decision.action,
                state = ?status,
                delivery = "confirmed",
                "agent interaction provider response confirmed"
            );
        } else {
            tracing::warn!(
                interaction_id = %request.interaction_id,
                session_id = %request.session_id,
                provider = request.provider.as_str(),
                kind = ?request.kind,
                action = ?decision.action,
                state = ?status,
                delivery = "uncertain",
                "agent interaction provider response uncertain"
            );
        }
        hub.publish(WsServerEvent::InteractionUpdated {
            interaction_id: request.interaction_id,
            session_id: request.session_id,
            status,
            action: Some(decision.action),
            revision: answering_revision.saturating_add(1),
            message,
            owner_user_id,
        });
        if result.is_ok()
            && !self
                .pending_interactions
                .lock()
                .await
                .values()
                .any(|entry| entry.response_id == response_id)
        {
            hub.publish(WsServerEvent::SessionStatus {
                provider,
                session_id,
                status: iowb_protocol::SessionRuntimeStatus::Running,
                response_id: Some(response_id),
                sequence: None,
                latest_user_prompt: None,
            });
        }
        result.map_err(|error| CoreError::Conflict(error))
    }

    async fn cancel_pending_interactions(&self, context: &AgentStartContext) {
        let cancelled = {
            let mut pending = self.pending_interactions.lock().await;
            let ids = pending
                .iter()
                .filter(|(_, entry)| entry.response_id == context.response_id)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| pending.remove(&id))
                .collect::<Vec<_>>()
        };
        for entry in cancelled {
            entry.hub.publish(WsServerEvent::InteractionUpdated {
                interaction_id: entry.request.interaction_id,
                session_id: entry.request.session_id,
                status: iowb_protocol::InteractionStatus::Cancelled,
                action: None,
                revision: entry.request.revision.saturating_add(1),
                message: Some("The provider turn ended before this request was answered.".into()),
                owner_user_id: entry.user_id,
            });
        }
        self.seen_provider_interaction_ids
            .lock()
            .await
            .remove(&context.response_id);
    }
}

fn codex_interaction_request(
    method: &str,
    params: &Value,
    file_change_preview: Option<&str>,
) -> Option<iowb_protocol::InteractionRequest> {
    use iowb_protocol::{InteractionAction, InteractionKind, InteractionRequest};

    let (kind, title) = match method {
        "item/commandExecution/requestApproval" => (
            InteractionKind::CommandApproval,
            "Codex requests command approval",
        ),
        "item/fileChange/requestApproval" => (
            InteractionKind::FileChangeApproval,
            "Codex requests file-change approval",
        ),
        "item/permissions/requestApproval" => (
            InteractionKind::PermissionApproval,
            "Codex requests additional permissions",
        ),
        "item/tool/requestUserInput" => (InteractionKind::UserInput, "Codex needs your input"),
        "mcpServer/elicitation/request" => (
            InteractionKind::McpElicitation,
            "An MCP server requests input",
        ),
        "execCommandApproval" => (
            InteractionKind::CommandApproval,
            "Codex requests command approval",
        ),
        "applyPatchApproval" => (
            InteractionKind::FileChangeApproval,
            "Codex requests file-change approval",
        ),
        _ => return None,
    };

    let questions = if kind == InteractionKind::UserInput {
        parse_codex_questions(params)?
    } else {
        Vec::new()
    };
    let fields = if kind == InteractionKind::McpElicitation {
        if !matches!(
            params.get("mode").and_then(Value::as_str),
            Some("form" | "openai/form" | "openaiForm")
        ) {
            return None;
        }
        parse_mcp_fields(params)?
    } else {
        Vec::new()
    };
    let mut actions = match kind {
        InteractionKind::CommandApproval => {
            let legacy_command = method == "execCommandApproval"
                && params
                    .get("command")
                    .and_then(Value::as_array)
                    .is_some_and(|command| {
                        !command.is_empty() && command.iter().all(Value::is_string)
                    });
            let has_command = params
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(|command| !command.trim().is_empty())
                || legacy_command;
            let available = params.get("availableDecisions").and_then(Value::as_array);
            let accepts = available
                .is_none_or(|values| values.iter().any(|value| value.as_str() == Some("accept")));
            let declines = available
                .is_none_or(|values| values.iter().any(|value| value.as_str() == Some("decline")));
            let cancels = available
                .is_none_or(|values| values.iter().any(|value| value.as_str() == Some("cancel")));
            [
                (accepts && has_command).then_some(InteractionAction::Allow),
                declines.then_some(InteractionAction::Deny),
                cancels.then_some(InteractionAction::Cancel),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
        InteractionKind::FileChangeApproval => vec![
            if method == "applyPatchApproval"
                && params.get("grantRoot").is_none_or(Value::is_null)
                && params
                    .get("fileChanges")
                    .and_then(Value::as_object)
                    .is_some_and(|changes| {
                        !changes.is_empty() && changes.len() <= AGENT_INTERACTION_MAX_CHOICES
                    })
                || method == "item/fileChange/requestApproval"
                    && params.get("grantRoot").is_none_or(Value::is_null)
                    && params
                        .get("diff")
                        .and_then(Value::as_str)
                        .or(file_change_preview)
                        .is_some_and(|diff| !diff.trim().is_empty())
            {
                Some(InteractionAction::Allow)
            } else {
                None
            },
            Some(InteractionAction::Deny),
            Some(InteractionAction::Cancel),
        ]
        .into_iter()
        .flatten()
        .collect(),
        InteractionKind::PermissionApproval => {
            if params.get("permissions").is_some_and(Value::is_object) {
                vec![InteractionAction::Allow, InteractionAction::Deny]
            } else {
                Vec::new()
            }
        }
        InteractionKind::UserInput if !questions.is_empty() => {
            vec![InteractionAction::Answer, InteractionAction::Cancel]
        }
        InteractionKind::McpElicitation => {
            vec![InteractionAction::Answer, InteractionAction::Cancel]
        }
        _ => Vec::new(),
    };

    let mut details = Vec::new();
    let mut review_incomplete = interaction_values_need_review(params)
        || file_change_preview.is_some_and(interaction_text_needs_review);
    for (label, key) in [
        ("Reason", "reason"),
        ("MCP server", "serverName"),
        ("Request", "message"),
        ("Requested root", "grantRoot"),
        ("Approval item", "itemId"),
        ("Command call", "callId"),
    ] {
        if let Some(value) = params.get(key).and_then(Value::as_str) {
            if let Some(value) = bounded_interaction_text(value) {
                details.push(format!("{label}: {value}"));
            }
        }
    }
    if kind == InteractionKind::PermissionApproval
        && let Some(permissions) = params.get("permissions")
    {
        details.push(format!(
            "Requested permission profile: {}",
            bounded_interaction_text(&serde_json::to_string_pretty(permissions).ok()?)?
        ));
    }
    for (label, key) in [
        ("Additional command permissions", "additionalPermissions"),
        ("Network approval context", "networkApprovalContext"),
    ] {
        if let Some(value) = params.get(key).filter(|value| !value.is_null()) {
            details.push(format!(
                "{label}: {}",
                bounded_interaction_text(&serde_json::to_string_pretty(value).ok()?)?
            ));
        }
    }
    if kind == InteractionKind::CommandApproval
        && let Some(actions) = params.get("commandActions")
    {
        details.push(format!(
            "Parsed command actions: {}",
            bounded_interaction_text(&actions.to_string())?
        ));
    }
    let command = if method == "execCommandApproval" {
        params
            .get("command")
            .and_then(Value::as_array)
            .map(serde_json::to_string)
            .transpose()
            .ok()?
            .as_deref()
            .and_then(bounded_interaction_text)
    } else {
        params
            .get("command")
            .and_then(Value::as_str)
            .and_then(bounded_interaction_text)
    };
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .and_then(bounded_interaction_text);
    let diff = params
        .get("diff")
        .and_then(Value::as_str)
        .and_then(bounded_interaction_text)
        .or_else(|| {
            if method == "applyPatchApproval" {
                params
                    .get("fileChanges")
                    .filter(|changes| {
                        changes.as_object().is_some_and(|object| {
                            !object.is_empty() && object.len() <= AGENT_INTERACTION_MAX_CHOICES
                        })
                    })
                    .and_then(|changes| serde_json::to_string_pretty(changes).ok())
                    .as_deref()
                    .and_then(bounded_interaction_text)
            } else {
                file_change_preview.and_then(bounded_interaction_text)
            }
        });
    if kind == InteractionKind::FileChangeApproval && diff.is_none() {
        details.push("Codex did not provide a complete change preview; Workbench will not allow blind approval.".into());
    }
    let combined_detail = details.join("\n");
    review_incomplete |= interaction_text_needs_review(&combined_detail);
    if review_incomplete {
        details.push("Workbench could not display every request detail exactly. Allowing or answering is disabled.".into());
        match kind {
            InteractionKind::CommandApproval
            | InteractionKind::FileChangeApproval
            | InteractionKind::PermissionApproval => {
                actions.retain(|action| *action != InteractionAction::Allow);
            }
            InteractionKind::UserInput | InteractionKind::McpElicitation => {
                actions.retain(|action| *action != InteractionAction::Answer);
            }
            InteractionKind::ClaudePermission => {}
        }
    }
    let detail = (!details.is_empty())
        .then(|| bounded_interaction_text(&details.join("\n")))
        .flatten();

    Some(InteractionRequest {
        interaction_id: new_id("interaction"),
        session_id: String::new(),
        provider: Provider::Codex,
        kind,
        title: title.into(),
        detail,
        command,
        cwd,
        diff,
        questions,
        fields,
        review_incomplete,
        actions,
        revision: 0,
        created_at: Utc::now(),
    })
}

fn claude_permission_interaction_request(
    input: &Value,
    session_id: &str,
    project_path: &std::path::Path,
) -> iowb_protocol::InteractionRequest {
    use iowb_protocol::{InteractionAction, InteractionKind, InteractionRequest};

    let raw_tool_name = input
        .get("tool_name")
        .or_else(|| input.get("toolName"))
        .and_then(Value::as_str);
    let tool_name = raw_tool_name
        .and_then(bounded_interaction_text)
        .unwrap_or_else(|| "unknown Claude Code tool".into());
    let tool_input = input
        .get("tool_input")
        .or_else(|| input.get("toolInput"))
        .or_else(|| input.get("input"))
        .filter(|value| value.is_object());
    let raw_tool_input = tool_input
        .and_then(|value| serde_json::to_string_pretty(value).ok())
        .unwrap_or_else(|| {
            format!(
                "<unrecognized Claude permission input shape>\n{}",
                serde_json::to_string_pretty(input)
                    .unwrap_or_else(|_| "<permission input could not be formatted>".into())
            )
        });
    let detail = format!(
        "Requested permission profile: Claude Code tool {tool_name}\nComplete tool input:\n{raw_tool_input}"
    );
    let raw_cwd = project_path.display().to_string();
    let cwd = bounded_interaction_text(&raw_cwd);
    let review_incomplete = raw_tool_name.is_none_or(interaction_text_needs_review)
        || tool_input.is_none()
        || interaction_values_need_review(input)
        || interaction_text_needs_review(&detail)
        || interaction_text_needs_review(&raw_cwd)
        || cwd.is_none();
    let detail = bounded_interaction_text(&detail);
    let mut actions = vec![InteractionAction::Deny];
    if detail.is_some() && !review_incomplete {
        actions.insert(0, InteractionAction::Allow);
    }
    let command = tool_input
        .and_then(|value| value.get("command"))
        .and_then(Value::as_str)
        .and_then(bounded_interaction_text);

    InteractionRequest {
        interaction_id: new_id("interaction"),
        session_id: session_id.to_string(),
        provider: Provider::Claude,
        kind: InteractionKind::ClaudePermission,
        title: format!("Claude Code requests permission for {tool_name}"),
        detail,
        command,
        cwd,
        diff: None,
        questions: Vec::new(),
        fields: Vec::new(),
        review_incomplete,
        actions,
        revision: 1,
        created_at: Utc::now(),
    }
}

fn claude_user_question_interaction_request(
    input: &Value,
    session_id: &str,
) -> iowb_protocol::InteractionRequest {
    use iowb_protocol::{InteractionAction, InteractionKind, InteractionRequest};

    let questions = parse_claude_user_questions(input);
    let review_incomplete = questions.is_none() || interaction_values_need_review(input);
    InteractionRequest {
        interaction_id: new_id("interaction"),
        session_id: session_id.to_string(),
        provider: Provider::Claude,
        kind: InteractionKind::UserInput,
        title: "Claude Code asks you a question".into(),
        detail: questions.is_none().then(|| {
            "Workbench could not safely display this question schema. No answer can be submitted.".into()
        }),
        command: None,
        cwd: None,
        diff: None,
        questions: questions.unwrap_or_default(),
        fields: Vec::new(),
        review_incomplete,
        actions: if review_incomplete {
            Vec::new()
        } else {
            vec![InteractionAction::Answer, InteractionAction::Cancel]
        },
        revision: 1,
        created_at: Utc::now(),
    }
}

fn parse_claude_user_questions(input: &Value) -> Option<Vec<iowb_protocol::InteractionQuestion>> {
    use iowb_protocol::{InteractionChoice, InteractionQuestion};

    let questions = input.get("questions")?.as_array()?;
    if questions.is_empty() || questions.len() > 4 {
        return None;
    }
    let mut ids = HashSet::new();
    let mut prompts = HashSet::new();
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let id = format!("claude_question_{index}");
            let header = bounded_interaction_text(question.get("header")?.as_str()?)?;
            let prompt = bounded_interaction_text(question.get("question")?.as_str()?)?;
            if !ids.insert(id.clone()) || !prompts.insert(prompt.clone()) {
                return None;
            }
            let raw_options = question.get("options")?.as_array()?;
            if !(2..=4).contains(&raw_options.len()) {
                return None;
            }
            let mut labels = HashSet::new();
            let mut options = Vec::with_capacity(raw_options.len());
            for option in raw_options {
                let label = bounded_interaction_text(option.get("label")?.as_str()?)?;
                if !labels.insert(label.clone()) {
                    return None;
                }
                let description = option
                    .get("description")
                    .and_then(Value::as_str)
                    .and_then(bounded_interaction_text);
                options.push(InteractionChoice {
                    value: label.clone(),
                    label,
                    description,
                });
            }
            Some(InteractionQuestion {
                id,
                header,
                question: prompt,
                secret: false,
                allow_other: true,
                multi_select: question
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                options,
            })
        })
        .collect()
}

fn claude_user_question_answers(
    questions: &[iowb_protocol::InteractionQuestion],
    answers: &std::collections::BTreeMap<String, Value>,
) -> Result<Value> {
    if answers.len() != questions.len() {
        return Err(CoreError::InvalidInput(
            "Answer every question before submitting.".into(),
        ));
    }
    let mut result = serde_json::Map::new();
    let mut total_bytes = 0usize;
    for question in questions {
        let answer = answers.get(&question.id).ok_or_else(|| {
            CoreError::InvalidInput("Answer every question before submitting.".into())
        })?;
        let values = if question.multi_select {
            if let Some(answer_object) = answer.as_object() {
                if answer_object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "options" | "other" | "otherSelected"))
                {
                    return Err(CoreError::InvalidInput(
                        "A question answer contains an unknown value.".into(),
                    ));
                }
                let selected = answer_object
                    .get("options")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        CoreError::InvalidInput(
                            "Choose one or more options for each question.".into(),
                        )
                    })?
                    .iter()
                    .map(|value| {
                        let value = value.as_str().ok_or_else(|| {
                            CoreError::InvalidInput("Question answers must be text.".into())
                        })?;
                        if !question.options.iter().any(|option| option.value == value) {
                            return Err(CoreError::InvalidInput(
                                "Choose one of the options provided by Claude.".into(),
                            ));
                        }
                        Ok(value.to_string())
                    })
                    .collect::<Result<Vec<_>>>()?;
                if answer_object
                    .get("otherSelected")
                    .is_some_and(|value| !value.is_boolean())
                    || answer_object
                        .get("other")
                        .is_some_and(|value| !value.is_string())
                {
                    return Err(CoreError::InvalidInput(
                        "The Other answer has an invalid value.".into(),
                    ));
                }
                let other_selected = answer_object
                    .get("otherSelected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let other = answer_object
                    .get("other")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if other_selected && other.trim().is_empty() {
                    return Err(CoreError::InvalidInput(
                        "Enter text for the Other option.".into(),
                    ));
                }
                if other_selected && !question.allow_other {
                    return Err(CoreError::InvalidInput(
                        "Other answers are not available for this question.".into(),
                    ));
                }
                if !other_selected && !other.is_empty() {
                    return Err(CoreError::InvalidInput(
                        "Other text requires selecting the Other option.".into(),
                    ));
                }
                let mut values = selected;
                if other_selected {
                    values.push(other.to_string());
                }
                values
            } else {
                answer
                    .as_array()
                    .ok_or_else(|| {
                        CoreError::InvalidInput(
                            "Choose one or more options for each question.".into(),
                        )
                    })?
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_string).ok_or_else(|| {
                            CoreError::InvalidInput("Question answers must be text.".into())
                        })
                    })
                    .collect::<Result<Vec<_>>>()?
            }
        } else {
            vec![
                answer
                    .as_str()
                    .ok_or_else(|| {
                        CoreError::InvalidInput("Choose one option for each question.".into())
                    })?
                    .to_string(),
            ]
        };
        if values.is_empty() || (!question.multi_select && values.len() != 1) {
            return Err(CoreError::InvalidInput(
                "Choose an answer for every question.".into(),
            ));
        }
        let mut unique_values = HashSet::new();
        for value in &values {
            if value.trim().is_empty()
                || value.chars().count() > AGENT_INTERACTION_MAX_TEXT_CHARS
                || !unique_values.insert(value)
            {
                return Err(CoreError::InvalidInput(
                    "Question answers must be non-empty, unique, and within the size limit.".into(),
                ));
            }
            if !question.options.iter().any(|option| option.value == *value)
                && !question.allow_other
            {
                return Err(CoreError::InvalidInput(
                    "Choose one of the options provided by Claude.".into(),
                ));
            }
            total_bytes = total_bytes.saturating_add(value.len());
        }
        let answer = if question.multi_select {
            Value::Array(values.into_iter().map(Value::String).collect())
        } else {
            Value::String(values.into_iter().next().expect("one validated answer"))
        };
        result.insert(question.question.clone(), answer);
    }
    if total_bytes > AGENT_INTERACTION_MAX_ANSWER_BYTES {
        return Err(CoreError::InvalidInput(
            "Question answers exceed the size limit.".into(),
        ));
    }
    if answers
        .keys()
        .any(|id| !questions.iter().any(|question| question.id == *id))
    {
        return Err(CoreError::InvalidInput(
            "An answer was supplied for an unknown question.".into(),
        ));
    }
    Ok(json!({"answers":result}))
}

fn unsupported_codex_interaction_request(
    method: &str,
    params: &Value,
    file_change_preview: Option<&str>,
) -> iowb_protocol::InteractionRequest {
    use iowb_protocol::{InteractionKind, InteractionRequest};

    let (kind, title) = match method {
        "item/commandExecution/requestApproval" | "execCommandApproval" => (
            InteractionKind::CommandApproval,
            "Unsupported Codex command approval",
        ),
        "item/fileChange/requestApproval" | "applyPatchApproval" => (
            InteractionKind::FileChangeApproval,
            "Unsupported Codex file-change approval",
        ),
        "item/permissions/requestApproval" => (
            InteractionKind::PermissionApproval,
            "Unsupported Codex permission request",
        ),
        "item/tool/requestUserInput" => (InteractionKind::UserInput, "Unsupported Codex question"),
        _ => (
            InteractionKind::McpElicitation,
            "Unsupported Codex input request",
        ),
    };
    let command = params
        .get("command")
        .and_then(Value::as_str)
        .and_then(bounded_interaction_text);
    let diff = params
        .get("diff")
        .and_then(Value::as_str)
        .and_then(bounded_interaction_text)
        .or_else(|| file_change_preview.and_then(bounded_interaction_text));
    let detail = params
        .get("reason")
        .and_then(Value::as_str)
        .and_then(bounded_interaction_text);
    InteractionRequest {
        interaction_id: new_id("interaction"),
        session_id: String::new(),
        provider: Provider::Codex,
        kind,
        title: title.into(),
        detail,
        command,
        cwd: params
            .get("cwd")
            .and_then(Value::as_str)
            .and_then(bounded_interaction_text),
        diff,
        questions: Vec::new(),
        fields: Vec::new(),
        review_incomplete: true,
        actions: Vec::new(),
        revision: 0,
        created_at: Utc::now(),
    }
}

fn parse_codex_questions(params: &Value) -> Option<Vec<iowb_protocol::InteractionQuestion>> {
    use iowb_protocol::{InteractionChoice, InteractionQuestion};

    let questions = params.get("questions")?.as_array()?;
    if questions.is_empty() || questions.len() > AGENT_INTERACTION_MAX_FIELDS {
        return None;
    }
    let mut ids = HashSet::new();
    questions
        .iter()
        .map(|question| {
            let id = bounded_interaction_text(question.get("id")?.as_str()?)?;
            if id.is_empty() || !ids.insert(id.clone()) {
                return None;
            }
            let header = bounded_interaction_text(question.get("header")?.as_str()?)?;
            let prompt = bounded_interaction_text(question.get("question")?.as_str()?)?;
            let raw_options = question.get("options");
            let mut options = Vec::new();
            if let Some(raw_options) = raw_options {
                if !raw_options.is_null() {
                    let raw_options = raw_options.as_array()?;
                    if raw_options.len() > AGENT_INTERACTION_MAX_CHOICES {
                        return None;
                    }
                    for option in raw_options {
                        let label = bounded_interaction_text(option.get("label")?.as_str()?)?;
                        let description = option
                            .get("description")
                            .and_then(Value::as_str)
                            .and_then(bounded_interaction_text);
                        options.push(InteractionChoice {
                            value: label.clone(),
                            label,
                            description,
                        });
                    }
                }
            }
            Some(InteractionQuestion {
                id,
                header,
                question: prompt,
                secret: question
                    .get("isSecret")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                allow_other: question
                    .get("isOther")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                multi_select: question
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                options,
            })
        })
        .collect()
}

fn parse_mcp_fields(params: &Value) -> Option<Vec<iowb_protocol::InteractionField>> {
    use iowb_protocol::{InteractionChoice, InteractionField, InteractionFieldKind};

    let schema = params
        .get("requestedSchema")
        .or_else(|| params.get("schema"))?;
    let properties = schema.get("properties")?.as_object()?;
    if properties.len() > AGENT_INTERACTION_MAX_FIELDS {
        return None;
    }
    let required = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<HashSet<_>>();
    properties
        .iter()
        .map(|(id, definition)| {
            let kind = definition.get("type")?.as_str()?;
            let (field_kind, enum_schema) = match kind {
                "string" => {
                    let enum_schema = definition.get("enum");
                    if let Some(values) = enum_schema.and_then(Value::as_array) {
                        if values.is_empty() || values.len() > AGENT_INTERACTION_MAX_CHOICES {
                            return None;
                        }
                    }
                    let field_kind = if enum_schema.is_some() {
                        InteractionFieldKind::SingleChoice
                    } else {
                        InteractionFieldKind::Text
                    };
                    (field_kind, enum_schema)
                }
                "boolean" => (InteractionFieldKind::Boolean, None),
                "number" | "integer" => (InteractionFieldKind::Number, None),
                "array" => {
                    let item_definition = definition.get("items")?;
                    if item_definition.get("type").and_then(Value::as_str) != Some("string") {
                        return None;
                    }
                    let enum_schema = item_definition.get("enum")?;
                    let values = enum_schema.as_array()?;
                    if values.is_empty() || values.len() > AGENT_INTERACTION_MAX_CHOICES {
                        return None;
                    }
                    (InteractionFieldKind::MultiChoice, Some(enum_schema))
                }
                _ => return None,
            };
            let mut choices = Vec::new();
            if let Some(enum_schema) = enum_schema {
                let values = enum_schema.as_array()?;
                if values.len() > AGENT_INTERACTION_MAX_CHOICES {
                    return None;
                }
                let labels = definition
                    .get("enumNames")
                    .and_then(Value::as_array)
                    .or_else(|| {
                        definition
                            .get("items")
                            .and_then(|items| items.get("enumNames"))
                            .and_then(Value::as_array)
                    });
                for (index, value) in values.iter().enumerate() {
                    let value = value.as_str()?;
                    let label = labels
                        .and_then(|labels| labels.get(index))
                        .and_then(Value::as_str)
                        .unwrap_or(value);
                    let value = bounded_interaction_text(value)?;
                    if choices
                        .iter()
                        .any(|choice: &InteractionChoice| choice.value == value)
                    {
                        return None;
                    }
                    choices.push(InteractionChoice {
                        value,
                        label: bounded_interaction_text(label)?,
                        description: None,
                    });
                }
            }
            Some(InteractionField {
                id: bounded_interaction_text(id)?,
                label: bounded_interaction_text(
                    definition
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(id),
                )?,
                description: definition
                    .get("description")
                    .and_then(Value::as_str)
                    .and_then(bounded_interaction_text),
                kind: field_kind,
                required: required.contains(id.as_str()),
                choices,
            })
        })
        .collect()
}

fn codex_interaction_response(
    pending: &PendingAgentInteraction,
    decision: &iowb_protocol::ResolveInteractionRequest,
) -> Result<Value> {
    use iowb_protocol::{InteractionAction, InteractionKind};

    if !pending.request.actions.contains(&decision.action) {
        return Err(CoreError::InvalidInput(
            "That action is not available for this interaction.".into(),
        ));
    }
    let result = match (pending.request.kind, decision.action) {
        (InteractionKind::CommandApproval | InteractionKind::FileChangeApproval, action) => {
            if matches!(
                pending.method.as_str(),
                "execCommandApproval" | "applyPatchApproval"
            ) {
                let decision = match action {
                    InteractionAction::Allow => json!("approved"),
                    InteractionAction::Deny => json!({
                        "denied": { "rejection": "Denied in io-workbench." }
                    }),
                    InteractionAction::Cancel => json!("abort"),
                    InteractionAction::Answer => {
                        return Err(CoreError::InvalidInput(
                            "Approval requests cannot accept question answers.".into(),
                        ));
                    }
                };
                return Ok(json!({
                    "id": pending.provider_request_id,
                    "result": { "decision": decision }
                }));
            }
            let choice = match action {
                InteractionAction::Allow => "accept",
                InteractionAction::Deny => "decline",
                InteractionAction::Cancel => "cancel",
                InteractionAction::Answer => {
                    return Err(CoreError::InvalidInput(
                        "Approval requests cannot accept question answers.".into(),
                    ));
                }
            };
            json!({"decision": choice})
        }
        (InteractionKind::PermissionApproval, InteractionAction::Allow) => {
            let permissions = pending
                .provider_params
                .get("permissions")
                .filter(|permissions| permissions.is_object())
                .ok_or_else(|| {
                    CoreError::InvalidInput("Requested permissions are missing.".into())
                })?;
            json!({"permissions": permissions, "scope": "turn"})
        }
        (InteractionKind::PermissionApproval, InteractionAction::Deny) => {
            json!({"permissions": {}, "scope": "turn"})
        }
        (InteractionKind::UserInput, InteractionAction::Answer) => {
            json!({"answers": validate_codex_question_answers(&pending.request.questions, &decision.answers)?})
        }
        (InteractionKind::McpElicitation, InteractionAction::Answer) => {
            let content = validate_mcp_answers(
                &pending.provider_params,
                &pending.request.fields,
                &decision.answers,
            )?;
            json!({"action": "accept", "content": content})
        }
        (InteractionKind::McpElicitation, InteractionAction::Deny) => {
            json!({"action": "decline", "content": null})
        }
        (InteractionKind::McpElicitation, InteractionAction::Cancel) => {
            json!({"action": "cancel", "content": null})
        }
        (InteractionKind::UserInput, InteractionAction::Cancel) => {
            return Ok(json!({
                "id": pending.provider_request_id,
                "error": {"code": -32800, "message": "User cancelled the input request"}
            }));
        }
        _ => {
            return Err(CoreError::InvalidInput(
                "This action is not supported for the provider request.".into(),
            ));
        }
    };
    Ok(json!({"id": pending.provider_request_id, "result": result}))
}

fn validate_codex_question_answers(
    questions: &[iowb_protocol::InteractionQuestion],
    answers: &std::collections::BTreeMap<String, Value>,
) -> Result<Value> {
    if answers.len() != questions.len() {
        return Err(CoreError::InvalidInput(
            "Answer every question before submitting.".into(),
        ));
    }
    let mut normalized = serde_json::Map::new();
    let mut total_bytes = 0usize;
    for question in questions {
        let answer = answers.get(&question.id).ok_or_else(|| {
            CoreError::InvalidInput("Answer every question before submitting.".into())
        })?;
        let values = match answer {
            Value::String(value) => vec![value.clone()],
            Value::Array(values) => values
                .iter()
                .map(|value| {
                    value.as_str().map(str::to_string).ok_or_else(|| {
                        CoreError::InvalidInput("Question answers must be text.".into())
                    })
                })
                .collect::<Result<Vec<_>>>()?,
            _ => {
                return Err(CoreError::InvalidInput(
                    "Question answers must be text or a list of text.".into(),
                ));
            }
        };
        if values.is_empty() || (!question.multi_select && values.len() != 1) {
            return Err(CoreError::InvalidInput(if question.multi_select {
                "Choose one or more answers for every question.".into()
            } else {
                "Provide one answer for each question.".into()
            }));
        }
        let mut unique_values = HashSet::new();
        for value in &values {
            if value.trim().is_empty()
                || value.chars().count() > AGENT_INTERACTION_MAX_TEXT_CHARS
                || !unique_values.insert(value)
            {
                return Err(CoreError::InvalidInput(
                    "Question answers must be non-empty, unique, and within the size limit.".into(),
                ));
            }
            if !question.options.is_empty()
                && !question.options.iter().any(|option| option.value == *value)
                && !question.allow_other
            {
                return Err(CoreError::InvalidInput(
                    "Choose one of the options provided by Codex.".into(),
                ));
            }
            total_bytes = total_bytes.saturating_add(value.len());
        }
        normalized.insert(question.id.clone(), json!({"answers": values}));
    }
    if total_bytes > AGENT_INTERACTION_MAX_ANSWER_BYTES {
        return Err(CoreError::InvalidInput(
            "Question answers exceed the size limit.".into(),
        ));
    }
    if answers
        .keys()
        .any(|id| !questions.iter().any(|question| question.id == *id))
    {
        return Err(CoreError::InvalidInput(
            "An answer was supplied for an unknown question.".into(),
        ));
    }
    Ok(Value::Object(normalized))
}

fn validate_mcp_answers(
    params: &Value,
    fields: &[iowb_protocol::InteractionField],
    answers: &std::collections::BTreeMap<String, Value>,
) -> Result<Value> {
    let schema = params
        .get("requestedSchema")
        .or_else(|| params.get("schema"))
        .ok_or_else(|| CoreError::InvalidInput("MCP input schema is missing.".into()))?;
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| CoreError::InvalidInput("MCP input schema is invalid.".into()))?;
    if answers.keys().any(|key| !properties.contains_key(key)) {
        return Err(CoreError::InvalidInput(
            "An answer was supplied for an unknown field.".into(),
        ));
    }
    let mut content = serde_json::Map::new();
    let mut total_bytes = 0usize;
    for field in fields {
        let Some(answer) = answers.get(&field.id) else {
            if field.required {
                return Err(CoreError::InvalidInput(format!(
                    "{} is required.",
                    field.label
                )));
            }
            continue;
        };
        let definition = properties
            .get(&field.id)
            .ok_or_else(|| CoreError::InvalidInput("MCP field schema changed.".into()))?;
        validate_mcp_field_value(field, definition, answer)?;
        total_bytes = total_bytes.saturating_add(serde_json::to_vec(answer)?.len());
        content.insert(field.id.clone(), answer.clone());
    }
    if total_bytes > AGENT_INTERACTION_MAX_ANSWER_BYTES {
        return Err(CoreError::InvalidInput(
            "MCP answers exceed the size limit.".into(),
        ));
    }
    Ok(Value::Object(content))
}

fn validate_mcp_field_value(
    field: &iowb_protocol::InteractionField,
    definition: &Value,
    answer: &Value,
) -> Result<()> {
    use iowb_protocol::InteractionFieldKind;

    let invalid = || CoreError::InvalidInput(format!("{} has an invalid value.", field.label));
    match field.kind {
        InteractionFieldKind::Text | InteractionFieldKind::Secret => {
            let value = answer.as_str().ok_or_else(invalid)?;
            let length = value.chars().count();
            let minimum = definition
                .get("minLength")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let maximum = definition
                .get("maxLength")
                .and_then(Value::as_u64)
                .map(|value| value.min(AGENT_INTERACTION_MAX_TEXT_CHARS as u64) as usize)
                .unwrap_or(AGENT_INTERACTION_MAX_TEXT_CHARS);
            if length < minimum || length > maximum || (field.required && value.trim().is_empty()) {
                return Err(invalid());
            }
            validate_string_enum(definition.get("enum"), value, &invalid)?;
        }
        InteractionFieldKind::SingleChoice => {
            let value = answer.as_str().ok_or_else(invalid)?;
            if !field.choices.iter().any(|choice| choice.value == value) {
                return Err(invalid());
            }
        }
        InteractionFieldKind::MultiChoice => {
            let values = answer.as_array().ok_or_else(invalid)?;
            let minimum = definition
                .get("minItems")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let maximum = definition
                .get("maxItems")
                .and_then(Value::as_u64)
                .map(|value| value.min(AGENT_INTERACTION_MAX_CHOICES as u64) as usize)
                .unwrap_or(AGENT_INTERACTION_MAX_CHOICES);
            if values.len() < minimum || values.len() > maximum {
                return Err(invalid());
            }
            let mut seen = HashSet::new();
            for value in values {
                let value = value.as_str().ok_or_else(invalid)?;
                if !seen.insert(value) || !field.choices.iter().any(|choice| choice.value == value)
                {
                    return Err(invalid());
                }
            }
        }
        InteractionFieldKind::Boolean => {
            if !answer.is_boolean() {
                return Err(invalid());
            }
        }
        InteractionFieldKind::Number => {
            let value = answer.as_f64().ok_or_else(invalid)?;
            if definition
                .get("minimum")
                .and_then(Value::as_f64)
                .is_some_and(|minimum| value < minimum)
                || definition
                    .get("maximum")
                    .and_then(Value::as_f64)
                    .is_some_and(|maximum| value > maximum)
                || (definition.get("type").and_then(Value::as_str) == Some("integer")
                    && value.fract() != 0.0)
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

fn validate_string_enum(
    enumeration: Option<&Value>,
    value: &str,
    invalid: &impl Fn() -> CoreError,
) -> Result<()> {
    if let Some(enumeration) = enumeration {
        let values = enumeration.as_array().ok_or_else(invalid)?;
        if !values
            .iter()
            .any(|candidate| candidate.as_str() == Some(value))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn bounded_interaction_text(value: &str) -> Option<String> {
    let mut result = String::new();
    for character in value.chars() {
        if character.is_control() && !matches!(character, '\n' | '\t')
            || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            continue;
        }
        if result.chars().count() >= AGENT_INTERACTION_MAX_TEXT_CHARS {
            result.push_str("… [truncated]");
            break;
        }
        result.push(character);
    }
    (!result.trim().is_empty()).then_some(result)
}

fn interaction_text_needs_review(value: &str) -> bool {
    value.chars().count() > AGENT_INTERACTION_MAX_TEXT_CHARS
        || value.chars().any(|character| {
            (character.is_control() && !matches!(character, '\n' | '\t'))
                || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn interaction_values_need_review(value: &Value) -> bool {
    match value {
        Value::String(value) => interaction_text_needs_review(value),
        Value::Array(values) => values.iter().any(interaction_values_need_review),
        Value::Object(values) => values.values().any(interaction_values_need_review),
        _ => false,
    }
}

fn codex_provider_request_fingerprint(
    method: &str,
    params: &Value,
    file_change_preview: Option<&str>,
) -> Option<[u8; 32]> {
    let encoded_params = serde_json::to_vec(params).ok()?;
    let mut hasher = Sha256::new();
    hasher.update((method.len() as u64).to_be_bytes());
    hasher.update(method.as_bytes());
    hasher.update((encoded_params.len() as u64).to_be_bytes());
    hasher.update(encoded_params);
    if let Some(preview) = file_change_preview {
        hasher.update((preview.len() as u64).to_be_bytes());
        hasher.update(preview.as_bytes());
    } else {
        hasher.update(0_u64.to_be_bytes());
    }
    Some(hasher.finalize().into())
}

fn suppress_codex_response(responder: oneshot::Sender<CodexAppServerServerResponse>) {
    let (acknowledgement, _) = oneshot::channel();
    let _ = responder.send(CodexAppServerServerResponse {
        response: None,
        acknowledgement,
    });
}

fn send_codex_rejection(
    responder: oneshot::Sender<CodexAppServerServerResponse>,
    provider_request_id: &Value,
    method: &str,
) {
    let response = codex_rejection_response(provider_request_id, method);
    let (acknowledgement, _) = oneshot::channel();
    let _ = responder.send(CodexAppServerServerResponse {
        response: Some(response),
        acknowledgement,
    });
}

async fn send_codex_rejection_and_wait(
    responder: oneshot::Sender<CodexAppServerServerResponse>,
    provider_request_id: &Value,
    method: &str,
) -> std::result::Result<(), String> {
    let (acknowledgement, acknowledged) = oneshot::channel();
    responder
        .send(CodexAppServerServerResponse {
            response: Some(codex_rejection_response(provider_request_id, method)),
            acknowledgement,
        })
        .map_err(|_| "The Codex app-server response writer is unavailable.".to_string())?;
    match tokio::time::timeout(Duration::from_secs(5), acknowledged).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => Err(
            "The Codex app-server response writer stopped before confirming cancellation.".into(),
        ),
        Err(_) => Err("The Codex app-server did not confirm cancellation before timeout.".into()),
    }
}

fn codex_rejection_response(provider_request_id: &Value, method: &str) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"id": provider_request_id, "result": {"decision": "decline"}})
        }
        "execCommandApproval" | "applyPatchApproval" => json!({
            "id": provider_request_id,
            "result": { "decision": { "denied": { "rejection": "Denied by io-workbench because the request could not be displayed safely." } } }
        }),
        "item/permissions/requestApproval" => {
            json!({"id": provider_request_id, "result": {"permissions": {}, "scope": "turn"}})
        }
        "item/tool/requestUserInput" => json!({
            "id": provider_request_id,
            "error": {"code": -32000, "message": "Workbench could not present this user-input request"}
        }),
        "mcpServer/elicitation/request" => json!({
            "id": provider_request_id,
            "result": {"action": "decline", "content": null}
        }),
        _ => json!({
            "id": provider_request_id,
            "error": {"code": -32601, "message": "Workbench does not support this interaction request"}
        }),
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;

    fn pending_interaction(
        method: &str,
        provider_params: Value,
        request: iowb_protocol::InteractionRequest,
    ) -> PendingAgentInteraction {
        let (responder, _) = oneshot::channel();
        PendingAgentInteraction {
            request,
            user_id: Some("owner".into()),
            method: method.into(),
            provider_request_id: json!(42),
            provider_params,
            responder: PendingInteractionResponder::Codex(responder),
            hub: WsHub::new(),
            response_id: "response-1".into(),
        }
    }

    fn decision(
        action: iowb_protocol::InteractionAction,
    ) -> iowb_protocol::ResolveInteractionRequest {
        iowb_protocol::ResolveInteractionRequest {
            interaction_id: "interaction-1".into(),
            session_id: "session-1".into(),
            action,
            answers: Default::default(),
        }
    }

    fn pending_command_for_session(session_id: &str) -> PendingAgentInteraction {
        let request = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({"threadId":"thread-1","turnId":"turn-1","command":"printf harmless"}),
            None,
        )
        .expect("command request");
        let mut pending =
            pending_interaction("item/commandExecution/requestApproval", json!({}), request);
        pending.request.session_id = session_id.into();
        pending
    }

    #[test]
    fn pending_interaction_caps_cover_session_and_global_limits() {
        let mut per_session = HashMap::new();
        for index in 0..AGENT_INTERACTION_MAX_PENDING_PER_SESSION - 1 {
            per_session.insert(
                format!("session-interaction-{index}"),
                pending_command_for_session("session-a"),
            );
        }
        assert!(!pending_interaction_limit_reached(
            &per_session,
            "session-a"
        ));
        per_session.insert(
            "session-interaction-last".into(),
            pending_command_for_session("session-a"),
        );
        assert!(pending_interaction_limit_reached(&per_session, "session-a"));

        let mut global = HashMap::new();
        for index in 0..AGENT_INTERACTION_MAX_PENDING {
            let session_id = format!("session-{index}");
            global.insert(
                format!("global-interaction-{index}"),
                pending_command_for_session(&session_id),
            );
        }
        assert!(pending_interaction_limit_reached(
            &global,
            "session-not-present"
        ));
    }

    #[tokio::test]
    async fn reconnect_pending_snapshot_filters_user_and_session_ownership() {
        let manager = AgentRuntimeManager::new(2);
        for (interaction_id, user_id, session_id) in [
            ("owner-session-a", "owner", "session-a"),
            ("owner-session-b", "owner", "session-b"),
            ("other-session-a", "other", "session-a"),
        ] {
            let mut entry = pending_command_for_session(session_id);
            entry.user_id = Some(user_id.into());
            entry.request.interaction_id = interaction_id.into();
            manager
                .pending_interactions
                .lock()
                .await
                .insert(interaction_id.into(), entry);
        }

        let one_session = manager
            .pending_interactions_for_user("owner", &["session-a".into()])
            .await;
        assert_eq!(one_session.len(), 1);
        assert_eq!(one_session[0].interaction_id, "owner-session-a");

        let two_sessions = manager
            .pending_interactions_for_user("owner", &["session-a".into(), "session-b".into()])
            .await;
        assert_eq!(two_sessions.len(), 2);
        assert!(
            two_sessions
                .iter()
                .all(|request| request.interaction_id.starts_with("owner-"))
        );
    }

    #[tokio::test]
    async fn identical_codex_request_replays_are_deduplicated_until_resolution() {
        let manager = AgentRuntimeManager::new(2);
        let params = json!({
            "threadId":"thread-1",
            "turnId":"turn-1",
            "command":"printf harmless",
        });
        assert!(matches!(
            manager
                .claim_codex_provider_request(
                    "response-1",
                    "91",
                    "item/commandExecution/requestApproval",
                    &params,
                    None
                )
                .await,
            CodexProviderRequestClaim::New
        ));
        manager
            .mark_codex_provider_request_pending("response-1", "91", "interaction-1")
            .await;
        assert!(matches!(
            manager
                .claim_codex_provider_request(
                    "response-1",
                    "91",
                    "item/commandExecution/requestApproval",
                    &params,
                    None
                )
                .await,
            CodexProviderRequestClaim::DuplicatePending
        ));
        assert!(matches!(
            manager
                .claim_codex_provider_request(
                    "response-1",
                    "91",
                    "item/commandExecution/requestApproval",
                    &json!({"threadId":"thread-1","turnId":"turn-1","command":"rm -rf /"}),
                    None,
                )
                .await,
            CodexProviderRequestClaim::Reused(Some(interaction_id))
                if interaction_id == "interaction-1"
        ));
        manager
            .mark_codex_provider_request_terminal("response-1", "91")
            .await;
        assert!(matches!(
            manager
                .claim_codex_provider_request(
                    "response-1",
                    "91",
                    "item/commandExecution/requestApproval",
                    &params,
                    None
                )
                .await,
            CodexProviderRequestClaim::DuplicateTerminal
        ));
    }

    #[tokio::test]
    async fn codex_request_id_and_fingerprint_scope_are_bounded_and_exact() {
        let manager = AgentRuntimeManager::new(2);
        for index in 0..AGENT_INTERACTION_MAX_PENDING_PER_SESSION {
            assert!(matches!(
                manager
                    .claim_codex_provider_request(
                        "response-1",
                        &index.to_string(),
                        "item/commandExecution/requestApproval",
                        &json!({"command":"printf harmless"}),
                        None,
                    )
                    .await,
                CodexProviderRequestClaim::New
            ));
        }
        assert!(matches!(
            manager
                .claim_codex_provider_request(
                    "response-1",
                    "over-limit",
                    "item/commandExecution/requestApproval",
                    &json!({"command":"printf harmless"}),
                    None,
                )
                .await,
            CodexProviderRequestClaim::Limit
        ));

        let preview_manager = AgentRuntimeManager::new(2);
        let params = json!({"threadId":"thread-1","itemId":"change-1"});
        assert!(matches!(
            preview_manager
                .claim_codex_provider_request(
                    "response-preview",
                    "92",
                    "item/fileChange/requestApproval",
                    &params,
                    Some("--- a.txt\\n+++ b.txt\\n+first"),
                )
                .await,
            CodexProviderRequestClaim::New
        ));
        assert!(matches!(
            preview_manager
                .claim_codex_provider_request(
                    "response-preview",
                    "92",
                    "item/fileChange/requestApproval",
                    &params,
                    Some("--- a.txt\\n+++ b.txt\\n+different"),
                )
                .await,
            CodexProviderRequestClaim::Reused(None)
        ));
    }

    #[tokio::test]
    async fn duplicate_codex_responses_are_suppressed_without_a_second_reply() {
        let (responder, response) = oneshot::channel();
        suppress_codex_response(responder);
        let suppressed = response.await.expect("suppression delivery");
        assert!(suppressed.response.is_none());
    }

    #[test]
    fn command_approval_displays_command_and_never_offers_session_grant() {
        let request = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({
                "threadId":"thread-1",
                "turnId":"turn-1",
                "itemId":"item-1",
                "command":"printf harmless",
                "cwd":"/tmp/project",
                "availableDecisions":["accept","decline","cancel","acceptForSession"],
                "reason":"Need to inspect a fixture"
            }),
            None,
        )
        .expect("supported request");
        assert_eq!(request.command.as_deref(), Some("printf harmless"));
        assert_eq!(request.cwd.as_deref(), Some("/tmp/project"));
        assert!(
            request
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );
        assert!(
            request
                .actions
                .contains(&iowb_protocol::InteractionAction::Deny)
        );
        assert!(
            request
                .actions
                .contains(&iowb_protocol::InteractionAction::Cancel)
        );

        let pending =
            pending_interaction("item/commandExecution/requestApproval", json!({}), request);
        let response = codex_interaction_response(
            &pending,
            &decision(iowb_protocol::InteractionAction::Allow),
        )
        .expect("valid allow");
        assert_eq!(response, json!({"id":42,"result":{"decision":"accept"}}));
    }

    #[test]
    fn malformed_command_is_non_actionable_and_legacy_command_uses_legacy_schema() {
        let malformed = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({"threadId":"thread-1","turnId":"turn-1","availableDecisions":["accept"]}),
            None,
        )
        .expect("known method");
        assert!(
            !malformed
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );

        let legacy = codex_interaction_request(
            "execCommandApproval",
            &json!({
                "conversationId":"thread-1",
                "callId":"call-1",
                "command":["printf","harmless"],
                "cwd":"/tmp/project",
                "parsedCmd":[]
            }),
            None,
        )
        .expect("legacy request");
        assert!(
            legacy
                .command
                .as_deref()
                .is_some_and(|command| command.contains("printf"))
        );
        let pending = pending_interaction("execCommandApproval", json!({}), legacy);
        let response =
            codex_interaction_response(&pending, &decision(iowb_protocol::InteractionAction::Deny))
                .expect("valid legacy denial");
        assert_eq!(
            response,
            json!({"id":42,"result":{"decision":{"denied":{"rejection":"Denied in io-workbench."}}}})
        );
    }

    #[test]
    fn file_change_requires_displayable_preview_and_rejects_session_grants() {
        let params = json!({
            "threadId":"thread-1",
            "turnId":"turn-1",
            "itemId":"item-1",
            "reason":"Edit fixture"
        });
        let without_preview =
            codex_interaction_request("item/fileChange/requestApproval", &params, None)
                .expect("known request");
        assert!(
            !without_preview
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );

        let with_preview = codex_interaction_request(
            "item/fileChange/requestApproval",
            &params,
            Some("--- fixture.txt\n+safe\n"),
        )
        .expect("known request");
        assert!(
            with_preview
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );

        let session_grant = codex_interaction_request(
            "item/fileChange/requestApproval",
            &json!({
                "threadId":"thread-1",
                "turnId":"turn-1",
                "itemId":"item-1",
                "grantRoot":"/tmp"
            }),
            Some("--- fixture.txt\n+safe\n"),
        )
        .expect("known request");
        assert!(
            !session_grant
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );
    }

    #[test]
    fn incomplete_or_scrubbed_details_cannot_be_approved_or_answered() {
        let unsafe_command = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({
                "threadId":"thread-1",
                "turnId":"turn-1",
                "command":format!("printf safe{}[31munsafe", '\u{1b}'),
                "availableDecisions":["accept","decline"]
            }),
            None,
        )
        .expect("known approval method");
        assert!(unsafe_command.review_incomplete);
        assert!(
            !unsafe_command
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );
        assert!(
            unsafe_command
                .actions
                .contains(&iowb_protocol::InteractionAction::Deny)
        );
        assert!(
            unsafe_command
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Allowing or answering is disabled"))
        );

        let long_command = "x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS + 1);
        let truncated_command = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({
                "threadId":"thread-1",
                "turnId":"turn-1",
                "command":long_command,
                "availableDecisions":["accept","decline"]
            }),
            None,
        )
        .expect("known approval method");
        assert!(truncated_command.review_incomplete);
        assert!(
            !truncated_command
                .actions
                .contains(&iowb_protocol::InteractionAction::Allow)
        );
        assert!(
            truncated_command
                .command
                .as_deref()
                .is_some_and(|value| value.contains("[truncated]"))
        );

        let bidi_question = codex_interaction_request(
            "item/tool/requestUserInput",
            &json!({
                "threadId":"thread-1",
                "turnId":"turn-1",
                "questions":[{
                    "id":"goal",
                    "header":"Goal",
                    "question":"Do this \u{202e} safely?",
                    "options":[]
                }]
            }),
            None,
        )
        .expect("known question method");
        assert!(bidi_question.review_incomplete);
        assert!(
            !bidi_question
                .actions
                .contains(&iowb_protocol::InteractionAction::Answer)
        );
        assert!(
            bidi_question
                .actions
                .contains(&iowb_protocol::InteractionAction::Cancel)
        );
    }

    #[test]
    fn structured_questions_validate_choices_and_use_exact_response_shape() {
        let params = json!({
            "threadId":"thread-1",
            "turnId":"turn-1",
            "isBlocking":true,
            "questions":[{
                "id":"color",
                "header":"Color",
                "question":"Choose a color",
                "options":[{"label":"Blue","description":"Blue"},{"label":"Green","description":"Green"}],
                "isOther":false,
                "isSecret":false
            }]
        });
        let request = codex_interaction_request("item/tool/requestUserInput", &params, None)
            .expect("supported question");
        let pending = pending_interaction("item/tool/requestUserInput", params, request);
        let mut valid = decision(iowb_protocol::InteractionAction::Answer);
        valid.answers.insert("color".into(), json!("Green"));
        let response = codex_interaction_response(&pending, &valid).expect("valid answer");
        assert_eq!(
            response,
            json!({"id":42,"result":{"answers":{"color":{"answers":["Green"]}}}})
        );

        valid.answers.insert("color".into(), json!("Purple"));
        assert!(codex_interaction_response(&pending, &valid).is_err());
        valid.answers.insert("unknown".into(), json!("Green"));
        assert!(codex_interaction_response(&pending, &valid).is_err());
    }

    #[test]
    fn mcp_elicitation_accepts_only_supported_form_schema_and_valid_answers() {
        let params = json!({
            "threadId":"thread-1",
            "serverName":"fixture",
            "mode":"form",
            "message":"Choose an environment",
            "requestedSchema":{
                "type":"object",
                "properties":{"environment":{"type":"string","enum":["test","prod"],"title":"Environment"}},
                "required":["environment"]
            }
        });
        let request = codex_interaction_request("mcpServer/elicitation/request", &params, None)
            .expect("supported elicitation");
        let pending = pending_interaction("mcpServer/elicitation/request", params, request);
        let mut valid = decision(iowb_protocol::InteractionAction::Answer);
        valid.answers.insert("environment".into(), json!("test"));
        let response = codex_interaction_response(&pending, &valid).expect("valid response");
        assert_eq!(
            response,
            json!({"id":42,"result":{"action":"accept","content":{"environment":"test"}}})
        );
        valid.answers.insert("environment".into(), json!("other"));
        assert!(codex_interaction_response(&pending, &valid).is_err());

        assert!(codex_interaction_request(
            "mcpServer/elicitation/request",
            &json!({"threadId":"thread-1","serverName":"fixture","mode":"url","url":"https://invalid.test"}),
            None,
        )
        .is_none());

        assert!(codex_interaction_request(
            "mcpServer/elicitation/request",
            &json!({
                "threadId":"thread-1",
                "serverName":"fixture",
                "mode":"form",
                "requestedSchema":{"type":"object","properties":{"labels":{"type":"array","items":{"type":"string"}}}}
            }),
            None,
        )
        .is_none());
        assert!(codex_interaction_request(
            "mcpServer/elicitation/request",
            &json!({
                "threadId":"thread-1",
                "serverName":"fixture",
                "mode":"form",
                "requestedSchema":{"type":"object","properties":{"choice":{"type":"string","enum":[]}}}
            }),
            None,
        )
        .is_none());
    }

    #[test]
    fn mcp_answers_enforce_unicode_multiselect_and_size_boundaries() {
        let params = json!({
            "threadId":"thread-1",
            "serverName":"fixture",
            "mode":"form",
            "message":"Provide bounded fixture answers",
            "requestedSchema":{
                "type":"object",
                "properties":{
                    "note":{"type":"string","title":"Note","minLength":1,"maxLength":AGENT_INTERACTION_MAX_TEXT_CHARS},
                    "tags":{"type":"array","title":"Tags","items":{"type":"string","enum":["one","two","three"]},"minItems":1,"maxItems":2},
                    "optional":{"type":"string","title":"Optional"},
                    "a":{"type":"string","maxLength":AGENT_INTERACTION_MAX_TEXT_CHARS},
                    "b":{"type":"string","maxLength":AGENT_INTERACTION_MAX_TEXT_CHARS},
                    "c":{"type":"string","maxLength":AGENT_INTERACTION_MAX_TEXT_CHARS}
                },
                "required":["note","tags"]
            }
        });
        let request = codex_interaction_request("mcpServer/elicitation/request", &params, None)
            .expect("supported form schema");
        let pending = pending_interaction("mcpServer/elicitation/request", params, request);
        let mut valid = decision(iowb_protocol::InteractionAction::Answer);
        valid
            .answers
            .insert("note".into(), json!("café\nsecond line 🌱"));
        valid.answers.insert("tags".into(), json!(["one", "two"]));
        let response = codex_interaction_response(&pending, &valid).expect("valid answers");
        assert_eq!(
            response["result"]["content"],
            json!({"note":"café\nsecond line 🌱","tags":["one","two"]})
        );

        valid.answers.insert(
            "note".into(),
            json!("x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS)),
        );
        assert!(codex_interaction_response(&pending, &valid).is_ok());
        valid.answers.insert("optional".into(), json!(""));
        assert!(codex_interaction_response(&pending, &valid).is_ok());
        valid.answers.insert("note".into(), json!("  "));
        assert!(codex_interaction_response(&pending, &valid).is_err());
        valid
            .answers
            .insert("note".into(), json!("café\nsecond line 🌱"));

        valid.answers.insert("tags".into(), json!([]));
        assert!(codex_interaction_response(&pending, &valid).is_err());
        valid.answers.insert("tags".into(), json!(["one", "one"]));
        assert!(codex_interaction_response(&pending, &valid).is_err());
        valid
            .answers
            .insert("tags".into(), json!(["one", "two", "three"]));
        assert!(codex_interaction_response(&pending, &valid).is_err());
        valid.answers.insert("tags".into(), json!(["unknown"]));
        assert!(codex_interaction_response(&pending, &valid).is_err());
        valid.answers.insert("tags".into(), json!(["one"]));
        valid.answers.insert(
            "note".into(),
            json!("x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS + 1)),
        );
        assert!(codex_interaction_response(&pending, &valid).is_err());

        valid.answers.insert(
            "note".into(),
            json!("x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS)),
        );
        valid.answers.insert(
            "a".into(),
            json!("x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS)),
        );
        valid.answers.insert(
            "b".into(),
            json!("x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS)),
        );
        valid.answers.insert(
            "c".into(),
            json!("x".repeat(AGENT_INTERACTION_MAX_TEXT_CHARS)),
        );
        assert!(codex_interaction_response(&pending, &valid).is_err());
    }

    #[test]
    fn permission_grant_echoes_only_requested_profile_for_one_turn() {
        let params = json!({
            "threadId":"thread-1",
            "turnId":"turn-1",
            "cwd":"/tmp/project",
            "permissions":{"fileSystem":{"read":["/tmp/project"],"write":["/tmp/project/out"]}},
            "reason":"Write one fixture"
        });
        let request = codex_interaction_request("item/permissions/requestApproval", &params, None)
            .expect("supported permission request");
        let pending =
            pending_interaction("item/permissions/requestApproval", params.clone(), request);
        let response = codex_interaction_response(
            &pending,
            &decision(iowb_protocol::InteractionAction::Allow),
        )
        .expect("valid permission grant");
        assert_eq!(
            response,
            json!({"id":42,"result":{"permissions":params["permissions"],"scope":"turn"}})
        );
        let denied =
            codex_interaction_response(&pending, &decision(iowb_protocol::InteractionAction::Deny))
                .expect("valid denial");
        assert_eq!(denied["result"]["permissions"], json!({}));
    }

    #[tokio::test]
    async fn out_of_order_pending_decisions_reach_only_their_original_provider_requests() {
        let manager = AgentRuntimeManager::new(2);
        let make_pending = |interaction_id: &str,
                            provider_request_id: u64,
                            command: &str,
                            responder| {
            let params = json!({
                "threadId":"thread-1",
                "turnId":"turn-1",
                "command":command,
                "availableDecisions":["accept", "decline"]
            });
            let mut request =
                codex_interaction_request("item/commandExecution/requestApproval", &params, None)
                    .expect("command request");
            request.session_id = "session-1".into();
            request.interaction_id = interaction_id.into();
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "item/commandExecution/requestApproval".into(),
                provider_request_id: json!(provider_request_id),
                provider_params: params,
                responder: PendingInteractionResponder::Codex(responder),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            }
        };
        let (first_responder, mut first_provider) = oneshot::channel();
        let (second_responder, second_provider) = oneshot::channel();
        manager.pending_interactions.lock().await.insert(
            "interaction-first".into(),
            make_pending("interaction-first", 101, "printf first", first_responder),
        );
        manager.pending_interactions.lock().await.insert(
            "interaction-second".into(),
            make_pending("interaction-second", 202, "printf second", second_responder),
        );

        let mut second_decision = decision(iowb_protocol::InteractionAction::Deny);
        second_decision.interaction_id = "interaction-second".into();
        let second_manager = manager.clone();
        let second_resolution = tokio::spawn(async move {
            second_manager
                .resolve_interaction("owner", second_decision)
                .await
        });
        let second_response = second_provider
            .await
            .expect("second request receives response");
        assert_eq!(second_response.response.as_ref().unwrap()["id"], 202);
        assert_eq!(
            second_response.response.as_ref().unwrap()["result"]["decision"],
            "decline"
        );
        second_response
            .acknowledgement
            .send(Ok(()))
            .expect("second response acknowledged");
        assert!(
            second_resolution
                .await
                .expect("second resolver task")
                .is_ok()
        );
        assert!(first_provider.try_recv().is_err());

        let mut first_decision = decision(iowb_protocol::InteractionAction::Allow);
        first_decision.interaction_id = "interaction-first".into();
        let first_manager = manager.clone();
        let first_resolution = tokio::spawn(async move {
            first_manager
                .resolve_interaction("owner", first_decision)
                .await
        });
        let first_response = first_provider
            .await
            .expect("first request receives response");
        assert_eq!(first_response.response.as_ref().unwrap()["id"], 101);
        assert_eq!(
            first_response.response.as_ref().unwrap()["result"]["decision"],
            "accept"
        );
        first_response
            .acknowledgement
            .send(Ok(()))
            .expect("first response acknowledged");
        assert!(first_resolution.await.expect("first resolver task").is_ok());
    }

    #[tokio::test]
    async fn concurrent_decisions_write_at_most_one_provider_response() {
        let manager = AgentRuntimeManager::new(2);
        let mut request = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({
                "threadId":"thread-1","turnId":"turn-1","command":"printf safe",
                "availableDecisions":["accept","decline"]
            }),
            None,
        )
        .expect("request");
        request.session_id = "session-1".into();
        let hub = WsHub::new();
        let web_client = hub.subscribe();
        let mobile_client = hub.subscribe();
        let (responder, mut provider_rx) = oneshot::channel();
        manager.pending_interactions.lock().await.insert(
            "interaction-1".into(),
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "item/commandExecution/requestApproval".into(),
                provider_request_id: json!(77),
                provider_params: json!({}),
                responder: PendingInteractionResponder::Codex(responder),
                hub,
                response_id: "response-1".into(),
            },
        );
        let first = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                    .await
            }
        });
        let second = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Deny))
                    .await
            }
        });
        let response = (&mut provider_rx).await.expect("one response");
        assert!(matches!(
            response.response.as_ref().expect("provider response")["result"]["decision"].as_str(),
            Some("accept" | "decline")
        ));
        response.acknowledgement.send(Ok(())).expect("acknowledge");
        let results = [
            first.await.expect("first task"),
            second.await.expect("second task"),
        ];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
        assert!(provider_rx.try_recv().is_err());

        let mut observed_terminal_action = None;
        for mut client in [web_client, mobile_client] {
            let mut updates = Vec::new();
            while let Ok(event) = client.try_recv() {
                if let iowb_protocol::WsServerEvent::InteractionUpdated {
                    status,
                    action,
                    revision,
                    ..
                } = event
                {
                    updates.push((status, action, revision));
                }
            }
            assert_eq!(updates.len(), 2, "client interaction updates: {updates:?}");
            assert_eq!(updates[0].0, iowb_protocol::InteractionStatus::Answering);
            assert_eq!(updates[0].2, 1);
            assert!(matches!(
                updates[1].0,
                iowb_protocol::InteractionStatus::Approved
                    | iowb_protocol::InteractionStatus::Denied
            ));
            assert_eq!(updates[1].2, 2);
            assert_eq!(updates[0].1, updates[1].1);
            if let Some(action) = observed_terminal_action {
                assert_eq!(updates[1].1, Some(action));
            }
            observed_terminal_action = updates[1].1;
        }
    }

    #[tokio::test]
    async fn ambiguous_provider_write_is_not_replayed() {
        let manager = AgentRuntimeManager::new(2);
        let mut request = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({"threadId":"thread-1","turnId":"turn-1","command":"printf safe"}),
            None,
        )
        .expect("request");
        request.session_id = "session-1".into();
        let (responder, mut provider_rx) = oneshot::channel();
        manager.pending_interactions.lock().await.insert(
            "interaction-1".into(),
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "item/commandExecution/requestApproval".into(),
                provider_request_id: json!(77),
                provider_params: json!({}),
                responder: PendingInteractionResponder::Codex(responder),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            },
        );
        let response = {
            let manager = manager.clone();
            let task = tokio::spawn(async move {
                manager
                    .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                    .await
            });
            let response = (&mut provider_rx).await.expect("decision sent to writer");
            response
                .acknowledgement
                .send(Err("simulated partial write".into()))
                .expect("acknowledgement receiver");
            assert!(task.await.expect("resolver task").is_err());
            response.response.expect("provider response")
        };
        assert_eq!(response["result"]["decision"], "accept");
        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
        assert!(provider_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn authorization_and_session_checks_leave_the_request_pending() {
        let manager = AgentRuntimeManager::new(2);
        let mut request = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({"threadId":"thread-1","turnId":"turn-1","command":"printf safe"}),
            None,
        )
        .expect("request");
        request.session_id = "session-1".into();
        let (responder, mut provider_rx) = oneshot::channel();
        manager.pending_interactions.lock().await.insert(
            "interaction-1".into(),
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "item/commandExecution/requestApproval".into(),
                provider_request_id: json!(91),
                provider_params: json!({}),
                responder: PendingInteractionResponder::Codex(responder),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            },
        );

        assert!(
            manager
                .resolve_interaction("other", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
        let mut wrong_session = decision(iowb_protocol::InteractionAction::Allow);
        wrong_session.session_id = "session-2".into();
        assert!(
            manager
                .resolve_interaction("owner", wrong_session)
                .await
                .is_err()
        );
        assert!(provider_rx.try_recv().is_err());
        assert_eq!(manager.pending_interactions.lock().await.len(), 1);

        let manager_for_decision = manager.clone();
        let resolution = tokio::spawn(async move {
            manager_for_decision
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Deny))
                .await
        });
        let response = (&mut provider_rx).await.expect("provider response");
        assert_eq!(
            response.response.as_ref().expect("provider response")["id"],
            91
        );
        response
            .acknowledgement
            .send(Ok(()))
            .expect("acknowledgement");
        assert!(resolution.await.expect("resolution task").is_ok());
    }

    #[test]
    fn unknown_claude_permission_input_is_visible_but_non_actionable() {
        let request = claude_permission_interaction_request(
            &json!({"tool_name":"Bash","command":"touch /tmp/approval-marker"}),
            "session-1",
            std::path::Path::new("/tmp/project"),
        );

        assert!(request.review_incomplete);
        assert_eq!(
            request.actions,
            vec![iowb_protocol::InteractionAction::Deny]
        );
        assert!(
            request
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("unrecognized Claude permission input shape")
        );
        assert!(
            request
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("touch /tmp/approval-marker")
        );
    }

    #[test]
    fn claude_cli_input_schema_displays_command_and_allows_only_per_request_decisions() {
        let request = claude_permission_interaction_request(
            &json!({
                "tool_name":"Bash",
                "input":{
                    "command":"touch /tmp/approval-marker",
                    "description":"Create the fixture marker"
                },
                "tool_use_id":"toolu_fixture"
            }),
            "session-1",
            std::path::Path::new("/tmp/project"),
        );

        assert!(!request.review_incomplete);
        assert_eq!(
            request.command.as_deref(),
            Some("touch /tmp/approval-marker")
        );
        assert_eq!(
            request.actions,
            vec![
                iowb_protocol::InteractionAction::Allow,
                iowb_protocol::InteractionAction::Deny,
            ]
        );
        assert!(
            request
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("Create the fixture marker")
        );
    }

    #[test]
    fn claude_user_question_schema_preserves_choices_and_fails_closed_when_incomplete() {
        let input = json!({
            "questions":[{
                "header":"Scope",
                "question":"Which fixtures should run?",
                "multiSelect":true,
                "options":[
                    {"label":"Unit","description":"Fast local tests"},
                    {"label":"Integration","description":"Local service tests"}
                ]
            }]
        });
        let request = claude_user_question_interaction_request(&input, "session-1");
        assert_eq!(request.provider, Provider::Claude);
        assert_eq!(request.kind, iowb_protocol::InteractionKind::UserInput);
        assert!(!request.review_incomplete);
        assert_eq!(
            request.actions,
            vec![
                iowb_protocol::InteractionAction::Answer,
                iowb_protocol::InteractionAction::Cancel
            ]
        );
        let question = request.questions.first().expect("structured question");
        assert_eq!(question.id, "claude_question_0");
        assert_eq!(question.question, "Which fixtures should run?");
        assert!(question.multi_select);
        assert!(question.allow_other);
        assert_eq!(
            question.options[0].description.as_deref(),
            Some("Fast local tests")
        );

        for invalid in [
            json!({"questions":[]}),
            json!({"questions":[{"header":"Choice","question":"Pick","options":[{"label":"Only"}]}]}),
            json!({"questions":[{"header":"Choice","question":"Pick","options":[{"label":"Same"},{"label":"Same"}]}]}),
        ] {
            let request = claude_user_question_interaction_request(&invalid, "session-1");
            assert!(request.review_incomplete);
            assert!(request.actions.is_empty());
            assert!(
                request
                    .detail
                    .as_deref()
                    .unwrap_or_default()
                    .contains("could not safely display")
            );
        }
    }

    #[test]
    fn claude_user_question_answers_validate_selection_and_return_native_answer_map() {
        let input = json!({
            "questions":[
                {
                    "header":"Scope",
                    "question":"Which fixtures should run?",
                    "multiSelect":true,
                    "options":[{"label":"Unit","description":"Fast"},{"label":"Integration","description":"Broad"}]
                },
                {
                    "header":"Runtime",
                    "question":"Which runtime?",
                    "multiSelect":false,
                    "options":[{"label":"Native","description":"CLI"},{"label":"Gateway","description":"Remote"}]
                }
            ]
        });
        let request = claude_user_question_interaction_request(&input, "session-1");
        let mut answers = std::collections::BTreeMap::new();
        answers.insert(
            "claude_question_0".into(),
            json!({"options":["Unit"],"other":"Fixture-specific","otherSelected":true}),
        );
        answers.insert("claude_question_1".into(), json!("Native"));
        assert_eq!(
            claude_user_question_answers(&request.questions, &answers).unwrap(),
            json!({"answers":{
                "Which fixtures should run?": ["Unit", "Fixture-specific"],
                "Which runtime?": "Native"
            }})
        );

        answers.insert(
            "claude_question_0".into(),
            json!({"options":["not an option"],"other":"","otherSelected":false}),
        );
        assert!(claude_user_question_answers(&request.questions, &answers).is_err());
        answers.insert(
            "claude_question_0".into(),
            json!({"options":[],"other":"","otherSelected":true}),
        );
        assert!(claude_user_question_answers(&request.questions, &answers).is_err());
        answers.remove("claude_question_1");
        assert!(claude_user_question_answers(&request.questions, &answers).is_err());
    }

    #[tokio::test]
    async fn claude_question_answer_reaches_the_same_mcp_request_once() {
        let manager = AgentRuntimeManager::new(1);
        let input = json!({
            "questions":[{
                "header":"Scope",
                "question":"Which fixtures should run?",
                "multiSelect":true,
                "options":[{"label":"Unit","description":"Fast"},{"label":"Integration","description":"Broad"}]
            }]
        });
        let request = claude_user_question_interaction_request(&input, "session-1");
        let interaction_id = request.interaction_id.clone();
        let (responder, provider_rx) = oneshot::channel();
        manager.pending_interactions.lock().await.insert(
            interaction_id.clone(),
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "claude.askUserQuestion".into(),
                provider_request_id: Value::String("mcp-call-1".into()),
                provider_params: input,
                responder: PendingInteractionResponder::Claude(responder),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            },
        );
        let mut answer = decision(iowb_protocol::InteractionAction::Answer);
        answer.interaction_id = interaction_id;
        answer.answers.insert(
            "claude_question_0".into(),
            json!({"options":["Unit"],"other":"","otherSelected":false}),
        );
        let manager_for_answer = manager.clone();
        let resolved = tokio::spawn(async move {
            manager_for_answer
                .resolve_interaction("owner", answer)
                .await
        });
        let provider_reply = provider_rx.await.expect("MCP tool gets response");
        assert_eq!(
            provider_reply.result,
            json!({"answers":{"Which fixtures should run?": ["Unit"]}})
        );
        assert!(!provider_reply.is_error);
        provider_reply
            .acknowledgement
            .send(Ok(()))
            .expect("MCP delivery acknowledged");
        assert!(resolved.await.expect("resolution task").is_ok());
        assert!(manager.pending_interactions.lock().await.is_empty());
    }

    #[tokio::test]
    async fn disconnected_provider_is_uncertain_and_never_retried() {
        let manager = AgentRuntimeManager::new(2);
        let mut request = codex_interaction_request(
            "item/commandExecution/requestApproval",
            &json!({"threadId":"thread-1","turnId":"turn-1","command":"printf safe"}),
            None,
        )
        .expect("request");
        request.session_id = "session-1".into();
        let (responder, provider_rx) = oneshot::channel();
        drop(provider_rx);
        manager.pending_interactions.lock().await.insert(
            "interaction-1".into(),
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "item/commandExecution/requestApproval".into(),
                provider_request_id: json!(92),
                provider_params: json!({}),
                responder: PendingInteractionResponder::Codex(responder),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            },
        );
        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
        assert!(manager.pending_interactions.lock().await.is_empty());
        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn abort_cancels_pending_interaction_before_stale_allow_is_accepted() {
        let manager = AgentRuntimeManager::new(2);
        let run_key = agent_run_key(Provider::Codex, "session-1");
        let (abort_sender, abort_receiver) = oneshot::channel();
        manager
            .register(run_key, abort_sender)
            .await
            .expect("register run");

        let hub = WsHub::new();
        let mut client = hub.subscribe();
        let (provider_sender, provider_receiver) =
            oneshot::channel::<CodexAppServerServerResponse>();
        let provider_writer = tokio::spawn(async move {
            let response = provider_receiver
                .await
                .expect("Codex response should not be dropped");
            let decision =
                response.response.expect("Codex cancellation response")["result"]["decision"]
                    .clone();
            response
                .acknowledgement
                .send(Ok(()))
                .expect("provider response write acknowledgement");
            decision
        });
        let mut pending = pending_command_for_session("session-1");
        pending.responder = PendingInteractionResponder::Codex(provider_sender);
        pending.hub = hub;
        manager
            .pending_interactions
            .lock()
            .await
            .insert("interaction-1".into(), pending);

        assert!(manager.abort(Provider::Codex, "session-1").await);
        assert!(abort_receiver.await.is_ok());
        assert!(
            !manager
                .runtime_accepts_interactions(Provider::Codex, "session-1")
                .await
        );
        assert_eq!(
            provider_writer.await.expect("provider writer task"),
            "decline"
        );
        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
        assert!(matches!(
            client.try_recv(),
            Ok(iowb_protocol::WsServerEvent::InteractionUpdated {
                status: iowb_protocol::InteractionStatus::Cancelled,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn abort_marks_interaction_uncertain_when_provider_denial_cannot_be_written() {
        let manager = AgentRuntimeManager::new(2);
        let run_key = agent_run_key(Provider::Codex, "session-1");
        let (abort_sender, abort_receiver) = oneshot::channel();
        manager
            .register(run_key, abort_sender)
            .await
            .expect("register run");

        let hub = WsHub::new();
        let mut client = hub.subscribe();
        let (provider_sender, provider_receiver) =
            oneshot::channel::<CodexAppServerServerResponse>();
        drop(provider_receiver);
        let mut pending = pending_command_for_session("session-1");
        pending.responder = PendingInteractionResponder::Codex(provider_sender);
        pending.hub = hub;
        manager
            .pending_interactions
            .lock()
            .await
            .insert("interaction-1".into(), pending);

        assert!(manager.abort(Provider::Codex, "session-1").await);
        assert!(abort_receiver.await.is_ok());
        assert!(matches!(
            client.try_recv(),
            Ok(iowb_protocol::WsServerEvent::InteractionUpdated {
                status: iowb_protocol::InteractionStatus::Uncertain,
                message: Some(message),
                ..
            }) if message.contains("could not be confirmed")
        ));
        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn abort_cancels_claude_question_without_fabricating_an_answer() {
        let manager = AgentRuntimeManager::new(2);
        let run_key = agent_run_key(Provider::Claude, "session-1");
        let (abort_sender, abort_receiver) = oneshot::channel();
        manager
            .register(run_key, abort_sender)
            .await
            .expect("register run");

        let (provider_sender, provider_receiver) =
            oneshot::channel::<crate::claude_approval::ClaudeMcpReply>();
        let provider_writer = tokio::spawn(async move {
            let reply = provider_receiver
                .await
                .expect("Claude receives a cancellation error");
            let result = (reply.is_error, reply.result.clone());
            reply
                .acknowledgement
                .send(Ok(()))
                .expect("Claude response write acknowledgement");
            result
        });
        let request = iowb_protocol::InteractionRequest {
            interaction_id: "interaction-1".into(),
            session_id: "session-1".into(),
            provider: Provider::Claude,
            kind: iowb_protocol::InteractionKind::UserInput,
            title: "Claude asks a question".into(),
            detail: None,
            command: None,
            cwd: None,
            diff: None,
            questions: Vec::new(),
            fields: Vec::new(),
            review_incomplete: false,
            actions: vec![
                iowb_protocol::InteractionAction::Answer,
                iowb_protocol::InteractionAction::Cancel,
            ],
            revision: 1,
            created_at: Utc::now(),
        };
        manager.pending_interactions.lock().await.insert(
            "interaction-1".into(),
            PendingAgentInteraction {
                request,
                user_id: Some("owner".into()),
                method: "claude.askUserQuestion".into(),
                provider_request_id: Value::String("question-1".into()),
                provider_params: json!({}),
                responder: PendingInteractionResponder::Claude(provider_sender),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            },
        );

        assert!(manager.abort(Provider::Claude, "session-1").await);
        assert!(abort_receiver.await.is_ok());
        let (is_error, result) = provider_writer.await.expect("Claude writer task");
        assert!(is_error);
        assert!(
            result["message"]
                .as_str()
                .expect("cancellation message")
                .contains("Do not assume an answer")
        );
        assert!(
            manager
                .resolve_interaction(
                    "owner",
                    iowb_protocol::ResolveInteractionRequest {
                        interaction_id: "interaction-1".into(),
                        session_id: "session-1".into(),
                        action: iowb_protocol::InteractionAction::Answer,
                        answers: Default::default(),
                    },
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn approval_is_rejected_as_soon_as_runtime_enters_stopping() {
        let manager = AgentRuntimeManager::new(2);
        let run_key = agent_run_key(Provider::Codex, "session-1");
        let (abort_sender, _abort_receiver) = oneshot::channel();
        manager
            .register(run_key.clone(), abort_sender)
            .await
            .expect("register run");

        let (provider_sender, provider_receiver) = oneshot::channel();
        let mut pending = pending_command_for_session("session-1");
        pending.responder = PendingInteractionResponder::Codex(provider_sender);
        manager
            .pending_interactions
            .lock()
            .await
            .insert("interaction-1".into(), pending);

        let provider_writer = tokio::spawn(async move {
            let response = provider_receiver
                .await
                .expect("Codex receives a safe cancellation");
            let decision =
                response.response.expect("Codex cancellation response")["result"]["decision"]
                    .clone();
            response
                .acknowledgement
                .send(Ok(()))
                .expect("provider response write acknowledgement");
            decision
        });

        let abort_sender = manager
            .runs
            .write()
            .await
            .get_mut(&run_key)
            .expect("runtime record")
            .abort_tx
            .take()
            .expect("active abort sender");
        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
        assert_eq!(manager.pending_interactions.lock().await.len(), 1);

        assert!(manager.abort(Provider::Codex, "session-1").await);
        assert_eq!(
            provider_writer.await.expect("provider writer task"),
            "decline"
        );
        drop(abort_sender);
    }

    #[tokio::test]
    async fn incomplete_claude_permission_cannot_be_allowed_by_a_forged_decision() {
        let manager = AgentRuntimeManager::new(2);
        let (responder, mut provider_rx) = oneshot::channel();
        manager.pending_interactions.lock().await.insert(
            "interaction-1".into(),
            PendingAgentInteraction {
                request: iowb_protocol::InteractionRequest {
                    interaction_id: "interaction-1".into(),
                    session_id: "session-1".into(),
                    provider: Provider::Claude,
                    kind: iowb_protocol::InteractionKind::ClaudePermission,
                    title: "Incomplete Claude permission details".into(),
                    detail: None,
                    command: None,
                    cwd: None,
                    diff: None,
                    questions: Vec::new(),
                    fields: Vec::new(),
                    review_incomplete: true,
                    actions: vec![iowb_protocol::InteractionAction::Deny],
                    revision: 1,
                    created_at: Utc::now(),
                },
                user_id: Some("owner".into()),
                method: "claude.permissionPrompt".into(),
                provider_request_id: Value::String("provider-request-1".into()),
                provider_params: json!({}),
                responder: PendingInteractionResponder::Claude(responder),
                hub: WsHub::new(),
                response_id: "response-1".into(),
            },
        );

        assert!(
            manager
                .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Allow))
                .await
                .is_err()
        );
        assert_eq!(manager.pending_interactions.lock().await.len(), 1);
        assert!(provider_rx.try_recv().is_err());

        let resolver = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .resolve_interaction("owner", decision(iowb_protocol::InteractionAction::Deny))
                    .await
            }
        });
        let denial = provider_rx.await.expect("explicit denial reaches Claude");
        assert_eq!(denial.result["behavior"], "deny");
        assert!(!denial.is_error);
        denial
            .acknowledgement
            .send(Ok(()))
            .expect("confirm denial delivery");
        assert!(resolver.await.expect("resolver task").is_ok());
    }
}
