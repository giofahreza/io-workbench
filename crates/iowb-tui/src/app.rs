use std::cell::Cell;

use chrono::Utc;
use iowb_protocol::{
    ChatCommandAction, ChatMessage, ForkSessionResponse, InteractionAction, InteractionRequest,
    InteractionStatus, MessageRole, MessagesResponse, ProjectSessionsPage, ProjectSummary,
    QueueSessionPromptRequest, ResolveInteractionRequest, SessionRuntimeStatus,
    SessionSnapshotResponse, SessionSummary, SteerSessionPromptRequest, WsClientCommand,
    WsServerEvent,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    api::{
        Api, ApiError, DEFAULT_SERVER_URL, MESSAGES_PAGE_SIZE, PinnedSession, normalize_base_url,
    },
    config::{self, Config},
    headers::{self, CLOUDFLARE_ACCESS, Header},
    input::Input,
    switcher::{Load, ProjectNode, Row, Switcher},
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
    tx: UnboundedSender<Msg>,
    pub(crate) ws: Option<UnboundedSender<WsClientCommand>>,
    ws_dropped: bool,
    pending_server: Option<String>,
    esc_armed: Option<(EscIntent, usize)>,
    save_config: bool,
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

impl App {
    pub fn new(
        tx: UnboundedSender<Msg>,
        config: Config,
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
        let saved_here = config.server_url.as_deref() == Some(server.as_str());
        let token = config.token.clone().filter(|_| saved_here);
        let headers = if saved_here {
            config.headers.clone()
        } else {
            Vec::new()
        };
        Self {
            command_ui: CommandUi::default(),
            screen: Screen::Login,
            login: LoginForm {
                server: server.clone(),
                username: String::new(),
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
            tx,
            ws: None,
            ws_dropped: false,
            pending_server: None,
            esc_armed: None,
            save_config,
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
        self.login.busy = true;
        self.login.error = None;
        self.login.status = Some("Signing in…".into());
        self.pending_server = Some(server.clone());
        let (tx, headers) = (self.tx.clone(), self.login.headers.clone());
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
                let headers = self.login.headers.clone();
                self.api = Api::new(&server, token.clone(), headers.clone());
                self.config.server_url = Some(server);
                self.config.headers = headers;
                self.config.token = token;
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
        self.persist();
        self.send_ws(WsClientCommand::Subscribe {
            topics: vec!["sessions".into()],
            chat_session_ids: Some(vec![session_id.clone()]),
            process_ids: Vec::new(),
        });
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
        if self.screen != Screen::Chat || self.rewind.is_some() || self.switcher.is_some() {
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
        if ctrl && key.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        match self.screen {
            Screen::Login => self.login_key(key),
            Screen::Chat if self.rewind.is_some() => self.rewind_key(key),
            Screen::Chat if self.switcher.is_some() => self.switcher_key(key),
            Screen::Chat => self.chat_key(key),
        }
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
}
