const chatSlashState = { scope: "", catalog: null, loading: null, selected: 0, hiddenFor: null, fetchedAt: 0, preparing: false };

function chatSlashContext() {
  const session = findChatSession(state.chatSessionId);
  return { provider: chatCliValue(), projectPath: activeProjectPath(),
    sessionId: session?.id || (state.chatSessionId && !state.chatSessionId.startsWith("local-") ? state.chatSessionId : null),
    model: chatModelValue() || null,
    requestedRuntime: chatRuntimeForSession(session) };
}

function chatSlashName(value) {
  return /^\s*\/([a-zA-Z0-9_:-]{1,160})(?:\s|$)/.exec(value)?.[1] || null;
}

function parseChatSlashDraft(draft) {
  const lines = String(draft || "").split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  if (!lines.length || !chatSlashName(lines[0])) return { kind: "ordinary" };
  if (lines.some((line) => !chatSlashName(line))) {
    return { kind: "invalid", error: "Use one slash command per non-empty line. Remove ordinary text and // lines from this command batch." };
  }
  return { kind: "commands", batch: lines.length > 1, commands: lines };
}

function chatSlashLineMatch(text, caret = text.length) {
  const end = Math.max(0, Math.min(Number(caret) || 0, text.length));
  const newline = text.lastIndexOf("\n", end - 1);
  const lineStart = newline + 1;
  const prefix = text.slice(lineStart, end);
  if (!/^\/[a-zA-Z0-9_:-]*$/.test(prefix)) return null;
  return { lineStart, caret: end, prefix, key: `${text}\u0000${lineStart}\u0000${end}` };
}

function chatSlashInputMatch(input = qs("#chat-prompt")) {
  if (!input) return null;
  const start = Number.isInteger(input.selectionStart) ? input.selectionStart : input.value.length;
  const end = Number.isInteger(input.selectionEnd) ? input.selectionEnd : start;
  if (start !== end) return null;
  return chatSlashLineMatch(input.value || "", end);
}

async function loadChatSlashCatalog(refresh = false) {
  const context = chatSlashContext();
  const scope = JSON.stringify(context);
  if (!context.projectPath || !context.provider) return null;
  if (chatSlashState.scope !== scope) {
    Object.assign(chatSlashState, { scope, catalog: null, loading: null, selected: 0 });
  }
  if (!refresh && chatSlashState.catalog && Date.now() - chatSlashState.fetchedAt < 15000) return chatSlashState.catalog;
  if (chatSlashState.loading) return chatSlashState.loading;
  const query = new URLSearchParams(Object.entries(context).filter(([, value]) => value != null));
  if (refresh) query.set("refresh", "true");
  const pending = api(`/api/chat/commands?${query}`).then((catalog) => {
    if (chatSlashState.scope === scope) Object.assign(chatSlashState, { catalog, fetchedAt: Date.now() });
    return catalog;
  }).finally(() => { if (chatSlashState.loading === pending) chatSlashState.loading = null; });
  chatSlashState.loading = pending;
  return pending;
}

function chatSlashMatches() {
  if (chatSlashState.scope !== JSON.stringify(chatSlashContext())) return [];
  const match = chatSlashInputMatch();
  if (!match || chatSlashState.hiddenFor === match.key) return [];
  return (chatSlashState.catalog?.commands || []).filter((command) => command.name.toLowerCase().startsWith(match.prefix.slice(1).toLowerCase()));
}

