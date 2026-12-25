use crate::{CoreError, Result};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

const MAX_MESSAGE_BYTES: usize = 128 * 1024;
const MAX_PENDING_PROMPTS: usize = 64;
const DELIVERY_ACK_TIMEOUT: Duration = Duration::from_secs(5);
pub const APPROVAL_PORT_ENV: &str = "IO_WORKBENCH_CLAUDE_APPROVAL_PORT";
pub const APPROVAL_TOKEN_ENV: &str = "IO_WORKBENCH_CLAUDE_APPROVAL_TOKEN";
const PERMISSION_TOOL_ENABLED_ENV: &str = "IO_WORKBENCH_CLAUDE_PERMISSION_TOOL_ENABLED";
const APPROVAL_CONFIG_PATH_ENV: &str = "IO_WORKBENCH_CLAUDE_APPROVAL_CONFIG_PATH";
const APPROVAL_CONFIG_PREFIX: &str = "io-workbench-claude-mcp-";
pub const CLAUDE_QUESTION_SYSTEM_PROMPT: &str = "When you need to ask the user a structured question or request a decision, call the mcp__workbench__ask_user_question tool. Do not use the built-in AskUserQuestion tool or assume an answer. Wait for the Workbench user's response before proceeding.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeMcpTool {
    PermissionPrompt,
    AskUserQuestion,
}

impl ClaudeMcpTool {
    fn as_str(self) -> &'static str {
        match self {
            Self::PermissionPrompt => "permission_prompt",
            Self::AskUserQuestion => "ask_user_question",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "permission_prompt" => Some(Self::PermissionPrompt),
            "ask_user_question" => Some(Self::AskUserQuestion),
            _ => None,
        }
    }
}

pub struct ClaudeMcpPrompt {
    pub request_id: String,
    pub tool: ClaudeMcpTool,
    pub input: Value,
    pub response: oneshot::Sender<ClaudeMcpReply>,
    pub disconnected: oneshot::Receiver<()>,
}

#[derive(Debug)]
pub struct ClaudeMcpReply {
    pub result: Value,
    pub is_error: bool,
    pub acknowledgement: oneshot::Sender<std::result::Result<(), String>>,
}

pub struct ClaudeApprovalBroker {
    address: SocketAddr,
    token: String,
    requests: mpsc::Receiver<ClaudeMcpPrompt>,
    task: JoinHandle<()>,
    config_path: Option<PathBuf>,
    permission_tool_enabled: Arc<AtomicBool>,
}

