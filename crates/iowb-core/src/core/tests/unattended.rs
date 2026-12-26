fn unattended_run(access: &str, project: &Path) -> UnattendedClaude {
    UnattendedClaude {
        run_id: new_id("run"),
        project_path: project.to_path_buf(),
        prompt: "--help me".into(),
        system_prompt: "status".into(),
        model: Some("sonnet".into()),
        effort: Some("low".into()),
        access: access.into(),
        allowed_tools: vec!["mcp__jira__search".into()],
        time_limit: Duration::from_secs(20),
    }
}

#[test]
fn unattended_access_levels_map_to_claude_permissions() {
    let args = |access: &str| unattended_claude_args(&unattended_run(access, Path::new("/")));
    let after = |args: &[String], flag: &str| {
        let index = args.iter().position(|arg| arg == flag)?;
        args.get(index + 1).cloned()
    };
    for access in ["read_only", "edit", "full"] {
        let args = args(access);
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert_eq!(after(&args, "--disallowedTools").as_deref(), Some("AskUserQuestion"));
        assert_eq!(after(&args, "--model").as_deref(), Some("sonnet"));
        assert_eq!(after(&args, "--effort").as_deref(), Some("low"));
        assert!(!args.contains(&"--help me".to_string()));
    }
    assert_eq!(after(&args("read_only"), "--permission-mode").as_deref(), Some("dontAsk"));
    assert_eq!(
        after(&args("read_only"), "--allowedTools").as_deref(),
        Some("Read,Grep,Glob,Skill,mcp__jira__search")
    );
    assert_eq!(after(&args("edit"), "--permission-mode").as_deref(), Some("acceptEdits"));
    assert!(args("full").contains(&"--dangerously-skip-permissions".to_string()));
    // Anything unrecognized must stay on the safest level.
    assert_eq!(after(&args("typo"), "--permission-mode").as_deref(), Some("dontAsk"));
}

#[test]
fn unattended_results_report_blocked_tools_and_errors() {
    let result = serde_json::json!({"type": "result", "is_error": false, "result": "done",
        "total_cost_usd": 0.25, "permission_denials": [
            {"tool_name": "Bash"}, {"tool_name": "mcp__a__b"}, {"tool_name": "Bash"}]});
    let expected = UnattendedOutcome::Finished {
        text: "done".into(),
        blocked_tools: vec!["Bash".into(), "mcp__a__b".into()],
        cost_usd: Some(0.25),
    };
    let array = serde_json::json!([{"type": "system"}, result]);
    for value in [&result, &array] {
        assert_eq!(
            parse_unattended_result(value.to_string().as_bytes(), b"", true),
            expected
        );
    }
    let failed = |stdout: &str, stderr: &str, success| match parse_unattended_result(
        stdout.as_bytes(),
        stderr.as_bytes(),
        success,
    ) {
        UnattendedOutcome::Failed(message) => message,
        other => panic!("expected a failure, got {other:?}"),
    };
    let error = r#"{"type":"result","is_error":true,"result":"Not logged in"}"#;
    assert_eq!(failed(error, "warning", false), "Not logged in");
    assert_eq!(failed("", "unknown option", false), "unknown option");
    assert_eq!(failed("", "", true), "Claude stopped without a result.");
}

#[cfg(target_os = "linux")]
#[test]
fn unattended_runs_use_stdin_and_stop_every_process() {
    use std::os::unix::fs::PermissionsExt;
    let _environment = ENVIRONMENT_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let root = std::env::temp_dir().join(new_id("iowb-unattended"));
    std::fs::create_dir_all(&root).unwrap();
    let cli = root.join("claude-test");
    std::fs::write(
        &cli,
        r#"#!/bin/sh
prompt=$(cat)
if [ "$prompt" = hang ]; then
  setsid sleep 300 & echo $! > escaped.pid
  sleep 300
fi
sleep 300 >/dev/null 2>&1 &
kill $!
printf '{"type":"result","is_error":false,"result":"%s in %s"}' "$prompt" "$(basename "$PWD")"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: the shared lock keeps other command tests from reading this.
    unsafe { std::env::set_var("IO_WORKBENCH_CLAUDE_COMMAND", &cli) };
    let database = root.join("test.db");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let run = unattended_run("read_only", &root);
        assert_eq!(
            run_unattended_claude(run.clone(), &database, cancelled.clone()).await,
            UnattendedOutcome::Finished {
                text: format!("--help me in {}", root.file_name().unwrap().display()),
                blocked_tools: Vec::new(),
                cost_usd: None,
            }
        );

        let hang = UnattendedClaude {
            prompt: "hang".into(),
            time_limit: Duration::from_millis(600),
            ..run.clone()
        };
        assert_eq!(
            run_unattended_claude(hang.clone(), &database, cancelled.clone()).await,
            UnattendedOutcome::TimedOut
        );
        let escaped = std::fs::read_to_string(root.join("escaped.pid")).unwrap();
        let state = || {
            std::fs::read_to_string(format!("/proc/{}/stat", escaped.trim()))
                .ok()
                .and_then(|stat| stat.rsplit_once(')').map(|(_, rest)| rest.trim().to_string()))
        };
        // The kernel needs a moment to tear down a killed process.
        for _ in 0..100 {
            if state().is_none_or(|state| state.starts_with('Z')) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            state().is_none_or(|state| state.starts_with('Z')),
            "escaped process survived"
        );

        let long = UnattendedClaude { time_limit: Duration::from_secs(60), ..hang };
        let task = tokio::spawn({
            let database = database.clone();
            async move { run_unattended_claude(long, &database, cancelled).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.send(true).unwrap();
        assert_eq!(task.await.unwrap(), UnattendedOutcome::Cancelled);

        let missing = UnattendedClaude { project_path: root.join("missing"), ..run };
        let (_keep, cancelled) = tokio::sync::watch::channel(false);
        assert!(matches!(
            run_unattended_claude(missing, &database, cancelled).await,
            UnattendedOutcome::Failed(_)
        ));
    });
    unsafe { std::env::remove_var("IO_WORKBENCH_CLAUDE_COMMAND") };
    std::fs::remove_dir_all(root).unwrap();
}
