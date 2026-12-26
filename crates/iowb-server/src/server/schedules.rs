// Schedules run a prompt at a set time with nobody at the keyboard, and report
// through the notification inbox instead of a chat session.

const SCHEDULE_TICK: Duration = Duration::from_secs(30);
const SCHEDULE_LATE_AFTER_MINUTES: i64 = 2;
const SCHEDULE_HISTORY_DAYS: i64 = 30;
const SCHEDULE_RUN_LIST_LIMIT: usize = 20;
const SCHEDULE_OUTPUT_MAX_BYTES: usize = 64 * 1024;
const SCHEDULE_NAME_MAX_CHARS: usize = 80;
const SCHEDULE_PROMPT_MAX_CHARS: usize = 20_000;
const SCHEDULE_ALL_DAYS: u8 = 0b111_1111;

const SCHEDULE_SYSTEM_PROMPT: &str = "This is an unattended scheduled run. Nobody can answer questions or approve anything while it runs, so never ask; do what you can and report what you could not do. Your final answer is saved as a report the user reads later on a phone. Begin the final answer with exactly these two lines:\nSTATUS: needs_you\nSUMMARY: one short plain-text line\nUse STATUS: nothing instead when the user has nothing to act on or decide. The summary appears on a lock screen, so use counts and avoid names, ticket contents and other private details. After those two lines write the full report in Markdown.";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleInput {
    name: String,
    prompt: String,
    project_path: String,
    #[serde(default = "default_schedule_provider")]
    provider: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default = "default_schedule_days")]
    days: u8,
    time_of_day: String,
    #[serde(default = "default_schedule_access")]
    access: String,
    #[serde(default)]
    allowed_tools: Option<Vec<String>>,
    #[serde(default = "default_schedule_notify")]
    notify: String,
    #[serde(default = "default_schedule_time_limit")]
    time_limit_minutes: u32,
    #[serde(default = "default_schedule_if_missed")]
    if_missed: String,
    #[serde(default = "default_schedule_enabled")]
    enabled: bool,
}

fn default_schedule_provider() -> String {
    "claude".to_string()
}
fn default_schedule_days() -> u8 {
    SCHEDULE_ALL_DAYS
}
fn default_schedule_access() -> String {
    "read_only".to_string()
}
fn default_schedule_notify() -> String {
    "needed".to_string()
}
fn default_schedule_time_limit() -> u32 {
    15
}
fn default_schedule_if_missed() -> String {
    "run".to_string()
}
fn default_schedule_enabled() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct AllowToolRequest {
    tool: String,
}

/// The first allowed local time strictly after `after`. A time skipped by a
/// clock change moves to the next valid minute; a repeated one runs once.
fn next_due_with(
    days: u8,
    time: chrono::NaiveTime,
    after_local: chrono::NaiveDateTime,
    after: DateTime<Utc>,
    resolve: impl Fn(chrono::NaiveDateTime) -> Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    use chrono::Datelike;
    // Eight days covers "same weekday next week" when today's time has passed.
    (0..=8).find_map(|offset| {
        let date = after_local
            .date()
            .checked_add_days(chrono::Days::new(offset))?;
        if days & (1 << date.weekday().num_days_from_monday()) == 0 {
            return None;
        }
        let local = date.and_time(time);
        (0..=180)
            .find_map(|minutes| resolve(local + chrono::Duration::minutes(minutes)))
            .filter(|due| *due > after)
    })
}

fn next_due(days: u8, time_of_day: &str, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    use chrono::TimeZone;
    let time = chrono::NaiveTime::parse_from_str(time_of_day, "%H:%M").ok()?;
    let after_local = after.with_timezone(&chrono::Local).naive_local();
    next_due_with(days, time, after_local, after, |local| {
        chrono::Local
            .from_local_datetime(&local)
            .earliest()
            .map(|due| due.with_timezone(&Utc))
    })
}

struct ScheduleReport {
    needs_you: bool,
    summary: Option<String>,
    body: String,
}

