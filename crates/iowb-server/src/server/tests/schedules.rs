fn utc(text: &str) -> DateTime<Utc> {
    text.parse().expect("time")
}

/// A zone at UTC+1 that skips 02:00-03:00 on 28 March and repeats it on
/// 31 October, so clock changes are tested without a timezone database.
fn clock_change_zone(local: chrono::NaiveDateTime) -> Option<DateTime<Utc>> {
    let at = |text: &str| text.parse::<chrono::NaiveDateTime>().unwrap();
    let summer_start = at("2027-03-28T02:00:00");
    if local >= summer_start && local < at("2027-03-28T03:00:00") {
        return None;
    }
    let summer = local >= summer_start && local < at("2027-10-31T03:00:00");
    Some((local - chrono::Duration::hours(if summer { 2 } else { 1 })).and_utc())
}

#[test]
fn next_due_respects_days_and_clock_changes() {
    let time = |text: &str| chrono::NaiveTime::parse_from_str(text, "%H:%M").unwrap();
    let plain = |days, at: &str, after: &str| {
        let after = utc(after);
        next_due_with(days, time(at), after.naive_utc(), after, |local| {
            Some(local.and_utc())
        })
        .unwrap()
        .to_rfc3339()
    };
    // 2026-12-25 is a Friday.
    assert_eq!(plain(127, "08:00", "2026-12-25T07:59:00Z"), "2026-12-25T08:00:00+00:00");
    assert_eq!(plain(127, "08:00", "2026-12-25T08:00:00Z"), "2026-12-26T08:00:00+00:00");
    let weekdays = 0b001_1111;
    assert_eq!(plain(weekdays, "08:00", "2026-12-25T09:00:00Z"), "2026-12-28T08:00:00+00:00");
    let friday = 0b001_0000;
    assert_eq!(plain(friday, "08:00", "2026-12-25T09:00:00Z"), "2027-01-01T08:00:00+00:00");

    let zoned = |at: &str, local: &str, after: &str| {
        next_due_with(127, time(at), local.parse().unwrap(), utc(after), clock_change_zone)
            .unwrap()
            .to_rfc3339()
    };
    // 02:30 does not exist that day, so the run moves to 03:00 local.
    assert_eq!(
        zoned("02:30", "2027-03-28T00:00:00", "2027-03-27T23:00:00Z"),
        "2027-03-28T01:00:00+00:00"
    );
    // After the first 02:30 on the day it repeats, the next run is tomorrow.
    assert_eq!(
        zoned("02:30", "2027-10-31T02:30:00", "2027-10-31T00:30:00Z"),
        "2027-11-01T01:30:00+00:00"
    );
}

#[test]
fn schedule_reports_are_split_without_losing_text() {
    let parse = |text: &str| {
        let report = parse_schedule_report(text);
        (report.needs_you, report.summary, report.body)
    };
    assert_eq!(
        parse("STATUS: nothing\nSUMMARY: All quiet\n\n# Report\nbody"),
        (false, Some("All quiet".into()), "# Report\nbody".into())
    );
    assert_eq!(
        parse("Here it is.\n\n**STATUS:** needs_you\n\n**SUMMARY:** 2 tickets\nbody"),
        (true, Some("2 tickets".into()), "Here it is.\n\n\nbody".into())
    );
    assert_eq!(parse("`STATUS: nothing`\nbody"), (false, None, "body".into()));
    assert_eq!(parse("No header"), (true, None, "No header".into()));
    assert_eq!(parse("STATUS: maybe\nbody"), (true, None, "body".into()));
    assert_eq!(parse(""), (true, None, String::new()));
    // A status line deep inside a report belongs to the report.
    let late = format!("{}STATUS: nothing", "line\n".repeat(12));
    assert_eq!(parse(&late), (true, None, late.clone()));

    let long = limit_schedule_output("é".repeat(SCHEDULE_OUTPUT_MAX_BYTES));
    assert!(long.len() < SCHEDULE_OUTPUT_MAX_BYTES + 100);
    assert!(long.ends_with("over 64 KB.*"));
}

#[test]
fn problems_always_notify_and_quiet_results_only_when_asked() {
    let levels = |status: &str, needs_you| {
        ["always", "needed", "failure"]
            .map(|notify| schedule_notification_level(notify, status, needs_you))
    };
    assert_eq!(levels("ok", true), [Some("needs_you"), Some("needs_you"), None]);
    assert_eq!(levels("ok", false), [Some("info"), None, None]);
    for status in ["blocked", "failed", "timed_out", "interrupted"] {
        assert_eq!(levels(status, false), [Some("failed"); 3]);
    }
}

