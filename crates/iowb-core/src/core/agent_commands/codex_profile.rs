/// App-server has no --profile option. Share the non-secret model defaults
/// with exec using explicit overrides, below the choices made in chat.
fn apply_codex_profile_args(
    args: &mut Vec<String>,
    runtime: ChatRuntime,
    native_cli_profile: Option<&str>,
) -> Result<Vec<(String, String)>> {
    let home = dirs::home_dir();
    let codex_home = env::var_os("CODEX_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".codex")));
    let Some(codex_home) = codex_home else {
        return Ok(Vec::new());
    };
    let process_profile = env::var("IO_WORKBENCH_CODEX_PROFILE").ok();
    let selected = selected_codex_profile(runtime, native_cli_profile, process_profile.as_deref());
    let overrides =
        codex_profile_overrides(&codex_home, home.as_deref(), selected.as_deref(), runtime)?;
    insert_codex_profile_args(args, overrides.clone());
    Ok(overrides)
}

fn selected_codex_profile(
    runtime: ChatRuntime,
    native_cli_profile: Option<&str>,
    process_profile: Option<&str>,
) -> Option<String> {
    match runtime {
        ChatRuntime::NativeCli => native_cli_profile
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string),
        ChatRuntime::IoGateway => process_profile.map(str::to_string),
    }
}

pub(crate) fn stored_codex_profile_for_user(
    storage: &iowb_storage::Storage,
    user_id: Option<&str>,
) -> Result<Option<String>> {
    let Some(user_id) = user_id else {
        return Ok(None);
    };
    let key = format!("user:{user_id}:codex-settings");
    let settings = storage.get_setting(&key)?;
    let Some(profile) = settings.and_then(|settings| settings.get("nativeCliProfile").cloned())
    else {
        return Ok(None);
    };
    if profile.is_null() {
        return Ok(None);
    }
    let Some(name) = profile.as_str().map(str::trim).filter(|name| !name.is_empty()) else {
        return Err(CoreError::InvalidInput(
            "invalid saved Native CLI Codex profile".to_string(),
        ));
    };
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(CoreError::InvalidInput(
            "invalid saved Native CLI Codex profile".to_string(),
        ));
    }
    Ok(Some(name.to_string()))
}

fn codex_profile_overrides(
    codex_home: &Path,
    home: Option<&Path>,
    selected: Option<&str>,
    runtime: ChatRuntime,
) -> Result<Vec<(String, String)>> {
    let Some(name) = selected.or_else(|| {
        (runtime == ChatRuntime::IoGateway).then_some("default")
    }) else {
        return Ok(Vec::new());
    };
    let name = name.trim();
    if name.is_empty() {
        return Ok(Vec::new());
    }
    if !name
        .bytes()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_'))
    {
        return Err(CoreError::InvalidInput(
            "invalid Codex profile name".to_string(),
        ));
    }
    let path = codex_home.join(format!("{name}.config.toml"));
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error)
            if selected.is_none()
                && runtime == ChatRuntime::IoGateway
                && error.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(Vec::new());
        }
        Err(error) => {
            return Err(CoreError::InvalidInput(format!(
                "cannot read Codex profile {}: {error}",
                path.display()
            )));
        }
    };
    let table: toml::Table = toml::from_str(&content).map_err(|_| {
        CoreError::InvalidInput(format!("invalid TOML in Codex profile {}", path.display()))
    })?;
    let mut overrides = Vec::new();
    for key in [
        "model",
        "model_provider",
        "model_reasoning_effort",
        "model_reasoning_summary",
        "model_verbosity",
        "service_tier",
        "model_catalog_json",
        "model_context_window",
        "model_auto_compact_token_limit",
    ] {
        // Gateway authentication and routing belong to Workbench's gateway
        // configuration, even if this profile selects a different provider.
        if key == "model_provider" && runtime == ChatRuntime::IoGateway {
            continue;
        }
        let Some(value) = table.get(key) else {
            continue;
        };
        let mut value = value.clone();
        if key == "model_catalog_json"
            && let Some(raw_path) = value.as_str()
        {
            let catalog = if let Some(rest) = raw_path.strip_prefix("~/") {
                home.ok_or_else(|| {
                    CoreError::InvalidInput(
                        "cannot expand Codex catalog home directory".to_string(),
                    )
                })?
                .join(rest)
            } else {
                let candidate = PathBuf::from(raw_path);
                if candidate.is_absolute() {
                    candidate
                } else {
                    codex_home.join(candidate)
                }
            };
            value = toml::Value::String(catalog.display().to_string());
        }
        overrides.push((key.to_string(), value.to_string()));
    }
    Ok(overrides)
}

fn insert_codex_profile_args(args: &mut Vec<String>, overrides: Vec<(String, String)>) {
    let mut defaults = Vec::new();
    for (key, value) in overrides {
        if (key == "model" && args.iter().any(|arg| arg == "--model" || arg == "-m"))
            || args
                .windows(2)
                .any(|pair| pair[0] == "-c" && pair[1].starts_with(&format!("{key}=")))
        {
            continue;
        }
        defaults.extend(["-c".to_string(), format!("{key}={value}")]);
    }
    // Options must precede `resume` and its positional arguments.
    args.splice(1.min(args.len())..1.min(args.len()), defaults);
}

fn apply_codex_live_profile_defaults(
    params: &mut CodexAppServerLiveTurnParams,
    options: Option<&CodexAppServerLaunchOptions>,
) {
    let Some(options) = options else {
        return;
    };
    // Resuming restores saved thread settings that can supersede process
    // defaults. Forward the same defaults through the thread/turn API too.
    for (key, target) in [
        ("model", &mut params.model),
        ("model_provider", &mut params.model_provider),
        ("model_reasoning_effort", &mut params.effort),
        ("service_tier", &mut params.service_tier),
    ] {
        if target.is_some() {
            continue;
        }
        let Some((_, encoded)) = options
            .profile_defaults
            .iter()
            .rev()
            .find(|(candidate, _)| candidate == key)
        else {
            continue;
        };
        let parsed = toml::from_str::<toml::Table>(&format!("value={encoded}"));
        *target = match parsed {
            Ok(table) => table
                .get("value")
                .and_then(toml::Value::as_str)
                .map(str::to_string),
            // Codex accepts unquoted strings in -c overrides as a fallback.
            Err(_) => Some(encoded.to_string()),
        };
    }
}