/// Splits the requested header from the report. A missing or unknown status
/// counts as `needs_you`: an unneeded alert is better than a lost one.
fn parse_schedule_report(text: &str) -> ScheduleReport {
    let field = |line: &str, name: &str| {
        let line = line.trim().trim_matches(|c| matches!(c, '*' | '`' | '#' | ' '));
        let (key, value) = line.split_once(':')?;
        key.trim_matches('*')
            .trim()
            .eq_ignore_ascii_case(name)
            .then(|| {
                value
                    .trim_matches(|c: char| matches!(c, '*' | '`') || c.is_whitespace())
                    .to_string()
            })
    };
    let lines = text.lines().collect::<Vec<_>>();
    let mut needs_you = true;
    let mut summary = None;
    let mut header = HashSet::new();
    // Models sometimes write a sentence first, so look a little further down.
    if let Some(index) = lines
        .iter()
        .take(10)
        .position(|line| field(line, "status").is_some())
    {
        header.insert(index);
        needs_you = field(lines[index], "status")
            .is_none_or(|status| !status.eq_ignore_ascii_case("nothing"));
        if let Some((offset, value)) = lines[index + 1..]
            .iter()
            .enumerate()
            .find(|(_, line)| !line.trim().is_empty())
            .and_then(|(offset, line)| Some((offset, field(line, "summary")?)))
        {
            header.insert(index + 1 + offset);
            summary = Some(value).filter(|value| !value.is_empty());
        }
    }
    let body = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !header.contains(index))
        .map(|(_, line)| *line)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    ScheduleReport {
        needs_you,
        summary: summary.map(|text| truncate_notification_text(&text, NOTIFICATION_SUMMARY_CHARS)),
        body,
    }
}

fn limit_schedule_output(mut text: String) -> String {
    if text.len() > SCHEDULE_OUTPUT_MAX_BYTES {
        let mut end = SCHEDULE_OUTPUT_MAX_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n\n*The rest was removed because this report is over 64 KB.*");
    }
    text
}

/// Whether to notify, and how loudly. Problems always notify.
fn schedule_notification_level(notify: &str, status: &str, needs_you: bool) -> Option<&'static str> {
    match (status, needs_you) {
        ("ok", true) => (notify != "failure").then_some("needs_you"),
        ("ok", false) => (notify == "always").then_some("info"),
        _ => Some("failed"),
    }
}

/// Only tools whose name says what they do can be allowed with one tap. `Bash`
/// or `Edit` by name would allow far more than the call that was blocked.
fn schedule_tool_can_be_allowed(tool: &str) -> bool {
    matches!(tool, "WebFetch" | "WebSearch")
        || (tool.len() <= 200
            && tool.strip_prefix("mcp__").is_some_and(|name| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            }))
}

fn blocked_tool_choices(
    schedule: &iowb_storage::Schedule,
    run: &iowb_storage::ScheduleRun,
) -> Vec<Value> {
    run.blocked_tools
        .iter()
        .map(|tool| {
            serde_json::json!({
                "name": tool,
                "canAllow": schedule_tool_can_be_allowed(tool),
                "allowed": schedule.allowed_tools.contains(tool),
            })
        })
        .collect()
}

fn spawn_schedule_loop(state: AppState) {
    tokio::spawn(async move {
        if let Err(error) = recover_interrupted_schedule_runs(&state) {
            warn!(error = %error.body.error, "could not recover interrupted schedule runs");
        }
        let mut ticks = tokio::time::interval(SCHEDULE_TICK);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_purge: Option<DateTime<Utc>> = None;
        loop {
            ticks.tick().await;
            let now = Utc::now();
            if let Err(error) = run_due_schedules(&state, now) {
                warn!(error = %error.body.error, "could not check due schedules");
            }
            if last_purge.is_none_or(|last| now - last > chrono::Duration::hours(1)) {
                last_purge = Some(now);
                if let Err(error) = state
                    .storage
                    .purge_schedule_history(now - chrono::Duration::days(SCHEDULE_HISTORY_DAYS))
                {
                    warn!(%error, "could not remove old schedule history");
                }
            }
        }
    });
}

fn run_due_schedules(state: &AppState, now: DateTime<Utc>) -> Result<()> {
    for schedule in state.storage.due_schedules(now)? {
        let Some(next) = next_due(schedule.days, &schedule.time_of_day, now) else {
            warn!(schedule_id = %schedule.id, "schedule has no next time");
            continue;
        };
        let late = schedule.next_run_at.is_some_and(|due| {
            now - due > chrono::Duration::minutes(SCHEDULE_LATE_AFTER_MINUTES)
        });
        let skip = (late && schedule.if_missed == "skip")
            .then_some("The server was not running at the scheduled time.");
        if let Some(run) = state.storage.claim_due_run(&schedule, next, now, skip)? {
            if run.status == "waiting" {
                launch_schedule_run(state, &schedule, run);
            } else {
                publish_inbox_changed(state, &schedule.user_id);
            }
        }
    }
    Ok(())
}