impl ClaudeApprovalBroker {
    pub async fn start() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let (sender, requests) = mpsc::channel(MAX_PENDING_PROMPTS);
        let connection_slots = std::sync::Arc::new(Semaphore::new(MAX_PENDING_PROMPTS));
        let permission_tool_enabled = Arc::new(AtomicBool::new(false));
        let listener_token = token.clone();
        let listener_permission_tool_enabled = permission_tool_enabled.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(connection_slot) = connection_slots.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let sender = sender.clone();
                let token = listener_token.clone();
                let permission_tool_enabled = listener_permission_tool_enabled.clone();
                tokio::spawn(async move {
                    let _connection_slot = connection_slot;
                    handle_mcp_tool_request(
                        stream,
                        &token,
                        permission_tool_enabled.load(Ordering::Relaxed),
                        sender,
                    )
                    .await;
                });
            }
        });
        Ok(Self {
            address,
            token,
            requests,
            task,
            config_path: None,
            permission_tool_enabled,
        })
    }

    pub fn args(
        &mut self,
        executable: &str,
        permission_tool_enabled: bool,
    ) -> std::result::Result<Vec<String>, String> {
        if self.config_path.is_some() {
            return Err("Claude permission config was already created".into());
        }
        let (config_path, mut file) = create_private_config_file()?;
        let config = json!({
            "mcpServers": {
                "workbench": {
                    "command": executable,
                    "args": ["claude-approval-mcp"],
                    // Deferred tools are called without their schema, leaving questions empty.
                    "alwaysLoad": true,
                    "env": {
                        (APPROVAL_PORT_ENV): self.address.port().to_string(),
                        (APPROVAL_TOKEN_ENV): self.token,
                        (PERMISSION_TOOL_ENABLED_ENV): permission_tool_enabled.to_string(),
                        (APPROVAL_CONFIG_PATH_ENV): config_path.to_string_lossy()
                    }
                }
            }
        });
        let bytes = serde_json::to_vec(&config).map_err(|error| error.to_string())?;
        if let Err(error) = file.write_all(&bytes).and_then(|()| file.flush()) {
            let _ = fs::remove_file(&config_path);
            return Err(error.to_string());
        }
        self.config_path = Some(config_path.clone());
        self.permission_tool_enabled
            .store(permission_tool_enabled, Ordering::Relaxed);
        let mut args = vec![
            "--append-system-prompt".into(),
            CLAUDE_QUESTION_SYSTEM_PROMPT.into(),
            "--disallowedTools".into(),
            "AskUserQuestion".into(),
            // Asking the user changes nothing, so it must not need approval first.
            "--allowedTools".into(),
            "mcp__workbench__ask_user_question".into(),
            "--mcp-config".into(),
            config_path.to_string_lossy().into_owned(),
        ];
        if permission_tool_enabled {
            args.extend([
                "--permission-prompts".into(),
                "host".into(),
                "--permission-prompt-tool".into(),
                "mcp__workbench__permission_prompt".into(),
            ]);
        }
        Ok(args)
    }

    pub async fn recv(&mut self) -> Option<ClaudeMcpPrompt> {
        self.requests.recv().await
    }
}

