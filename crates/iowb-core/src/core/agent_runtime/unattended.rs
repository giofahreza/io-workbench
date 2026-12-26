/// One agent run with nobody at the keyboard and no saved chat session.
#[derive(Debug, Clone)]
pub struct UnattendedClaude {
    pub run_id: String,
    pub project_path: PathBuf,
    pub prompt: String,
    pub system_prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// `read_only`, `edit` or `full`.
    pub access: String,
    pub allowed_tools: Vec<String>,
    pub time_limit: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnattendedOutcome {
    Finished {
        text: String,
        blocked_tools: Vec<String>,
        cost_usd: Option<f64>,
    },
    Failed(String),
    TimedOut,
    Cancelled,
}

const UNATTENDED_READ_ONLY_TOOLS: &str = "Read,Grep,Glob,Skill";
const UNATTENDED_MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

fn unattended_claude_args(run: &UnattendedClaude) -> Vec<String> {
    let mut args: Vec<String> = [
        "--print",
        "--no-session-persistence",
        "--output-format",
        "json",
        "--disallowedTools",
        "AskUserQuestion",
        "--append-system-prompt",
        &run.system_prompt,
    ]
    .map(str::to_string)
    .to_vec();
    if let Some(model) = &run.model {
        args.extend(["--model".to_string(), model.clone()]);
    }
    if let Some(effort) = &run.effort {
        args.extend(["--effort".to_string(), effort.clone()]);
    }
    if run.access == "full" {
        args.extend(
            [
                "--permission-mode",
                "bypassPermissions",
                "--dangerously-skip-permissions",
            ]
            .map(str::to_string),
        );
        return args;
    }
    let mode = if run.access == "edit" {
        "acceptEdits"
    } else {
        "dontAsk"
    };
    let mut tools = UNATTENDED_READ_ONLY_TOOLS.to_string();
    for tool in &run.allowed_tools {
        tools.push(',');
        tools.push_str(tool);
    }
    args.extend([
        "--permission-mode".to_string(),
        mode.to_string(),
        "--allowedTools".to_string(),
        tools,
    ]);
    args
}

/// Reads Claude's JSON result. Some configurations print every event as an
/// array, whose last `result` entry is the one that matters.
fn parse_unattended_result(stdout: &[u8], stderr: &[u8], success: bool) -> UnattendedOutcome {
    let parsed = serde_json::from_slice::<Value>(stdout).ok();
    let result = match &parsed {
        Some(Value::Array(events)) => events.iter().rev().find(|event| event["type"] == "result"),
        Some(value) if value["type"] == "result" => Some(value),
        _ => None,
    };
    let Some(result) = result else {
        let detail = [stderr, stdout]
            .into_iter()
            .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
            .find(|text| !text.is_empty())
            .unwrap_or_else(|| "Claude stopped without a result.".to_string());
        return UnattendedOutcome::Failed(detail);
    };
    let text = result["result"].as_str().unwrap_or_default().to_string();
    if !success || result["is_error"].as_bool().unwrap_or(false) {
        let errors = result["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        return UnattendedOutcome::Failed(
            [text, errors, String::from_utf8_lossy(stderr).trim().to_string()]
                .into_iter()
                .find(|text| !text.trim().is_empty())
                .unwrap_or_else(|| {
                    format!(
                        "Claude reported {}.",
                        result["subtype"].as_str().unwrap_or("an error")
                    )
                }),
        );
    }
    let mut blocked_tools = Vec::new();
    for denial in result["permission_denials"].as_array().into_iter().flatten() {
        if let Some(name) = denial["tool_name"].as_str()
            && !blocked_tools.iter().any(|known| known == name)
        {
            blocked_tools.push(name.to_string());
        }
    }
    UnattendedOutcome::Finished {
        text,
        blocked_tools,
        cost_usd: result["total_cost_usd"].as_f64(),
    }
}

type CapturedOutput = Arc<std::sync::Mutex<Vec<u8>>>;

fn capture_unattended_output(
    mut pipe: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) -> (CapturedOutput, tokio::task::JoinHandle<()>) {
    let captured = CapturedOutput::default();
    let target = Arc::clone(&captured);
    let task = tokio::spawn(async move {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(read) = pipe.read(&mut chunk).await {
            if read == 0 {
                break;
            }
            // Keep draining past the cap so the child never blocks on a full pipe.
            if let Ok(mut target) = target.lock()
                && target.len() + read <= UNATTENDED_MAX_CAPTURE_BYTES
            {
                target.extend_from_slice(&chunk[..read]);
            }
        }
    });
    (captured, task)
}

/// Runs Claude until it finishes, reaches its time limit, or `cancel` fires.
pub async fn run_unattended_claude(
    run: UnattendedClaude,
    database_path: &Path,
    mut cancel: tokio::sync::watch::Receiver<bool>,
) -> UnattendedOutcome {
    let mut command = Command::new(provider_executable(Provider::Claude));
    command
        .args(unattended_claude_args(&run))
        .current_dir(&run.project_path)
        .env("PATH", augmented_user_path())
        .env_remove("IO_WORKBENCH_TOKEN")
        .env(DURABLE_AGENT_RUN_ENV, &run.run_id)
        .env(DURABLE_AGENT_SCOPE_ENV, durable_agent_run_scope(database_path))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some((owner_pid, owner_start)) = current_process_identity() {
        command
            .env(DURABLE_AGENT_OWNER_PID_ENV, owner_pid.to_string())
            .env(DURABLE_AGENT_OWNER_START_ENV, owner_start.to_string());
    }
    isolate_agent_process(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return UnattendedOutcome::Failed(format!("Claude could not be started: {error}"));
        }
    };
    let (stdout, stdout_task) =
        capture_unattended_output(child.stdout.take().expect("stdout is piped"));
    let (stderr, stderr_task) =
        capture_unattended_output(child.stderr.take().expect("stderr is piped"));
    // The prompt goes through stdin so text starting with a dash is not a flag.
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let prompt = run.prompt.clone();
    tokio::spawn(async move {
        let _ = stdin.write_all(prompt.as_bytes()).await;
    });