#[test]
fn only_specific_tools_can_be_allowed_with_one_tap() {
    for tool in ["mcp__atlassian__getJiraIssue", "WebFetch", "WebSearch"] {
        assert!(schedule_tool_can_be_allowed(tool), "{tool}");
    }
    for tool in ["Bash", "Edit", "Write", "mcp__", "mcp__a,Bash", "mcp__a(*)", "mcp__a b", "mcp__*"] {
        assert!(!schedule_tool_can_be_allowed(tool), "{tool}");
    }
}

#[test]
fn inbox_events_and_pushes_reach_only_the_owner() {
    let event = WsServerEvent::InboxChanged {
        owner_user_id: "owner".into(),
    };
    assert_eq!(
        serde_json::to_value(&event).unwrap(),
        serde_json::json!({"type": "inbox_changed"})
    );
    assert!(ws_event_visible_to_user(&event, &None, "owner"));
    assert!(!ws_event_visible_to_user(&event, &None, "other"));

    let mut notification = iowb_storage::InboxNotification {
        id: "n1".into(),
        user_id: "owner".into(),
        source: "schedule".into(),
        source_id: None,
        run_id: None,
        key: "k".into(),
        level: "needs_you".into(),
        title: "Morning brief".into(),
        summary: "2 need you".into(),
        body: "private report".into(),
        created_at: Utc::now(),
        read_at: None,
    };
    let loud = fcm_notification_message("token", &inbox_push(&notification, "server-1"));
    assert!(!loud.to_string().contains("private report"));
    let message = &loud["message"];
    assert_eq!(message["data"]["notificationId"], "n1");
    assert_eq!(message["data"]["serverId"], "server-1");
    let android = &message["android"]["notification"];
    assert_eq!(android["click_action"], FCM_ANDROID_OPEN_NOTIFICATION_ACTION);
    assert_eq!(android["channel_id"], "io_workbench_activity");
    notification.level = "info".into();
    let quiet = fcm_notification_message("token", &inbox_push(&notification, "server-1"));
    assert_eq!(
        quiet["message"]["android"]["notification"]["channel_id"],
        "io_workbench_quiet"
    );
    // Firebase accepts only string values in data.
    let data = quiet["message"]["data"].as_object().unwrap();
    assert!(data.values().all(Value::is_string));
}

struct ScheduleFixture {
    state: AppState,
    owner: AuthenticatedUser,
    other: AuthenticatedUser,
    root: PathBuf,
    project: PathBuf,
}

async fn schedule_fixture() -> ScheduleFixture {
    let root = std::env::temp_dir().join(new_id("iowb-server-schedules"));
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let state = AppState::initialize(AppConfig {
        host: "127.0.0.1".parse().unwrap(),
        port: 0,
        config_dir: root.join("config"),
        database_path: root.join("config/test.db"),
        workspace_root: root.clone(),
        auth_required: false,
        local_token: None,
        otp_secret: None,
        max_sessions: 10,
        max_scan_depth: 2,
        max_file_read_bytes: 1024 * 1024,
    })
    .await
    .unwrap();
    let user = |id: &str| {
        let stored = state.storage.create_user(id, id, "hash").unwrap();
        AuthenticatedUser(iowb_protocol::UserProfile {
            id: stored.id,
            username: stored.username,
            ..serde_json::from_value(serde_json::json!({
                "id": id, "username": id,
                "createdAt": Utc::now(), "updatedAt": Utc::now(),
                "created_at": Utc::now(), "updated_at": Utc::now()
            }))
            .unwrap()
        })
    };
    let (owner, other) = (user("owner"), user("other"));
    ScheduleFixture {
        state,
        owner,
        other,
        root,
        project,
    }
}

impl ScheduleFixture {
    fn input(&self, changes: Value) -> ScheduleInput {
        let mut input = serde_json::json!({
            "name": "Morning brief",
            "prompt": "ok",
            "projectPath": self.project.display().to_string(),
            "timeOfDay": "08:00",
        });
        for (key, value) in changes.as_object().unwrap() {
            input[key] = value.clone();
        }
        serde_json::from_value(input).unwrap()
    }

    async fn create(&self, changes: Value) -> std::result::Result<String, String> {
        create_schedule(
            State(self.state.clone()),
            Extension(self.owner.clone()),
            Json(self.input(changes)),
        )
        .await
        .map(|Json(value)| value["schedule"]["id"].as_str().unwrap().to_string())
        .map_err(|error| error.body.error)
    }

