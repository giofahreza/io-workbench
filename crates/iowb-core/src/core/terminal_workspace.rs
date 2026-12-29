use iowb_protocol::{
    TerminalPaneLayout, TerminalPaneLayoutRequest, TerminalPaneSplitRequest,
    TerminalSplitDirection, TerminalStartRequest, TerminalTabCreateRequest, TerminalWorkspacePane,
    TerminalWorkspaceResponse, TerminalWorkspaceTab,
};

const TERMINAL_WORKSPACE_MAX_TABS: usize = 128;
const TERMINAL_WORKSPACE_MAX_PANES_PER_TAB: usize = 16;
const TERMINAL_TAB_TITLE_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct TerminalWorkspaceDocument {
    #[serde(default)]
    tabs: Vec<PersistedTerminalTab>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTerminalTab {
    id: String,
    title: String,
    order: u32,
    layout: TerminalPaneLayout,
    panes: Vec<PersistedTerminalPane>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTerminalPane {
    id: String,
    cwd: String,
    cols: u16,
    rows: u16,
}

#[derive(Default)]
struct TerminalWorkspaceRuntime {
    pane_processes: HashMap<(String, String), String>,
    process_owners: HashMap<String, String>,
    process_panes: HashMap<String, (String, String)>,
    last_observed_cwds: HashMap<String, String>,
}

/// Durable tab and pane metadata with process IDs kept only in the live server
/// runtime. A new server process starts with an empty runtime map, so saved
/// panes are returned stopped after a host restart.
#[derive(Clone)]
pub struct TerminalWorkspaceManager {
    storage: Storage,
    processes: ProcessManager,
    path_validator: WorkspacePathValidator,
    runtime: Arc<Mutex<TerminalWorkspaceRuntime>>,
    mutation_lock: Arc<Mutex<()>>,
}

impl TerminalWorkspaceManager {
    pub fn new(
        storage: Storage,
        processes: ProcessManager,
        path_validator: WorkspacePathValidator,
    ) -> Self {
        Self {
            storage,
            processes,
            path_validator,
            runtime: Arc::new(Mutex::new(TerminalWorkspaceRuntime::default())),
            mutation_lock: Arc::new(Mutex::new(())),
        }
    }

    fn load(&self, user_id: &str) -> Result<(u64, TerminalWorkspaceDocument)> {
        let Some(stored) = self.storage.load_terminal_workspace(user_id)? else {
            return Ok((0, TerminalWorkspaceDocument::default()));
        };
        let document = serde_json::from_str(&stored.workspace_json)?;
        Ok((stored.revision, document))
    }

    fn save(
        &self,
        user_id: &str,
        revision: u64,
        document: &TerminalWorkspaceDocument,
    ) -> Result<u64> {
        self.storage
            .save_terminal_workspace(user_id, revision, &serde_json::to_string(document)?)
            .map_err(|error| match error {
                iowb_storage::StorageError::Conflict => CoreError::Conflict(
                    "the terminal workspace changed in another server process; reload it and retry"
                        .into(),
                ),
                other => CoreError::Storage(other),
            })
    }

    async fn response(
        &self,
        user_id: &str,
        revision: u64,
        document: TerminalWorkspaceDocument,
    ) -> Result<TerminalWorkspaceResponse> {
        let runtime = self.runtime.lock().await;
        let mut tabs = Vec::with_capacity(document.tabs.len());
        for tab in document.tabs {
            let mut panes = Vec::with_capacity(tab.panes.len());
            for pane in tab.panes {
                let process_id = runtime
                    .pane_processes
                    .get(&(user_id.to_string(), pane.id.clone()))
                    .cloned();
                let running = if let Some(process_id) = process_id.as_deref() {
                    self.processes
                        .terminal_snapshot(process_id, 0)
                        .await
                        .is_ok_and(|snapshot| snapshot.running)
                } else {
                    false
                };
                panes.push(TerminalWorkspacePane {
                    id: pane.id,
                    cwd: pane.cwd,
                    cols: pane.cols,
                    rows: pane.rows,
                    process_id,
                    running,
                });
            }
            tabs.push(TerminalWorkspaceTab {
                id: tab.id,
                title: tab.title,
                order: tab.order,
                layout: tab.layout,
                panes,
            });
        }
        Ok(TerminalWorkspaceResponse { revision, tabs })
    }

    pub async fn load_workspace(&self, user_id: &str) -> Result<TerminalWorkspaceResponse> {
        let (revision, document) = self.load(user_id)?;
        self.response(user_id, revision, document).await
    }

    pub async fn create_tab(
        &self,
        user_id: &str,
        request: TerminalTabCreateRequest,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let title = normalize_terminal_tab_title(&request.title)?;
        let cwd = request.cwd.trim().to_string();
        if cwd.is_empty() {
            return Err(CoreError::InvalidInput(
                "terminal working directory is required".into(),
            ));
        }
        let (revision, mut document) = self.load(user_id)?;
        if document.tabs.len() >= TERMINAL_WORKSPACE_MAX_TABS {
            return Err(CoreError::Conflict("terminal tab limit reached".into()));
        }
        let pane_id = new_id("pane");
        let tab_id = new_id("terminal");
        let started = self
            .start_pane(user_id, &cwd, request.cols, request.rows)
            .await?;
        document.tabs.push(PersistedTerminalTab {
            id: tab_id,
            title,
            order: document.tabs.len() as u32,
            layout: TerminalPaneLayout::Pane {
                pane_id: pane_id.clone(),
            },
            panes: vec![PersistedTerminalPane {
                id: pane_id.clone(),
                cwd,
                cols: request.cols.clamp(2, 300),
                rows: request.rows.clamp(2, 160),
            }],
        });
        let next_revision = match self.save(user_id, revision, &document) {
            Ok(revision) => revision,
            Err(error) => {
                let _ = self.processes.abort(&started.process.id).await;
                return Err(error);
            }
        };
        self.remember_process(user_id, &pane_id, &started.process.id)
            .await;
        self.response(user_id, next_revision, document).await
    }

    pub async fn rename_tab(
        &self,
        user_id: &str,
        tab_id: &str,
        title: &str,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let title = normalize_terminal_tab_title(title)?;
        let (revision, mut document) = self.load(user_id)?;
        let tab = find_terminal_tab_mut(&mut document, tab_id)?;
        tab.title = title;
        let next_revision = self.save(user_id, revision, &document)?;
        self.response(user_id, next_revision, document).await
    }

    pub async fn split_pane(
        &self,
        user_id: &str,
        tab_id: &str,
        request: TerminalPaneSplitRequest,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        let tab = find_terminal_tab_mut(&mut document, tab_id)?;
        if tab.panes.len() >= TERMINAL_WORKSPACE_MAX_PANES_PER_TAB {
            return Err(CoreError::Conflict("terminal pane limit reached".into()));
        }
        let source = tab
            .panes
            .iter()
            .find(|pane| pane.id == request.pane_id)
            .cloned()
            .ok_or_else(|| CoreError::InvalidInput("terminal pane was not found".into()))?;
        let pane_id = new_id("pane");
        let started = self
            .start_pane(user_id, &source.cwd, request.cols, request.rows)
            .await?;
        if !replace_pane_with_split(
            &mut tab.layout,
            &request.pane_id,
            &pane_id,
            request.direction,
        ) {
            let _ = self.processes.abort(&started.process.id).await;
            return Err(CoreError::InvalidInput(
                "terminal layout does not contain the selected pane".into(),
            ));
        }
        tab.panes.push(PersistedTerminalPane {
            id: pane_id.clone(),
            cwd: source.cwd,
            cols: request.cols.clamp(2, 300),
            rows: request.rows.clamp(2, 160),
        });
        let next_revision = match self.save(user_id, revision, &document) {
            Ok(revision) => revision,
            Err(error) => {
                let _ = self.processes.abort(&started.process.id).await;
                return Err(error);
            }
        };
        self.remember_process(user_id, &pane_id, &started.process.id)
            .await;
        self.response(user_id, next_revision, document).await
    }

    pub async fn set_layout(
        &self,
        user_id: &str,
        tab_id: &str,
        request: TerminalPaneLayoutRequest,
    ) -> Result<TerminalWorkspaceResponse> {
        validate_terminal_layout(&request.layout)?;
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        let tab = find_terminal_tab_mut(&mut document, tab_id)?;
        validate_layout_panes(&request.layout, &tab.panes)?;
        tab.layout = request.layout;
        let next_revision = self.save(user_id, revision, &document)?;
        self.response(user_id, next_revision, document).await
    }

    pub async fn close_pane(
        &self,
        user_id: &str,
        tab_id: &str,
        pane_id: &str,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        let remove_tab = {
            let tab = find_terminal_tab_mut(&mut document, tab_id)?;
            let pane_index = tab
                .panes
                .iter()
                .position(|pane| pane.id == pane_id)
                .ok_or_else(|| CoreError::InvalidInput("terminal pane was not found".into()))?;
            tab.panes.remove(pane_index);
            let remove_tab = tab.panes.is_empty();
            if !remove_tab {
                tab.layout = remove_pane_from_layout(&tab.layout, pane_id)
                    .ok_or_else(|| CoreError::InvalidInput("terminal layout is invalid".into()))?;
            }
            remove_tab
        };
        if remove_tab {
            document.tabs.retain(|tab| tab.id != tab_id);
            normalize_tab_order(&mut document.tabs);
        }
        let running_process = self.process_for_key(user_id, pane_id).await;
        let next_revision = self.save(user_id, revision, &document)?;
        if let Some(process_id) = running_process {
            let _ = self.processes.abort(&process_id).await;
        }
        self.response(user_id, next_revision, document).await
    }

    pub async fn close_tab(
        &self,
        user_id: &str,
        tab_id: &str,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        let tab = document
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .ok_or_else(|| CoreError::InvalidInput("terminal tab was not found".into()))?;
        let pane_ids = tab
            .panes
            .iter()
            .map(|pane| pane.id.clone())
            .collect::<Vec<_>>();
        document.tabs.retain(|tab| tab.id != tab_id);
        normalize_tab_order(&mut document.tabs);
        let next_revision = self.save(user_id, revision, &document)?;
        for pane_id in pane_ids {
            if let Some(process_id) = self.process_for_key(user_id, &pane_id).await {
                let _ = self.processes.abort(&process_id).await;
            }
        }
        self.response(user_id, next_revision, document).await
    }

    pub async fn restart_pane(
        &self,
        user_id: &str,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        let pane = find_terminal_pane_mut(&mut document, pane_id)?;
        let cwd = pane.cwd.clone();
        let (cols, rows) = (cols.clamp(2, 300), rows.clamp(2, 160));
        pane.cols = cols;
        pane.rows = rows;
        let previous = self.process_for_key(user_id, pane_id).await;
        if let Some(process_id) = previous.as_deref()
            && self
                .processes
                .terminal_snapshot(process_id, 0)
                .await
                .is_ok_and(|snapshot| snapshot.running)
        {
            return Err(CoreError::Conflict(
                "terminal pane is already running".into(),
            ));
        }
        let started = self.start_pane(user_id, &cwd, cols, rows).await?;
        let next_revision = match self.save(user_id, revision, &document) {
            Ok(revision) => revision,
            Err(error) => {
                let _ = self.processes.abort(&started.process.id).await;
                return Err(error);
            }
        };
        self.remember_process(user_id, pane_id, &started.process.id)
            .await;
        self.response(user_id, next_revision, document).await
    }

    pub async fn set_pane_cwd(
        &self,
        user_id: &str,
        pane_id: &str,
        cwd: &str,
    ) -> Result<TerminalWorkspaceResponse> {
        let cwd = cwd.trim();
        if cwd.is_empty() {
            return Err(CoreError::InvalidInput(
                "terminal working directory is required".into(),
            ));
        }
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        find_terminal_pane_mut(&mut document, pane_id)?.cwd = cwd.to_string();
        let next_revision = self.save(user_id, revision, &document)?;
        self.response(user_id, next_revision, document).await
    }

    pub async fn resize_pane(
        &self,
        user_id: &str,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalWorkspaceResponse> {
        let _mutation = self.mutation_lock.lock().await;
        let (revision, mut document) = self.load(user_id)?;
        let pane = find_terminal_pane_mut(&mut document, pane_id)?;
        let cols = cols.clamp(2, 300);
        let rows = rows.clamp(2, 160);
        let process_id = self.process_for_key(user_id, pane_id).await;
        if let Some(process_id) = process_id.as_deref()
            && self
                .processes
                .terminal_snapshot(process_id, 0)
                .await
                .is_ok_and(|snapshot| snapshot.running)
        {
            self.processes
                .resize_terminal(process_id, cols, rows)
                .await
                .map_err(|error| CoreError::InvalidInput(error.to_string()))?;
        }
        pane.cols = cols;
        pane.rows = rows;
        let next_revision = self.save(user_id, revision, &document)?;
        self.response(user_id, next_revision, document).await
    }

    pub async fn process_for_pane(&self, user_id: &str, pane_id: &str) -> Result<String> {
        let (_, document) = self.load(user_id)?;
        if !document
            .tabs
            .iter()
            .any(|tab| tab.panes.iter().any(|pane| pane.id == pane_id))
        {
            return Err(CoreError::InvalidInput(
                "terminal pane was not found".into(),
            ));
        }
        self.process_for_key(user_id, pane_id)
            .await
            .ok_or_else(|| CoreError::Conflict("terminal pane is stopped".into()))
    }

    pub async fn pane_cwd(&self, user_id: &str, pane_id: &str) -> Result<String> {
        let (_, document) = self.load(user_id)?;
        document
            .tabs
            .iter()
            .flat_map(|tab| &tab.panes)
            .find(|pane| pane.id == pane_id)
            .map(|pane| pane.cwd.clone())
            .ok_or_else(|| CoreError::InvalidInput("terminal pane was not found".into()))
    }

    /// Persists a live PTY shell's current folder when it moves within the
    /// configured workspace root. Returns the new folder only when it changed.
    pub async fn observe_process_cwd(&self, process_id: &str) -> Result<Option<String>> {
        let Some((user_id, pane_id)) = self
            .runtime
            .lock()
            .await
            .process_panes
            .get(process_id)
            .cloned()
        else {
            return Ok(None);
        };
        let Some(raw_cwd) = self.processes.terminal_working_directory(process_id).await else {
            return Ok(None);
        };
        if self
            .runtime
            .lock()
            .await
            .last_observed_cwds
            .get(process_id)
            .is_some_and(|last| last == &raw_cwd)
        {
            return Ok(None);
        }

        let resolved_cwd = match self.path_validator.validate_path(&raw_cwd, false).await {
            Ok(path) => path,
            Err(_) => {
                let mut runtime = self.runtime.lock().await;
                if runtime.process_panes.get(process_id)
                    == Some(&(user_id.clone(), pane_id.clone()))
                {
                    runtime
                        .last_observed_cwds
                        .insert(process_id.to_string(), raw_cwd);
                }
                return Ok(None);
            }
        };
        let Some(cwd) = resolved_cwd.to_str().map(str::to_string) else {
            return Ok(None);
        };

        let _mutation = self.mutation_lock.lock().await;
        {
            let runtime = self.runtime.lock().await;
            if runtime.process_panes.get(process_id) != Some(&(user_id.clone(), pane_id.clone())) {
                return Ok(None);
            }
            if runtime
                .last_observed_cwds
                .get(process_id)
                .is_some_and(|last| last == &raw_cwd)
            {
                return Ok(None);
            }
        }

        let (revision, mut document) = self.load(&user_id)?;
        let Some(pane) = document
            .tabs
            .iter_mut()
            .flat_map(|tab| &mut tab.panes)
            .find(|pane| pane.id == pane_id)
        else {
            // Closing a pane can race with the final output event that reports
            // the shell's working directory. The persisted pane is already
            // gone, so stop the orphaned PTY and treat that watcher event as
            // an expected no-op instead of surfacing a user-facing error.
            let _ = self.processes.abort(process_id).await;
            return Ok(None);
        };
        let changed = pane.cwd != cwd;
        if changed {
            pane.cwd = cwd.clone();
            self.save(&user_id, revision, &document)?;
        }
        self.runtime
            .lock()
            .await
            .last_observed_cwds
            .insert(process_id.to_string(), raw_cwd);
        Ok(changed.then_some(cwd))
    }

    pub async fn owns_process(&self, user_id: &str, process_id: &str) -> bool {
        self.runtime
            .lock()
            .await
            .process_owners
            .get(process_id)
            .is_some_and(|owner| owner == user_id)
    }

    pub async fn owner_for_process(&self, process_id: &str) -> Option<String> {
        self.runtime
            .lock()
            .await
            .process_owners
            .get(process_id)
            .cloned()
    }

    pub async fn forget_process(&self, process_id: &str) {
        let mut runtime = self.runtime.lock().await;
        runtime.process_owners.remove(process_id);
        runtime.last_observed_cwds.remove(process_id);
        if let Some(key) = runtime.process_panes.remove(process_id)
            && runtime
                .pane_processes
                .get(&key)
                .is_some_and(|current| current == process_id)
        {
            runtime.pane_processes.remove(&key);
        }
    }

    async fn start_pane(
        &self,
        user_id: &str,
        cwd: &str,
        cols: u16,
        rows: u16,
    ) -> Result<iowb_protocol::TerminalStartResponse> {
        self.processes
            .start_terminal_for_owner(
                TerminalStartRequest {
                    cwd: Some(cwd.to_string()),
                    cols: cols.clamp(2, 300),
                    rows: rows.clamp(2, 160),
                    safe: false,
                },
                user_id.to_string(),
            )
            .await
            .map_err(|error| CoreError::InvalidInput(error.to_string()))
    }

    async fn remember_process(&self, user_id: &str, pane_id: &str, process_id: &str) {
        let mut runtime = self.runtime.lock().await;
        let key = (user_id.to_string(), pane_id.to_string());
        if let Some(previous) = runtime
            .pane_processes
            .insert(key.clone(), process_id.to_string())
            && previous != process_id
        {
            runtime.process_owners.remove(&previous);
            runtime.process_panes.remove(&previous);
            runtime.last_observed_cwds.remove(&previous);
        }
        runtime
            .process_owners
            .insert(process_id.to_string(), user_id.to_string());
        runtime.process_panes.insert(process_id.to_string(), key);
        runtime.last_observed_cwds.remove(process_id);
    }

    async fn process_for_key(&self, user_id: &str, pane_id: &str) -> Option<String> {
        self.runtime
            .lock()
            .await
            .pane_processes
            .get(&(user_id.to_string(), pane_id.to_string()))
            .cloned()
    }
}

fn normalize_terminal_tab_title(title: &str) -> Result<String> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > TERMINAL_TAB_TITLE_MAX_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "terminal tab name must contain 1 to {TERMINAL_TAB_TITLE_MAX_CHARS} characters"
        )));
    }
    Ok(title.to_string())
}