fn launch_schedule_run(
    state: &AppState,
    schedule: &iowb_storage::Schedule,
    run: iowb_storage::ScheduleRun,
) {
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    if let Ok(mut cancels) = state.schedule_runtime.cancels.lock() {
        cancels.insert(run.id.clone(), (schedule.id.clone(), cancel));
    }
    publish_inbox_changed(state, &schedule.user_id);
    let state = state.clone();
    let user_id = schedule.user_id.clone();
    tokio::spawn(async move {
        let run_id = run.id.clone();
        if let Err(error) = execute_schedule_run(&state, &user_id, run, cancelled).await {
            warn!(error = %error.body.error, run_id = %run_id, "schedule run could not be recorded");
        }
        if let Ok(mut cancels) = state.schedule_runtime.cancels.lock() {
            cancels.remove(&run_id);
        }
        publish_inbox_changed(&state, &user_id);
    });
}

async fn execute_schedule_run(
    state: &AppState,
    user_id: &str,
    run: iowb_storage::ScheduleRun,
    mut cancelled: tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    let slots = Arc::clone(&state.schedule_runtime.slots);
    let _slot = tokio::select! {
        slot = slots.acquire_owned() => slot.ok(),
        _ = cancelled.wait_for(|cancelled| *cancelled) => return Ok(()),
    };
    // Both checks fail when the schedule was deleted while this run waited.
    let Some(schedule) = state.storage.get_schedule(user_id, &run.schedule_id)? else {
        return Ok(());
    };
    if !state.storage.start_schedule_run(&run.id, Utc::now())? {
        return Ok(());
    }
    publish_inbox_changed(state, user_id);
    let outcome = match git::resolve_project_path(state, &schedule.project_path).await {
        Ok(project_path) => {
            iowb_core::run_unattended_claude(
                iowb_core::UnattendedClaude {
                    run_id: run.id.clone(),
                    project_path,
                    prompt: schedule.prompt.clone(),
                    system_prompt: SCHEDULE_SYSTEM_PROMPT.to_string(),
                    model: schedule.model.clone(),
                    effort: schedule.effort.clone(),
                    access: schedule.access.clone(),
                    allowed_tools: schedule.allowed_tools.clone(),
                    time_limit: Duration::from_secs(u64::from(schedule.time_limit_minutes) * 60),
                },
                state.storage.path(),
                cancelled,
            )
            .await
        }
        Err(error) => iowb_core::UnattendedOutcome::Failed(format!(
            "The project folder {} is not available: {}",
            schedule.project_path, error.body.error
        )),
    };
    record_schedule_outcome(state, &schedule, run, outcome)
}

fn record_schedule_outcome(
    state: &AppState,
    schedule: &iowb_storage::Schedule,
    mut run: iowb_storage::ScheduleRun,
    outcome: iowb_core::UnattendedOutcome,
) -> Result<()> {
    use iowb_core::UnattendedOutcome;
    let mut needs_you = true;
    let (status, summary, output, error) = match outcome {
        UnattendedOutcome::Cancelled => return Ok(()),
        UnattendedOutcome::Finished {
            text,
            blocked_tools,
            cost_usd,
        } => {
            let report = parse_schedule_report(&text);
            needs_you = report.needs_you;
            run.blocked_tools = blocked_tools;
            run.cost_usd = cost_usd;
            let body = if report.body.is_empty() {
                report
                    .summary
                    .clone()
                    .unwrap_or_else(|| "The run finished without a report.".to_string())
            } else {
                report.body
            };
            if run.blocked_tools.is_empty() {
                let summary = report
                    .summary
                    .unwrap_or_else(|| "The report is ready.".to_string());
                ("ok", summary, Some(body), None)
            } else {
                let count = run.blocked_tools.len();
                let summary = format!(
                    "Finished, but {count} tool{} blocked",
                    if count == 1 { " was" } else { "s were" }
                );
                ("blocked", summary, Some(body), None)
            }
        }
        UnattendedOutcome::Failed(error) => {
            // The phone alert shows only the summary, so it has to say why.
            let reason = error.lines().next().unwrap_or_default().trim();
            let summary =
                truncate_notification_text(&format!("Failed: {reason}"), NOTIFICATION_SUMMARY_CHARS);
            ("failed", summary, None, Some(error))
        }
        UnattendedOutcome::TimedOut => (
            "timed_out",
            format!("Stopped after {} minutes", schedule.time_limit_minutes),
            None,
            Some(format!(
                "The run reached its {}-minute limit and was stopped. Work it had already done was kept.",
                schedule.time_limit_minutes
            )),
        ),
    };
    run.status = status.to_string();
    run.summary = Some(summary);
    run.output = output.map(limit_schedule_output);
    run.error = error.map(limit_schedule_output);
    finish_and_report_schedule_run(state, schedule, run, needs_you)
}