function renderChatSlashSuggestions() {
  const menu = qs("#chat-slash-commands");
  if (!menu) return;
  const matches = chatSlashMatches().slice(0, 40);
  menu.replaceChildren();
  menu.hidden = matches.length === 0;
  qs("#chat-prompt")?.setAttribute("aria-expanded", String(!menu.hidden));
  chatSlashState.selected = Math.min(chatSlashState.selected, Math.max(0, matches.length - 1));
  matches.forEach((command, index) => {
    const button = document.createElement("button");
    button.type = "button";
    button.setAttribute("role", "option");
    button.setAttribute("aria-selected", String(index === chatSlashState.selected));
    button.className = index === chatSlashState.selected ? "selected" : "";
    button.textContent = `/${command.name} ${command.argumentHint || ""} — ${command.available ? command.description : command.reason} · ${command.source}${command.verified ? "" : " (provisional)"}`;
    button.disabled = !command.available;
    button.addEventListener("mousedown", (event) => event.preventDefault());
    button.addEventListener("click", () => selectChatSlashCommand(command));
    menu.append(button);
  });
}

function selectChatSlashCommand(command) {
  if (!command.available) return;
  const input = qs("#chat-prompt");
  const match = chatSlashInputMatch(input);
  if (!input || !match) return;
  const inserted = `/${command.name} `;
  setChatPromptValue(`${input.value.slice(0, match.lineStart)}${inserted}${input.value.slice(match.caret)}`);
  const caret = match.lineStart + inserted.length;
  input.setSelectionRange?.(caret, caret);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.focus();
  renderChatSlashSuggestions();
}

function handleChatSlashKeydown(event) {
  if (event.isComposing || qs("#chat-slash-commands")?.hidden !== false) return false;
  const matches = chatSlashMatches().slice(0, 40);
  if (!matches.length) return false;
  if (event.key === "Escape") chatSlashState.hiddenFor = chatSlashInputMatch()?.key;
  else if (["ArrowUp", "ArrowDown"].includes(event.key)) {
    chatSlashState.selected = (chatSlashState.selected + (event.key === "ArrowUp" ? -1 : 1) + matches.length) % matches.length;
  } else if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) selectChatSlashCommand(matches[chatSlashState.selected]);
  else return false;
  event.preventDefault();
  renderChatSlashSuggestions();
  return true;
}

async function submitChatGoalCommand(prompt, commandId, context, payload = {}) {
  return api("/api/chat/commands/goal", {
    method: "POST",
    body: JSON.stringify({
      ...context,
      prompt,
      commandId,
      effort: chatEffortValue(),
      mode: chatModeValue(),
      thinking: Boolean(state.preferences.chatThinking),
      fast: chatFastValue(),
      ...payload,
    }),
  });
}

function renderChatGoalCard(sessionId, result) {
  const card = qs("#chat-goal-card");
  const heading = qs("#chat-goal-heading");
  const summary = qs("#chat-goal-summary");
  if (!card || !summary || state.chatSessionId !== sessionId) return false;
  const message = String(result?.message || "").trim();
  const hasGoal = Boolean(message)
    && !result?.inputRequired
    && !result?.confirmationRequired
    && !/^No goal is set\./i.test(message)
    && !/^Goal cleared\./i.test(message);
  card.hidden = !hasGoal;
  card.dataset.sessionId = hasGoal ? sessionId : "";
  if (heading) heading.textContent = "Current goal";
  summary.textContent = hasGoal ? message : "";
  updateChatEmptyState();
  return hasGoal;
}

function clearChatGoalCard(sessionId = "") {
  const card = qs("#chat-goal-card");
  const heading = qs("#chat-goal-heading");
  const summary = qs("#chat-goal-summary");
  if (!card || !summary || (sessionId && card.dataset.sessionId && card.dataset.sessionId !== sessionId)) return;
  card.hidden = true;
  card.dataset.sessionId = "";
  if (heading) heading.textContent = "Current goal";
  summary.textContent = "";
  updateChatEmptyState();
}

