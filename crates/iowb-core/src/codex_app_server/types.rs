const APP_SERVER_STDERR_MAX_BYTES: usize = 32 * 1024;

type AppServerStderr = Arc<Mutex<String>>;

#[derive(Debug, Clone)]
pub(crate) struct CodexThreadSnapshot {
    pub(crate) id: String,
    pub(crate) turns: Vec<CodexThreadTurn>,
}

impl CodexThreadSnapshot {
    pub(crate) fn active_turn_id(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find(|turn| turn.status == "inProgress")
            .map(|turn| turn.id.as_str())
    }

    pub(crate) fn latest_forkable_turn_id(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find(|turn| turn.status != "inProgress")
            .map(|turn| turn.id.as_str())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CodexThreadTurn {
    pub(crate) id: String,
    pub(crate) status: String,
    pub(crate) user_item_ids: Vec<String>,
    pub(crate) user_text: String,
}

#[derive(Clone)]
pub(crate) struct CodexAppServerClient {
    command: OsString,
    request_timeout: Duration,
    gateway_goal_runtimes: Arc<Mutex<HashMap<String, GatewayGoalRuntime>>>,
}

struct GatewayGoalRuntime {
    requests: mpsc::Sender<GatewayGoalRuntimeRequest>,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

struct GatewayGoalRuntimeRequest {
    method: String,
    params: Value,
    response: oneshot::Sender<Result<Value>>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CodexAppServerLaunchOptions {
    pub(crate) args: Vec<String>,
    pub(crate) profile_defaults: Vec<(String, String)>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) transport: CodexAppServerTransport,
    pub(crate) codex_home: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum CodexAppServerTransport {
    #[default]
    Stdio,
    NativeDaemon,
    UnixSocket(PathBuf),
}

#[derive(Debug, Clone)]
pub(crate) struct CodexAppServerLiveTurnParams {
    pub(crate) thread_id: Option<String>,
    pub(crate) cwd: PathBuf,
    pub(crate) input: Vec<Value>,
    pub(crate) client_user_message_id: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) model_provider: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) service_tier: Option<String>,
    pub(crate) approval_policy: Option<Value>,
    pub(crate) sandbox_policy: Option<Value>,
    pub(crate) plan_mode: bool,
    /// Filled in once the thread is open, which reports its model and mode.
    pub(crate) collaboration_mode: Option<Value>,
    pub(crate) durable_submission: bool,
    pub(crate) recovery: Option<CodexTurnRecovery>,
}

#[derive(Debug, Clone)]
pub(crate) struct CodexTurnRecovery {
    pub(crate) submission_started: bool,
    pub(crate) turn_id: Option<String>,
}

#[derive(Debug)]
pub(crate) enum CodexAppServerLiveTurnEvent {
    UsageBaseline {
        token_usage: Value,
    },
    ThreadAssociated {
        thread_id: String,
    },
    TurnAssociated {
        turn_id: String,
    },
    SubmissionStarted {
        acknowledgement: oneshot::Sender<std::result::Result<(), String>>,
    },
    Notification {
        method: String,
        params: Value,
    },
    InteractionRequired {
        method: String,
        request_id: Value,
        params: Value,
        responder: oneshot::Sender<CodexAppServerServerResponse>,
    },
}

#[derive(Debug)]
pub(crate) struct CodexAppServerServerResponse {
    pub(crate) response: Option<Value>,
    pub(crate) acknowledgement: oneshot::Sender<std::result::Result<(), String>>,
}

pub(crate) struct CodexAppServerSteerRequest {
    pub(crate) expected_thread_id: String,
    pub(crate) request_id: String,
    pub(crate) prompt: String,
    pub(crate) accepted: oneshot::Sender<Result<()>>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum CodexAppServerTurnTerminalStatus {
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone)]
pub(crate) struct CodexAppServerLiveTurnOutcome {
    pub(crate) thread_id: String,
    pub(crate) turn_id: Option<String>,
    pub(crate) status: CodexAppServerTurnTerminalStatus,
    pub(crate) turn: Option<Value>,
}
