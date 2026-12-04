let gitStatusRequestId = 0;
let gitOutputRequestId = 0;
let gitStatusController = null;
let gitOutputController = null;

async function gitReadApi(path, signal) {
  const controller = new AbortController();
  const cancel = () => controller.abort();
  if (signal?.aborted) controller.abort();
  else signal?.addEventListener("abort", cancel, { once: true });
  const timer = window.setTimeout(() => controller.abort(), 15000);
  try {
    return await api(path, { signal: controller.signal });
  } catch (error) {
    if (error.name === "AbortError") throw new Error("Git request timed out. Please try again.");
    throw error;
  } finally {
    window.clearTimeout(timer);
    signal?.removeEventListener("abort", cancel);
  }
}

async function loadGitWorkspace(options = {}) {
  const project = activeProjectKey();
  const isCurrent = options.isCurrent || (() => activeProjectKey() === project);
  if (!project) return null;
  if (!options.force && state.gitWorkspace && state.gitWorkspaceProject === project) {
    renderGitRepositorySelector(state.gitWorkspace);
    return state.gitWorkspace;
  }
  try {
    const body = await gitReadApi(`/api/git/workspace?project=${encodeURIComponent(project)}`, options.signal);
    if (!isCurrent()) return null;
    state.gitWorkspace = body;
    state.gitWorkspaceProject = project;
  } catch (error) {
    if (!isCurrent()) return null;
    // Older servers predate the workspace catalog. Keep their single-root
    // behavior working while still using repository IDs with new servers.
    if (error.status !== 404) throw error;
    state.gitWorkspace = {
      projectPath: project,
      hasRootRepository: true,
      defaultRepositoryId: "root",
      repositories: [{
        id: "root",
        name: project.split(/[\\/]/).filter(Boolean).at(-1) || "Repository",
        path: project,
        relativePath: ".",
        kind: "root",
        initialized: true,
        isDefault: true,
        branch: null,
      }],
    };
    state.gitWorkspaceProject = project;
  }
  const workspace = state.gitWorkspace;
  const current = state.gitSelectedRepositoryId;
  const available = workspace.repositories || [];
  const preferred = available.some((repository) => repository.id === current)
    ? current
    : workspace.defaultRepositoryId || (available.length === 1 ? available[0].id : "");
  state.gitSelectedRepositoryId = preferred;
  renderGitRepositorySelector(workspace);
  return workspace;
}

function renderGitRepositorySelector(workspace = state.gitWorkspace) {
  const selector = qs("#git-repository");
  const message = qs("#git-workspace-message");
  const messageText = message?.querySelector(".git-workspace-message-text");
  if (!selector) return;
  const repositories = workspace?.repositories || [];
  selector.innerHTML = repositories.length
    ? repositories.map((repository) => {
      const label = [repository.relativePath || repository.name, repository.kind ? `[${repository.kind}]` : "", repository.branch || ""]
        .filter(Boolean).join(" · ");
      return `<option value="${escapeHtml(repository.id)}" ${repository.id === selectedGitRepositoryId() ? "selected" : ""}>${escapeHtml(label)}${repository.initialized ? "" : " (uninitialized · initialize)"}</option>`;
    }).join("")
    : '<option value="">No Git repositories found</option>';
  selector.disabled = !repositories.length;
  if (message) {
    const setMessage = (text) => {
      if (messageText) messageText.textContent = text;
      else message.textContent = text;
    };
    if (!repositories.length) {
      setMessage("This project is a workspace with no Git repositories. Use Init only after confirming a new root repository.");
    } else if (!workspace.hasRootRepository && repositories.filter((repository) => repository.initialized).length > 1) {
      setMessage("Git workspace · no main repository · choose a repository before running Git operations.");
    } else if (!selectedGitRepositoryId()) {
      setMessage("Choose an initialized Git repository to continue.");
    } else {
      const selected = repositories.find((repository) => repository.id === selectedGitRepositoryId());
      setMessage(selected
        ? `${selected.name} · ${selected.kind || "repository"} · all Git operations stay inside this worktree`
        : "Git operations are scoped to the selected worktree.");
    }
  }
}