async function loadChatGoalForSession(sessionId) {
  const id = String(sessionId || "").trim();
  if (!id || state.chatSessionId !== id) return null;
  const session = findChatSession(id);
  if (session?.provider && sessionProvider(session) !== "codex") {
    clearChatGoalCard(id);
    return null;
  }
  const context = {
    ...chatSlashContext(),
    provider: String(session?.provider || session?.cli || chatCliValue()).toLowerCase(),
    projectPath: session?.projectPath || session?.project_path || activeProjectPath(),
    sessionId: id,
    model: session?.model || chatModelValue() || null,
    requestedRuntime: session?.runtime || chatSlashContext().requestedRuntime || null,
  };
  try {
    const result = await submitChatGoalCommand("/goal", "codex:goal", context);
    if (state.chatSessionId !== id) return null;
    renderChatGoalCard(id, result);
    return result;
  } catch (error) {
    if (state.chatSessionId === id) {
      const card = qs("#chat-goal-card");
      const heading = qs("#chat-goal-heading");
      const summary = qs("#chat-goal-summary");
      if (card && summary) {
        const previousSummary = card.dataset.sessionId === id && !card.hidden ? summary.textContent : "";
        card.hidden = false;
        card.dataset.sessionId = id;
        if (heading) heading.textContent = previousSummary ? "Current goal" : "Goal unavailable";
        summary.textContent = previousSummary
          ? `${previousSummary}\n\nCould not refresh: ${error?.message || "Could not load the Codex goal."}`
          : error?.message || "Could not load the Codex goal.";
        updateChatEmptyState();
      }
    }
    console.warn("Unable to restore the Codex goal for this chat", error);
    return null;
  }
}

function validateChatGoalObjective(value) {
  const objective = value.trim();
  if (!objective) throw new Error("Goal objective must not be empty.");
  if (Array.from(objective).length > 4000) {
    throw new Error("Goal objective must be 4,000 characters or fewer.");
  }
  return objective;
}

async function runChatGoalCommand(prompt, commandId, context, unchanged) {
  let operationPrompt = prompt;
  let result = await submitChatGoalCommand(operationPrompt, commandId, context);
  if (!unchanged()) return;

  if (result.inputRequired) {
    const objective = window.prompt(result.message || "Enter a goal objective.", result.inputValue || "");
    if (objective == null) return;
    const cleaned = validateChatGoalObjective(objective);
    const editing = prompt.trim() !== "/goal";
    operationPrompt = editing ? prompt : `/goal ${cleaned}`;
    result = await submitChatGoalCommand(operationPrompt, commandId, context, editing
      ? {
          editedObjective: cleaned,
          expectedGoalUpdatedAt: result.expectedGoalUpdatedAt,
        }
      : {});
    if (!unchanged()) return;
  }

  if (result.confirmationRequired) {
    if (!window.confirm(result.message || "Replace the current unfinished goal?")) return;
    result = await submitChatGoalCommand(operationPrompt, commandId, context, {
      confirmReplace: true,
      expectedGoalUpdatedAt: result.expectedGoalUpdatedAt,
    });
    if (!unchanged()) return;
  }
  if (result.inputRequired || result.confirmationRequired) {
    throw new Error("The goal operation needs another input step. Run /goal again.");
  }

  if (result.sessionId && result.sessionId !== context.sessionId) {
    await pickChatSession(result.sessionId, activeProjectPath());
  }
  const sessionId = result.sessionId || context.sessionId || state.chatSessionId;
  if (sessionId) renderChatGoalCard(sessionId, result);
  else clearChatGoalCard();
  if (!/^Goal (?:active|paused|completed)\b/i.test(String(result.message || ""))) {
    showToast(result.message || "Goal updated.");
  }
  return true;
}

function bindChatSlashCommands() {
  const input = qs("#chat-prompt");
  input?.addEventListener("input", () => {
    chatSlashState.hiddenFor = null;
    chatSlashState.selected = 0;
    renderChatSlashSuggestions();
    if (chatSlashInputMatch(input)) loadChatSlashCatalog().then(renderChatSlashSuggestions).catch((error) => {
      const menu = qs("#chat-slash-commands");
      if (menu && chatSlashInputMatch(input)) {
        menu.hidden = false;
        menu.textContent = `Commands unavailable: ${error.message}`;
      }
    });
  });
}

