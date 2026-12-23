function connectWs() {
  if (state.ws) {
    const previous = state.ws;
    state.ws = null;
    window.clearInterval(previous._iowbHeartbeatTimer);
    previous.close();
  }
  if (state.wsRetry) {
    window.clearTimeout(state.wsRetry);
    state.wsRetry = null;
  }
  if (state.wsConnectTimer) {
    window.clearTimeout(state.wsConnectTimer);
    state.wsConnectTimer = null;
  }

  const generation = ++state.wsGeneration;
  const reconnecting = state.wsRetryAttempt > 0;
  setWsStatus(reconnecting ? "reconnecting" : "connecting", reconnecting ? `Reconnect attempt ${state.wsRetryAttempt + 1}` : "Opening WebSocket");
  const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
  const token = state.token ? `?token=${encodeURIComponent(state.token)}` : "";
  const ws = new WebSocket(`${protocol}//${window.location.host}/ws${token}`);
  ws._iowbGeneration = generation;
  state.ws = ws;
  state.wsConnectTimer = window.setTimeout(() => {
    if (state.ws !== ws || ws.readyState === WebSocket.OPEN) return;
    setWsStatus("error", "WebSocket connection timed out");
    ws.close();
  }, WS_CONNECT_TIMEOUT_MS);

  ws.addEventListener("open", () => {
    if (state.ws !== ws || ws._iowbGeneration !== state.wsGeneration) return;
    window.clearTimeout(state.wsConnectTimer);
    state.wsConnectTimer = null;
    state.wsRetryAttempt = 0;
    setWsStatus("connected");
    const ping = () => {
      if (state.ws !== ws || ws.readyState !== WebSocket.OPEN) return;
      ws.send(JSON.stringify({ type: "ping", nonce: String(Date.now()) }));
    };
    ping();
    ws._iowbHeartbeatTimer = window.setInterval(ping, WS_HEARTBEAT_INTERVAL_MS);
    sendWorkspaceSubscription();
    refreshShellSnapshot().catch(showError);
    startChatActivityPoll();
    if (!state.chatSetupAttempt && (state.chatSessionId || state.pendingChatSessionId)) scheduleChatReconciliation();
    reconcileSelectedChatRecoverySnapshot(generation).catch((error) => {
      console.warn("Unable to refresh selected chat recovery after reconnect", error);
    });
  });

  ws.addEventListener("message", (event) => {
    if (state.ws !== ws || ws._iowbGeneration !== state.wsGeneration) return;
    let payload;
    try {
      payload = JSON.parse(event.data);
    } catch (error) {
      setWsStatus("error", `Invalid WebSocket payload: ${error.message}`);
      return;
    }
    if (payload.type === "pong") ws._iowbLastPong = Date.now();
    if (["prompt_queue_status", "session_status", "chat_setup_required", "error"].includes(payload.type)) {
      settleChatSlashBatchPrompt(payload);
    }
    if (payload.type === "projects_updated") {
      state.projects = payload.projects || [];
      syncProjectOrder();
      renderProjects();
    }
    if (payload.type === "session_deleted") {
      discardChatInteractionsForSession(payload.sessionId || "");
      removeChatSessionFromState(payload.sessionId || "");
      state.deletingChatSessions.delete(payload.sessionId || "");
      clearSelectedChatSession(payload.sessionId || "");
      renderProjects();
      renderSidebarProjects();
      renderSidebarSessions();
      updateChatEmptyState();
    }
    if (payload.type === "prompt_queue_status") {
      state.chatQueuedPrompts ||= {};
      const previous = state.chatQueuedPrompts[payload.requestId] || {};
      state.chatQueuedPrompts[payload.requestId] = {
        ...previous,
        requestId: payload.requestId,
        sessionId: payload.sessionId,
        prompt: payload.prompt || previous.prompt || "",
        action: payload.action || previous.action || "queue",
        status: payload.status || "uncertain",
        error: payload.error || "",
      };
      if (payload.action === "steer" && payload.status === "steering") {
        state.chatQueueSubmitting = true;
        updateChatComposerState();
      }
      if (payload.action === "steer" && payload.status === "steered") {
        state.chatQueueSubmitting = false;
        const promptInput = qs("#chat-prompt");
        if (state.chatSessionId === payload.sessionId && promptInput?.value.trim() === previous.draft) clearChatPromptInput();
        showToast("Prompt steered into the current response.", "ok");
        updateChatComposerState();
      }
      if (payload.action === "steer" && payload.status === "uncertain") {
        state.chatQueueSubmitting = false;
        showToast(payload.error || "Steer delivery is unconfirmed. Don’t resend yet.", "danger");
        updateChatComposerState();
      }
      if (payload.status === "queued") {
        state.chatQueueSubmitting = false;
        const promptInput = qs("#chat-prompt");
        if (state.chatSessionId === payload.sessionId && promptInput?.value.trim() === previous.draft) {
          clearChatPromptInput();
          clearChatImages();
        }
        updateChatComposerState();
      }
      if (payload.status === "failed" && state.chatSessionId === payload.sessionId) {
        state.chatQueueSubmitting = false;
        const promptInput = qs("#chat-prompt");
        if (promptInput && !promptInput.value.trim()) setChatPromptValue(previous.draft || previous.prompt || payload.prompt || "");
        showToast(payload.error || (payload.action === "steer" ? "The agent did not accept the steer request." : "Queued prompt could not be delivered."), "danger");
        updateChatComposerState();
      }
      renderChatQueueStatus();
    }
    if (payload.type === "interaction_required") acceptChatInteractionRequest(payload.interaction);
    if (payload.type === "interaction_updated") updateChatInteraction(payload);
    if (payload.type === "interaction_decision_rejected") rejectChatInteractionDecision(payload);
    if (payload.type === "interaction_snapshot_complete") reconcileChatInteractionSnapshot(payload);
    if (payload.type === "session_forked" && payload.session?.id) {
      if (payload.sourceHidden === true) hideChatSessionFromLists(payload.sourceSessionId || "");
      state.sessions = (state.sessions || []).filter((item) => item?.id !== payload.session.id).concat(payload.session);
      mergeSessionIntoProjects(payload.session);
      renderProjects();
      renderSidebarProjects();
      renderSidebarSessions();
    }
    if (payload.type === "project_files_changed") {
      scheduleProjectFilesRefresh(payload);
    }
    if (payload.type === "active_sessions") {
      state.sessions = payload.sessions || [];
      state.sessions.forEach(mergeSessionIntoProjects);
      renderSidebarProjects();
      renderSessions();
    }
    if (payload.type === "session_status") {
      const status = String(payload.status || "").toLowerCase();
      const statusRunning = status === "starting" || status === "running" || status === "waiting-for-input";
      if (!statusRunning && isActiveChatSessionEvent(payload)) flushPendingChatRender();
      if (!acceptsOrderedChatResponseEvent(payload, {
        runningEvent: statusRunning,
        allowNewResponse: statusRunning
          || state.chatProcessing?.sessionId === payload.sessionId
          || state.currentSession?.sessionId === payload.sessionId,
      })) {
        return;
      }
      if ((status === "running" || status === "waiting-for-input")
        && state.chatSetupAttempt?.sessionId === payload.sessionId) {
        state.chatSetupAttempt = null;
      }
      const sessionRecovery = state.chatRecoveryBySession[payload.sessionId || ""];
      if (statusRunning && sessionRecovery?.state === "starting") {
        const responseId = chatEventResponseId(payload);
        if (responseId) sessionRecovery.responseId = responseId;
      }
      const manualCompaction = state.chatManualCompactionBySession[payload.sessionId || ""];
      if (statusRunning && manualCompaction?.state === "starting") {
        const responseId = chatEventResponseId(payload);
        if (responseId) manualCompaction.responseId = responseId;
      }
      rememberOrderedChatResponseEvent(payload, { terminal: !statusRunning });
      rememberSidebarSessionStatus(payload);
      if (!isActiveChatSessionEvent(payload) && cachedChatSession(payload.sessionId || "")) {
        const normalized = normalizeSidebarSessionStatus(status);
        rememberCurrentChatSession({
          sessionId: payload.sessionId,
          live: normalized === "running",
          status: normalized || "",
        });
      }
      if (isActiveChatSessionEvent(payload)) {
        state.currentSession = {
          provider: payload.provider,
          sessionId: payload.sessionId,
        };
      } else if (payload.sessionId && state.currentSession?.sessionId === payload.sessionId) {
        state.currentSession = null;
      }
      if (statusRunning) {
        if (isActiveChatSessionEvent(payload)) {
          rememberCurrentChatSession({ sessionId: payload.sessionId, live: true, status: "running" });
          ensureChatProcessing(payload);
          if (!selectedChatIsStopping() && (status === "running" || status === "waiting-for-input")) {
            updateProcessingLabel("Processing");
          }
        }
      } else if (status === "completed") {
        if (sessionRecovery?.state === "starting" && chatRecoveryMatchesResponse(sessionRecovery, payload)) {
          delete state.chatRecoveryBySession[payload.sessionId || ""];
          if (isActiveChatSessionEvent(payload)) renderChatRecoveryCard(payload.sessionId);
        }
        if (manualCompaction?.state === "starting" && chatRecoveryMatchesResponse(manualCompaction, payload)) {
          rememberManualCompactionSuppression(payload.sessionId, chatEventResponseId(payload));
          delete state.chatManualCompactionBySession[payload.sessionId || ""];
          if (isActiveChatSessionEvent(payload)) renderChatManualCompactionCard(payload.sessionId);
        }
        if (isActiveChatSessionEvent(payload) && (!chatStream.node || chatStream.role !== "assistant" || !state.chatBuffer)) {
          finishChatProcessing(payload);
        }
        if (isActiveChatSessionEvent(payload)) {
          if (state.chatStoppingSessionId === payload.sessionId) state.chatStoppingSessionId = "";
          rememberCurrentChatSession({ sessionId: payload.sessionId, live: false, status: "completed" });
          scheduleCompletedChatReconciliation(payload.sessionId);
        }
        if (!payload.sessionId || state.currentSession?.sessionId === payload.sessionId) {
          state.currentSession = null;
        }
      } else if (status === "failed" || status === "aborted") {
        const label = status === "aborted" ? "Aborted" : "Failed";
        if (isActiveChatSessionEvent(payload) && (!chatStream.node || chatStream.role !== "assistant" || !state.chatBuffer.trim())) {
          finishChatProcessing(payload, label);
        }
        if (isActiveChatSessionEvent(payload)) {
          const recovery = state.chatRecoveryBySession[payload.sessionId || ""];
          if (recovery?.state === "starting" && chatRecoveryMatchesResponse(recovery, payload)) {
            recovery.pending = false;
            recovery.state = "failed";
            recovery.message = "The clean-context compaction failed. Your original context mapping was kept; you can try again.";
            renderChatRecoveryCard(payload.sessionId);
          }
          const compaction = state.chatManualCompactionBySession[payload.sessionId || ""];
          if (compaction?.state === "starting" && chatRecoveryMatchesResponse(compaction, payload)) {
            rememberManualCompactionSuppression(payload.sessionId, chatEventResponseId(payload));
            compaction.pending = false;
            compaction.state = "failed";
            compaction.message = status === "aborted"
              ? "The clean-context compaction was stopped. Your original context mapping was kept; you can try again."
              : "The clean-context compaction failed. Your original context mapping was kept; you can try again.";
            renderChatManualCompactionCard(payload.sessionId);
          }
          if (state.chatStoppingSessionId === payload.sessionId) state.chatStoppingSessionId = "";
          rememberCurrentChatSession({ sessionId: payload.sessionId, live: false, status: "failed" });
          scheduleCompletedChatReconciliation(payload.sessionId);
        }
        if (!payload.sessionId || state.currentSession?.sessionId === payload.sessionId) {
          state.currentSession = null;
        }
      }
      updateChatComposerState();
    }
    if (payload.type === "output") {
      if (!acceptsOrderedChatResponseEvent(payload, {
        runningEvent: payload.done !== true,
        allowNewResponse: chatSessionIsLive(payload.sessionId)
          || state.chatProcessing?.sessionId === payload.sessionId
          || state.currentSession?.sessionId === payload.sessionId,
      })) {
        return;
      }
      rememberOrderedChatResponseEvent(payload, { terminal: payload.done === true });
      if (state.chatSetupAttempt?.sessionId === payload.sessionId) {
        state.chatSetupAttempt = null;
      }
      if (isSuppressedManualCompactionResponse(payload)) {
        if (payload.done && (!payload.sessionId || state.currentSession?.sessionId === payload.sessionId)) {
          state.currentSession = null;
          updateChatComposerState();
        }
        return;
      }
      const manualCompaction = state.chatManualCompactionBySession[payload.sessionId || ""];
      if (chatManualCompactionMatchesResponse(manualCompaction, payload)) {
        const responseId = chatEventResponseId(payload);
        if (responseId) manualCompaction.responseId = responseId;
        if (payload.done) {
          rememberManualCompactionSuppression(payload.sessionId, responseId);
          delete state.chatManualCompactionBySession[payload.sessionId || ""];
          if (isActiveChatSessionEvent(payload)) {
            renderChatManualCompactionCard(payload.sessionId);
            finishChatProcessing(payload);
            scheduleCompletedChatReconciliation(payload.sessionId);
          }
          if (!payload.sessionId || state.currentSession?.sessionId === payload.sessionId) {
            state.currentSession = null;
          }
          updateChatComposerState();
        } else if (isActiveChatSessionEvent(payload)) {
          ensureChatProcessing(payload);
          updateProcessingLabel("Compacting context");
          updateChatComposerState();
        }
        return;
      }
      if (!isActiveChatSessionEvent(payload)) {
        rememberBackgroundChatOutput(payload);
        if (payload.done && state.currentSession?.sessionId === payload.sessionId) {
          state.currentSession = null;
          updateChatComposerState();
        }
        return;
      }
      state.currentSession = {
        provider: payload.provider,
        sessionId: payload.sessionId,
      };
      if (payload.content) appendChat(payload.content, {
        provider: payload.provider || "",
        sessionId: payload.sessionId || "",
      });
      if (payload.done) {
        flushPendingChatRender();
        // Finalize the assistant stream node: store the received-at time,
        // capture token usage, and write the footer into the bubble so the
        // data persists with the message itself.
        const hasAssistantContent = Boolean(state.chatBuffer.trim());
        if (!hasAssistantContent && state.chatProcessing?.sessionId === payload.sessionId) {
          finishChatProcessing(payload);
        }
        if (!payload.sessionId || state.currentSession?.sessionId === payload.sessionId) {
          state.currentSession = null;
          updateChatComposerState();
        }
        if (state.chatStoppingSessionId === payload.sessionId) state.chatStoppingSessionId = "";
        if (!hasAssistantContent) return;
        const receivedAt = new Date().toISOString();
        const sid = payload.sessionId;
        const proj = state.preferences.chatCli || state.preferences.chatProvider || "codex";
        // Usage may arrive after another prompt starts. Bind every message
        // update to this completion, never to the mutable active stream.
        const completedNode = chatStream.role === "assistant" ? chatStream.node : null;
        const completedBuffer = state.chatBuffer;
        const completedPrompt = lastChatUserPromptContent();
        const completedResponseId = chatEventResponseId(payload);
        const assistantMessageId = `local-assistant-${Date.now()}`;
        let assistantMeta = {
          cli: proj,
          model: state.preferences.chatModel || "",
          effort: state.preferences.chatEffort || "",
          mode: state.preferences.chatMode || "",
          fast: chatTurnFast(sid),
          receivedAt: formatReceivedDateTime(receivedAt),
        };
        const finalizeBubble = (entry) => {
          if (completedNode?.isConnected) {
            renderChatResponseHeader(completedNode, entry);
            renderChatLineFooter(completedNode.querySelector(".chat-line-footer"), entry);
            const copyContent = withoutChatToolTelemetrySections(
              assistantResponseContent(
                completedBuffer,
                entry.cli || payload.provider || chatCliValue(),
                completedPrompt,
              ),
            );
            attachAssistantChatActions(completedNode, copyContent);
          }
        };
        if (sid) {
          // Optimistically write a provisional entry so the user sees the
          // footer immediately, then refine it with token usage.
          const all = readSessionOverrides();
          const prev = all[sid] || {};
          const provisional = {
            ...prev,
            cli: proj,
            model: prev.model || state.preferences.chatModel || "",
            effort: prev.effort || state.preferences.chatEffort || "",
            mode: prev.mode || state.preferences.chatMode || "",
            fast: chatTurnFast(sid),
            receivedAt: formatReceivedDateTime(receivedAt),
          };
          if (prev.sentAt) provisional.elapsed = formatElapsed(prev.sentAt, receivedAt);
          assistantMeta = provisional;
          finalizeBubble(provisional);
          const usageProvider = runtimeProviderForModel(
            proj,
            provisional.model || state.preferences.chatModel || "",
          );
          const usageModel = provisional.model || state.preferences.chatModel || "";
          if (shouldFetchTokenUsage(proj, usageModel) && findChatSession(sid)) {
            api(`/api/projects/${encodeURIComponent(state.activeProjectPath || "")}/sessions/${encodeURIComponent(sid)}/token-usage?provider=${encodeURIComponent(usageProvider)}`).then((usage) => {
              const tokenUsage = usage?.used ? `${usage.used} (in ${usage.breakdown?.input || 0} / out ${usage.breakdown?.output || 0})` : "";
              const all2 = readSessionOverrides();
              const prev2 = all2[sid] || {};
              const persistedEntry = {
                ...provisional,
                tokenUsage,
                tokenUsageDetails: usage || null,
              };
              const response = chatResponseState(sid);
              const latestResponseId = response.activeResponseId || response.completedResponseId;
              if (!chatSessionIsLive(sid)
                && prev2.sentAt === provisional.sentAt
                && (!completedResponseId || latestResponseId === completedResponseId)) {
                all2[sid] = persistedEntry;
                writeSessionOverrides(all2);
              }
              finalizeBubble(persistedEntry);
              const updateMessages = (messages) => messages.map((message) => (
                message.id === assistantMessageId ? { ...message, metadata: persistedEntry } : message
              ));
              if (chatHistoryWindow.sessionId === sid) {
                chatHistoryWindow = { ...chatHistoryWindow, messages: updateMessages(chatHistoryWindow.messages) };
              }
              const cached = cachedChatSession(sid);
              if (cached) {
                // Metadata belongs to the old message; live/status/streaming
                // state belongs to whichever turn is current when this resolves.
                rememberCurrentChatSession({ ...cached, messages: updateMessages(cached.messages) });
              }
            }).catch(() => {});
          }
        }
        if (sid) {
          const assistantMessage = {
            id: assistantMessageId,
            role: "assistant",
            content: completedBuffer,
            timestamp: receivedAt,
            metadata: assistantMeta,
          };
          if (completedNode?.isConnected) {
            completedNode.dataset.chatHistoryKey = assistantMessage.id;
          }
          const currentMessages = chatHistoryWindow.sessionId === sid ? chatHistoryWindow.messages : [];
          const messages = currentMessages.concat(assistantMessage);
          chatHistoryWindow = {
            sessionId: sid,
            persistedTotalCount: chatHistoryWindow.sessionId === sid
              ? (chatHistoryWindow.persistedTotalCount ?? chatHistoryWindow.totalCount) : 0,
            offset: chatHistoryWindow.sessionId === sid ? chatHistoryWindow.offset : 0,
            totalCount: Math.max(
              chatHistoryWindow.sessionId === sid ? chatHistoryWindow.totalCount + 1 : messages.length,
              messages.length,
            ),
            messages,
          };
          rememberSidebarSessionStatus({ sessionId: sid, provider: payload.provider || proj, status: "completed" });
          rememberCurrentChatSession({ sessionId: sid, messages, live: false, status: "completed" });
          delete state.chatOutputBuffersBySession[sid];
          scheduleCompletedChatReconciliation(sid);
        }
      }
    }
    if (payload.type === "session_metadata") {
      // Server broadcasts final metadata when the agent finishes. Update the
      // footer stored on the active stream node and persist it.
      const sid = payload.sessionId;
      if (!acceptsOrderedChatResponseEvent(payload, {
        runningEvent: false,
        allowNewResponse: state.chatProcessing?.sessionId === sid
          || state.currentSession?.sessionId === sid,
      })) {
        return;
      }
      rememberOrderedChatResponseEvent(payload, { terminal: true });
      if (sid) {
        const all = readSessionOverrides();
        const prev = all[sid] || {};
        const receivedAt = payload.receivedAt || prev.receivedAt || new Date().toISOString();
        const tokenUsageDetails = payload.tokenUsage || prev.tokenUsageDetails || null;
        const tokenUsage = payload.tokenUsage
          ? (typeof payload.tokenUsage.used === "number"
            ? `${payload.tokenUsage.used} (in ${payload.tokenUsage.input || 0} / out ${payload.tokenUsage.output || 0})`
            : "")
          : prev.tokenUsage || "";
        const entry = {
          ...prev,
          cli: payload.provider || prev.cli,
          model: payload.model ?? prev.model ?? state.preferences.chatModel ?? "",
          effort: payload.effort ?? prev.effort ?? state.preferences.chatEffort ?? "",
          mode: payload.mode ?? prev.mode ?? state.preferences.chatMode ?? "",
          thinking: payload.thinking ?? prev.thinking ?? state.preferences.chatThinking ?? false,
          fast: payload.fast ?? chatTurnFast(sid),
          receivedAt: formatReceivedDateTime(receivedAt),
          tokenUsage,
          tokenUsageDetails,
        };
        if (prev.sentAt) entry.elapsed = formatElapsed(prev.sentAt, receivedAt);
        all[sid] = entry;
        writeSessionOverrides(all);
        if (
          payload.nativeSessionId ||
          payload.native_session_id ||
          payload.lifetimeTokenUsage ||
          payload.contextTokenUsage ||
          payload.spentTokenUsage
        ) {
          const nativeId = nativeSessionId(payload);
          const patchSession = (session) => session?.id === sid
            ? {
              ...session,
              nativeSessionId: nativeId || session.nativeSessionId,
              tokenUsage: payload.tokenUsage || session.tokenUsage,
              token_usage: payload.tokenUsage || session.token_usage,
              lifetimeTokenUsage: payload.lifetimeTokenUsage || session.lifetimeTokenUsage,
              lifetime_token_usage: payload.lifetimeTokenUsage || session.lifetime_token_usage,
              contextTokenUsage: payload.contextTokenUsage || session.contextTokenUsage,
              context_token_usage: payload.contextTokenUsage || session.context_token_usage,
              spentTokenUsage: payload.spentTokenUsage || session.spentTokenUsage,
              spent_token_usage: payload.spentTokenUsage || session.spent_token_usage,
            }
            : session;
          state.sessions = (state.sessions || []).map(patchSession);
          state.projects = (state.projects || []).map((project) => ({
            ...project,
            sessions: (project.sessions || []).map(patchSession),
          }));
          renderSidebarProjects();
          renderSidebarSessions();
          renderPinnedSidebarSessions();
          if (activeView() === "sessions") renderSessions();
        }
        if (state.chatSessionId === sid || state.pendingChatSessionId === sid) {
          if (chatStream.node && chatStream.role === "assistant") {
            renderChatResponseHeader(chatStream.node, entry);
            renderChatLineFooter(chatStream.node.querySelector(".chat-line-footer"), entry);
            const copyContent = withoutChatToolTelemetrySections(
              assistantResponseContent(
                state.chatBuffer,
                entry.cli || payload.provider || chatCliValue(),
                lastChatUserPromptContent(),
              ),
            );
            attachAssistantChatActions(chatStream.node, copyContent);
          }
        }
      }
    }
    if (payload.type === "chat_recovery_required") {
      handleChatRecoveryRequired(payload);
    }
    if (payload.type === "chat_setup_required") {
      handleChatSetupRequired(payload);
    }
    if (payload.type === "process_output" || payload.type === "process_exited") {
      handleShellProcessEvent(payload);
    }
    if (payload.type === "error") {
      if (!payload.sessionId) {
        if (payload.message === "websocket client fell behind") {
          ws._iowbLastPong = 0;
          scheduleChatReconciliation();
        }
        setWsStatus("error", payload.message || "WebSocket request failed");
        showToast(payload.message || "WebSocket request failed", "danger");
        return;
      }
      if (payload.sessionId && !isActiveChatSessionEvent(payload)) return;
      const queuedAttempt = Object.values(state.chatQueuedPrompts || {}).find((entry) =>
        entry.sessionId === payload.sessionId && entry.status === "sending"
      );
      if (queuedAttempt) {
        queuedAttempt.status = "failed";
        queuedAttempt.error = payload.details || payload.message || "Queue request failed";
        const promptInput = qs("#chat-prompt");
        if (promptInput && !promptInput.value.trim()) setChatPromptValue(queuedAttempt.draft || queuedAttempt.prompt || "");
        state.chatQueueSubmitting = false;
        updateChatComposerState();
        renderChatQueueStatus();
        showToast(queuedAttempt.error, "danger");
        return;
      }
      if (payload.historyMessage) {
        const rejected = payload.historyMessage.metadata?.phase === "rejected";
        const attempt = state.chatSetupAttempt;
        if (rejected && attempt && payload.historyMessage.metadata?.requestId === attempt.requestId) {
          handleChatSetupRequired({ ...payload, requestId: attempt.requestId });
        } else {
          rememberChatErrorMessage(payload);
        }
      } else {
        appendChatLine(`[error] ${payload.message}${payload.details ? `: ${payload.details}` : ""}`);
      }
    }
  });

  ws.addEventListener("close", () => {
    window.clearInterval(ws._iowbHeartbeatTimer);
    if (state.ws !== ws || ws._iowbGeneration !== state.wsGeneration) return;
    failChatSlashBatchTransport(new Error("The chat connection closed before the command prompt was confirmed."));
    window.clearTimeout(state.wsConnectTimer);
    state.wsConnectTimer = null;
    state.ws = null;
    Object.values(state.chatInteractionsById || {}).forEach((entry) => {
      if (!["pending", "answering"].includes(entry.status)) return;
      entry.status = "uncertain";
      entry.message = "Connection lost. Reconnect to verify whether this request is still live.";
    });
    for (const entry of Object.values(state.chatQueuedPrompts || {})) {
      if (entry.status === "sending") entry.status = "uncertain";
    }
    state.chatQueueSubmitting = false;
    renderChatQueueStatus();
    renderChatInteractions();
    updateChatComposerState();
    if (state.shellAttachment) scheduleShellSnapshot(state.shellAttachment, 1000);
    if (!state.auth?.enabled || state.token) {
      const delay = Math.min(WS_RETRY_MAX_MS, WS_RETRY_BASE_MS * (2 ** state.wsRetryAttempt));
      state.wsRetryAttempt += 1;
      setWsStatus("reconnecting", `WebSocket closed. Retrying in ${Math.round(delay / 1000)}s`);
      state.wsRetry = window.setTimeout(connectWs, delay);
      return;
    }
    setWsStatus("error", "WebSocket closed before authentication");
  });

  ws.addEventListener("error", () => {
    if (state.ws !== ws || ws._iowbGeneration !== state.wsGeneration) return;
    setWsStatus("error", "WebSocket error");
  });
}

function sendWorkspaceSubscription() {
  if (state.ws?.readyState !== WebSocket.OPEN) return false;
  renderChatInteractions();
  const interactionSessionIds = Object.values(state.chatInteractionsById || {})
    .filter((entry) => entry && ["pending", "answering", "uncertain"].includes(entry.status))
    .map((entry) => entry.sessionId)
    .filter(Boolean);
  state.ws.send(JSON.stringify({
    type: "subscribe",
    topics: ["sessions", "processes", "projects"],
    chatSessionIds: [...new Set([state.chatSessionId || state.pendingChatSessionId, ...interactionSessionIds].filter(Boolean))].slice(0, 64),
    processIds: state.currentShellProcess ? [state.currentShellProcess] : [],
  }));
  return true;
}
