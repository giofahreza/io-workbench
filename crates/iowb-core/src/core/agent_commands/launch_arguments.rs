#[cfg(test)]
fn default_agent_args_with(
    provider: Provider,
    prompt: &str,
    mode: Option<&str>,
    effort: Option<&str>,
    thinking: Option<bool>,
    model: Option<&str>,
) -> Vec<String> {
    let runtime = if model.is_some_and(looks_like_proxy_model) {
        ChatRuntime::IoGateway
    } else {
        ChatRuntime::NativeCli
    };
    default_agent_args_with_resume(
        provider, prompt, mode, effort, thinking, None, model, None, runtime,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn default_agent_args_with_resume(
    provider: Provider,
    prompt: &str,
    mode: Option<&str>,
    effort: Option<&str>,
    thinking: Option<bool>,
    fast: Option<bool>,
    model: Option<&str>,
    resume_session_id: Option<&str>,
    runtime: ChatRuntime,
) -> Vec<String> {
    default_agent_args_with_resume_mode(
        provider,
        prompt,
        mode,
        effort,
        thinking,
        fast,
        model,
        resume_session_id,
        runtime,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn default_agent_args_with_resume_mode(
    provider: Provider,
    prompt: &str,
    mode: Option<&str>,
    effort: Option<&str>,
    thinking: Option<bool>,
    fast: Option<bool>,
    model: Option<&str>,
    resume_session_id: Option<&str>,
    runtime: ChatRuntime,
    claude_stream_input: bool,
) -> Vec<String> {
    let mut args: Vec<String> = match provider {
        Provider::Claude => {
            // Use NDJSON streaming so the chat UI receives partial output the
            // way it does for Codex. Claude requires `--print` for
            // `--output-format stream-json`, and partial assistant deltas only
            // show up when `--include-partial-messages` is enabled.
            let mut args = vec![
                "--print".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
                "--include-partial-messages".to_string(),
            ];
            if claude_stream_input {
                args.extend([
                    "--input-format".to_string(),
                    "stream-json".to_string(),
                    "--replay-user-messages".to_string(),
                ]);
            }
            if runtime == ChatRuntime::IoGateway {
                args.push("--setting-sources".to_string());
                args.push("user,project,local".to_string());
            }
            args
        }
        // Codex exec options must precede the `resume` subcommand. The prompt
        // and resume arguments are appended after all shared options below.
        Provider::Codex => vec!["exec".to_string(), "--json".to_string()],
        Provider::Gemini => {
            let mut args = vec![
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--prompt".to_string(),
                prompt.to_string(),
            ];
            if let Some(session_id) = resume_session_id {
                args.extend(["--resume".to_string(), session_id.to_string()]);
            }
            args
        }
    };
    // Always relax Codex's directory / git repo enforcement so it can run in
    // arbitrary project directories, which is the common case for an embedded
    // workspace UI. Native runs inherit the CLI provider configuration; IO
    // Gateway runs receive an isolated provider definition below.
    if matches!(provider, Provider::Codex) {
        args.push("--skip-git-repo-check".to_string());
        if runtime == ChatRuntime::IoGateway {
            push_codex_provider_override(&mut args, "iowb_gateway");
        }
    }
    // Per-mode flags (Claude supports --permission-mode; Codex exec uses
    // --sandbox / --dangerously-bypass-approvals-and-sandbox). Provider-specific.
    if let Some(mode) = mode {
        match normalize_agent_mode(mode).as_deref() {
            Some("bypass") => match provider {
                Provider::Claude => {
                    args.push("--permission-mode".to_string());
                    args.push("bypassPermissions".to_string());
                    args.push("--dangerously-skip-permissions".to_string());
                    args.push("--tools".to_string());
                    args.push("default".to_string());
                }
                Provider::Codex => {
                    args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                }
                Provider::Gemini => {
                    args.push("--yolo".to_string());
                }
            },
            Some("accept-edits") => match provider {
                Provider::Claude => {
                    args.push("--permission-mode".to_string());
                    args.push("acceptEdits".to_string());
                }
                Provider::Codex => {
                    args.push("--sandbox".to_string());
                    args.push("workspace-write".to_string());
                }
                Provider::Gemini => {}
            },
            Some("plan") => match provider {
                Provider::Claude => {
                    args.push("--permission-mode".to_string());
                    args.push("plan".to_string());
                }
                Provider::Codex => {
                    args.push("--sandbox".to_string());
                    args.push("read-only".to_string());
                }
                Provider::Gemini => {}
            },
            Some("read-only") => match provider {
                Provider::Claude => {
                    // Claude Code 2.1.x (the newest release that remains
                    // native-Termux compatible) does not accept `readonly`.
                    // Its long-supported plan mode still permits inspection
                    // while preventing edits, which is the closest safe
                    // cross-version meaning of io-workbench's read-only mode.
                    args.push("--permission-mode".to_string());
                    args.push("plan".to_string());
                }
                Provider::Codex => {
                    args.push("--sandbox".to_string());
                    args.push("read-only".to_string());
                }
                Provider::Gemini => {}
            },
            _ => {}
        }
    }
    // The user-selected model is independent from reasoning effort so the
    // dropdown value the user actually picked is what gets sent. Native Codex
    // can omit stale legacy model ids and inherit the model from its own config.
    let selected_model = model.map(str::trim).filter(|value| !value.is_empty());
    if let Some(trimmed) = selected_model
        && !args.iter().any(|a| a == "--model")
        && let Some(cli_model) = agent_cli_model_arg(provider, trimmed)
    {
        args.push("--model".to_string());
        args.push(cli_model);
    }
    if matches!(provider, Provider::Codex) {
        if let Some(reasoning_effort) =
            effective_codex_reasoning_effort(effort, thinking.unwrap_or(false))
        {
            push_codex_config_override(
                &mut args,
                "model_reasoning_effort",
                &format!("\"{reasoning_effort}\""),
            );
        }
        if let Some(fast) = fast {
            push_codex_config_override(&mut args, "features.fast_mode", "true");
            push_codex_config_override(
                &mut args,
                "service_tier",
                if fast { "\"fast\"" } else { "\"default\"" },
            );
        }
    } else if let Some(effort) = effort
        && matches!(provider, Provider::Claude)
    {
        args.push("--effort".to_string());
        args.push(effort.to_string());
    }
    if thinking.unwrap_or(false) && matches!(provider, Provider::Gemini) {
        args.push("--thinking".to_string());
    }
    if matches!(provider, Provider::Codex) {
        if let Some(session_id) = resume_session_id {
            args.extend(["resume".to_string(), session_id.to_string()]);
        }
        args.push(prompt.to_string());
    } else if matches!(provider, Provider::Claude) {
        if let Some(session_id) = resume_session_id {
            args.extend(["--resume".to_string(), session_id.to_string()]);
        }
        if !claude_stream_input {
            args.push(prompt.to_string());
        }
    }
    args
}

fn effective_codex_reasoning_effort(effort: Option<&str>, _thinking: bool) -> Option<&str> {
    // Codex already reasons at the selected effort. The shared Thinking toggle
    // must not silently replace that choice or the user's configured default.
    effort.and_then(|value| match value {
        "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra" => Some(value),
        _ => None,
    })
}

/// Returns true when a model id belongs to the IO gateway namespace.
fn looks_like_proxy_model(model: &str) -> bool {
    is_gateway_model_id(model)
}

fn agent_cli_model_arg(provider: Provider, model: &str) -> Option<String> {
    if provider == Provider::Codex {
        normalize_codex_cli_model(model).map(str::to_string)
    } else {
        Some(model.to_string())
    }
}

fn normalize_codex_cli_model(model: &str) -> Option<&str> {
    let trimmed = model.trim();
    if is_local_codex_cli_model(trimmed) || looks_like_proxy_model(trimmed) {
        Some(trimmed)
    } else {
        None
    }
}

fn is_local_codex_cli_model(model: &str) -> bool {
    let trimmed = model.trim();
    !trimmed.is_empty()
        && !trimmed.contains(':')
        && gateway_model_namespace(trimmed).is_none()
        && !trimmed.eq_ignore_ascii_case("gpt-5-codex")
}

pub(crate) fn normalize_agent_mode(mode: &str) -> Option<&'static str> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "bypass" | "bypass-permissions" | "bypasspermissions" | "danger" | "no-approvals"
        | "no_approvals" => Some("bypass"),
        "accept-edits" | "acceptedits" | "accept" => Some("accept-edits"),
        "plan" | "plan-only" => Some("plan"),
        "read-only" | "readonly" | "read" => Some("read-only"),
        "default" | "" => Some("default"),
        _ => None,
    }
}

fn apply_claude_cli_io_gateway_env(command: &mut Command, config: &DirectAiRuntimeConfig) {
    command
        .env("ANTHROPIC_BASE_URL", config.base_url.trim_end_matches('/'))
        .env("ANTHROPIC_API_KEY", &config.api_key)
        .env("ANTHROPIC_AUTH_TOKEN", &config.api_key)
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN");
}

fn apply_codex_cli_io_gateway_args(args: &mut Vec<String>, base_url: &str) {
    push_codex_config_override(args, "model_provider", "iowb_gateway");
    push_codex_config_override(args, "model_providers.iowb_gateway.name", "\"IO Gateway\"");
    push_codex_config_override(
        args,
        "model_providers.iowb_gateway.base_url",
        &format!("{:?}", base_url.trim_end_matches('/')),
    );
    push_codex_config_override(
        args,
        "model_providers.iowb_gateway.env_key",
        &format!("\"{IO_WORKBENCH_GATEWAY_KEY_ENV}\""),
    );
    push_codex_config_override(
        args,
        "model_providers.iowb_gateway.wire_api",
        "\"responses\"",
    );
}

fn codex_app_server_launch_options(
    runtime: ChatRuntime,
    config: Option<&DirectAiRuntimeConfig>,
    native_codex_profile: Option<&str>,
) -> Result<Option<CodexAppServerLaunchOptions>> {
    let mut args = vec!["app-server".to_string()];
    let profile_defaults = apply_codex_profile_args(&mut args, runtime, native_codex_profile)?;
    let mut launch_env = Vec::new();
    if runtime == ChatRuntime::IoGateway {
        let config = config.ok_or_else(|| {
            CoreError::InvalidInput(
                "IO Gateway is not configured for Codex app-server use".to_string(),
            )
        })?;
        apply_codex_cli_io_gateway_args(&mut args, &config.base_url);
        launch_env.push((
            IO_WORKBENCH_GATEWAY_KEY_ENV.to_string(),
            config.api_key.clone(),
        ));
    }
    args.push("--stdio".to_string());
    let transport = if runtime == ChatRuntime::NativeCli {
        env::var_os("IO_WORKBENCH_CODEX_APP_SERVER_SOCKET")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .map(CodexAppServerTransport::UnixSocket)
            .unwrap_or(CodexAppServerTransport::NativeDaemon)
    } else {
        CodexAppServerTransport::Stdio
    };
    Ok(Some(CodexAppServerLaunchOptions {
        args,
        profile_defaults,
        env: launch_env,
        transport,
        codex_home: None,
    }))
}

fn codex_app_server_live_turn_launch_options(
    runtime: ChatRuntime,
    config: Option<&DirectAiRuntimeConfig>,
    native_codex_profile: Option<&str>,
) -> Result<Option<CodexAppServerLaunchOptions>> {
    let mut options = codex_app_server_launch_options(runtime, config, native_codex_profile)?;
    if let Some(options) = options.as_mut() {
        let native_socket = env::var_os("IO_WORKBENCH_CODEX_APP_SERVER_SOCKET")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        options.transport = codex_app_server_live_turn_transport(runtime, native_socket);
    }
    Ok(options)
}

fn codex_app_server_live_turn_transport(
    runtime: ChatRuntime,
    native_socket: Option<PathBuf>,
) -> CodexAppServerTransport {
    if runtime == ChatRuntime::NativeCli {
        native_socket
            .map(CodexAppServerTransport::UnixSocket)
            // The managed daemon retains its thread-store writer after an
            // unsubscribe. A turn-scoped stdio process releases that writer
            // when the confirmed terminal turn closes, so the real CLI can
            // immediately resume the same native thread.
            .unwrap_or(CodexAppServerTransport::Stdio)
    } else {
        CodexAppServerTransport::Stdio
    }
}

fn codex_app_server_live_enabled(context: &AgentStartContext) -> bool {
    codex_app_server_live_enabled_for(
        context.provider,
        context.runtime,
        env_bool(
            CODEX_APP_SERVER_LIVE_ENV,
            context.runtime == ChatRuntime::NativeCli,
        ),
        env_bool(CODEX_APP_SERVER_LIVE_IO_GATEWAY_ENV, false),
        codex_app_server_live_cli_override_configured(),
    )
}

fn codex_app_server_live_enabled_for(
    provider: Provider,
    runtime: ChatRuntime,
    live_enabled: bool,
    io_gateway_enabled: bool,
    cli_override_configured: bool,
) -> bool {
    if provider != Provider::Codex || !live_enabled {
        return false;
    }
    if cli_override_configured {
        return false;
    }
    match runtime {
        ChatRuntime::NativeCli => true,
        ChatRuntime::IoGateway => io_gateway_enabled,
    }
}

fn codex_app_server_live_cli_override_configured() -> bool {
    [
        "IO_WORKBENCH_CODEX_ARGS_JSON",
        "IO_WORKBENCH_AGENT_ARGS_JSON",
    ]
    .into_iter()
    .any(env_var_nonempty)
        || env_bool("IO_WORKBENCH_CODEX_STDIN", false)
        || env_bool("IO_WORKBENCH_AGENT_STDIN", false)
}

fn env_var_nonempty(name: &str) -> bool {
    env::var(name)
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
}

fn codex_app_server_live_turn_params(context: &AgentStartContext) -> CodexAppServerLiveTurnParams {
    let selected_model = context
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|model| agent_cli_model_arg(Provider::Codex, model));
    let effort = effective_codex_reasoning_effort(
        context.effort.as_deref(),
        context.thinking.unwrap_or(false),
    )
    .map(str::to_string);
    let service_tier = context.fast.map(|fast| {
        if fast {
            "fast".to_string()
        } else {
            "default".to_string()
        }
    });
    let client_user_message_id = context
        .durable_run_id
        .as_deref()
        .and_then(|run_id| context.storage.get_durable_chat_run(run_id).ok().flatten())
        .and_then(|run| run.user_message_id);
    CodexAppServerLiveTurnParams {
        thread_id: context.native_resume_session_id.clone(),
        cwd: context.project_path.clone(),
        input: codex_app_server_prompt_input(&context.prompt, &context.project_path),
        client_user_message_id,
        model: selected_model,
        model_provider: None,
        effort,
        service_tier,
        approval_policy: (context.runtime != ChatRuntime::NativeCli)
            .then(|| serde_json::json!("never")),
        sandbox_policy: codex_app_server_sandbox_policy(
            context.mode.as_deref(),
            &context.project_path,
        ),
        plan_mode: context.mode.as_deref().and_then(normalize_agent_mode) == Some("plan"),
        collaboration_mode: None,
        durable_submission: context.durable_run_id.is_some(),
        recovery: context
            .durable_run_id
            .as_deref()
            .and_then(|id| context.storage.get_durable_chat_run(id).ok().flatten())
            .filter(|run| run.status == "recovering")
            .map(|run| {
                let submission = context.storage.codex_run_submission(&run.id).ok().flatten();
                CodexTurnRecovery {
                    submission_started: submission.is_some(),
                    turn_id: submission.and_then(|(_, turn_id)| turn_id),
                }
            }),
    }
}

fn codex_app_server_sandbox_policy(mode: Option<&str>, project_path: &Path) -> Option<Value> {
    match mode.and_then(normalize_agent_mode) {
        Some("bypass") => Some(serde_json::json!({ "type": "dangerFullAccess" })),
        Some("accept-edits") => Some(serde_json::json!({
            "type": "workspaceWrite",
            "writableRoots": [project_path.display().to_string()],
            "networkAccess": false,
        })),
        Some("plan") | Some("read-only") => Some(serde_json::json!({
            "type": "readOnly",
            "networkAccess": false,
        })),
        _ => None,
    }
}

fn codex_app_server_prompt_input(prompt: &str, project_path: &Path) -> Vec<Value> {
    let mut text_lines = Vec::new();
    let mut image_paths = Vec::new();
    for line in prompt.lines() {
        if let Some(marker_path) = parse_attached_image_marker(line)
            && let Some(path) = resolve_prompt_local_image_path(marker_path, project_path)
        {
            image_paths.push(path);
            continue;
        }
        text_lines.push(line);
    }
    let mut input = Vec::new();
    let text = text_lines.join("\n").trim().to_string();
    if !text.is_empty() {
        input.push(serde_json::json!({ "type": "text", "text": text }));
    }
    for path in image_paths {
        input.push(serde_json::json!({
            "type": "localImage",
            "path": path.display().to_string(),
        }));
    }
    if input.is_empty() {
        input.push(serde_json::json!({ "type": "text", "text": prompt.trim() }));
    }
    input
}

fn parse_attached_image_marker(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("Attached image file: `")?;
    let (path, _) = rest.split_once('`')?;
    let path = path.trim();
    (!path.is_empty()).then_some(path)
}

fn resolve_prompt_local_image_path(path: &str, project_path: &Path) -> Option<PathBuf> {
    let candidate = PathBuf::from(path);
    let candidate = if candidate.is_absolute() {
        candidate
    } else {
        project_path.join(candidate)
    };
    let project = std::fs::canonicalize(project_path).ok()?;
    let candidate = std::fs::canonicalize(candidate).ok()?;
    if candidate.is_file() && candidate.starts_with(project) {
        Some(candidate)
    } else {
        None
    }
}

/// Keep `-c key=value` overrides before the `resume` positional so Codex
/// applies the ephemeral provider configuration to resumed turns.
fn push_codex_provider_override(args: &mut Vec<String>, provider: &str) {
    push_codex_config_override(args, "model_provider", provider);
}

fn push_codex_config_override(args: &mut Vec<String>, key: &str, value: &str) {
    let needle = format!("{key}=");
    if let Some(index) = args
        .windows(2)
        .position(|pair| pair[0] == "-c" && pair[1].starts_with(&needle))
    {
        args[index + 1] = format!("{key}={value}");
    } else {
        let insert_at = args
            .iter()
            .position(|arg| arg == "resume")
            .unwrap_or(args.len());
        args.splice(
            insert_at..insert_at,
            ["-c".to_string(), format!("{key}={value}")],
        );
    }
}

#[cfg(test)]
mod sandbox_policy_tests {
    use super::{codex_app_server_live_turn_transport, codex_app_server_sandbox_policy};
    use crate::{ChatRuntime, CodexAppServerTransport};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn codex_modes_map_to_the_requested_sandbox_policy() {
        let project = Path::new("/workspace/project");
        assert_eq!(
            codex_app_server_sandbox_policy(Some("bypass"), project),
            Some(json!({ "type": "dangerFullAccess" })),
        );
        assert_eq!(
            codex_app_server_sandbox_policy(Some("plan"), project),
            Some(json!({ "type": "readOnly", "networkAccess": false })),
        );
        assert_eq!(
            codex_app_server_sandbox_policy(Some("accept-edits"), project),
            Some(json!({
                "type": "workspaceWrite",
                "writableRoots": ["/workspace/project"],
                "networkAccess": false,
            })),
        );
    }

    #[test]
    fn ac_026_native_live_turn_uses_stdio_transport_to_release_thread_writer() {
        assert_eq!(
            codex_app_server_live_turn_transport(ChatRuntime::NativeCli, None),
            CodexAppServerTransport::Stdio,
        );
        assert_eq!(
            codex_app_server_live_turn_transport(
                ChatRuntime::NativeCli,
                Some(Path::new("/tmp/iowb-test.sock").to_path_buf()),
            ),
            CodexAppServerTransport::UnixSocket(Path::new("/tmp/iowb-test.sock").to_path_buf()),
        );
        assert_eq!(
            codex_app_server_live_turn_transport(ChatRuntime::IoGateway, None),
            CodexAppServerTransport::Stdio,
        );
    }
}