    let stopped = tokio::select! {
        status = child.wait() => Ok(status),
        _ = tokio::time::sleep(run.time_limit) => Err(UnattendedOutcome::TimedOut),
        _ = async {
            // A dropped sender means nobody can cancel, not that it was cancelled.
            if cancel.wait_for(|cancelled| *cancelled).await.is_err() {
                std::future::pending::<()>().await;
            }
        } => Err(UnattendedOutcome::Cancelled),
    };
    let status = match stopped {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            return UnattendedOutcome::Failed(format!("Claude could not be monitored: {error}"));
        }
        Err(outcome) => {
            terminate_agent_process_tree(&mut child, &run.run_id).await;
            kill_unattended_descendants(&run.run_id, database_path);
            return outcome;
        }
    };
    // A process Claude left behind can hold these pipes open after it exits.
    for task in [stdout_task, stderr_task] {
        let abort = task.abort_handle();
        if tokio::time::timeout(Duration::from_secs(2), task).await.is_err() {
            abort.abort();
        }
    }
    let take = |captured: &CapturedOutput| {
        captured
            .lock()
            .map(|mut bytes| std::mem::take(&mut *bytes))
            .unwrap_or_default()
    };
    parse_unattended_result(&take(&stdout), &take(&stderr), status.success())
}

/// Tools may start their own process group, which a group kill cannot reach.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn kill_unattended_descendants(run_id: &str, database_path: &Path) {
    let scope = durable_agent_run_scope(database_path);
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(process_id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        let Ok(environment) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        if process_environment_value(&environment, DURABLE_AGENT_RUN_ENV) == Some(run_id.as_bytes())
            && process_environment_value(&environment, DURABLE_AGENT_SCOPE_ENV)
                == Some(scope.as_bytes())
        {
            unsafe { libc::kill(process_id, libc::SIGKILL) };
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn kill_unattended_descendants(_run_id: &str, _database_path: &Path) {}