function writeChatSlashDraft(value) {
  setChatPromptValue(value);
  if (typeof noteChatPromptUserEdit === "function") noteChatPromptUserEdit(value);
  qs("#chat-prompt")?.dispatchEvent(new Event("input", { bubbles: true }));
}

function dispatchChatSlashBatchPrompt(prompt, draft, context) {
  const form = qs("#chat-form");
  if (!form?.requestSubmit) return Promise.reject(new Error("The chat form cannot dispatch a command prompt."));
  return new Promise((resolve, reject) => {
    const transport = { prompt, draft, context, resolve, reject, requestId: null, sessionId: null, kind: null, timer: null, formSubmitPending: true };
    state.chatSlashBatchTransport = transport;
    const running = selectedRunningChatSession();
    state.chatFollowUpOption = running ? { action: "queue", sessionId: running.sessionId } : null;
    transport.timer = setTimeout(() => failChatSlashBatchTransport(new Error("The chat server did not confirm the command prompt.")), 45_000);
    try {
      form.requestSubmit();
      if (transport.formSubmitPending) failChatSlashBatchTransport(new Error("The chat form did not accept the command prompt."));
    } catch (error) { failChatSlashBatchTransport(error); }
  });
}

function finishChatSlashBatchTransport(error = null) {
  const transport = state.chatSlashBatchTransport;
  if (!transport) return false;
  state.chatSlashBatchTransport = null;
  clearTimeout(transport.timer);
  if (error) transport.reject(error);
  else transport.resolve({ sessionId: transport.sessionId, kind: transport.kind });
  return true;
}

function failChatSlashBatchTransport(error) {
  return finishChatSlashBatchTransport(error instanceof Error ? error : new Error(String(error)));
}

function settleChatSlashBatchPrompt(payload) {
  const transport = state.chatSlashBatchTransport;
  if (!transport?.kind || !transport.requestId) return false;
  if (payload.requestId && payload.requestId !== transport.requestId) return false;
  if (payload.sessionId && payload.sessionId !== transport.sessionId) return false;
  if (transport.kind === "queue") {
    if (payload.type === "error" && payload.sessionId === transport.sessionId) {
      const attempt = state.chatQueuedPrompts?.[transport.requestId];
      if (attempt?.status === "sending") {
        return failChatSlashBatchTransport(new Error(payload.details || payload.message || "The command prompt could not be queued."));
      }
    }
    if (payload.type !== "prompt_queue_status" || payload.action !== "queue") return false;
    if (payload.status === "queued") return finishChatSlashBatchTransport();
    if (["failed", "uncertain"].includes(payload.status)) {
      return failChatSlashBatchTransport(new Error(payload.error || "The command prompt could not be queued."));
    }
    return false;
  }
  if (transport.kind === "start") {
    if (payload.type === "chat_setup_required") return failChatSlashBatchTransport(new Error(payload.message || "Chat setup is required."));
    if (payload.type === "error") {
      const requestId = payload.historyMessage?.metadata?.requestId;
      if (requestId === transport.requestId || payload.sessionId === transport.sessionId) {
        return failChatSlashBatchTransport(new Error(payload.details || payload.message || "The command prompt was rejected."));
      }
    }
    if (payload.type !== "session_status") return false;
    const status = String(payload.status || "").toLowerCase();
    if (["starting", "running", "waiting_for_input", "waiting-for-input", "completed"].includes(status)) {
      return finishChatSlashBatchTransport();
    }
    if (["failed", "aborted"].includes(status)) {
      return failChatSlashBatchTransport(new Error(`The command prompt ${status}.`));
    }
  }
  return false;
}