impl Drop for ClaudeApprovalBroker {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(path) = self.config_path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn create_private_config_file() -> std::result::Result<(PathBuf, File), String> {
    let directory = env::temp_dir();
    for _ in 0..8 {
        let path = directory.join(format!(
            "{APPROVAL_CONFIG_PREFIX}{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => {
                return Ok((path, file));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("could not create a unique Claude permission config".into())
}

fn remove_private_config_file(path: &Path) -> std::result::Result<(), String> {
    let directory = env::temp_dir();
    let file_name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if path.parent() != Some(directory.as_path())
        || !file_name.starts_with(APPROVAL_CONFIG_PREFIX)
        || !file_name.ends_with(".json")
    {
        return Err("Claude permission config path is invalid".into());
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file() {
        return Err("Claude permission config is not a regular file".into());
    }
    fs::remove_file(path).map_err(|error| error.to_string())
}

fn cleanup_private_config_file_from_env() -> std::result::Result<(), String> {
    let path = env::var_os(APPROVAL_CONFIG_PATH_ENV)
        .ok_or_else(|| "Claude permission config path is missing".to_string())?;
    remove_private_config_file(Path::new(&path))
}

async fn handle_mcp_tool_request(
    stream: TcpStream,
    expected_token: &str,
    permission_tool_enabled: bool,
    sender: mpsc::Sender<ClaudeMcpPrompt>,
) {
    let mut stream = BufReader::new(stream);
    let line = match timeout(
        Duration::from_secs(5),
        read_bounded_line(&mut stream, MAX_MESSAGE_BYTES),
    )
    .await
    {
        Ok(Ok(Some(line))) => line,
        _ => return,
    };
    let Ok(request) = serde_json::from_slice::<Value>(&line) else {
        return;
    };
    if request.get("token").and_then(Value::as_str) != Some(expected_token) {
        return;
    }
    let Some(tool) = request
        .get("tool")
        .and_then(Value::as_str)
        .and_then(ClaudeMcpTool::from_str)
        .filter(|tool| permission_tool_enabled || *tool != ClaudeMcpTool::PermissionPrompt)
    else {
        return;
    };
    let Some(input) = request
        .get("input")
        .filter(|input| input.is_object())
        .cloned()
    else {
        return;
    };
    let (response, response_rx) = oneshot::channel();
    let (disconnected, disconnected_rx) = oneshot::channel();
    let prompt = ClaudeMcpPrompt {
        request_id: uuid::Uuid::new_v4().to_string(),
        tool,
        input,
        response,
        disconnected: disconnected_rx,
    };
    if sender.send(prompt).await.is_err() {
        let fallback = fallback_reply(tool);
        let _ = write_broker_reply(&mut stream, &fallback).await;
        let _ = receive_delivery_ack(&mut stream).await;
        return;
    }
    let mut disconnect_probe = [0u8; 1];
    let reply = tokio::select! {
        reply = response_rx => reply.ok(),
        _read = stream.read(&mut disconnect_probe) => {
            let _ = disconnected.send(());
            return;
        }
    };
    let Some(reply) = reply else {
        let fallback = fallback_reply(tool);
        let _ = write_broker_reply(&mut stream, &fallback).await;
        let _ = receive_delivery_ack(&mut stream).await;
        return;
    };
    let result = json!({"result":reply.result,"isError":reply.is_error});
    let delivery_result = match write_broker_reply(&mut stream, &result).await {
        Ok(()) => receive_delivery_ack(&mut stream).await,
        Err(error) => Err(error),
    };
    let _ = reply.acknowledgement.send(delivery_result);
}

fn fallback_reply(tool: ClaudeMcpTool) -> Value {
    match tool {
        ClaudeMcpTool::PermissionPrompt => json!({
            "result":{"behavior":"deny","message":"Workbench could not confirm this permission decision."},
            "isError":false
        }),
        ClaudeMcpTool::AskUserQuestion => json!({
            "result":{"message":"Workbench could not deliver this question to the user. No answer was provided."},
            "isError":true
        }),
    }
}

async fn receive_delivery_ack(
    stream: &mut BufReader<TcpStream>,
) -> std::result::Result<(), String> {
    let line = timeout(DELIVERY_ACK_TIMEOUT, read_bounded_line(stream, 4096))
        .await
        .map_err(|_| "Claude's MCP helper did not confirm delivery before timeout".to_string())?
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Claude's MCP helper disconnected before confirming delivery".to_string())?;
    let acknowledgement: Value = serde_json::from_slice(&line).map_err(|_| {
        "Claude's MCP helper returned an invalid delivery acknowledgement".to_string()
    })?;
    if acknowledgement.get("delivered").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err("Claude's MCP helper did not confirm delivery".into())
    }
}

async fn write_broker_reply(
    stream: &mut BufReader<TcpStream>,
    response: &Value,
) -> std::result::Result<(), String> {
    let mut bytes = serde_json::to_vec(response).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    stream
        .get_mut()
        .write_all(&bytes)
        .await
        .map_err(|error| error.to_string())?;
    stream
        .get_mut()
        .flush()
        .await
        .map_err(|error| error.to_string())
}

async fn read_bounded_line<R>(reader: &mut R, limit: usize) -> std::io::Result<Option<Vec<u8>>>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Ok(Some(line))
            };
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(count) > limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Claude permission bridge message exceeded its size limit",
            ));
        }
        line.extend_from_slice(&available[..count]);
        reader.consume(count);
        if newline.is_some() {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

pub async fn serve_mcp_stdio() -> Result<()> {
    cleanup_private_config_file_from_env().map_err(CoreError::InvalidInput)?;
    let permission_tool_enabled =
        env::var(PERMISSION_TOOL_ENABLED_ENV).is_ok_and(|value| value.eq_ignore_ascii_case("true"));
    let port = env::var(APPROVAL_PORT_ENV)
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            CoreError::InvalidInput("Claude permission broker is not configured".into())
        })?;
    let token = env::var(APPROVAL_TOKEN_ENV)
        .ok()
        .filter(|value| value.len() >= 48)
        .ok_or_else(|| {
            CoreError::InvalidInput("Claude permission broker token is missing".into())
        })?;
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let mut input = BufReader::new(stdin);
    let mut output = tokio::io::BufWriter::new(stdout);
    while let Some(line) = read_bounded_line(&mut input, MAX_MESSAGE_BYTES).await? {
        let Ok(request) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            continue;
        };
        if method.starts_with("notifications/") {
            continue;
        }
        let response = match method {
            "initialize" => json!({
                "jsonrpc":"2.0",
                "id":id,
                "result":{
                    "protocolVersion":"2024-11-05",
                    "capabilities":{"tools":{}},
                    "serverInfo":{"name":"io-workbench-claude-permission","version":"0.1.0"}
                }
            }),
            "ping" => json!({"jsonrpc":"2.0","id":id,"result":{}}),
            "tools/list" => {
                json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "result":{"tools":available_tools(permission_tool_enabled)}
                })
            }
            "tools/call" => {
                let Some(tool) = request
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .and_then(ClaudeMcpTool::from_str)
                    .filter(|tool| {
                        permission_tool_enabled || *tool != ClaudeMcpTool::PermissionPrompt
                    })
                else {
                    let response = json!({
                        "jsonrpc":"2.0",
                        "id":id,
                        "error":{"code":-32602,"message":"Unsupported Workbench tool"}
                    });
                    let bytes = serde_json::to_vec(&response)?;
                    output.write_all(&bytes).await?;
                    output.write_all(b"\n").await?;
                    output.flush().await?;
                    continue;
                };
                let arguments = request
                    .pointer("/params/arguments")
                    .filter(|value| value.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let tool_reply = request_mcp_tool(address, &token, tool, arguments).await;
                let (mcp_result, delivery_ack) = match tool_reply {
                    Ok((reply, stream)) => (mcp_tool_result(&reply), Some(stream)),
                    Err(error) => (mcp_tool_error(tool, &error.to_string()), None),
                };
                let response = json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "result":mcp_result
                });
                let response = serde_json::to_vec(&response)?;
                output.write_all(&response).await?;
                output.write_all(b"\n").await?;
                output.flush().await?;
                if let Some(mut stream) = delivery_ack {
                    acknowledge_delivery(&mut stream).await?;
                }
                continue;
            }
            _ => json!({
                "jsonrpc":"2.0",
                "id":id,
                "error":{"code":-32601,"message":"Unsupported MCP method"}
            }),
        };
        let response = serde_json::to_vec(&response)?;
        output.write_all(&response).await?;
        output.write_all(b"\n").await?;
        output.flush().await?;
    }
    Ok(())
}