fn finish_and_report_schedule_run(
    state: &AppState,
    schedule: &iowb_storage::Schedule,
    mut run: iowb_storage::ScheduleRun,
    needs_you: bool,
) -> Result<()> {
    let now = Utc::now();
    run.finished_at = Some(now);
    if !state.storage.finish_schedule_run(&run)? {
        return Ok(());
    }
    if let Some(level) = schedule_notification_level(&schedule.notify, &run.status, needs_you) {
        deliver_notification(
            state,
            iowb_storage::InboxNotification {
                id: new_id("notification"),
                user_id: schedule.user_id.clone(),
                source: "schedule".to_string(),
                source_id: Some(schedule.id.clone()),
                run_id: Some(run.id),
                key: format!("schedule:{}", schedule.id),
                level: level.to_string(),
                title: schedule.name.clone(),
                summary: run.summary.unwrap_or_default(),
                body: run.output.or(run.error).unwrap_or_default(),
                created_at: now,
                read_at: None,
            },
        )?;
    }
    Ok(())
}

/// Reports runs cut off by a restart. They are not repeated, because a job that
/// edits files may be half done.
fn recover_interrupted_schedule_runs(state: &AppState) -> Result<()> {
    for (schedule, mut run) in state.storage.active_schedule_runs()? {
        let cleanup = terminate_orphaned_agent_run_processes(&run.id, state.storage.path());
        if cleanup.live_owner {
            continue;
        }
        run.status = "interrupted".to_string();
        run.summary = Some("Interrupted by a server restart".to_string());
        run.error = Some(
            "The server restarted during this run, so it did not finish. It was not started again."
                .to_string(),
        );
        finish_and_report_schedule_run(state, &schedule, run, true)?;
    }
    Ok(())
}

fn schedule_not_found() -> ServerError {
    ServerError::new(StatusCode::NOT_FOUND, "Schedule not found")
}

fn owned_schedule(state: &AppState, user_id: &str, id: &str) -> Result<iowb_storage::Schedule> {
    state
        .storage
        .get_schedule(user_id, id)?
        .ok_or_else(schedule_not_found)
}

/// Schedule times are chosen in the server's timezone, so they are sent in it.
fn use_server_timezone(value: &mut Value, fields: &[&str]) {
    for field in fields {
        if let Some(local) = value[*field]
            .as_str()
            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        {
            value[*field] = local.with_timezone(&chrono::Local).to_rfc3339().into();
        }
    }
}

fn latest_schedule_run(runs: &[iowb_storage::ScheduleRun]) -> Option<&iowb_storage::ScheduleRun> {
    runs.iter()
        .find(|run| matches!(run.status.as_str(), "waiting" | "running"))
        // A time skipped during a run is recorded before that run's result.
        .or_else(|| {
            runs.iter()
                .max_by_key(|run| run.finished_at.unwrap_or(run.due_at))
        })
}

fn schedule_json(state: &AppState, schedule: &iowb_storage::Schedule) -> Result<Value> {
    let runs = state
        .storage
        .list_schedule_runs(&schedule.id, SCHEDULE_RUN_LIST_LIMIT)?;
    let shown = latest_schedule_run(&runs);
    let mut last_run = serde_json::to_value(shown).unwrap_or_default();
    if let Some(fields) = last_run.as_object_mut() {
        fields.remove("output");
        fields.remove("blockedTools");
    }
    use_server_timezone(&mut last_run, &["dueAt", "startedAt", "finishedAt"]);
    let mut value = serde_json::to_value(schedule).unwrap_or_default();
    use_server_timezone(&mut value, &["nextRunAt"]);
    value["lastRun"] = last_run;
    Ok(value)
}

