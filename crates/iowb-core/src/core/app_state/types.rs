#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub storage: Storage,
    pub auth: AuthManager,
    pub sessions: SessionManager,
    pub projects: ProjectIndex,
    pub agents: AgentRuntimeManager,
    pub tasks: TaskManager,
    pub processes: ProcessManager,
    pub terminal_workspaces: TerminalWorkspaceManager,
    pub files: FileService,
    pub path_validator: WorkspacePathValidator,
    pub watch: WatchManager,
    pub ws_hub: WsHub,
    pub schedule_runtime: ScheduleRuntime,
    codex_app_server: CodexAppServerClient,
    codex_app_server_mutations: Arc<Mutex<HashMap<String, std::sync::Weak<Mutex<()>>>>>,
    queued_prompt_workers: Arc<Mutex<HashSet<String>>>,
    chat_command_cache: Arc<Mutex<chat_commands::CommandCatalogCache>>,
}

impl AppState {
    pub async fn claim_queued_prompt_worker(&self, user_id: &str, session_id: &str) -> bool {
        self.queued_prompt_workers
            .lock()
            .await
            .insert(format!("{user_id}:{session_id}"))
    }

    pub async fn release_queued_prompt_worker(&self, user_id: &str, session_id: &str) {
        self.queued_prompt_workers
            .lock()
            .await
            .remove(&format!("{user_id}:{session_id}"));
    }

    async fn codex_thread_mutation_lock(
        &self,
        thread_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.codex_app_server_mutations.lock().await;
            locks.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = locks.get(thread_id).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(Mutex::new(()));
                locks.insert(thread_id.to_string(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }
}

/// Limits and cancels unattended runs in this server process.
#[derive(Clone)]
pub struct ScheduleRuntime {
    pub slots: Arc<tokio::sync::Semaphore>,
    /// Run id to its schedule id and cancel signal.
    pub cancels: Arc<std::sync::Mutex<HashMap<String, (String, tokio::sync::watch::Sender<bool>)>>>,
}

impl Default for ScheduleRuntime {
    fn default() -> Self {
        Self {
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
            cancels: Arc::default(),
        }
    }
}