fn permission_prompt_tool() -> Value {
    json!({
        "name":"permission_prompt",
        "description":"Ask io-workbench to approve or deny this one Claude Code permission request.",
        "inputSchema":{"type":"object","additionalProperties":true}
    })
}

fn available_tools(permission_tool_enabled: bool) -> Vec<Value> {
    let mut tools = vec![ask_user_question_tool()];
    if permission_tool_enabled {
        tools.push(permission_prompt_tool());
    }
    tools
}

fn ask_user_question_tool() -> Value {
    json!({
        "name":"ask_user_question",
        "description":"Ask the io-workbench user one to four structured questions and wait for their answers before continuing.",
        "inputSchema":{
            "type":"object",
            "additionalProperties":false,
            "properties":{
                "questions":{
                    "type":"array",
                    "minItems":1,
                    "maxItems":4,
                    "items":{
                        "type":"object",
                        "additionalProperties":false,
                        "properties":{
                            "question":{"type":"string"},
                            "header":{"type":"string"},
                            "multiSelect":{"type":"boolean"},
                            "options":{
                                "type":"array",
                                "minItems":2,
                                "maxItems":4,
                                "items":{
                                    "type":"object",
                                    "additionalProperties":false,
                                    "properties":{
                                        "label":{"type":"string"},
                                        "description":{"type":"string"}
                                    },
                                    "required":["label","description"]
                                }
                            }
                        },
                        "required":["question","header","options"]
                    }
                }
            },
            "required":["questions"]
        }
    })
}

