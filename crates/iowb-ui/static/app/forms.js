function steerChatPrompt() {
  const prompt = qs("#chat-prompt")?.value.trim() || "";
  const running = selectedRunningChatSession();
  if (!prompt || !running || !["codex", "claude"].includes(running.provider) || !state.ws || state.ws.readyState !== WebSocket.OPEN) return;
  if (Object.values(state.chatQueuedPrompts || {}).some((entry) =>
    entry.sessionId === running.sessionId && ["sending", "uncertain"].includes(entry.status)
  )) {
    showToast("A previous prompt delivery is not confirmed. Wait before retrying.", "danger");
    return;
  }
  const requestId = globalThis.crypto?.randomUUID?.() || `steer-${Date.now()}-${Math.random()}`;
  state.chatQueueSubmitting = true;
  state.chatQueuedPrompts ||= {};
  state.chatQueuedPrompts[requestId] = {
    requestId,
    sessionId: running.sessionId,
    prompt,
    draft: prompt,
    action: "steer",
    status: "sending",
  };
  renderChatQueueStatus();
  updateChatComposerState();
  try {
    state.ws.send(JSON.stringify({
      type: "steer_session_prompt",
      request: { requestId, sessionId: running.sessionId, prompt },
    }));
    rememberChatPrompt(prompt);
  } catch (error) {
    state.chatQueuedPrompts[requestId].status = "failed";
    state.chatQueuedPrompts[requestId].error = error.message || String(error);
    state.chatQueueSubmitting = false;
    showError(error);
    renderChatQueueStatus();
    updateChatComposerState();
  }
}

function closeChatSendOptionsMenu(restoreFocus = false) {
  const menu = qs("#chat-send-options");
  const submit = qs("#chat-submit");
  if (!menu || menu.hidden) return;
  menu.hidden = true;
  submit?.setAttribute("aria-expanded", "false");
  if (restoreFocus) submit?.focus({ preventScroll: true });
}

function openChatSendOptionsMenu() {
  const menu = qs("#chat-send-options");
  const submit = qs("#chat-submit");
  const running = selectedRunningChatSession();
  if (!menu || !submit || !running) return;
  if (!menu.hidden && menu.dataset.sessionId === running.sessionId) {
    closeChatSendOptionsMenu();
    return;
  }
  menu.dataset.sessionId = running.sessionId;
  menu.hidden = false;
  submit.setAttribute("aria-expanded", "true");
  menu.querySelector('[data-chat-send-option]:not([hidden])')?.focus({ preventScroll: true });
}

function selectChatSendOption(action) {
  const menu = qs("#chat-send-options");
  const running = selectedRunningChatSession();
  if (!menu || !running || menu.dataset.sessionId !== running.sessionId) {
    closeChatSendOptionsMenu(true);
    return;
  }
  if (action === "steer" && !["codex", "claude"].includes(running.provider)) return;
  closeChatSendOptionsMenu();
  state.chatFollowUpOption = { action, sessionId: running.sessionId };
  qs("#chat-form")?.requestSubmit();
}

