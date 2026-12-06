const CHAT_INTERACTION_LIMIT = 64;

function interactionEscape(value) {
  return String(value ?? "").replace(/[&<>"']/g, (character) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  })[character]);
}

function interactionEntries() {
  return Object.values(state.chatInteractionsById || {});
}

function trimChatInteractionState() {
  const entries = interactionEntries().sort((left, right) => (
    new Date(left.request?.createdAt || 0).getTime() - new Date(right.request?.createdAt || 0).getTime()
  ));
  while (entries.length > CHAT_INTERACTION_LIMIT) {
    const removable = entries.find((entry) => !["pending", "answering"].includes(entry.status));
    if (!removable) break;
    clearTimeout(removable.ackTimer);
    delete state.chatInteractionsById[removable.interactionId];
    delete state.chatInteractionDraftsById[removable.interactionId];
    entries.splice(entries.indexOf(removable), 1);
  }
}

function acceptChatInteractionRequest(request) {
  if (!request || typeof request.interactionId !== "string" || typeof request.sessionId !== "string") return;
  const interactionId = request.interactionId.trim();
  if (!interactionId || !request.sessionId.trim()) return;
  const existing = state.chatInteractionsById[interactionId];
  const incomingRevision = Math.max(1, Number(request.revision) || 1);
  const sameRequest = existing?.request && JSON.stringify({
    ...existing.request, revision: incomingRevision,
    }) === JSON.stringify(request);
  if (existing?.request && !sameRequest) {
    clearTimeout(existing.ackTimer);
    existing.request = { ...existing.request, actions: [] };
    existing.status = "unsupported";
    existing.revision = Math.max(existing.revision, incomingRevision);
    existing.message = "The provider reused an interaction ID with different content. No action is available.";
    existing.protocolConflict = true;
  } else {
    if (existing && existing.revision > incomingRevision) return;
    const restoredFromUncertain = existing?.status === "uncertain" || existing?.status === "answering";
    if (restoredFromUncertain) clearTimeout(existing.ackTimer);
    state.chatInteractionsById[interactionId] = {
      ...(existing || {}),
      interactionId,
      sessionId: request.sessionId,
      request,
      status: restoredFromUncertain ? "pending" : (existing?.status || "pending"),
      revision: Math.max(existing?.revision || 0, incomingRevision),
      message: restoredFromUncertain ? "" : (existing?.message || ""),
    };
  }
  trimChatInteractionState();
  renderChatInteractions();
}

function updateChatInteraction(event) {
  if (!event?.interactionId || !event.sessionId) return;
  const existing = state.chatInteractionsById[event.interactionId] || {
    interactionId: event.interactionId,
    sessionId: event.sessionId,
    request: null,
    status: "uncertain",
    revision: 0,
    message: "",
  };
  if (existing.protocolConflict) return;
  const revision = Math.max(0, Number(event.revision) || 0);
  if (revision <= existing.revision) return;
  const status = String(event.status || "uncertain").toLowerCase();
  if (status !== "answering") clearTimeout(existing.ackTimer);
  state.chatInteractionsById[event.interactionId] = {
    ...existing,
    sessionId: event.sessionId,
    status,
    action: event.action || null,
    revision,
    message: event.message || "",
  };
  if (["approved", "denied", "answered", "cancelled"].includes(status)) {
    delete state.chatInteractionDraftsById[event.interactionId];
  }
  renderChatInteractions();
}

function rejectChatInteractionDecision(event) {
  const existing = state.chatInteractionsById[event?.interactionId];
  if (!existing || existing.sessionId !== event.sessionId) return;
  const uncertain = /no longer pending|does not belong|not belong|permission|expired/i.test(String(event.message || ""));
  clearTimeout(existing.ackTimer);
  existing.status = uncertain ? "uncertain" : "pending";
  existing.message = event.message || "The decision was rejected. Review the request and try again.";
  renderChatInteractions();
}

function reconcileChatInteractionSnapshot(event) {
  const sessionIds = new Set(Array.isArray(event?.sessionIds) ? event.sessionIds : []);
  const pendingIds = new Set(Array.isArray(event?.pendingInteractionIds) ? event.pendingInteractionIds : []);
  Object.values(state.chatInteractionsById || {}).forEach((entry) => {
    if (!sessionIds.has(entry.sessionId) || !["pending", "answering"].includes(entry.status) || pendingIds.has(entry.interactionId)) return;
    clearTimeout(entry.ackTimer);
    entry.status = "uncertain";
    entry.message = "This request is no longer owned by a live provider connection. It cannot be approved from stale state.";
  });
  trimChatInteractionState();
  renderChatInteractions();
}

function discardChatInteractionsForSession(sessionId) {
  Object.values(state.chatInteractionsById || {}).forEach((entry) => {
    if (entry.sessionId !== sessionId) return;
    clearTimeout(entry.ackTimer);
    delete state.chatInteractionsById[entry.interactionId];
    delete state.chatInteractionDraftsById[entry.interactionId];
  });
  renderChatInteractions();
}

function clearChatInteractionState() {
  Object.values(state.chatInteractionsById || {}).forEach((entry) => clearTimeout(entry.ackTimer));
  state.chatInteractionsById = {};
  state.chatInteractionDraftsById = {};
  renderChatInteractions();
}

function interactionChoiceMarkup(choices, selected = "", name = "") {
  return `<option value="">Choose…</option>${choices.map((choice) => (
    `<option value="${interactionEscape(choice.value)}"${String(choice.value) === String(selected) ? " selected" : ""}>${interactionEscape(choice.label)}</option>`
  )).join("")}`;
}

function interactionQuestionControl(question, draft) {
  const value = draft?.[question.id];
  if (question.multiSelect) {
    const optionValues = (question.options || []).map((choice) => choice.value);
    const selected = Array.isArray(value?.options) ? value.options : Array.isArray(value) ? value : [];
    const otherText = typeof value?.other === "string"
      ? value.other
      : (Array.isArray(value) ? value.find((answer) => !optionValues.includes(answer)) : "") || "";
    const choices = (question.options || []).map((choice) => (
      `<label><input type="checkbox" data-interaction-question="${interactionEscape(question.id)}" value="${interactionEscape(choice.value)}"${selected.includes(choice.value) ? " checked" : ""} /> ${interactionEscape(choice.label)}${choice.description ? ` — ${interactionEscape(choice.description)}` : ""}</label>`
    )).join("");
    const otherChecked = value?.otherSelected === true || Boolean(otherText) || selected.includes("__workbench_other__");
    const other = question.allowOther
      ? `<label><input type="checkbox" data-interaction-other-option="${interactionEscape(question.id)}"${otherChecked ? " checked" : ""} /> Other</label><input data-interaction-other="${interactionEscape(question.id)}" aria-label="Other answer for ${interactionEscape(question.header)}" value="${interactionEscape(otherText)}"${otherChecked ? "" : " hidden"} />`
      : "";
    return `<fieldset class="interaction-field interaction-question-group"><legend>${interactionEscape(question.header)} · ${interactionEscape(question.question)} · choose one or more</legend><div class="interaction-choice-list">${choices}${other}</div></fieldset>`;
  }
  const selected = question.options?.some((choice) => choice.value === value) ? value : (value ? "__other" : "");
  const choices = question.options?.length
    ? `<select data-interaction-question="${interactionEscape(question.id)}" aria-label="${interactionEscape(question.question)}">${interactionChoiceMarkup(question.options, selected)}${question.allowOther ? '<option value="__other"' + (selected === "__other" ? " selected" : "") + '>Other</option>' : ""}</select>${question.allowOther ? `<input data-interaction-other="${interactionEscape(question.id)}" aria-label="Other answer for ${interactionEscape(question.header)}" value="${interactionEscape(selected === "__other" ? value : "")}"${selected === "__other" ? "" : " hidden"} />` : ""}`
    : `<textarea data-interaction-question="${interactionEscape(question.id)}" aria-label="${interactionEscape(question.question)}" rows="2"${question.secret ? ' autocomplete="off"' : ""}>${interactionEscape(value || "")}</textarea>`;
  return `<label class="interaction-field"><span>${interactionEscape(question.header)} · ${interactionEscape(question.question)}</span>${choices}</label>`;
}

function interactionFieldControl(field, draft) {
  const value = draft?.[field.id];
  const id = interactionEscape(field.id);
  const label = `${interactionEscape(field.label)}${field.required ? " · required" : ""}`;
  const description = field.description ? `<small>${interactionEscape(field.description)}</small>` : "";
  let control = "";
  switch (field.kind) {
    case "boolean":
      control = `<input type="checkbox" data-interaction-field="${id}" data-kind="boolean"${value === true ? " checked" : ""} />`;
      break;
    case "number":
      control = `<input type="number" data-interaction-field="${id}" data-kind="number" value="${interactionEscape(value ?? "")}" />`;
      break;
    case "single_choice":
      control = `<select data-interaction-field="${id}" data-kind="single_choice">${interactionChoiceMarkup(field.choices || [], value)}</select>`;
      break;
    case "multi_choice":
      control = `<span class="interaction-choice-list">${(field.choices || []).map((choice) => `<label><input type="checkbox" data-interaction-field="${id}" data-kind="multi_choice" value="${interactionEscape(choice.value)}"${Array.isArray(value) && value.includes(choice.value) ? " checked" : ""} /> ${interactionEscape(choice.label)}</label>`).join("")}</span>`;
      break;
    default:
      control = `<textarea data-interaction-field="${id}" data-kind="${field.kind}" rows="2"${field.kind === "secret" ? ' autocomplete="off"' : ""}>${interactionEscape(value || "")}</textarea>`;
  }
  return `<label class="interaction-field"><span>${label}</span>${description}${control}</label>`;
}

function renderInteractionCard(entry) {
  const request = entry.request;
  if (!request) {
    return `<article class="interaction-card" data-interaction-id="${interactionEscape(entry.interactionId)}"><strong>Agent request status</strong><p>${interactionEscape(entry.message || "Waiting for request details.")}</p></article>`;
  }
  const active = entry.status === "pending" && state.ws?.readyState === WebSocket.OPEN && (request.actions || []).length > 0;
  const reviewRequired = [
    "command_approval", "file_change_approval", "permission_approval", "claude_permission",
  ].includes(request.kind);
  const reviewIsSufficient = request.reviewIncomplete !== true && (request.kind === "command_approval"
    ? Boolean(request.command?.trim())
    : request.kind === "file_change_approval"
      ? Boolean(request.diff?.trim())
      : request.kind === "permission_approval" || request.kind === "claude_permission"
        ? Boolean(request.detail?.includes("Requested permission profile:"))
        : true);
  const reviewed = entry.reviewed === true;
  const draft = state.chatInteractionDraftsById[entry.interactionId] || {};
  const fields = (request.questions || []).map((question) => interactionQuestionControl(question, draft)).join("") +
    (request.fields || []).map((field) => interactionFieldControl(field, draft)).join("");
  const details = [
    request.command ? `<details${reviewed ? " open" : ""}><summary>Command</summary><pre>${interactionEscape(request.command)}</pre></details>` : "",
    request.cwd ? `<p><strong>Working directory:</strong> <code>${interactionEscape(request.cwd)}</code></p>` : "",
    request.diff ? `<details${reviewed ? " open" : ""}><summary>Proposed change</summary><pre>${interactionEscape(request.diff)}</pre></details>` : "",
    request.detail ? `<p class="interaction-detail">${interactionEscape(request.detail)}</p>` : "",
  ].filter(Boolean).join("");
  const actionLabels = { allow: "Allow once", deny: "Deny", cancel: "Cancel", answer: "Submit answer" };
  const actions = (request.actions || []).map((action) => {
    const enabled = active && (action !== "allow" || (!reviewRequired || (reviewIsSufficient && reviewed))) &&
      (action !== "answer" || request.reviewIncomplete !== true);
    return `<button type="button" data-interaction-action="${interactionEscape(action)}"${enabled ? "" : " disabled"}>${actionLabels[action] || interactionEscape(action)}</button>`;
  }).join("");
  const reviewControl = reviewRequired && reviewIsSufficient && entry.status === "pending" && !reviewed
    ? '<button type="button" data-interaction-review>Inspect full request details</button>'
    : "";
  const statusText = {
    pending: "Waiting for your decision",
    answering: "Sending decision…",
    approved: "Approved once",
    denied: "Denied",
    answered: "Answer sent",
    expired: "Expired",
    cancelled: "Cancelled",
    uncertain: "Outcome unconfirmed",
    unsupported: "Unsupported request",
  }[entry.status] || entry.status;
  return `<article class="interaction-card" data-interaction-id="${interactionEscape(entry.interactionId)}" aria-label="${interactionEscape(request.title)}">
    <header><strong>${interactionEscape(request.title)}</strong><span>${interactionEscape(request.provider)} · ${interactionEscape(statusText)}</span></header>
    ${details}
    ${reviewRequired && (!reviewIsSufficient || !(request.actions || []).includes("allow")) ? '<p class="interaction-message">Workbench cannot safely present the complete requested action. Allow is disabled.</p>' : ""}
    ${request.reviewIncomplete === true && !reviewRequired ? '<p class="interaction-message">Workbench could not display every question detail exactly. Answering is disabled.</p>' : ""}
    ${reviewControl}
    ${reviewRequired && reviewIsSufficient && !reviewed ? '<p class="interaction-message">Inspect the full request details before allowing it.</p>' : ""}
    ${fields ? `<div class="interaction-fields">${fields}</div>` : ""}
    ${entry.message ? `<p class="interaction-message" role="status">${interactionEscape(entry.message)}</p>` : ""}
    ${actions ? `<div class="interaction-actions">${actions}</div>` : ""}
    ${entry.status === "pending" && !active ? '<p class="interaction-message">Reconnect to Workbench to respond. No answer is sent automatically.</p>' : ""}
  </article>`;
}

function renderChatInteractions() {
  const panel = qs("#chat-interactions");
  const output = qs("#chat-output");
  if (!panel) return;
  const sessionId = state.chatSessionId || state.pendingChatSessionId;
  const entries = interactionEntries()
    .filter((entry) => entry.sessionId === sessionId && !["answering", "answered"].includes(entry.status))
    .sort((left, right) => new Date(left.request?.createdAt || 0) - new Date(right.request?.createdAt || 0))
    ;
  panel.innerHTML = entries.map(renderInteractionCard).join("");
  panel.hidden = entries.length === 0;
  output?.classList.toggle("has-pending-interactions", entries.some((entry) => entry.status === "pending"));
}

function collectInteractionAnswers(card, request) {
  const answers = {};
  for (const question of request.questions || []) {
    const controls = [...card.querySelectorAll(`[data-interaction-question="${CSS.escape(question.id)}"]`)];
    if (question.multiSelect) {
      const options = controls.filter((control) => control.checked).map((control) => control.value);
      const other = card.querySelector(`[data-interaction-other-option="${CSS.escape(question.id)}"]`);
      const otherInput = card.querySelector(`[data-interaction-other="${CSS.escape(question.id)}"]`);
      answers[question.id] = question.allowOther
        ? { options, other: other?.checked ? (otherInput?.value || "") : "", otherSelected: other?.checked === true }
        : options;
      continue;
    }
    const select = controls[0];
    if (select?.tagName === "SELECT") {
      const selected = select.value;
      const other = card.querySelector(`[data-interaction-other="${CSS.escape(question.id)}"]`);
      answers[question.id] = selected === "__other" ? (other?.value || "") : selected;
    } else if (select) {
      answers[question.id] = select.value;
    }
  }
  for (const field of request.fields || []) {
    const controls = [...card.querySelectorAll(`[data-interaction-field="${CSS.escape(field.id)}"]`)];
    if (field.kind === "boolean") answers[field.id] = controls[0]?.checked === true;
    else if (field.kind === "number") {
      const value = controls[0]?.value ?? "";
      if (value !== "") answers[field.id] = Number(value);
    } else if (field.kind === "multi_choice") {
      const selected = controls.filter((control) => control.checked).map((control) => control.value);
      if (selected.length || field.required) answers[field.id] = selected;
    } else {
      const value = controls[0]?.value ?? "";
      if (value !== "" || field.required) answers[field.id] = value;
    }
  }
  return answers;
}

function saveInteractionDraft(card, request, interactionId) {
  state.chatInteractionDraftsById[interactionId] = collectInteractionAnswers(card, request);
}

function submitChatInteraction(entry, action, answers = {}) {
  if (!entry || entry.status !== "pending" || !entry.request?.actions?.includes(action)) return;
  if (entry.request.reviewIncomplete === true && ["allow", "answer"].includes(action)) return;
  if (action === "allow" && entry.request.actions.includes("allow") && [
    "command_approval", "file_change_approval", "permission_approval", "claude_permission",
  ].includes(entry.request.kind) && !entry.reviewed) return;
  if (state.ws?.readyState !== WebSocket.OPEN) {
    entry.message = "Workbench is disconnected. The request remains pending; reconnect before responding.";
    renderChatInteractions();
    return;
  }
  const command = {
    type: "resolve_interaction",
    request: {
      interactionId: entry.interactionId,
      sessionId: entry.sessionId,
      action,
      answers,
    },
  };
  try {
    state.ws.send(JSON.stringify(command));
    entry.status = "answering";
    entry.message = "Decision sent. Waiting for the provider response confirmation.";
    clearTimeout(entry.ackTimer);
    entry.ackTimer = window.setTimeout(() => {
      if (entry.status !== "answering") return;
      entry.status = "uncertain";
      entry.message = "No provider confirmation arrived. The decision was not retried; inspect the session before acting again.";
      renderChatInteractions();
    }, 15000);
    renderChatInteractions();
  } catch {
    clearTimeout(entry.ackTimer);
    entry.status = "uncertain";
    entry.message = "The decision may have reached the server. It was not retried; inspect the session before taking further action.";
    renderChatInteractions();
  }
}

const interactionPanel = qs("#chat-interactions");
interactionPanel?.addEventListener("input", (event) => {
  const card = event.target.closest(".interaction-card");
  const entry = state.chatInteractionsById[card?.dataset.interactionId || ""];
  if (entry?.request) saveInteractionDraft(card, entry.request, entry.interactionId);
});
interactionPanel?.addEventListener("change", (event) => {
  const card = event.target.closest(".interaction-card");
  const entry = state.chatInteractionsById[card?.dataset.interactionId || ""];
  if (!entry?.request) return;
  saveInteractionDraft(card, entry.request, entry.interactionId);
  if (event.target.matches("[data-interaction-question]") && event.target.tagName === "SELECT") {
    const other = card.querySelector(`[data-interaction-other="${CSS.escape(event.target.dataset.interactionQuestion)}"]`);
    if (other) other.hidden = event.target.value !== "__other";
  }
  if (event.target.matches("[data-interaction-other-option]")) {
    const other = card.querySelector(`[data-interaction-other="${CSS.escape(event.target.dataset.interactionOtherOption)}"]`);
    if (other) other.hidden = !event.target.checked;
  }
});
interactionPanel?.addEventListener("click", (event) => {
  const reviewButton = event.target.closest("[data-interaction-review]");
  if (reviewButton) {
    const card = reviewButton.closest(".interaction-card");
    const entry = state.chatInteractionsById[card?.dataset.interactionId || ""];
    if (entry?.status === "pending") {
      entry.reviewed = true;
      renderChatInteractions();
    }
    return;
  }
  const button = event.target.closest("[data-interaction-action]");
  if (!button || button.disabled) return;
  const card = button.closest(".interaction-card");
  const entry = state.chatInteractionsById[card?.dataset.interactionId || ""];
  if (!entry?.request) return;
  const action = button.dataset.interactionAction;
  const answers = action === "answer" ? collectInteractionAnswers(card, entry.request) : {};
  if (action === "answer") state.chatInteractionDraftsById[entry.interactionId] = answers;
  submitChatInteraction(entry, action, answers);
});

renderChatInteractions();