fn mcp_tool_result(reply: &Value) -> Value {
    let text = if reply.get("isError").and_then(Value::as_bool) == Some(true) {
        reply
            .pointer("/result/message")
            .and_then(Value::as_str)
            .unwrap_or("Workbench could not complete this tool request.")
            .to_string()
    } else {
        reply
            .get("result")
            .cloned()
            .unwrap_or(Value::Null)
            .to_string()
    };
    let mut result = json!({"content":[{"type":"text","text":text}]});
    if reply.get("isError").and_then(Value::as_bool) == Some(true) {
        result["isError"] = Value::Bool(true);
    }
    result
}

fn mcp_tool_error(tool: ClaudeMcpTool, error: &str) -> Value {
    match tool {
        ClaudeMcpTool::PermissionPrompt => json!({"content":[{"type":"text","text":json!({
            "behavior":"deny",
            "message":format!("Workbench could not confirm this permission request: {error}")
        }).to_string()}]}),
        ClaudeMcpTool::AskUserQuestion => json!({
            "isError":true,
            "content":[{"type":"text","text":format!("Workbench could not deliver this question: {error}. No answer was provided.")}]
        }),
    }
}

async fn request_mcp_tool(
    address: SocketAddr,
    token: &str,
    tool: ClaudeMcpTool,
    input: Value,
) -> Result<(Value, TcpStream)> {
    let mut stream = timeout(Duration::from_secs(5), TcpStream::connect(address))
        .await
        .map_err(|_| CoreError::Conflict("Claude MCP tool broker connection timed out".into()))??;
    let mut request =
        serde_json::to_vec(&json!({"token":token,"tool":tool.as_str(),"input":input}))?;
    request.push(b'\n');
    if request.len() > MAX_MESSAGE_BYTES {
        return Err(CoreError::InvalidInput(
            "Claude MCP tool request exceeded Workbench's size limit".into(),
        ));
    }
    stream.write_all(&request).await?;
    stream.flush().await?;
    let mut reader = BufReader::new(stream);
    let response = timeout(
        Duration::from_secs(10 * 60),
        read_bounded_line(&mut reader, 4096),
    )
    .await
    .map_err(|_| CoreError::Conflict("Claude MCP tool request timed out".into()))??
    .ok_or_else(|| CoreError::Conflict("Claude permission broker disconnected".into()))?;
    let response: Value = serde_json::from_slice(&response)?;
    if response.get("isError").and_then(Value::as_bool).is_none()
        || !response.get("result").is_some_and(Value::is_object)
    {
        return Err(CoreError::InvalidInput(
            "Claude MCP broker returned an invalid response".into(),
        ));
    }
    if tool == ClaudeMcpTool::PermissionPrompt
        && !matches!(
            response.pointer("/result/behavior").and_then(Value::as_str),
            Some("allow" | "deny")
        )
    {
        return Err(CoreError::InvalidInput(
            "Claude permission broker returned an invalid decision".into(),
        ));
    }
    Ok((response, reader.into_inner()))
}

