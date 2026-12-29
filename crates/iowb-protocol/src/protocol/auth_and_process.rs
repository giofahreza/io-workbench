#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitGenerateMessageResponse {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingEntry {
    pub key: String,
    pub value: Value,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatusResponse {
    pub product: String,
    pub version: String,
    pub server_id: String,
    pub config_dir: String,
    pub database_path: String,
    pub workspace_root: String,
    pub auth_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthStatusResponse {
    pub enabled: bool,
    pub authenticated: bool,
    #[serde(rename = "needsSetup")]
    pub needs_setup: bool,
    #[serde(rename = "isAuthenticated")]
    pub is_authenticated: bool,
    #[serde(rename = "authMode")]
    pub auth_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<UserProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: String,
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthTokenResponse {
    pub success: bool,
    pub token: String,
    pub user: UserProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessStartRequest {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub pty: bool,
    #[serde(default = "default_terminal_cols")]
    pub cols: u16,
    #[serde(default = "default_terminal_rows")]
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessStartResponse {
    pub id: String,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInputRequest {
    pub data: String,
    #[serde(default, rename = "dataBase64", skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessResizeRequest {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub pty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalStartRequest {
    pub cwd: Option<String>,
    #[serde(default = "default_terminal_cols")]
    pub cols: u16,
    #[serde(default = "default_terminal_rows")]
    pub rows: u16,
    #[serde(default)]
    pub safe: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalShellInfo {
    pub command: String,
    pub args: Vec<String>,
    pub source: String,
    pub safe: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalStartResponse {
    #[serde(flatten)]
    pub process: ProcessStartResponse,
    pub shell: TerminalShellInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutputChunk {
    pub stream: ProcessStream,
    pub data: String,
    #[serde(default, rename = "dataBase64", skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
    pub sequence: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSnapshotResponse {
    pub process: ProcessInfo,
    pub chunks: Vec<TerminalOutputChunk>,
    pub first_sequence: u64,
    pub last_sequence: u64,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
}

/// A durable terminal tab and its split layout. Live process IDs are returned
/// for convenience but are runtime handles and are not part of the stored
/// workspace document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalWorkspaceResponse {
    pub revision: u64,
    pub tabs: Vec<TerminalWorkspaceTab>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalWorkspaceTab {
    pub id: String,
    pub title: String,
    pub order: u32,
    pub layout: TerminalPaneLayout,
    pub panes: Vec<TerminalWorkspacePane>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalWorkspacePane {
    pub id: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub process_id: Option<String>,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalPaneLayout {
    Pane {
        #[serde(rename = "paneId")]
        pane_id: String,
    },
    Split {
        direction: TerminalSplitDirection,
        ratio: f32,
        first: Box<TerminalPaneLayout>,
        second: Box<TerminalPaneLayout>,
    },
}

impl<'de> Deserialize<'de> for TerminalPaneLayout {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // `iowb-server` enables serde_json's `arbitrary_precision` feature.
        // Serde's internally tagged enum deserializer buffers variant fields,
        // where that feature represents numbers as a map. Read the JSON value
        // directly so the split ratio remains a number in every crate graph.
        let value = Value::deserialize(deserializer)?;
        let object = value.as_object().ok_or_else(|| {
            <D::Error as serde::de::Error>::custom("terminal pane layout must be an object")
        })?;
        let kind = object.get("type").and_then(Value::as_str).ok_or_else(|| {
            <D::Error as serde::de::Error>::custom("terminal pane layout type is required")
        })?;

        match kind {
            "pane" => {
                let pane_id = object
                    .get("paneId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        <D::Error as serde::de::Error>::custom(
                            "terminal pane layout paneId must be a string",
                        )
                    })?;
                Ok(Self::Pane {
                    pane_id: pane_id.to_string(),
                })
            }
            "split" => {
                let direction_value = object
                    .get("direction")
                    .cloned()
                    .ok_or_else(|| {
                        <D::Error as serde::de::Error>::custom(
                            "terminal pane split direction is required",
                        )
                    })?;
                let direction = serde_json::from_value::<TerminalSplitDirection>(direction_value)
                    .map_err(<D::Error as serde::de::Error>::custom)?;
                let ratio = object
                    .get("ratio")
                    .and_then(Value::as_f64)
                    .filter(|ratio| ratio.is_finite() && ratio.abs() <= f32::MAX as f64)
                    .map(|ratio| ratio as f32)
                    .ok_or_else(|| {
                        <D::Error as serde::de::Error>::custom(
                            "terminal pane split ratio must be a finite number",
                        )
                    })?;
                let first_value = object
                    .get("first")
                    .cloned()
                    .ok_or_else(|| {
                        <D::Error as serde::de::Error>::custom(
                            "terminal pane split first layout is required",
                        )
                    })?;
                let first = serde_json::from_value::<TerminalPaneLayout>(first_value)
                    .map_err(<D::Error as serde::de::Error>::custom)?;
                let second_value = object
                    .get("second")
                    .cloned()
                    .ok_or_else(|| {
                        <D::Error as serde::de::Error>::custom(
                            "terminal pane split second layout is required",
                        )
                    })?;
                let second = serde_json::from_value::<TerminalPaneLayout>(second_value)
                    .map_err(<D::Error as serde::de::Error>::custom)?;
                Ok(Self::Split {
                    direction,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                })
            }
            other => Err(<D::Error as serde::de::Error>::custom(format!(
                "unknown terminal pane layout type: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalSplitDirection {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalTabCreateRequest {
    pub title: String,
    pub cwd: String,
    #[serde(default = "default_terminal_cols")]
    pub cols: u16,
    #[serde(default = "default_terminal_rows")]
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalTabRenameRequest {
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPaneSplitRequest {
    pub pane_id: String,
    pub direction: TerminalSplitDirection,
    #[serde(default = "default_terminal_cols")]
    pub cols: u16,
    #[serde(default = "default_terminal_rows")]
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPaneLayoutRequest {
    pub layout: TerminalPaneLayout,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPaneCwdRequest {
    pub cwd: String,
}