fn find_terminal_tab_mut<'a>(
    document: &'a mut TerminalWorkspaceDocument,
    tab_id: &str,
) -> Result<&'a mut PersistedTerminalTab> {
    document
        .tabs
        .iter_mut()
        .find(|tab| tab.id == tab_id)
        .ok_or_else(|| CoreError::InvalidInput("terminal tab was not found".into()))
}

fn find_terminal_pane_mut<'a>(
    document: &'a mut TerminalWorkspaceDocument,
    pane_id: &str,
) -> Result<&'a mut PersistedTerminalPane> {
    document
        .tabs
        .iter_mut()
        .flat_map(|tab| &mut tab.panes)
        .find(|pane| pane.id == pane_id)
        .ok_or_else(|| CoreError::InvalidInput("terminal pane was not found".into()))
}

fn normalize_tab_order(tabs: &mut [PersistedTerminalTab]) {
    for (index, tab) in tabs.iter_mut().enumerate() {
        tab.order = index as u32;
    }
}

fn replace_pane_with_split(
    layout: &mut TerminalPaneLayout,
    pane_id: &str,
    new_pane_id: &str,
    direction: TerminalSplitDirection,
) -> bool {
    if let TerminalPaneLayout::Pane { pane_id: current } = layout {
        if current == pane_id {
            *layout = TerminalPaneLayout::Split {
                direction,
                ratio: 0.5,
                first: Box::new(TerminalPaneLayout::Pane {
                    pane_id: current.clone(),
                }),
                second: Box::new(TerminalPaneLayout::Pane {
                    pane_id: new_pane_id.to_string(),
                }),
            };
            return true;
        }
        return false;
    }
    let TerminalPaneLayout::Split { first, second, .. } = layout else {
        return false;
    };
    replace_pane_with_split(first, pane_id, new_pane_id, direction)
        || replace_pane_with_split(second, pane_id, new_pane_id, direction)
}