async function loadGitStatus(options = {}) {
  const project = activeProjectKey();
  if (!project) return;
  gitStatusController?.abort();
  gitStatusController = new AbortController();
  const signal = gitStatusController.signal;
  gitOutputController?.abort();
  const requestId = ++gitStatusRequestId;
  gitOutputRequestId += 1;
  const isCurrent = () => requestId === gitStatusRequestId && activeProjectKey() === project;
  qs("#git-view").dataset.gitEmpty = "false";
  if (state.gitWorkspaceProject !== project) {
    state.gitStatus = null;
    state.gitBranches = null;
    state.gitRemoteStatus = null;
    state.gitSelectedFiles = new Set();
    state.currentGitDiffFile = null;
    state.currentGitDiffStaged = null;
    renderGitBranchSelector(null, null);
    renderGitSummary(null);
  }
  qs("#git-files").innerHTML = '<p class="empty">Loading source control.</p>';
  const output = qs("#git-output");
  output.className = "output-panel result-list";
  output.innerHTML = '<p class="empty">Loading source control.</p>';
  try {
    await loadGitWorkspace({ ...options, isCurrent, signal });
  } catch (error) {
    if (!isCurrent()) return;
    state.gitStatus = null;
    state.gitRemoteStatus = null;
    state.gitBranches = null;
    state.gitSelectedFiles = new Set();
    renderGitRepositorySelector(null);
    renderGitBranchSelector(null, null);
    renderGitSummary(null);
    qs("#git-files").innerHTML = "";
    setOutput("#git-output", error.message || String(error), "error-output");
    return;
  }
  if (!isCurrent()) return;
  const repositories = state.gitWorkspace?.repositories || [];
  if (!repositories.length) {
    state.gitStatus = null;
    state.gitRemoteStatus = null;
    state.gitBranches = null;
    state.gitSelectedFiles = new Set();
    qs("#git-view").dataset.gitEmpty = "true";
    return;
  }
  if (!selectedGitRepositoryId() || selectedGitRepository()?.initialized === false) {
    state.gitStatus = null;
    state.gitRemoteStatus = null;
    state.gitBranches = null;
    state.gitSelectedFiles = new Set();
    renderGitBranchSelector(null, null);
    renderGitSummary(null);
    qs("#git-files").innerHTML = selectedGitRepository()?.initialized === false
      ? '<p class="empty">This repository is an uninitialized submodule. Use Init to check it out before viewing status.</p>'
      : '<p class="empty">Select an initialized repository to view its status.</p>';
    qs("#git-output").innerHTML = "";
    return;
  }
  qs("#git-files").innerHTML = '<p class="empty">Loading source control.</p>';
  qs("#git-output").innerHTML = "";
  state.gitBranches = null;
  state.gitRemoteStatus = null;
  const repository = selectedGitRepositoryId();
  const isCurrentRepository = () => isCurrent() && selectedGitRepositoryId() === repository;
  let body;
  try {
    const remote = gitReadApi(gitQuery("/api/git/remote-status"), signal).catch(() => null);
    const branches = gitReadApi(gitQuery("/api/git/branches"), signal).catch(() => null);
    remote.then((result) => {
      if (!isCurrentRepository()) return;
      state.gitRemoteStatus = result;
      renderGitSummary(state.gitStatus);
    });
    branches.then((result) => {
      if (!isCurrentRepository()) return;
      state.gitBranches = result;
      renderGitBranchSelector(state.gitStatus, result);
    });
    body = await gitReadApi(gitQuery("/api/git/status"), signal);
    if (!isCurrentRepository()) return;
  } catch (error) {
    if (!isCurrentRepository()) return;
    state.gitStatus = null;
    state.gitRemoteStatus = null;
    state.gitBranches = null;
    state.gitSelectedFiles = new Set();
    renderGitBranchSelector(null, null);
    renderGitSummary(null);
    qs("#git-files").innerHTML = "";
    setOutput("#git-output", error.message || String(error), "error-output");
    return;
  }
  state.gitStatus = body;
  const nextFiles = gitFilesFromStatus(body);
  const available = new Set(nextFiles.map((file) => file.path));
  state.gitSelectedFiles = new Set([...state.gitSelectedFiles].filter((path) => available.has(path)));
  if (body.branch && !qs("#git-branch").value.trim()) {
    qs("#git-branch").value = body.branch;
  }
  renderGitBranchSelector(body, state.gitBranches);
  renderGitSummary(body);
  renderGitFiles();
  if (state.gitActiveView === "changes") {
    const previewFile = state.currentGitDiffFile && available.has(state.currentGitDiffFile)
      ? state.currentGitDiffFile
      : nextFiles[0]?.path;
    if (previewFile) {
      const previewStatus = nextFiles.find((file) => file.path === previewFile);
      const hasStagedPreview = isStagedGitFile(previewStatus);
      const hasUnstagedPreview = isUnstagedGitFile(previewStatus);
      const currentPreviewSideAvailable = state.currentGitDiffFile === previewFile
        && state.currentGitDiffStaged !== null
        && (state.currentGitDiffStaged ? hasStagedPreview : hasUnstagedPreview);
      const previewStaged = currentPreviewSideAvailable
        ? state.currentGitDiffStaged
        : hasStagedPreview;
      await gitDiffForFile(previewFile, previewStaged);
    } else {
      renderGitStatus(body);
    }
  } else {
    setGitActiveView(state.gitActiveView, { load: true });
  }
}