async fn acknowledge_delivery(stream: &mut TcpStream) -> Result<()> {
    stream.write_all(b"{\"delivered\":true}\n").await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn permission_requests_are_correlated_to_one_authenticated_mcp_connection() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        broker
            .permission_tool_enabled
            .store(true, Ordering::Relaxed);
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        let input = json!({
            "tool_name":"Bash",
            "tool_input":{"command":"printf harmless","description":"Fixture"}
        });
        let mut wire_request = serde_json::to_vec(&json!({
            "token":broker.token,
            "tool":"permission_prompt",
            "input":input.clone()
        }))
        .expect("serialize request");
        wire_request.push(b'\n');
        client.write_all(&wire_request).await.expect("send request");
        let prompt = timeout(Duration::from_secs(2), broker.recv())
            .await
            .expect("request arrives")
            .expect("prompt is queued");
        assert_eq!(prompt.input, input);
        let (acknowledgement, ack_rx) = oneshot::channel();
        prompt
            .response
            .send(ClaudeMcpReply {
                result: json!({"behavior":"allow"}),
                is_error: false,
                acknowledgement,
            })
            .expect("send permission decision");
        let mut client = BufReader::new(client);
        let response = read_bounded_line(&mut client, 4096)
            .await
            .expect("read response")
            .expect("response line");
        assert_eq!(
            serde_json::from_slice::<Value>(&response).expect("valid JSON"),
            json!({"result":{"behavior":"allow"},"isError":false})
        );
        client
            .get_mut()
            .write_all(b"{\"delivered\":true}\n")
            .await
            .expect("acknowledge delivery");
        client
            .get_mut()
            .flush()
            .await
            .expect("flush acknowledgement");
        ack_rx
            .await
            .expect("acknowledgement")
            .expect("write confirmed");
    }

    #[tokio::test]
    async fn ask_user_question_is_routed_to_workbench_and_answer_is_returned_once() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        broker
            .args("/opt/io-workbench", false)
            .expect("question-only helper config");
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        let input = json!({
            "questions":[{
                "header":"Scope",
                "question":"Which fixtures should run?",
                "multiSelect":true,
                "options":[
                    {"label":"Unit","description":"Fast local tests"},
                    {"label":"Integration","description":"Local service tests"}
                ]
            }]
        });
        let mut wire_request = serde_json::to_vec(&json!({
            "token":broker.token,
            "tool":"ask_user_question",
            "input":input.clone()
        }))
        .expect("serialize question");
        wire_request.push(b'\n');
        client
            .write_all(&wire_request)
            .await
            .expect("send question");
        let prompt = timeout(Duration::from_secs(2), broker.recv())
            .await
            .expect("question arrives")
            .expect("question is queued");
        assert_eq!(prompt.tool, ClaudeMcpTool::AskUserQuestion);
        assert_eq!(prompt.input, input);
        let (acknowledgement, ack_rx) = oneshot::channel();
        prompt
            .response
            .send(ClaudeMcpReply {
                result: json!({"answers":{"Which fixtures should run?": ["Unit", "Integration"]}}),
                is_error: false,
                acknowledgement,
            })
            .expect("answer question");
        let mut client = BufReader::new(client);
        let response = read_bounded_line(&mut client, 4096)
            .await
            .expect("read response")
            .expect("question answer response");
        assert_eq!(
            serde_json::from_slice::<Value>(&response).expect("valid JSON"),
            json!({
                "result":{"answers":{"Which fixtures should run?":["Unit","Integration"]}},
                "isError":false
            })
        );
        client
            .get_mut()
            .write_all(b"{\"delivered\":true}\n")
            .await
            .expect("acknowledge delivery");
        client
            .get_mut()
            .flush()
            .await
            .expect("flush acknowledgement");
        ack_rx
            .await
            .expect("acknowledgement")
            .expect("question answer delivery confirmed");
    }

    #[tokio::test]
    async fn cancelled_question_returns_an_error_instead_of_an_empty_answer() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        broker
            .args("/opt/io-workbench", false)
            .expect("question-only helper config");
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        let mut wire_request = serde_json::to_vec(&json!({
            "token":broker.token,
            "tool":"ask_user_question",
            "input":{"questions":[]}
        }))
        .expect("serialize question");
        wire_request.push(b'\n');
        client
            .write_all(&wire_request)
            .await
            .expect("send question");
        let prompt = timeout(Duration::from_secs(2), broker.recv())
            .await
            .expect("question arrives")
            .expect("question is queued");
        drop(prompt);
        let mut client = BufReader::new(client);
        let response = read_bounded_line(&mut client, 4096)
            .await
            .expect("read fail-closed response")
            .expect("question failure response");
        let response: Value = serde_json::from_slice(&response).expect("valid JSON");
        assert_eq!(response["isError"], true);
        assert!(
            response["result"]["message"]
                .as_str()
                .unwrap()
                .contains("No answer")
        );
        client
            .get_mut()
            .write_all(b"{\"delivered\":true}\n")
            .await
            .expect("acknowledge error delivery");
        client
            .get_mut()
            .flush()
            .await
            .expect("flush acknowledgement");
    }

    #[test]
    fn question_tool_is_always_listed_but_permission_tool_is_opt_in() {
        let question_only = available_tools(false);
        assert_eq!(question_only.len(), 1);
        assert_eq!(question_only[0]["name"], "ask_user_question");
        assert_eq!(
            question_only[0].pointer("/inputSchema/properties/questions/maxItems"),
            Some(&json!(4))
        );
        let permissions_enabled = available_tools(true);
        assert_eq!(permissions_enabled.len(), 2);
        assert!(
            permissions_enabled
                .iter()
                .any(|tool| tool["name"] == "permission_prompt")
        );
    }

    #[test]
    fn question_answers_are_rendered_as_json_or_mcp_errors() {
        assert_eq!(
            mcp_tool_result(&json!({"result":{"answers":{"Pick":"A"}},"isError":false})),
            json!({"content":[{"type":"text","text":"{\"answers\":{\"Pick\":\"A\"}}"}]})
        );
        assert_eq!(
            mcp_tool_result(&json!({"result":{"message":"No answer"},"isError":true})),
            json!({"isError":true,"content":[{"type":"text","text":"No answer"}]})
        );
    }

    #[tokio::test]
    async fn missing_mcp_delivery_ack_is_reported_as_uncertain() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        broker
            .permission_tool_enabled
            .store(true, Ordering::Relaxed);
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        let mut wire_request = serde_json::to_vec(&json!({
            "token":broker.token,
            "tool":"permission_prompt",
            "input":{"tool_name":"Bash","tool_input":{"command":"printf harmless"}}
        }))
        .expect("serialize request");
        wire_request.push(b'\n');
        client.write_all(&wire_request).await.expect("send request");
        let prompt = timeout(Duration::from_secs(2), broker.recv())
            .await
            .expect("request arrives")
            .expect("prompt is queued");
        let (acknowledgement, ack_rx) = oneshot::channel();
        prompt
            .response
            .send(ClaudeMcpReply {
                result: json!({"behavior":"allow"}),
                is_error: false,
                acknowledgement,
            })
            .expect("send permission decision");
        let mut client = BufReader::new(client);
        let response = read_bounded_line(&mut client, 4096)
            .await
            .expect("read response")
            .expect("response line");
        assert_eq!(
            serde_json::from_slice::<Value>(&response).expect("valid JSON")["result"]["behavior"],
            "allow"
        );
        drop(client);
        assert!(ack_rx.await.expect("acknowledgement").is_err());
    }

    #[tokio::test]
    async fn bridge_rejects_an_invalid_token_without_queuing_a_request() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        client
            .write_all(b"{\"token\":\"invalid\",\"input\":{\"tool_name\":\"Bash\"}}\n")
            .await
            .expect("send invalid token");
        let result = timeout(Duration::from_millis(100), broker.recv()).await;
        assert!(
            result.is_err(),
            "unauthenticated requests must not be queued"
        );
    }

    #[tokio::test]
    async fn provider_disconnect_is_reported_before_any_decision() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        broker
            .permission_tool_enabled
            .store(true, Ordering::Relaxed);
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        let mut wire_request = serde_json::to_vec(&json!({
            "token":broker.token,
            "tool":"permission_prompt",
            "input":{"tool_name":"Bash","tool_input":{"command":"printf harmless"}}
        }))
        .expect("serialize request");
        wire_request.push(b'\n');
        client.write_all(&wire_request).await.expect("send request");
        let prompt = timeout(Duration::from_secs(2), broker.recv())
            .await
            .expect("request arrives")
            .expect("prompt is queued");
        drop(client);
        timeout(Duration::from_secs(2), prompt.disconnected)
            .await
            .expect("disconnect is observed")
            .expect("disconnect signal");
    }

    #[tokio::test]
    async fn cancelled_pending_prompt_returns_a_deliverable_denial() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        broker
            .permission_tool_enabled
            .store(true, Ordering::Relaxed);
        let mut client = TcpStream::connect(broker.address).await.expect("connect");
        let mut wire_request = serde_json::to_vec(&json!({
            "token":broker.token,
            "tool":"permission_prompt",
            "input":{"tool_name":"Bash","tool_input":{"command":"printf harmless"}}
        }))
        .expect("serialize request");
        wire_request.push(b'\n');
        client.write_all(&wire_request).await.expect("send request");
        let prompt = timeout(Duration::from_secs(2), broker.recv())
            .await
            .expect("request arrives")
            .expect("prompt is queued");
        drop(prompt);

        let mut client = BufReader::new(client);
        let response = read_bounded_line(&mut client, 4096)
            .await
            .expect("read fail-closed response")
            .expect("response line");
        let response: Value = serde_json::from_slice(&response).expect("valid JSON");
        assert_eq!(response["result"]["behavior"], "deny");
        client
            .get_mut()
            .write_all(b"{\"delivered\":true}\n")
            .await
            .expect("acknowledge denial delivery");
        client
            .get_mut()
            .flush()
            .await
            .expect("flush denial acknowledgement");
    }

    #[tokio::test]
    async fn cli_arguments_select_the_exact_permission_tool_without_exposing_the_token() {
        let mut broker = ClaudeApprovalBroker::start().await.expect("broker binds");
        let args = broker
            .args("/opt/io-workbench", true)
            .expect("private MCP config is created");
        assert!(!args.join(" ").contains(&broker.token));
        assert!(args.windows(2).any(|pair| pair
            == [
                "--permission-prompt-tool",
                "mcp__workbench__permission_prompt"
            ]));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--disallowedTools", "AskUserQuestion"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--allowedTools", "mcp__workbench__ask_user_question"]),
            "asking the user a question must not need its own permission approval"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--append-system-prompt", CLAUDE_QUESTION_SYSTEM_PROMPT])
        );
        let config_index = args
            .iter()
            .position(|arg| arg == "--mcp-config")
            .expect("MCP config flag");
        let config_path = PathBuf::from(&args[config_index + 1]);
        let config_bytes = fs::read(&config_path).expect("MCP config file is readable");
        let config: Value = serde_json::from_slice(&config_bytes).expect("valid MCP config");
        assert_eq!(
            config
                .pointer("/mcpServers/workbench/command")
                .and_then(Value::as_str),
            Some("/opt/io-workbench")
        );
        assert_eq!(
            config.pointer("/mcpServers/workbench/alwaysLoad"),
            Some(&json!(true)),
            "a deferred question tool gets called without its input schema"
        );
        assert_eq!(
            config.pointer("/mcpServers/workbench/args"),
            Some(&json!(["claude-approval-mcp"]))
        );
        assert_eq!(
            config
                .pointer(&format!(
                    "/mcpServers/workbench/env/{PERMISSION_TOOL_ENABLED_ENV}"
                ))
                .and_then(Value::as_str),
            Some("true")
        );
        assert_eq!(
            config
                .pointer(&format!("/mcpServers/workbench/env/{APPROVAL_PORT_ENV}"))
                .and_then(Value::as_str),
            Some(broker.address.port().to_string().as_str())
        );
        assert_eq!(
            config
                .pointer(&format!("/mcpServers/workbench/env/{APPROVAL_TOKEN_ENV}"))
                .and_then(Value::as_str),
            Some(broker.token.as_str())
        );
        assert_eq!(
            config
                .pointer(&format!(
                    "/mcpServers/workbench/env/{APPROVAL_CONFIG_PATH_ENV}"
                ))
                .and_then(Value::as_str),
            Some(config_path.to_string_lossy().as_ref())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&config_path)
                    .expect("config metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        drop(broker);
        assert!(!config_path.exists(), "broker shutdown removes its config");
    }

    #[test]
    fn config_cleanup_rejects_paths_outside_the_private_temp_namespace() {
        let unrelated_path = env::temp_dir().join("not-an-iowb-claude-config.json");
        assert!(remove_private_config_file(&unrelated_path).is_err());
    }

    #[test]
    fn config_cleanup_removes_only_a_regular_workbench_temp_file() {
        let (config_path, file) = create_private_config_file().expect("create config file");
        drop(file);
        assert!(config_path.exists());
        remove_private_config_file(&config_path).expect("remove validated config file");
        assert!(!config_path.exists());
    }
}
