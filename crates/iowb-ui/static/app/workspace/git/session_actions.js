async function searchSessions(event) {
  event.preventDefault();
  const q = qs("#session-search").value.trim();
  if (q.length < 2) return;
  const body = await api(`/api/search/conversations?q=${encodeURIComponent(q)}&limit=25`);
  renderSearchResults(body);
}

async function loadSessionMessages() {
  const sessionId = selectedSessionId();
  if (!sessionId) return;
  const body = await api(`/api/sessions/${encodeURIComponent(sessionId)}/messages`);
  resetVirtualList("sessionMessages");
  renderSessionMessages(body);
}

async function loadSessionModel() {
  const sessionId = selectedSessionId();
  if (!sessionId) return;
  const provider = qs("#session-provider").value;
  const body = await api(`/api/sessions/${encodeURIComponent(sessionId)}/model?provider=${encodeURIComponent(provider)}`);
  qs("#session-model-input").value = body.model || "";
  renderJson("#sessions-output", body);
}

async function updateSessionModel() {
  const sessionId = selectedSessionId();
  const model = qs("#session-model-input").value.trim();
  if (!sessionId || !model) return;
  const body = await api(`/api/sessions/${encodeURIComponent(sessionId)}/model`, {
    method: "PUT",
    body: JSON.stringify({
      provider: qs("#session-provider").value,
      model,
    }),
  });
  renderJson("#sessions-output", body);
  await loadProjects().catch(() => {});
}

const PROJECT_SESSIONS_PAGE_SIZE = 50;

async function loadProjectSessions() {
  const project = activeProjectKey();
  if (!project) return;
  const loaded = [];
  const seen = new Set();
  let offset = 0;
  for (;;) {
    const body = await api(
      `/api/projects/${encodeURIComponent(project)}/sessions?limit=${PROJECT_SESSIONS_PAGE_SIZE}&offset=${offset}`,
    );
    // Older servers ignore limit/offset and send every session as one array.
    const page = Array.isArray(body) ? body : body.sessions || [];
    for (const session of page) {
      // New activity can reorder sessions between pages, so skip repeats.
      const key = `${session.provider}\n${session.id}`;
      if (!seen.has(key)) {
        seen.add(key);
        loaded.push(session);
      }
    }
    offset += page.length;
    if (Array.isArray(body) || !body.hasMore || !page.length) break;
  }
  state.sessions = loaded;
  renderSessions();
  renderJson("#sessions-output", { project, sessions: state.sessions });
}

async function loadSessionTokenUsage() {
  const project = activeProjectKey();
  const sessionId = selectedSessionId();
  if (!project || !sessionId) return;
  const provider = qs("#session-provider").value;
  const body = await api(`/api/projects/${encodeURIComponent(project)}/sessions/${encodeURIComponent(sessionId)}/token-usage?provider=${encodeURIComponent(provider)}`);
  renderJson("#sessions-output", body);
}

async function renameSelectedSession() {
  const sessionId = selectedSessionId();
  const summary = qs("#session-search").value.trim();
  if (!sessionId || !summary) return;
  const body = await api(`/api/sessions/${encodeURIComponent(sessionId)}/rename`, {
    method: "PUT",
    body: JSON.stringify({
      provider: qs("#session-provider").value,
      summary,
    }),
  });
  renderJson("#sessions-output", body);
}

async function generateGitMessage() {
  const project = activeProjectKey();
  const files = selectedGitFiles();
  if (!project || !files.length) return;
  const body = await api("/api/git/generate-commit-message", {
    method: "POST",
    body: JSON.stringify(gitBody({ files })),
  });
  const message = body.message || "";
  if (qs("#git-message")) qs("#git-message").value = message;
  state.gitCommitMessage = message;
  renderGeneratedGitMessage(message);
}

async function initializeGitRepository() {
  const project = activeProjectKey();
  if (!project) return;
  const selected = selectedGitRepository();
  const hasExistingRepositories = (state.gitWorkspace?.repositories || []).length > 0;
  const initializingWorkspace = !selected;
  const question = initializingWorkspace
    ? "Create a new root Git repository for this workspace? Existing child repositories will remain independent."
    : selected.initialized
      ? "This repository is already initialized. Continue?"
      : `Initialize the ${selected.name || selected.relativePath} repository?`;
  if (!window.confirm(question)) return;
  const body = await api("/api/git/init", {
    method: "POST",
    body: JSON.stringify(gitBody({ allowWorkspaceInit: initializingWorkspace && hasExistingRepositories })),
  });
  renderGitOperation(body);
  await loadGitStatus({ force: true }).catch(() => {});
}

async function createGitInitialCommit() {
  const project = activeProjectKey();
  const selected = selectedGitRepository();
  if (!project || !selected?.initialized) return;
  if (!window.confirm(`Create the initial commit in ${selected.name || selected.relativePath}?`)) return;
  const body = await api("/api/git/initial-commit", {
    method: "POST",
    body: JSON.stringify(gitBody()),
  });
  renderGitOperation(body);
  await loadGitStatus({ force: true }).catch(() => {});
}