function setGitBranchSelection(value) {
  const next = String(value || "").trim();
  const control = qs("#git-branch");
  if (!control) return;
  if (control.tagName === "SELECT") {
    if (next && !Array.from(control.options).some((option) => option.value === next)) {
      const option = document.createElement("option");
      option.value = next;
      option.textContent = /^[0-9a-f]{7,}$/i.test(next)
        ? `Revision ${next.slice(0, 12)}`
        : next;
      option.dataset.temporary = "true";
      control.append(option);
    }
    control.value = next;
  } else {
    control.value = next;
  }
}

function ensureGitBranchControl(selectable) {
  const current = qs("#git-branch");
  if (!current) return null;
  const expectedTag = selectable ? "SELECT" : "INPUT";
  if (current.tagName !== expectedTag) {
    const replacement = document.createElement(selectable ? "select" : "input");
    replacement.id = "git-branch";
    replacement.name = "branch";
    replacement.setAttribute("aria-label", "Branch");
    replacement.className = current.className;
    current.replaceWith(replacement);
  }
  return qs("#git-branch");
}

function renderGitBranchSelector(status = state.gitStatus, branches = state.gitBranches) {
  const repository = selectedGitRepository();
  const currentBranch = String(status?.branch || repository?.branch || "").trim();
  const localBranches = Array.isArray(branches?.localBranches)
    ? [...new Set(branches.localBranches
      .map((branch) => String(branch).replace(/^\*\s*/, "").trim())
      .filter(Boolean))]
    : [];
  const canSelect = Boolean(branches && localBranches.length);

  if (canSelect) {
    const control = ensureGitBranchControl(true);
    if (!control) return;
    const options = [...new Set([...localBranches, currentBranch].filter(Boolean))];
    control.innerHTML = options
      .map((branch) => `<option value="${escapeHtml(branch)}">${escapeHtml(branch)}</option>`)
      .join("");
    control.value = currentBranch && options.includes(currentBranch)
      ? currentBranch
      : options[0] || "";
    control.disabled = options.length === 0;
    control.title = "Select a local branch";
    return;
  }

  const control = ensureGitBranchControl(false);
  if (!control) return;
  control.value = currentBranch;
  control.readOnly = true;
  control.disabled = false;
  control.placeholder = currentBranch
    ? "Current branch"
    : branches
      ? "No local branch available"
      : "Branch unavailable";
  control.title = currentBranch
    ? "Current branch; load branch data to select another branch"
    : "No selectable branch is available";
}

function renderGitSummary(status = state.gitStatus) {
  const target = qs(".git-workspace-summary");
  const files = gitFilesFromStatus(status);
  const staged = files.filter(isStagedGitFile);
  const unstaged = files.filter(isUnstagedGitFile);
  const remote = state.gitRemoteStatus;
  const remoteLabel = remote
    ? remote.hasUpstream
      ? `↑${remote.ahead ?? 0} ↓${remote.behind ?? 0}`
      : remote.hasRemote ? "no upstream" : "no remote"
    : "remote unavailable";
  const count = files.length;
  const countTarget = qs("#git-change-count");
  if (countTarget) countTarget.textContent = String(count);
  if (target) {
    target.innerHTML = [
      ["Branch", status?.branch || "detached"],
      ["Changed", count],
      ["Staged", staged.length],
      ["Unstaged", unstaged.length],
      ["Remote", remoteLabel],
    ].map(([label, value]) => `<div class="metric"><span>${escapeHtml(label)}</span><strong>${escapeHtml(value)}</strong></div>`).join("");
  }
}

