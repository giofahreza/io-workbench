use std::cell::Cell;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use iowb_protocol::{
    ChatCommandAction, ChatMessage, DatabaseConnectionInput, DatabaseQueryRequest,
    DatabaseTransferRequest, ForkSessionResponse, InteractionAction, InteractionRequest,
    InteractionStatus, MessageRole, MessagesResponse, ProjectSessionsPage, ProjectSummary,
    QueueSessionPromptRequest, ResolveInteractionRequest, SessionRuntimeStatus,
    SessionSnapshotResponse, SessionSummary, SteerSessionPromptRequest, WsClientCommand,
    WsServerEvent,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use reqwest::Method;
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    api::{
        Api, ApiError, DEFAULT_SERVER_URL, MESSAGES_PAGE_SIZE, PinnedSession, normalize_base_url,
    },
    config::{self, Config, ServerProfile, TuiAppearance},
    gateway::{GatewayApi, GatewayError, GatewayReply},
    headers::{self, CLOUDFLARE_ACCESS, Header},
    input::Input,
    sections::Section,
    switcher::{Load, ProjectNode, Row, Switcher},
    terminal::{TerminalPrompt, TerminalPromptKind, TerminalUi},
    workspace::{WorkspaceState, initial_route, workspace_items},
    ws,
};

const NOTICE_TICKS: u32 = 20;
/// Lines the chat moves for one notch of the mouse wheel.
const WHEEL_LINES: usize = 3;

/// Everything that can change the screen: terminal input, socket events and the
/// results of requests that were started in the background.
// Each message is moved through a channel once, so boxing the large variants would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Msg {
    Key(KeyEvent),
    Paste(String),
    /// One notch of the mouse wheel.
    Wheel {
        up: bool,
    },
    Tick,
    Resize {
        cols: u16,
        rows: u16,
    },
    Ws(WsServerEvent),
    WsConnection {
        connected: bool,
        detail: String,
    },
    Resumed(Result<bool, ApiError>),
    SignedIn(Result<Option<String>, ApiError>),
    Pinned(Result<Vec<PinnedSession>, ApiError>),
    Projects(Result<Vec<ProjectSummary>, ApiError>),
    ProjectSessions {
        project_id: String,
        offset: usize,
        result: Result<ProjectSessionsPage, ApiError>,
    },
    Snapshot {
        session_id: String,
        reset: bool,
        result: Result<SessionSnapshotResponse, ApiError>,
    },
    Older {
        session_id: String,
        result: Result<MessagesResponse, ApiError>,
    },
    Forked(Result<ForkSessionResponse, ApiError>),
    Commands {
        scope: String,
        result: Result<iowb_protocol::ChatCommandCatalog, ApiError>,
    },
    PreparedCommand {
        scope: String,
        prompt: String,
        result: Result<iowb_protocol::PreparedChatCommand, ApiError>,
    },
    CommandDone {
        scope: String,
        result: Result<serde_json::Value, ApiError>,
    },
    CommandModels {
        scope: String,
        result: Result<Vec<String>, ApiError>,
    },
    WorkspaceData {
        section: Section,
        generation: u64,
        result: Result<serde_json::Value, ApiError>,
    },
    WorkspaceAction {
        section: Section,
        effect: WorkspaceActionEffect,
        result: Result<serde_json::Value, ApiError>,
    },
    GatewayAction {
        effect: GatewayEffect,
        result: Result<GatewayReply, GatewayError>,
    },
    GatewayLogin {
        admin_api_key: Option<String>,
        result: Result<GatewayReply, GatewayError>,
    },
    FileTransfer(Result<String, String>),
    DatabaseImportReady {
        connection_id: i64,
        scope: serde_json::Value,
        result: Result<serde_json::Value, String>,
    },
    TerminalWorkspace(Result<iowb_protocol::TerminalWorkspaceResponse, ApiError>),
    TerminalSnapshot {
        pane_id: String,
        result: Result<iowb_protocol::TerminalSnapshotResponse, ApiError>,
    },
    TerminalPaneResized {
        pane_id: String,
        result: Result<serde_json::Value, ApiError>,
    },
    LocalRuntimeProbe {
        server_url: String,
        result: Result<String, String>,
    },
}

#[derive(Debug, Clone)]
pub enum WorkspaceActionEffect {
    Refresh,
    ReloadGit,
    ReloadDatabaseTable,
    Detail(String),
    ReloadFiles,
    ReloadSettings { endpoint: String, title: String },
}

#[derive(Debug, Clone)]
pub enum GatewayEffect {
    Status { generation: u64 },
    Detail { title: String, generation: u64 },
}

#[derive(Debug, Clone)]
enum WorkspacePromptKind {
    JsonRequest {
        method: Method,
        segments: Vec<String>,
        query: Vec<(String, String)>,
        effect: WorkspaceActionEffect,
    },
    Sql {
        connection_id: i64,
    },
    WriteFile {
        project_ref: String,
        path: String,
    },
    GitCommit {
        project_ref: String,
        files: Vec<String>,
        expected_head: String,
        expected_target_ref: String,
        expected_index_tree: String,
    },
    GatewayConfigure,
    GatewayLogin,
    GatewayRequest,
    ProjectFileSearch,
    ProjectFileUpload {
        project_ref: String,
        target_path: String,
    },
    ProjectFileDownload {
        project_ref: String,
        source_path: String,
    },
    GitApiRequest,
    GitBranchCreate {
        project_ref: String,
    },
    GitBranchRename {
        project_ref: String,
        old_branch: String,
    },
    DatabaseTableOptions,
    DatabasePaste,
    DatabaseApiRequest,
    DatabaseExport {
        connection_id: i64,
        scope: serde_json::Value,
    },
    DatabaseImport {
        connection_id: i64,
        scope: serde_json::Value,
    },
    DocumentationSearch,
    ServerProfileCreate,
    ServerProfileEdit {
        original_url: String,
    },
    EditorReplace {
        original: Box<WorkspacePrompt>,
    },
    EditorGotoLine {
        original: Box<WorkspacePrompt>,
    },
}

#[derive(Debug, Clone)]
pub struct GatewayConfirm {
    pub label: String,
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    body: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct WorkspacePrompt {
    pub title: String,
    pub help: String,
    pub input: Input,
    kind: WorkspacePromptKind,
}

#[derive(Debug, Clone)]
pub struct WorkspaceConfirm {
    pub label: String,
    section: Section,
    method: Method,
    segments: Vec<String>,
    query: Vec<(String, String)>,
    body: Option<serde_json::Value>,
    effect: WorkspaceActionEffect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Login,
    Chat,
}

pub struct LoginForm {
    pub server: String,
    pub username: String,
    pub password: String,
    pub focus: usize,
    /// The checked custom headers that are sent; the editor works on a copy.
    pub headers: Vec<Header>,
    pub editor: Option<HeadersEditor>,
    pub busy: bool,
    pub status: Option<String>,
    pub error: Option<String>,
}

impl LoginForm {
    pub const PASSWORD: usize = 2;
    /// A row that opens the headers editor rather than a text field.
    pub const HEADERS: usize = 3;
    pub const FIELDS: usize = 4;

    /// The text field under the focus, if it is one.
    fn field(&mut self) -> Option<&mut String> {
        match self.focus {
            0 => Some(&mut self.server),
            1 => Some(&mut self.username),
            Self::PASSWORD => Some(&mut self.password),
            _ => None,
        }
    }
}

/// The custom headers being edited: one name and value per row, one cell focused.
pub struct HeadersEditor {
    pub rows: Vec<Header>,
    pub row: usize,
    pub on_value: bool,
    pub error: Option<String>,
}

impl HeadersEditor {
    fn new(headers: &[Header]) -> Self {
        let mut rows = headers.to_vec();
        if rows.is_empty() {
            rows.push(Header::blank());
        }
        Self {
            rows,
            row: 0,
            on_value: false,
            error: None,
        }
    }

    fn cell(&mut self) -> &mut String {
        let row = &mut self.rows[self.row];
        if self.on_value {
            &mut row.value
        } else {
            &mut row.name
        }
    }

    fn step_row(&mut self, delta: isize) {
        let last = self.rows.len() as isize - 1;
        self.row = (self.row as isize + delta).clamp(0, last) as usize;
    }

    fn next_cell(&mut self) {
        if self.on_value {
            self.row = (self.row + 1) % self.rows.len();
        }
        self.on_value = !self.on_value;
    }

    fn previous_cell(&mut self) {
        if !self.on_value {
            self.row = (self.row + self.rows.len() - 1) % self.rows.len();
        }
        self.on_value = !self.on_value;
    }

    fn add_row(&mut self) {
        self.rows.push(Header::blank());
        self.row = self.rows.len() - 1;
        self.on_value = false;
    }

    fn remove_row(&mut self) {
        self.rows.remove(self.row);
        if self.rows.is_empty() {
            self.rows.push(Header::blank());
        }
        self.row = self.row.min(self.rows.len() - 1);
    }

    /// Adds the Cloudflare Access service-token rows that are missing, as the mobile
    /// app's preset does, and moves to the first value still to be filled in.
    fn add_cloudflare_access(&mut self) {
        if self
            .rows
            .iter()
            .all(|row| row.name.trim().is_empty() && row.value.trim().is_empty())
        {
            self.rows.clear();
        }
        let mut positions = Vec::new();
        for name in CLOUDFLARE_ACCESS {
            let existing = self
                .rows
                .iter()
                .position(|row| row.name.trim().eq_ignore_ascii_case(name));
            positions.push(existing.unwrap_or_else(|| {
                self.rows.push(Header {
                    name: name.to_string(),
                    value: String::new(),
                });
                self.rows.len() - 1
            }));
        }
        self.row = positions
            .iter()
            .copied()
            .find(|&position| self.rows[position].value.trim().is_empty())
            .unwrap_or(positions[0]);
        self.on_value = true;
    }
}

#[derive(Default)]
pub struct Chat {
    pub current_id: Option<String>,
    pub session: Option<SessionSummary>,
    pub messages: Vec<ChatMessage>,
    pub total_count: usize,
    pub loading: bool,
    /// Assistant text that is streaming in and not stored yet.
    pub live: String,
    pub running: bool,
    pub request_id: Option<String>,
    pub pending_prompt: Option<String>,
    pub pending_queue_prompt: Option<(String, String)>,
    pub pending_steer_prompt: Option<(String, String)>,
    pub queued_prompts: Vec<QueuedPromptInfo>,
    /// The server has said the run began; until then the prompt is still being sent.
    pub started: bool,
    /// An abort was asked for and the run has not ended yet.
    pub stopping: bool,
    /// Lines scrolled up from the newest output; 0 follows the latest.
    pub scroll: usize,
    /// Filled in while drawing so key handling can clamp scrolling.
    pub max_scroll: Cell<usize>,
    pub view_height: Cell<usize>,
    /// Width of the prompt box, for moving the cursor between wrapped rows.
    pub input_width: Cell<usize>,
    pub input: Input,
    /// Tool calls and their output in full instead of a few lines each.
    pub show_tools: bool,
}

#[derive(Debug, Clone)]
pub struct TuiInteraction {
    pub request: Option<InteractionRequest>,
    pub session_id: String,
    pub interaction_id: String,
    pub status: InteractionStatus,
    pub action: Option<InteractionAction>,
    pub revision: u64,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct QueuedPromptInfo {
    pub request_id: String,
    pub prompt: String,
    pub status: String,
    pub error: Option<String>,
    pub action: String,
}

impl Chat {
    fn opening(session_id: String) -> Self {
        Self {
            current_id: Some(session_id),
            loading: true,
            ..Default::default()
        }
    }

    pub fn older_count(&self) -> usize {
        self.total_count.saturating_sub(self.messages.len())
    }

    /// What a reply that is still going is doing, in the words the web and mobile
    /// apps use for it.
    pub fn phase(&self) -> Option<&'static str> {
        if !self.running {
            return None;
        }
        Some(if self.stopping {
            "Stopping"
        } else if !self.started {
            "Sending"
        } else {
            "Processing"
        })
    }
}

/// A prompt that can be rewound to.
pub struct RewindPrompt {
    pub message_id: String,
    pub text: String,
}

/// The list of earlier prompts shown by a second Esc.
pub struct Rewind {
    pub prompts: Vec<RewindPrompt>,
    pub cursor: usize,
    /// The new chat is being made.
    pub busy: bool,
}

/// What a second Esc will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscIntent {
    Clear,
    Rewind,
}

/// A second Esc has to come within this many ticks of the first.
const ESC_TICKS: usize = 8;

pub struct App {
    pub command_ui: CommandUi,
    pub screen: Screen,
    pub section: Section,
    pub help_open: bool,
    pub help_scroll: u16,
    /// True while the active feature editor owns printable input. `?` stays
    /// literal in these fields; F1 always remains available for help.
    pub section_text_focus: bool,
    pub appearance: TuiAppearance,
    pub workspace: WorkspaceState,
    pub terminal: TerminalUi,
    terminal_size: (u16, u16),
    pub projects_panel_open: bool,
    pub workspace_prompt: Option<WorkspacePrompt>,
    pub workspace_confirm: Option<WorkspaceConfirm>,
    pub gateway_confirm: Option<GatewayConfirm>,
    pub login: LoginForm,
    pub chat: Chat,
    pub interactions: Vec<TuiInteraction>,
    pub selected_interaction: usize,
    pub expanded_interaction: bool,
    pub interaction_detail_request_id: Option<String>,
    pub interaction_detail_page: usize,
    pub interaction_detail_reviewed_pages: usize,
    pub answering_interaction_id: Option<String>,
    pub interaction_answer_input: Input,
    pub interaction_answer_width: Cell<usize>,
    interaction_answer_draft_id: Option<String>,
    pub switcher: Option<Switcher>,
    pub rewind: Option<Rewind>,
    pub notice: Option<(String, u32)>,
    pub ws_connected: bool,
    pub ws_detail: String,
    pub tick: usize,
    pub quit: bool,
    api: Api,
    config: Config,
    gateway_cookie: Option<String>,
    gateway_admin_api_key: Option<String>,
    tx: UnboundedSender<Msg>,
    pub(crate) ws: Option<UnboundedSender<WsClientCommand>>,
    ws_dropped: bool,
    pending_server: Option<String>,
    esc_armed: Option<(EscIntent, usize)>,
    save_config: bool,
    local_runtime_child: Option<std::process::Child>,
    local_runtime_status: Option<String>,
    notifications_initialized: bool,
    notified_notification_ids: std::collections::HashSet<String>,
    settings_agent_provider: String,
    settings_document_query: String,
}

/// Edits `buffer` for printable keys, Backspace, Ctrl+U (clear line) and Ctrl+W
/// (delete word). Returns false for keys it does not handle.
fn edit(buffer: &mut String, key: &KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('u') if ctrl => buffer.clear(),
        KeyCode::Char('w') if ctrl => {
            while buffer.ends_with(char::is_whitespace) {
                buffer.pop();
            }
            while buffer.chars().last().is_some_and(|ch| !ch.is_whitespace()) {
                buffer.pop();
            }
        }
        KeyCode::Char(ch) if !ctrl && !alt => buffer.push(ch),
        KeyCode::Backspace => {
            buffer.pop();
        }
        _ => return false,
    }
    true
}

fn terminal_key_bytes(key: KeyEvent, application_cursor: bool) -> Option<Vec<u8>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let bytes = match key.code {
        KeyCode::Char(ch) if ctrl => {
            let ch = ch.to_ascii_lowercase();
            match ch {
                '@' | ' ' | '2' => vec![0],
                'a'..='z' => vec![ch as u8 - b'a' + 1],
                '[' | '3' => vec![0x1b],
                '\\' | '4' => vec![0x1c],
                ']' | '5' => vec![0x1d],
                '^' | '6' => vec![0x1e],
                '_' | '7' => vec![0x1f],
                '?' | '8' => vec![0x7f],
                _ => return None,
            }
        }
        KeyCode::Char(ch) => ch.to_string().into_bytes(),
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up if application_cursor => b"\x1bOA".to_vec(),
        KeyCode::Down if application_cursor => b"\x1bOB".to_vec(),
        KeyCode::Right if application_cursor => b"\x1bOC".to_vec(),
        KeyCode::Left if application_cursor => b"\x1bOD".to_vec(),
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::F(1) => b"\x1b[11~".to_vec(),
        KeyCode::F(2) => b"\x1b[12~".to_vec(),
        KeyCode::F(3) => b"\x1b[13~".to_vec(),
        KeyCode::F(4) => b"\x1b[14~".to_vec(),
        KeyCode::F(5) => b"\x1b[15~".to_vec(),
        KeyCode::F(6) => b"\x1b[17~".to_vec(),
        KeyCode::F(7) => b"\x1b[18~".to_vec(),
        KeyCode::F(8) => b"\x1b[19~".to_vec(),
        KeyCode::F(9) => b"\x1b[20~".to_vec(),
        KeyCode::F(10) => b"\x1b[21~".to_vec(),
        KeyCode::F(11) => b"\x1b[23~".to_vec(),
        KeyCode::F(12) => b"\x1b[24~".to_vec(),
        _ => return None,
    };
    if alt && !ctrl {
        let mut prefixed = vec![0x1b];
        prefixed.extend(bytes);
        Some(prefixed)
    } else {
        Some(bytes)
    }
}

fn profile_name(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.trim_matches(['[', ']']).to_string();
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Workbench server".into())
}

fn valid_server_profile_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn is_loopback_server_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

fn local_server_bind(value: &str) -> Option<(String, u16)> {
    let url = reqwest::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.path().trim_matches('/').is_empty()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let host = if host.eq_ignore_ascii_case("localhost") {
        "127.0.0.1".to_string()
    } else {
        let address = host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .ok()?;
        if !address.is_loopback() {
            return None;
        }
        address.to_string()
    };
    Some((host, url.port_or_known_default()?))
}

fn server_executable_path() -> Option<std::path::PathBuf> {
    let executable_name = if cfg!(windows) {
        "io-workbench.exe"
    } else {
        "io-workbench"
    };
    if let Some(path) = std::env::var_os("IO_WORKBENCH_SERVER_BIN")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    if let Some(sibling) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|parent| parent.join(executable_name)))
        .filter(|path| path.is_file())
    {
        return Some(sibling);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join(executable_name))
        .find(|path| path.is_file())
}

fn desktop_notifications_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        return command_in_path("notify-send");
    }
    #[cfg(target_os = "macos")]
    {
        return command_in_path("osascript");
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

fn command_in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .any(|directory| directory.join(name).is_file())
}

fn send_desktop_notification(title: String, summary: String) {
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = tokio::process::Command::new("notify-send");
        command.arg(title).arg(summary);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let escape = |value: &str| {
            value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', " ")
        };
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            escape(&summary),
            escape(&title)
        );
        let mut command = tokio::process::Command::new("osascript");
        command.arg("-e").arg(script);
        command
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (title, summary);
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        tokio::spawn(async move {
            let _ = command.status().await;
        });
    }
}

impl App {
    pub fn new(
        tx: UnboundedSender<Msg>,
        mut config: Config,
        server_override: Option<String>,
        save_config: bool,
    ) -> Self {
        let server = server_override
            .as_deref()
            .map(normalize_base_url)
            .or_else(|| config.server_url.clone())
            .unwrap_or_else(|| DEFAULT_SERVER_URL.to_string());
        // A saved token and its headers belong to the server they were set up for;
        // sending them to another address would hand that server the secrets.
        let current_profile = config
            .server_profiles
            .iter()
            .find(|profile| normalize_base_url(&profile.url) == server)
            .cloned();
        let saved_here = config.server_url.as_deref() == Some(server.as_str());
        let token = if saved_here {
            config.token.clone()
        } else {
            current_profile
                .as_ref()
                .and_then(|profile| profile.token.clone())
        };
        let headers = if saved_here {
            config.headers.clone()
        } else {
            current_profile
                .as_ref()
                .map(|profile| profile.headers.clone())
                .unwrap_or_default()
        };
        if !saved_here && current_profile.is_some() {
            config.server_url = Some(server.clone());
            config.token = token.clone();
            config.headers = headers.clone();
            config.last_session_id = current_profile
                .as_ref()
                .and_then(|profile| profile.last_session_id.clone());
        }
        let username = current_profile
            .as_ref()
            .map(|profile| profile.username.clone())
            .unwrap_or_default();
        if !config
            .server_profiles
            .iter()
            .any(|profile| normalize_base_url(&profile.url) == server)
        {
            config.server_profiles.push(ServerProfile {
                name: profile_name(&server),
                url: server.clone(),
                username: username.clone(),
                token: if saved_here {
                    config.token.clone()
                } else {
                    None
                },
                headers: headers.clone(),
                last_session_id: if saved_here {
                    config.last_session_id.clone()
                } else {
                    None
                },
            });
        }
        Self {
            command_ui: CommandUi::default(),
            screen: Screen::Login,
            section: Section::Projects,
            help_open: false,
            help_scroll: 0,
            section_text_focus: false,
            appearance: config.appearance.clone(),
            workspace: WorkspaceState::default(),
            terminal: TerminalUi::default(),
            terminal_size: (80, 24),
            projects_panel_open: false,
            workspace_prompt: None,
            workspace_confirm: None,
            gateway_confirm: None,
            login: LoginForm {
                server: server.clone(),
                username,
                password: String::new(),
                focus: 1,
                headers: headers.clone(),
                editor: None,
                busy: false,
                status: None,
                error: None,
            },
            chat: Chat::default(),
            interactions: Vec::new(),
            selected_interaction: 0,
            expanded_interaction: false,
            interaction_detail_request_id: None,
            interaction_detail_page: 0,
            interaction_detail_reviewed_pages: 0,
            answering_interaction_id: None,
            interaction_answer_input: Input::default(),
            interaction_answer_width: Cell::new(0),
            interaction_answer_draft_id: None,
            switcher: None,
            rewind: None,
            notice: None,
            ws_connected: false,
            ws_detail: String::new(),
            tick: 0,
            quit: false,
            api: Api::new(&server, token, headers),
            config,
            gateway_cookie: None,
            gateway_admin_api_key: None,
            tx,
            ws: None,
            ws_dropped: false,
            pending_server: None,
            esc_armed: None,
            save_config,
            local_runtime_child: None,
            local_runtime_status: None,
            notifications_initialized: false,
            notified_notification_ids: std::collections::HashSet::new(),
            settings_agent_provider: "claude".into(),
            settings_document_query: String::new(),
        }
    }