async function commitGitSelection() {
  const project = activeProjectKey();
  const files = selectedGitFiles();
  const message = String(qs("#git-message")?.value || state.gitCommitMessage || "").trim();
  if (!project || !files.length || !message) return false;
  const expectedIndexTree = String(state.gitStatus?.indexTree || "").trim();
  const expectedHead = String(state.gitStatus?.head || "").trim();
  const expectedTargetRef = String(state.gitStatus?.targetRef || "").trim();
  if (!expectedIndexTree || !expectedHead || !expectedTargetRef) {
    showToast("Refresh Git status before committing.", "warn");
    return false;
  }
  const body = await api("/api/git/commit", {
    method: "POST",
    body: JSON.stringify(gitBody({
      files,
      message,
      expectedIndexTree,
      expectedHead,
      expectedTargetRef,
    })),
  });
  renderGitOperation(body);
  try {
    await loadGitStatus();
  } catch {
    showToast("Commit created, but the Git status could not be refreshed.", "warn");
  }
  return true;
}

function gitWorkflowTargetSnapshot() {
  const expectedHead = String(state.gitStatus?.head || "").trim();
  const expectedTargetRef = String(state.gitStatus?.targetRef || "").trim();
  if (!expectedHead || !expectedTargetRef) {
    throw new Error("Refresh Git status before rewriting local history.");
  }
  return { expectedHead, expectedTargetRef };
}

async function gitOperation(path) {
  const project = activeProjectKey();
  if (!project) return;
  // Undo is a soft history rewrite. Bind the click to both dimensions of the
  // displayed checkout so an equal-OID branch switch cannot reset another
  // branch while the confirmation is still visible.
  const snapshot = path === "/api/git/revert-local-commit"
    ? gitWorkflowTargetSnapshot()
    : {};
  const body = await api(path, {
    method: "POST",
    body: JSON.stringify(gitBody(snapshot)),
  });
  renderGitOperation(body);
  await loadGitStatus().catch(() => {});
}

async function gitRead(path, renderer = renderJson) {
  const project = activeProjectKey();
  if (!project) return;
  const repository = selectedGitRepositoryId();
  const view = state.gitActiveView;
  gitOutputController?.abort();
  gitOutputController = new AbortController();
  const signal = gitOutputController.signal;
  const requestId = ++gitOutputRequestId;
  const isCurrent = () => requestId === gitOutputRequestId && project === activeProjectKey() && repository === selectedGitRepositoryId() && view === state.gitActiveView;
  let body;
  try {
    body = await gitReadApi(gitQuery(path), signal);
  } catch (error) {
    if (!isCurrent()) return;
    const target = qs("#git-output");
    target.className = "output-panel result-list";
    const message = `${error.message || String(error)} Select this tab to retry.`;
    target.innerHTML = `<p class="empty">${escapeHtml(message)}</p>`;
    throw new Error(message);
  }
  if (!isCurrent()) return;
  renderer("#git-output", body);
}

async function gitDiffSelected() {
  const project = activeProjectKey();
  const file = selectedGitFiles()[0];
  if (!project || !file) return;
  await gitDiffForFile(file);
}

async function gitDiffForFile(file, staged) {
  const project = activeProjectKey();
  if (!project || !file) return;
  const repository = selectedGitRepositoryId();
  const view = state.gitActiveView;
  gitOutputController?.abort();
  gitOutputController = new AbortController();
  const signal = gitOutputController.signal;
  const requestId = ++gitOutputRequestId;
  const isCurrent = () => requestId === gitOutputRequestId && project === activeProjectKey() && repository === selectedGitRepositoryId() && view === state.gitActiveView;
  state.currentGitDiffFile = file;
  state.currentGitDiffStaged = staged === undefined ? null : staged;
  renderGitFiles();
  const target = qs("#git-output");
  target.className = "output-panel result-list";
  target.innerHTML = '<p class="empty">Loading diff…</p>';
  let body;
  try {
    body = await gitReadApi(gitQuery("/api/git/diff", { file, staged }), signal);
  } catch (error) {
    if (!isCurrent()) return;
    const message = `${error.message || String(error)} Select the file to retry.`;
    target.innerHTML = `<p class="empty">${escapeHtml(message)}</p>`;
    throw new Error(message);
  }
  if (!isCurrent()) return;
  renderGitDiff(file, body);
}

async function gitFileDiffSelected() {
  const project = activeProjectKey();
  const file = selectedGitFiles()[0];
  if (!project || !file) return;
  await gitFileReviewForFile(file);
}

async function gitFileReviewForFile(file) {
  const project = activeProjectKey();
  if (!project || !file) return;
  const body = await api(gitQuery("/api/git/file-with-diff", { file }));
  renderGitFileReview(file, body);
}