function setGitActiveView(view, options = {}) {
  gitOutputController?.abort();
  gitOutputRequestId += 1;
  const nextView = ["changes", "history", "branches", "stash", "tags"].includes(view) ? view : "changes";
  state.gitActiveView = nextView;
  const panel = qs("#git-view");
  if (panel) panel.dataset.gitView = nextView;
  document.querySelectorAll("[data-git-view-tab]").forEach((button) => {
    const active = button.dataset.gitViewTab === nextView;
    button.classList.toggle("active", active);
    button.setAttribute("aria-selected", active ? "true" : "false");
  });
  if (nextView === "changes") {
    renderGitFiles();
    if (state.gitStatus) renderGitStatus(state.gitStatus);
    return;
  }
  if (options.load === false) return;
  const output = qs("#git-output");
  output.className = "output-panel result-list";
  output.innerHTML = '<p class="empty">Loading Git data…</p>';
  if (nextView === "history") {
    gitRead("/api/git/commits?limit=25", renderGitCommits).catch(showError);
  } else if (nextView === "branches") {
    gitRead("/api/git/branches", renderGitBranches).catch(showError);
  } else if (nextView === "stash") {
    gitRead("/api/git/stashes", renderGitStashes).catch(showError);
  } else if (nextView === "tags") {
    gitRead("/api/git/tags", renderGitTags).catch(showError);
  }
}

function gitFilesFromStatus(status = state.gitStatus) {
  if (!status) return [];
  if (Array.isArray(status.files) && status.files.length) {
    return status.files
      .map((file) => normalizeGitFile(file))
      .filter(Boolean);
  }
  const groups = [
    ["modified", "M"],
    ["conflicted", "UU"],
    ["added", "A"],
    ["deleted", "D"],
    ["untracked", "U"],
  ];
  return groups.flatMap(([key, code]) => (status[key] || [])
    .map((file) => normalizeGitFile(file, code))
    .filter(Boolean));
}

function normalizeGitFile(file, fallbackStatus = "M") {
  if (typeof file === "string") return { path: normalizedGitRelativePath(file), status: fallbackStatus };
  if (!file || !file.path) return null;
  return {
    ...file,
    path: normalizedGitRelativePath(file.path),
    status: String(file.status ?? fallbackStatus).padEnd(2, " ").slice(0, 2),
  };
}

function gitPorcelainStatus(status = "") {
  return String(status).padEnd(2, " ").slice(0, 2);
}

function gitSideStatus(fileOrStatus, staged = null) {
  const status = gitPorcelainStatus(typeof fileOrStatus === "object" ? fileOrStatus.status : fileOrStatus);
  if (staged === null) return status.trim() || status;
  if (status === "??") return staged ? "" : "?";
  const code = status[staged ? 0 : 1];
  return code && code !== " " && code !== "." ? code : "";
}

function isStagedGitFile(file) {
  const status = gitPorcelainStatus(file?.status);
  return status !== "??" && status[0] !== " " && status[0] !== ".";
}

function isUnstagedGitFile(file) {
  const status = gitPorcelainStatus(file?.status);
  return status === "??" || (status[1] !== " " && status[1] !== ".");
}

function gitLineCount(file, staged, kind) {
  const key = staged ? `staged${kind}` : `unstaged${kind}`;
  return Number(file?.[key]) || 0;
}

function gitStatusLabel(status, staged = null) {
  const code = staged === null ? String(status || "") : gitSideStatus(status, staged);
  if (isGitConflictStatus(status)) return "Conflicted";
  if (code === "M") return "Modified";
  if (code === "A") return "Added";
  if (code === "D") return "Deleted";
  if (code === "R") return "Renamed";
  if (code === "C") return "Copied";
  if (code === "U" || code === "?") return "Untracked";
  return code || "Changed";
}

function gitStatusClass(status, staged = null) {
  if (isGitConflictStatus(status)) return "status-conflict";
  const code = staged === null ? String(status || "") : gitSideStatus(status, staged);
  if (code.includes("A")) return "status-a";
  if (code.includes("D")) return "status-d";
  if (code === "U" || code === "?") return "status-u";
  return "status-m";
}

