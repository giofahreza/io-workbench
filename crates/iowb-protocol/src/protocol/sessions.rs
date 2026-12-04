#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: MessageRole,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub metadata: Value,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    CommandApproval,
    FileChangeApproval,
    PermissionApproval,
    UserInput,
    McpElicitation,
    ClaudePermission,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionAction {
    Allow,
    Deny,
    Cancel,
    Answer,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionStatus {
    Pending,
    Answering,
    Approved,
    Denied,
    Answered,
    Expired,
    Cancelled,
    Uncertain,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionFieldKind {
    Text,
    Secret,
    Boolean,
    Number,
    SingleChoice,
    MultiChoice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionChoice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub allow_other: bool,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<InteractionChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionField {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: InteractionFieldKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub choices: Vec<InteractionChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionRequest {
    pub interaction_id: String,
    pub session_id: String,
    pub provider: Provider,
    pub kind: InteractionKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default)]
    pub questions: Vec<InteractionQuestion>,
    #[serde(default)]
    pub fields: Vec<InteractionField>,
    #[serde(default)]
    pub review_incomplete: bool,
    pub actions: Vec<InteractionAction>,
    pub revision: u64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveInteractionRequest {
    pub interaction_id: String,
    pub session_id: String,
    pub action: InteractionAction,
    #[serde(default)]
    pub answers: std::collections::BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSessionPromptRequest {
    pub request_id: String,
    pub provider: Provider,
    pub runtime: Option<ChatRuntime>,
    pub project_path: String,
    pub prompt: String,
    pub session_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub effort_override: Option<String>,
    pub mode: Option<String>,
    pub thinking: Option<bool>,
    pub fast: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerSessionPromptRequest {
    pub request_id: String,
    pub session_id: String,
    pub prompt: String,
}

/// One page of a project's sessions, newest activity first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSessionsPage {
    pub sessions: Vec<SessionSummary>,
    /// `true` when more sessions exist after this page.
    pub has_more: bool,
    /// Total number of sessions listed for the project.
    pub total_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagesResponse {
    pub session_id: String,
    pub messages: Vec<ChatMessage>,
    /// `true` when older messages still exist beyond the returned window.
    pub has_more: bool,
    /// Total number of messages stored for the session.
    pub total_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptHistoryEntry {
    pub id: String,
    pub content: String,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptHistoryCursor {
    pub timestamp: DateTime<Utc>,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptHistoryResponse {
    pub session_id: String,
    pub prompts: Vec<PromptHistoryEntry>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_cursor: Option<PromptHistoryCursor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshotResponse {
    pub session: SessionSummary,
    pub messages: Vec<ChatMessage>,
    pub has_more: bool,
    pub total_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<ChatContextRecovery>,
}

impl SessionSnapshotResponse {
    pub fn without_recovery(
        session: SessionSummary,
        messages: Vec<ChatMessage>,
        has_more: bool,
        total_count: usize,
    ) -> Self {
        Self {
            session,
            messages,
            has_more,
            total_count,
            recovery: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatContextRecovery {
    pub code: String,
    pub state: String,
    pub message: String,
    #[serde(rename = "failedMessageId")]
    pub failed_message_id: String,
    #[serde(
        rename = "observedBytes",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub observed_bytes: Option<u64>,
    #[serde(rename = "limitBytes")]
    pub limit_bytes: u64,
    #[serde(rename = "requestId", default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactSessionContextRequest {
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(rename = "failedMessageId")]
    pub failed_message_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManualCompactSessionContextRequest {
    #[serde(rename = "requestId")]
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactSessionContextResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(rename = "responseId")]
    pub response_id: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionDraftResponse {
    pub session_id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSessionDraftRequest {
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForkSessionRequest {
    #[serde(rename = "beforeMessageId")]
    pub before_message_id: String,
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(default)]
    pub replace: bool,
    #[serde(
        rename = "draftContent",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub draft_content: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForkSessionResponse {
    #[serde(rename = "sourceSessionId")]
    pub source_session_id: String,
    #[serde(rename = "beforeMessageId")]
    pub before_message_id: String,
    pub session: SessionSummary,
    pub draft: SessionDraftResponse,
    #[serde(rename = "nativeForked")]
    pub native_forked: bool,
    #[serde(rename = "filesUnchanged")]
    pub files_unchanged: bool,
    #[serde(rename = "sourceHidden")]
    pub source_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterFcmTokenRequest {
    pub token: String,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(rename = "deviceId", default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(rename = "appId", default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteFcmTokenRequest {
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FcmTokenResponse {
    pub success: bool,
    #[serde(rename = "tokenCount", default)]
    pub token_count: usize,
}