async function dispatchChatSlashCommand(prompt, expectedDraft, batch) {
  const context = chatSlashContext();
  const scope = JSON.stringify(context);
  const input = qs("#chat-prompt");
  const unchanged = () => scope === JSON.stringify(chatSlashContext()) && input?.value.trim() === expectedDraft;
  try {
    const prepared = await api("/api/chat/commands/prepare", { method: "POST", body: JSON.stringify({ ...context, prompt }) });
    if (!unchanged()) return batch ? { success: false, stop: true } : true;
    if (prepared.command && (state.chatImages?.length || stagedChatEdit())) throw new Error("Send commands separately from attachments or edit-from-here.");
    if (prepared.action === "prompt") {
      if (!batch) return false;
      const accepted = await dispatchChatSlashBatchPrompt(prompt, expectedDraft, context);
      const current = chatSlashContext();
      if (state.chatSessionId !== accepted.sessionId || current.provider !== context.provider || current.projectPath !== context.projectPath || current.model !== context.model) {
        return { success: false, stop: true };
      }
      return { success: true, contextChange: JSON.stringify(current) !== JSON.stringify(context) };
    }
    if (prepared.action === "model") {
      togglePromptConfigPanel(true);
      const picker = qs("#chat-model");
      picker?.focus();
      picker?.click();
      return batch ? { success: false, stop: true } : (clearChatPromptInput(), true);
    }
    if (prepared.action === "new") await startNewChatForProject(activeProjectPath());
    else if (prepared.action === "compact") await compactChatSessionContext(state.chatSessionId);
    else if (prepared.action === "goal") {
      const completed = await runChatGoalCommand(prompt, prepared.command?.id, context, unchanged);
      if (!completed) return batch ? { success: false, stop: true } : true;
      if (!batch && input?.value.trim() === expectedDraft) clearChatPromptInput();
      renderChatSlashSuggestions();
      return batch ? { success: true, contextChange: JSON.stringify(chatSlashContext()) !== JSON.stringify(context) } : true;
    }
    else if (prepared.action === "help") {
      const catalog = await loadChatSlashCatalog(true);
      if (!unchanged()) return batch ? { success: false, stop: true } : true;
      window.alert(catalog.commands.map((command) => `/${command.name} — ${command.description}${command.available ? "" : ` (${command.reason})`}`).join("\n"));
    } else if (prepared.action === "mcp") window.alert(prepared.message);
    else if (prepared.action === "status") showToast(`${chatCliValue()} · ${chatModelValue() || "CLI default"} · ${selectedRunningChatSession() ? "running" : "idle"}`);
    if (!batch) clearChatPromptInput();
    renderChatSlashSuggestions();
    return batch ? { success: true, contextChange: prepared.action === "new" } : true;
  } catch (error) {
    if (unchanged()) showError(error);
    return batch ? { success: false, stop: true } : true;
  }
}

async function interceptChatSlashCommand(prompt) {
  const parsed = parseChatSlashDraft(prompt);
  if (parsed.kind === "ordinary") return false;
  if (parsed.kind === "invalid") {
    showError(new Error(parsed.error));
    return true;
  }
  if (chatSlashState.preparing) return true;
  chatSlashState.preparing = true;
  try {
    if (!parsed.batch) {
      return await dispatchChatSlashCommand(parsed.commands[0], prompt, false);
    }
    if (state.chatImages?.length || stagedChatEdit()) {
      showError(new Error("Send command batches separately from attachments or edit-from-here."));
      return true;
    }
    let expectedScope = JSON.stringify(chatSlashContext());
    for (let index = 0; index < parsed.commands.length; index += 1) {
      const remaining = parsed.commands.slice(index).join("\n");
      if (JSON.stringify(chatSlashContext()) !== expectedScope) break;
      writeChatSlashDraft(remaining);
      const result = await dispatchChatSlashCommand(parsed.commands[index], remaining, true);
      if (!result?.success || result.stop) break;
      if (qs("#chat-prompt")?.value.trim() !== remaining) break;
      const nextScope = JSON.stringify(chatSlashContext());
      if (nextScope !== expectedScope && !result.contextChange) break;
      expectedScope = nextScope;
      const next = parsed.commands.slice(index + 1).join("\n");
      writeChatSlashDraft(next);
    }
    renderChatSlashSuggestions();
    return true;
  } finally { chatSlashState.preparing = false; }
}