function normalizedGitRelativePath(path) {
  return String(path || "").replaceAll("\\", "/").replace(/^\.\//, "").replace(/^\//, "");
}

function gitSubmoduleForFile(file) {
  const path = normalizedGitRelativePath(file?.path);
  return (state.gitWorkspace?.repositories || []).find((repository) => {
    const kind = String(repository.kind || "").toLowerCase();
    return (kind === "submodule" || kind === "uninitialized")
      && normalizedGitRelativePath(repository.relativePath) === path;
  }) || null;
}

function isGitSubmoduleFile(file) {
  return Boolean(file?.submoduleState || gitSubmoduleForFile(file));
}

function canStageGitFile(file) {
  return gitSubmoduleForFile(file)?.initialized !== false;
}

function canDiscardGitFile(file) {
  return !isGitSubmoduleFile(file);
}

function createGitFolderNode(name = "", path = "") {
  return { name, path, folders: [], files: [] };
}

function buildGitFileTree(files) {
  const root = createGitFolderNode();
  const folderMap = new Map([["", root]]);
  files.forEach((file) => {
    const parts = String(file.path || "").split("/").filter(Boolean);
    if (!parts.length) return;
    let parent = root;
    let currentPath = "";
    parts.slice(0, -1).forEach((part) => {
      currentPath = currentPath ? `${currentPath}/${part}` : part;
      let folder = folderMap.get(currentPath);
      if (!folder) {
        folder = createGitFolderNode(part, currentPath);
        folderMap.set(currentPath, folder);
        parent.folders.push(folder);
      }
      parent = folder;
    });
    parent.files.push({ ...file, name: parts.at(-1) || file.path });
  });
  const sort = (node) => {
    node.folders.sort((a, b) => a.name.localeCompare(b.name));
    node.files.sort((a, b) => a.name.localeCompare(b.name));
    node.folders.forEach(sort);
  };
  sort(root);
  return root;
}

function countGitFolderFiles(node) {
  return node.files.length + node.folders.reduce((total, folder) => total + countGitFolderFiles(folder), 0);
}

function gitFolderFiles(node) {
  return [...node.files.map((file) => file.path), ...node.folders.flatMap(gitFolderFiles)];
}

function gitChangeSectionHtml(group, label, files, emptyText, actionLabel) {
  const action = actionLabel
    ? `<button type="button" data-git-section-action="${group}">${escapeHtml(actionLabel)}</button>`
    : "";
  const staged = group === "staged";
  const body = files.length
    ? gitTreeHtml(buildGitFileTree(files), group, 0, staged)
    : `<div class="git-change-empty">${escapeHtml(emptyText)}</div>`;
  return `<section class="git-change-section" data-git-change-section="${escapeHtml(group)}">
    <header class="git-change-header">
      <span>${escapeHtml(label)} (${files.length})</span>
      ${action}
    </header>
    ${body}
  </section>`;
}

function gitTreeHtml(node, group, depth, staged) {
  const folders = node.folders.map((folder) => gitFolderHtml(folder, group, depth, staged)).join("");
  const files = node.files.map((file) => gitFileRowHtml(file, depth, staged)).join("");
  return `${folders}${files}`;
}

function gitFolderHtml(folder, group, depth, staged) {
  const key = `${group}:${folder.path}`;
  const collapsed = state.gitCollapsedFolders.has(key);
  const files = gitFolderFiles(folder).join("\n");
  return `<div class="git-folder-block">
    <button type="button" class="git-folder-row" data-git-folder-toggle="${escapeHtml(key)}" aria-expanded="${collapsed ? "false" : "true"}" style="padding-left:${12 + depth * 16}px">
      <span class="git-folder-main">
        <span class="git-folder-chevron" aria-hidden="true"></span>
        <strong>${escapeHtml(folder.name)}</strong>
      </span>
      <span class="git-change-count">${countGitFolderFiles(folder)}</span>
    </button>
    ${collapsed ? "" : gitTreeHtml(folder, group, depth + 1, staged)}
    <template data-git-folder-files="${escapeHtml(key)}">${escapeHtml(files)}</template>
  </div>`;
}

function gitFileRowHtml(file, depth, staged) {
  const active = state.currentGitDiffFile === file.path && state.currentGitDiffStaged === staged ? " active" : "";
  const statusCode = gitSideStatus(file, staged);
  const statusLabel = gitStatusLabel(file.status, staged);
  const statusClass = gitStatusClass(file.status, staged);
  const checked = state.gitSelectedFiles.has(file.path) ? " checked" : "";
  const isUntracked = statusCode === "?" || file.status === "U" || file.status === "??";
  const isConflict = isGitConflictStatus(file.status);
  const isSubmodule = isGitSubmoduleFile(file);
  const canStage = canStageGitFile(file);
  const canDiscard = !staged && isUnstagedGitFile(file) && canDiscardGitFile(file);
  const canOperate = canStage && !isConflict;
  const operation = staged ? "/api/git/unstage" : "/api/git/stage";
  const additions = gitLineCount(file, staged, "Additions");
  const deletions = gitLineCount(file, staged, "Deletions");
  return `<article class="git-file-row${active}${isGitConflictStatus(file.status) ? " conflicted" : ""}" data-git-file-row="${escapeHtml(file.path)}" style="padding-left:${12 + depth * 16}px">
    <input type="checkbox" data-git-file="${escapeHtml(file.path)}" aria-label="Select ${escapeHtml(file.path)}"${checked}${canStage ? "" : " disabled"} />
    <button type="button" class="git-file-main" data-git-file-preview="${escapeHtml(file.path)}" data-git-file-staged="${staged}" title="${escapeHtml(file.path)}">
      <span class="git-file-icon" aria-hidden="true"></span>
      <strong>${escapeHtml(file.name || file.path)}</strong>
    </button>
    <span class="git-row-actions">
      <button type="button" class="icon-button" data-git-open-file="${escapeHtml(file.path)}" aria-label="Open file" title="Open file" data-symbol="open"></button>
      <button type="button" class="icon-button" data-git-file-diff="${escapeHtml(file.path)}" data-git-file-staged="${staged}" aria-label="Show diff" title="Show diff" data-symbol="diff"></button>
      ${isConflict && !isSubmodule ? `<button type="button" class="icon-button" data-git-conflict-file="${escapeHtml(file.path)}" aria-label="Resolve conflict" title="Resolve conflict" data-symbol="alert"></button>` : ""}
      ${canOperate ? `<button type="button" class="icon-button" data-git-file-operation="${operation}" data-git-file-operation-path="${escapeHtml(file.path)}" aria-label="${staged ? "Unstage" : "Stage"} file" title="${staged ? "Unstage" : "Stage"} file" data-symbol="${staged ? "minus" : "plus"}"></button>` : ""}
      ${canDiscard ? `<button type="button" class="icon-button" data-git-file-action="${escapeHtml(file.path)}" data-git-file-status="${escapeHtml(file.status)}" aria-label="${isUntracked ? "Delete untracked file" : "Discard changes"}" title="${isUntracked ? "Delete untracked file" : "Discard changes"}" data-symbol="trash"></button>` : ""}
      <span class="git-line-stats" title="${escapeHtml(statusLabel)}">+${additions} −${deletions}</span>
      <span class="git-status-badge ${statusClass}" title="${escapeHtml(statusLabel)}">${escapeHtml(statusCode || "·")}</span>
    </span>
  </article>`;
}

function bindGitFileTree(root) {
  root.querySelector("[data-git-open-commit]")?.addEventListener("click", openGitCommitModal);
  root.querySelectorAll("[data-git-section-action]").forEach((button) => {
    button.addEventListener("click", () => {
      const unstaging = button.dataset.gitSectionAction === "staged";
      const files = gitFilesFromStatus(state.gitStatus)
        .filter(unstaging ? isStagedGitFile : isUnstagedGitFile)
        .filter(canStageGitFile)
        .map((file) => file.path);
      state.gitSelectedFiles = new Set(files);
      gitSelectedFileOperation(unstaging ? "/api/git/unstage" : "/api/git/stage").catch(showError);
    });
  });
  root.querySelectorAll("[data-git-folder-toggle]").forEach((button) => {
    button.addEventListener("click", () => {
      const key = button.dataset.gitFolderToggle;
      if (state.gitCollapsedFolders.has(key)) state.gitCollapsedFolders.delete(key);
      else state.gitCollapsedFolders.add(key);
      renderGitFiles();
    });
  });
  root.querySelectorAll("[data-git-file]").forEach((input) => {
    input.addEventListener("change", () => {
      const file = gitFilesFromStatus(state.gitStatus).find((item) => item.path === input.dataset.gitFile);
      if (input.checked && file && canStageGitFile(file)) state.gitSelectedFiles.add(input.dataset.gitFile);
      else state.gitSelectedFiles.delete(input.dataset.gitFile);
      renderGitFiles();
    });
  });
  root.querySelectorAll("[data-git-file-preview], [data-git-file-diff]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.preventDefault();
      gitDiffForFile(
        button.dataset.gitFilePreview || button.dataset.gitFileDiff,
        button.dataset.gitFileStaged === "true",
      ).catch(showError);
    });
  });
  root.querySelectorAll("[data-git-file-operation]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.preventDefault();
      gitFileOperation(button.dataset.gitFileOperation, button.dataset.gitFileOperationPath).catch(showError);
    });
  });
  root.querySelectorAll("[data-git-open-file]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.preventDefault();
      openGitChangedFile(button.dataset.gitOpenFile).catch(showError);
    });
  });
  root.querySelectorAll("[data-git-file-action]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.preventDefault();
      requestGitFileAction(button.dataset.gitFileAction, button.dataset.gitFileStatus).catch(showError);
    });
  });
  root.querySelectorAll("[data-git-conflict-file]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.preventDefault();
      loadGitConflictFile(button.dataset.gitConflictFile).catch(showError);
    });
  });
}