    async fn update(&self, id: &str, changes: Value) -> Result<Json<Value>> {
        update_schedule(
            State(self.state.clone()),
            Extension(self.owner.clone()),
            AxumPath(id.to_string()),
            Json(self.input(changes)),
        )
        .await
    }

    async fn run_now(&self, id: &str) -> Result<Json<Value>> {
        run_schedule_now(
            State(self.state.clone()),
            Extension(self.owner.clone()),
            AxumPath(id.to_string()),
        )
        .await
    }

    /// Waits for the newest run of a schedule to end.
    async fn finished_run(&self, id: &str) -> iowb_storage::ScheduleRun {
        for _ in 0..200 {
            let run = self.state.storage.list_schedule_runs(id, 1).unwrap();
            if let Some(run) = run.first()
                && run.finished_at.is_some()
                && self.state.schedule_runtime.cancels.lock().unwrap().is_empty()
            {
                return run.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("run did not finish");
    }

    fn make_due(&self, id: &str, due: DateTime<Utc>) {
        // Turning a schedule off and on is the only edit that moves its time.
        let mut schedule = self.state.storage.get_schedule("owner", id).unwrap().unwrap();
        schedule.enabled = false;
        self.state.storage.save_schedule(&schedule).unwrap();
        schedule.enabled = true;
        schedule.next_run_at = Some(due);
        self.state.storage.save_schedule(&schedule).unwrap();
    }

    fn inbox(&self) -> Vec<iowb_storage::InboxNotification> {
        self.state.storage.list_notifications("owner", 50).unwrap()
    }
}

#[tokio::test]
async fn schedule_input_is_validated_and_private_to_its_owner() {
    let fixture = schedule_fixture().await;
    for (changes, message) in [
        (serde_json::json!({"name": " "}), "Enter a name"),
        (serde_json::json!({"name": "x".repeat(81)}), "Enter a name"),
        (serde_json::json!({"prompt": ""}), "Enter a prompt"),
        (serde_json::json!({"prompt": "x".repeat(20_001)}), "Enter a prompt"),
        (serde_json::json!({"provider": "codex"}), "only use Claude"),
        (serde_json::json!({"days": 0}), "at least one day"),
        (serde_json::json!({"days": 128}), "at least one day"),
        (serde_json::json!({"timeOfDay": "25:00"}), "HH:MM"),
        (serde_json::json!({"access": "root"}), "access level"),
        (serde_json::json!({"notify": "sometimes"}), "when to notify"),
        (serde_json::json!({"ifMissed": "later"}), "missed run"),
        (serde_json::json!({"timeLimitMinutes": 4}), "5 to 60"),
        (serde_json::json!({"timeLimitMinutes": 61}), "5 to 60"),
        (serde_json::json!({"effort": "ultra"}), "effort level"),
        (serde_json::json!({"model": "cld:claude-sonnet-5-6"}), ""),
        (serde_json::json!({"projectPath": "/etc"}), ""),
        (serde_json::json!({"projectPath": "/missing/folder"}), ""),
    ] {
        let error = fixture.create(changes.clone()).await.expect_err(&changes.to_string());
        assert!(error.contains(message), "{changes}: {error}");
    }

    // Tools can only be added after a run reports them as blocked.
    let id = fixture
        .create(serde_json::json!({"allowedTools": ["Bash"]}))
        .await
        .unwrap();
    let saved = |id: &str| fixture.state.storage.get_schedule("owner", id).unwrap().unwrap();
    assert!(saved(&id).allowed_tools.is_empty());
    assert!(saved(&id).next_run_at.unwrap() > Utc::now());

    let due = Utc::now() - chrono::Duration::seconds(5);
    fixture.make_due(&id, due);
    fixture.update(&id, serde_json::json!({"name": "Renamed"})).await.unwrap();
    let edited = saved(&id);
    assert_eq!(edited.name, "Renamed");
    // Renaming must not lose the run that is due right now.
    assert_eq!(edited.next_run_at.unwrap().timestamp_millis(), due.timestamp_millis());
    fixture.update(&id, serde_json::json!({"enabled": false})).await.unwrap();
    assert_eq!(saved(&id).next_run_at, None);
    std::fs::remove_dir_all(&fixture.project).unwrap();
    fixture
        .update(&id, serde_json::json!({"enabled": true}))
        .await
        .expect("a schedule stays editable after its folder is gone");

    let state = || State(fixture.state.clone());
    let other = || Extension(fixture.other.clone());
    let path = || AxumPath(id.clone());
    let input = || Json(fixture.input(serde_json::json!({})));
    let tool = Json(AllowToolRequest { tool: "WebFetch".into() });
    let statuses = [
        update_schedule(state(), other(), path(), input()).await.unwrap_err().status,
        run_schedule_now(state(), other(), path()).await.unwrap_err().status,
        list_schedule_runs(state(), other(), path()).await.unwrap_err().status,
        allow_schedule_tool(state(), other(), path(), tool).await.unwrap_err().status,
        delete_schedule(state(), other(), path()).await.unwrap_err().status,
    ];
    assert_eq!(statuses, [StatusCode::NOT_FOUND; 5]);
    let Json(listed) = list_schedules(state(), other()).await.unwrap();
    assert_eq!(listed["schedules"], serde_json::json!([]));
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn schedules_run_report_and_recover() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = schedule_fixture().await;
    let cli = fixture.root.join("claude-fake");
    std::fs::write(
        &cli,
        r#"#!/bin/sh
prompt=$(cat)
result() { printf '{"type":"result","is_error":%s,"result":"%s","total_cost_usd":0.5,"permission_denials":[%s]}' "$1" "$2" "$3"; }
case "$prompt" in
  ok) result false 'STATUS: needs_you\nSUMMARY: 2 tickets\n# Report' ;;
  quiet) result false 'STATUS: nothing\nSUMMARY: Quiet\nNothing new' ;;
  blocked) result false 'STATUS: nothing\nSUMMARY: x\nCould not read Jira' '{"tool_name":"mcp__jira__get"},{"tool_name":"Bash"}' ;;
  fail) result true 'Not logged in' ; exit 1 ;;
  hang) sleep 300 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: no other server test reads this variable.
    unsafe { std::env::set_var("IO_WORKBENCH_CLAUDE_COMMAND", &cli) };
    let create = async |prompt: &str, notify: &str| {
        fixture
            .create(serde_json::json!({"name": prompt, "prompt": prompt, "notify": notify}))
            .await
            .unwrap()
    };

    // Run now reports once and leaves the next time alone.
    let ok = create("ok", "needed").await;
    let next = fixture.state.storage.get_schedule("owner", &ok).unwrap().unwrap().next_run_at;
    fixture.run_now(&ok).await.unwrap();
    let run = fixture.finished_run(&ok).await;
    assert_eq!((run.status.as_str(), run.trigger.as_str()), ("ok", "manual"));
    assert_eq!(run.output.as_deref(), Some("# Report"));
    assert_eq!(run.cost_usd, Some(0.5));
    let schedule = fixture.state.storage.get_schedule("owner", &ok).unwrap().unwrap();
    assert_eq!(schedule.next_run_at, next);
    let inbox = fixture.inbox();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].summary, "2 tickets");
    assert_eq!(inbox[0].level, "needs_you");

    let quiet = create("quiet", "needed").await;
    fixture.run_now(&quiet).await.unwrap();
    assert_eq!(fixture.finished_run(&quiet).await.status, "ok");
    assert_eq!(fixture.inbox().len(), 1);

    // A blocked tool is reported even though Claude exits successfully.
    let blocked = create("blocked", "failure").await;
    fixture.run_now(&blocked).await.unwrap();
    assert_eq!(fixture.finished_run(&blocked).await.status, "blocked");
    let notification = fixture.inbox().remove(0);
    assert_eq!(notification.level, "failed");
    let state = || State(fixture.state.clone());
    let owner = || Extension(fixture.owner.clone());
    let detail = async || {
        let Json(value) = get_notification(state(), owner(), AxumPath(notification.id.clone()))
            .await
            .unwrap();
        value["blockedTools"].clone()
    };
    assert_eq!(
        detail().await,
        serde_json::json!([
            {"name": "mcp__jira__get", "canAllow": true, "allowed": false},
            {"name": "Bash", "canAllow": false, "allowed": false},
        ])
    );
    let allow = async |tool: &str| {
        allow_schedule_tool(
            state(),
            owner(),
            AxumPath(blocked.clone()),
            Json(AllowToolRequest { tool: tool.into() }),
        )
        .await
    };
    assert!(allow("Bash").await.is_err());
    assert!(allow("mcp__never__seen").await.is_err());
    allow("mcp__jira__get").await.unwrap();
    assert_eq!(detail().await[0]["allowed"], true);
    let other = Extension(fixture.other.clone());
    let foreign = get_notification(state(), other, AxumPath(notification.id.clone())).await;
    assert_eq!(foreign.unwrap_err().status, StatusCode::NOT_FOUND);

    let fail = create("fail", "failure").await;
    fixture.run_now(&fail).await.unwrap();
    let run = fixture.finished_run(&fail).await;
    assert_eq!((run.status.as_str(), run.error.as_deref()), ("failed", Some("Not logged in")));
    assert_eq!(run.summary.as_deref(), Some("Failed: Not logged in"));

    // A deleted project folder gives a clear failure.
    let gone = fixture.root.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let lost = fixture
        .create(serde_json::json!({"projectPath": gone.display().to_string()}))
        .await
        .unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    fixture.run_now(&lost).await.unwrap();
    let run = fixture.finished_run(&lost).await;
    assert!(run.error.unwrap().contains("is not available"));

    // Three missed days make one catch-up run, however many tickers look.
    let now = Utc::now();
    fixture.make_due(&ok, now - chrono::Duration::days(3));
    for _ in 0..3 {
        run_due_schedules(&fixture.state, now).unwrap();
    }
    let run = fixture.finished_run(&ok).await;
    assert_eq!((run.status.as_str(), run.trigger.as_str()), ("ok", "time"));
    assert_eq!(fixture.state.storage.list_schedule_runs(&ok, 9).unwrap().len(), 2);

    let skip = fixture
        .create(serde_json::json!({"name": "skip", "ifMissed": "skip"}))
        .await
        .unwrap();
    fixture.make_due(&skip, now - chrono::Duration::hours(1));
    run_due_schedules(&fixture.state, now).unwrap();
    assert_eq!(fixture.finished_run(&skip).await.status, "skipped");
    // Slightly late is still on time.
    fixture.make_due(&skip, now - chrono::Duration::seconds(60));
    run_due_schedules(&fixture.state, now).unwrap();
    assert_eq!(fixture.finished_run(&skip).await.status, "ok");

    // A time skipped during a run must not hide that run's result.
    let mut result = iowb_storage::ScheduleRun::new(&skip, "manual", "ok", now);
    result.finished_at = Some(now + chrono::Duration::seconds(30));
    let mut skipped = iowb_storage::ScheduleRun::new(&skip, "time", "skipped", now);
    skipped.finished_at = Some(now);
    assert_eq!(latest_schedule_run(&[skipped, result]).unwrap().status, "ok");

    // Paused schedules never fire.
    fixture.make_due(&quiet, now - chrono::Duration::seconds(5));
    fixture
        .update(&quiet, serde_json::json!({"prompt": "quiet", "enabled": false}))
        .await
        .unwrap();
    run_due_schedules(&fixture.state, now).unwrap();
    assert_eq!(fixture.state.storage.list_schedule_runs(&quiet, 9).unwrap().len(), 1);

    // Deleting a running schedule stops it without a late notification.
    let hang = create("hang", "always").await;
    fixture.run_now(&hang).await.unwrap();
    assert_eq!(fixture.run_now(&hang).await.unwrap_err().status, StatusCode::CONFLICT);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = fixture.inbox().len();
    delete_schedule(state(), owner(), AxumPath(hang)).await.unwrap();
    for _ in 0..100 {
        if fixture.state.schedule_runtime.cancels.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(fixture.state.schedule_runtime.cancels.lock().unwrap().is_empty());
    assert_eq!(fixture.inbox().len(), before);

    // At most two runs start at once; the third waits.
    let mut hanging = Vec::new();
    for _ in 0..3 {
        let id = create("hang", "always").await;
        fixture.run_now(&id).await.unwrap();
        hanging.push(id);
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut statuses = hanging
        .iter()
        .map(|id| fixture.state.storage.list_schedule_runs(id, 1).unwrap()[0].status.clone())
        .collect::<Vec<_>>();
    statuses.sort();
    assert_eq!(statuses, ["running", "running", "waiting"]);
    for id in hanging {
        delete_schedule(state(), owner(), AxumPath(id)).await.unwrap();
    }

    // A run left over from a stopped server is reported, not repeated.
    fixture
        .state
        .storage
        .claim_manual_run(&ok, Utc::now())
        .unwrap()
        .unwrap();
    recover_interrupted_schedule_runs(&fixture.state).unwrap();
    let run = fixture.state.storage.list_schedule_runs(&ok, 1).unwrap().remove(0);
    assert_eq!(run.status, "interrupted");
    assert_eq!(fixture.inbox()[0].level, "failed");

    // No run may create a chat session.
    assert!(fixture.state.sessions.list_active().await.is_empty());
    unsafe { std::env::remove_var("IO_WORKBENCH_CLAUDE_COMMAND") };
    let _ = std::fs::remove_dir_all(&fixture.root);
}