function bindForms() {
  bindChatSlashCommands();
  window.addEventListener("beforeunload", (event) => {
    if (!state.currentFileDirty) return;
    event.preventDefault();
    event.returnValue = "";
  });
  window.addEventListener("resize", () => {
    scheduleShellFit(true, 320);
    if (state.fileEditorFullView) state.codeEditor?.refresh();
  });
  const chatBody = qs(".chat-body");
  chatBody?.addEventListener("touchstart", handleChatTouchStart, { passive: true });
  chatBody?.addEventListener("touchmove", handleChatTouchMove, { passive: true });
  chatBody?.addEventListener("touchend", handleChatTouchEnd, { passive: true });
  chatBody?.addEventListener("touchcancel", resetChatSwipe, { passive: true });
  const chatOutput = qs("#chat-output");
  bindChatHistoryLoading(chatOutput);
  chatOutput?.addEventListener("scroll", () => {
    maybeLoadOlderChatMessages();
    updateChatJumpToLatestButton();
  }, { passive: true });
  qs("#chat-jump-latest")?.addEventListener("click", jumpToLatestChatMessage);
  qs("#pref-compact").addEventListener("change", (event) => {
    state.preferences.compact = event.currentTarget.checked;
    savePreferences();
    applyPreferences();
  });
  qs("#pref-wrap").addEventListener("change", (event) => {
    state.preferences.wrapOutput = event.currentTarget.checked;
    savePreferences();
    applyPreferences();
  });
  document.querySelectorAll("[data-settings-tab]").forEach((button) => {
    button.addEventListener("click", () => setSettingsTab(button.dataset.settingsTab));
  });
  qs("#chat-provider-setting")?.addEventListener("change", (event) => {
    setChatProvider(event.currentTarget.value);
  });
  qs("#active-project")?.addEventListener("change", (event) => {
    setActiveProject(event.currentTarget.value);
    loadView(activeView()).catch(showError);
  });
  qs("#sidebar-search")?.addEventListener("input", (event) => {
    state.sidebarSearch = event.currentTarget.value;
    renderSidebarProjects();
    renderSidebarSessions();
  });
  qs("#sidebar-new-project")?.addEventListener("click", openAddProjectFolderBrowser);
  qs("#sidebar-manage-projects")?.addEventListener("click", openAddProjectFolderBrowser);
  qs("#chat-empty-add-project")?.addEventListener("click", openAddProjectFolderBrowser);
  qs("#sidebar-refresh")?.addEventListener("click", (event) => {
    withButtonLoading(event.currentTarget, async () => {
      const selectedSessionId = state.chatSessionId;
      await Promise.all([
        loadSharedPinnedChatSessions().catch(showError),
        loadProjects().catch(showError),
        loadView(activeView()).catch(showError),
      ]);
      // Native CLIs append directly to their own transcript and do not send a
      // Workbench WebSocket event. Refresh the selected chat along with the
      // workspace so a manual refresh shows those turns immediately.
      if (selectedSessionId && state.chatSessionId === selectedSessionId && findChatSession(selectedSessionId)) {
        await loadChatHistoryForSession(selectedSessionId);
      }
      showToast("Workspace refreshed", "ok");
    }).catch(showError);
  });
  qs("#bottom-sidebar")?.addEventListener("click", toggleSidebar);
  qs("#main-sidebar-toggle")?.addEventListener("click", toggleSidebar);
  qs("#mobile-sidebar-fab")?.addEventListener("click", toggleSidebar);
  document.addEventListener("pointerdown", (event) => {
    if (!document.body.classList.contains("sidebar-open")) return;
    if (!window.matchMedia("(max-width: 760px)").matches) return;
    if (event.target.closest(".sidebar") || event.target.closest("#bottom-sidebar") || event.target.closest("#mobile-sidebar-fab")) return;
    closeSidebar();
  }, true);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") {
      const selectedSessionId = state.chatSessionId;
      if (selectedSessionId && findChatSession(selectedSessionId)) {
        // Reconcile sessions when returning from a native CLI. Provider-owned
        // transcript writes do not arrive over Workbench's WebSocket.
        scheduleChatReconciliation(selectedSessionId);
      }
    }
    if (
      document.visibilityState === "visible"
      && !document.body.classList.contains("auth-active")
    ) {
      loadSharedPinnedChatSessions().catch((error) => {
        console.debug("shared pinned chat refresh skipped", error);
      });
    }
  });
  document.addEventListener("click", (event) => {
    if (!event.target.closest("#chat-send-options") && !event.target.closest("#chat-submit")) {
      closeChatSendOptionsMenu();
    }
    if (state.fileContextMenu && !event.target.closest("#file-context-menu") && !event.target.closest("[data-file-menu]")) {
      closeFileContextMenu();
    }
    if (state.sessionContextMenu && !event.target.closest("#session-context-menu") && !event.target.closest("[data-sidebar-session-card]")) {
      closeSessionContextMenu();
    }
    if (state.openProjectMenuPath && !event.target.closest(".project-menu-wrap")) {
      state.openProjectMenuPath = "";
      renderSidebarProjects();
    }
    if (!document.body.classList.contains("sidebar-open")) return;
    if (!window.matchMedia("(max-width: 760px)").matches) return;
    if (event.target.closest(".sidebar") || event.target.closest("#bottom-sidebar")) return;
    closeSidebar();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (state.commandPalette.open || state.folderBrowser.open || document.body.classList.contains("sidebar-open")) return;
    if (state.fileContextMenu) {
      closeFileContextMenu();
      return;
    }
    if (state.fileEditorFullView) {
      event.preventDefault();
      setFileEditorFullView(false);
      return;
    }
    if (state.fileEditorMode === "preview") {
      event.preventDefault();
      setFileEditorMode("edit");
      return;
    }
  });
  qs("#bottom-more")?.addEventListener("click", openMoreSheet);
  qs("#more-close")?.addEventListener("click", closeMoreSheet);
  qs("#more-sheet")?.addEventListener("click", (event) => {
    if (event.target === event.currentTarget) closeMoreSheet();
  });
  qs("#auth-password-toggle")?.addEventListener("click", () => {
    const input = qs("#auth-password");
    const button = qs("#auth-password-toggle");
    const showing = input.type === "text";
    input.type = showing ? "password" : "text";
    button.textContent = showing ? "Show" : "Hide";
    button.title = showing ? "Show password" : "Hide password";
  });
  qs("#refresh-projects")?.addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadProjects).catch(showError));
  qs("#refresh-files").addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadFiles).catch(showError));
  qs("#refresh-sessions")?.addEventListener("click", renderSessions);
  qs("#refresh-git").addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadGitStatus).catch(showError));
  qs("#git-repository")?.addEventListener("change", (event) => {
    state.gitSelectedRepositoryId = event.currentTarget.value;
    state.gitStatus = null;
    state.gitBranches = null;
    renderGitBranchSelector(null, null);
    loadGitStatus().catch(showError);
  });
  qs("#refresh-tool-runs").addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadToolRuns).catch(showError));
  qs("#refresh-metrics").addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadMetrics).catch(showError));
  qs("#refresh-settings").addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadSettings).catch(showError));
  document.querySelectorAll("[data-chat-provider-option]").forEach((button) => {
    button.addEventListener("click", () => chooseNewChatProvider(button.dataset.chatProviderOption));
  });
  qs("#chat-route")?.addEventListener("change", (event) => {
    const session = findChatSession(state.chatSessionId);
    if (chatSessionNeedsRouteChoice(session)) {
      state.chatRuntimeChoices ||= {};
      if (event.target.value) state.chatRuntimeChoices[session.id] = event.target.value;
      else delete state.chatRuntimeChoices[session.id];
    } else {
      state.newChatRuntime = event.target.value;
    }
    state.preferences.chatModel = "";
    loadChatModelsIntoSelect(chatCliValue()).catch(() => {});
  });
  qs("#io-gateway-enabled")?.addEventListener("change", (event) => {
    const note = qs("#io-gateway-route-note");
    if (note) note.hidden = !event.target.checked;
  });
  qs("#folder-browser-close").addEventListener("click", closeFolderBrowser);
  qs("#folder-browser").addEventListener("click", (event) => {
    if (event.target === event.currentTarget) closeFolderBrowser();
  });
  qs("#folder-browser-home").addEventListener("click", () => loadFolderBrowser("~").catch(showError));
  qs("#folder-browser-up").addEventListener("click", () => {
    const parentPath = parentFilesystemPath(state.folderBrowser.path);
    if (parentPath) loadFolderBrowser(parentPath).catch(showError);
  });
  qs("#folder-browser-hidden").addEventListener("click", () => {
    state.folderBrowser.showHidden = !state.folderBrowser.showHidden;
    renderFolderBrowser();
  });
  qs("#folder-browser-create").addEventListener("click", (event) => {
    withButtonLoading(event.currentTarget, createFolderInFolderBrowser).catch(showError);
  });
  qs("#folder-browser-filter").addEventListener("input", (event) => {
    state.folderBrowser.filter = event.currentTarget.value;
    renderFolderBrowser();
  });
  qs("#folder-browser-use").addEventListener("click", () => selectFolderBrowserPath().catch(showError));
  qs("#files-path").addEventListener("change", () => {
    if (confirmDiscardDirtyFile()) {
      resetVirtualList("files");
      loadFiles().catch(showError);
    }
  });
  qs("#files-filter").addEventListener("input", () => {
    resetVirtualList("files");
    renderFileEntries();
  });
  qs("#files-clear-filter")?.addEventListener("click", () => {
    qs("#files-filter").value = "";
    resetVirtualList("files");
    renderFileEntries();
    qs("#files-filter").focus();
  });
  qs("#files-select-all")?.addEventListener("click", toggleAllVisibleFilesSelection);
  qs("#files-clear-selection")?.addEventListener("click", () => {
    state.fileSelectedPaths.clear();
    renderFileEntries();
  });
  qs("#files-collapse-all")?.addEventListener("click", () => {
    state.fileExpandedPaths.clear();
    renderFileEntries();
  });
  document.querySelectorAll("[data-file-view-mode]").forEach((button) => {
    button.addEventListener("click", () => setFileTreeViewMode(button.dataset.fileViewMode));
  });
  qs("#git-filter").addEventListener("input", () => {
    resetVirtualList("gitFiles");
    renderGitFiles();
  });
  document.querySelectorAll("[data-git-view-tab]").forEach((button) => {
    button.addEventListener("click", () => setGitActiveView(button.dataset.gitViewTab));
  });
  qs("#git-select-all").addEventListener("click", () => setGitFileSelection(true));
  qs("#git-select-none").addEventListener("click", () => setGitFileSelection(false));
  qs("#sessions-filter")?.addEventListener("input", () => {
    resetVirtualList("sessions");
    renderSessions();
  });
  qs("#tool-filter").addEventListener("input", () => state.lastToolRuns && renderToolRuns("#tools-output", state.lastToolRuns));
  qs("#settings-filter").addEventListener("input", renderSettingsRows);
  qs("#file-editor-content").addEventListener("input", () => {
    state.currentFileDirty = true;
    resetEditorSearch();
    updateEditorChrome();
  });
  qs("#file-editor-content").addEventListener("click", updateEditorChrome);
  qs("#file-editor-content").addEventListener("keyup", updateEditorChrome);
  qs("#file-editor-content").addEventListener("keydown", handleEditorKeydown);
  qs("#file-editor-content").addEventListener("scroll", () => {
    qs("#file-editor-lines").scrollTop = qs("#file-editor-content").scrollTop;
  });
  qs("#file-editor-path").addEventListener("input", updateEditorChrome);
  qs("#editor-search").addEventListener("input", () => {
    resetEditorSearch();
    refreshEditorSearchMatches();
  });
  qs("#editor-search").addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    findEditorMatch(event.shiftKey ? -1 : 1);
  });
  qs("#editor-find-prev").addEventListener("click", () => findEditorMatch(-1));
  qs("#editor-find-next").addEventListener("click", () => findEditorMatch(1));
  qs("#editor-replace-one").addEventListener("click", replaceEditorMatch);
  qs("#editor-replace-all").addEventListener("click", replaceAllEditorMatches);
  qs("#file-editor-form").addEventListener("submit", (event) => saveFile(event).catch(showError));
  qs("#editor-close")?.addEventListener("click", () => closeFileEditor());
  document.querySelectorAll("[data-file-editor-mode]").forEach((button) => {
    button.addEventListener("click", () => setFileEditorMode(button.dataset.fileEditorMode));
  });
  qs("#editor-full-view")?.addEventListener("click", toggleFileEditorFullView);
  qs("#create-file").addEventListener("click", () => startCreateFileTreePath(false, qs("#files-path")?.value || "."));
  qs("#create-directory").addEventListener("click", () => startCreateFileTreePath(true, qs("#files-path")?.value || "."));
  qs("#delete-file").addEventListener("click", () => deletePath().catch(showError));
  qs("#download-file").addEventListener("click", downloadCurrentFile);
  qs("#reload-file").addEventListener("click", (event) => withButtonLoading(event.currentTarget, reloadCurrentFile).catch(showError));
  qs("#copy-file-path").addEventListener("click", (event) => copyCurrentFilePath(event).catch(showError));
  qs("#rename-file").addEventListener("click", () => renamePath().catch(showError));
  qs("#upload-files").addEventListener("click", () => {
    state.fileUploadTargetPath = qs("#files-path")?.value.trim() || ".";
    qs("#file-upload-input")?.click();
  });
  qs("#file-upload-input").addEventListener("change", () => uploadProjectFiles().catch(showError));
  qs("#folder-upload-input")?.addEventListener("change", () => uploadProjectFolder().catch(showError));
  qs("#session-search-form")?.addEventListener("submit", (event) => searchSessions(event).catch(showError));
  qs("#load-project-sessions")?.addEventListener("click", () => loadProjectSessions().catch(showError));
  qs("#load-session-messages")?.addEventListener("click", () => loadSessionMessages().catch(showError));
  qs("#load-session-model")?.addEventListener("click", () => loadSessionModel().catch(showError));
  qs("#update-session-model")?.addEventListener("click", () => updateSessionModel().catch(showError));
  qs("#load-session-token-usage")?.addEventListener("click", () => loadSessionTokenUsage().catch(showError));
  qs("#rename-session-action")?.addEventListener("click", () => renameSelectedSession().catch(showError));
  qs("#git-init").addEventListener("click", () => initializeGitRepository().catch(showError));
  qs("#git-empty-init").addEventListener("click", () => initializeGitRepository().catch(showError));
  qs("#git-empty-refresh").addEventListener("click", () => loadGitStatus({ force: true }).catch(showError));
  qs("#git-initial-commit").addEventListener("click", () => createGitInitialCommit().catch(showError));
  qs("#git-generate-message").addEventListener("click", () => openGitCommitModal({ generateOnOpen: true }));
  qs("#git-commit").addEventListener("click", () => openGitCommitModal());
  qs("#git-diff").addEventListener("click", () => gitDiffSelected().catch(showError));
  qs("#git-file-diff").addEventListener("click", () => gitFileDiffSelected().catch(showError));
  qs("#git-conflicts").addEventListener("click", () => loadGitConflicts().catch(showError));
  qs("#git-remote-status").addEventListener("click", () => gitRead("/api/git/remote-status", renderGitRemoteStatus).catch(showError));
  qs("#git-fetch").addEventListener("click", (event) => withButtonLoading(event.currentTarget, () => gitOperation("/api/git/fetch")).catch(showError));
  qs("#git-pull").addEventListener("click", () => gitOperation("/api/git/pull").catch(showError));
  qs("#git-push").addEventListener("click", () => gitOperation("/api/git/push").catch(showError));
  qs("#git-sync").addEventListener("click", () => syncGitRemote().catch(showError));
  qs("#git-stage").addEventListener("click", () => gitSelectedFileOperation("/api/git/stage").catch(showError));
  qs("#git-unstage").addEventListener("click", () => gitSelectedFileOperation("/api/git/unstage").catch(showError));
  qs("#git-checkout").addEventListener("click", () => gitBranchOperation("/api/git/checkout").catch(showError));
  qs("#git-create-branch").addEventListener("click", () => createGitBranch().catch(showError));
  qs("#git-delete-branch").addEventListener("click", () => gitBranchOperation("/api/git/delete-branch").catch(showError));
  qs("#git-set-remote").addEventListener("click", () => setGitRemote().catch(showError));
  qs("#git-publish").addEventListener("click", () => publishCurrentBranch().catch(showError));
  qs("#git-revert-local").addEventListener("click", () => gitOperation("/api/git/revert-local-commit").catch(showError));
  qs("#git-discard").addEventListener("click", () => gitSelectedFileOperation("/api/git/discard").catch(showError));
  qs("#git-delete-untracked").addEventListener("click", () => gitSelectedFileOperation("/api/git/delete-untracked").catch(showError));
  qs("#git-create-stash").addEventListener("click", () => createGitStash().catch(showError));
  qs("#git-create-tag").addEventListener("click", () => createGitTag().catch(showError));
  qs("#tool-run-form").addEventListener("submit", (event) => runTool(event).catch(showError));
  qs("#mcp-server-form").addEventListener("submit", (event) => startMcpServer(event).catch(showError));
  qs("#refresh-mcp-servers").addEventListener("click", (event) => withButtonLoading(event.currentTarget, loadMcpServers).catch(showError));
  qs("#stop-mcp-server").addEventListener("click", () => stopMcpServer().catch(showError));
  qs("#audio-transcribe-form").addEventListener("submit", (event) => transcribeAudio(event).catch(showError));
  qs("#settings-action-form").addEventListener("submit", (event) => applySettingsAction(event).catch(showError));
  qs("#load-cli-status").addEventListener("click", () => loadSettingsView("/api/cli").catch(showError));
  qs("#load-user-settings").addEventListener("click", () => loadSettingsView("/api/user").catch(showError));
  qs("#load-api-keys").addEventListener("click", () => loadSettingsView("/api/settings/api-keys").catch(showError));
  qs("#load-credentials").addEventListener("click", () => loadSettingsView("/api/settings/credentials").catch(showError));
  qs("#load-notifications").addEventListener("click", () => loadSettingsView("/api/settings/notification-preferences").catch(showError));
  qs("#notification-save").addEventListener("click", () => saveNotificationPreferences().catch(showError));
  qs("#notification-permission").addEventListener("click", () => requestNotificationPermission().catch(showError));
  qs("#notification-preview").addEventListener("click", () => previewBrowserNotification().catch(showError));
  qs("#notification-test-push").addEventListener("click", () => testPushNotificationCommand().catch(showError));
  qs("#io-gateway-form").addEventListener("submit", (event) => withButtonLoading("#save-direct-ai", () => saveIoGatewayConfig(event)).catch(showError));
  document.querySelectorAll("[data-io-gateway-secret]").forEach((button) => {
    button.addEventListener("click", () => toggleIoGatewaySecret(button.dataset.ioGatewaySecret).catch(showError));
  });
  qs("#load-direct-ai").addEventListener("click", (event) => withButtonLoading(event.currentTarget, () => loadIoGatewayConfig({ force: true })).catch(showError));
  qs("#load-direct-ai-models").addEventListener("click", () => loadSettingsView("/api/settings/direct-ai/models").catch(showError));
  qs("#load-git-config").addEventListener("click", () => loadSettingsView("/api/user/git-config").catch(showError));
  qs("#prompt-config-toggle")?.addEventListener("click", () => togglePromptConfigPanel());
  qs("#chat-upload-images").addEventListener("click", () => qs("#chat-image-input").click());
  qs("#chat-image-input").addEventListener("change", () => uploadChatImages().catch(showError));
  qs("#clear-chat-images")?.addEventListener("click", clearChatImages);
  qs("#prompt-history-prev")?.addEventListener("click", () => navigateChatPromptHistory(-1));
  qs("#prompt-history-next")?.addEventListener("click", () => navigateChatPromptHistory(1));
  document.querySelectorAll("[data-chat-display-setting]").forEach((input) => {
    input.addEventListener("change", () => applyChatDisplaySetting(input));
  });
  qs("#chat-fast-toggle")?.addEventListener("change", (event) => {
    setChatFastRequested(event.currentTarget.checked);
  });
  document.querySelectorAll("[data-chat-thinking-setting]").forEach((input) => {
    input.addEventListener("change", () => markChatSettingOverrideSelected("thinking"));
  });
	  qs("#reload-chat-session")?.addEventListener("click", (event) => {
	    const sessionId = state.chatSessionId || state.preferences.lastChatSessionId || "";
	    if (!sessionId) return;
	    withButtonLoading(event.currentTarget, () => loadChatHistoryForSession(sessionId)).catch(showError);
	  });
	  qs("#compact-chat-session")?.addEventListener("click", (event) => {
	    compactChatSessionContext(state.chatSessionId, event.currentTarget).catch(showError);
	  });
  qs("#chat-prompt").addEventListener("input", (event) => {
    const prompt = event.currentTarget;
    noteChatPromptUserEdit(prompt.value || "");
    if (!stagedChatEdit()) {
      const sessionId = currentChatDraftSessionId();
      writeLocalChatPromptDraft(prompt.value || "", sessionId);
      if (sessionId) state.chatPromptDraftSessionId = sessionId;
    }
    autosizeChatPrompt();
    scheduleChatPromptDraftSave();
    ensureChatPromptHistoryScope();
    state.chatPromptHistoryIndex = (state.chatPromptHistory || []).length;
  });
  qs("#chat-prompt").addEventListener("focus", autosizeChatPrompt);
  qs("#chat-prompt").addEventListener("keydown", (event) => {
    if (handleChatSlashKeydown(event)) return;
    if (handleChatEditFromHereKeydown(event)) return;
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      qs("#chat-form")?.requestSubmit();
      return;
    }
    if ((event.key === "ArrowUp" || event.key === "ArrowDown") && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
      const input = event.currentTarget;
      const atStart = (input.selectionStart ?? 0) === 0 && (input.selectionEnd ?? 0) === 0;
      const atEnd = (input.selectionStart ?? 0) === input.value.length && (input.selectionEnd ?? 0) === input.value.length;
      if ((event.key === "ArrowUp" && atStart) || (event.key === "ArrowDown" && atEnd)) {
        event.preventDefault();
        navigateChatPromptHistory(event.key === "ArrowUp" ? -1 : 1);
      }
    }
  });
  qs("#clear-chat").addEventListener("click", () => {
    const prompt = qs("#chat-prompt");
    clearChatPromptInput();
    const sessionId = currentChatDraftSessionId();
    writeLocalChatPromptDraft("", sessionId);
    if (sessionId) clearRemoteChatPromptDraft(sessionId);
    updateChatComposerState();
    prompt.focus();
  });
  qs("#clear-shell").addEventListener("click", () => {
    clearShellOutput();
  });
  qs("#restart-shell").addEventListener("click", (event) => withButtonLoading(event.currentTarget, () => startShell({ force: true })).catch(showError));
  qs("#safe-shell").addEventListener("click", (event) => withButtonLoading(event.currentTarget, () => startShell({ force: true, safe: true })).catch(showError));
  const shellOutput = qs("#shell-output");
  shellOutput.addEventListener("keydown", handleShellOutputKey);
  shellOutput.addEventListener("mousedown", focusShellTerm);
  shellOutput.addEventListener("click", focusShellTerm);
  shellOutput.addEventListener("wheel", handleShellWheel, { passive: false });
  shellOutput.addEventListener("touchstart", beginShellTouchScroll, { passive: true });
  shellOutput.addEventListener("touchmove", handleShellTouchScroll, { passive: false });
  shellOutput.addEventListener("touchend", endShellTouchScroll, { passive: true });
  shellOutput.addEventListener("touchcancel", endShellTouchScroll, { passive: true });
  qs("#shell-cols").addEventListener("change", () => {
    saveTerminalSizePreference();
    applyTerminalSizePreference(true).catch(showError);
  });
  qs("#shell-rows").addEventListener("change", () => {
    saveTerminalSizePreference();
    applyTerminalSizePreference(true).catch(showError);
  });
  bindShellShortcuts();

  qs("#auth-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    const mode = qs("#auth-form").dataset.mode || "login";
    const username = mode === "otp" ? "otp" : qs("#auth-username").value.trim();
    const password = qs("#auth-password").value;
    const endpoint = mode === "setup" ? "/api/auth/register" : "/api/auth/login";

    try {
      const body = await api(endpoint, {
        method: "POST",
        body: JSON.stringify({ username, password }),
      });
      state.token = body.token || "";
      window.sessionStorage.setItem(TOKEN_STORAGE_KEY, state.token);
      safeLocalStorageRemove(TOKEN_STORAGE_KEY);
      qs("#auth-password").value = "";
      await bootstrapProtected();
      showToast(mode === "setup" ? "Account created" : "Signed in", "ok");
    } catch (error) {
      qs("#auth-message").textContent = error.message;
    }
  });

  qs("#auth-logout")?.addEventListener("click", async () => {
    try {
      await api("/api/auth/logout", { method: "POST" });
    } catch {
      // Token removal is enough for local logout.
    }
    state.token = "";
    clearChatInteractionState();
    window.sessionStorage.removeItem(TOKEN_STORAGE_KEY);
    safeLocalStorageRemove(TOKEN_STORAGE_KEY);
    showAuthPanel(authPanelMode());
    if (state.ws) state.ws.close();
    showToast("Signed out", "ok");
  });

  qs("#chat-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    const activeBatchTransport = state.chatSlashBatchTransport || null;
    const batchTransport = activeBatchTransport?.formSubmitPending ? activeBatchTransport : null;
    if (activeBatchTransport && !batchTransport) return;
    if (batchTransport) batchTransport.formSubmitPending = false;
    const followUpOption = state.chatFollowUpOption || null;
    state.chatFollowUpOption = null;
    const draftContent = batchTransport?.prompt || qs("#chat-prompt").value.trim();
    if (!batchTransport && await interceptChatSlashCommand(draftContent)) return;
    const recovery = state.chatRecoveryBySession[state.chatSessionId || ""];
    if (chatRecoveryBlocksNormalSend(recovery)) {
      renderChatRecoveryCard(state.chatSessionId);
      showToast("Compact & retry this chat before sending another message.", "danger");
      failChatSlashBatchTransport(new Error("Compact & retry this chat before sending another message."));
      return;
    }
    if (selectedChatIsStopping()) { failChatSlashBatchTransport(new Error("Wait for the current chat to stop before sending a command.")); return; }
    const selectedRun = selectedRunningChatSession();
    if (followUpOption && (!selectedRun || selectedRun.sessionId !== followUpOption.sessionId)) {
      showToast("This chat is no longer running. Send again to continue.", "danger");
      failChatSlashBatchTransport(new Error("This chat is no longer running. Send again to continue."));
      return;
    }
    if (selectedRun && !followUpOption) {
      openChatSendOptionsMenu();
      failChatSlashBatchTransport(new Error("Choose how to send the prompt before running the remaining commands."));
      return;
    }
    if (selectedRun && Object.values(state.chatQueuedPrompts || {}).some((entry) =>
      entry.sessionId === selectedRun.sessionId && ["sending", "uncertain"].includes(entry.status)
    )) {
      showToast("The last queue request is not confirmed yet. Wait for its status before retrying.", "danger");
      failChatSlashBatchTransport(new Error("The last queue request is not confirmed yet. Wait for its status before retrying."));
      return;
    }
    const projectPath = activeProjectPath();
    if (!projectPath) {
      showError(new Error("Select a project before sending chat."));
      failChatSlashBatchTransport(new Error("Select a project before sending chat."));
      return;
    }
    const cli = chatCliValue();
    if (!cli) {
      showError(new Error("Pick a CLI (Codex, Claude, or Gemini) before sending a prompt."));
      failChatSlashBatchTransport(new Error("Pick a CLI before sending a command prompt."));
      return;
    }
    const prompt = chatPromptWithImages(draftContent);
    if (!prompt) { failChatSlashBatchTransport(new Error("Enter a command prompt.")); return; }
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
      connectWs();
      showError(new Error("Chat connection is not ready. Reconnecting now."));
      failChatSlashBatchTransport(new Error("Chat connection is not ready. Reconnecting now."));
      return;
    }
    if (selectedRun) {
      if (followUpOption.action === "steer") {
        steerChatPrompt();
        return;
      }
      const session = findChatSession(selectedRun.sessionId);
      const requestedRuntime = chatRuntimeForSession(session, selectedRun.sessionId);
      if (chatSessionNeedsRouteChoice(session) && !requestedRuntime) {
        const error = new Error("Choose Native CLI or IO Gateway for this imported Claude session before queueing a prompt.");
        showError(error);
        failChatSlashBatchTransport(error);
        return;
      }
      const settingOverrides = chatRequestSettingOverrides(selectedRun.provider, {
        mode: chatModeValue(),
        thinking: chatThinkingValue(),
        fast: chatFastValue(),
      }, chatSettingOverrideIntentForSession(selectedRun.sessionId));
      const requestId = globalThis.crypto?.randomUUID?.() || `queue-${Date.now()}-${Math.random()}`;
      const queued = {
        type: "queue_session_prompt",
        request: {
          requestId,
          provider: selectedRun.provider,
          runtime: requestedRuntime || undefined,
          projectPath: session?.projectPath || projectPath,
          prompt,
          sessionId: selectedRun.sessionId,
          model: chatModelValue() || undefined,
          effort: chatEffortValue() || undefined,
          ...settingOverrides,
        },
      };
      state.chatQueueSubmitting = true;
      state.chatQueuedPrompts ||= {};
      state.chatQueuedPrompts[requestId] = { requestId, sessionId: selectedRun.sessionId, prompt, draft: draftContent, action: "queue", status: "sending" };
      renderChatQueueStatus();
      updateChatComposerState();
      try {
        state.ws.send(JSON.stringify(queued));
        if (batchTransport) Object.assign(batchTransport, { requestId, sessionId: selectedRun.sessionId, kind: "queue" });
        rememberChatPrompt(draftContent);
      } catch (error) {
        delete state.chatQueuedPrompts[requestId];
        state.chatQueueSubmitting = false;
        showError(error);
        failChatSlashBatchTransport(error);
        renderChatQueueStatus();
      }
      updateChatComposerState();
      return;
    }
    const activeSessionForSubmit = findChatSession(state.chatSessionId);
    if (chatSessionNeedsRouteChoice(activeSessionForSubmit)
      && !chatRuntimeForSession(activeSessionForSubmit, state.chatSessionId)) {
      showError(new Error("Choose Native CLI or IO Gateway for this imported Claude session before continuing."));
      failChatSlashBatchTransport(new Error("Choose a route for this imported Claude session before continuing."));
      return;
    }
    const stagedEdit = stagedChatEdit();
    let replacement = null;
    if (stagedEdit) {
      if (state.chatEditFromHere.submitting) return;
      state.chatEditFromHere.submitting = true;
      updateChatComposerState();
      try {
        replacement = await api(
          `/api/sessions/${encodeURIComponent(stagedEdit.sourceSessionId)}/fork`,
          {
            method: "POST",
            body: JSON.stringify({
              beforeMessageId: stagedEdit.beforeMessageId,
              requestId: stagedEdit.requestId,
              replace: true,
              draftContent,
            }),
          },
        );
      } catch (error) {
        state.chatEditFromHere.submitting = false;
        updateChatComposerState();
        showError(error);
        qs("#chat-prompt")?.focus();
        return;
      }
      const destination = replacement?.session;
      if (!destination?.id) {
        state.chatEditFromHere.submitting = false;
        updateChatComposerState();
        showError(new Error("The server did not return the replacement chat session."));
        return;
      }
      state.sessions = (state.sessions || [])
        .filter((session) => session?.id !== destination.id)
        .concat(destination);
      mergeSessionIntoProjects(destination);
      transferPinnedChatSession(stagedEdit.sourceSessionId, destination);
      if (replacement.sourceHidden === true) {
        hideChatSessionFromLists(stagedEdit.sourceSessionId);
      }
      state.chatSessionId = destination.id;
      state.pendingChatSessionId = "";
      renderChatQueueStatus();
      state.chatEditFromHere.staged = null;
      state.chatEditFromHere.submitting = false;
      chatHistoryWindow = {
        sessionId: destination.id,
        offset: 0,
        totalCount: stagedEdit.prefixMessages.length,
        messages: stagedEdit.prefixMessages.map((message, index) => ({
          ...message,
          id: `local-fork-prefix-${index}`,
        })),
      };
      resetChatOutputDom();
      replayChatMessages(chatHistoryWindow.messages);
      renderProjects();
      renderSidebarProjects();
      renderSidebarSessions();
    }
    clearChatProcessing();
    chatStream = { role: null, node: null, text: null, buffer: "" };
    state.chatBuffer = "";
    // Capture per-session overrides so refresh reopens the same setup.
    const model = chatModelValue();
    const effort = chatEffortValue();
    const mode = chatModeValue();
    const thinking = chatThinkingValue();
    const fast = chatFastValue();
    state.preferences.chatCli = cli;
    state.preferences.chatModel = model;
    state.preferences.chatEffort = effort;
    state.preferences.chatMode = mode;
    state.preferences.chatThinking = thinking;
    state.preferences.chatFast = fast;
    savePreferences();

    const startedAt = new Date().toISOString();
    let sessionId = replacement?.session?.id || chatSessionIdForSubmit();
    if (!sessionId) {
      sessionId = `local-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
      state.chatSessionId = sessionId;
      state.pendingChatSessionId = sessionId;
      renderChatQueueStatus();
    }
    const settingIntent = chatSettingOverrideIntentForSession(sessionId);
    const settingOverrides = chatRequestSettingOverrides(cli, { mode, thinking, fast }, settingIntent);
    ensureChatPromptHistoryScope(sessionId);
    rememberChatPrompt(draftContent);
    if (sessionId) {
      saveSessionOverrides(sessionId, {
        cli, model, effort, mode, thinking, fast,
        modeOverrideSelected: settingIntent.mode === true,
        thinkingOverrideSelected: settingIntent.thinking === true,
        sentAt: startedAt,
      });
      rememberSidebarSessionStatus({ sessionId, provider: cli, status: "starting" });
    }
    const message = {
      type: "start_session",
      requestId: globalThis.crypto?.randomUUID?.() || `request-${Date.now()}-${Math.random()}`,
      runtime: chatRuntimeForSession(findChatSession(sessionId), sessionId) || undefined,
      provider: cli,
      projectPath,
      prompt,
      model,
      effort,
      ...settingOverrides,
    };
    if (sessionId) message.sessionId = sessionId;
    state.chatSetupAttempt = { sessionId, requestId: message.requestId, draft: draftContent, projectPath, handled: false };
    // Finish clearing the old draft before sending: a late DELETE must not
    // erase the retry draft saved by a quick server rejection.
    try {
      if (sessionId) await clearRemoteChatPromptDraft(sessionId);
      if (batchTransport) {
        const batchContext = chatSlashContext();
        const currentSession = findChatSession(sessionId);
        const stale = state.chatSlashBatchTransport !== batchTransport ||
          state.chatSessionId !== sessionId ||
          qs("#chat-prompt").value.trim() !== batchTransport.draft ||
          batchContext.provider !== batchTransport.context.provider ||
          batchContext.projectPath !== batchTransport.context.projectPath ||
          batchContext.model !== batchTransport.context.model ||
          Boolean(currentSession?.active);
        if (stale) {
          if (state.chatSetupAttempt?.requestId === message.requestId) state.chatSetupAttempt = null;
          if (state.pendingChatSessionId === sessionId) state.pendingChatSessionId = "";
          rememberSidebarSessionStatus({
            sessionId,
            provider: cli,
            status: currentSession?.active ? "running" : currentSession?.status || "completed",
          }, { render: false });
          if (state.chatSlashBatchTransport === batchTransport) {
            failChatSlashBatchTransport(new Error("The chat context or command draft changed before it was sent."));
          }
          renderChatQueueStatus();
          return;
        }
      }
      state.ws.send(JSON.stringify(message));
      if (batchTransport) Object.assign(batchTransport, { requestId: message.requestId, sessionId, kind: "start" });
    } catch (error) {
      if (replacement?.session?.id) {
        setChatPromptValue(draftContent);
        noteChatPromptUserEdit(draftContent);
        writeLocalChatPromptDraft(draftContent, replacement.session.id);
        rememberSidebarSessionStatus({ sessionId: replacement.session.id, provider: cli, status: "completed" });
      }
      showError(error);
      failChatSlashBatchTransport(error);
      return;
    }
    renderChatProviderPicker();
    if (sessionId) {
      state.chatSessionId = sessionId;
      renderChatQueueStatus();
      state.preferences.lastChatSessionId = sessionId;
      savePreferences();
      if (!batchTransport) writeLocalChatPromptDraft("", sessionId);

    }
    state.pendingChatSessionId = "";
    if (!batchTransport) clearChatPromptInput();
    clearChatImages();
    updateChatComposerState();

    // Show the user prompt in the chat with right-aligned styling, plus the
    // current overrides footer so the data below the prompt is visible.
    const optimisticMessageId = `local-user-${message.requestId}`;
    state.chatSetupAttempt.optimisticMessageId = optimisticMessageId;
    noteChatSessionEvent(sessionId);
    const optimisticMeta = {
      id: optimisticMessageId, cli, model, effort, ...settingOverrides, sentAt: startedAt,
    };
    appendUserPromptToChat(prompt, optimisticMeta);
    const currentMessages = chatHistoryWindow.sessionId === sessionId ? chatHistoryWindow.messages : [];
    const nextMessages = currentMessages.concat({
      id: optimisticMessageId,
      role: "user",
      content: prompt,
      timestamp: startedAt,
      metadata: { cli, model, effort, ...settingOverrides, sentAt: startedAt },
    });
    chatHistoryWindow = {
      sessionId,
      persistedTotalCount: chatHistoryWindow.sessionId === sessionId
        ? (chatHistoryWindow.persistedTotalCount ?? chatHistoryWindow.totalCount) : 0,
      offset: chatHistoryWindow.sessionId === sessionId ? chatHistoryWindow.offset : 0,
      totalCount: Math.max(
        chatHistoryWindow.sessionId === sessionId ? chatHistoryWindow.totalCount + 1 : nextMessages.length,
        nextMessages.length,
      ),
      messages: nextMessages,
    };
    persistActiveChatSelection(sessionId, projectPath);
    rememberCurrentChatSession({
      sessionId,
      projectPath,
      messages: nextMessages,
      live: true,
      status: "running",
    });
    ensureChatProcessing({
      provider: cli,
      sessionId: sessionId || state.chatSessionId,
    });
    updateChatComposerState();
  });
  qs("#chat-stop")?.addEventListener("click", () => requestAbortSelectedChatSession());
  qs("#chat-send-options")?.addEventListener("click", (event) => {
    const option = event.target.closest("[data-chat-send-option]");
    if (option) selectChatSendOption(option.dataset.chatSendOption);
  });
  qs("#chat-send-options")?.addEventListener("keydown", (event) => {
    const options = [...qs("#chat-send-options").querySelectorAll('[data-chat-send-option]:not([hidden])')];
    const index = options.indexOf(document.activeElement);
    if (event.key === "Escape") {
      event.preventDefault();
      closeChatSendOptionsMenu(true);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const direction = event.key === "ArrowDown" ? 1 : -1;
      options[(index + direction + options.length) % options.length]?.focus({ preventScroll: true });
    }
  });
  // Chat-controls row: persist model/mode/effort changes immediately.
  qs("#chat-model")?.addEventListener("change", () => {
    state.preferences.chatModel = chatModelValue();
    savePreferences();
    // If a session is currently active, persist the override against it.
    const sid = state.chatSessionId || state.pendingChatSessionId || state.preferences.lastChatSessionId;
    if (sid) saveSessionOverrides(sid, { model: state.preferences.chatModel, cli: chatCliValue() });
  });
  qs("#chat-mode")?.addEventListener("change", () => {
    state.preferences.chatMode = chatModeValue();
    markChatSettingOverrideSelected("mode");
    savePreferences();
    const sid = state.chatSessionId || state.pendingChatSessionId || state.preferences.lastChatSessionId;
    if (sid) saveSessionOverrides(sid, { mode: state.preferences.chatMode, modeOverrideSelected: true });
  });
  qs("#chat-effort")?.addEventListener("change", () => {
    state.preferences.chatEffort = chatEffortValue();
    savePreferences();
    const sid = state.chatSessionId || state.pendingChatSessionId || state.preferences.lastChatSessionId;
    if (sid) saveSessionOverrides(sid, { effort: state.preferences.chatEffort });
  });
  qs("#stop-shell").addEventListener("click", (event) => withButtonLoading(event.currentTarget, stopShell).catch(showError).finally(() => updateShellStatus()));
  qs("#refresh-processes").addEventListener("click", (event) => {
    state.shellProcessListOpen = !state.shellProcessListOpen;
    withButtonLoading(event.currentTarget, loadProcesses).catch(showError);
  });
}