function renderGitFiles() {
  const files = gitFilesFromStatus(state.gitStatus).filter((file) => {
    const filter = qs("#git-filter")?.value.trim().toLowerCase() || "";
    return !filter || `${file.status} ${file.path}`.toLowerCase().includes(filter);
  });
  const target = qs("#git-files");
  const selected = files.filter((file) => state.gitSelectedFiles.has(file.path));
  if (!files.length) {
    target.innerHTML = `<div class="git-commit-inline">
      <span>0 files selected</span>
      <button type="button" disabled data-symbol="check">Commit</button>
    </div>
    <div class="git-change-empty">Working tree is clean.</div>`;
    return;
  }
  const staged = files.filter(isStagedGitFile);
  const changes = files.filter(isUnstagedGitFile);
  target.innerHTML = `<div class="git-commit-inline">
      <span>${selected.length} file${selected.length === 1 ? "" : "s"} selected</span>
      <button type="button" data-git-open-commit${selected.length ? "" : " disabled"} data-symbol="check">Commit</button>
    </div>
    ${gitChangeSectionHtml("staged", "Staged", staged, "No staged files", staged.length ? "Unstage All" : "")}
    ${gitChangeSectionHtml("changes", "Changes", changes, changes.length ? "" : "All changes staged", changes.length ? "Stage All" : "")}`;
  bindGitFileTree(target);
}