/// Validates the form and builds the row to save. `existing` is the row being
/// edited; its allowed tools can be removed here but only added by allow-tool.
async fn schedule_from_input(
    state: &AppState,
    user_id: &str,
    input: ScheduleInput,
    existing: Option<&iowb_storage::Schedule>,
) -> Result<iowb_storage::Schedule> {
    let invalid = |message: &str| ServerError::new(StatusCode::BAD_REQUEST, message);
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > SCHEDULE_NAME_MAX_CHARS {
        return Err(invalid("Enter a name of up to 80 characters."));
    }
    let prompt = input.prompt.trim();
    if prompt.is_empty() || prompt.chars().count() > SCHEDULE_PROMPT_MAX_CHARS {
        return Err(invalid("Enter a prompt of up to 20,000 characters."));
    }
    if input.provider != "claude" {
        return Err(invalid("Schedules can only use Claude for now."));
    }
    if input.days == 0 || input.days > SCHEDULE_ALL_DAYS {
        return Err(invalid("Choose at least one day."));
    }
    let time = chrono::NaiveTime::parse_from_str(input.time_of_day.trim(), "%H:%M")
        .map_err(|_| invalid("Enter a time as HH:MM."))?;
    if !matches!(input.access.as_str(), "read_only" | "edit" | "full") {
        return Err(invalid("Choose a valid access level."));
    }
    if !matches!(input.notify.as_str(), "always" | "needed" | "failure") {
        return Err(invalid("Choose when to notify."));
    }
    if !matches!(input.if_missed.as_str(), "run" | "skip") {
        return Err(invalid("Choose what to do with a missed run."));
    }
    if !(5..=60).contains(&input.time_limit_minutes) {
        return Err(invalid("The time limit must be 5 to 60 minutes."));
    }
    let clean = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let effort = clean(input.effort);
    if effort.as_deref().is_some_and(|effort| {
        !matches!(effort, "low" | "medium" | "high" | "xhigh" | "max")
    }) {
        return Err(invalid("This effort level is not available for Claude."));
    }
    let model = clean(input.model);
    // An unchanged choice stays valid so pausing works while Claude is signed out.
    let unchanged =
        existing.is_some_and(|saved| saved.model == model && saved.effort == effort);
    let model = if unchanged || (model.is_none() && effort.is_none()) {
        model
    } else {
        checked_schedule_model(state, user_id, model, effort.as_deref()).await?
    };
    let requested_path = input.project_path.trim();
    let project_path = match existing {
        // Pausing or fixing a schedule must work after its folder was removed.
        Some(saved) if saved.project_path == requested_path => requested_path.to_string(),
        _ => git::resolve_project_path(state, requested_path)
            .await?
            .display()
            .to_string(),
    };
    let known_tools = existing.map_or(&[][..], |saved| &saved.allowed_tools);
    let allowed_tools = match input.allowed_tools {
        Some(kept) => known_tools
            .iter()
            .filter(|tool| kept.contains(tool))
            .cloned()
            .collect(),
        None => known_tools.to_vec(),
    };
    let now = Utc::now();
    let time_of_day = time.format("%H:%M").to_string();
    let next_run_at = if input.enabled {
        Some(
            next_due(input.days, &time_of_day, now)
                .ok_or_else(|| invalid("This schedule has no next time."))?,
        )
    } else {
        None
    };
    Ok(iowb_storage::Schedule {
        id: existing.map_or_else(|| new_id("schedule"), |saved| saved.id.clone()),
        user_id: user_id.to_string(),
        name: name.to_string(),
        prompt: prompt.to_string(),
        project_path,
        provider: input.provider,
        model,
        effort,
        days: input.days,
        time_of_day,
        access: input.access,
        allowed_tools,
        notify: input.notify,
        time_limit_minutes: input.time_limit_minutes,
        if_missed: input.if_missed,
        enabled: input.enabled,
        next_run_at,
        created_at: existing.map_or(now, |saved| saved.created_at),
        updated_at: now,
    })
}

async fn checked_schedule_model(
    state: &AppState,
    user_id: &str,
    model: Option<String>,
    effort: Option<&str>,
) -> Result<Option<String>> {
    let problem = |problem: &Value| {
        ServerError::new(
            StatusCode::BAD_REQUEST,
            problem["message"]
                .as_str()
                .unwrap_or("Check the Claude setup."),
        )
    };
    let catalog =
        chat_route_catalog(state, user_id, Provider::Claude, ChatRuntime::NativeCli, false).await;
    if let Some(found) = catalog.get("problem").filter(|value| !value.is_null()) {
        return Err(problem(found));
    }
    let model = checked_route_model(ChatRuntime::NativeCli, model.as_deref(), &catalog, None)
        .map_err(|found| problem(&found))?;
    let levels = catalog["models"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["value"].as_str() == Some(model.as_deref().unwrap_or("")))
        .and_then(|option| option["supportedEfforts"].as_array());
    if let (Some(effort), Some(levels)) = (effort, levels)
        && !levels.iter().any(|level| level.as_str() == Some(effort))
    {
        return Err(ServerError::new(
            StatusCode::BAD_REQUEST,
            "The selected model does not support this effort level.",
        ));
    }
    Ok(model)
}