fn remove_pane_from_layout(
    layout: &TerminalPaneLayout,
    pane_id: &str,
) -> Option<TerminalPaneLayout> {
    match layout {
        TerminalPaneLayout::Pane { pane_id: current } => {
            (current != pane_id).then(|| layout.clone())
        }
        TerminalPaneLayout::Split {
            direction,
            ratio,
            first,
            second,
        } => match (
            remove_pane_from_layout(first, pane_id),
            remove_pane_from_layout(second, pane_id),
        ) {
            (Some(first), Some(second)) => Some(TerminalPaneLayout::Split {
                direction: *direction,
                ratio: *ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
            (Some(remaining), None) | (None, Some(remaining)) => Some(remaining),
            (None, None) => None,
        },
    }
}

fn validate_terminal_layout(layout: &TerminalPaneLayout) -> Result<()> {
    match layout {
        TerminalPaneLayout::Pane { pane_id } if !pane_id.trim().is_empty() => Ok(()),
        TerminalPaneLayout::Pane { .. } => Err(CoreError::InvalidInput(
            "terminal layout contains an empty pane id".into(),
        )),
        TerminalPaneLayout::Split {
            ratio,
            first,
            second,
            ..
        } if ratio.is_finite() && (0.1..=0.9).contains(ratio) => {
            validate_terminal_layout(first)?;
            validate_terminal_layout(second)
        }
        TerminalPaneLayout::Split { .. } => Err(CoreError::InvalidInput(
            "terminal split ratio must be between 0.1 and 0.9".into(),
        )),
    }
}

fn validate_layout_panes(
    layout: &TerminalPaneLayout,
    panes: &[PersistedTerminalPane],
) -> Result<()> {
    fn collect(layout: &TerminalPaneLayout, ids: &mut Vec<String>) {
        match layout {
            TerminalPaneLayout::Pane { pane_id } => ids.push(pane_id.clone()),
            TerminalPaneLayout::Split { first, second, .. } => {
                collect(first, ids);
                collect(second, ids);
            }
        }
    }
    let mut ids = Vec::new();
    collect(layout, &mut ids);
    let unique = ids.iter().collect::<HashSet<_>>();
    let pane_ids = panes.iter().map(|pane| &pane.id).collect::<HashSet<_>>();
    if unique.len() != ids.len() || unique != pane_ids {
        return Err(CoreError::InvalidInput(
            "terminal layout must reference every pane exactly once".into(),
        ));
    }
    Ok(())
}