    /// Checks a saved sign-in; without one the login form is simply shown.
    pub fn start(&mut self) {
        if self.api.token().is_none() {
            return;
        }
        self.login.busy = true;
        self.login.status = Some("Checking your saved sign-in…".into());
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api
                .auth_status()
                .await
                .map(|status| status.is_authenticated || !status.enabled);
            let _ = tx.send(Msg::Resumed(result));
        });
    }

    pub fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Key(key) => self.handle_key(key),
            Msg::Paste(text) => self.handle_paste(&text),
            Msg::Wheel { up } => self.handle_wheel(up),
            Msg::Tick => {
                self.tick = self.tick.wrapping_add(1);
                self.maybe_load_commands();
                self.check_local_runtime_child();
                if let Some((_, ticks)) = &mut self.notice {
                    *ticks = ticks.saturating_sub(1);
                    if *ticks == 0 {
                        self.notice = None;
                    }
                }
            }
            Msg::Ws(event) => self.on_ws_event(event),
            Msg::WsConnection { connected, detail } => self.on_ws_connection(connected, detail),
            Msg::Resumed(result) => {
                self.login.busy = false;
                self.login.status = None;
                match result {
                    Ok(true) => self.enter_chat(),
                    Ok(false) => {
                        self.login.error = Some("Your saved sign-in expired. Sign in again.".into())
                    }
                    Err(error) => self.login.error = Some(error.message),
                }
            }
            Msg::SignedIn(result) => self.on_signed_in(result),
            Msg::Pinned(result) => {
                if let Some(switcher) = &mut self.switcher {
                    switcher.pinned = match result {
                        Ok(pinned) => Load::Ready(pinned),
                        Err(error) if error.unauthorized() => return self.session_expired(),
                        Err(error) => Load::Failed(error.message),
                    };
                    switcher.clamp();
                }
            }
            Msg::Projects(result) => self.on_projects(result),
            Msg::ProjectSessions {
                project_id,
                offset,
                result,
            } => {
                if let Err(error) = &result
                    && error.unauthorized()
                {
                    return self.session_expired();
                }
                if let Some(node) = self
                    .switcher
                    .as_mut()
                    .and_then(Switcher::nodes_mut)
                    .and_then(|nodes| nodes.iter_mut().find(|node| node.project.id == project_id))
                {
                    match result {
                        Ok(page) => node.absorb(offset, page),
                        Err(error) => {
                            node.loading = false;
                            node.error = Some(error.message);
                        }
                    }
                }
                if let Some(switcher) = &mut self.switcher {
                    switcher.clamp();
                }
            }
            Msg::Snapshot {
                session_id,
                reset,
                result,
            } => self.on_snapshot(session_id, reset, result),
            Msg::Older { session_id, result } => self.on_older(session_id, result),
            Msg::Forked(result) => self.on_forked(result),
            Msg::Commands { scope, result } => self.on_commands(scope, result),
            Msg::PreparedCommand {
                scope,
                prompt,
                result,
            } => self.on_prepared_command(scope, prompt, result),
            Msg::CommandDone { scope, result } => {
                if self.command_scope() == scope {
                    self.command_ui.preparing = false;
                    match result {
                        Ok(_) => {
                            self.command_ui.compact_request = None;
                            if self.chat.input.text().trim() == "/compact" {
                                self.chat.input.clear();
                            }
                            self.notify("Compaction accepted; waiting for the provider.");
                        }
                        Err(error) => self.notify(error.message),
                    }
                }
            }
            Msg::CommandModels { scope, result } => {
                if self.command_scope() == scope {
                    match result {
                        Ok(models) => self.command_ui.models = Some(models),
                        Err(error) => {
                            self.command_ui.models = None;
                            self.notify(error.message);
                        }
                    }
                }
            }
            Msg::WorkspaceData {
                section,
                generation,
                result,
            } => self.on_workspace_data(section, generation, result),
            Msg::WorkspaceAction {
                section,
                effect,
                result,
            } => self.on_workspace_action(section, effect, result),
            Msg::GatewayAction { effect, result } => self.on_gateway_action(effect, result),
            Msg::GatewayLogin {
                admin_api_key,
                result,
            } => match result {
                Ok(reply) => {
                    if let Some(cookie) = reply.cookie {
                        self.gateway_cookie = Some(cookie);
                    }
                    self.gateway_admin_api_key = admin_api_key;
                    self.notify("IO-Gateway admin session started.");
                    self.load_gateway();
                }
                Err(error) => {
                    let page = self.workspace.page_mut(Section::IoGateway);
                    page.loading = false;
                    page.error = Some(error.message.clone());
                    self.notify(error.message);
                }
            },
            Msg::FileTransfer(result) => match result {
                Ok(message) => {
                    self.notify(message);
                    if self.section == Section::Projects {
                        self.project_files_action(None);
                    }
                }
                Err(error) => self.notify(error),
            },
            Msg::DatabaseImportReady {
                connection_id,
                scope,
                result,
            } => match result {
                Err(error) => self.notify(error),
                Ok(payload) => {
                    let body = serde_json::json!({
                        "payload": payload.clone(),
                        "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
                        "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
                        "tableName": payload.get("table").and_then(|table| table.get("name")).cloned().unwrap_or(serde_json::Value::Null),
                    });
                    let target = body
                        .get("tableName")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("the imported table");
                    self.workspace_confirm = Some(WorkspaceConfirm {
                        label: format!(
                            "Import portable data into {target}? The server refuses to overwrite an existing table."
                        ),
                        section: Section::Database,
                        method: Method::POST,
                        segments: vec![
                            "api".into(),
                            "database".into(),
                            "connections".into(),
                            connection_id.to_string(),
                            "import".into(),
                            "portable".into(),
                        ],
                        query: Vec::new(),
                        body: Some(body),
                        effect: WorkspaceActionEffect::Refresh,
                    });
                }
            },
            Msg::TerminalWorkspace(result) => self.on_terminal_workspace(result),
            Msg::TerminalSnapshot { pane_id, result } => {
                if let Err(error) = &result
                    && error.unauthorized()
                {
                    return self.session_expired();
                }
                match result {
                    Ok(snapshot) => self.terminal.apply_snapshot(&pane_id, &snapshot),
                    Err(error) => {
                        if let Some(view) = self.terminal.view_mut(&pane_id) {
                            view.attach_pending = false;
                            view.gap = true;
                            view.error = Some(error.message);
                        }
                    }
                }
            }
            Msg::Resize { cols, rows } => self.on_terminal_resize(cols, rows),
            Msg::TerminalPaneResized { pane_id, result } => match result {
                Ok(_) => {}
                Err(error) if error.unauthorized() => self.session_expired(),
                Err(error) => {
                    if let Some(view) = self.terminal.view_mut(&pane_id) {
                        view.error = Some(format!("Terminal resize failed: {}", error.message));
                    }
                }
            },
            Msg::LocalRuntimeProbe { server_url, result } => {
                if normalize_base_url(self.api.base()) != server_url {
                    return;
                }
                self.local_runtime_status = Some(match result {
                    Ok(status) => status,
                    Err(error) => error,
                });
                self.refresh_local_runtime_detail();
            }
        }
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), NOTICE_TICKS));
    }

    fn persist(&mut self) {
        if self.save_config
            && let Err(error) = config::save(&self.config)
        {
            self.notify(format!("could not save settings: {error:#}"));
        }
    }

    fn fail(&mut self, error: ApiError) {
        if error.unauthorized() {
            self.session_expired();
        } else {
            self.notify(error.message);
        }
    }

    fn session_expired(&mut self) {
        self.sign_out("Your session expired. Sign in again.", true);
    }

    fn sign_out(&mut self, message: &str, is_error: bool) {
        self.command_ui = CommandUi::default();
        if let Some(profile) =
            self.config.server_profiles.iter_mut().find(|profile| {
                normalize_base_url(&profile.url) == normalize_base_url(self.api.base())
            })
        {
            profile.token = None;
        }
        self.config.token = None;
        self.config.last_session_id = None;
        self.persist();
        self.api = Api::new(self.api.base(), None, self.api.headers().to_vec());
        self.ws = None;
        self.ws_connected = false;
        self.ws_dropped = false;
        self.chat = Chat::default();
        self.switcher = None;
        self.rewind = None;
        self.login.server = self.api.base().to_string();
        self.login.password.clear();
        self.login.busy = false;
        self.login.focus = 1;
        let message = Some(message.to_string());
        (self.login.status, self.login.error) = if is_error {
            (None, message)
        } else {
            (message, None)
        };
        self.screen = Screen::Login;
    }

    // ---- sign in -------------------------------------------------------------

    fn submit_login(&mut self) {
        if self.login.busy {
            return;
        }
        let server = normalize_base_url(&self.login.server);
        let username = self.login.username.trim().to_string();
        let password = self.login.password.clone();
        if username.is_empty() || password.is_empty() {
            self.login.error = Some("Enter a username and a password.".into());
            return;
        }
        let profile_headers = self
            .config
            .server_profiles
            .iter()
            .find(|profile| normalize_base_url(&profile.url) == server)
            .map(|profile| profile.headers.clone());
        let headers = if server == normalize_base_url(self.api.base()) {
            self.login.headers.clone()
        } else {
            profile_headers.unwrap_or_default()
        };
        self.login.headers = headers.clone();
        self.login.busy = true;
        self.login.error = None;
        self.login.status = Some("Signing in…".into());
        self.pending_server = Some(server.clone());
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let api = Api::new(&server, None, headers);
            let result = async {
                let status = api.auth_status().await?;
                if !status.enabled {
                    return Ok(None);
                }
                if status.needs_setup {
                    return Err(ApiError::local(
                        "This server has no account yet. Create the first account in the web app, then sign in here.",
                    ));
                }
                Ok(Some(api.login(&username, &password).await?.token))
            }
            .await;
            let _ = tx.send(Msg::SignedIn(result));
        });
    }

    fn on_signed_in(&mut self, result: Result<Option<String>, ApiError>) {
        self.login.busy = false;
        self.login.status = None;
        match result {
            Ok(token) => {
                let server = self
                    .pending_server
                    .take()
                    .unwrap_or_else(|| self.api.base().to_string());
                if normalize_base_url(self.api.base()) != normalize_base_url(&server) {
                    self.config.last_session_id = self
                        .config
                        .server_profiles
                        .iter()
                        .find(|profile| {
                            normalize_base_url(&profile.url) == normalize_base_url(&server)
                        })
                        .and_then(|profile| profile.last_session_id.clone());
                }
                let headers = self.login.headers.clone();
                self.api = Api::new(&server, token.clone(), headers.clone());
                self.config.server_url = Some(server);
                self.config.headers = headers;
                self.config.token = token;
                let server_url = self
                    .config
                    .server_url
                    .clone()
                    .unwrap_or_else(|| self.api.base().to_string());
                if let Some(profile) = self.config.server_profiles.iter_mut().find(|profile| {
                    normalize_base_url(&profile.url) == normalize_base_url(&server_url)
                }) {
                    profile.name = profile.name.trim().to_string();
                    profile.url = server_url;
                    profile.username = self.login.username.trim().to_string();
                    profile.token = self.config.token.clone();
                    profile.headers = self.config.headers.clone();
                } else {
                    self.config.server_profiles.push(ServerProfile {
                        name: profile_name(&server_url),
                        url: server_url,
                        username: self.login.username.trim().to_string(),
                        token: self.config.token.clone(),
                        headers: self.config.headers.clone(),
                        last_session_id: None,
                    });
                }
                self.persist();
                self.login.password.clear();
                self.enter_chat();
            }
            Err(error) => self.login.error = Some(error.message),
        }
    }

    fn enter_chat(&mut self) {
        self.screen = Screen::Chat;
        self.ws = Some(ws::spawn(
            self.api.base(),
            self.api.token().map(str::to_string),
            self.api.headers().to_vec(),
            self.tx.clone(),
        ));
        self.subscribe_workspaces();
        self.notifications_initialized = false;
        self.notified_notification_ids.clear();
        self.load_section(Section::Notifications);
        self.load_section(Section::Schedule);
        match self.config.last_session_id.clone() {
            Some(id) => self.open_session(id),
            None => self.open_switcher(),
        }
    }

    // ---- sockets -------------------------------------------------------------

    fn send_ws(&self, command: WsClientCommand) -> bool {
        self.ws.as_ref().is_some_and(|ws| ws.send(command).is_ok())
    }

    fn accept_interaction_request(&mut self, request: InteractionRequest) {
        let interaction_id = request.interaction_id.clone();
        let session_id = request.session_id.clone();
        let revision = request.revision;
        if let Some(existing) = self
            .interactions
            .iter_mut()
            .find(|entry| entry.interaction_id == interaction_id)
        {
            if let Some(previous) = &existing.request
                && {
                    let mut previous_value = serde_json::to_value(previous).ok();
                    if let Some(object) = previous_value
                        .as_mut()
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        object.insert("revision".into(), serde_json::json!(revision));
                    }
                    previous_value != serde_json::to_value(&request).ok()
                }
            {
                existing.status = InteractionStatus::Unsupported;
                existing.revision = existing.revision.max(revision);
                existing.message = Some("The provider reused an interaction ID with different content. No action is available.".into());
                if let Some(request) = &mut existing.request {
                    request.actions.clear();
                }
                return;
            }
            if revision >= existing.revision {
                let was_uncertain = matches!(
                    existing.status,
                    InteractionStatus::Uncertain | InteractionStatus::Answering
                );
                existing.request = Some(request);
                existing.session_id = session_id;
                existing.revision = revision.max(existing.revision);
                if was_uncertain {
                    existing.status = InteractionStatus::Pending;
                    existing.action = None;
                    existing.message = None;
                }
            }
        } else {
            self.interactions.push(TuiInteraction {
                request: Some(request),
                session_id,
                interaction_id,
                status: InteractionStatus::Pending,
                action: None,
                revision,
                message: None,
            });
        }
        while self.interactions.len() > 64 {
            let Some(index) = self.interactions.iter().position(|entry| {
                !matches!(
                    entry.status,
                    InteractionStatus::Pending | InteractionStatus::Answering
                )
            }) else {
                break;
            };
            self.interactions.remove(index);
        }
        self.selected_interaction = self
            .selected_interaction
            .min(self.current_interaction_count().saturating_sub(1));
    }

    pub fn current_interaction_indices(&self) -> Vec<usize> {
        let Some(session_id) = self.chat.current_id.as_deref() else {
            return Vec::new();
        };
        self.interactions
            .iter()
            .enumerate()
            .filter_map(|(index, interaction)| {
                (interaction.session_id == session_id).then_some(index)
            })
            .collect()
    }

    fn current_interaction_count(&self) -> usize {
        self.current_interaction_indices().len()
    }

    pub fn selected_interaction(&self) -> Option<&TuiInteraction> {
        let indices = self.current_interaction_indices();
        self.interactions
            .get(*indices.get(self.selected_interaction)?)
    }

    pub fn selected_interaction_allow_is_displayable(&self) -> bool {
        let Some(interaction) = self.selected_interaction() else {
            return false;
        };
        let Some(request) = interaction.request.as_ref() else {
            return false;
        };
        if request.review_incomplete
            || !self.expanded_interaction
            || self.interaction_detail_request_id.as_deref()
                != Some(interaction.interaction_id.as_str())
            || !request.actions.contains(&InteractionAction::Allow)
        {
            return false;
        }
        let width = match self.chat.input_width.get() {
            0 => 78,
            width => width.saturating_sub(2).max(1),
        };
        let page_count = crate::ui::interaction_detail_page_count(request, width);
        page_count > 0 && self.interaction_detail_reviewed_pages >= page_count
    }

    fn step_interaction(&mut self, delta: isize) {
        let count = self.current_interaction_count();
        if count == 0 {
            self.selected_interaction = 0;
        } else {
            self.selected_interaction =
                (self.selected_interaction as isize + delta).rem_euclid(count as isize) as usize;
        }
        self.reset_interaction_detail_review();
    }

    fn reset_interaction_detail_review(&mut self) {
        self.interaction_detail_request_id = None;
        self.interaction_detail_page = 0;
        self.interaction_detail_reviewed_pages = 0;
    }

    fn open_or_close_interaction_details(&mut self) {
        let Some(interaction_id) = self
            .selected_interaction()
            .map(|interaction| interaction.interaction_id.clone())
        else {
            return;
        };
        if self.expanded_interaction
            && self.interaction_detail_request_id.as_deref() == Some(interaction_id.as_str())
        {
            self.expanded_interaction = false;
            self.reset_interaction_detail_review();
            return;
        }
        self.expanded_interaction = true;
        self.interaction_detail_request_id = Some(interaction_id);
        self.interaction_detail_page = 0;
        self.interaction_detail_reviewed_pages = 1;
    }

    fn step_interaction_detail_page(&mut self, delta: isize) {
        if !self.expanded_interaction
            || self.selected_interaction().is_none_or(|interaction| {
                self.interaction_detail_request_id.as_deref()
                    != Some(interaction.interaction_id.as_str())
            })
        {
            return;
        }
        let Some(request) = self
            .selected_interaction()
            .and_then(|interaction| interaction.request.as_ref())
        else {
            return;
        };
        let width = match self.chat.input_width.get() {
            0 => 78,
            width => width.saturating_sub(2).max(1),
        };
        let page_count = crate::ui::interaction_detail_page_count(request, width);
        let current_page = self
            .interaction_detail_page
            .min(page_count.saturating_sub(1));
        let next_page = (current_page as isize + delta)
            .clamp(0, page_count.saturating_sub(1) as isize) as usize;
        self.interaction_detail_page = next_page;
        if delta > 0 {
            self.interaction_detail_reviewed_pages = self
                .interaction_detail_reviewed_pages
                .max(next_page.saturating_add(1));
        }
    }

    fn resolve_selected_interaction(
        &mut self,
        action: InteractionAction,
        answers: std::collections::BTreeMap<String, serde_json::Value>,
    ) -> bool {
        let Some(interaction) = self.selected_interaction() else {
            self.notify("There is no interaction request in this chat.");
            return false;
        };
        let Some(request) = interaction.request.as_ref() else {
            self.notify("Waiting for the request details before responding.");
            return false;
        };
        if interaction.status != InteractionStatus::Pending {
            self.notify("This interaction is not in a safely actionable state.");
            return false;
        }
        if !request.actions.contains(&action) {
            self.notify("That action is not available for this interaction.");
            return false;
        }
        if request.review_incomplete
            && matches!(action, InteractionAction::Allow | InteractionAction::Answer)
        {
            self.notify("The request details are incomplete; allowing or answering is disabled.");
            return false;
        }
        if action == InteractionAction::Allow && !self.selected_interaction_allow_is_displayable() {
            self.notify("This request does not fit safely in the TUI. Inspect and approve it in web or mobile.");
            return false;
        }
        let interaction_id = interaction.interaction_id.clone();
        let session_id = interaction.session_id.clone();
        if !self.send_ws(WsClientCommand::ResolveInteraction {
            request: ResolveInteractionRequest {
                interaction_id: interaction_id.clone(),
                session_id,
                action,
                answers,
            },
        }) {
            self.notify("Not connected; no decision was sent.");
            return false;
        }
        if let Some(interaction) = self
            .interactions
            .iter_mut()
            .find(|entry| entry.interaction_id == interaction_id)
        {
            interaction.status = InteractionStatus::Answering;
            interaction.action = Some(action);
            interaction.message = Some("Decision sent; waiting for provider confirmation.".into());
        }
        true
    }

    fn open_interaction_answer(&mut self) {
        let Some(interaction) = self.selected_interaction() else {
            self.notify("There is no interaction request in this chat.");
            return;
        };
        let Some(request) = interaction.request.as_ref() else {
            self.notify("Waiting for the request details before answering.");
            return;
        };
        if interaction.status != InteractionStatus::Pending
            || !request.actions.contains(&InteractionAction::Answer)
        {
            self.notify("This interaction does not accept a structured answer.");
            return;
        }
        let interaction_id = interaction.interaction_id.clone();
        if self.interaction_answer_draft_id.as_deref() != Some(interaction_id.as_str()) {
            self.interaction_answer_input.clear();
            self.interaction_answer_draft_id = Some(interaction_id.clone());
        }
        self.answering_interaction_id = Some(interaction_id);
        self.notify(
            "Enter one JSON object with the answer fields; Enter submits, Esc keeps the draft.",
        );
    }

    fn submit_interaction_answer(&mut self) {
        let Some(interaction_id) = self.answering_interaction_id.clone() else {
            return;
        };
        let raw = self.interaction_answer_input.text().trim().to_string();
        if raw.len() > 32 * 1024 {
            self.notify("Answer exceeds the 32 KiB limit; the draft is preserved.");
            return;
        }
        let parsed = match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(serde_json::Value::Object(object)) => object.into_iter().collect(),
            Ok(_) => {
                self.notify("Answer must be a JSON object; the draft is preserved.");
                return;
            }
            Err(error) => {
                self.notify(format!("Invalid JSON answer: {error}"));
                return;
            }
        };
        if self.resolve_selected_interaction(InteractionAction::Answer, parsed) {
            self.answering_interaction_id = None;
        } else if self
            .selected_interaction()
            .is_none_or(|entry| entry.interaction_id != interaction_id)
        {
            self.answering_interaction_id = None;
        }
    }

    fn interaction_answer_key(&mut self, key: KeyEvent) {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => {
                self.answering_interaction_id = None;
                self.notify("Answer draft kept. Press Alt+R to continue editing it.");
            }
            KeyCode::Enter if !alt && !shift => self.submit_interaction_answer(),
            KeyCode::Enter => self.interaction_answer_input.insert("\n"),
            _ => {
                let prompt_width = self
                    .chat
                    .input_width
                    .replace(self.interaction_answer_width.get());
                std::mem::swap(&mut self.chat.input, &mut self.interaction_answer_input);
                self.edit_input(key);
                std::mem::swap(&mut self.chat.input, &mut self.interaction_answer_input);
                self.chat.input_width.set(prompt_width);
            }
        }
    }

    fn interaction_key(&mut self, key: KeyEvent) -> bool {
        if !key.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        if self.selected_interaction().is_none() {
            return false;
        }
        match key.code {
            KeyCode::Char('y') => {
                self.resolve_selected_interaction(InteractionAction::Allow, Default::default());
            }
            KeyCode::Char('n') => {
                self.resolve_selected_interaction(InteractionAction::Deny, Default::default());
            }
            KeyCode::Char('x') => {
                self.resolve_selected_interaction(InteractionAction::Cancel, Default::default());
            }
            KeyCode::Char('r') => self.open_interaction_answer(),
            KeyCode::Char('i') => self.open_or_close_interaction_details(),
            KeyCode::Char('u') => self.step_interaction_detail_page(-1),
            KeyCode::Char('d') => self.step_interaction_detail_page(1),
            KeyCode::Char('j') => self.step_interaction(1),
            KeyCode::Char('k') => self.step_interaction(-1),
            _ => return false,
        }
        true
    }

    fn on_ws_connection(&mut self, connected: bool, detail: String) {
        self.ws_connected = connected;
        self.ws_detail = detail;
        if connected {
            if self.ws_dropped
                && let Some(id) = self.chat.current_id.clone()
            {
                // Catch up on anything that streamed while the socket was down.
                self.fetch_snapshot(id, false);
            }
            self.ws_dropped = false;
        } else {
            self.ws_dropped = true;
            for interaction in &mut self.interactions {
                if matches!(
                    interaction.status,
                    InteractionStatus::Pending | InteractionStatus::Answering
                ) {
                    interaction.status = InteractionStatus::Uncertain;
                    interaction.message = Some(
                        "Connection lost. Reconnect to verify whether this request is still live."
                            .into(),
                    );
                }
            }
            if let Some((request_id, prompt)) = self.chat.pending_queue_prompt.take() {
                self.chat.queued_prompts.push(QueuedPromptInfo {
                    request_id,
                    prompt,
                    status: "uncertain".into(),
                    error: Some("Connection lost before queue confirmation".into()),
                    action: "queue".into(),
                });
                if self.chat.queued_prompts.len() > 5 {
                    self.chat.queued_prompts.remove(0);
                }
                self.notify("Queue status unconfirmed. Don’t resend until it reconnects.");
            }
            if let Some((request_id, prompt)) = self.chat.pending_steer_prompt.take() {
                self.chat.queued_prompts.push(QueuedPromptInfo {
                    request_id,
                    prompt,
                    status: "uncertain".into(),
                    error: Some("Connection lost before steer confirmation".into()),
                    action: "steer".into(),
                });
                if self.chat.queued_prompts.len() > 5 {
                    self.chat.queued_prompts.remove(0);
                }
                self.notify("Steer delivery unconfirmed. Don’t resend until status is known.");
            }
        }
    }

    fn on_ws_event(&mut self, event: WsServerEvent) {
        let current = self.chat.current_id.clone();
        match event {
            WsServerEvent::InteractionRequired { interaction, .. }
                if current.as_deref() == Some(interaction.session_id.as_str()) =>
            {
                self.accept_interaction_request(interaction);
            }
            WsServerEvent::InteractionUpdated {
                interaction_id,
                session_id,
                status,
                action,
                revision,
                message,
                ..
            } if current.as_deref() == Some(session_id.as_str()) => {
                if let Some(existing) = self
                    .interactions
                    .iter_mut()
                    .find(|entry| entry.interaction_id == interaction_id)
                {
                    if revision > existing.revision {
                        existing.status = status;
                        existing.action = action;
                        existing.revision = revision;
                        existing.message = message;
                    }
                } else {
                    self.interactions.push(TuiInteraction {
                        request: None,
                        session_id,
                        interaction_id,
                        status,
                        action,
                        revision,
                        message,
                    });
                }
                self.selected_interaction = self
                    .selected_interaction
                    .min(self.current_interaction_count().saturating_sub(1));
                if matches!(
                    status,
                    InteractionStatus::Approved
                        | InteractionStatus::Denied
                        | InteractionStatus::Answered
                        | InteractionStatus::Cancelled
                        | InteractionStatus::Expired
                        | InteractionStatus::Uncertain
                        | InteractionStatus::Unsupported
                ) {
                    self.answering_interaction_id = None;
                }
            }
            WsServerEvent::InteractionDecisionRejected {
                interaction_id,
                session_id,
                message,
                ..
            } if current.as_deref() == Some(session_id.as_str()) => {
                if let Some(existing) = self
                    .interactions
                    .iter_mut()
                    .find(|entry| entry.interaction_id == interaction_id)
                {
                    let stale = message.to_lowercase().contains("no longer pending")
                        || message.to_lowercase().contains("does not belong");
                    existing.status = if stale {
                        InteractionStatus::Uncertain
                    } else {
                        InteractionStatus::Pending
                    };
                    existing.message = Some(message.clone());
                    if !stale
                        && existing.request.as_ref().is_some_and(|request| {
                            request.actions.contains(&InteractionAction::Answer)
                        })
                    {
                        self.answering_interaction_id = Some(interaction_id.clone());
                    }
                }
                if self.answering_interaction_id.as_deref() == Some(interaction_id.as_str())
                    && (message.to_lowercase().contains("no longer pending")
                        || message.to_lowercase().contains("does not belong"))
                {
                    self.answering_interaction_id = None;
                }
                self.notify(format!("Interaction was not accepted: {message}"));
            }
            WsServerEvent::InteractionSnapshotComplete {
                session_ids,
                pending_interaction_ids,
                ..
            } if current.as_ref().is_some_and(|id| session_ids.contains(id)) => {
                let pending = pending_interaction_ids
                    .into_iter()
                    .collect::<std::collections::HashSet<_>>();
                for interaction in self
                    .interactions
                    .iter_mut()
                    .filter(|entry| current.as_deref() == Some(entry.session_id.as_str()))
                {
                    if !pending.contains(&interaction.interaction_id)
                        && matches!(
                            interaction.status,
                            InteractionStatus::Pending | InteractionStatus::Answering
                        )
                    {
                        interaction.status = InteractionStatus::Uncertain;
                        interaction.message = Some("The live provider no longer owns this request. It cannot be approved from stale state.".into());
                    }
                }
                if self
                    .answering_interaction_id
                    .as_ref()
                    .is_some_and(|id| !pending.contains(id))
                {
                    self.answering_interaction_id = None;
                    self.interaction_answer_input.clear();
                    self.interaction_answer_draft_id = None;
                }
            }
            WsServerEvent::Output {
                session_id,
                content,
                done,
                ..
            } if current.as_deref() == Some(session_id.as_str()) => {
                self.chat.live.push_str(&content);
                self.chat.started = true;
                self.chat.running = !done;
                if done {
                    self.chat.stopping = false;
                    self.fetch_snapshot(session_id, false);
                }
            }
            WsServerEvent::ProcessOutput {
                process_id,
                data,
                data_base64,
                sequence,
                cwd,
                ..
            } => {
                self.terminal
                    .feed_event(&process_id, &data, data_base64.as_deref(), sequence);
                if let Some(cwd) = cwd
                    && let Some(pane_id) = self.terminal.cwd_update_for_process(&process_id, &cwd)
                {
                    self.terminal_set_cwd(pane_id, cwd);
                }
            }
            WsServerEvent::ProcessExited {
                process_id, code, ..
            } => {
                self.terminal.mark_exited(&process_id);
                if self.section == Section::Terminal {
                    self.notify(match code {
                        Some(code) => format!("Terminal process exited with code {code}."),
                        None => "Terminal process stopped.".into(),
                    });
                }
            }
            WsServerEvent::InboxChanged { .. } => {
                if self.screen == Screen::Chat {
                    self.load_section(Section::Notifications);
                    self.load_section(Section::Schedule);
                }
            }
            WsServerEvent::SessionStatus {
                session_id, status, ..
            } if current.as_deref() == Some(session_id.as_str()) => {
                let active = matches!(
                    status,
                    SessionRuntimeStatus::Starting
                        | SessionRuntimeStatus::Running
                        | SessionRuntimeStatus::WaitingForInput
                );
                let was_running = std::mem::replace(&mut self.chat.running, active);
                if matches!(
                    status,
                    SessionRuntimeStatus::Running | SessionRuntimeStatus::WaitingForInput
                ) {
                    self.chat.started = true;
                }
                if !active {
                    self.chat.started = false;
                    self.chat.stopping = false;
                }
                if was_running && !active {
                    self.fetch_snapshot(session_id, false);
                }
            }
            WsServerEvent::Error {
                message,
                details,
                session_id,
                ..
            } => {
                let ours = session_id.is_none() || session_id == current;
                if ours {
                    if let Some((request_id, prompt)) = self.chat.pending_steer_prompt.take() {
                        if self.chat.input.is_empty() {
                            self.chat.input.set(prompt.clone());
                        }
                        self.chat.queued_prompts.push(QueuedPromptInfo {
                            request_id,
                            prompt,
                            status: "failed".into(),
                            error: Some(details.clone().unwrap_or_else(|| message.clone())),
                            action: "steer".into(),
                        });
                        if self.chat.queued_prompts.len() > 5 {
                            self.chat.queued_prompts.remove(0);
                        }
                        self.notify(format!("Steer request failed: {message}"));
                        return;
                    }
                    if let Some((request_id, prompt)) = self.chat.pending_queue_prompt.take() {
                        if self.chat.input.is_empty() {
                            self.chat.input.set(prompt.clone());
                        }
                        self.chat.queued_prompts.push(QueuedPromptInfo {
                            request_id,
                            prompt,
                            status: "failed".into(),
                            error: Some(details.clone().unwrap_or_else(|| message.clone())),
                            action: "queue".into(),
                        });
                        if self.chat.queued_prompts.len() > 5 {
                            self.chat.queued_prompts.remove(0);
                        }
                        self.notify(match details {
                            Some(details) if !details.is_empty() => {
                                format!("Queue request failed: {details}")
                            }
                            _ => format!("Queue request failed: {message}"),
                        });
                        return;
                    }
                    self.chat.running = false;
                    self.chat.stopping = false;
                    self.notify(match details {
                        // Servers often repeat the message at the start of the details.
                        Some(details) if details.starts_with(&message) => details,
                        Some(details) if !details.is_empty() => format!("{message}: {details}"),
                        _ => message,
                    });
                }
            }
            WsServerEvent::ChatSetupRequired {
                session_id,
                request_id,
                message,
                docs_url,
                ..
            } if current.as_deref() == Some(session_id.as_str())
                && request_id.is_some()
                && request_id == self.chat.request_id =>
            {
                self.chat.running = false;
                self.chat.stopping = false;
                self.chat.request_id = None;
                if self.chat.input.text().is_empty()
                    && let Some(prompt) = self.chat.pending_prompt.take()
                {
                    self.chat.input.set(prompt);
                }
                self.notify(format!("{message} {}", docs_url.unwrap_or_default()));
            }
            WsServerEvent::ChatRecoveryRequired { session_id, .. }
                if current.as_deref() == Some(session_id.as_str()) =>
            {
                self.notify("This chat needs its context recovered; use the web or mobile app.");
            }
            WsServerEvent::SessionDeleted { session_id }
                if current.as_deref() == Some(session_id.as_str()) =>
            {
                self.interactions
                    .retain(|entry| entry.session_id != session_id);
                self.chat = Chat::default();
                self.notify("This chat session was deleted.");
            }
            WsServerEvent::PromptQueueStatus {
                session_id,
                request_id,
                action,
                prompt,
                status,
                error,
            } if current.as_deref() == Some(session_id.as_str()) => {
                let prior_status = self
                    .chat
                    .queued_prompts
                    .iter()
                    .find(|item| item.request_id == request_id)
                    .map(|item| item.status.clone());
                if let Some(existing) = self
                    .chat
                    .queued_prompts
                    .iter_mut()
                    .find(|item| item.request_id == request_id)
                {
                    existing.status = status.clone();
                    existing.error = error.clone();
                    existing.action = action.clone();
                } else {
                    self.chat.queued_prompts.push(QueuedPromptInfo {
                        request_id: request_id.clone(),
                        prompt: prompt.clone(),
                        status: status.clone(),
                        error: error.clone(),
                        action: action.clone(),
                    });
                    if self.chat.queued_prompts.len() > 5 {
                        self.chat.queued_prompts.remove(0);
                    }
                }
                let pending = if action == "steer" {
                    self.chat.pending_steer_prompt.take()
                } else {
                    self.chat.pending_queue_prompt.take()
                };
                if pending.as_ref().is_some_and(|(id, _)| id != &request_id) {
                    if action == "steer" {
                        self.chat.pending_steer_prompt = pending;
                    } else {
                        self.chat.pending_queue_prompt = pending;
                    }
                } else {
                    match status.as_str() {
                        "steering" => {
                            self.chat.pending_steer_prompt = pending;
                            self.notify("Steering the current response…");
                        }
                        "steered" => {
                            if let Some((_, draft)) = pending
                                && self.chat.input.text() == draft
                            {
                                self.chat.input.clear();
                            } else if matches!(
                                prior_status.as_deref(),
                                Some("uncertain" | "sending")
                            ) && self.chat.input.text() == prompt
                            {
                                self.chat.input.clear();
                            }
                            self.notify("Prompt steered into the current response.");
                        }
                        "uncertain" => {
                            self.notify("Steer delivery is unconfirmed. Don’t resend yet.");
                        }
                        "queued" => {
                            if let Some((_, draft)) = pending
                                && self.chat.input.text() == draft
                            {
                                self.chat.input.clear();
                            } else if matches!(
                                prior_status.as_deref(),
                                Some("uncertain" | "sending")
                            ) && self.chat.input.text() == prompt
                            {
                                self.chat.input.clear();
                            }
                            self.notify("Queued for next turn.");
                        }
                        "delivered" => self.notify("Queued prompt delivered to the agent."),
                        "failed" => {
                            if self.chat.input.is_empty() {
                                self.chat
                                    .input
                                    .set(pending.map(|(_, draft)| draft).unwrap_or(prompt));
                            }
                            self.notify(format!(
                                "Prompt was not {}: {}",
                                if action == "steer" {
                                    "steered"
                                } else {
                                    "delivered"
                                },
                                error.unwrap_or_else(|| "retry required".into())
                            ));
                        }
                        _ => {
                            if action == "steer" {
                                self.chat.pending_steer_prompt = pending;
                            } else {
                                self.chat.pending_queue_prompt = pending;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ---- background requests ---------------------------------------------------

    fn fetch_snapshot(&self, session_id: String, reset: bool) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api.snapshot(&session_id).await;
            let _ = tx.send(Msg::Snapshot {
                session_id,
                reset,
                result,
            });
        });
    }

    fn fetch_sessions(&self, project_id: String, offset: usize) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api.project_sessions(&project_id, offset).await;
            let _ = tx.send(Msg::ProjectSessions {
                project_id,
                offset,
                result,
            });
        });
    }

    fn on_snapshot(
        &mut self,
        session_id: String,
        reset: bool,
        result: Result<SessionSnapshotResponse, ApiError>,
    ) {
        if self.chat.current_id.as_deref() != Some(session_id.as_str()) {
            return;
        }
        self.chat.loading = false;
        match result {
            Ok(snapshot) => {
                self.chat.running = snapshot.session.active;
                // A run that was already going when the chat was opened is past sending.
                self.chat.started = snapshot.session.active;
                if !snapshot.session.active {
                    self.chat.live.clear();
                    self.chat.stopping = false;
                }
                self.chat.total_count = snapshot.total_count;
                self.chat.messages = snapshot.messages;
                self.chat.session = Some(snapshot.session);
                if reset {
                    self.chat.scroll = 0;
                }
            }
            Err(error) => {
                let unopened = self.chat.session.is_none();
                if unopened {
                    // A remembered chat that no longer opens must not strand the user.
                    self.chat = Chat::default();
                    self.config.last_session_id = None;
                    self.persist();
                }
                let unauthorized = error.unauthorized();
                self.fail(error);
                if unopened && !unauthorized {
                    self.open_switcher();
                }
            }
        }
    }

    fn load_older(&mut self) {
        let Some(id) = self.chat.current_id.clone() else {
            return;
        };
        let older = self.chat.older_count();
        if older == 0 || self.chat.loading {
            self.notify("No older messages.");
            return;
        }
        self.chat.loading = true;
        let limit = older.min(MESSAGES_PAGE_SIZE);
        let start = older - limit;
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api.messages(&id, start, limit).await;
            let _ = tx.send(Msg::Older {
                session_id: id,
                result,
            });
        });
    }

    fn on_older(&mut self, session_id: String, result: Result<MessagesResponse, ApiError>) {
        if self.chat.current_id.as_deref() != Some(session_id.as_str()) {
            return;
        }
        self.chat.loading = false;
        match result {
            Ok(page) => {
                let mut merged: Vec<ChatMessage> = page
                    .messages
                    .into_iter()
                    .filter(|message| {
                        self.chat
                            .messages
                            .iter()
                            .all(|known| known.id != message.id)
                    })
                    .collect();
                merged.append(&mut self.chat.messages);
                self.chat.messages = merged;
                self.chat.total_count = page.total_count;
            }
            Err(error) => self.fail(error),
        }
    }

    fn on_projects(&mut self, result: Result<Vec<ProjectSummary>, ApiError>) {
        let Some(switcher) = &mut self.switcher else {
            return;
        };
        let projects = match result {
            Ok(projects) => projects,
            Err(error) if error.unauthorized() => return self.session_expired(),
            Err(error) => {
                switcher.projects = Load::Failed(error.message);
                switcher.clamp();
                return;
            }
        };
        let mut nodes: Vec<ProjectNode> = projects.into_iter().map(ProjectNode::new).collect();
        // Start with the project of the open chat expanded: switching within it is the common case.
        let mut to_load = None;
        if let Some(path) = self
            .chat
            .session
            .as_ref()
            .map(|session| session.project_path.as_str())
            && let Some(node) = nodes.iter_mut().find(|node| node.project.path == path)
        {
            node.expanded = true;
            node.loading = true;
            to_load = Some(node.project.id.clone());
        }
        switcher.projects = Load::Ready(nodes);
        switcher.clamp();
        if let Some(project_id) = to_load {
            self.fetch_sessions(project_id, 0);
        }
    }

    // ---- opening and sending -----------------------------------------------------

    fn open_switcher(&mut self) {
        self.switcher = Some(Switcher::new());
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn({
            let (api, tx) = (api.clone(), tx.clone());
            async move {
                let _ = tx.send(Msg::Pinned(api.pinned_sessions().await));
            }
        });
        tokio::spawn(async move {
            let _ = tx.send(Msg::Projects(api.projects().await));
        });
    }

    fn open_session(&mut self, session_id: String) {
        self.command_ui = CommandUi::default();
        self.switcher = None;
        if let Some(previous_id) = self.chat.current_id.clone().filter(|id| id != &session_id) {
            for interaction in self
                .interactions
                .iter_mut()
                .filter(|entry| entry.session_id == previous_id)
            {
                if matches!(
                    interaction.status,
                    InteractionStatus::Pending | InteractionStatus::Answering
                ) {
                    interaction.status = InteractionStatus::Uncertain;
                    interaction.message = Some("This chat is not selected. Reopen it to verify the live request before responding.".into());
                }
            }
        }
        let show_tools = self.chat.show_tools;
        self.chat = Chat::opening(session_id.clone());
        self.chat.show_tools = show_tools;
        self.config.last_session_id = Some(session_id.clone());
        if let Some(profile) =
            self.config.server_profiles.iter_mut().find(|profile| {
                normalize_base_url(&profile.url) == normalize_base_url(self.api.base())
            })
        {
            profile.last_session_id = Some(session_id.clone());
        }
        self.persist();
        self.subscribe_workspaces();
        self.fetch_snapshot(session_id, true);
    }

    fn send_prompt(&mut self) {
        self.send_prompt_checked(false);
    }

    fn steer_prompt(&mut self) {
        let Some(session) = self.chat.session.clone() else {
            self.notify("Open a chat first (Ctrl+K).");
            return;
        };
        if !self.chat.running || !self.chat.started || self.chat.stopping {
            self.notify("Steering is available only while a response is running.");
            return;
        }
        if !matches!(session.provider.as_str(), "codex" | "claude") {
            self.notify("Steering is currently supported only for Codex and Claude chats.");
            return;
        }
        if self
            .chat
            .queued_prompts
            .iter()
            .any(|item| item.status == "uncertain" || item.status == "sending")
        {
            self.notify("A previous prompt delivery is unconfirmed. Don’t resend yet.");
            return;
        }
        let prompt = self.chat.input.text().trim().to_string();
        if prompt.is_empty() {
            self.notify("Enter a prompt to steer the response.");
            return;
        }
        let request_id = format!("tui-steer-{}", Utc::now().timestamp_micros());
        if !self.send_ws(WsClientCommand::SteerSessionPrompt {
            request: SteerSessionPromptRequest {
                request_id: request_id.clone(),
                session_id: session.id,
                prompt: prompt.clone(),
            },
        }) {
            self.notify("Not connected; steer was not sent.");
            return;
        }
        self.chat.pending_steer_prompt = Some((request_id, prompt));
        self.notify("Sending steer request…");
    }

    fn send_prompt_checked(&mut self, validated: bool) {
        let prompt = self.chat.input.text().trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let Some(session) = self.chat.session.clone() else {
            self.notify("Open a chat first (Ctrl+K).");
            return;
        };
        if !validated && iowb_protocol::leading_chat_command(&prompt).is_some() {
            self.prepare_command(prompt);
            return;
        }
        if self.chat.running {
            if !self.chat.started || self.chat.stopping {
                self.notify("Wait until the response starts before queueing a follow-up.");
                return;
            }
            if self
                .chat
                .queued_prompts
                .iter()
                .any(|item| item.status == "uncertain")
            {
                self.notify("Queue status is unconfirmed. Wait for reconnection before retrying.");
                return;
            }
            let request_id = format!("tui-queue-{}", Utc::now().timestamp_micros());
            let command = WsClientCommand::QueueSessionPrompt {
                request: QueueSessionPromptRequest {
                    request_id: request_id.clone(),
                    provider: session.provider,
                    runtime: session.runtime,
                    project_path: session.project_path.clone(),
                    prompt: prompt.clone(),
                    session_id: session.id.clone(),
                    model: session.model.clone(),
                    effort: session.effort.clone(),
                    effort_override: None,
                    mode: session.mode.clone(),
                    thinking: session.thinking,
                    fast: session.fast,
                },
            };
            if !self.send_ws(command) {
                self.notify("Not connected; prompt was not queued.");
                return;
            }
            self.chat.pending_queue_prompt = Some((request_id, prompt));
            self.notify("Adding prompt to next-turn queue…");
            return;
        }
        let request_id = format!("tui-{}", Utc::now().timestamp_micros());
        let command = WsClientCommand::StartSession {
            provider: session.provider,
            request_id: Some(request_id.clone()),
            runtime: session.runtime,
            project_path: session.project_path.clone(),
            prompt: prompt.clone(),
            session_id: Some(session.id.clone()),
            model: session.model.clone(),
            effort: session.effort.clone(),
            effort_override: None,
            mode: session.mode.clone(),
            thinking: session.thinking,
            fast: session.fast,
        };
        if !self.send_ws(command) {
            self.notify("Not connected to the server yet.");
            return;
        }
        self.chat.request_id = Some(request_id);
        self.chat.pending_prompt = Some(prompt.clone());
        self.chat.messages.push(ChatMessage {
            id: format!("local-{}", self.chat.total_count),
            role: MessageRole::User,
            content: prompt,
            timestamp: Utc::now(),
            metadata: serde_json::Value::Null,
        });
        self.chat.total_count += 1;
        self.chat.input.clear();
        self.chat.live.clear();
        self.chat.running = true;
        self.chat.started = false;
        self.chat.stopping = false;
        self.chat.scroll = 0;
    }

    fn abort(&mut self) {
        let Some(session) = self.chat.session.clone().filter(|_| self.chat.running) else {
            self.notify("Nothing is running.");
            return;
        };
        if self.chat.stopping {
            self.notify("Already stopping…");
            return;
        }
        self.send_ws(WsClientCommand::AbortSession {
            provider: session.provider,
            session_id: session.id,
        });
        self.chat.stopping = true;
    }

    // ---- keys ------------------------------------------------------------------------

    fn handle_paste(&mut self, text: &str) {
        if self.screen == Screen::Chat
            && let Some(prompt) = &mut self.workspace_prompt
        {
            prompt
                .input
                .insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
            return;
        }
        if self.screen == Screen::Chat && self.section == Section::Terminal {
            let bracketed = self
                .terminal
                .focused_parser_mut()
                .is_some_and(|parser| parser.screen().bracketed_paste());
            let mut bytes = Vec::new();
            if bracketed {
                bytes.extend_from_slice(b"\x1b[200~");
            }
            bytes.extend_from_slice(text.as_bytes());
            if bracketed {
                bytes.extend_from_slice(b"\x1b[201~");
            }
            self.send_terminal_input(&bytes);
            return;
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.screen {
            Screen::Login if !self.login.busy => {
                let line = text.lines().next().unwrap_or("");
                match &mut self.login.editor {
                    Some(editor) => {
                        editor.cell().push_str(line);
                        editor.error = None;
                    }
                    None => {
                        if let Some(field) = self.login.field() {
                            field.push_str(line);
                        }
                    }
                }
            }
            Screen::Chat => match &mut self.switcher {
                Some(switcher) => {
                    switcher.filter.push_str(text.lines().next().unwrap_or(""));
                    switcher.clamp();
                }
                None if self.rewind.is_some() => {}
                None if self.answering_interaction_id.is_some() => {
                    self.interaction_answer_input.insert(&text)
                }
                None => self.chat.input.insert(&text),
            },
            Screen::Login => {}
        }
    }

    /// The wheel scrolls the chat when nothing is drawn over it.
    fn handle_wheel(&mut self, up: bool) {
        if self.screen == Screen::Chat && self.section == Section::Terminal {
            self.terminal_scrollback(up);
            return;
        }
        if self.screen != Screen::Chat || self.rewind.is_some() || self.switcher.is_some() {
            return;
        }
        if self.section != Section::Projects {
            return;
        }
        if up {
            self.page_up(WHEEL_LINES);
        } else {
            self.scroll_down(WHEEL_LINES);
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let terminal_help_key = self.section == Section::Terminal
            && key.code == KeyCode::F(1)
            && key
                .modifiers
                .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        if ctrl && key.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if self.screen == Screen::Chat {
            if self.help_open {
                match key.code {
                    KeyCode::Esc | KeyCode::F(1) | KeyCode::Char('?') => {
                        self.help_open = false;
                        self.help_scroll = 0;
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.help_scroll = self.help_scroll.saturating_sub(1)
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.help_scroll = self.help_scroll.saturating_add(1)
                    }
                    KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(8),
                    KeyCode::PageDown => self.help_scroll = self.help_scroll.saturating_add(8),
                    KeyCode::Home => self.help_scroll = 0,
                    _ => {}
                }
                if let Some(section) = Section::from_key(key) {
                    self.switch_section(section);
                }
                return;
            }
            if key.code == KeyCode::F(1) && (self.section != Section::Terminal || terminal_help_key)
            {
                self.help_open = true;
                self.help_scroll = 0;
                return;
            }
            if key.code == KeyCode::Char('?')
                && self.section != Section::Projects
                && !self.section_text_focus
            {
                self.help_open = true;
                self.help_scroll = 0;
                return;
            }
            if let Some(section) = Section::from_key(key) {
                self.switch_section(section);
                return;
            }
            if ctrl && key.code == KeyCode::Char('p') {
                self.projects_panel_open = !self.projects_panel_open;
                if self.projects_panel_open && !self.workspace.page(Section::Projects).loaded {
                    self.load_section(Section::Projects);
                }
                return;
            }
        }
        if self.workspace_prompt.is_some() {
            return self.workspace_prompt_key(key);
        }
        if self.gateway_confirm.is_some() {
            return self.gateway_confirm_key(key);
        }
        if self.workspace_confirm.is_some() {
            return self.workspace_confirm_key(key);
        }
        match self.screen {
            Screen::Login => self.login_key(key),
            Screen::Chat if self.rewind.is_some() => self.rewind_key(key),
            Screen::Chat if self.switcher.is_some() => self.switcher_key(key),
            Screen::Chat if self.section == Section::Projects && self.projects_panel_open => {
                self.workspace_key(key)
            }
            Screen::Chat if self.section == Section::Projects => self.chat_key(key),
            Screen::Chat if self.section == Section::Terminal => self.terminal_key(key),
            Screen::Chat => self.workspace_key(key),
        }
    }

    fn switch_section(&mut self, section: Section) {
        self.section = section;
        self.help_scroll = 0;
        self.section_text_focus = self.workspace_prompt.is_some()
            || self.workspace_confirm.is_some()
            || self.gateway_confirm.is_some()
            || (section == Section::Terminal && self.terminal.active_pane().is_some());
        self.switcher = None;
        self.rewind = None;
        self.esc_armed = None;
        self.notify(format!("{} · {}", section.shortcut(), section.title()));
        if section == Section::Terminal {
            self.sync_terminal_sizes();
        }
        if !self.workspace.page(section).loaded && !self.workspace.page(section).loading {
            self.load_section(section);
        }
    }

    fn load_section(&mut self, section: Section) {
        if section == Section::IoGateway {
            self.load_gateway();
            return;
        }
        let Some(route) = initial_route(section) else {
            self.workspace.finish_load(
                section,
                self.workspace.page(section).generation,
                Ok(serde_json::json!({"configured": false})),
            );
            return;
        };
        let generation = self.workspace.begin_load(section);
        let api = self.api.clone();
        let tx = self.tx.clone();
        let route = route.to_vec();
        tokio::spawn(async move {
            let segments = route;
            let refs = segments.iter().copied().collect::<Vec<_>>();
            let result = api
                .request_json::<serde_json::Value>(Method::GET, &refs, &[], None)
                .await;
            let _ = tx.send(Msg::WorkspaceData {
                section,
                generation,
                result,
            });
        });
    }

    fn gateway_home_data() -> serde_json::Value {
        let mut items = vec![
            serde_json::json!({"name":"Usage overview", "path":"/usage/mobile.json", "summary":"Lifetime usage and provider quota summary"}),
            serde_json::json!({"name":"Dashboard snapshot", "path":"/dashboard/snapshot.json", "summary":"Provider account cards and usage"}),
            serde_json::json!({"name":"Usage summary", "path":"/usage/summary.json", "summary":"Compact usage totals"}),
            serde_json::json!({"name":"Usage history", "path":"/usage/history.json", "summary":"Historical usage"}),
            serde_json::json!({"name":"Context history", "path":"/usage/context-history.json", "summary":"Context-window usage by time and model"}),
            serde_json::json!({"name":"Filtered usage", "method":"GET", "path":"/usage/filter-summary.json", "query":{"hours":24,"bucket_minutes":15,"per_model":false}, "summary":"Edit query fields to filter usage by provider, model, account, or time"}),
            serde_json::json!({"name":"Context filter options", "path":"/usage/context-filter-options.json", "summary":"Available providers, models, accounts, and context usage filters"}),
            serde_json::json!({"name":"API keys", "path":"/admin/api-keys", "summary":"Inspect managed API keys and access"}),
            serde_json::json!({"name":"Key quotas", "path":"/admin/api-keys/quotas", "summary":"Inspect managed-key quota balances"}),
            serde_json::json!({"name":"Account routing", "path":"/admin/account-routing", "summary":"Provider account routing and identity"}),
            serde_json::json!({"name":"Custom models", "path":"/custom-models.json", "summary":"Inspect custom model aliases and routes"}),
            serde_json::json!({"name":"Notification settings", "path":"/notifications/settings", "summary":"Inspect gateway notification preferences"}),
            serde_json::json!({"name":"Gateway session", "path":"/admin/session", "summary":"Admin session status"}),
            serde_json::json!({"name":"Gateway OpenAPI", "path":"/api-docs/openapi.json", "summary":"Gateway endpoint contracts"}),
            serde_json::json!({"name":"Gateway status", "path":"/health", "summary":"Health endpoint"}),
            serde_json::json!({"name":"Readiness", "path":"/ready", "summary":"Readiness endpoint"}),
            serde_json::json!({"name":"Codex reset policy and history", "path":"/admin/codex/reset-credit-automation", "summary":"Inspect automatic reset policy, account eligibility, and recent actions"}),
            serde_json::json!({"name":"Claude reset policy and history", "path":"/admin/claude/reset-credit-automation", "summary":"Inspect automatic reset policy, account eligibility, and recent actions"}),
        ];

        // These are the provider-qualified account and quota routes loaded by
        // the mobile dashboard. Older gateways may return 404 for a provider;
        // each route is loaded independently so that does not hide other data.
        for (provider, account_path, quota_path) in [
            ("Codex", "/dashboard.json", "/quota.json"),
            ("Antigravity", "/agw/accounts.json", "/agw/quota.json"),
            ("Gemini", "/gemini/accounts.json", "/gemini/quota.json"),
            ("Qwen", "/qwen/accounts.json", "/qwen/quota.json"),
            (
                "DeepSeek",
                "/deepseek/accounts.json",
                "/deepseek/quota.json",
            ),
            ("Grok", "/grok/accounts.json", "/grok/quota.json"),
            ("MiniMax", "/minimax/accounts.json", "/minimax/quota.json"),
            ("Copilot", "/copilot/accounts.json", "/copilot/quota.json"),
            ("Claude", "/claude/accounts.json", "/claude/quota.json"),
            ("GLM", "/glm/accounts.json", "/glm/quota.json"),
            (
                "Compatible",
                "/compatible/accounts.json",
                "/compatible/quota.json",
            ),
        ] {
            items.push(serde_json::json!({
                "name": format!("{provider} accounts"),
                "path": account_path,
                "summary": "Provider-specific account records; inspect identity before editing"
            }));
            items.push(serde_json::json!({
                "name": format!("{provider} quota"),
                "path": quota_path,
                "summary": "Provider-specific quota and reset availability"
            }));
        }

        // Provider sign-in is a gateway workflow. The TUI exposes the same
        // start/status routes and the credential toggles; the returned JSON or
        // OpenAPI document explains provider-specific challenge fields.
        for (provider, start_path, status_path) in [
            ("Codex", "/login/codex/start", None),
            ("Antigravity", "/login/antigravity/start", None),
            ("Gemini", "/login/gemini/start", None),
            ("Qwen", "/login/qwen/start", Some("/login/qwen/status")),
            ("DeepSeek", "/login/deepseek/start", None),
            ("Grok", "/login/grok/start", Some("/login/grok/status")),
            ("MiniMax", "/login/minimax/start", None),
            ("Copilot", "/login/copilot/start", None),
            ("Claude", "/login/claude/start", None),
            ("GLM", "/login/glm/start", None),
            ("Compatible", "/login/compatible/start", None),
        ] {
            let submit_path = start_path.replace("/start", "/submit");
            items.push(serde_json::json!({
                "name": format!("{provider} account sign-in"),
                "method": "POST",
                "path": start_path,
                "body": {},
                "summary": "Start the provider sign-in flow; complete any browser or challenge step outside the TUI",
                "requestHelp": "Edit provider-specific input using the Gateway OpenAPI document. The response may contain a browser URL or challenge; open it outside the TUI and inspect the provider account before retrying."
            }));
            items.push(serde_json::json!({
                "name": format!("{provider} account sign-in submit"),
                "method": "POST",
                "path": submit_path,
                "body": {},
                "summary": "Submit a provider challenge or authorization result",
                "requestHelp": "Fill the provider-specific challenge fields from the Gateway OpenAPI document. The TUI does not store provider tokens in its local config."
            }));
            if let Some(status_path) = status_path {
                items.push(serde_json::json!({
                    "name": format!("{provider} sign-in status"),
                    "path": status_path,
                    "summary": "Check the active provider sign-in challenge"
                }));
            }
        }

        // These are request templates, not direct actions. Enter opens an
        // editable request; every non-GET request then gets a separate
        // confirmation before it reaches the gateway.
        for (name, path, body, summary) in [
            (
                "Create API key",
                "/admin/api-keys/create",
                serde_json::json!({"access":{"all":true,"providers":[]}}),
                "Optional label; the returned plain-text key is shown once",
            ),
            (
                "Update API key access",
                "/admin/api-keys/access",
                serde_json::json!({"id":"","access":{"all":true,"providers":[]}}),
                "Set a key id and review its access policy before sending",
            ),
            (
                "Revoke API key",
                "/admin/api-keys/revoke",
                serde_json::json!({"id":""}),
                "Revocation is irreversible and requires confirmation",
            ),
            (
                "Set account priority",
                "/admin/account-routing/priority",
                serde_json::json!({"provider":"codex","account":"","priority":true}),
                "Use the provider-qualified routing account key",
            ),
            (
                "Save custom model",
                "/custom-models/save",
                serde_json::json!({"alias":"","display_name":"","enabled":true,"steps":[]}),
                "Define enabled provider targets and fallback steps",
            ),
            (
                "Delete custom model",
                "/custom-models/delete",
                serde_json::json!({"alias":""}),
                "Deletion requires confirmation",
            ),
            (
                "Refresh provider models",
                "/models/refresh",
                serde_json::json!({}),
                "Refresh the models reported by configured providers",
            ),
            (
                "Toggle provider credential",
                "/credentials/toggle",
                serde_json::json!({"file_name":"","enabled":true}),
                "Set file_name from the provider account list and review the enabled value",
            ),
            (
                "Delete provider credential",
                "/credentials/delete",
                serde_json::json!({"file_name":""}),
                "Delete the selected saved provider credential after confirmation",
            ),
            (
                "Save compatible provider account",
                "/compatible/save",
                serde_json::json!({"file_name":"","label":"","service":"custom","api_key":"","base_url":"","anthropic_base_url":"","models":[]}),
                "Use the compatible provider fields documented by the gateway; credentials are sent only to the configured gateway",
            ),
            (
                "Discover compatible provider models",
                "/compatible/discover",
                serde_json::json!({"file_name":"","label":"","service":"custom","api_key":"","base_url":"","anthropic_base_url":"","models":[]}),
                "Fetch models from a compatible provider endpoint before saving the account",
            ),
            (
                "Connect Qwen Cloud quota account",
                "/compatible/qwen/connect",
                serde_json::json!({"file_name":""}),
                "Starts a Qwen Cloud quota connection for a saved compatible account",
            ),
            (
                "Disconnect Qwen Cloud quota account",
                "/compatible/qwen/disconnect",
                serde_json::json!({"file_name":""}),
                "Disconnects quota access; API inference using the saved key can continue",
            ),
            (
                "Check Qwen Cloud sign-in status",
                "/compatible/qwen/status",
                serde_json::json!({"login_id":""}),
                "Use the login_id returned by the Qwen Cloud connect request",
            ),
            (
                "Cancel Qwen Cloud sign-in",
                "/compatible/qwen/cancel",
                serde_json::json!({"login_id":""}),
                "Cancel the selected pending Qwen Cloud sign-in",
            ),
            (
                "Save Codex automatic reset policy",
                "/admin/codex/reset-credit-automation",
                serde_json::json!({"account_key":"","enabled":false,"scan_interval_minutes":30,"expiry_window_minutes":60,"final_attempt_minutes":5,"min_natural_reset_remaining_minutes":10}),
                "Saving an enabled policy may spend an eligible expiring reset allowance",
            ),
            (
                "Save Claude automatic reset policy",
                "/admin/claude/reset-credit-automation",
                serde_json::json!({"account_key":"","enabled":false,"scan_interval_minutes":30,"expiry_window_minutes":60,"final_attempt_minutes":5,"min_natural_reset_remaining_minutes":10}),
                "Saving an enabled policy may spend an eligible expiring reset allowance",
            ),
            (
                "Review Codex reset action",
                "/admin/codex/reset-credit-review",
                serde_json::json!({"account_key":"","action_id":""}),
                "Inspect the provider and gateway history before recording a manual review",
            ),
            (
                "Test notification",
                "/notifications/test",
                serde_json::Value::Null,
                "Sends a notification through the configured gateway channel",
            ),
            (
                "Test API · inference",
                "/admin/test-api",
                serde_json::json!({"model":"","prompt":"Say hello from IO Gateway TUI.","instructions":"","max_output_tokens":128}),
                "Starts inference and can consume provider usage; review the model and prompt",
            ),
        ] {
            items.push(serde_json::json!({
                "name": name,
                "method": "POST",
                "path": path,
                "body": body,
                "summary": summary,
                "requestHelp": format!("{summary}. Edit the JSON request, then confirm separately before sending.")
            }));
        }

        for (name, path, form, summary) in [
            (
                "Consume Codex reset allowance",
                "/codex/rate-limit-reset-credit/consume",
                serde_json::json!({"file_name":"","account_id":"","credit_id":""}),
                "Spends a Codex reset allowance. Recheck the account and grant before sending; an uncertain result must not be blindly retried.",
            ),
            (
                "Consume Claude reset allowance",
                "/claude/rate-limit-reset-credit/consume",
                serde_json::json!({"file_name":"","program":"","credit_id":""}),
                "Spends a Claude reset allowance. Recheck the account and grant before sending; an uncertain result must not be blindly retried.",
            ),
        ] {
            items.push(serde_json::json!({
                "name": name,
                "method": "POST",
                "path": path,
                "form": form,
                "summary": summary,
                "requestHelp": format!("{summary} Fill the exact identifiers from the provider quota response. The gateway request is form-encoded and requires a separate confirmation.")
            }));
        }

        serde_json::json!({"items": items})
    }

    fn load_gateway(&mut self) {
        let generation = self.workspace.begin_load(Section::IoGateway);
        {
            let page = self.workspace.page_mut(Section::IoGateway);
            let data = Self::gateway_home_data();
            let count = workspace_items(Section::IoGateway, Some(&data)).len();
            page.data = Some(data);
            page.loaded = true;
            page.detail = None;
            page.detail_title = None;
            page.selected = page.selected.min(count.saturating_sub(1));
        }
        if self
            .config
            .io_gateway_url
            .as_deref()
            .is_none_or(str::is_empty)
        {
            let page = self.workspace.page_mut(Section::IoGateway);
            page.loading = false;
            page.error = None;
            page.detail = Some(serde_json::json!({
                "status": "not_configured",
                "message": "Press n to set the IO-Gateway service URL."
            }));
            page.detail_title = Some("IO-Gateway connection".into());
            return;
        }
        self.gateway_send(
            Method::GET,
            "/admin/session".into(),
            Vec::new(),
            None,
            GatewayEffect::Status { generation },
        );
    }

    fn gateway_send(
        &mut self,
        method: Method,
        path: String,
        query: Vec<(String, String)>,
        body: Option<serde_json::Value>,
        effect: GatewayEffect,
    ) {
        let Some(base) = self.config.io_gateway_url.clone() else {
            self.notify("Set an IO-Gateway URL first (n). No Workbench bearer token is used here.");
            return;
        };
        {
            let page = self.workspace.page_mut(Section::IoGateway);
            page.loading = true;
            page.error = None;
        }
        let cookie = self.gateway_cookie.clone();
        let key = self.gateway_admin_api_key.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = match GatewayApi::new(&base, cookie, key) {
                Ok(api) => {
                    let form = body
                        .as_ref()
                        .and_then(|value| value.get("_iowb_gateway_form"))
                        .and_then(serde_json::Value::as_object)
                        .map(|form| {
                            form.iter()
                                .map(|(key, value)| {
                                    (
                                        key.clone(),
                                        value
                                            .as_str()
                                            .map(str::to_string)
                                            .unwrap_or_else(|| value.to_string()),
                                    )
                                })
                                .collect::<Vec<_>>()
                        });
                    if let Some(form) = form {
                        api.request_form(method, &path, &query, &form).await
                    } else {
                        api.request(method, &path, &query, body).await
                    }
                }
                Err(error) => Err(error),
            };
            let _ = tx.send(Msg::GatewayAction { effect, result });
        });
    }

    fn gateway_request(
        &mut self,
        method: Method,
        path: String,
        query: Vec<(String, String)>,
        body: Option<serde_json::Value>,
        title: String,
    ) {
        let generation = self.workspace.begin_load(Section::IoGateway);
        self.gateway_send(
            method,
            path,
            query,
            body,
            GatewayEffect::Detail { title, generation },
        );
    }

    fn on_gateway_action(
        &mut self,
        effect: GatewayEffect,
        result: Result<GatewayReply, GatewayError>,
    ) {
        let generation = match &effect {
            GatewayEffect::Status { generation } | GatewayEffect::Detail { generation, .. } => {
                *generation
            }
        };
        if generation != self.workspace.page(Section::IoGateway).generation {
            return;
        }
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                let page = self.workspace.page_mut(Section::IoGateway);
                page.loading = false;
                page.error = Some(error.message.clone());
                if error.outcome_unknown {
                    self.notify(
                        "IO-Gateway mutation outcome is unknown. Refresh gateway state before retrying.",
                    );
                } else if error.status == Some(401) || error.status == Some(403) {
                    self.notify("IO-Gateway admin authentication is needed. Press l to sign in.");
                }
                return;
            }
        };
        if let Some(cookie) = reply.cookie {
            self.gateway_cookie = Some(cookie);
        }
        match effect {
            GatewayEffect::Status { generation } => {
                let session_required = reply
                    .body
                    .get("enabled")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                    && reply
                        .body
                        .get("authenticated")
                        .and_then(serde_json::Value::as_bool)
                        == Some(false);
                {
                    let page = self.workspace.page_mut(Section::IoGateway);
                    page.loading = false;
                    page.error = None;
                    page.detail = Some(reply.body);
                    page.detail_title = Some("Admin session".into());
                }
                if session_required {
                    self.notify("Gateway sign-in is required. Press l and enter the current OTP.");
                    return;
                }
                self.gateway_send(
                    Method::GET,
                    "/usage/mobile.json".into(),
                    vec![
                        ("hours".into(), "24".into()),
                        ("bucket_minutes".into(), "15".into()),
                        ("per_model".into(), "false".into()),
                    ],
                    None,
                    GatewayEffect::Detail {
                        title: "Usage overview".into(),
                        generation,
                    },
                );
            }
            GatewayEffect::Detail { title, .. } => {
                let new_key = title == "New IO-Gateway API key · copy now";
                {
                    let page = self.workspace.page_mut(Section::IoGateway);
                    page.loading = false;
                    page.error = None;
                    page.detail = Some(reply.body);
                    page.detail_title = Some(title);
                }
                if new_key {
                    self.notify("New IO-Gateway API key shown once. Copy it now; leaving this result clears it from the view.");
                }
            }
        }
    }

    fn on_workspace_data(
        &mut self,
        section: Section,
        generation: u64,
        result: Result<serde_json::Value, ApiError>,
    ) {
        if let Err(error) = &result
            && error.unauthorized()
        {
            return self.session_expired();
        }
        if section == Section::Notifications
            && self.workspace.page(Section::Notifications).generation != generation
        {
            return;
        }
        match result {
            Ok(data) => {
                if section == Section::Notifications {
                    self.observe_notifications(&data);
                }
                if section == Section::Terminal {
                    match serde_json::from_value::<iowb_protocol::TerminalWorkspaceResponse>(
                        data.clone(),
                    ) {
                        Ok(workspace) => self.on_terminal_workspace(Ok(workspace)),
                        Err(error) => {
                            self.terminal.loading = false;
                            self.terminal.error = Some(format!(
                                "The terminal workspace response was invalid: {error}"
                            ));
                        }
                    }
                    self.workspace.finish_load(section, generation, Ok(data));
                    return;
                }
                self.workspace.finish_load(section, generation, Ok(data));
            }
            Err(error) => {
                let message = error.message.clone();
                self.workspace
                    .finish_load(section, generation, Err(message.clone()));
                if section == Section::Terminal {
                    self.terminal.loading = false;
                    self.terminal.error = Some(message);
                }
            }
        }
    }

    fn observe_notifications(&mut self, data: &serde_json::Value) {
        let Some(items) = data
            .get("notifications")
            .and_then(serde_json::Value::as_array)
        else {
            return;
        };
        if !self.notifications_initialized {
            self.notified_notification_ids
                .extend(items.iter().filter_map(|item| {
                    item.get("id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                }));
            self.notifications_initialized = true;
            return;
        }
        let mut alerts = Vec::new();
        for item in items {
            let Some(id) = item
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            let unread = item.get("readAt").is_none_or(serde_json::Value::is_null);
            let first_seen = self.notified_notification_ids.insert(id);
            if first_seen && unread && self.config.desktop_notifications {
                let title = item
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("Workbench notification")
                    .to_string();
                let summary = item
                    .get("summary")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("A new report is available in the Workbench inbox.")
                    .to_string();
                alerts.push((title, summary));
            }
        }
        for (title, summary) in alerts {
            send_desktop_notification(title, summary);
        }
    }

    fn on_workspace_action(
        &mut self,
        section: Section,
        effect: WorkspaceActionEffect,
        result: Result<serde_json::Value, ApiError>,
    ) {
        if let Err(error) = &result
            && error.unauthorized()
        {
            return self.session_expired();
        }
        match result {
            Ok(data) => match effect {
                WorkspaceActionEffect::Refresh => {
                    self.notify("Request completed. Refreshing this section…");
                    self.load_section(section);
                }
                WorkspaceActionEffect::ReloadGit => {
                    self.load_git_status();
                }
                WorkspaceActionEffect::ReloadDatabaseTable => {
                    let offset = self
                        .workspace
                        .page(Section::Database)
                        .scope
                        .as_ref()
                        .and_then(|scope| scope.get("offset"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0) as usize;
                    self.load_database_table(offset);
                }
                WorkspaceActionEffect::Detail(title) => {
                    let page = self.workspace.page_mut(section);
                    page.loading = false;
                    page.error = None;
                    page.detail = Some(data);
                    page.detail_title = Some(title);
                    page.selected = 0;
                    page.detail_scroll = 0;
                    if page.detail_title.as_deref() == Some("New API key · copy now") {
                        self.notify("New API key is shown once. Copy it now; leaving this result clears it from the view.");
                    }
                }
                WorkspaceActionEffect::ReloadFiles => {
                    let page = self.workspace.page_mut(section);
                    page.loading = false;
                    page.error = None;
                    page.detail = None;
                    page.detail_title = None;
                    if section == Section::Projects {
                        self.project_files_action(None);
                    } else {
                        self.load_section(section);
                    }
                }
                WorkspaceActionEffect::ReloadSettings { endpoint, title } => {
                    let (segments, query) = if endpoint == "mobile-overview-agents" {
                        (
                            vec!["api".into(), "settings".into(), "mobile-overview".into()],
                            vec![("section".into(), "agents".into())],
                        )
                    } else {
                        (vec!["api".into(), "settings".into(), endpoint], Vec::new())
                    };
                    self.workspace_request(
                        Section::Settings,
                        Method::GET,
                        segments,
                        query,
                        None,
                        WorkspaceActionEffect::Detail(title),
                    );
                }
            },
            Err(error) => {
                let page = self.workspace.page_mut(section);
                page.loading = false;
                page.error = Some(error.message.clone());
                self.notify(error.message);
            }
        }
    }

    fn workspace_request(
        &mut self,
        section: Section,
        method: Method,
        segments: Vec<String>,
        query: Vec<(String, String)>,
        body: Option<serde_json::Value>,
        effect: WorkspaceActionEffect,
    ) {
        let page = self.workspace.page_mut(section);
        page.loading = true;
        page.error = None;
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let refs = segments.iter().map(String::as_str).collect::<Vec<_>>();
            let query_refs = query
                .iter()
                .map(|(key, value)| (key.as_str(), value.clone()))
                .collect::<Vec<_>>();
            let result = api.request_json(method, &refs, &query_refs, body).await;
            let _ = tx.send(Msg::WorkspaceAction {
                section,
                effect,
                result,
            });
        });
    }

    fn workspace_prompt_key(&mut self, key: KeyEvent) {
        let Some(mut prompt) = self.workspace_prompt.take() else {
            return;
        };
        if matches!(
            &prompt.kind,
            WorkspacePromptKind::GatewayConfigure
                | WorkspacePromptKind::GatewayLogin
                | WorkspacePromptKind::GatewayRequest
                | WorkspacePromptKind::ProjectFileSearch
                | WorkspacePromptKind::ProjectFileUpload { .. }
                | WorkspacePromptKind::ProjectFileDownload { .. }
                | WorkspacePromptKind::GitApiRequest
                | WorkspacePromptKind::GitBranchCreate { .. }
                | WorkspacePromptKind::GitBranchRename { .. }
                | WorkspacePromptKind::DatabaseTableOptions
                | WorkspacePromptKind::DatabasePaste
                | WorkspacePromptKind::DatabaseApiRequest
                | WorkspacePromptKind::DatabaseExport { .. }
                | WorkspacePromptKind::DatabaseImport { .. }
                | WorkspacePromptKind::DocumentationSearch
                | WorkspacePromptKind::ServerProfileCreate
                | WorkspacePromptKind::ServerProfileEdit { .. }
                | WorkspacePromptKind::EditorReplace { .. }
                | WorkspacePromptKind::EditorGotoLine { .. }
        ) {
            return self.special_prompt_key(key, prompt);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if matches!(&prompt.kind, WorkspacePromptKind::WriteFile { .. })
            && ctrl
            && key.code == KeyCode::Char('f')
        {
            self.open_workspace_prompt(
                "Search and replace in file",
                "Enter exact text as JSON. Replacement applies to every match in the unsaved editor buffer.",
                "{\n  \"find\": \"\",\n  \"replace\": \"\"\n}".into(),
                WorkspacePromptKind::EditorReplace {
                    original: Box::new(prompt),
                },
            );
            return;
        }
        if matches!(&prompt.kind, WorkspacePromptKind::WriteFile { .. })
            && ctrl
            && key.code == KeyCode::Char('g')
        {
            self.open_workspace_prompt(
                "Go to line",
                "Enter a one-based line number. The cursor moves to the start of that line.",
                "1".into(),
                WorkspacePromptKind::EditorGotoLine {
                    original: Box::new(prompt),
                },
            );
            return;
        }
        match key.code {
            KeyCode::Esc => {
                self.section_text_focus = false;
                return;
            }
            KeyCode::Enter => {
                let text = prompt.input.text().trim().to_string();
                let (method, segments, query, body, effect) = match &prompt.kind {
                    WorkspacePromptKind::Sql { connection_id } => (
                        Method::POST,
                        vec![
                            "api".into(),
                            "database".into(),
                            "connections".into(),
                            connection_id.to_string(),
                            "query".into(),
                        ],
                        Vec::new(),
                        Some(
                            serde_json::to_value(DatabaseQueryRequest {
                                sql: text,
                                database_name: self
                                    .workspace
                                    .page(Section::Database)
                                    .scope
                                    .as_ref()
                                    .and_then(|scope| scope.get("databaseName"))
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                                schema_name: self
                                    .workspace
                                    .page(Section::Database)
                                    .scope
                                    .as_ref()
                                    .and_then(|scope| scope.get("schemaName"))
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                                max_rows: None,
                            })
                            .expect("database query request serializes"),
                        ),
                        WorkspaceActionEffect::Detail("Query result".into()),
                    ),
                    WorkspacePromptKind::WriteFile { project_ref, path } => (
                        Method::PUT,
                        vec![
                            "api".into(),
                            "projects".into(),
                            project_ref.clone(),
                            "file".into(),
                        ],
                        Vec::new(),
                        Some(serde_json::json!({"filePath": path, "content": text})),
                        WorkspaceActionEffect::ReloadFiles,
                    ),
                    WorkspacePromptKind::GitCommit {
                        project_ref,
                        files,
                        expected_head,
                        expected_target_ref,
                        expected_index_tree,
                    } => (
                        Method::POST,
                        vec!["api".into(), "git".into(), "commit".into()],
                        Vec::new(),
                        Some(serde_json::json!({
                            "project": project_ref,
                            "message": text,
                            "files": files,
                            "expectedHead": expected_head,
                            "expectedTargetRef": expected_target_ref,
                            "expectedIndexTree": expected_index_tree,
                        })),
                        WorkspaceActionEffect::Detail("Git commit result".into()),
                    ),
                    WorkspacePromptKind::GatewayConfigure
                    | WorkspacePromptKind::GatewayLogin
                    | WorkspacePromptKind::GatewayRequest
                    | WorkspacePromptKind::ProjectFileSearch
                    | WorkspacePromptKind::ProjectFileUpload { .. }
                    | WorkspacePromptKind::ProjectFileDownload { .. }
                    | WorkspacePromptKind::GitApiRequest
                    | WorkspacePromptKind::GitBranchCreate { .. }
                    | WorkspacePromptKind::GitBranchRename { .. }
                    | WorkspacePromptKind::DatabaseTableOptions
                    | WorkspacePromptKind::DatabasePaste
                    | WorkspacePromptKind::DatabaseApiRequest
                    | WorkspacePromptKind::DatabaseExport { .. }
                    | WorkspacePromptKind::DatabaseImport { .. }
                    | WorkspacePromptKind::DocumentationSearch
                    | WorkspacePromptKind::ServerProfileCreate
                    | WorkspacePromptKind::ServerProfileEdit { .. }
                    | WorkspacePromptKind::EditorReplace { .. }
                    | WorkspacePromptKind::EditorGotoLine { .. } => {
                        unreachable!("gateway prompts are handled before Workbench request prompts")
                    }
                    WorkspacePromptKind::JsonRequest {
                        method,
                        segments,
                        query,
                        effect,
                    } => {
                        let mut body = match serde_json::from_str::<serde_json::Value>(&text) {
                            Ok(body) => body,
                            Err(error) => {
                                self.notify(format!("Enter valid JSON: {error}"));
                                self.workspace_prompt = Some(prompt);
                                self.section_text_focus = true;
                                return;
                            }
                        };
                        let connection_input_route = self.section == Section::Database
                            && ((method == &Method::POST
                                && segments.iter().map(String::as_str).collect::<Vec<_>>()
                                    == ["api", "database", "connections"])
                                || (method == &Method::PUT
                                    && segments.len() == 4
                                    && segments[..3]
                                        .iter()
                                        .map(String::as_str)
                                        .collect::<Vec<_>>()
                                        == ["api", "database", "connections"]));
                        if connection_input_route {
                            let connection =
                                match serde_json::from_value::<DatabaseConnectionInput>(body) {
                                    Ok(connection) => connection,
                                    Err(error) => {
                                        self.notify(format!(
                                            "Enter a valid database connection profile: {error}"
                                        ));
                                        self.workspace_prompt = Some(prompt);
                                        self.section_text_focus = true;
                                        return;
                                    }
                                };
                            body = serde_json::to_value(connection)
                                .expect("database connection request serializes");
                        }
                        if segments.last().map(String::as_str) == Some("notification-preferences")
                            && let (Some(target), Some(original)) = (
                                body.as_object_mut(),
                                self.workspace
                                    .page(Section::Settings)
                                    .detail
                                    .as_ref()
                                    .and_then(|detail| detail.get("preferences")),
                            )
                        {
                            for (parent, field) in
                                [("telegram", "botToken"), ("googleChat", "webhookUrl")]
                            {
                                if let Some(value) = original
                                    .get(parent)
                                    .and_then(|value| value.get(field))
                                    .filter(|value| !value.is_null())
                                {
                                    target
                                        .entry(parent)
                                        .or_insert_with(|| serde_json::json!({}));
                                    if let Some(object) = target
                                        .get_mut(parent)
                                        .and_then(serde_json::Value::as_object_mut)
                                    {
                                        object.entry(field).or_insert_with(|| value.clone());
                                    }
                                }
                            }
                        }
                        (
                            method.clone(),
                            segments.clone(),
                            query.clone(),
                            Some(body),
                            effect.clone(),
                        )
                    }
                };
                self.section_text_focus = false;
                self.workspace_request(self.section, method, segments, query, body, effect);
                return;
            }
            KeyCode::Char('j') if ctrl => prompt.input.insert("\n"),
            KeyCode::Char('u') if ctrl => prompt.input.clear(),
            KeyCode::Char('w') if ctrl => prompt.input.delete_word_left(),
            KeyCode::Left => prompt.input.left(),
            KeyCode::Right => prompt.input.right(),
            KeyCode::Up => {
                prompt.input.up(80);
            }
            KeyCode::Down => {
                prompt.input.down(80);
            }
            KeyCode::Home => prompt.input.line_start(),
            KeyCode::End => prompt.input.line_end(),
            KeyCode::Backspace => prompt.input.backspace(),
            KeyCode::Delete => prompt.input.delete(),
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                prompt.input.insert(&ch.to_string())
            }
            _ => {}
        }
        self.workspace_prompt = Some(prompt);
    }

    fn special_prompt_key(&mut self, key: KeyEvent, mut prompt: WorkspacePrompt) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                match prompt.kind.clone() {
                    WorkspacePromptKind::EditorReplace { original }
                    | WorkspacePromptKind::EditorGotoLine { original } => {
                        self.workspace_prompt = Some(*original);
                        self.section_text_focus = true;
                        return;
                    }
                    _ => {}
                }
                self.section_text_focus = false;
                return;
            }
            KeyCode::Enter => return self.special_prompt_submit(prompt),
            KeyCode::Char('j') if ctrl => prompt.input.insert("\n"),
            KeyCode::Char('u') if ctrl => prompt.input.clear(),
            KeyCode::Char('w') if ctrl => prompt.input.delete_word_left(),
            KeyCode::Left => prompt.input.left(),
            KeyCode::Right => prompt.input.right(),
            KeyCode::Up => {
                prompt.input.up(80);
            }
            KeyCode::Down => {
                prompt.input.down(80);
            }
            KeyCode::Home => prompt.input.line_start(),
            KeyCode::End => prompt.input.line_end(),
            KeyCode::Backspace => prompt.input.backspace(),
            KeyCode::Delete => prompt.input.delete(),
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                prompt.input.insert(&ch.to_string())
            }
            _ => {}
        }
        self.workspace_prompt = Some(prompt);
    }

    fn special_prompt_submit(&mut self, prompt: WorkspacePrompt) {
        let text = prompt.input.text().trim().to_string();
        match prompt.kind.clone() {
            WorkspacePromptKind::DocumentationSearch => {
                self.settings_document_query = text;
                self.settings_documentation_open();
                self.section_text_focus = false;
            }
            WorkspacePromptKind::ServerProfileCreate => {
                let value = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(value) => value,
                    Err(error) => {
                        self.notify(format!("Enter a valid profile JSON object: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let name = value
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                let url = value
                    .get("url")
                    .and_then(serde_json::Value::as_str)
                    .map(normalize_base_url);
                let (Some(name), Some(url)) = (name, url) else {
                    self.notify("Set both profile name and url.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                };
                if !valid_server_profile_url(&url) {
                    self.notify("Use a valid http:// or https:// server URL.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                if let Some(existing) = self
                    .config
                    .server_profiles
                    .iter_mut()
                    .find(|profile| normalize_base_url(&profile.url) == url)
                {
                    existing.name = name;
                    existing.url = url;
                    self.notify("That server profile already existed; updated its label.");
                } else {
                    self.config.server_profiles.push(ServerProfile {
                        name,
                        url,
                        ..ServerProfile::default()
                    });
                    self.notify("Saved server profile locally. Select it to connect.");
                }
                self.persist();
                self.settings_profiles_open();
                self.section_text_focus = false;
            }
            WorkspacePromptKind::ServerProfileEdit { original_url } => {
                let value = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(value) => value,
                    Err(error) => {
                        self.notify(format!("Enter a valid profile JSON object: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let name = value
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                let url = value
                    .get("url")
                    .and_then(serde_json::Value::as_str)
                    .map(normalize_base_url);
                let (Some(name), Some(url)) = (name, url) else {
                    self.notify("Set both profile name and url.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                };
                if !valid_server_profile_url(&url) {
                    self.notify("Use a valid http:// or https:// server URL.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                let original_url = normalize_base_url(&original_url);
                if normalize_base_url(&self.api.base()) == original_url && url != original_url {
                    self.notify("Switch away from the active server before changing its URL.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                if self
                    .config
                    .server_profiles
                    .iter()
                    .any(|profile| normalize_base_url(&profile.url) == url && url != original_url)
                {
                    self.notify("A profile for that server URL already exists.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                if let Some(profile) = self
                    .config
                    .server_profiles
                    .iter_mut()
                    .find(|profile| normalize_base_url(&profile.url) == original_url)
                {
                    let changed_server = normalize_base_url(&profile.url) != url;
                    profile.name = name;
                    profile.url = url;
                    if changed_server {
                        profile.token = None;
                        profile.headers.clear();
                        profile.last_session_id = None;
                    }
                }
                self.persist();
                self.settings_profiles_open();
                self.section_text_focus = false;
            }
            WorkspacePromptKind::GatewayConfigure => {
                match GatewayApi::normalize_base_url(&text) {
                    Ok(url) => {
                        if self.config.io_gateway_url.as_deref() != Some(url.as_str()) {
                            self.gateway_cookie = None;
                            self.gateway_admin_api_key = None;
                        }
                        self.config.io_gateway_url = Some(url);
                        self.persist();
                        self.section_text_focus = false;
                        self.notify("IO-Gateway URL saved locally; gateway credentials remain session-only.");
                        self.load_gateway();
                    }
                    Err(error) => {
                        self.notify(error.message);
                        self.workspace_prompt = Some(WorkspacePrompt {
                            input: {
                                let mut input = prompt.input.clone();
                                input.set(text);
                                input
                            },
                            ..prompt
                        });
                        self.section_text_focus = true;
                    }
                }
            }
            WorkspacePromptKind::GatewayLogin => {
                let credentials = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(value) => value,
                    Err(error) => {
                        self.notify(format!(
                            "Enter a JSON object with otp and optional adminApiKey: {error}"
                        ));
                        self.workspace_prompt = Some(WorkspacePrompt {
                            input: {
                                let mut input = prompt.input.clone();
                                input.set(text);
                                input
                            },
                            ..prompt
                        });
                        self.section_text_focus = true;
                        return;
                    }
                };
                let otp = credentials
                    .get("otp")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let admin_api_key = credentials
                    .get("adminApiKey")
                    .or_else(|| credentials.get("api_key"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                if otp.is_empty() {
                    self.notify("Enter the current one-time password in the otp field.");
                    self.workspace_prompt = Some(WorkspacePrompt {
                        input: {
                            let mut input = prompt.input.clone();
                            input.set(text);
                            input
                        },
                        ..prompt
                    });
                    self.section_text_focus = true;
                    return;
                }
                let Some(base) = self.config.io_gateway_url.clone() else {
                    self.section_text_focus = false;
                    self.notify("Set an IO-Gateway URL first (n).");
                    return;
                };
                let cookie = self.gateway_cookie.clone();
                let tx = self.tx.clone();
                self.section_text_focus = false;
                tokio::spawn(async move {
                    let result = match GatewayApi::new(&base, cookie, admin_api_key.clone()) {
                        Ok(api) => {
                            api.login(&otp, admin_api_key.as_deref())
                                .await
                                .and_then(|reply| {
                                    if reply.body.get("ok").and_then(serde_json::Value::as_bool)
                                        == Some(false)
                                    {
                                        Err(GatewayError {
                                            status: Some(reply.status),
                                            message: reply
                                                .body
                                                .get("message")
                                                .and_then(serde_json::Value::as_str)
                                                .unwrap_or(
                                                    "IO-Gateway rejected administrator login.",
                                                )
                                                .to_string(),
                                            outcome_unknown: false,
                                        })
                                    } else if reply.cookie.is_none() {
                                        Err(GatewayError {
                                            status: Some(reply.status),
                                            message:
                                                "IO-Gateway did not return an admin session cookie."
                                                    .into(),
                                            outcome_unknown: false,
                                        })
                                    } else {
                                        Ok(reply)
                                    }
                                })
                        }
                        Err(error) => Err(error),
                    };
                    let _ = tx.send(Msg::GatewayLogin {
                        admin_api_key,
                        result,
                    });
                });
            }
            WorkspacePromptKind::GatewayRequest => {
                let request = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(value) => value,
                    Err(error) => {
                        self.notify(format!("Enter a valid request JSON object: {error}"));
                        self.workspace_prompt = Some(WorkspacePrompt {
                            input: {
                                let mut input = prompt.input.clone();
                                input.set(text);
                                input
                            },
                            ..prompt
                        });
                        self.section_text_focus = true;
                        return;
                    }
                };
                let method_name = request
                    .get("method")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("GET")
                    .trim()
                    .to_ascii_uppercase();
                let method = match method_name.as_str() {
                    "GET" => Method::GET,
                    "POST" => Method::POST,
                    "PUT" => Method::PUT,
                    "PATCH" => Method::PATCH,
                    "DELETE" => Method::DELETE,
                    _ => {
                        self.notify(
                            "Supported IO-Gateway methods are GET, POST, PUT, PATCH, and DELETE.",
                        );
                        self.workspace_prompt = Some(WorkspacePrompt {
                            input: {
                                let mut input = prompt.input.clone();
                                input.set(text);
                                input
                            },
                            ..prompt
                        });
                        self.section_text_focus = true;
                        return;
                    }
                };
                let Some(path) = request
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|path| path.starts_with('/') && !path.starts_with("//"))
                    .map(str::to_string)
                else {
                    self.notify("The request path must start with one slash and stay on the configured gateway host.");
                    self.workspace_prompt = Some(WorkspacePrompt {
                        input: {
                            let mut input = prompt.input.clone();
                            input.set(text);
                            input
                        },
                        ..prompt
                    });
                    self.section_text_focus = true;
                    return;
                };
                let query = request
                    .get("query")
                    .and_then(serde_json::Value::as_object)
                    .map(|query| {
                        query
                            .iter()
                            .map(|(key, value)| {
                                let value = value
                                    .as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| value.to_string());
                                (key.clone(), value)
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let json_body = request
                    .get("body")
                    .filter(|value| !value.is_null())
                    .cloned();
                let form = request
                    .get("form")
                    .filter(|value| !value.is_null())
                    .cloned();
                if json_body.is_some() && form.is_some() {
                    self.notify("Use either a JSON body or form fields, not both.");
                    self.workspace_prompt = Some(WorkspacePrompt {
                        input: {
                            let mut input = prompt.input.clone();
                            input.set(text);
                            input
                        },
                        ..prompt
                    });
                    self.section_text_focus = true;
                    return;
                }
                if method == Method::GET && form.is_some() {
                    self.notify(
                        "GET requests use query fields; form fields require a write method.",
                    );
                    self.workspace_prompt = Some(WorkspacePrompt {
                        input: {
                            let mut input = prompt.input.clone();
                            input.set(text);
                            input
                        },
                        ..prompt
                    });
                    self.section_text_focus = true;
                    return;
                }
                let body = match form {
                    Some(form) if form.is_object() => {
                        Some(serde_json::json!({"_iowb_gateway_form": form}))
                    }
                    Some(_) => {
                        self.notify("Form fields must be a JSON object.");
                        self.workspace_prompt = Some(WorkspacePrompt {
                            input: {
                                let mut input = prompt.input.clone();
                                input.set(text);
                                input
                            },
                            ..prompt
                        });
                        self.section_text_focus = true;
                        return;
                    }
                    None => json_body,
                };
                self.section_text_focus = false;
                if method == Method::GET {
                    let title = if path == "/admin/api-keys/create" {
                        "New IO-Gateway API key · copy now".into()
                    } else {
                        format!("Gateway response · {path}")
                    };
                    self.gateway_request(method, path, query, body, title);
                } else {
                    self.gateway_confirm = Some(GatewayConfirm {
                        label: format!(
                            "Send {method_name} {path} to IO-Gateway? This may change gateway data or start inference."
                        ),
                        method,
                        path,
                        query,
                        body,
                    });
                }
            }
            WorkspacePromptKind::ProjectFileSearch => {
                self.section_text_focus = false;
                if text.is_empty() {
                    self.project_files_action(None);
                    return;
                }
                let page = self.workspace.page_mut(Section::Projects);
                let Some(files) = page.detail.as_ref().and_then(serde_json::Value::as_array) else {
                    self.notify("Open a project folder before searching files.");
                    return;
                };
                let needle = text.to_lowercase();
                let filtered = files
                    .iter()
                    .filter(|file| {
                        file.get("name")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|name| name.to_lowercase().contains(&needle))
                            || file
                                .get("path")
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|path| path.to_lowercase().contains(&needle))
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                page.detail = Some(serde_json::Value::Array(filtered));
                page.detail_title = Some(format!("Files · filter: {text}"));
                page.selected = 0;
            }
            WorkspacePromptKind::ProjectFileUpload {
                project_ref,
                target_path,
            } => {
                self.section_text_focus = false;
                self.upload_project_file(project_ref, target_path, text);
            }
            WorkspacePromptKind::ProjectFileDownload {
                project_ref,
                source_path,
            } => {
                self.section_text_focus = false;
                self.download_project_file(project_ref, source_path, text);
            }
            WorkspacePromptKind::GitApiRequest => {
                let request = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(request) => request,
                    Err(error) => {
                        self.notify(format!("Enter valid Git request JSON: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let method_name = request
                    .get("method")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("POST")
                    .trim()
                    .to_ascii_uppercase();
                let method = match method_name.as_str() {
                    "GET" => Method::GET,
                    "POST" => Method::POST,
                    "PUT" => Method::PUT,
                    "PATCH" => Method::PATCH,
                    "DELETE" => Method::DELETE,
                    _ => {
                        self.notify(
                            "Supported Git request methods are GET, POST, PUT, PATCH, and DELETE.",
                        );
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let path = request
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .trim_matches('/');
                let parts = path.split('/').collect::<Vec<_>>();
                if path.is_empty()
                    || parts
                        .iter()
                        .any(|part| part.is_empty() || *part == "." || *part == "..")
                {
                    self.notify("Enter a Git endpoint path such as remote/fetch or branch/create-and-checkout.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                let Some(project_ref) = self.workspace.page(Section::Projects).context.clone()
                else {
                    self.notify("Select a project before running a Git action.");
                    self.section_text_focus = false;
                    return;
                };
                let segments = std::iter::once("api".to_string())
                    .chain(std::iter::once("git".to_string()))
                    .chain(parts.into_iter().map(str::to_string))
                    .collect::<Vec<_>>();
                let mut query = request
                    .get("query")
                    .and_then(serde_json::Value::as_object)
                    .map(|query| {
                        query
                            .iter()
                            .map(|(key, value)| {
                                let value = value
                                    .as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| value.to_string());
                                (key.clone(), value)
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut body = request
                    .get("body")
                    .filter(|value| !value.is_null())
                    .cloned();
                if method == Method::GET {
                    if !query.iter().any(|(key, _)| key == "project") {
                        query.push(("project".into(), project_ref));
                    }
                    self.section_text_focus = false;
                    self.workspace_request(
                        Section::Projects,
                        method,
                        segments,
                        query,
                        body,
                        WorkspaceActionEffect::Detail(format!("Git · {path}")),
                    );
                } else {
                    if body.is_none() {
                        body = Some(serde_json::json!({"project": project_ref}));
                    } else if let Some(value) = &mut body
                        && value.get("project").is_none()
                        && let Some(object) = value.as_object_mut()
                    {
                        object.insert("project".into(), serde_json::Value::String(project_ref));
                    }
                    self.section_text_focus = false;
                    self.workspace_confirm = Some(WorkspaceConfirm {
                        label: format!(
                            "Send {method_name} /api/git/{path}? Review the target project and operation before continuing."
                        ),
                        section: Section::Projects,
                        method,
                        segments,
                        query,
                        body,
                        effect: WorkspaceActionEffect::ReloadGit,
                    });
                }
            }
            WorkspacePromptKind::GitBranchCreate { project_ref } => {
                let branch = text.trim();
                if branch.is_empty() {
                    self.notify("Enter a branch name.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                self.section_text_focus = false;
                self.workspace_confirm = Some(WorkspaceConfirm {
                    label: format!("Create and check out branch {branch}?"),
                    section: Section::Projects,
                    method: Method::POST,
                    segments: vec!["api".into(), "git".into(), "create-branch".into()],
                    query: Vec::new(),
                    body: Some(serde_json::json!({"project": project_ref, "branch": branch})),
                    effect: WorkspaceActionEffect::ReloadGit,
                });
            }
            WorkspacePromptKind::GitBranchRename {
                project_ref,
                old_branch,
            } => {
                let new_branch = text.trim();
                if new_branch.is_empty() || new_branch == old_branch {
                    self.notify("Enter a different, non-empty branch name.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                self.section_text_focus = false;
                self.workspace_confirm = Some(WorkspaceConfirm {
                    label: format!("Rename branch {old_branch} to {new_branch}?"),
                    section: Section::Projects,
                    method: Method::POST,
                    segments: vec!["api".into(), "git".into(), "branch".into(), "rename".into()],
                    query: Vec::new(),
                    body: Some(serde_json::json!({
                        "project": project_ref,
                        "oldBranch": old_branch,
                        "newBranch": new_branch,
                    })),
                    effect: WorkspaceActionEffect::ReloadGit,
                });
            }
            WorkspacePromptKind::DatabaseTableOptions => {
                let options = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(options) => options,
                    Err(error) => {
                        self.notify(format!("Enter valid filter and sort JSON: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let filters = options
                    .get("filters")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([]));
                let sort = options
                    .get("sort")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([]));
                if !filters.is_array() || !sort.is_array() {
                    self.notify("filters and sort must both be JSON arrays.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                if let Some(scope) = self.workspace.page_mut(Section::Database).scope.as_mut() {
                    scope["filters"] = filters;
                    scope["sort"] = sort;
                }
                self.section_text_focus = false;
                self.load_database_table(0);
            }
            WorkspacePromptKind::DatabasePaste => {
                let mut payload = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(payload) => payload,
                    Err(error) => {
                        self.notify(format!("Enter valid database row JSON: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let Some(scope) = self.workspace.page(Section::Database).scope.clone() else {
                    self.notify("Open a table before pasting rows.");
                    self.section_text_focus = false;
                    return;
                };
                if let Some(object) = payload.as_object_mut() {
                    for field in ["tableName", "databaseName", "schemaName"] {
                        if let Some(value) = scope.get(field) {
                            object.insert(field.into(), value.clone());
                        }
                    }
                }
                self.section_text_focus = false;
                self.workspace_confirm = Some(WorkspaceConfirm {
                    label: "Paste these rows into the selected database table? The server validates column mappings and reports any rejected rows.".into(),
                    section: Section::Database,
                    method: Method::POST,
                    segments: vec![
                        "api".into(),
                        "database".into(),
                        "connections".into(),
                        scope.get("connectionId").and_then(serde_json::Value::as_i64).unwrap_or_default().to_string(),
                        "table-data".into(),
                        "paste".into(),
                    ],
                    query: Vec::new(),
                    body: Some(payload),
                    effect: WorkspaceActionEffect::ReloadDatabaseTable,
                });
            }
            WorkspacePromptKind::DatabaseApiRequest => {
                let request = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(request) => request,
                    Err(error) => {
                        self.notify(format!("Enter valid database request JSON: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let method_name = request
                    .get("method")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("POST")
                    .trim()
                    .to_ascii_uppercase();
                let method = match method_name.as_str() {
                    "GET" => Method::GET,
                    "POST" => Method::POST,
                    "PUT" => Method::PUT,
                    "PATCH" => Method::PATCH,
                    "DELETE" => Method::DELETE,
                    _ => {
                        self.notify("Supported database request methods are GET, POST, PUT, PATCH, and DELETE.");
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let path = request
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .trim_matches('/');
                let parts = path.split('/').collect::<Vec<_>>();
                if path.is_empty()
                    || parts
                        .iter()
                        .any(|part| part.is_empty() || *part == "." || *part == "..")
                {
                    self.notify("Enter a database endpoint suffix such as jobs or connections/3/table-data/row-add.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                let segments = std::iter::once("api".to_string())
                    .chain(std::iter::once("database".to_string()))
                    .chain(parts.into_iter().map(str::to_string))
                    .collect::<Vec<_>>();
                let query = request
                    .get("query")
                    .and_then(serde_json::Value::as_object)
                    .map(|query| {
                        query
                            .iter()
                            .map(|(key, value)| {
                                (
                                    key.clone(),
                                    value
                                        .as_str()
                                        .map(str::to_string)
                                        .unwrap_or_else(|| value.to_string()),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut body = request
                    .get("body")
                    .filter(|value| !value.is_null())
                    .cloned();
                if path == "transfers" && method == Method::POST {
                    let Some(value) = body.take() else {
                        self.notify("Database transfers require a source and target object.");
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    };
                    let transfer = match serde_json::from_value::<DatabaseTransferRequest>(value) {
                        Ok(transfer) => transfer,
                        Err(error) => {
                            self.notify(format!(
                                "Enter a valid database transfer request: {error}"
                            ));
                            self.workspace_prompt = Some(prompt);
                            self.section_text_focus = true;
                            return;
                        }
                    };
                    body = Some(
                        serde_json::to_value(transfer)
                            .expect("database transfer request serializes"),
                    );
                }
                let title = format!("Database · {path}");
                self.section_text_focus = false;
                if method == Method::GET {
                    self.workspace_request(
                        Section::Database,
                        method,
                        segments,
                        query,
                        body,
                        WorkspaceActionEffect::Detail(title),
                    );
                } else {
                    let effect = if self.workspace.page(Section::Database).scope.is_some()
                        && path.contains("table-data")
                    {
                        WorkspaceActionEffect::ReloadDatabaseTable
                    } else {
                        WorkspaceActionEffect::Detail(title)
                    };
                    self.workspace_confirm = Some(WorkspaceConfirm {
                        label: format!(
                            "Send {method_name} /api/database/{path}? Review the selected connection and table before continuing."
                        ),
                        section: Section::Database,
                        method,
                        segments,
                        query,
                        body,
                        effect,
                    });
                }
            }
            WorkspacePromptKind::DatabaseExport {
                connection_id,
                scope,
            } => {
                self.section_text_focus = false;
                self.database_export_to_local(connection_id, scope, text);
            }
            WorkspacePromptKind::DatabaseImport {
                connection_id,
                scope,
            } => {
                self.section_text_focus = false;
                let path = std::path::PathBuf::from(text.trim());
                if path.as_os_str().is_empty() {
                    self.notify("Enter a local portable JSON file path.");
                    return;
                }
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        let source = tokio::fs::read_to_string(&path).await.map_err(|error| {
                            format!("Could not read {}: {error}", path.display())
                        })?;
                        serde_json::from_str::<serde_json::Value>(&source).map_err(|error| {
                            format!("{} is not valid portable JSON: {error}", path.display())
                        })
                    }
                    .await;
                    let _ = tx.send(Msg::DatabaseImportReady {
                        connection_id,
                        scope,
                        result,
                    });
                });
            }
            WorkspacePromptKind::EditorReplace { mut original } => {
                let values = match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(values) => values,
                    Err(error) => {
                        self.notify(format!("Enter valid search/replace JSON: {error}"));
                        self.workspace_prompt = Some(prompt);
                        self.section_text_focus = true;
                        return;
                    }
                };
                let find = values
                    .get("find")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if find.is_empty() {
                    self.notify("The find text cannot be empty.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                let replacement = values
                    .get("replace")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let source = original.input.text().to_string();
                let count = source.matches(find).count();
                original.input.set(source.replace(find, replacement));
                self.workspace_prompt = Some(*original);
                self.section_text_focus = true;
                self.notify(format!(
                    "Replaced {count} occurrence(s). Continue editing; Enter saves the file."
                ));
            }
            WorkspacePromptKind::EditorGotoLine { mut original } => {
                let Ok(line) = text.parse::<usize>() else {
                    self.notify("Enter a line number greater than zero.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                };
                if !original.input.goto_line(line) {
                    self.notify("That line is outside the file.");
                    self.workspace_prompt = Some(prompt);
                    self.section_text_focus = true;
                    return;
                }
                self.workspace_prompt = Some(*original);
                self.section_text_focus = true;
            }
            _ => unreachable!("special prompt kind was checked before submit"),
        }
    }

    fn gateway_confirm_key(&mut self, key: KeyEvent) {
        let Some(confirm) = self.gateway_confirm.take() else {
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                self.section_text_focus = false;
            }
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                self.section_text_focus = false;
                let title = if confirm.path == "/admin/api-keys/create" {
                    "New IO-Gateway API key · copy now"
                } else {
                    "Gateway mutation result"
                };
                self.gateway_request(
                    confirm.method,
                    confirm.path,
                    confirm.query,
                    confirm.body,
                    title.into(),
                );
            }
            _ => self.gateway_confirm = Some(confirm),
        }
    }

    fn workspace_confirm_key(&mut self, key: KeyEvent) {
        let Some(confirm) = self.workspace_confirm.take() else {
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                self.section_text_focus = false;
            }
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                self.section_text_focus = false;
                if confirm.segments.first().map(String::as_str) == Some("__local-profile-delete") {
                    if let Some(url) = confirm.segments.get(1) {
                        self.config
                            .server_profiles
                            .retain(|profile| normalize_base_url(&profile.url) != *url);
                        self.persist();
                        self.settings_profiles_open();
                        self.notify("Saved server profile removed from local TUI config.");
                    }
                    return;
                }
                if confirm.segments.first().map(String::as_str) == Some("__local-runtime-start") {
                    self.start_local_runtime();
                    return;
                }
                if confirm.segments.first().map(String::as_str) == Some("__local-runtime-stop") {
                    self.stop_local_runtime();
                    return;
                }
                self.workspace_request(
                    confirm.section,
                    confirm.method,
                    confirm.segments,
                    confirm.query,
                    confirm.body,
                    confirm.effect,
                );
            }
            _ => self.workspace_confirm = Some(confirm),
        }
    }

    fn on_terminal_workspace(
        &mut self,
        result: Result<iowb_protocol::TerminalWorkspaceResponse, ApiError>,
    ) {
        match result {
            Ok(workspace) => {
                let data = serde_json::to_value(&workspace).unwrap_or_default();
                self.terminal.set_workspace(workspace);
                let page = self.workspace.page_mut(Section::Terminal);
                page.loaded = true;
                page.loading = false;
                page.error = None;
                page.data = Some(data);
                let panes = self
                    .terminal
                    .workspace
                    .as_ref()
                    .into_iter()
                    .flat_map(|workspace| workspace.tabs.iter())
                    .flat_map(|tab| tab.panes.iter())
                    .filter(|pane| pane.process_id.is_some())
                    .map(|pane| pane.id.clone())
                    .collect::<Vec<_>>();
                self.sync_terminal_sizes();
                self.section_text_focus =
                    self.section == Section::Terminal && self.terminal.active_pane().is_some();
                self.subscribe_workspaces();
                for pane_id in panes {
                    self.fetch_terminal_snapshot(pane_id);
                }
            }
            Err(error) => {
                if error.unauthorized() {
                    return self.session_expired();
                }
                self.terminal.loading = false;
                self.terminal.error = Some(error.message.clone());
                self.notify(format!("Terminal request failed: {}", error.message));
            }
        }
    }

    fn subscribe_workspaces(&self) {
        let process_ids = self.terminal.process_ids();
        self.send_ws(WsClientCommand::Subscribe {
            topics: vec!["sessions".into(), "inbox".into()],
            chat_session_ids: Some(self.chat.current_id.iter().cloned().collect()),
            process_ids: Some(process_ids),
        });
    }

    fn fetch_terminal_snapshot(&self, pane_id: String) {
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let segments = ["api", "terminal", "panes", pane_id.as_str(), "snapshot"];
            let result = api
                .request_json(
                    Method::GET,
                    &segments,
                    &[("afterSequence", "0".into())],
                    None,
                )
                .await;
            let _ = tx.send(Msg::TerminalSnapshot { pane_id, result });
        });
    }

    fn terminal_request(
        &mut self,
        method: Method,
        segments: Vec<String>,
        body: Option<serde_json::Value>,
    ) {
        self.terminal.loading = true;
        self.terminal.error = None;
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let refs = segments.iter().map(String::as_str).collect::<Vec<_>>();
            let result = api.request_json(method, &refs, &[], body).await;
            let _ = tx.send(Msg::TerminalWorkspace(result));
        });
    }

    fn on_terminal_resize(&mut self, cols: u16, rows: u16) {
        if self.terminal_size == (cols, rows) {
            return;
        }
        self.terminal_size = (cols, rows);
        if self.section == Section::Terminal {
            self.sync_terminal_sizes();
        }
    }

    fn sync_terminal_sizes(&mut self) {
        let (cols, rows) = self.terminal_size;
        let sizes = self.terminal.pane_sizes(cols, rows);
        let mut changed = Vec::new();
        for (pane_id, pane_cols, pane_rows) in sizes {
            let dimensions_changed = self
                .terminal
                .workspace
                .as_ref()
                .into_iter()
                .flat_map(|workspace| workspace.tabs.iter())
                .flat_map(|tab| tab.panes.iter())
                .find(|pane| pane.id == pane_id)
                .is_some_and(|pane| pane.cols != pane_cols || pane.rows != pane_rows);
            if !dimensions_changed {
                continue;
            }
            if let Some(pane) = self
                .terminal
                .workspace
                .as_mut()
                .into_iter()
                .flat_map(|workspace| workspace.tabs.iter_mut())
                .flat_map(|tab| tab.panes.iter_mut())
                .find(|pane| pane.id == pane_id)
            {
                pane.cols = pane_cols;
                pane.rows = pane_rows;
            }
            if let Some(view) = self.terminal.view_mut(&pane_id) {
                view.resize(pane_rows, pane_cols);
            }
            changed.push((pane_id, pane_cols, pane_rows));
        }
        for (pane_id, pane_cols, pane_rows) in changed {
            let api = self.api.clone();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let body = serde_json::json!({"cols": pane_cols, "rows": pane_rows});
                let result = api
                    .request_json(
                        Method::POST,
                        &["api", "terminal", "panes", &pane_id, "resize"],
                        &[],
                        Some(body),
                    )
                    .await;
                let _ = tx.send(Msg::TerminalPaneResized { pane_id, result });
            });
        }
    }

    fn terminal_create_tab(&mut self, title: String, cwd: String) {
        let (cols, rows) = self.terminal_size;
        let request = iowb_protocol::TerminalTabCreateRequest {
            title,
            cwd,
            cols: cols.saturating_sub(2).max(2),
            rows: rows.saturating_sub(5).max(2),
        };
        let body = serde_json::to_value(request).expect("terminal tab request serializes");
        self.terminal_request(
            Method::POST,
            vec!["api".into(), "terminal".into(), "tabs".into()],
            Some(body),
        );
    }

    fn terminal_split(&mut self, direction: iowb_protocol::TerminalSplitDirection) {
        let Some(tab) = self.terminal.active_tab().cloned() else {
            self.notify("Create a terminal tab first (Ctrl+Shift+F2).");
            return;
        };
        let Some(pane) = self.terminal.active_pane().cloned() else {
            return;
        };
        let request = iowb_protocol::TerminalPaneSplitRequest {
            pane_id: pane.id,
            direction,
            cols: pane.cols,
            rows: pane.rows,
        };
        let body = serde_json::to_value(request).expect("terminal split request serializes");
        self.terminal_request(
            Method::POST,
            vec![
                "api".into(),
                "terminal".into(),
                "tabs".into(),
                tab.id,
                "panes".into(),
            ],
            Some(body),
        );
    }

    fn terminal_restart(&mut self) {
        let Some(pane) = self.terminal.active_pane().cloned() else {
            self.notify("Create a terminal tab first (Ctrl+Shift+F2).");
            return;
        };
        let body = serde_json::to_value(iowb_protocol::ProcessResizeRequest {
            cols: pane.cols,
            rows: pane.rows,
        })
        .expect("terminal restart request serializes");
        self.terminal_request(
            Method::POST,
            vec![
                "api".into(),
                "terminal".into(),
                "panes".into(),
                pane.id,
                "restart".into(),
            ],
            Some(body),
        );
    }

    fn terminal_set_cwd(&mut self, pane_id: String, cwd: String) {
        let body = serde_json::to_value(iowb_protocol::TerminalPaneCwdRequest { cwd })
            .expect("terminal cwd request serializes");
        self.terminal_request(
            Method::PUT,
            vec![
                "api".into(),
                "terminal".into(),
                "panes".into(),
                pane_id,
                "cwd".into(),
            ],
            Some(body),
        );
    }

    fn terminal_rename_tab(&mut self, tab_id: String, title: String) {
        let body = serde_json::to_value(iowb_protocol::TerminalTabRenameRequest { title })
            .expect("terminal rename request serializes");
        self.terminal_request(
            Method::PUT,
            vec!["api".into(), "terminal".into(), "tabs".into(), tab_id],
            Some(body),
        );
    }

    fn terminal_close_tab(&mut self, tab_id: String) {
        self.terminal_request(
            Method::DELETE,
            vec!["api".into(), "terminal".into(), "tabs".into(), tab_id],
            None,
        );
    }

    fn terminal_close_pane(&mut self, tab_id: String, pane_id: String) {
        self.terminal_request(
            Method::DELETE,
            vec![
                "api".into(),
                "terminal".into(),
                "tabs".into(),
                tab_id,
                "panes".into(),
                pane_id,
            ],
            None,
        );
    }

    fn terminal_key(&mut self, key: KeyEvent) {
        if self.terminal.prompt.is_some() {
            return self.terminal_prompt_key(key);
        }
        let ctrl_shift = key
            .modifiers
            .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        match (key.code, ctrl_shift) {
            (KeyCode::F(2), true) => {
                self.terminal.prompt = Some(TerminalPrompt {
                    kind: TerminalPromptKind::CreateTitle,
                    input: Input::default(),
                });
                self.section_text_focus = true;
            }
            (KeyCode::F(3), true) => {
                self.terminal.switch_tab(1);
                self.sync_terminal_sizes();
            }
            (KeyCode::F(4), true) => {
                self.terminal.switch_tab(-1);
                self.sync_terminal_sizes();
            }
            (KeyCode::F(5), true) => {
                self.terminal_split(iowb_protocol::TerminalSplitDirection::Vertical)
            }
            (KeyCode::F(6), true) => {
                self.terminal_split(iowb_protocol::TerminalSplitDirection::Horizontal)
            }
            (KeyCode::F(7), true) => {
                let Some(tab) = self.terminal.active_tab() else {
                    return;
                };
                let Some(pane) = self.terminal.active_pane() else {
                    return;
                };
                self.terminal.prompt = Some(TerminalPrompt {
                    kind: TerminalPromptKind::ConfirmClosePane {
                        tab_id: tab.id.clone(),
                        pane_id: pane.id.clone(),
                    },
                    input: Input::default(),
                });
                self.section_text_focus = true;
            }
            (KeyCode::F(8), true) => self.terminal_restart(),
            (KeyCode::F(9), true) => {
                let Some(tab) = self.terminal.active_tab() else {
                    return;
                };
                let mut input = Input::default();
                input.set(tab.title.clone());
                self.terminal.prompt = Some(TerminalPrompt {
                    kind: TerminalPromptKind::RenameTab {
                        tab_id: tab.id.clone(),
                    },
                    input,
                });
                self.section_text_focus = true;
            }
            (KeyCode::F(10), true) => {
                let Some(tab) = self.terminal.active_tab() else {
                    return;
                };
                self.terminal.prompt = Some(TerminalPrompt {
                    kind: TerminalPromptKind::ConfirmCloseTab {
                        tab_id: tab.id.clone(),
                    },
                    input: Input::default(),
                });
                self.section_text_focus = true;
            }
            (KeyCode::F(12), true) => {
                if let Some(pane) = self.terminal.active_pane() {
                    let mut input = Input::default();
                    input.set(pane.cwd.clone());
                    self.terminal.prompt = Some(TerminalPrompt {
                        kind: TerminalPromptKind::SetCwd {
                            pane_id: pane.id.clone(),
                        },
                        input,
                    });
                    self.section_text_focus = true;
                }
            }
            (KeyCode::Left, true) => self.terminal.focus_pane(-1),
            (KeyCode::Right, true) => self.terminal.focus_pane(1),
            (KeyCode::Up, true) => self.terminal.switch_tab(-1),
            (KeyCode::Down, true) => self.terminal.switch_tab(1),
            (KeyCode::PageUp, true) => self.terminal_scrollback(true),
            (KeyCode::PageDown, true) => self.terminal_scrollback(false),
            _ => {
                let application_cursor = self
                    .terminal
                    .focused_parser_mut()
                    .is_some_and(|parser| parser.screen().application_cursor());
                let bytes = terminal_key_bytes(key, application_cursor);
                if let Some(bytes) = bytes {
                    self.send_terminal_input(&bytes);
                }
            }
        }
    }

    fn terminal_prompt_key(&mut self, key: KeyEvent) {
        let Some(mut prompt) = self.terminal.prompt.take() else {
            return;
        };
        let closing = matches!(
            &prompt.kind,
            TerminalPromptKind::ConfirmCloseTab { .. }
                | TerminalPromptKind::ConfirmClosePane { .. }
        );
        if closing {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.section_text_focus = self.terminal.active_pane().is_some();
                }
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    match prompt.kind.clone() {
                        TerminalPromptKind::ConfirmCloseTab { tab_id } => {
                            self.terminal_close_tab(tab_id)
                        }
                        TerminalPromptKind::ConfirmClosePane { tab_id, pane_id } => {
                            self.terminal_close_pane(tab_id, pane_id)
                        }
                        _ => {}
                    }
                    self.section_text_focus = self.terminal.active_pane().is_some();
                }
                _ => {
                    self.terminal.prompt = Some(prompt);
                }
            }
            return;
        }
        match key.code {
            KeyCode::Esc => {
                self.section_text_focus = self.terminal.active_pane().is_some();
            }
            KeyCode::Enter => {
                let value = prompt.input.text().trim().to_string();
                let value_is_empty = value.is_empty();
                match prompt.kind.clone() {
                    TerminalPromptKind::CreateTitle if !value.is_empty() => {
                        let mut input = Input::default();
                        input.set(
                            self.chat
                                .session
                                .as_ref()
                                .map(|session| session.project_path.clone())
                                .unwrap_or_default(),
                        );
                        self.terminal.prompt = Some(TerminalPrompt {
                            kind: TerminalPromptKind::CreateCwd { title: value },
                            input,
                        });
                    }
                    TerminalPromptKind::CreateCwd { title } if !value.is_empty() => {
                        self.terminal_create_tab(title, value);
                    }
                    TerminalPromptKind::RenameTab { tab_id } if !value.is_empty() => {
                        self.terminal_rename_tab(tab_id, value);
                    }
                    TerminalPromptKind::SetCwd { pane_id } if !value.is_empty() => {
                        self.terminal_set_cwd(pane_id, value);
                    }
                    _ => {
                        self.notify("Enter a non-empty value.");
                    }
                }
                if self.terminal.prompt.is_none() {
                    if value_is_empty {
                        self.terminal.prompt = Some(prompt.clone());
                        self.section_text_focus = true;
                    } else {
                        self.section_text_focus = self.terminal.active_pane().is_some();
                    }
                }
            }
            KeyCode::Left => prompt.input.left(),
            KeyCode::Right => prompt.input.right(),
            KeyCode::Home => prompt.input.line_start(),
            KeyCode::End => prompt.input.line_end(),
            KeyCode::Backspace => prompt.input.backspace(),
            KeyCode::Delete => prompt.input.delete(),
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                prompt.input.clear()
            }
            KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                prompt.input.delete_word_left()
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                prompt.input.insert(&ch.to_string());
            }
            _ => {}
        }
        if self.terminal.prompt.is_none() && !matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            self.terminal.prompt = Some(prompt);
        }
    }

    fn terminal_scrollback(&mut self, up: bool) {
        if let Some(parser) = self.terminal.focused_parser_mut() {
            let screen = parser.screen_mut();
            let offset = screen.scrollback();
            screen.set_scrollback(if up {
                offset.saturating_add(5)
            } else {
                offset.saturating_sub(5)
            });
        }
    }

    fn send_terminal_input(&mut self, bytes: &[u8]) {
        let Some((running, process_id)) = self
            .terminal
            .active_pane()
            .map(|pane| (pane.running, pane.process_id.clone()))
        else {
            return;
        };
        if !running || process_id.is_none() {
            self.notify("This pane is stopped. Press Ctrl+Shift+F8 to restart it.");
            return;
        }
        self.send_ws(WsClientCommand::ProcessInput {
            process_id: process_id.unwrap_or_default(),
            data: String::new(),
            data_base64: Some(STANDARD.encode(bytes)),
        });
    }

    fn workspace_key(&mut self, key: KeyEvent) {
        if self.section == Section::IoGateway && self.gateway_confirm.is_some() {
            return self.gateway_confirm_key(key);
        }
        if self.workspace_prompt.is_some() {
            return self.workspace_prompt_key(key);
        }
        if self.workspace_confirm.is_some() {
            return self.workspace_confirm_key(key);
        }
        if key.code == KeyCode::Esc {
            if self.section == Section::Settings
                && let Some(title) = self
                    .workspace
                    .page(Section::Settings)
                    .detail_title
                    .as_deref()
                && crate::workspace::documentation_topics()
                    .iter()
                    .any(|topic| {
                        topic.get("title").and_then(serde_json::Value::as_str) == Some(title)
                    })
            {
                self.workspace.clear_detail(Section::Settings);
                self.workspace.page_mut(Section::Settings).detail_title =
                    Some("Documentation".into());
                self.section_text_focus = false;
                return;
            }
            if self.section == Section::Database
                && self
                    .workspace
                    .page(Section::Database)
                    .detail_title
                    .as_deref()
                    == Some("Row view")
            {
                if let Some(scope) = self.workspace.page(Section::Database).scope.as_ref() {
                    let title = scope
                        .get("returnTitle")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Table data")
                        .to_string();
                    self.workspace.page_mut(Section::Database).detail_title = Some(title);
                }
                self.section_text_focus = false;
                return;
            }
            if self.workspace.page(self.section).detail.is_some() {
                self.workspace.clear_detail(self.section);
            } else if self.section == Section::Projects {
                self.projects_panel_open = false;
            } else {
                self.switch_section(Section::Projects);
            }
            self.section_text_focus = false;
            return;
        }
        let page = self.workspace.page(self.section);
        let data = if self.section == Section::IoGateway {
            page.data.as_ref()
        } else {
            page.detail.as_ref().or(page.data.as_ref())
        };
        let count = workspace_items(self.section, data).len();
        let selected =
            crate::workspace::workspace_record(self.section, data, page.selected).cloned();
        let selected_index = page.selected;
        let database_table = self.section == Section::Database && self.database_is_table_view();
        match key.code {
            KeyCode::Enter if self.section == Section::Settings => self.workspace_enter(selected),
            KeyCode::Char('r') if self.section == Section::Schedule => {
                self.schedule_run_action(selected)
            }
            KeyCode::Char('r') if self.section == Section::Settings => {
                if self
                    .workspace
                    .page(Section::Settings)
                    .detail_title
                    .as_deref()
                    == Some("Local runtime")
                {
                    self.settings_local_runtime_open();
                } else if self
                    .workspace
                    .page(Section::Settings)
                    .detail_title
                    .as_deref()
                    == Some("Server status")
                {
                    self.settings_open_action(0);
                } else {
                    self.load_section(Section::Settings);
                }
            }
            KeyCode::Char('r') if self.section != Section::Schedule => {
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status")
                {
                    self.load_git_status();
                } else if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Branches")
                {
                    self.git_list_action("branches", "Branches");
                } else if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("History")
                {
                    self.git_list_action("commits", "History");
                } else if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files"))
                {
                    self.project_files_action(None);
                } else if self.section == Section::Database && self.database_is_table_view() {
                    let offset = self
                        .workspace
                        .page(Section::Database)
                        .scope
                        .as_ref()
                        .and_then(|scope| scope.get("offset"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0) as usize;
                    self.load_database_table(offset);
                } else {
                    self.load_section(self.section);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.workspace.move_selection(self.section, -1, count)
            }
            KeyCode::Down if self.section == Section::Database => {
                self.workspace.move_selection(self.section, 1, count)
            }
            KeyCode::Down | KeyCode::Char('j') if self.section != Section::Database => {
                self.workspace.move_selection(self.section, 1, count)
            }
            KeyCode::PageUp if database_table => self.database_table_page_action(false),
            KeyCode::PageDown if database_table => self.database_table_page_action(true),
            KeyCode::PageUp if self.section == Section::Database => {
                let page = self.workspace.page_mut(Section::Database);
                page.detail_scroll = page.detail_scroll.saturating_sub(10);
            }
            KeyCode::PageDown if self.section == Section::Database => {
                let page = self.workspace.page_mut(Section::Database);
                page.detail_scroll = page.detail_scroll.saturating_add(10);
            }
            KeyCode::Char('[') if database_table => self.database_table_page_action(false),
            KeyCode::Char(']') if database_table => self.database_table_page_action(true),
            KeyCode::Enter => self.workspace_enter(selected),
            KeyCode::Char('n') if self.section == Section::IoGateway => {
                let initial = self.config.io_gateway_url.clone().unwrap_or_default();
                self.open_workspace_prompt(
                    "Configure IO-Gateway URL",
                    "Enter the gateway root URL, such as https://gateway.example. Only this non-secret URL is saved; gateway keys and admin cookies stay in memory.",
                    initial,
                    WorkspacePromptKind::GatewayConfigure,
                );
            }
            KeyCode::Char('l') if self.section == Section::IoGateway => {
                if self.config.io_gateway_url.is_none() {
                    self.notify("Set an IO-Gateway URL first (n).");
                } else {
                    self.open_workspace_prompt(
                        "IO-Gateway admin sign-in",
                        "Enter the current OTP and optional administrator API key as JSON. These values are used for this process only.",
                        "{\n  \"otp\": \"\",\n  \"adminApiKey\": \"\"\n}".into(),
                        WorkspacePromptKind::GatewayLogin,
                    );
                }
            }
            KeyCode::Char('a') if self.section == Section::IoGateway => {
                self.open_workspace_prompt(
                    "IO-Gateway API request",
                    "Use a path on the configured host. GET runs directly; POST/PUT/PATCH/DELETE show a confirmation. Use either a JSON body or form fields. This client never sends the Workbench bearer token.",
                    "{\n  \"method\": \"GET\",\n  \"path\": \"/admin/session\",\n  \"query\": {},\n  \"body\": null\n}".into(),
                    WorkspacePromptKind::GatewayRequest,
                );
            }
            KeyCode::Char('x') if self.section == Section::IoGateway => {
                self.gateway_cookie = None;
                self.gateway_admin_api_key = None;
                self.notify("Cleared the in-memory IO-Gateway admin session.");
                self.load_gateway();
            }
            KeyCode::Char('f') if self.section == Section::Projects => {
                self.project_files_action(selected)
            }
            KeyCode::Char('g') if self.section == Section::Projects => {
                self.project_git_action(selected)
            }
            KeyCode::Char('n')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_create_action()
            }
            KeyCode::Char('n')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Branches") =>
            {
                self.git_branch_create_action()
            }
            KeyCode::Char('/')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.open_workspace_prompt(
                    "Filter current folder",
                    "Search file and folder names in the currently listed directory. Clear the query to restore the full folder listing.",
                    String::new(),
                    WorkspacePromptKind::ProjectFileSearch,
                );
            }
            KeyCode::Char('m')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_rename_action(selected)
            }
            KeyCode::Char('u')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_upload_action()
            }
            KeyCode::Char('v')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_download_action(selected)
            }
            KeyCode::Char('n') if self.section == Section::Projects => self.project_create_action(),
            KeyCode::Char('c')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Branches") =>
            {
                self.git_branch_checkout_action(selected)
            }
            KeyCode::Char('c')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_copy_action(selected)
            }
            KeyCode::Char('c')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_commit_action()
            }
            KeyCode::Char('c') if self.section == Section::Projects => self.project_clone_action(),
            KeyCode::Char('e')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Branches") =>
            {
                self.git_branch_rename_action(selected)
            }
            KeyCode::Char('e')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_edit_action(selected)
            }
            KeyCode::Char('e')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("File ·")) =>
            {
                self.project_file_edit_action(selected)
            }
            KeyCode::Char('e') if self.section == Section::Projects => {
                self.project_rename_action(selected)
            }
            KeyCode::Char('d')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Branches") =>
            {
                self.git_branch_delete_action(selected)
            }
            KeyCode::Char('d')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Files")) =>
            {
                self.project_file_delete_action(selected)
            }
            KeyCode::Char('d') if self.section == Section::Projects => {
                self.project_delete_action(selected)
            }
            KeyCode::Char('s')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_file_action(selected, "stage")
            }
            KeyCode::Char('u')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_file_action(selected, "unstage")
            }
            KeyCode::Char('x')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_discard_action(selected)
            }
            KeyCode::Char('b')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("branches", "Branches")
            }
            KeyCode::Char('h')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("commits", "History")
            }
            KeyCode::Char('T')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("tags", "Tags")
            }
            KeyCode::Char('S')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("stashes", "Stashes")
            }
            KeyCode::Char('R')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("remotes", "Remotes")
            }
            KeyCode::Char('o')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("conflicts", "Conflicts")
            }
            KeyCode::Char('O')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_list_action("operation-state", "Git operation state")
            }
            KeyCode::Char('a')
                if self.section == Section::Projects
                    && self
                        .workspace
                        .page(Section::Projects)
                        .detail_title
                        .as_deref()
                        == Some("Git status") =>
            {
                self.git_api_action()
            }
            KeyCode::Char('n') if database_table => self.database_row_add_action(),
            KeyCode::Char('n') if self.section == Section::Database => {
                self.database_connection_action(None)
            }
            KeyCode::Char('e') if database_table => self.database_row_edit_action(selected),
            KeyCode::Char('e') if self.section == Section::Database => {
                self.database_connection_action(selected)
            }
            KeyCode::Char('d') if database_table => self.database_row_delete_action(selected),
            KeyCode::Char('d') if self.section == Section::Database => {
                self.database_delete_action(selected)
            }
            KeyCode::Char('t') if self.section == Section::Database => {
                self.database_test_action(selected)
            }
            KeyCode::Char('q') if self.section == Section::Database => self.database_query_action(),
            KeyCode::Char('j') if self.section == Section::Database => self.workspace_request(
                Section::Database,
                Method::GET,
                vec!["api".into(), "database".into(), "jobs".into()],
                Vec::new(),
                None,
                WorkspaceActionEffect::Detail("Transfer jobs".into()),
            ),
            KeyCode::Char('f') if database_table => self.database_table_options_action(),
            KeyCode::Char('p') if database_table => self.database_paste_action(),
            KeyCode::Char('x') if database_table => self.database_export_action(),
            KeyCode::Char('i') if self.section == Section::Database => {
                self.database_import_action()
            }
            KeyCode::Char('T') if database_table => self.database_transfer_action(),
            KeyCode::Char('a') if self.section == Section::Database => self.database_api_action(),
            KeyCode::Char('n') if self.section == Section::Schedule => {
                self.schedule_edit_action(None)
            }
            KeyCode::Char('e') if self.section == Section::Schedule => {
                self.schedule_edit_action(selected)
            }
            KeyCode::Char('r') if self.section == Section::Schedule => {
                self.schedule_run_action(selected)
            }
            KeyCode::Char('d') if self.section == Section::Schedule => {
                self.schedule_delete_action(selected)
            }
            KeyCode::Char(' ') if self.section == Section::Schedule => {
                self.schedule_toggle_action(selected)
            }
            KeyCode::Char('a') if self.section == Section::Schedule => {
                self.schedule_allow_tool_action(selected)
            }
            KeyCode::Char('m') if self.section == Section::Notifications => {
                self.notification_read_action(selected)
            }
            KeyCode::Char('R') if self.section == Section::Notifications => self.workspace_request(
                Section::Notifications,
                Method::POST,
                vec!["api".into(), "notifications".into(), "read-all".into()],
                Vec::new(),
                Some(serde_json::json!({})),
                WorkspaceActionEffect::Refresh,
            ),
            KeyCode::Char('d') if self.section == Section::Notifications => {
                self.notification_delete_action(selected)
            }
            KeyCode::Char('n')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("API keys") =>
            {
                self.api_key_create_action()
            }
            KeyCode::Char('n')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Credentials") =>
            {
                self.credential_create_action()
            }
            KeyCode::Char('p')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Server status") =>
            {
                self.settings_profiles_open()
            }
            KeyCode::Char('l')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Server status") =>
            {
                self.settings_local_runtime_open()
            }
            KeyCode::Char('s')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Local runtime") =>
            {
                self.local_runtime_start_action()
            }
            KeyCode::Char('x')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Local runtime") =>
            {
                self.local_runtime_stop_action()
            }
            KeyCode::Char('n')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Server profiles") =>
            {
                self.open_workspace_prompt(
                    "Add server profile",
                    "Enter a display name and a server URL. Sign-in credentials are saved only after you connect to that profile.",
                    "{\n  \"name\": \"\",\n  \"url\": \"http://127.0.0.1:8787\"\n}".into(),
                    WorkspacePromptKind::ServerProfileCreate,
                );
            }
            KeyCode::Char('p')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Server profiles") =>
            {
                self.settings_open_action(0)
            }
            KeyCode::Char('p')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| title.starts_with("Agent accounts")) =>
            {
                self.settings_agent_provider = match self.settings_agent_provider.as_str() {
                    "claude" => "codex".into(),
                    "codex" => "gemini".into(),
                    _ => "claude".into(),
                };
                self.workspace.page_mut(Section::Settings).detail_title = Some(format!(
                    "Agent accounts, permissions, and MCP · {}",
                    self.settings_agent_provider
                ));
                self.notify(format!("Agent provider: {}", self.settings_agent_provider));
            }
            KeyCode::Char('a')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Appearance · local TUI settings") =>
            {
                let palette = ["cyan", "blue", "green", "yellow", "magenta"];
                let current = palette
                    .iter()
                    .position(|accent| *accent == self.config.appearance.accent)
                    .unwrap_or(0);
                self.config.appearance.accent = palette[(current + 1) % palette.len()].into();
                self.appearance = self.config.appearance.clone();
                self.update_appearance_detail();
                self.persist();
            }
            KeyCode::Char('c')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        == Some("Appearance · local TUI settings") =>
            {
                self.config.appearance.compact_navigation =
                    !self.config.appearance.compact_navigation;
                self.appearance = self.config.appearance.clone();
                self.update_appearance_detail();
                self.persist();
            }
            KeyCode::Char('/')
                if self.section == Section::Settings
                    && self
                        .workspace
                        .page(Section::Settings)
                        .detail_title
                        .as_deref()
                        .is_some_and(|title| {
                            title == "Documentation"
                                || title.starts_with("Key mappings")
                                || title == "Getting started"
                                || title == "Chat"
                                || title == "Files and Git"
                                || title == "Terminal"
                                || title == "Database and IO-Gateway"
                                || title == "Settings"
                                || title == "Schedule and Notifications"
                        }) =>
            {
                self.open_workspace_prompt(
                    "Search documentation",
                    "Search topic titles and text. Leave blank to show every built-in topic.",
                    self.settings_document_query.clone(),
                    WorkspacePromptKind::DocumentationSearch,
                );
            }
            KeyCode::Char('p') if self.section == Section::Notifications => {
                self.config.desktop_notifications = !self.config.desktop_notifications;
                self.persist();
                self.notify(if self.config.desktop_notifications {
                    if desktop_notifications_supported() {
                        "Desktop notifications enabled. New inbox items use the OS adapter when available."
                    } else {
                        "Desktop notification commands are not supported on this platform; the inbox stays available."
                    }
                } else {
                    "Desktop notifications disabled."
                });
            }
            KeyCode::Char('d') if self.section == Section::Settings => {
                if self
                    .workspace
                    .page(Section::Settings)
                    .detail_title
                    .as_deref()
                    == Some("Server profiles")
                {
                    self.server_profile_delete_action(selected)
                } else {
                    self.settings_delete_action(selected)
                }
            }
            KeyCode::Char(' ') if self.section == Section::Settings => {
                self.settings_toggle_action(selected)
            }
            KeyCode::Char('e') if self.section == Section::Settings => {
                self.settings_edit_action(selected_index)
            }
            _ => {}
        }
    }

    fn open_workspace_prompt(
        &mut self,
        title: impl Into<String>,
        help: impl Into<String>,
        initial: String,
        kind: WorkspacePromptKind,
    ) {
        let mut input = Input::default();
        input.set(initial);
        self.workspace_prompt = Some(WorkspacePrompt {
            title: title.into(),
            help: help.into(),
            input,
            kind,
        });
        self.section_text_focus = true;
    }

    fn workspace_request_prompt(
        &mut self,
        title: impl Into<String>,
        help: impl Into<String>,
        initial: String,
        method: Method,
        segments: Vec<String>,
        query: Vec<(String, String)>,
        effect: WorkspaceActionEffect,
    ) {
        self.open_workspace_prompt(
            title,
            help,
            initial,
            WorkspacePromptKind::JsonRequest {
                method,
                segments,
                query,
                effect,
            },
        );
    }

    fn workspace_enter(&mut self, selected: Option<serde_json::Value>) {
        if self.section == Section::Settings
            && selected.is_none()
            && self
                .workspace
                .page(Section::Settings)
                .detail_title
                .is_none()
        {
            self.settings_open_action(self.workspace.page(Section::Settings).selected);
            return;
        }
        let Some(selected) = selected else { return };
        match self.section {
            Section::Projects => self.project_enter(selected),
            Section::Database => self.database_enter(selected),
            Section::Notifications => {
                let Some(id) = selected.get("id").and_then(serde_json::Value::as_str) else {
                    return;
                };
                self.notification_read_action(Some(selected.clone()));
                self.workspace_request(
                    Section::Notifications,
                    Method::GET,
                    vec!["api".into(), "notifications".into(), id.into()],
                    Vec::new(),
                    None,
                    WorkspaceActionEffect::Detail("Notification report".into()),
                );
            }
            Section::Schedule => {
                if self
                    .workspace
                    .page(Section::Schedule)
                    .detail_title
                    .as_deref()
                    == Some("Recent runs")
                {
                    self.workspace.clear_detail(Section::Schedule);
                    return;
                }
                let Some(id) = selected.get("id").and_then(serde_json::Value::as_str) else {
                    return;
                };
                self.workspace.page_mut(Section::Schedule).context = Some(id.to_string());
                self.workspace_request(
                    Section::Schedule,
                    Method::GET,
                    vec!["api".into(), "schedules".into(), id.into(), "runs".into()],
                    Vec::new(),
                    None,
                    WorkspaceActionEffect::Detail("Recent runs".into()),
                );
            }
            Section::Settings => {
                match self
                    .workspace
                    .page(Section::Settings)
                    .detail_title
                    .as_deref()
                {
                    Some("Server profiles") => self.settings_profile_switch(Some(selected)),
                    Some("Documentation") => {
                        if let Some(topic) = crate::workspace::workspace_record(
                            Section::Settings,
                            self.workspace.page(Section::Settings).data.as_ref(),
                            self.workspace.page(Section::Settings).selected,
                        )
                        .cloned()
                        {
                            let title = topic
                                .get("title")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("Documentation")
                                .to_string();
                            self.workspace.page_mut(Section::Settings).detail = Some(topic);
                            self.workspace.page_mut(Section::Settings).detail_title = Some(title);
                        }
                    }
                    Some("Local runtime") => {}
                    Some(_) => {}
                    None => {
                        self.settings_open_action(self.workspace.page(Section::Settings).selected)
                    }
                }
            }
            Section::IoGateway => self.gateway_enter(selected),
            Section::Terminal => {}
        }
    }

    fn gateway_enter(&mut self, selected: serde_json::Value) {
        if let Some(path) = selected.get("path").and_then(serde_json::Value::as_str) {
            if let Some(method) = selected.get("method").and_then(serde_json::Value::as_str) {
                let request = serde_json::json!({
                    "method": method,
                    "path": path,
                    "query": selected.get("query").cloned().unwrap_or_else(|| serde_json::json!({})),
                    "body": selected.get("body").cloned().unwrap_or(serde_json::Value::Null),
                    "form": selected.get("form").cloned().unwrap_or(serde_json::Value::Null),
                });
                let name = selected
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("IO-Gateway API action");
                let help = selected
                    .get("requestHelp")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("Edit the request JSON. Non-GET calls require confirmation.");
                self.open_workspace_prompt(
                    format!("{name} · request"),
                    help,
                    serde_json::to_string_pretty(&request).unwrap_or_default(),
                    WorkspacePromptKind::GatewayRequest,
                );
                return;
            }
            let query = if path == "/usage/mobile.json" {
                vec![
                    ("hours".into(), "24".into()),
                    ("bucket_minutes".into(), "15".into()),
                    ("per_model".into(), "false".into()),
                ]
            } else if path == "/usage/context-history.json" {
                vec![
                    ("hours".into(), "24".into()),
                    ("bucket_minutes".into(), "15".into()),
                    ("per_model".into(), "false".into()),
                ]
            } else {
                Vec::new()
            };
            let title = selected
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(path)
                .to_string();
            self.gateway_request(Method::GET, path.into(), query, None, title);
            return;
        }
        let page = self.workspace.page_mut(Section::IoGateway);
        page.detail = Some(selected.clone());
        page.detail_title = Some(
            selected
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Gateway item")
                .to_string(),
        );
    }

    fn project_enter(&mut self, selected: serde_json::Value) {
        let detail_title = self.workspace.page(Section::Projects).detail_title.clone();
        if detail_title
            .as_deref()
            .is_some_and(|title| title.starts_with("Files"))
        {
            let kind = selected
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if kind == "directory" {
                self.project_files_action(Some(selected));
            } else {
                self.project_file_open_action(selected);
            }
            return;
        }
        if detail_title.as_deref() == Some("Git status") {
            if let Some(path) = selected.get("path").and_then(serde_json::Value::as_str) {
                let Some(project) = self.workspace.page(Section::Projects).context.clone() else {
                    return;
                };
                let staged = selected
                    .get("status")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|status| {
                        status
                            .chars()
                            .next()
                            .is_some_and(|ch| ch != ' ' && ch != '?')
                    });
                self.workspace_request(
                    Section::Projects,
                    Method::GET,
                    vec!["api".into(), "git".into(), "diff".into()],
                    vec![
                        ("project".into(), project),
                        ("file".into(), path.into()),
                        ("staged".into(), staged.to_string()),
                    ],
                    None,
                    WorkspaceActionEffect::Detail(format!("Git diff · {path}")),
                );
            }
            return;
        }
        if detail_title.as_deref() == Some("Project sessions") {
            if let Some(id) = selected.get("id").and_then(serde_json::Value::as_str) {
                self.projects_panel_open = false;
                self.open_session(id.to_string());
            }
            return;
        }
        let Some(project_ref) = selected.get("id").and_then(serde_json::Value::as_str) else {
            return;
        };
        self.workspace.page_mut(Section::Projects).context = selected
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        self.workspace_request(
            Section::Projects,
            Method::GET,
            vec![
                "api".into(),
                "projects".into(),
                project_ref.into(),
                "sessions".into(),
            ],
            vec![("limit".into(), "50".into()), ("offset".into(), "0".into())],
            None,
            WorkspaceActionEffect::Detail("Project sessions".into()),
        );
    }

    fn project_reference(&self, selected: Option<&serde_json::Value>) -> Option<String> {
        if self.workspace.page(Section::Projects).detail.is_some() {
            return self.workspace.page(Section::Projects).context.clone();
        }
        selected
            .and_then(|item| item.get("id").and_then(serde_json::Value::as_str))
            .map(str::to_string)
            .or_else(|| self.workspace.page(Section::Projects).context.clone())
    }

    fn project_files_action(&mut self, selected: Option<serde_json::Value>) {
        let project_ref = self.project_reference(selected.as_ref());
        let Some(project_ref) = project_ref else {
            self.notify("Select a project first.");
            return;
        };
        let in_files = self
            .workspace
            .page(Section::Projects)
            .detail_title
            .as_deref()
            .is_some_and(|title| title.starts_with("Files"));
        if in_files
            && selected
                .as_ref()
                .and_then(|item| item.get("type"))
                .and_then(serde_json::Value::as_str)
                == Some("directory")
        {
            if let Some(path) = selected
                .as_ref()
                .and_then(|item| item.get("path"))
                .and_then(serde_json::Value::as_str)
            {
                self.workspace.page_mut(Section::Projects).path = path.to_string();
            }
        } else if !in_files {
            self.workspace.page_mut(Section::Projects).path.clear();
        }
        let directory = self.workspace.page(Section::Projects).path.clone();
        self.workspace.page_mut(Section::Projects).context = Some(project_ref.clone());
        self.workspace_request(
            Section::Projects,
            Method::GET,
            vec!["api".into(), "projects".into(), project_ref, "files".into()],
            vec![
                (
                    "dirPath".into(),
                    if directory.is_empty() {
                        ".".into()
                    } else {
                        directory.clone()
                    },
                ),
                ("maxDepth".into(), "1".into()),
            ],
            None,
            WorkspaceActionEffect::Detail(if directory.is_empty() {
                "Files".into()
            } else {
                format!("Files · {directory}")
            }),
        );
    }

    fn project_git_action(&mut self, selected: Option<serde_json::Value>) {
        if let Some(project_ref) = self.project_reference(selected.as_ref()) {
            self.workspace.page_mut(Section::Projects).context = Some(project_ref);
            self.load_git_status();
        } else {
            self.notify("Select a project first.");
        }
    }

    fn load_git_status(&mut self) {
        let Some(project_path) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project first.");
            return;
        };
        self.workspace_request(
            Section::Projects,
            Method::GET,
            vec!["api".into(), "git".into(), "status".into()],
            vec![("project".into(), project_path)],
            None,
            WorkspaceActionEffect::Detail("Git status".into()),
        );
    }

    fn project_create_action(&mut self) {
        self.workspace_request_prompt(
            "Add project",
            "Enter a JSON object with the existing workspace path, for example {\"path\":\"/work/app\"}.",
            "{\n  \"path\": \"\"\n}".into(),
            Method::POST,
            vec!["api".into(), "projects".into(), "create".into()],
            Vec::new(),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn project_clone_action(&mut self) {
        self.workspace_request_prompt(
            "Create or clone workspace",
            "Use workspaceType=\"new\" with path and githubUrl to clone, or workspaceType=\"existing\" to add a folder.",
            "{\n  \"workspaceType\": \"new\",\n  \"path\": \"\",\n  \"githubUrl\": \"\"\n}".into(),
            Method::POST,
            vec!["api".into(), "projects".into(), "create-workspace".into()],
            Vec::new(),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn project_rename_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(project_ref) = item.get("id").and_then(serde_json::Value::as_str) else {
            return;
        };
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        self.workspace_request_prompt(
            "Rename project",
            "This changes its Workbench label, not the directory on disk.",
            serde_json::json!({"name": name}).to_string(),
            Method::PATCH,
            vec!["api".into(), "projects".into(), project_ref.into()],
            Vec::new(),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn project_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(project_ref) = item.get("id").and_then(serde_json::Value::as_str) else {
            return;
        };
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(project_ref);
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Remove project {name} from Workbench? The directory stays on disk."),
            section: Section::Projects,
            method: Method::DELETE,
            segments: vec!["api".into(), "projects".into(), project_ref.into()],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn project_file_open_action(&mut self, selected: serde_json::Value) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let Some(path) = selected.get("path").and_then(serde_json::Value::as_str) else {
            return;
        };
        self.workspace_request(
            Section::Projects,
            Method::GET,
            vec![
                "api".into(),
                "projects".into(),
                project_ref,
                "files".into(),
                "content".into(),
            ],
            vec![("filePath".into(), path.into())],
            None,
            WorkspaceActionEffect::Detail(format!("File · {path}")),
        );
    }

    fn project_file_edit_action(&mut self, selected: Option<serde_json::Value>) {
        if let Some(content) = self.workspace.page(Section::Projects).detail.as_ref()
            && let Some(text) = content.get("content").and_then(serde_json::Value::as_str)
        {
            let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
                return;
            };
            let path = content
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            self.open_workspace_prompt(
                format!("Edit {}", path),
                "Ctrl+J inserts a newline. Enter saves the file through Workbench; Esc discards this editor buffer.",
                text.into(),
                WorkspacePromptKind::WriteFile { project_ref, path },
            );
            return;
        }
        if let Some(selected) = selected {
            self.project_file_open_action(selected);
        }
    }

    fn project_file_create_action(&mut self) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let directory = self.workspace.page(Section::Projects).path.clone();
        let initial_path = if directory.is_empty() {
            "new-file.txt".into()
        } else {
            format!("{directory}/new-file.txt")
        };
        self.workspace_request_prompt(
            "Create file or folder",
            "Set filePath relative to the project. Set directory=true to create a folder.",
            serde_json::json!({"filePath": initial_path, "content":"", "directory":false})
                .to_string(),
            Method::POST,
            vec![
                "api".into(),
                "projects".into(),
                project_ref,
                "files".into(),
                "create".into(),
            ],
            Vec::new(),
            WorkspaceActionEffect::ReloadFiles,
        );
    }

    fn project_file_rename_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let Some(path) = item.get("path").and_then(serde_json::Value::as_str) else {
            return;
        };
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(path);
        self.workspace_request_prompt(
            "Rename or move file",
            "Enter the new project relative path. Moving is a rename to another folder path.",
            serde_json::json!({"oldPath": path, "newPath": name}).to_string(),
            Method::PUT,
            vec![
                "api".into(),
                "projects".into(),
                project_ref,
                "files".into(),
                "rename".into(),
            ],
            Vec::new(),
            WorkspaceActionEffect::ReloadFiles,
        );
    }

    fn project_file_copy_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let Some(path) = item.get("path").and_then(serde_json::Value::as_str) else {
            return;
        };
        let parent = path
            .rsplit_once('/')
            .map(|(parent, _)| format!("{parent}/"))
            .unwrap_or_default();
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("copy");
        self.workspace_request_prompt(
            "Copy file",
            "Enter the target path relative to the project. The source remains unchanged.",
            serde_json::json!({"sourcePath": path, "targetPath": format!("{parent}{name}.copy")})
                .to_string(),
            Method::POST,
            vec![
                "api".into(),
                "projects".into(),
                project_ref,
                "files".into(),
                "copy".into(),
            ],
            Vec::new(),
            WorkspaceActionEffect::ReloadFiles,
        );
    }

    fn project_file_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let Some(path) = item.get("path").and_then(serde_json::Value::as_str) else {
            return;
        };
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Delete project file or folder {path}?"),
            section: Section::Projects,
            method: Method::DELETE,
            segments: vec!["api".into(), "projects".into(), project_ref, "files".into()],
            query: Vec::new(),
            body: Some(serde_json::json!({"filePath": path})),
            effect: WorkspaceActionEffect::ReloadFiles,
        });
    }

    fn project_file_upload_action(&mut self) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before uploading a file.");
            return;
        };
        let target_path = self.workspace.page(Section::Projects).path.clone();
        self.open_workspace_prompt(
            "Upload a file",
            "Enter a local file path. The file is uploaded to the currently open project folder. Existing project paths follow the server's overwrite behavior.",
            String::new(),
            WorkspacePromptKind::ProjectFileUpload {
                project_ref,
                target_path,
            },
        );
    }

    fn upload_project_file(
        &mut self,
        project_ref: String,
        target_path: String,
        local_path: String,
    ) {
        let local_path = std::path::PathBuf::from(local_path.trim());
        let Some(file_name) = local_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
        else {
            self.notify("Enter a local file path that includes a file name.");
            return;
        };
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let bytes = tokio::fs::read(&local_path)
                    .await
                    .map_err(|error| format!("Could not read local file: {error}"))?;
                let response = api
                    .upload_project_file(&project_ref, &target_path, &file_name, bytes)
                    .await
                    .map_err(|error| error.message)?;
                Ok(response
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("File uploaded.")
                    .to_string())
            }
            .await;
            let _ = tx.send(Msg::FileTransfer(result));
        });
    }

    fn project_file_download_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before downloading a file.");
            return;
        };
        let Some(source_path) = selected
            .as_ref()
            .and_then(|item| item.get("path"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            self.notify("Select a project file to download.");
            return;
        };
        let default_path = source_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("download.bin")
            .to_string();
        self.open_workspace_prompt(
            "Download project file",
            "Enter a local destination path. The TUI refuses to overwrite an existing file.",
            default_path,
            WorkspacePromptKind::ProjectFileDownload {
                project_ref,
                source_path,
            },
        );
    }

    fn download_project_file(
        &mut self,
        project_ref: String,
        source_path: String,
        local_path: String,
    ) {
        let local_path = std::path::PathBuf::from(local_path.trim());
        if local_path.as_os_str().is_empty() {
            self.notify("Enter a local destination path.");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let bytes = api
                    .download_project_file(&project_ref, &source_path)
                    .await
                    .map_err(|error| error.message)?;
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&local_path)
                    .await
                    .map_err(|error| {
                        if error.kind() == std::io::ErrorKind::AlreadyExists {
                            format!(
                                "{} already exists; choose another path.",
                                local_path.display()
                            )
                        } else {
                            format!("Could not create {}: {error}", local_path.display())
                        }
                    })?;
                use tokio::io::AsyncWriteExt;
                file.write_all(&bytes).await.map_err(|error| {
                    format!("Could not write {}: {error}", local_path.display())
                })?;
                Ok(format!(
                    "Downloaded {} bytes to {}.",
                    bytes.len(),
                    local_path.display()
                ))
            }
            .await;
            let _ = tx.send(Msg::FileTransfer(result));
        });
    }

    fn git_file_action(&mut self, selected: Option<serde_json::Value>, action: &str) {
        let Some(item) = selected else { return };
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let Some(path) = item.get("path").and_then(serde_json::Value::as_str) else {
            return;
        };
        self.workspace_request(
            Section::Projects,
            Method::POST,
            vec!["api".into(), "git".into(), action.into()],
            Vec::new(),
            Some(serde_json::json!({"project": project_ref, "file": path})),
            WorkspaceActionEffect::ReloadGit,
        );
    }

    fn git_discard_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        let Some(path) = item.get("path").and_then(serde_json::Value::as_str) else {
            return;
        };
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Discard the worktree changes in {path}?"),
            section: Section::Projects,
            method: Method::POST,
            segments: vec!["api".into(), "git".into(), "discard".into()],
            query: Vec::new(),
            body: Some(serde_json::json!({"project": project_ref, "file": path})),
            effect: WorkspaceActionEffect::ReloadGit,
        });
    }

    fn git_list_action(&mut self, endpoint: &str, title: &str) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            return;
        };
        self.workspace_request(
            Section::Projects,
            Method::GET,
            vec!["api".into(), "git".into(), endpoint.into()],
            vec![("project".into(), project_ref)],
            None,
            WorkspaceActionEffect::Detail(title.into()),
        );
    }

    fn git_branch_selection(&self, selected: Option<&serde_json::Value>) -> Option<(String, bool)> {
        let branch = selected
            .and_then(serde_json::Value::as_str)
            .or_else(|| selected?.get("name").and_then(serde_json::Value::as_str))?
            .trim();
        if branch.is_empty() {
            return None;
        }
        let remote = self
            .workspace
            .page(Section::Projects)
            .detail
            .as_ref()
            .and_then(|data| data.get("remoteBranches"))
            .and_then(serde_json::Value::as_array)
            .is_some_and(|branches| branches.iter().any(|value| value.as_str() == Some(branch)));
        Some((branch.to_string(), remote))
    }

    fn git_branch_checkout_action(&mut self, selected: Option<serde_json::Value>) {
        let Some((branch, remote)) = self.git_branch_selection(selected.as_ref()) else {
            self.notify("Select a branch first.");
            return;
        };
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before checking out a branch.");
            return;
        };
        let (endpoint, body, label) = if remote {
            let Some((remote_name, remote_branch)) = branch.split_once('/') else {
                self.notify("The selected remote branch has no remote name.");
                return;
            };
            (
                vec!["checkout".to_string(), "tracking".to_string()],
                serde_json::json!({
                    "project": project_ref,
                    "remote": remote_name,
                    "branch": remote_branch,
                }),
                format!("Create or switch to a local branch tracking {branch}?"),
            )
        } else {
            (
                vec!["checkout".to_string()],
                serde_json::json!({"project": project_ref, "branch": branch}),
                format!("Check out branch {branch}?"),
            )
        };
        self.workspace_confirm = Some(WorkspaceConfirm {
            label,
            section: Section::Projects,
            method: Method::POST,
            segments: [vec!["api".into(), "git".into()], endpoint].concat(),
            query: Vec::new(),
            body: Some(body),
            effect: WorkspaceActionEffect::ReloadGit,
        });
    }

    fn git_branch_create_action(&mut self) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before creating a branch.");
            return;
        };
        self.open_workspace_prompt(
            "Create and check out branch",
            "Enter the new local branch name. The operation will be confirmed before it is sent.",
            String::new(),
            WorkspacePromptKind::GitBranchCreate { project_ref },
        );
    }

    fn git_branch_rename_action(&mut self, selected: Option<serde_json::Value>) {
        let Some((branch, remote)) = self.git_branch_selection(selected.as_ref()) else {
            self.notify("Select a branch first.");
            return;
        };
        if remote {
            self.notify(
                "Remote branches can’t be renamed locally. Create a local tracking branch first.",
            );
            return;
        }
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before renaming a branch.");
            return;
        };
        self.open_workspace_prompt(
            "Rename local branch",
            "Enter the new branch name. The rename will be confirmed before it is sent.",
            branch.clone(),
            WorkspacePromptKind::GitBranchRename {
                project_ref,
                old_branch: branch,
            },
        );
    }

    fn git_branch_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some((branch, remote)) = self.git_branch_selection(selected.as_ref()) else {
            self.notify("Select a branch first.");
            return;
        };
        if remote {
            self.notify("Remote branches can’t be deleted from this list. Use the reviewed Git operation request to select a remote.");
            return;
        }
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before deleting a branch.");
            return;
        };
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Delete local branch {branch}? Git will keep it if it is unmerged."),
            section: Section::Projects,
            method: Method::POST,
            segments: vec!["api".into(), "git".into(), "delete-branch".into()],
            query: Vec::new(),
            body: Some(serde_json::json!({"project": project_ref, "branch": branch})),
            effect: WorkspaceActionEffect::ReloadGit,
        });
    }

    fn git_api_action(&mut self) {
        let Some(project_ref) = self.workspace.page(Section::Projects).context.clone() else {
            self.notify("Select a project before running a Git action.");
            return;
        };
        self.open_workspace_prompt(
            "Git operation",
            "Enter a server Git endpoint suffix and JSON body. Non-GET operations require confirmation. Common routes: checkout, create-branch, branch/rename, stash, tag, remote/fetch, remote/pull, remote/push, operation/continue, operation/abort.",
            serde_json::json!({
                "method": "POST",
                "path": "branch/create-and-checkout",
                "body": {"project": project_ref, "branchName": ""}
            })
            .to_string(),
            WorkspacePromptKind::GitApiRequest,
        );
    }

    fn git_commit_action(&mut self) {
        let Some(status) = self.workspace.page(Section::Projects).detail.as_ref() else {
            return;
        };
        let project_ref = self
            .workspace
            .page(Section::Projects)
            .context
            .clone()
            .unwrap_or_default();
        let head = status
            .get("head")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let target = status
            .get("targetRef")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let index = status
            .get("indexTree")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let files = status
            .get("files")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|file| {
                file.get("status")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|status| {
                        status
                            .chars()
                            .next()
                            .is_some_and(|ch| ch != ' ' && ch != '?')
                    })
            })
            .filter_map(|file| {
                file.get("path")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .collect::<Vec<_>>();
        if files.is_empty() {
            self.notify("Stage at least one file before committing.");
            return;
        }
        if head.is_empty() || target.is_empty() || index.is_empty() {
            self.notify("The staged index can’t be safely reviewed yet. Refresh Git status after resolving any conflicts.");
            return;
        }
        self.open_workspace_prompt(
            "Commit staged files",
            format!("Reviewed {} staged file(s). Enter the commit message; the server validates that HEAD, branch, and index have not changed.", files.len()),
            String::new(),
            WorkspacePromptKind::GitCommit {
                project_ref,
                files,
                expected_head: head.into(),
                expected_target_ref: target.into(),
                expected_index_tree: index.into(),
            },
        );
    }

    fn database_connection_id(&self, selected: Option<&serde_json::Value>) -> Option<i64> {
        selected
            .and_then(|item| item.get("id").and_then(serde_json::Value::as_i64))
            .or_else(|| {
                self.workspace
                    .page(Section::Database)
                    .context
                    .as_deref()?
                    .parse()
                    .ok()
            })
    }

    fn database_connection_action(&mut self, selected: Option<serde_json::Value>) {
        let id = selected
            .as_ref()
            .and_then(|item| item.get("id"))
            .and_then(serde_json::Value::as_i64);
        let (title, method, segments, initial) = if let Some(id) = id {
            let mut profile = selected.unwrap_or_default();
            if let Some(object) = profile.as_object_mut() {
                for field in [
                    "id",
                    "createdAt",
                    "updatedAt",
                    "hasPassword",
                    "lastTestStatus",
                    "lastTestMessage",
                    "lastTestedAt",
                ] {
                    object.remove(field);
                }
            }
            (
                "Edit database connection",
                Method::PUT,
                vec![
                    "api".into(),
                    "database".into(),
                    "connections".into(),
                    id.to_string(),
                ],
                serde_json::to_string_pretty(&profile).unwrap_or_default(),
            )
        } else {
            (
                "Add database connection",
                Method::POST,
                vec!["api".into(), "database".into(), "connections".into()],
                "{\n  \"name\": \"Local SQLite\",\n  \"type\": \"sqlite\",\n  \"filePath\": \"/path/to/database.sqlite\"\n}".into(),
            )
        };
        self.workspace_request_prompt(
            title,
            "Edit the connection JSON. Types: postgresql, mysql, mariadb, sqlite. A password is sent only to Workbench and is not saved in TUI settings.",
            initial,
            method,
            segments,
            Vec::new(),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn database_is_table_view(&self) -> bool {
        self.workspace
            .page(Section::Database)
            .detail_title
            .as_deref()
            .is_some_and(|title| title.starts_with("Table data") || title == "Row view")
    }

    fn database_table_options_action(&mut self) {
        let Some(scope) = self.workspace.page(Section::Database).scope.as_ref() else {
            self.notify("Open a database table first.");
            return;
        };
        let initial = serde_json::json!({
            "filters": scope.get("filters").cloned().unwrap_or_else(|| serde_json::json!([])),
            "sort": scope.get("sort").cloned().unwrap_or_else(|| serde_json::json!([])),
        });
        self.open_workspace_prompt(
            "Filter and sort table rows",
            "Use filters with columnName, operator, and value; use sort with columnName and direction (asc/desc). The server validates field names and values.",
            serde_json::to_string_pretty(&initial).unwrap_or_default(),
            WorkspacePromptKind::DatabaseTableOptions,
        );
    }

    fn database_table_page_action(&mut self, next: bool) {
        let page = self.workspace.page(Section::Database);
        let Some(table_data) = page.detail.as_ref().and_then(|value| value.get("data")) else {
            self.notify("Open a database table before paging rows.");
            return;
        };
        let offset = table_data
            .get("offset")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize;
        let limit = table_data
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(50) as usize;
        let has_more = table_data
            .get("hasMore")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if next && !has_more {
            self.notify("You are on the last page of rows.");
            return;
        }
        let target = if next {
            offset.saturating_add(limit.max(1))
        } else {
            offset.saturating_sub(limit.max(1))
        };
        self.load_database_table(target);
    }

    fn database_table_scope_body(&self) -> Option<serde_json::Value> {
        let scope = self.workspace.page(Section::Database).scope.as_ref()?;
        Some(serde_json::json!({
            "tableName": scope.get("tableName").cloned().unwrap_or_default(),
            "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
            "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
        }))
    }

    fn database_row_primary_keys(
        &self,
        row: &serde_json::Value,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let columns = self
            .workspace
            .page(Section::Database)
            .detail
            .as_ref()?
            .get("data")?
            .get("columns")?
            .as_array()?;
        let mut keys = serde_json::Map::new();
        for column in columns.iter().filter(|column| {
            column
                .get("isPrimaryKey")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        }) {
            let Some(name) = column.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if let Some(value) = row.get(name) {
                keys.insert(name.into(), value.clone());
            }
        }
        (!keys.is_empty()).then_some(keys)
    }

    fn database_row_add_action(&mut self) {
        let Some(id) = self.database_connection_id(None) else {
            self.notify("Select a database connection first.");
            return;
        };
        let Some(mut body) = self.database_table_scope_body() else {
            self.notify("Open a database table first.");
            return;
        };
        body["columnValues"] = serde_json::json!({});
        self.workspace_request_prompt(
            "Add database row",
            "Edit columnValues. The server validates required fields, types, defaults, and constraints.",
            serde_json::to_string_pretty(&body).unwrap_or_default(),
            Method::POST,
            vec![
                "api".into(),
                "database".into(),
                "connections".into(),
                id.to_string(),
                "table-data".into(),
                "row-add".into(),
            ],
            Vec::new(),
            WorkspaceActionEffect::ReloadDatabaseTable,
        );
    }

    fn database_row_edit_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(id) = self.database_connection_id(None) else {
            return;
        };
        let Some(row) = selected else { return };
        let Some(primary_key_values) = self.database_row_primary_keys(&row) else {
            self.notify("This table has no usable primary key in the displayed metadata; row-safe editing is unavailable.");
            return;
        };
        let Some(mut body) = self.database_table_scope_body() else {
            return;
        };
        body["primaryKeyValues"] = serde_json::Value::Object(primary_key_values);
        body["originalValues"] = row.clone();
        body["columnValues"] = row;
        self.workspace_request_prompt(
            "Edit database row",
            "Review the original snapshot and edit columnValues. The server rejects stale row snapshots and unsafe multi-row changes.",
            serde_json::to_string_pretty(&body).unwrap_or_default(),
            Method::POST,
            vec![
                "api".into(),
                "database".into(),
                "connections".into(),
                id.to_string(),
                "table-data".into(),
                "row-edit".into(),
            ],
            Vec::new(),
            WorkspaceActionEffect::ReloadDatabaseTable,
        );
    }

    fn database_row_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(id) = self.database_connection_id(None) else {
            return;
        };
        let Some(row) = selected else { return };
        let Some(primary_key_values) = self.database_row_primary_keys(&row) else {
            self.notify("This table has no usable primary key in the displayed metadata; safe row deletion is unavailable.");
            return;
        };
        let Some(mut body) = self.database_table_scope_body() else {
            return;
        };
        let table_name = body
            .get("tableName")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("table")
            .to_string();
        body["primaryKeyValues"] = serde_json::Value::Object(primary_key_values);
        body["originalValues"] = row;
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!(
                "Delete the selected row from {table_name}? The server verifies its snapshot before deleting."
            ),
            section: Section::Database,
            method: Method::POST,
            segments: vec![
                "api".into(),
                "database".into(),
                "connections".into(),
                id.to_string(),
                "table-data".into(),
                "row-delete".into(),
            ],
            query: Vec::new(),
            body: Some(body),
            effect: WorkspaceActionEffect::ReloadDatabaseTable,
        });
    }

    fn database_paste_action(&mut self) {
        let Some(scope) = self.workspace.page(Section::Database).scope.as_ref() else {
            self.notify("Open a database table first.");
            return;
        };
        let initial = serde_json::json!({
            "sourceColumns": [{"name": "id"}],
            "sourceRows": [{"id": 1}],
            "valueFormat": "native-json",
        });
        self.open_workspace_prompt(
            "Paste rows into table",
            format!("Paste or edit structured rows for {}. This inserts into the active table and requires confirmation.", scope.get("tableName").and_then(serde_json::Value::as_str).unwrap_or("table")),
            serde_json::to_string_pretty(&initial).unwrap_or_default(),
            WorkspacePromptKind::DatabasePaste,
        );
    }

    fn database_export_action(&mut self) {
        let Some(scope) = self.workspace.page(Section::Database).scope.clone() else {
            self.notify("Open a database table before exporting it.");
            return;
        };
        let Some(connection_id) = scope
            .get("connectionId")
            .and_then(serde_json::Value::as_i64)
        else {
            self.notify("The selected database connection is missing.");
            return;
        };
        let file_name = format!(
            "{}.json",
            scope
                .get("tableName")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("table")
        );
        self.open_workspace_prompt(
            "Export portable table",
            "Enter a local destination path. The file is created locally and existing files are not overwritten.",
            file_name,
            WorkspacePromptKind::DatabaseExport {
                connection_id,
                scope,
            },
        );
    }

    fn database_export_to_local(
        &mut self,
        connection_id: i64,
        scope: serde_json::Value,
        destination: String,
    ) {
        let destination = std::path::PathBuf::from(destination.trim());
        if destination.as_os_str().is_empty() {
            self.notify("Enter a local destination path.");
            return;
        }
        let body = serde_json::json!({
            "tableName": scope.get("tableName").cloned().unwrap_or_default(),
            "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
            "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
            "includeData": true,
        });
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let response = api
                    .request_json::<serde_json::Value>(
                        Method::POST,
                        &[
                            "api",
                            "database",
                            "connections",
                            &connection_id.to_string(),
                            "export",
                            "portable",
                        ],
                        &[],
                        Some(body),
                    )
                    .await
                    .map_err(|error| error.message)?;
                let payload = response
                    .get("payload")
                    .cloned()
                    .ok_or_else(|| "The server returned no portable export payload.".to_string())?;
                let bytes = serde_json::to_vec_pretty(&payload)
                    .map_err(|error| format!("Could not encode portable export: {error}"))?;
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&destination)
                    .await
                    .map_err(|error| {
                        if error.kind() == std::io::ErrorKind::AlreadyExists {
                            format!(
                                "{} already exists; choose another path.",
                                destination.display()
                            )
                        } else {
                            format!("Could not create {}: {error}", destination.display())
                        }
                    })?;
                use tokio::io::AsyncWriteExt;
                file.write_all(&bytes).await.map_err(|error| {
                    format!("Could not write {}: {error}", destination.display())
                })?;
                Ok(format!(
                    "Exported portable table to {}.",
                    destination.display()
                ))
            }
            .await;
            let _ = tx.send(Msg::FileTransfer(result));
        });
    }

    fn database_import_action(&mut self) {
        let Some(scope) = self.workspace.page(Section::Database).scope.clone() else {
            self.notify("Open a database connection before importing portable data.");
            return;
        };
        let Some(connection_id) = scope
            .get("connectionId")
            .and_then(serde_json::Value::as_i64)
            .or_else(|| self.database_connection_id(None))
        else {
            self.notify("Select a database connection first.");
            return;
        };
        self.open_workspace_prompt(
            "Import portable table",
            "Enter a local portable JSON file path. The TUI reads the file locally, then asks before importing it. Existing tables are never overwritten.",
            String::new(),
            WorkspacePromptKind::DatabaseImport {
                connection_id,
                scope,
            },
        );
    }

    fn database_transfer_action(&mut self) {
        let Some(scope) = self.workspace.page(Section::Database).scope.clone() else {
            self.notify("Open a source table before creating a transfer job.");
            return;
        };
        let Some(connection_id) = scope
            .get("connectionId")
            .and_then(serde_json::Value::as_i64)
        else {
            return;
        };
        let source_table = scope.get("tableName").cloned().unwrap_or_default();
        let body = serde_json::json!({
            "mode": "table-copy",
            "source": {
                "connectionId": connection_id,
                "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
                "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
                "tableName": source_table,
            },
            "target": {
                "connectionId": connection_id,
                "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
                "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
                "tableName": "",
            },
        });
        self.open_workspace_prompt(
            "Create database transfer",
            "Set a target connectionId/databaseName/schemaName/tableName and choose table-copy, schema-only, or schema-and-data. The action is confirmed before the job starts.",
            serde_json::json!({"method":"POST","path":"transfers","body":body}).to_string(),
            WorkspacePromptKind::DatabaseApiRequest,
        );
    }

    fn database_api_action(&mut self) {
        let connection = self.database_connection_id(None);
        let (path, body) = if let Some(id) = connection {
            if let Some(scope) = self.workspace.page(Section::Database).scope.as_ref() {
                (
                    format!("connections/{id}/table-data/row-add"),
                    serde_json::json!({
                        "tableName": scope.get("tableName").cloned().unwrap_or_default(),
                        "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
                        "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
                        "columnValues": {},
                    }),
                )
            } else {
                (format!("connections/{id}/test"), serde_json::json!({}))
            }
        } else {
            ("jobs".into(), serde_json::json!({}))
        };
        self.open_workspace_prompt(
            "Database API request",
            "Enter a database endpoint suffix and JSON body. Non-GET requests require confirmation. This gives keyboard access to query, row, import/export, transfer, and job contracts.",
            serde_json::json!({"method":"POST","path":path,"body":body}).to_string(),
            WorkspacePromptKind::DatabaseApiRequest,
        );
    }

    fn database_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(id) = item.get("id").and_then(serde_json::Value::as_i64) else {
            return;
        };
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("connection");
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Delete database connection {name} and its saved secret?"),
            section: Section::Database,
            method: Method::DELETE,
            segments: vec![
                "api".into(),
                "database".into(),
                "connections".into(),
                id.to_string(),
            ],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn database_test_action(&mut self, selected: Option<serde_json::Value>) {
        if selected
            .as_ref()
            .and_then(|item| item.get("type"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| kind != "connection")
        {
            return self.database_table_action(selected);
        }
        let Some(id) = self.database_connection_id(selected.as_ref()) else {
            self.notify("Select a saved database connection first.");
            return;
        };
        self.workspace_request(
            Section::Database,
            Method::POST,
            vec![
                "api".into(),
                "database".into(),
                "connections".into(),
                id.to_string(),
                "test".into(),
            ],
            Vec::new(),
            Some(serde_json::json!({})),
            WorkspaceActionEffect::Detail("Connection test".into()),
        );
    }

    fn database_query_action(&mut self) {
        let page = self.workspace.page(Section::Database);
        let selected = crate::workspace::workspace_record(
            Section::Database,
            page.detail.as_ref().or(page.data.as_ref()),
            page.selected,
        );
        let Some(id) = self.database_connection_id(selected) else {
            self.notify("Select or open a database connection first.");
            return;
        };
        self.open_workspace_prompt(
            "SQL query",
            "Enter SQL. Use Ctrl+J for a new line; Enter runs it. Mutating statements execute immediately on the server.",
            String::new(),
            WorkspacePromptKind::Sql { connection_id: id },
        );
    }

    fn database_enter(&mut self, selected: serde_json::Value) {
        let detail_title = self.workspace.page(Section::Database).detail_title.clone();
        if detail_title.as_deref() == Some("Transfer jobs") {
            let Some(job_id) = selected.get("id").and_then(serde_json::Value::as_str) else {
                return;
            };
            self.workspace_request(
                Section::Database,
                Method::GET,
                vec![
                    "api".into(),
                    "database".into(),
                    "jobs".into(),
                    job_id.into(),
                ],
                Vec::new(),
                None,
                WorkspaceActionEffect::Detail("Transfer job".into()),
            );
            return;
        }
        if detail_title
            .as_deref()
            .is_some_and(|title| title.starts_with("Table data"))
        {
            let page = self.workspace.page_mut(Section::Database);
            let Some(scope) = page.scope.as_mut() else {
                return;
            };
            scope["returnTitle"] =
                serde_json::Value::String(detail_title.unwrap_or_else(|| "Table data".into()));
            page.detail_title = Some("Row view".into());
            return;
        }
        if detail_title.as_deref() == Some("Row view") {
            return;
        }
        let page = self.workspace.page(Section::Database);
        let in_explorer = page.detail.is_some();
        let Some(id) = self.database_connection_id(Some(&selected)) else {
            return;
        };
        if !in_explorer {
            self.workspace.page_mut(Section::Database).context = Some(id.to_string());
            self.workspace_request(
                Section::Database,
                Method::GET,
                vec![
                    "api".into(),
                    "database".into(),
                    "connections".into(),
                    id.to_string(),
                    "explorer".into(),
                ],
                vec![("nodeType".into(), "connection".into())],
                None,
                WorkspaceActionEffect::Detail(format!(
                    "Explorer · {}",
                    selected
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Connection")
                )),
            );
            return;
        }
        let node_type = selected
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let name = selected
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Object");
        if selected
            .get("hasChildren")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let mut query = vec![("nodeType".into(), node_type.to_ascii_lowercase())];
            for key in ["databaseName", "schemaName"] {
                if let Some(value) = selected.get(key).and_then(serde_json::Value::as_str) {
                    query.push((key.into(), value.into()));
                }
            }
            self.workspace_request(
                Section::Database,
                Method::GET,
                vec![
                    "api".into(),
                    "database".into(),
                    "connections".into(),
                    id.to_string(),
                    "explorer".into(),
                ],
                query,
                None,
                WorkspaceActionEffect::Detail(format!("Explorer · {name}")),
            );
        } else {
            let mut query = vec![("objectType".into(), node_type.to_ascii_lowercase())];
            for key in [
                "name",
                "databaseName",
                "schemaName",
                "parentName",
                "identity",
            ] {
                if let Some(value) = selected.get(key).and_then(serde_json::Value::as_str) {
                    query.push((key.into(), value.into()));
                }
            }
            self.workspace_request(
                Section::Database,
                Method::GET,
                vec![
                    "api".into(),
                    "database".into(),
                    "connections".into(),
                    id.to_string(),
                    "object-details".into(),
                ],
                query,
                None,
                WorkspaceActionEffect::Detail(format!("{name} · details")),
            );
        }
    }

    fn database_table_action(&mut self, selected: Option<serde_json::Value>) {
        let page = self.workspace.page(Section::Database);
        let selected = selected.or_else(|| {
            crate::workspace::workspace_record(
                Section::Database,
                page.detail.as_ref().or(page.data.as_ref()),
                page.selected,
            )
            .cloned()
        });
        let Some(item) = selected else { return };
        let Some(id) = self.database_connection_id(Some(&item)) else {
            return;
        };
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let mut scope = serde_json::json!({
            "connectionId": id,
            "tableName": name,
            "offset": 0,
            "limit": 50,
            "filters": [],
            "sort": [],
        });
        for key in ["databaseName", "schemaName"] {
            if let Some(value) = item.get(key).and_then(serde_json::Value::as_str) {
                scope[key] = serde_json::Value::String(value.into());
            }
        }
        self.workspace.page_mut(Section::Database).scope = Some(scope);
        self.load_database_table(0);
    }

    fn load_database_table(&mut self, offset: usize) {
        let Some(mut scope) = self.workspace.page(Section::Database).scope.clone() else {
            self.notify("Open a database table first.");
            return;
        };
        let id = scope
            .get("connectionId")
            .and_then(serde_json::Value::as_i64)
            .or_else(|| self.database_connection_id(None));
        let Some(id) = id else {
            self.notify("Select a database connection first.");
            return;
        };
        scope["offset"] = serde_json::Value::from(offset);
        self.workspace.page_mut(Section::Database).scope = Some(scope.clone());
        let body = serde_json::json!({
            "tableName": scope.get("tableName").cloned().unwrap_or_default(),
            "databaseName": scope.get("databaseName").cloned().unwrap_or(serde_json::Value::Null),
            "schemaName": scope.get("schemaName").cloned().unwrap_or(serde_json::Value::Null),
            "offset": offset,
            "limit": scope.get("limit").cloned().unwrap_or(serde_json::Value::from(50)),
            "includeTotalCount": true,
            "filters": scope.get("filters").cloned().unwrap_or_else(|| serde_json::json!([])),
            "sort": scope.get("sort").cloned().unwrap_or_else(|| serde_json::json!([])),
        });
        self.workspace_request(
            Section::Database,
            Method::POST,
            vec![
                "api".into(),
                "database".into(),
                "connections".into(),
                id.to_string(),
                "table-data".into(),
                "query".into(),
            ],
            Vec::new(),
            Some(body),
            WorkspaceActionEffect::Detail(format!(
                "Table data · {}",
                scope
                    .get("tableName")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("table")
            )),
        );
    }

    fn schedule_edit_action(&mut self, selected: Option<serde_json::Value>) {
        let id = selected
            .as_ref()
            .and_then(|item| item.get("id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let mut body = selected.unwrap_or_else(|| serde_json::json!({
            "name": "Daily check",
            "prompt": "",
            "projectPath": self.chat.session.as_ref().map(|session| session.project_path.clone()).unwrap_or_default(),
            "provider": "claude",
            "model": null,
            "effort": null,
            "days": 127,
            "timeOfDay": "09:00",
            "access": "read_only",
            "allowedTools": [],
            "notify": "needed",
            "timeLimitMinutes": 15,
            "ifMissed": "run",
            "enabled": true
        }));
        if let Some(object) = body.as_object_mut() {
            for field in [
                "id",
                "userId",
                "nextRunAt",
                "lastRun",
                "createdAt",
                "updatedAt",
            ] {
                object.remove(field);
            }
        }
        let method = if id.is_some() {
            Method::PUT
        } else {
            Method::POST
        };
        let mut segments = vec!["api".into(), "schedules".into()];
        if let Some(id) = id {
            segments.push(id);
        }
        self.workspace_request_prompt(
            if method == Method::PUT { "Edit schedule" } else { "New schedule" },
            "Edit JSON fields. days is a 7-bit weekday mask (127 every day); timeOfDay is HH:MM; access is read_only/edit/full; notify is always/needed/failure; ifMissed is run/skip.",
            serde_json::to_string_pretty(&body).unwrap_or_default(),
            method,
            segments,
            Vec::new(),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn schedule_run_action(&mut self, selected: Option<serde_json::Value>) {
        if self
            .workspace
            .page(Section::Schedule)
            .detail_title
            .as_deref()
            == Some("Recent runs")
        {
            self.notify("Return to the schedule list before starting a new run.");
            return;
        }
        let Some(id) = selected
            .as_ref()
            .and_then(|item| item.get("id"))
            .and_then(serde_json::Value::as_str)
        else {
            return;
        };
        let name = selected
            .as_ref()
            .and_then(|item| item.get("name"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(id);
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Run schedule {name} now? This starts an agent run on the server."),
            section: Section::Schedule,
            method: Method::POST,
            segments: vec!["api".into(), "schedules".into(), id.into(), "run".into()],
            query: Vec::new(),
            body: Some(serde_json::json!({})),
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn schedule_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
            return;
        };
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(id);
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Delete schedule {name}? Its existing reports stay in Notifications."),
            section: Section::Schedule,
            method: Method::DELETE,
            segments: vec!["api".into(), "schedules".into(), id.into()],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn schedule_toggle_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(mut item) = selected else { return };
        let Some(id) = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let enabled = item
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        item["enabled"] = serde_json::Value::Bool(!enabled);
        if let Some(object) = item.as_object_mut() {
            for field in [
                "id",
                "userId",
                "nextRunAt",
                "lastRun",
                "createdAt",
                "updatedAt",
            ] {
                object.remove(field);
            }
        }
        self.workspace_request(
            Section::Schedule,
            Method::PUT,
            vec!["api".into(), "schedules".into(), id],
            Vec::new(),
            Some(item),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn schedule_allow_tool_action(&mut self, selected: Option<serde_json::Value>) {
        let page = self.workspace.page(Section::Schedule);
        let schedule_id = if page.detail_title.as_deref() == Some("Recent runs") {
            page.context.clone()
        } else {
            selected
                .as_ref()
                .and_then(|item| item.get("id"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        let Some(id) = schedule_id else { return };
        let blocked_tool = selected
            .as_ref()
            .and_then(|item| item.get("blockedTools"))
            .and_then(serde_json::Value::as_array)
            .and_then(|tools| {
                tools.iter().find(|tool| {
                    tool.get("canAllow")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false)
                })
            })
            .and_then(|tool| tool.get("name").and_then(serde_json::Value::as_str))
            .unwrap_or_default();
        if blocked_tool.is_empty() {
            self.notify("Select a recent run that lists a tool that can be allowed.");
            return;
        }
        self.workspace_request_prompt(
            "Allow a blocked schedule tool",
            "Review the tool from this run. The server rejects tools that cannot be safely allowed.",
            serde_json::json!({"tool": blocked_tool}).to_string(),
            Method::POST,
            vec!["api".into(), "schedules".into(), id, "allow-tool".into()],
            Vec::new(),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn notification_read_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(id) = selected
            .as_ref()
            .and_then(|item| item.get("id"))
            .and_then(serde_json::Value::as_str)
        else {
            return;
        };
        self.workspace_request(
            Section::Notifications,
            Method::POST,
            vec![
                "api".into(),
                "notifications".into(),
                id.into(),
                "read".into(),
            ],
            Vec::new(),
            Some(serde_json::json!({})),
            WorkspaceActionEffect::Refresh,
        );
    }

    fn notification_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
            return;
        };
        let title = item
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(id);
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Delete notification {title}?"),
            section: Section::Notifications,
            method: Method::DELETE,
            segments: vec!["api".into(), "notifications".into(), id.into()],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn settings_open_action(&mut self, selected: usize) {
        if selected == 4 {
            let page = self.workspace.page_mut(Section::Settings);
            page.detail_title = Some("Appearance · local TUI settings".into());
            page.detail = Some(serde_json::json!({
                "accent": self.config.appearance.accent,
                "compactNavigation": self.config.appearance.compact_navigation,
                "desktopNotifications": self.config.desktop_notifications,
                "storage": "private local TUI config"
            }));
            return;
        }
        if selected == 8 {
            self.settings_documentation_open();
            return;
        }
        let (title, segments, query) = match selected {
            0 => (
                "Server status",
                vec!["api", "settings", "server-status"],
                Vec::new(),
            ),
            1 => (
                "Direct AI and gateway settings",
                vec!["api", "settings", "direct-ai"],
                Vec::new(),
            ),
            2 => (
                "Notification preferences",
                vec!["api", "settings", "notification-preferences"],
                Vec::new(),
            ),
            3 => (
                "Agent accounts, permissions, and MCP",
                vec!["api", "settings", "mobile-overview"],
                vec![("section".into(), "agents".into())],
            ),
            5 => (
                "Git identity",
                vec!["api", "user", "git-config"],
                Vec::new(),
            ),
            6 => ("API keys", vec!["api", "settings", "api-keys"], Vec::new()),
            7 => (
                "Credentials",
                vec!["api", "settings", "credentials"],
                Vec::new(),
            ),
            _ => return,
        };
        self.workspace_request(
            Section::Settings,
            Method::GET,
            segments.into_iter().map(str::to_string).collect(),
            query,
            None,
            WorkspaceActionEffect::Detail(title.into()),
        );
    }

    fn settings_edit_action(&mut self, selected: usize) {
        let page = self.workspace.page(Section::Settings);
        let selected = match page.detail_title.as_deref() {
            Some(title) if title.starts_with("Direct AI") => 1,
            Some("Notification preferences") => 2,
            Some("Git identity") => 5,
            _ => selected,
        };
        if page.detail_title.as_deref() == Some("Server profiles") {
            let Some(profile) = crate::workspace::workspace_record(
                Section::Settings,
                page.detail.as_ref(),
                page.selected,
            ) else {
                self.notify("Select a saved server profile first.");
                return;
            };
            let Some(url) = profile.get("url").and_then(serde_json::Value::as_str) else {
                return;
            };
            self.open_workspace_prompt(
                "Edit server profile",
                "Change its label or URL. Changing the URL clears the saved sign-in and proxy headers for this profile.",
                serde_json::json!({
                    "name": profile.get("name").and_then(serde_json::Value::as_str).unwrap_or("Server"),
                    "url": url
                }).to_string(),
                WorkspacePromptKind::ServerProfileEdit { original_url: url.into() },
            );
            return;
        }
        if page.detail_title.as_deref() == Some("Documentation") {
            self.open_workspace_prompt(
                "Search documentation",
                "Search topic titles and text. Leave blank to show every built-in topic.",
                self.settings_document_query.clone(),
                WorkspacePromptKind::DocumentationSearch,
            );
            return;
        }
        if page
            .detail_title
            .as_deref()
            .is_some_and(|title| title.starts_with("Agent accounts"))
        {
            let provider = self.settings_agent_provider.clone();
            let settings = page
                .detail
                .as_ref()
                .and_then(|value| value.get("agents"))
                .and_then(|agents| agents.get("permissions"))
                .and_then(|permissions| permissions.get(&provider))
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            self.workspace_request_prompt(
                format!("Edit {provider} agent settings"),
                "Edit the provider settings object shown by the server. Secrets and local executable paths are not copied into this editor.",
                serde_json::to_string_pretty(&settings).unwrap_or_else(|_| "{}".into()),
                Method::PUT,
                vec![
                    "api".into(),
                    "settings".into(),
                    "agent".into(),
                    provider.clone(),
                ],
                Vec::new(),
                WorkspaceActionEffect::ReloadSettings {
                    endpoint: "mobile-overview-agents".into(),
                    title: format!("Agent accounts, permissions, and MCP · {provider}"),
                },
            );
            return;
        }
        if page.detail_title.as_deref() == Some("Local runtime") {
            self.notify("Use s to start or x to stop a TUI-managed local server process.");
            return;
        }
        let (method, segments) = match selected {
            1 => (
                Method::PUT,
                vec!["api".into(), "settings".into(), "direct-ai".into()],
            ),
            2 => (
                Method::PUT,
                vec![
                    "api".into(),
                    "settings".into(),
                    "notification-preferences".into(),
                ],
            ),
            5 => (
                Method::POST,
                vec!["api".into(), "user".into(), "git-config".into()],
            ),
            _ => {
                self.notify("Open a server-backed Settings page first. API keys and credentials need their dedicated forms.");
                return;
            }
        };
        let initial_value = match selected {
            1 if page
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("Direct AI")) =>
            {
                let mut value = page
                    .detail
                    .as_ref()
                    .and_then(|detail| detail.get("effective").or_else(|| detail.get("config")))
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                if let Some(object) = value.as_object_mut() {
                    object.remove("gatewayApiKey");
                    object.remove("gatewayOtpSecret");
                    object.remove("apiKey");
                    object.remove("otpSecret");
                }
                value
            }
            2 => {
                let mut value = page
                    .detail
                    .as_ref()
                    .and_then(|value| value.get("preferences"))
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                if let Some(object) = value.as_object_mut() {
                    for (parent, field) in [("telegram", "botToken"), ("googleChat", "webhookUrl")]
                    {
                        if let Some(nested) = object
                            .get_mut(parent)
                            .and_then(serde_json::Value::as_object_mut)
                        {
                            nested.remove(field);
                        }
                    }
                }
                value
            }
            5 => serde_json::json!({
                "gitName": page.detail.as_ref().and_then(|value| value.get("gitName")).cloned().unwrap_or(serde_json::Value::Null),
                "gitEmail": page.detail.as_ref().and_then(|value| value.get("gitEmail")).cloned().unwrap_or(serde_json::Value::Null),
            }),
            _ => serde_json::json!({}),
        };
        let initial = serde_json::to_string_pretty(&initial_value).unwrap_or_else(|_| "{}".into());
        self.workspace_request_prompt(
            "Edit Settings JSON",
            "Review each field before saving. This transient editor is not written to TUI config.",
            initial,
            method,
            segments,
            Vec::new(),
            WorkspaceActionEffect::Detail("Saved settings".into()),
        );
    }

    fn settings_profiles_open(&mut self) {
        let current = normalize_base_url(self.api.base());
        let profiles = self
            .config
            .server_profiles
            .iter()
            .map(|profile| {
                let url = normalize_base_url(&profile.url);
                serde_json::json!({
                    "name": profile.name,
                    "url": url,
                    "username": profile.username,
                    "current": url == current,
                    "hasSavedSignIn": profile.token.is_some(),
                })
            })
            .collect::<Vec<_>>();
        let page = self.workspace.page_mut(Section::Settings);
        page.detail_title = Some("Server profiles".into());
        page.detail = Some(serde_json::json!({"profiles": profiles}));
        page.selected = 0;
    }

    fn settings_documentation_open(&mut self) {
        let terms = self
            .settings_document_query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>();
        let documentation = crate::workspace::documentation_topics()
            .into_iter()
            .filter(|topic| {
                let haystack = format!(
                    "{} {}",
                    topic
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(""),
                    topic
                        .get("body")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(""),
                )
                .to_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .collect::<Vec<_>>();
        let page = self.workspace.page_mut(Section::Settings);
        page.detail_title = Some("Documentation".into());
        page.detail = None;
        page.data = Some(serde_json::json!({"documentation": documentation}));
        page.loaded = true;
        page.error = None;
        page.selected = 0;
    }

    fn settings_profile_switch(&mut self, selected: Option<serde_json::Value>) {
        let Some(url) = selected
            .as_ref()
            .and_then(|profile| profile.get("url"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .map(|url| normalize_base_url(&url))
        else {
            return;
        };
        if normalize_base_url(self.api.base()) == url {
            self.notify("This server profile is already active.");
            return;
        }
        let Some(profile) = self
            .config
            .server_profiles
            .iter()
            .find(|profile| normalize_base_url(&profile.url) == url)
            .cloned()
        else {
            self.notify("That server profile is no longer saved.");
            self.settings_profiles_open();
            return;
        };

        if let Some(current) = self
            .config
            .server_profiles
            .iter_mut()
            .find(|saved| normalize_base_url(&saved.url) == normalize_base_url(self.api.base()))
        {
            current.token = self.api.token().map(str::to_string);
            current.headers = self.api.headers().to_vec();
            current.username = self.login.username.clone();
            current.last_session_id = self.chat.current_id.clone();
        }
        self.config.server_url = Some(url.clone());
        self.config.headers = profile.headers.clone();
        self.config.token = profile.token.clone();
        self.config.last_session_id = profile.last_session_id.clone();
        self.api = Api::new(&url, profile.token.clone(), profile.headers.clone());
        self.login.server = url;
        self.login.username = profile.username;
        self.login.headers = profile.headers;
        self.login.password.clear();
        self.login.error = None;
        self.login.status = Some("Checking the selected server profile…".into());
        self.login.busy = true;
        self.screen = Screen::Login;
        self.section = Section::Projects;
        self.workspace = WorkspaceState::default();
        self.terminal = TerminalUi::default();
        self.chat = Chat::default();
        self.switcher = None;
        self.ws = None;
        self.ws_connected = false;
        self.ws_dropped = false;
        self.persist();
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = api
                .auth_status()
                .await
                .map(|status| status.is_authenticated || !status.enabled);
            let _ = tx.send(Msg::Resumed(result));
        });
    }

    fn server_profile_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(url) = selected
            .as_ref()
            .and_then(|profile| profile.get("url"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        if normalize_base_url(&url) == normalize_base_url(self.api.base()) {
            self.notify("Switch to another server profile before removing the active one.");
            return;
        }
        let name = selected
            .and_then(|profile| {
                profile
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| url.clone());
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!(
                "Remove the saved profile {name}? Its stored sign-in will be deleted from this TUI config."
            ),
            section: Section::Settings,
            method: Method::DELETE,
            segments: vec!["__local-profile-delete".into(), normalize_base_url(&url)],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn settings_local_runtime_open(&mut self) {
        let url = normalize_base_url(self.api.base());
        if !is_loopback_server_url(&url) {
            let page = self.workspace.page_mut(Section::Settings);
            page.detail_title = Some("Local runtime".into());
            page.detail = Some(serde_json::json!({
                "status": "This profile points to a remote server.",
                "controls": "Local process controls are unavailable for remote hosts.",
            }));
            self.notify(
                "The selected Workbench server is remote; local process controls are hidden.",
            );
            return;
        }
        self.local_runtime_status = Some("Checking the local health endpoint…".into());
        self.refresh_local_runtime_detail();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let parsed = reqwest::Url::parse(&url)
                    .map_err(|error| format!("invalid local server URL: {error}"))?;
                let mut health = parsed.clone();
                let mut segments = health
                    .path_segments_mut()
                    .map_err(|_| "invalid local server path".to_string())?;
                segments.clear().push("health");
                drop(segments);
                let client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(std::time::Duration::from_secs(2))
                    .build()
                    .map_err(|error| error.to_string())?;
                let response = client
                    .get(health)
                    .send()
                    .await
                    .map_err(|error| format!("Local server is not reachable: {error}"))?;
                let status = response.status();
                let body = response
                    .text()
                    .await
                    .map_err(|error| format!("Could not read local server status: {error}"))?;
                if !status.is_success() {
                    return Err(format!("Local health endpoint returned HTTP {status}."));
                }
                let version = serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("version")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    });
                Ok(version
                    .map(|version| format!("Reachable · Workbench {version}"))
                    .unwrap_or_else(|| "Reachable · Workbench health check passed".into()))
            }
            .await;
            let _ = tx.send(Msg::LocalRuntimeProbe {
                server_url: url,
                result,
            });
        });
    }

    fn refresh_local_runtime_detail(&mut self) {
        let url = normalize_base_url(self.api.base());
        let child_status = self
            .local_runtime_child
            .as_mut()
            .map(std::process::Child::try_wait);
        let managed = match child_status {
            Some(Ok(None)) => true,
            Some(Ok(Some(status))) => {
                self.local_runtime_child = None;
                self.local_runtime_status =
                    Some(format!("Stopped · local process exited with {status}"));
                false
            }
            Some(Err(error)) => {
                self.local_runtime_status =
                    Some(format!("Could not inspect local process: {error}"));
                false
            }
            None => false,
        };
        let executable = server_executable_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "io-workbench CLI not found".into());
        let status = if managed {
            "Running · started by this TUI process"
        } else {
            self.local_runtime_status
                .as_deref()
                .unwrap_or("Status not checked")
        };
        let page = self.workspace.page_mut(Section::Settings);
        page.detail_title = Some("Local runtime".into());
        page.detail = Some(serde_json::json!({
            "status": status,
            "serverUrl": url,
            "managedByThisTui": managed,
            "serverExecutable": executable,
            "scope": "loopback profile only",
            "installUpdate": "Install or update the io-workbench CLI with the platform installer; the TUI does not download executable code.",
            "lifetime": "The TUI owns processes it starts and stops them when the TUI exits.",
        }));
    }

    fn local_runtime_start_action(&mut self) {
        if !is_loopback_server_url(self.api.base()) {
            self.notify("Local process controls are available only for a loopback server profile.");
            return;
        }
        if self.local_runtime_child.is_some() {
            self.check_local_runtime_child();
            if self.local_runtime_child.is_some() {
                self.notify("This TUI already started the local server process.");
                return;
            }
        }
        if self
            .local_runtime_status
            .as_deref()
            .is_some_and(|status| status.starts_with("Reachable"))
        {
            self.notify("A server is already responding at this loopback address. The TUI will not start a duplicate.");
            return;
        }
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Start the local io-workbench CLI for {}?", self.api.base()),
            section: Section::Settings,
            method: Method::POST,
            segments: vec!["__local-runtime-start".into()],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn start_local_runtime(&mut self) {
        let Some((host, port)) = local_server_bind(self.api.base()) else {
            self.notify("A valid loopback address without a URL path is required.");
            return;
        };
        let Some(executable) = server_executable_path() else {
            self.local_runtime_status = Some(
                "Cannot start · install the io-workbench CLI first. Use the platform installer, then refresh this page.".into(),
            );
            self.refresh_local_runtime_detail();
            self.notify("The io-workbench CLI was not found. Install it with the platform installer, then retry.");
            return;
        };
        match std::process::Command::new(&executable)
            .arg("start")
            .arg("--host")
            .arg(host)
            .arg("--port")
            .arg(port.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(child) => {
                self.local_runtime_child = Some(child);
                self.local_runtime_status = Some("Starting · waiting for health check".into());
                self.refresh_local_runtime_detail();
                self.notify("Started a local Workbench process owned by this TUI. It stops when the TUI exits unless you stop it first.");
                self.settings_local_runtime_open();
            }
            Err(error) => {
                self.local_runtime_status = Some(format!("Could not start: {error}"));
                self.refresh_local_runtime_detail();
                self.notify(format!("Could not start io-workbench: {error}"));
            }
        }
    }

    fn local_runtime_stop_action(&mut self) {
        if !is_loopback_server_url(self.api.base()) {
            self.notify("Local process controls are available only for a loopback server profile.");
            return;
        }
        if self.local_runtime_child.is_none() {
            self.notify("This TUI did not start the running process, so it cannot stop it safely.");
            return;
        }
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: "Stop the local server process started by this TUI? Remote processes cannot be stopped here.".into(),
            section: Section::Settings,
            method: Method::POST,
            segments: vec!["__local-runtime-stop".into()],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::Refresh,
        });
    }

    fn stop_local_runtime(&mut self) {
        let Some(mut child) = self.local_runtime_child.take() else {
            self.notify("There is no TUI-managed local server process to stop.");
            return;
        };
        match child.kill() {
            Ok(()) => {
                let _ = child.wait();
                self.local_runtime_status = Some("Stopped by this TUI".into());
                self.refresh_local_runtime_detail();
                self.notify("Stopped the local Workbench process started by this TUI.");
            }
            Err(error) => {
                self.local_runtime_status = Some(format!("Could not stop: {error}"));
                self.refresh_local_runtime_detail();
                self.notify(format!("Could not stop the local server process: {error}"));
            }
        }
    }

    fn check_local_runtime_child(&mut self) {
        let status = self
            .local_runtime_child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten());
        if let Some(status) = status {
            self.local_runtime_child = None;
            self.local_runtime_status =
                Some(format!("Stopped · local process exited with {status}"));
            if self
                .workspace
                .page(Section::Settings)
                .detail_title
                .as_deref()
                == Some("Local runtime")
            {
                self.refresh_local_runtime_detail();
            }
        }
    }

    fn update_appearance_detail(&mut self) {
        let page = self.workspace.page_mut(Section::Settings);
        page.detail = Some(serde_json::json!({
            "accent": self.config.appearance.accent,
            "compactNavigation": self.config.appearance.compact_navigation,
            "desktopNotifications": self.config.desktop_notifications,
            "storage": "private local TUI config"
        }));
    }

    fn api_key_create_action(&mut self) {
        self.workspace_request_prompt(
            "Create API key",
            "Enter a keyName. The new key is shown once in the result; copy it before leaving this page.",
            "{\n  \"keyName\": \"\"\n}".into(),
            Method::POST,
            vec!["api".into(), "settings".into(), "api-keys".into()],
            Vec::new(),
            WorkspaceActionEffect::Detail("New API key · copy now".into()),
        );
    }

    fn credential_create_action(&mut self) {
        self.workspace_request_prompt(
            "Create credential",
            "Enter credentialName, credentialType, credentialValue, and optional description. This editor is transient and is not saved in TUI config.",
            "{\n  \"credentialName\": \"\",\n  \"credentialType\": \"github\",\n  \"credentialValue\": \"\",\n  \"description\": \"\"\n}".into(),
            Method::POST,
            vec!["api".into(), "settings".into(), "credentials".into()],
            Vec::new(),
            WorkspaceActionEffect::ReloadSettings { endpoint: "credentials".into(), title: "Credentials".into() },
        );
    }

    fn settings_delete_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(id) = item.get("id").and_then(serde_json::Value::as_i64) else {
            return;
        };
        let is_key = self
            .workspace
            .page(Section::Settings)
            .detail_title
            .as_deref()
            == Some("API keys");
        let (kind, endpoint) = if is_key {
            ("API key", "api-keys")
        } else {
            ("credential", "credentials")
        };
        self.workspace_confirm = Some(WorkspaceConfirm {
            label: format!("Revoke this {kind}? Existing clients using it will lose access."),
            section: Section::Settings,
            method: Method::DELETE,
            segments: vec![
                "api".into(),
                "settings".into(),
                endpoint.into(),
                id.to_string(),
            ],
            query: Vec::new(),
            body: None,
            effect: WorkspaceActionEffect::ReloadSettings {
                endpoint: if is_key {
                    "api-keys".into()
                } else {
                    "credentials".into()
                },
                title: if is_key {
                    "API keys".into()
                } else {
                    "Credentials".into()
                },
            },
        });
    }

    fn settings_toggle_action(&mut self, selected: Option<serde_json::Value>) {
        let Some(item) = selected else { return };
        let Some(id) = item.get("id").and_then(serde_json::Value::as_i64) else {
            return;
        };
        let is_key = self
            .workspace
            .page(Section::Settings)
            .detail_title
            .as_deref()
            == Some("API keys");
        let endpoint = if is_key { "api-keys" } else { "credentials" };
        let active = item
            .get("isActive")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        self.workspace_request(
            Section::Settings,
            Method::PATCH,
            vec![
                "api".into(),
                "settings".into(),
                endpoint.into(),
                id.to_string(),
                "toggle".into(),
            ],
            Vec::new(),
            Some(serde_json::json!({"isActive": !active})),
            WorkspaceActionEffect::ReloadSettings {
                endpoint: if is_key {
                    "api-keys".into()
                } else {
                    "credentials".into()
                },
                title: if is_key {
                    "API keys".into()
                } else {
                    "Credentials".into()
                },
            },
        );
    }

    fn login_key(&mut self, key: KeyEvent) {
        if self.login.editor.is_some() {
            return self.headers_key(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Esc || (ctrl && key.code == KeyCode::Char('c')) {
            self.quit = true;
            return;
        }
        if self.login.busy {
            return;
        }
        let fields = LoginForm::FIELDS;
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.login.focus = (self.login.focus + 1) % fields,
            KeyCode::BackTab | KeyCode::Up => {
                self.login.focus = (self.login.focus + fields - 1) % fields
            }
            KeyCode::Enter if self.login.focus == LoginForm::HEADERS => {
                self.login.editor = Some(HeadersEditor::new(&self.login.headers));
            }
            KeyCode::Enter if self.login.focus < LoginForm::PASSWORD => self.login.focus += 1,
            KeyCode::Enter => self.submit_login(),
            _ => {
                if let Some(field) = self.login.field()
                    && edit(field, &key)
                {
                    self.login.error = None;
                }
            }
        }
    }

    /// Esc drops the changes; Enter keeps them once every row checks out.
    fn headers_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(editor) = self.login.editor.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.login.editor = None,
            KeyCode::Enter => match headers::validate(&editor.rows) {
                Ok(headers) => {
                    self.login.headers = headers;
                    self.login.editor = None;
                    self.login.error = None;
                }
                Err(error) => editor.error = Some(error),
            },
            KeyCode::Tab => editor.next_cell(),
            KeyCode::BackTab => editor.previous_cell(),
            KeyCode::Down => editor.step_row(1),
            KeyCode::Up => editor.step_row(-1),
            KeyCode::Char('n') if ctrl => editor.add_row(),
            KeyCode::Char('d') if ctrl => editor.remove_row(),
            KeyCode::Char('f') if ctrl => editor.add_cloudflare_access(),
            _ => {
                if edit(editor.cell(), &key) {
                    editor.error = None;
                }
            }
        }
    }

    /// The prompt box is always live: typing goes into it, and the keys that would
    /// get in the way of typing are Esc, Ctrl combinations, the paging keys and
    /// Up/Down once the cursor has no row left to move to.
    fn chat_key(&mut self, key: KeyEvent) {
        if self.answering_interaction_id.is_some() {
            self.interaction_answer_key(key);
            return;
        }
        if self.interaction_key(key) {
            return;
        }
        if self.command_key(key) {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code != KeyCode::Esc {
            self.esc_armed = None;
        }
        let page = self.chat.view_height.get().saturating_sub(2).max(1);
        let half = (self.chat.view_height.get() / 2).max(1);
        match key.code {
            KeyCode::Esc => self.escape(),
            KeyCode::Char('u') if ctrl => self.page_up(half),
            KeyCode::Char('d') if ctrl => self.scroll_down(half),
            KeyCode::Char('k') if ctrl => self.open_switcher(),
            KeyCode::Char('l') if ctrl => self.sign_out("Signed out.", false),
            KeyCode::Char('c') if ctrl => self.interrupt(),
            KeyCode::Char('o') if ctrl => self.toggle_tools(),
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::ALT) => self.steer_prompt(),
            KeyCode::PageUp => self.page_up(page),
            KeyCode::PageDown => self.scroll_down(page),
            KeyCode::Home if ctrl => self.scroll_up(usize::MAX / 2),
            KeyCode::End if ctrl => self.chat.scroll = 0,
            KeyCode::Up if ctrl => self.scroll_up(1),
            KeyCode::Down if ctrl => self.scroll_down(1),
            KeyCode::Enter
                if !key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                self.send_prompt()
            }
            _ => self.edit_input(key),
        }
    }

    fn input_width(&self) -> usize {
        match self.chat.input_width.get() {
            0 => 80,
            width => width,
        }
    }

    /// Editing the prompt: arrows, Home/End, Ctrl or Alt with the arrows to go by
    /// word, Backspace and Delete (also by word), and the usual Ctrl+A/E/W.
    fn edit_input(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let by_word = ctrl || alt;
        let width = self.input_width();
        let input = &mut self.chat.input;
        match key.code {
            KeyCode::Enter => input.insert("\n"),
            KeyCode::Char('j') if ctrl => input.insert("\n"),
            KeyCode::Char('a') if ctrl => input.line_start(),
            KeyCode::Char('e') if ctrl => input.line_end(),
            // Many terminals send Ctrl+H for Ctrl+Backspace.
            KeyCode::Char('w' | 'h') if ctrl => input.delete_word_left(),
            KeyCode::Char('b') if alt => input.word_left(),
            KeyCode::Char('f') if alt => input.word_right(),
            KeyCode::Char('d') if alt => input.delete_word_right(),
            KeyCode::Char(ch) if !ctrl && !alt => input.insert(ch.encode_utf8(&mut [0; 4])),
            KeyCode::Left if by_word => input.word_left(),
            KeyCode::Left => input.left(),
            KeyCode::Right if by_word => input.word_right(),
            KeyCode::Right => input.right(),
            KeyCode::Home => input.line_start(),
            KeyCode::End => input.line_end(),
            KeyCode::Backspace if by_word => input.delete_word_left(),
            KeyCode::Backspace => input.backspace(),
            KeyCode::Delete if by_word => input.delete_word_right(),
            KeyCode::Delete => input.delete(),
            // With no row left to move to, the arrows scroll the chat, which is also
            // what a mouse wheel turns into in most terminals.
            KeyCode::Up if !input.up(width) => self.scroll_up(3),
            KeyCode::Down if !input.down(width) => self.scroll_down(3),
            KeyCode::Up | KeyCode::Down => {}
            _ => {}
        }
    }

    /// Esc stops a running reply. Otherwise it needs a second press: with text in
    /// the prompt it clears it, and with an empty prompt it opens the rewind list.
    fn escape(&mut self) {
        if self.chat.running {
            self.esc_armed = None;
            return self.abort();
        }
        let intent = if self.chat.input.is_empty() {
            EscIntent::Rewind
        } else {
            EscIntent::Clear
        };
        if self
            .esc_armed
            .is_some_and(|(armed, until)| armed == intent && self.tick <= until)
        {
            self.esc_armed = None;
            match intent {
                EscIntent::Clear => self.chat.input.clear(),
                EscIntent::Rewind => self.open_rewind(),
            }
            return;
        }
        self.esc_armed = Some((intent, self.tick + ESC_TICKS));
        self.notify(match intent {
            EscIntent::Clear => "Press Esc again to clear the prompt.",
            EscIntent::Rewind => "Press Esc again to rewind to an earlier prompt.",
        });
    }

    /// Ctrl+C stops a running reply, otherwise clears the prompt.
    fn interrupt(&mut self) {
        if self.chat.running {
            return self.abort();
        }
        if self.chat.input.is_empty() {
            self.notify("Press Ctrl+Q to quit.");
        } else {
            self.chat.input.clear();
        }
    }

    fn toggle_tools(&mut self) {
        self.chat.show_tools = !self.chat.show_tools;
        self.notify(if self.chat.show_tools {
            "Showing tool output in full."
        } else {
            "Tool output collapsed."
        });
    }

    fn scroll_up(&mut self, lines: usize) {
        self.chat.scroll = (self.chat.scroll + lines).min(self.chat.max_scroll.get());
    }

    fn scroll_down(&mut self, lines: usize) {
        self.chat.scroll = self.chat.scroll.saturating_sub(lines);
    }

    /// Page Up, which at the very top goes on to fetch older messages.
    fn page_up(&mut self, page: usize) {
        let at_top = self.chat.scroll >= self.chat.max_scroll.get();
        if at_top && self.chat.older_count() > 0 && !self.chat.loading {
            return self.load_older();
        }
        self.scroll_up(page);
    }

    // ---- rewind ------------------------------------------------------------------

    fn open_rewind(&mut self) {
        let prompts: Vec<RewindPrompt> = self
            .chat
            .messages
            .iter()
            .rev()
            .filter(|message| {
                message.role == MessageRole::User && !message.id.starts_with("local-")
            })
            .map(|message| RewindPrompt {
                message_id: message.id.clone(),
                text: message.content.clone(),
            })
            .collect();
        if self.chat.session.is_none() || prompts.is_empty() {
            self.notify("There is no earlier prompt to rewind to.");
            return;
        }
        self.notice = None;
        self.rewind = Some(Rewind {
            prompts,
            cursor: 0,
            busy: false,
        });
    }

    fn rewind_key(&mut self, key: KeyEvent) {
        let Some(rewind) = self.rewind.as_mut() else {
            return;
        };
        if rewind.busy {
            return;
        }
        let last = rewind.prompts.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => self.rewind = None,
            KeyCode::Up => rewind.cursor = rewind.cursor.saturating_sub(1),
            KeyCode::Down => rewind.cursor = (rewind.cursor + 1).min(last),
            KeyCode::PageUp => rewind.cursor = rewind.cursor.saturating_sub(10),
            KeyCode::PageDown => rewind.cursor = (rewind.cursor + 10).min(last),
            KeyCode::Home => rewind.cursor = 0,
            KeyCode::End => rewind.cursor = last,
            KeyCode::Enter => self.fork_selected(),
            _ => {}
        }
    }

    /// Makes a new chat from everything before the chosen prompt. The server leaves
    /// this chat as it is and puts the prompt back as a draft to edit.
    fn fork_selected(&mut self) {
        let (Some(session_id), Some(rewind)) = (self.chat.current_id.clone(), self.rewind.as_mut())
        else {
            return;
        };
        let Some(prompt) = rewind.prompts.get(rewind.cursor) else {
            return;
        };
        rewind.busy = true;
        let message_id = prompt.message_id.clone();
        let request_id = format!(
            "tui-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        );
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api
                .fork_session(&session_id, &message_id, &request_id)
                .await;
            let _ = tx.send(Msg::Forked(result));
        });
    }

    fn on_forked(&mut self, result: Result<ForkSessionResponse, ApiError>) {
        self.rewind = None;
        match result {
            Ok(fork) => {
                let draft = fork.draft.content;
                self.open_session(fork.session.id);
                self.chat.input.set(draft);
                self.notify(
                    "Rewound. Edit the prompt and press Enter; the original chat is unchanged.",
                );
            }
            Err(error) => self.fail(error),
        }
    }

    // ---- chat switcher ---------------------------------------------------------

    /// Typing filters the list; the arrows move through it and open or close projects.
    fn switcher_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('k') {
            self.switcher = None;
            return;
        }
        if ctrl && key.code == KeyCode::Char('r') {
            return self.open_switcher();
        }
        let Some(switcher) = self.switcher.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc if switcher.filter.is_empty() => self.switcher = None,
            KeyCode::Esc => {
                switcher.filter.clear();
                switcher.clamp();
            }
            KeyCode::Up => switcher.step(-1),
            KeyCode::Down => switcher.step(1),
            KeyCode::PageUp => (0..10).for_each(|_| switcher.step(-1)),
            KeyCode::PageDown => (0..10).for_each(|_| switcher.step(1)),
            KeyCode::Home => switcher.jump(false),
            KeyCode::End => switcher.jump(true),
            KeyCode::Right => self.expand_selected(),
            KeyCode::Left => self.collapse_selected(),
            KeyCode::Enter => self.activate_selected(),
            _ => {
                if edit(&mut switcher.filter, &key) {
                    switcher.clamp();
                }
            }
        }
    }

    fn selected_row(&self) -> Option<Row> {
        self.switcher.as_ref().and_then(Switcher::selected)
    }

    fn expand_project(&mut self, index: usize) {
        let Some(node) = self
            .switcher
            .as_mut()
            .and_then(Switcher::nodes_mut)
            .and_then(|nodes| nodes.get_mut(index))
        else {
            return;
        };
        node.expanded = true;
        if node.loaded || node.loading {
            return;
        }
        node.loading = true;
        node.error = None;
        let project_id = node.project.id.clone();
        self.fetch_sessions(project_id, 0);
    }

    fn load_more(&mut self, index: usize) {
        let Some(node) = self
            .switcher
            .as_mut()
            .and_then(Switcher::nodes_mut)
            .and_then(|nodes| nodes.get_mut(index))
        else {
            return;
        };
        if !node.has_more || node.loading {
            return;
        }
        node.loading = true;
        let (project_id, offset) = (node.project.id.clone(), node.next_offset);
        self.fetch_sessions(project_id, offset);
    }

    fn expand_selected(&mut self) {
        if let Some(Row::Project(index)) = self.selected_row() {
            self.expand_project(index);
        }
    }

    fn collapse_selected(&mut self) {
        let index = match self.selected_row() {
            Some(Row::Project(index) | Row::Session(index, _) | Row::More(index)) => index,
            _ => return,
        };
        if let Some(switcher) = &mut self.switcher {
            if let Some(node) = switcher.nodes_mut().and_then(|nodes| nodes.get_mut(index)) {
                node.expanded = false;
            }
            switcher.focus_project(index);
        }
    }

    fn activate_selected(&mut self) {
        let row = self.selected_row();
        let open = match (&row, self.switcher.as_ref()) {
            (Some(Row::Pinned(index)), Some(switcher)) => match &switcher.pinned {
                Load::Ready(pinned) => pinned.get(*index).map(|entry| entry.session_id.clone()),
                _ => None,
            },
            (Some(Row::Session(project, session)), Some(switcher)) => switcher
                .nodes()
                .and_then(|nodes| nodes.get(*project))
                .and_then(|node| node.sessions.get(*session))
                .map(|session| session.id.clone()),
            _ => None,
        };
        if let Some(session_id) = open {
            return self.open_session(session_id);
        }
        match row {
            Some(Row::Project(index)) => {
                let expanded = self
                    .switcher
                    .as_ref()
                    .and_then(Switcher::nodes)
                    .and_then(|nodes| nodes.get(index))
                    .is_some_and(|node| node.expanded);
                if expanded {
                    self.collapse_selected();
                } else {
                    self.expand_project(index);
                }
            }
            Some(Row::More(index)) => self.load_more(index),
            _ => {}
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(mut child) = self.local_runtime_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

include!("app_commands.rs");

#[cfg(test)]
mod tests {
    use iowb_protocol::{InteractionChoice, InteractionKind, InteractionQuestion, Provider};
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;

    fn key(code: KeyCode) -> Msg {
        Msg::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    fn key_with(code: KeyCode, modifiers: KeyModifiers) -> Msg {
        Msg::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    fn event(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn ctrl(ch: char) -> Msg {
        Msg::Key(KeyEvent {
            code: KeyCode::Char(ch),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    fn typed(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.update(key(KeyCode::Char(ch)));
        }
    }

    /// An app pointed at a closed port so background requests fail fast and offline.
    fn app() -> (App, UnboundedReceiver<Msg>) {
        let (tx, rx) = unbounded_channel();
        let config = Config {
            server_url: Some("http://127.0.0.1:1".into()),
            ..Default::default()
        };
        (App::new(tx, config, None, false), rx)
    }

    fn session(id: &str) -> SessionSummary {
        SessionSummary {
            id: id.into(),
            title: "Fix login".into(),
            provider: Provider::Codex,
            project_path: "/work/web".into(),
            model: Some("gpt-test".into()),
            effort: Some("high".into()),
            ..Default::default()
        }
    }

    fn message(id: &str, role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            role,
            content: content.into(),
            timestamp: Utc::now(),
            metadata: serde_json::Value::Null,
        }
    }

    /// A chat that is open on `s1` with a connected socket whose commands we can read.
    fn open_chat() -> (
        App,
        UnboundedReceiver<Msg>,
        UnboundedReceiver<WsClientCommand>,
    ) {
        let (mut app, rx) = app();
        let (ws_tx, ws_rx) = unbounded_channel();
        app.screen = Screen::Chat;
        app.ws = Some(ws_tx);
        app.ws_connected = true;
        app.chat.current_id = Some("s1".into());
        app.chat.session = Some(session("s1"));
        (app, rx, ws_rx)
    }

    fn interaction_request(
        id: &str,
        kind: InteractionKind,
        actions: Vec<InteractionAction>,
    ) -> InteractionRequest {
        InteractionRequest {
            interaction_id: id.into(),
            session_id: "s1".into(),
            provider: Provider::Codex,
            kind,
            title: "Codex request".into(),
            detail: Some("fixture details".into()),
            command: Some("printf safe".into()),
            cwd: Some("/tmp/fixture".into()),
            diff: None,
            questions: Vec::new(),
            fields: Vec::new(),
            review_incomplete: false,
            actions,
            revision: 1,
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn section_shortcuts_switch_destinations_and_help_does_not_eat_chat_question_marks() {
        let (mut app, _rx, _ws_rx) = open_chat();
        app.update(key_with(KeyCode::Char('2'), KeyModifiers::ALT));
        assert_eq!(app.section, Section::Terminal);
        app.update(key(KeyCode::F(1)));
        assert!(!app.help_open);
        app.update(key_with(
            KeyCode::F(1),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        assert!(app.help_open);
        app.update(key(KeyCode::Esc));
        app.update(key_with(KeyCode::Char('7'), KeyModifiers::ALT));
        assert_eq!(app.section, Section::Notifications);
        app.update(key(KeyCode::F(1)));
        assert!(app.help_open);
        app.update(key(KeyCode::Esc));
        assert!(!app.help_open);

        app.section = Section::Projects;
        typed(&mut app, "what? yes");
        assert_eq!(app.chat.input.text(), "what? yes");
        assert!(!app.help_open);
    }

    #[test]
    fn question_mark_opens_help_only_when_a_feature_editor_does_not_own_input() {
        let (mut app, _rx, _ws_rx) = open_chat();
        app.section = Section::Database;
        app.update(key(KeyCode::Char('?')));
        assert!(app.help_open);
        app.update(key(KeyCode::Esc));
        app.section_text_focus = true;
        app.update(key(KeyCode::Char('?')));
        assert!(!app.help_open);
    }

    #[tokio::test]
    async fn help_overlay_scrolls_and_alt_shortcuts_change_its_section_context() {
        let (mut app, _rx, _ws_rx) = open_chat();
        app.section = Section::Terminal;
        app.update(key_with(
            KeyCode::F(1),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        assert!(app.help_open);

        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::PageDown));
        assert_eq!(app.help_scroll, 9);

        app.update(key_with(KeyCode::Char('3'), KeyModifiers::ALT));
        assert_eq!(app.section, Section::Database);
        assert!(app.help_open);
        assert_eq!(app.help_scroll, 0);

        app.update(key(KeyCode::Home));
        assert_eq!(app.help_scroll, 0);
        app.update(key(KeyCode::Esc));
        assert!(!app.help_open);
        assert_eq!(app.help_scroll, 0);
    }

    #[test]
    fn git_branch_shortcuts_use_reviewed_local_and_remote_routes() {
        let (mut app, _rx, _ws_rx) = open_chat();
        app.section = Section::Projects;
        app.projects_panel_open = true;
        {
            let page = app.workspace.page_mut(Section::Projects);
            page.context = Some("/work/project".into());
            page.detail_title = Some("Branches".into());
            page.detail = Some(serde_json::json!({
                "branches": ["main", "origin/topic/ui"],
                "localBranches": ["main"],
                "remoteBranches": ["origin/topic/ui"]
            }));
        }

        app.update(key(KeyCode::Char('c')));
        let confirm = app
            .workspace_confirm
            .as_ref()
            .expect("local checkout confirmation");
        assert_eq!(confirm.segments, ["api", "git", "checkout"]);
        assert_eq!(
            confirm.body,
            Some(serde_json::json!({
                "project": "/work/project",
                "branch": "main"
            }))
        );
        app.workspace_confirm = None;

        app.workspace.page_mut(Section::Projects).selected = 1;
        app.update(key(KeyCode::Char('c')));
        let confirm = app
            .workspace_confirm
            .as_ref()
            .expect("tracking checkout confirmation");
        assert_eq!(confirm.segments, ["api", "git", "checkout", "tracking"]);
        assert_eq!(
            confirm.body,
            Some(serde_json::json!({
                "project": "/work/project",
                "remote": "origin",
                "branch": "topic/ui"
            }))
        );
        app.workspace_confirm = None;

        app.workspace.page_mut(Section::Projects).selected = 0;
        app.update(key(KeyCode::Char('n')));
        typed(&mut app, "feature/terminal");
        app.update(key(KeyCode::Enter));
        let confirm = app
            .workspace_confirm
            .as_ref()
            .expect("branch creation confirmation");
        assert_eq!(confirm.segments, ["api", "git", "create-branch"]);
        assert_eq!(
            confirm.body,
            Some(serde_json::json!({
                "project": "/work/project",
                "branch": "feature/terminal"
            }))
        );
        app.workspace_confirm = None;

        app.update(key(KeyCode::Char('e')));
        app.workspace_prompt
            .as_mut()
            .expect("branch rename prompt")
            .input
            .set("renamed-main");
        app.update(key(KeyCode::Enter));
        let confirm = app
            .workspace_confirm
            .as_ref()
            .expect("branch rename confirmation");
        assert_eq!(confirm.segments, ["api", "git", "branch", "rename"]);
        assert_eq!(
            confirm.body,
            Some(serde_json::json!({
                "project": "/work/project",
                "oldBranch": "main",
                "newBranch": "renamed-main"
            }))
        );
        app.workspace_confirm = None;

        app.update(key(KeyCode::Char('d')));
        let confirm = app
            .workspace_confirm
            .as_ref()
            .expect("branch delete confirmation");
        assert_eq!(confirm.segments, ["api", "git", "delete-branch"]);
        assert_eq!(
            confirm.body,
            Some(serde_json::json!({
                "project": "/work/project",
                "branch": "main"
            }))
        );
    }

    #[test]
    fn gateway_editor_preserves_question_marks_and_confirms_mutations_before_send() {
        let (mut app, _rx, _ws_rx) = open_chat();
        app.section = Section::IoGateway;
        app.config.io_gateway_url = Some("http://127.0.0.1:1".into());
        app.update(key(KeyCode::Char('a')));
        assert!(app.section_text_focus);
        app.update(key(KeyCode::Char('?')));
        assert!(
            app.workspace_prompt
                .as_ref()
                .unwrap()
                .input
                .text()
                .ends_with('?')
        );
        assert!(!app.help_open);

        app.workspace_prompt
            .as_mut()
            .unwrap()
            .input
            .set(r#"{"method":"POST","path":"/admin/api-keys/revoke","body":{"id":"key-1"}}"#);
        app.update(key(KeyCode::Enter));
        let confirm = app.gateway_confirm.as_ref().unwrap();
        assert_eq!(confirm.path, "/admin/api-keys/revoke");
        assert!(confirm.label.contains("POST /admin/api-keys/revoke"));
        app.update(key(KeyCode::Char('n')));
        assert!(app.gateway_confirm.is_none());

        app.update(key(KeyCode::Char('a')));
        app.workspace_prompt.as_mut().unwrap().input.set(
            r#"{"method":"POST","path":"/codex/rate-limit-reset-credit/consume","form":{"file_name":"acct.json","account_id":"acct-1","credit_id":"grant-1"}}"#,
        );
        app.update(key(KeyCode::Enter));
        let confirm = app.gateway_confirm.as_ref().unwrap();
        assert_eq!(confirm.path, "/codex/rate-limit-reset-credit/consume");
        assert_eq!(
            confirm.body.as_ref().unwrap()["_iowb_gateway_form"]["credit_id"],
            "grant-1"
        );
    }

    #[test]
    fn gateway_dashboard_has_mobile_provider_views_and_reviewable_management_actions() {
        let data = App::gateway_home_data();
        let items = data
            .get("items")
            .and_then(serde_json::Value::as_array)
            .expect("gateway dashboard items");
        let names = items
            .iter()
            .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>();
        for expected in [
            "Codex accounts",
            "Claude accounts",
            "Compatible quota",
            "Context filter options",
            "Filtered usage",
            "API keys",
            "Key quotas",
            "Account routing",
            "Codex account sign-in",
            "Custom models",
            "Create API key",
            "Update API key access",
            "Revoke API key",
            "Set account priority",
            "Save custom model",
            "Delete custom model",
            "Toggle provider credential",
            "Delete provider credential",
            "Codex reset policy and history",
            "Save Codex automatic reset policy",
            "Consume Codex reset allowance",
            "Test notification",
            "Test API · inference",
        ] {
            assert!(names.contains(&expected), "missing gateway item {expected}");
        }

        let test_api = items
            .iter()
            .find(|item| {
                item.get("name").and_then(serde_json::Value::as_str) == Some("Test API · inference")
            })
            .cloned()
            .expect("test API template");
        let (mut app, _rx, _ws_rx) = open_chat();
        app.section = Section::IoGateway;
        app.gateway_enter(test_api);
        let prompt = app
            .workspace_prompt
            .as_ref()
            .expect("editable request prompt");
        assert!(prompt.help.contains("consume provider usage"));
        assert!(prompt.input.text().contains("/admin/test-api"));
        assert!(prompt.input.text().contains("max_output_tokens"));
        assert!(app.gateway_confirm.is_none());

        app.update(key(KeyCode::Enter));
        let confirm = app
            .gateway_confirm
            .as_ref()
            .expect("separate write confirmation");
        assert_eq!(confirm.path, "/admin/test-api");
        assert!(confirm.label.contains("start inference"));
    }

    #[test]
    fn gateway_selection_uses_the_dashboard_catalog_while_a_response_is_open() {
        let (mut app, _rx, _ws_rx) = open_chat();
        app.section = Section::IoGateway;
        let page = app.workspace.page_mut(Section::IoGateway);
        page.data = Some(App::gateway_home_data());
        page.detail = Some(serde_json::json!({"total_requests":1234}));
        page.detail_title = Some("Usage overview".into());

        app.update(key(KeyCode::Down));

        assert_eq!(app.workspace.page(Section::IoGateway).selected, 1);
    }

    #[test]
    fn login_form_moves_between_fields_and_hides_nothing_until_submitted() {
        let (mut app, _rx) = app();
        assert_eq!((app.screen, app.login.focus), (Screen::Login, 1));
        typed(&mut app, "ana");
        app.update(key(KeyCode::Tab));
        typed(&mut app, "pw");
        app.update(key(KeyCode::BackTab));
        app.update(key(KeyCode::Backspace));
        assert_eq!(
            (app.login.username.as_str(), app.login.password.as_str()),
            ("an", "pw")
        );
        app.update(ctrl('u'));
        assert!(app.login.username.is_empty());
    }

    #[test]
    fn interaction_allow_is_single_use_and_stale_snapshot_cannot_reopen_it() {
        let (mut app, _events, mut commands) = open_chat();
        let request = interaction_request(
            "interaction-1",
            InteractionKind::CommandApproval,
            vec![InteractionAction::Allow, InteractionAction::Deny],
        );
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: request.clone(),
            owner_user_id: None,
        }));
        assert_eq!(
            app.selected_interaction().unwrap().status,
            InteractionStatus::Pending
        );

        app.update(key_with(KeyCode::Char('i'), KeyModifiers::ALT));
        app.update(key_with(KeyCode::Char('y'), KeyModifiers::ALT));
        assert!(matches!(
            commands.try_recv().unwrap(),
            WsClientCommand::ResolveInteraction { request }
                if request.interaction_id == "interaction-1"
                    && request.session_id == "s1"
                    && request.action == InteractionAction::Allow
        ));
        assert_eq!(
            app.selected_interaction().unwrap().status,
            InteractionStatus::Answering
        );
        app.update(key_with(KeyCode::Char('n'), KeyModifiers::ALT));
        assert!(commands.try_recv().is_err());

        app.update(Msg::Ws(WsServerEvent::InteractionUpdated {
            interaction_id: "interaction-1".into(),
            session_id: "s1".into(),
            status: InteractionStatus::Approved,
            action: Some(InteractionAction::Allow),
            revision: 3,
            message: Some("confirmed".into()),
            owner_user_id: None,
        }));
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: request,
            owner_user_id: None,
        }));
        assert_eq!(
            app.selected_interaction().unwrap().status,
            InteractionStatus::Approved
        );
        app.update(key_with(KeyCode::Char('y'), KeyModifiers::ALT));
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn interaction_id_content_change_fails_closed_even_with_a_newer_revision() {
        let (mut app, _events, _commands) = open_chat();
        let request = interaction_request(
            "interaction-reused",
            InteractionKind::CommandApproval,
            vec![InteractionAction::Allow, InteractionAction::Deny],
        );
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: request.clone(),
            owner_user_id: None,
        }));
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: InteractionRequest {
                title: "A different command".into(),
                revision: 2,
                ..request
            },
            owner_user_id: None,
        }));

        let interaction = app.selected_interaction().unwrap();
        assert_eq!(interaction.status, InteractionStatus::Unsupported);
        assert!(interaction.request.as_ref().unwrap().actions.is_empty());
        assert!(
            interaction
                .message
                .as_deref()
                .unwrap()
                .contains("different content")
        );
    }

    #[test]
    fn incomplete_interaction_review_cannot_be_allowed_from_tui() {
        let (mut app, _events, mut commands) = open_chat();
        let mut request = interaction_request(
            "incomplete-review",
            InteractionKind::CommandApproval,
            vec![InteractionAction::Allow, InteractionAction::Deny],
        );
        request.review_incomplete = true;
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: request,
            owner_user_id: None,
        }));

        app.update(key_with(KeyCode::Char('i'), KeyModifiers::ALT));
        assert!(!app.selected_interaction_allow_is_displayable());
        app.update(key_with(KeyCode::Char('y'), KeyModifiers::ALT));

        assert_eq!(
            app.selected_interaction().unwrap().status,
            InteractionStatus::Pending
        );
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn interaction_answers_keep_invalid_drafts_and_send_typed_json() {
        let (mut app, _events, mut commands) = open_chat();
        let mut request = interaction_request(
            "interaction-question",
            InteractionKind::UserInput,
            vec![InteractionAction::Answer, InteractionAction::Cancel],
        );
        request.questions = vec![InteractionQuestion {
            id: "goal".into(),
            header: "Goal".into(),
            question: "What should the command do?".into(),
            secret: false,
            allow_other: false,
            multi_select: false,
            options: vec![InteractionChoice {
                value: "safe".into(),
                label: "Safe fixture".into(),
                description: None,
            }],
        }];
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: request,
            owner_user_id: None,
        }));
        app.update(key_with(KeyCode::Char('r'), KeyModifiers::ALT));
        app.update(Msg::Paste("[]".into()));
        app.update(key(KeyCode::Enter));
        assert_eq!(app.interaction_answer_input.text(), "[]");
        assert!(commands.try_recv().is_err());

        app.interaction_answer_input.set("{\"goal\":\"safe\"}");
        app.update(key(KeyCode::Enter));
        assert!(matches!(
            commands.try_recv().unwrap(),
            WsClientCommand::ResolveInteraction { request }
                if request.action == InteractionAction::Answer
                    && request.answers.get("goal").and_then(serde_json::Value::as_str) == Some("safe")
        ));
        assert_eq!(
            app.selected_interaction().unwrap().status,
            InteractionStatus::Answering
        );
    }

    fn header(name: &str, value: &str) -> Header {
        Header {
            name: name.into(),
            value: value.into(),
        }
    }

    #[test]
    fn the_headers_row_opens_an_editor_and_enter_keeps_valid_rows() {
        let (mut app, _rx) = app();
        app.update(key(KeyCode::Tab));
        app.update(key(KeyCode::Tab));
        assert_eq!(app.login.focus, LoginForm::HEADERS);
        app.update(key(KeyCode::Enter));
        assert!(app.login.editor.is_some());

        app.update(ctrl('f'));
        typed(&mut app, "the-id");
        app.update(key(KeyCode::Down));
        typed(&mut app, "the-secret");
        app.update(key(KeyCode::Enter));

        assert!(app.login.editor.is_none());
        assert_eq!(
            app.login.headers,
            [
                header("CF-Access-Client-Id", "the-id"),
                header("CF-Access-Client-Secret", "the-secret"),
            ]
        );
    }

    #[test]
    fn a_bad_row_keeps_the_editor_open_and_escape_drops_the_changes() {
        let (mut app, _rx) = app();
        app.login.headers = vec![header("X-Team", "blue")];
        app.login.focus = LoginForm::HEADERS;
        app.update(key(KeyCode::Enter));
        app.update(ctrl('n'));
        typed(&mut app, "X-Other");
        app.update(key(KeyCode::Enter));
        assert_eq!(
            app.login.editor.as_ref().and_then(|e| e.error.as_deref()),
            Some("Header 2 needs a value.")
        );

        app.update(key(KeyCode::Tab));
        typed(&mut app, "1");
        assert!(app.login.editor.as_ref().unwrap().error.is_none());
        app.update(key(KeyCode::Esc));
        assert!(app.login.editor.is_none());
        assert_eq!(app.login.headers, [header("X-Team", "blue")]);

        // Removing the only row leaves one blank row to type into, and blank rows save as nothing.
        app.update(key(KeyCode::Enter));
        app.update(ctrl('d'));
        app.update(key(KeyCode::Enter));
        assert!(app.login.headers.is_empty());
    }

    #[test]
    fn the_cloudflare_preset_adds_only_the_missing_rows() {
        let mut editor = HeadersEditor::new(&[header("cf-access-client-id", "id")]);
        editor.add_cloudflare_access();
        assert_eq!(
            editor.rows,
            [
                header("cf-access-client-id", "id"),
                header("CF-Access-Client-Secret", ""),
            ]
        );
        assert_eq!((editor.row, editor.on_value), (1, true));
    }

    #[test]
    fn pasting_while_the_editor_is_open_fills_its_cell() {
        let (mut app, _rx) = app();
        app.login.focus = LoginForm::HEADERS;
        app.update(key(KeyCode::Enter));
        app.update(Msg::Paste("X-Pasted\nsecond line".into()));
        assert_eq!(app.login.editor.as_ref().unwrap().rows[0].name, "X-Pasted");
        assert!(
            app.login.server.starts_with("http"),
            "the form is untouched"
        );
    }

    #[test]
    fn saved_headers_are_only_used_for_the_server_they_were_saved_for() {
        let config = Config {
            server_url: Some("http://127.0.0.1:1".into()),
            headers: vec![header("CF-Access-Client-Secret", "s3cret")],
            token: Some("tok".into()),
            ..Default::default()
        };
        let (tx, _rx) = unbounded_channel();
        let same = App::new(tx.clone(), config.clone(), None, false);
        assert_eq!(same.api.headers(), config.headers);
        assert_eq!(same.login.headers, config.headers);

        let other = App::new(tx, config, Some("http://127.0.0.1:2".into()), false);
        assert!(other.api.headers().is_empty() && other.login.headers.is_empty());
        assert_eq!(other.api.token(), None);
    }

    #[tokio::test]
    async fn signing_in_saves_the_headers_and_signing_out_keeps_them() {
        let (mut app, _rx) = app();
        app.login.headers = vec![header("CF-Access-Client-Id", "the-id")];
        app.login.busy = true;
        app.update(Msg::SignedIn(Ok(Some("tok".into()))));
        assert_eq!(app.config.headers, app.login.headers);
        assert_eq!(app.api.headers(), app.login.headers);

        // A first sign-in opens the chooser; sign out from the chat page behind it.
        app.update(ctrl('k'));
        app.update(ctrl('l'));
        assert_eq!(app.screen, Screen::Login);
        assert_eq!(app.config.token, None);
        assert_eq!(
            app.config.headers,
            [header("CF-Access-Client-Id", "the-id")]
        );
        assert_eq!(app.api.headers(), app.config.headers);
        assert_eq!(app.login.headers, app.config.headers);
    }

    #[tokio::test]
    async fn submitting_without_credentials_explains_what_is_missing() {
        let (mut app, _rx) = app();
        app.update(key(KeyCode::Tab));
        app.update(key(KeyCode::Enter));
        assert_eq!(
            app.login.error.as_deref(),
            Some("Enter a username and a password.")
        );
        assert!(!app.login.busy);
    }

    #[tokio::test]
    async fn a_failed_sign_in_shows_the_error_and_a_good_one_opens_the_chooser() {
        let (mut app, _rx) = app();
        app.login.busy = true;
        app.update(Msg::SignedIn(Err(ApiError::local("Invalid credentials"))));
        assert_eq!(app.login.error.as_deref(), Some("Invalid credentials"));
        assert!(!app.login.busy);

        app.update(Msg::SignedIn(Ok(Some("tok".into()))));
        assert_eq!(app.screen, Screen::Chat);
        assert!(
            app.switcher.is_some(),
            "a first sign-in lands in the chat chooser"
        );
        assert_eq!(app.api.token(), Some("tok"));
    }

    #[tokio::test]
    async fn an_expired_token_returns_to_the_login_form() {
        let (mut app, _rx, _ws) = open_chat();
        app.api = Api::new("http://127.0.0.1:1", Some("old".into()), Vec::new());
        app.update(Msg::Snapshot {
            session_id: "s1".into(),
            reset: false,
            result: Err(ApiError {
                status: Some(401),
                message: "unauthorized".into(),
            }),
        });
        assert_eq!(app.screen, Screen::Login);
        assert_eq!(app.api.token(), None);
        assert_eq!(
            app.login.error.as_deref(),
            Some("Your session expired. Sign in again.")
        );
    }

    #[test]
    fn ctrl_o_expands_and_collapses_tool_output_and_t_is_just_a_letter() {
        let (mut app, _rx, _ws) = open_chat();
        assert!(!app.chat.show_tools);
        app.update(ctrl('o'));
        assert!(app.chat.show_tools);
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("Showing tool output in full.")
        );
        app.update(ctrl('o'));
        assert!(!app.chat.show_tools);

        app.update(key(KeyCode::Char('t')));
        assert!(!app.chat.show_tools);
        assert_eq!(app.chat.input.text(), "t");
    }

    #[test]
    fn streamed_output_accumulates_and_marks_the_reply_as_running() {
        let (mut app, _rx, _ws) = open_chat();
        let output = |session: &str, content: &str, done: bool| WsServerEvent::Output {
            provider: Provider::Codex,
            session_id: session.into(),
            content: content.into(),
            done,
            response_id: None,
            sequence: None,
        };
        app.update(Msg::Ws(output("s1", "Hel", false)));
        app.update(Msg::Ws(output("s1", "lo", false)));
        assert_eq!((app.chat.live.as_str(), app.chat.running), ("Hello", true));

        // Output for a chat that is not open must not leak into this one.
        app.update(Msg::Ws(output("other", "x", false)));
        assert_eq!(app.chat.live, "Hello");
    }

    #[tokio::test]
    async fn finishing_a_reply_refetches_and_the_stored_history_replaces_the_live_text() {
        let (mut app, mut rx, _ws) = open_chat();
        app.chat.live = "Hello".into();
        app.chat.running = true;
        app.update(Msg::Ws(WsServerEvent::Output {
            provider: Provider::Codex,
            session_id: "s1".into(),
            content: String::new(),
            done: true,
            response_id: None,
            sequence: None,
        }));
        assert!(!app.chat.running);
        assert!(
            matches!(rx.recv().await, Some(Msg::Snapshot { session_id, .. }) if session_id == "s1"),
            "a snapshot request is started when the reply completes"
        );

        let mut stored = session("s1");
        stored.active = false;
        app.update(Msg::Snapshot {
            session_id: "s1".into(),
            reset: false,
            result: Ok(SessionSnapshotResponse::without_recovery(
                stored,
                vec![message("m1", MessageRole::Assistant, "Hello")],
                false,
                1,
            )),
        });
        assert!(app.chat.live.is_empty());
        assert_eq!(app.chat.messages.len(), 1);
    }

    #[tokio::test]
    async fn a_snapshot_for_a_chat_that_is_no_longer_open_is_ignored() {
        let (mut app, _rx, _ws) = open_chat();
        app.update(Msg::Snapshot {
            session_id: "stale".into(),
            reset: true,
            result: Ok(SessionSnapshotResponse::without_recovery(
                session("stale"),
                vec![message("m", MessageRole::User, "x")],
                false,
                1,
            )),
        });
        assert!(app.chat.messages.is_empty());
        assert_eq!(app.chat.session.as_ref().unwrap().id, "s1");
    }

    #[test]
    fn enter_sends_the_prompt_with_the_sessions_own_settings() {
        let (mut app, _rx, mut ws) = open_chat();
        typed(&mut app, "fix it");
        app.update(key(KeyCode::Enter));

        match ws.try_recv().unwrap() {
            WsClientCommand::StartSession {
                provider,
                project_path,
                prompt,
                session_id,
                model,
                effort,
                ..
            } => {
                assert_eq!(provider, Provider::Codex);
                assert_eq!(project_path, "/work/web");
                assert_eq!(prompt, "fix it");
                assert_eq!(session_id.as_deref(), Some("s1"));
                assert_eq!(model.as_deref(), Some("gpt-test"));
                assert_eq!(effort.as_deref(), Some("high"));
            }
            other => panic!("unexpected command {other:?}"),
        }
        assert!(app.chat.running && app.chat.input.is_empty());
        assert_eq!(app.chat.messages.last().unwrap().content, "fix it");
        assert_eq!(app.chat.phase(), Some("Sending"));

        // A follow-up queues only once the response is running.
        app.chat.started = true;
        typed(&mut app, "again");
        app.update(key(KeyCode::Enter));
        let queue_id = match ws.try_recv().unwrap() {
            WsClientCommand::QueueSessionPrompt { request } => {
                assert_eq!(request.prompt, "again");
                assert_eq!(request.session_id, "s1");
                request.request_id
            }
            other => panic!("unexpected command {other:?}"),
        };
        assert_eq!(
            app.chat.input.text(),
            "again",
            "keep the draft until acknowledgement"
        );
        app.update(Msg::Ws(WsServerEvent::PromptQueueStatus {
            session_id: "s1".into(),
            request_id: queue_id.clone(),
            action: "queue".into(),
            prompt: "again".into(),
            status: "queued".into(),
            error: None,
        }));
        assert!(app.chat.input.is_empty());
        app.update(Msg::Ws(WsServerEvent::PromptQueueStatus {
            session_id: "s1".into(),
            request_id: queue_id,
            action: "queue".into(),
            prompt: "again".into(),
            status: "delivered".into(),
            error: None,
        }));
        assert_eq!(
            app.chat.input.text(),
            "",
            "only an acknowledged queue entry clears the draft"
        );
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("Queued prompt delivered to the agent.")
        );

        typed(&mut app, "keep this retry draft");
        app.update(key(KeyCode::Enter));
        let uncertain_id = match ws.try_recv().unwrap() {
            WsClientCommand::QueueSessionPrompt { request } => request.request_id,
            other => panic!("unexpected command {other:?}"),
        };
        app.on_ws_connection(false, "connection lost".into());
        assert_eq!(app.chat.input.text(), "keep this retry draft");
        app.update(key(KeyCode::Enter));
        assert!(
            ws.try_recv().is_err(),
            "uncertain delivery must not be duplicated"
        );

        app.update(Msg::Ws(WsServerEvent::PromptQueueStatus {
            session_id: "s1".into(),
            request_id: uncertain_id,
            action: "queue".into(),
            prompt: "keep this retry draft".into(),
            status: "failed".into(),
            error: Some("queue unavailable".into()),
        }));
        assert_eq!(app.chat.input.text(), "keep this retry draft");
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("Prompt was not delivered: queue unavailable")
        );
    }

    #[test]
    fn codex_steer_keeps_the_draft_until_ack_and_blocks_uncertain_retry() {
        let (mut app, _rx, mut ws) = open_chat();
        app.chat.running = true;
        app.chat.started = true;
        typed(&mut app, "steer the current turn");
        app.update(Msg::Key(KeyEvent::new(
            KeyCode::Char('s'),
            KeyModifiers::ALT,
        )));
        let first_request_id = match ws.try_recv().unwrap() {
            WsClientCommand::SteerSessionPrompt { request } => {
                assert_eq!(request.session_id, "s1");
                assert_eq!(request.prompt, "steer the current turn");
                request.request_id
            }
            other => panic!("unexpected command {other:?}"),
        };
        assert_eq!(app.chat.input.text(), "steer the current turn");
        app.update(Msg::Ws(WsServerEvent::PromptQueueStatus {
            session_id: "s1".into(),
            request_id: first_request_id.clone(),
            action: "steer".into(),
            prompt: "steer the current turn".into(),
            status: "steering".into(),
            error: None,
        }));
        assert_eq!(app.chat.input.text(), "steer the current turn");
        app.update(Msg::Ws(WsServerEvent::PromptQueueStatus {
            session_id: "s1".into(),
            request_id: first_request_id,
            action: "steer".into(),
            prompt: "steer the current turn".into(),
            status: "steered".into(),
            error: None,
        }));
        assert!(app.chat.input.is_empty());
        assert_eq!(
            app.chat
                .queued_prompts
                .last()
                .map(|entry| entry.status.as_str()),
            Some("steered")
        );

        typed(&mut app, "keep this unconfirmed steer");
        app.update(Msg::Key(KeyEvent::new(
            KeyCode::Char('s'),
            KeyModifiers::ALT,
        )));
        let uncertain_request_id = match ws.try_recv().unwrap() {
            WsClientCommand::SteerSessionPrompt { request } => request.request_id,
            other => panic!("unexpected command {other:?}"),
        };
        app.update(Msg::Ws(WsServerEvent::PromptQueueStatus {
            session_id: "s1".into(),
            request_id: uncertain_request_id,
            action: "steer".into(),
            prompt: "keep this unconfirmed steer".into(),
            status: "uncertain".into(),
            error: None,
        }));
        assert_eq!(app.chat.input.text(), "keep this unconfirmed steer");
        app.update(Msg::Key(KeyEvent::new(
            KeyCode::Char('s'),
            KeyModifiers::ALT,
        )));
        assert!(
            ws.try_recv().is_err(),
            "an uncertain steer must not be duplicated"
        );
        assert_eq!(app.chat.input.text(), "keep this unconfirmed steer");
    }

    #[test]
    fn a_server_error_is_shown_once_even_when_its_details_repeat_it() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.running = true;
        app.update(Msg::Ws(WsServerEvent::Error {
            history_message: None,
            message: "failed to spawn agent provider".into(),
            details: Some("failed to spawn agent provider: claude: No such file".into()),
            session_id: Some("s1".into()),
        }));
        assert!(!app.chat.running);
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("failed to spawn agent provider: claude: No such file")
        );

        app.update(Msg::Ws(WsServerEvent::Error {
            history_message: None,
            message: "bad request".into(),
            details: Some("missing prompt".into()),
            session_id: None,
        }));
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("bad request: missing prompt")
        );
    }

    #[test]
    fn alt_enter_and_ctrl_j_add_a_line_without_sending() {
        let (mut app, _rx, mut ws) = open_chat();
        typed(&mut app, "a");
        app.update(ctrl('j'));
        typed(&mut app, "b");
        app.update(key_with(KeyCode::Enter, KeyModifiers::ALT));
        typed(&mut app, "c");
        assert_eq!(app.chat.input.text(), "a\nb\nc");
        assert!(ws.try_recv().is_err());
    }

    #[test]
    fn ctrl_c_stops_a_running_reply_and_otherwise_clears_the_prompt() {
        let (mut app, _rx, mut ws) = open_chat();
        typed(&mut app, "draft");
        app.update(ctrl('c'));
        assert!(app.chat.input.is_empty(), "idle: it clears the prompt");
        assert!(ws.try_recv().is_err(), "nothing to abort yet");
        app.update(ctrl('c'));
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("Press Ctrl+Q to quit.")
        );

        app.chat.running = true;
        app.update(ctrl('c'));
        assert!(matches!(
            ws.try_recv().unwrap(),
            WsClientCommand::AbortSession { session_id, .. } if session_id == "s1"
        ));
    }

    #[test]
    fn the_prompt_has_a_cursor_that_arrows_home_end_and_word_keys_move() {
        let (mut app, _rx, _ws) = open_chat();
        typed(&mut app, "one two three");
        let text = |app: &App| app.chat.input.text().to_string();

        app.update(key_with(KeyCode::Left, KeyModifiers::CONTROL));
        typed(&mut app, "|");
        assert_eq!(text(&app), "one two |three");
        app.update(key_with(KeyCode::Left, KeyModifiers::ALT));
        typed(&mut app, "<");
        assert_eq!(text(&app), "one <two |three");
        app.update(key_with(KeyCode::Right, KeyModifiers::CONTROL));
        typed(&mut app, ">");
        assert_eq!(text(&app), "one <two> |three");

        app.update(key(KeyCode::End));
        typed(&mut app, ".");
        app.update(key(KeyCode::Home));
        typed(&mut app, "^");
        assert_eq!(text(&app), "^one <two> |three.");

        app.update(key(KeyCode::Delete));
        assert_eq!(text(&app), "^ne <two> |three.");
        app.update(key(KeyCode::Backspace));
        assert_eq!(text(&app), "ne <two> |three.");

        app.update(key(KeyCode::Right));
        app.update(key(KeyCode::Left));
        app.update(key(KeyCode::End));
        app.update(key_with(KeyCode::Backspace, KeyModifiers::CONTROL));
        assert_eq!(text(&app), "ne <two> |");
        app.update(key_with(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(text(&app), "ne <");
    }

    #[test]
    fn up_and_down_move_through_the_prompt_and_scroll_the_chat_at_its_edges() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.input_width.set(80);
        app.chat.max_scroll.set(50);
        typed(&mut app, "first");
        app.update(ctrl('j'));
        typed(&mut app, "second");

        app.update(key(KeyCode::Up));
        typed(&mut app, "!");
        assert_eq!(app.chat.input.text(), "first!\nsecond");
        assert_eq!(app.chat.scroll, 0, "the cursor moved, the chat did not");

        app.update(key(KeyCode::Up));
        assert_eq!(
            app.chat.scroll, 3,
            "already on the first row: scroll the chat"
        );
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        assert_eq!(
            app.chat.scroll, 0,
            "already on the last row: scroll back down"
        );
    }

    #[test]
    fn page_keys_scroll_the_chat_and_ctrl_home_and_end_jump() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.view_height.set(12);
        app.chat.max_scroll.set(100);
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.chat.scroll, 10);
        app.update(key(KeyCode::PageDown));
        app.update(key(KeyCode::PageDown));
        assert_eq!(app.chat.scroll, 0);
        app.update(key_with(KeyCode::Home, KeyModifiers::CONTROL));
        assert_eq!(app.chat.scroll, 100);
        app.update(key_with(KeyCode::End, KeyModifiers::CONTROL));
        assert_eq!(app.chat.scroll, 0);
        app.update(key_with(KeyCode::Up, KeyModifiers::CONTROL));
        assert_eq!(app.chat.scroll, 1);
        // Home and End alone belong to the prompt.
        typed(&mut app, "abc");
        app.update(key(KeyCode::Home));
        typed(&mut app, "x");
        assert_eq!(app.chat.input.text(), "xabc");
        assert_eq!(app.chat.scroll, 1);
    }

    #[test]
    fn ctrl_u_and_d_scroll_half_a_page_and_leave_the_prompt_alone() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.view_height.set(12);
        app.chat.max_scroll.set(100);
        typed(&mut app, "abc");
        app.update(key_with(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.chat.scroll, 6);
        app.update(key_with(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.chat.scroll, 12);
        app.update(key_with(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(app.chat.scroll, 6);
        assert_eq!(app.chat.input.text(), "abc");
    }

    #[test]
    fn the_mouse_wheel_scrolls_the_chat_three_lines_a_notch() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.max_scroll.set(100);
        app.update(Msg::Wheel { up: true });
        app.update(Msg::Wheel { up: true });
        assert_eq!(app.chat.scroll, 6);
        app.update(Msg::Wheel { up: false });
        assert_eq!(app.chat.scroll, 3);
        app.screen = Screen::Login;
        app.update(Msg::Wheel { up: true });
        assert_eq!(app.chat.scroll, 3, "only the chat scrolls");
    }

    #[tokio::test]
    async fn page_up_at_the_very_top_loads_older_messages() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.view_height.set(12);
        app.chat.max_scroll.set(40);
        app.chat.total_count = 5;
        app.chat.messages = vec![message("m4", MessageRole::User, "4")];
        app.chat.scroll = 39;
        app.update(key(KeyCode::PageUp));
        assert!(
            !app.chat.loading,
            "one page short of the top: it only scrolls"
        );
        assert_eq!(app.chat.scroll, 40);
        app.update(key(KeyCode::PageUp));
        assert!(
            app.chat.loading,
            "at the top: it fetches the older messages"
        );
    }

    #[test]
    fn esc_stops_a_running_reply_once() {
        let (mut app, _rx, mut ws) = open_chat();
        app.chat.running = true;
        app.chat.started = true;
        assert_eq!(app.chat.phase(), Some("Processing"));
        app.update(key(KeyCode::Esc));
        assert!(matches!(
            ws.try_recv().unwrap(),
            WsClientCommand::AbortSession { session_id, .. } if session_id == "s1"
        ));
        assert_eq!(app.chat.phase(), Some("Stopping"));
        app.update(key(KeyCode::Esc));
        assert!(ws.try_recv().is_err(), "no second abort while stopping");
    }

    #[test]
    fn a_second_esc_clears_the_prompt_and_any_other_key_cancels_the_first() {
        let (mut app, _rx, _ws) = open_chat();
        typed(&mut app, "draft");
        app.update(key(KeyCode::Esc));
        assert_eq!(app.chat.input.text(), "draft");
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("Press Esc again to clear the prompt.")
        );
        app.update(key(KeyCode::Esc));
        assert!(app.chat.input.is_empty());

        typed(&mut app, "x");
        app.update(key(KeyCode::Esc));
        typed(&mut app, "y");
        app.update(key(KeyCode::Esc));
        assert_eq!(
            app.chat.input.text(),
            "xy",
            "typing in between cancelled it"
        );

        for _ in 0..(ESC_TICKS + 2) {
            app.update(Msg::Tick);
        }
        app.update(key(KeyCode::Esc));
        assert_eq!(app.chat.input.text(), "xy", "too late: it only armed again");
        app.update(key(KeyCode::Esc));
        assert!(app.chat.input.is_empty());
    }

    #[test]
    fn a_second_esc_on_an_empty_prompt_lists_earlier_prompts_newest_first() {
        let (mut app, _rx, _ws) = open_chat();
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Esc));
        assert!(app.rewind.is_none());
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("There is no earlier prompt to rewind to."),
            "nothing loaded yet"
        );

        app.chat.messages = vec![
            message("m1", MessageRole::User, "first"),
            message("m2", MessageRole::Assistant, "a reply"),
            message("m3", MessageRole::User, "second"),
            message("local-3", MessageRole::User, "not saved yet"),
        ];
        app.update(key(KeyCode::Esc));
        assert!(
            app.rewind.is_none(),
            "the first Esc only says what comes next"
        );
        assert_eq!(
            app.notice.as_ref().map(|(text, _)| text.as_str()),
            Some("Press Esc again to rewind to an earlier prompt.")
        );
        app.update(key(KeyCode::Esc));
        let rewind = app.rewind.as_ref().expect("the list is open");
        let texts: Vec<&str> = rewind.prompts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(
            texts,
            ["second", "first"],
            "unsaved prompts cannot be rewound to"
        );

        app.update(key(KeyCode::Down));
        assert_eq!(app.rewind.as_ref().unwrap().cursor, 1);
        app.update(key(KeyCode::Down));
        assert_eq!(app.rewind.as_ref().unwrap().cursor, 1, "stops at the last");
        app.update(key(KeyCode::Home));
        assert_eq!(app.rewind.as_ref().unwrap().cursor, 0);
        app.update(key(KeyCode::Esc));
        assert!(app.rewind.is_none());
    }

    #[tokio::test]
    async fn choosing_a_prompt_makes_a_new_chat_and_puts_the_prompt_back_to_edit() {
        let (mut app, _rx, mut ws) = open_chat();
        app.chat.messages = vec![
            message("m1", MessageRole::User, "first"),
            message("m3", MessageRole::User, "second"),
        ];
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Enter));
        assert!(app.rewind.as_ref().unwrap().busy);
        app.update(key(KeyCode::Down));
        assert_eq!(
            app.rewind.as_ref().unwrap().cursor,
            0,
            "keys wait while it works"
        );

        let fork = ForkSessionResponse {
            source_session_id: "s1".into(),
            before_message_id: "m3".into(),
            session: session("s9"),
            draft: iowb_protocol::SessionDraftResponse {
                session_id: "s9".into(),
                content: "second".into(),
                updated_at: None,
            },
            native_forked: false,
            files_unchanged: true,
            source_hidden: false,
        };
        app.update(Msg::Forked(Ok(fork)));
        assert!(app.rewind.is_none());
        assert_eq!(app.chat.current_id.as_deref(), Some("s9"));
        assert_eq!(app.chat.input.text(), "second");
        assert!(matches!(
            ws.try_recv().unwrap(),
            WsClientCommand::Subscribe { chat_session_ids: Some(ids), .. } if ids == ["s9"]
        ));
    }

    #[tokio::test]
    async fn a_refused_rewind_keeps_the_chat_and_says_why() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.messages = vec![message("m1", MessageRole::User, "first")];
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Enter));
        app.update(Msg::Forked(Err(ApiError::local(
            "session_active: stop the current response before editing from here",
        ))));
        assert!(app.rewind.is_none());
        assert_eq!(app.chat.current_id.as_deref(), Some("s1"));
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|(text, _)| text.starts_with("session_active"))
        );
    }

    #[tokio::test]
    async fn a_reply_goes_from_sending_to_processing_to_stopping_like_web_and_mobile() {
        let (mut app, _rx, _ws) = open_chat();
        let status = |status| {
            Msg::Ws(WsServerEvent::SessionStatus {
                provider: Provider::Codex,
                session_id: "s1".into(),
                status,
                response_id: None,
                sequence: None,
                latest_user_prompt: None,
            })
        };
        assert_eq!(app.chat.phase(), None);
        typed(&mut app, "go");
        app.update(key(KeyCode::Enter));
        assert_eq!(app.chat.phase(), Some("Sending"));
        app.update(status(SessionRuntimeStatus::Starting));
        assert_eq!(
            app.chat.phase(),
            Some("Sending"),
            "starting is still sending"
        );
        app.update(status(SessionRuntimeStatus::Running));
        assert_eq!(app.chat.phase(), Some("Processing"));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.chat.phase(), Some("Stopping"));
        app.update(status(SessionRuntimeStatus::Aborted));
        assert_eq!(app.chat.phase(), None);
        assert!(!app.chat.stopping && !app.chat.started);
    }

    #[tokio::test]
    async fn older_pages_are_prepended_without_duplicates() {
        let (mut app, _rx, _ws) = open_chat();
        app.chat.messages = vec![
            message("m3", MessageRole::User, "3"),
            message("m4", MessageRole::Assistant, "4"),
        ];
        app.chat.total_count = 4;
        assert_eq!(app.chat.older_count(), 2);
        app.update(Msg::Older {
            session_id: "s1".into(),
            result: Ok(MessagesResponse {
                session_id: "s1".into(),
                messages: vec![
                    message("m1", MessageRole::User, "1"),
                    message("m2", MessageRole::Assistant, "2"),
                    message("m3", MessageRole::User, "3"),
                ],
                has_more: false,
                total_count: 4,
            }),
        });
        let ids: Vec<_> = app.chat.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["m1", "m2", "m3", "m4"]);
        assert_eq!(app.chat.older_count(), 0);
    }

    #[test]
    fn terminal_management_chords_leave_bare_shell_keys_available() {
        let (mut app, _rx) = app();
        app.section = Section::Terminal;

        app.terminal_key(event(KeyCode::F(2), KeyModifiers::NONE));
        assert!(app.terminal.prompt.is_none());
        assert_eq!(
            terminal_key_bytes(event(KeyCode::F(2), KeyModifiers::NONE), false),
            Some(b"\x1b[12~".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(event(KeyCode::F(1), KeyModifiers::NONE), false),
            Some(b"\x1b[11~".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(event(KeyCode::Char('d'), KeyModifiers::ALT), false),
            Some(b"\x1bd".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(event(KeyCode::PageUp, KeyModifiers::NONE), false),
            Some(b"\x1b[5~".to_vec())
        );

        app.terminal_key(event(
            KeyCode::F(2),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        assert!(app.terminal.prompt.is_some());
    }

    #[tokio::test]
    async fn the_switcher_opens_with_ctrl_k_expands_projects_and_opens_a_session() {
        let (mut app, _rx, mut ws) = open_chat();
        app.update(ctrl('k'));
        assert!(app.switcher.is_some());

        let now = Utc::now();
        let project = ProjectSummary {
            id: "p-web".into(),
            name: "web".into(),
            path: "/work/web".into(),
            repo_name: None,
            created_at: now,
            updated_at: now,
            sessions: Vec::new(),
        };
        app.update(Msg::Pinned(Ok(Vec::new())));
        app.update(Msg::Projects(Ok(vec![project])));
        // The open chat's project starts expanded and loading.
        let node = &app.switcher.as_ref().unwrap().nodes().unwrap()[0];
        assert!(node.expanded && node.loading);

        app.update(Msg::ProjectSessions {
            project_id: "p-web".into(),
            offset: 0,
            result: Ok(ProjectSessionsPage {
                sessions: vec![session("s2")],
                has_more: false,
                total_count: 1,
            }),
        });
        let switcher = app.switcher.as_mut().unwrap();
        switcher.cursor = switcher
            .rows()
            .iter()
            .position(|row| *row == Row::Session(0, 0))
            .unwrap();
        app.update(key(KeyCode::Enter));

        assert!(app.switcher.is_none());
        assert_eq!(app.chat.current_id.as_deref(), Some("s2"));
        assert!(app.chat.loading);
        match ws.try_recv().unwrap() {
            WsClientCommand::Subscribe {
                chat_session_ids, ..
            } => {
                assert_eq!(chat_session_ids, Some(vec!["s2".to_string()]));
            }
            other => panic!("unexpected command {other:?}"),
        }
    }

    #[test]
    fn pasted_text_goes_in_at_the_cursor_without_sending() {
        let (mut app, _rx, mut ws) = open_chat();
        typed(&mut app, "ab");
        app.update(key(KeyCode::Left));
        app.update(Msg::Paste("line one\r\nline two".into()));
        assert_eq!(app.chat.input.text(), "aline one\nline twob");
        assert!(
            ws.try_recv().is_err(),
            "a pasted newline must not send the message"
        );
    }

    #[tokio::test]
    async fn typing_in_the_switcher_filters_it_and_escape_clears_before_it_closes() {
        let (mut app, _rx, _ws) = open_chat();
        app.update(ctrl('k'));
        typed(&mut app, "jk fix");
        assert_eq!(
            app.switcher.as_ref().unwrap().filter,
            "jk fix",
            "letters are text here too"
        );
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.switcher.as_ref().unwrap().filter, "jk fi");
        app.update(key(KeyCode::Esc));
        assert_eq!(app.switcher.as_ref().unwrap().filter, "");
        assert!(app.switcher.is_some());
        app.update(key(KeyCode::Esc));
        assert!(app.switcher.is_none());
        assert_eq!(app.chat.input.text(), "", "nothing leaked into the prompt");
    }

    #[test]
    fn saved_server_profiles_keep_tokens_and_proxy_headers_scoped_to_their_url() {
        let (tx, _rx) = unbounded_channel();
        let config = Config {
            server_url: Some("http://127.0.0.1:8101".into()),
            token: Some("token-one".into()),
            headers: vec![header("X-Proxy", "one")],
            server_profiles: vec![ServerProfile {
                name: "Second".into(),
                url: "http://127.0.0.1:8102".into(),
                username: "two".into(),
                token: Some("token-two".into()),
                headers: vec![header("X-Proxy", "two")],
                last_session_id: Some("session-two".into()),
            }],
            ..Default::default()
        };

        let matching = App::new(
            tx.clone(),
            config.clone(),
            Some("http://127.0.0.1:8102".into()),
            false,
        );
        assert_eq!(matching.api.token(), Some("token-two"));
        assert_eq!(matching.api.headers(), &[header("X-Proxy", "two")]);
        assert_eq!(matching.login.username, "two");

        let unknown = App::new(tx, config, Some("http://127.0.0.1:8103".into()), false);
        assert_eq!(unknown.api.token(), None);
        assert!(unknown.api.headers().is_empty());
    }

    #[tokio::test]
    async fn switching_profiles_saves_current_sign_in_and_changes_the_api_target() {
        let (tx, _rx) = unbounded_channel();
        let config = Config {
            server_url: Some("http://127.0.0.1:8101".into()),
            token: Some("current-token".into()),
            headers: vec![header("X-Proxy", "current")],
            ..Default::default()
        };
        let mut app = App::new(tx, config, None, false);
        app.login.username = "first".into();
        app.chat.current_id = Some("session-first".into());
        app.config.server_profiles.push(ServerProfile {
            name: "Second".into(),
            url: "http://127.0.0.1:8102".into(),
            username: "second".into(),
            token: Some("second-token".into()),
            headers: Vec::new(),
            last_session_id: Some("session-second".into()),
        });

        app.settings_profile_switch(Some(serde_json::json!({"url":"http://127.0.0.1:8102"})));

        assert_eq!(app.api.base(), "http://127.0.0.1:8102");
        assert_eq!(app.api.token(), Some("second-token"));
        assert_eq!(app.login.username, "second");
        assert_eq!(
            app.config.last_session_id.as_deref(),
            Some("session-second")
        );
        let first = app
            .config
            .server_profiles
            .iter()
            .find(|profile| profile.url == "http://127.0.0.1:8101")
            .unwrap();
        assert_eq!(first.token.as_deref(), Some("current-token"));
        assert_eq!(first.last_session_id.as_deref(), Some("session-first"));
    }

    #[test]
    fn schedule_run_now_is_confirmed_and_uses_the_selected_schedule() {
        let (mut app, _rx) = app();
        app.schedule_run_action(Some(
            serde_json::json!({"id":"daily-1","name":"Daily check"}),
        ));
        let confirm = app.workspace_confirm.as_ref().unwrap();
        assert_eq!(confirm.method, Method::POST);
        assert_eq!(confirm.segments, vec!["api", "schedules", "daily-1", "run"]);
        assert!(confirm.label.contains("starts an agent run"));
    }

    #[test]
    fn blocked_tool_allowance_uses_the_schedule_id_and_selected_run_tool() {
        let (mut app, _rx) = app();
        app.workspace.page_mut(Section::Schedule).detail_title = Some("Recent runs".into());
        app.workspace.page_mut(Section::Schedule).context = Some("daily-1".into());
        app.schedule_allow_tool_action(Some(serde_json::json!({
            "id":"run-3",
            "blockedTools":[{"name":"mcp__jira__search","canAllow":true}]
        })));
        let prompt = app.workspace_prompt.as_ref().unwrap();
        assert_eq!(prompt.input.text(), "{\"tool\":\"mcp__jira__search\"}");
        assert!(
            matches!(&prompt.kind, WorkspacePromptKind::JsonRequest { segments, .. } if segments == &["api", "schedules", "daily-1", "allow-tool"])
        );
    }

    #[test]
    fn settings_documentation_search_is_local_and_filters_topics() {
        let (mut app, _rx) = app();
        app.settings_document_query = "alternate screen".into();
        app.settings_documentation_open();
        let data = app.workspace.page(Section::Settings).data.as_ref().unwrap();
        let topics = data["documentation"].as_array().unwrap();
        assert_eq!(topics.len(), 0);

        app.settings_document_query = "no prefix".into();
        app.settings_documentation_open();
        let topics = app.workspace.page(Section::Settings).data.as_ref().unwrap()["documentation"]
            .as_array()
            .unwrap();
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0]["title"], "Key mappings · Terminal");
    }

    #[test]
    fn settings_static_menu_opens_the_selected_local_page() {
        let (mut app, _rx) = app();
        app.section = Section::Settings;
        app.workspace.page_mut(Section::Settings).selected = 4;

        app.workspace_enter(None);

        let page = app.workspace.page(Section::Settings);
        assert_eq!(
            page.detail_title.as_deref(),
            Some("Appearance · local TUI settings")
        );
        assert_eq!(
            page.detail
                .as_ref()
                .and_then(|detail| detail.get("storage")),
            Some(&serde_json::json!("private local TUI config"))
        );
    }

    #[test]
    fn documentation_topic_escape_returns_to_the_filtered_results_list() {
        let (mut app, _rx) = app();
        app.section = Section::Settings;
        app.settings_document_query = "no prefix".into();
        app.settings_documentation_open();
        let topic = crate::workspace::workspace_record(
            Section::Settings,
            app.workspace.page(Section::Settings).data.as_ref(),
            0,
        )
        .unwrap()
        .clone();
        app.workspace.page_mut(Section::Settings).selected = 0;
        app.workspace_enter(Some(topic));
        assert_eq!(
            app.workspace
                .page(Section::Settings)
                .detail_title
                .as_deref(),
            Some("Key mappings · Terminal")
        );

        app.workspace_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        let page = app.workspace.page(Section::Settings);
        assert_eq!(page.detail_title.as_deref(), Some("Documentation"));
        assert!(page.detail.is_none());
        assert_eq!(
            crate::workspace::workspace_items(Section::Settings, page.data.as_ref()).len(),
            1
        );
    }

    #[test]
    fn local_runtime_controls_are_not_shown_for_a_remote_server() {
        let (mut app, _rx) = app();
        app.api = Api::new("https://workbench.example", None, Vec::new());
        app.settings_local_runtime_open();
        let page = app.workspace.page(Section::Settings);
        assert_eq!(page.detail_title.as_deref(), Some("Local runtime"));
        assert!(
            page.detail.as_ref().unwrap()["status"]
                .as_str()
                .unwrap()
                .contains("remote server")
        );
        assert!(local_server_bind("https://workbench.example").is_none());
    }
}