async fn list_schedules(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Result<Json<Value>> {
    let schedules = state
        .storage
        .list_schedules(&user.0.id)?
        .iter()
        .map(|schedule| schedule_json(&state, schedule))
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(serde_json::json!({
        "schedules": schedules,
        "timezone": chrono::Local::now().format("UTC%:z").to_string(),
    })))
}

async fn create_schedule(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<ScheduleInput>,
) -> Result<Json<Value>> {
    let schedule = schedule_from_input(&state, &user.0.id, input, None).await?;
    state.storage.save_schedule(&schedule)?;
    publish_inbox_changed(&state, &user.0.id);
    Ok(Json(serde_json::json!({
        "schedule": schedule_json(&state, &schedule)?,
    })))
}

async fn update_schedule(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<ScheduleInput>,
) -> Result<Json<Value>> {
    let existing = owned_schedule(&state, &user.0.id, &id)?;
    let schedule = schedule_from_input(&state, &user.0.id, input, Some(&existing)).await?;
    // Validation can take a moment; do not bring back a schedule deleted since.
    owned_schedule(&state, &user.0.id, &id)?;
    state.storage.save_schedule(&schedule)?;
    publish_inbox_changed(&state, &user.0.id);
    let saved = owned_schedule(&state, &user.0.id, &id)?;
    Ok(Json(serde_json::json!({
        "schedule": schedule_json(&state, &saved)?,
    })))
}

async fn delete_schedule(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    if !state.storage.delete_schedule(&user.0.id, &id)? {
        return Err(schedule_not_found());
    }
    // The row is gone first, so a run stopped here cannot report afterwards.
    if let Ok(cancels) = state.schedule_runtime.cancels.lock() {
        for (schedule_id, cancel) in cancels.values() {
            if *schedule_id == id {
                let _ = cancel.send(true);
            }
        }
    }
    publish_inbox_changed(&state, &user.0.id);
    Ok(Json(serde_json::json!({ "success": true })))
}

async fn run_schedule_now(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    let schedule = owned_schedule(&state, &user.0.id, &id)?;
    let run = state
        .storage
        .claim_manual_run(&schedule.id, Utc::now())?
        .ok_or_else(|| {
            ServerError::new(StatusCode::CONFLICT, "This schedule is already running.")
        })?;
    launch_schedule_run(&state, &schedule, run);
    Ok(Json(serde_json::json!({
        "schedule": schedule_json(&state, &schedule)?,
    })))
}

async fn list_schedule_runs(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    let schedule = owned_schedule(&state, &user.0.id, &id)?;
    let runs = state
        .storage
        .list_schedule_runs(&schedule.id, SCHEDULE_RUN_LIST_LIMIT)?
        .iter()
        .map(|run| {
            let mut value = serde_json::to_value(run).unwrap_or_default();
            value["blockedTools"] = Value::Array(blocked_tool_choices(&schedule, run));
            use_server_timezone(&mut value, &["dueAt", "startedAt", "finishedAt"]);
            value
        })
        .collect::<Vec<_>>();
    Ok(Json(serde_json::json!({ "runs": runs })))
}

async fn allow_schedule_tool(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AllowToolRequest>,
) -> Result<Json<Value>> {
    let schedule = owned_schedule(&state, &user.0.id, &id)?;
    let reported = state
        .storage
        .list_schedule_runs(&schedule.id, SCHEDULE_RUN_LIST_LIMIT)?
        .iter()
        .any(|run| run.blocked_tools.contains(&request.tool));
    if !reported || !schedule_tool_can_be_allowed(&request.tool) {
        return Err(ServerError::new(
            StatusCode::BAD_REQUEST,
            "This tool cannot be allowed here. Change the schedule's access instead.",
        ));
    }
    state
        .storage
        .allow_schedule_tool(&user.0.id, &schedule.id, &request.tool)?;
    publish_inbox_changed(&state, &user.0.id);
    let saved = owned_schedule(&state, &user.0.id, &id)?;
    Ok(Json(serde_json::json!({
        "schedule": schedule_json(&state, &saved)?,
    })))
}