function renderGitStatus(status) {
  const target = qs("#git-output");
  target.className = "output-panel git-output";
  const files = gitFilesFromStatus(status);
  target.innerHTML = files.length
    ? '<div class="git-change-empty">Select a changed file to preview its diff.</div>'
    : '<div class="git-change-empty">No changes detected.</div>';
}

function isGitConflictStatus(status = "") {
  return ["DD", "AU", "UD", "UA", "DU", "AA", "UU"].includes(status)
    || String(status).slice(0, 2).includes("U");
}

function selectedGitFiles() {
  return [...state.gitSelectedFiles];
}

function setGitFileSelection(checked) {
  const files = gitFilesFromStatus(state.gitStatus);
  state.gitSelectedFiles = checked
    ? new Set(files.filter(canStageGitFile).map((file) => file.path))
    : new Set();
  document.querySelectorAll("[data-git-file]").forEach((input) => {
    input.checked = checked;
  });
  renderGitFiles();
}

async function openGitChangedFile(file) {
  if (!file) return;
  if (await switchView("files")) {
    await openFile(file);
  }
}

async function requestGitFileAction(file, status) {
  if (!file) return;
  const fileStatus = gitFilesFromStatus(state.gitStatus).find((item) => item.path === file);
  if (fileStatus && !canDiscardGitFile(fileStatus)) {
    throw new Error("Discard is unavailable for submodule pointers; select the child repository instead.");
  }
  const untracked = status === "U" || status === "??";
  const message = untracked
    ? `Delete untracked file "${file}"?`
    : `Discard changes to "${file}"?`;
  if (!window.confirm(message)) return;
  await gitFileOperation(untracked ? "/api/git/delete-untracked" : "/api/git/discard", file);
}

async function gitFileOperation(path, file) {
  const project = activeProjectKey();
  if (!project || !file) return;
  const body = await api(path, {
    method: "POST",
    body: JSON.stringify(gitBody({ file })),
  });
  renderGitOperation(body);
  await loadGitStatus().catch(() => {});
}
