// Schedules, their runs, and the notification inbox. Times are stored as Unix
// milliseconds so due checks compare numbers rather than formatted text.

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub name: String,
    pub prompt: String,
    pub project_path: String,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Bit 0 is Monday, bit 6 is Sunday.
    pub days: u8,
    /// Local `HH:MM` in the server's timezone.
    pub time_of_day: String,
    pub access: String,
    pub allowed_tools: Vec<String>,
    pub notify: String,
    pub time_limit_minutes: u32,
    pub if_missed: String,
    pub enabled: bool,
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRun {
    pub id: String,
    pub schedule_id: String,
    pub trigger: String,
    pub status: String,
    pub due_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub summary: Option<String>,
    pub output: Option<String>,
    pub blocked_tools: Vec<String>,
    pub error: Option<String>,
    pub cost_usd: Option<f64>,
}

impl ScheduleRun {
    pub fn new(schedule_id: &str, trigger: &str, status: &str, due_at: DateTime<Utc>) -> Self {
        Self {
            id: iowb_protocol::new_id("run"),
            schedule_id: schedule_id.to_string(),
            trigger: trigger.to_string(),
            status: status.to_string(),
            due_at,
            started_at: None,
            finished_at: None,
            summary: None,
            output: None,
            blocked_tools: Vec::new(),
            error: None,
            cost_usd: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxNotification {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub source: String,
    pub source_id: Option<String>,
    pub run_id: Option<String>,
    #[serde(skip)]
    pub key: String,
    pub level: String,
    pub title: String,
    pub summary: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub read_at: Option<DateTime<Utc>>,
}

const SCHEDULE_COLUMNS: &str = "id, user_id, name, prompt, project_path, provider, model, effort, \
     days, time_of_day, access, allowed_tools, notify, time_limit_minutes, if_missed, enabled, \
     next_run_at, created_at, updated_at";
const SCHEDULE_RUN_COLUMNS: &str = "id, schedule_id, trigger, status, due_at, started_at, \
     finished_at, summary, output, blocked_tools, error, cost_usd";
const NOTIFICATION_COLUMNS: &str = "id, user_id, source, source_id, run_id, key, level, title, \
     summary, body, created_at, read_at";

fn time_from_millis(millis: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(millis).unwrap_or_default()
}

fn map_schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    Ok(Schedule {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        prompt: row.get(3)?,
        project_path: row.get(4)?,
        provider: row.get(5)?,
        model: row.get(6)?,
        effort: row.get(7)?,
        days: row.get(8)?,
        time_of_day: row.get(9)?,
        access: row.get(10)?,
        allowed_tools: serde_json::from_str(&row.get::<_, String>(11)?).unwrap_or_default(),
        notify: row.get(12)?,
        time_limit_minutes: row.get(13)?,
        if_missed: row.get(14)?,
        enabled: row.get(15)?,
        next_run_at: row.get::<_, Option<i64>>(16)?.map(time_from_millis),
        created_at: time_from_millis(row.get(17)?),
        updated_at: time_from_millis(row.get(18)?),
    })
}

fn map_schedule_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRun> {
    Ok(ScheduleRun {
        id: row.get(0)?,
        schedule_id: row.get(1)?,
        trigger: row.get(2)?,
        status: row.get(3)?,
        due_at: time_from_millis(row.get(4)?),
        started_at: row.get::<_, Option<i64>>(5)?.map(time_from_millis),
        finished_at: row.get::<_, Option<i64>>(6)?.map(time_from_millis),
        summary: row.get(7)?,
        output: row.get(8)?,
        blocked_tools: serde_json::from_str(&row.get::<_, String>(9)?).unwrap_or_default(),
        error: row.get(10)?,
        cost_usd: row.get(11)?,
    })
}

fn map_notification_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<InboxNotification> {
    Ok(InboxNotification {
        id: row.get(0)?,
        user_id: row.get(1)?,
        source: row.get(2)?,
        source_id: row.get(3)?,
        run_id: row.get(4)?,
        key: row.get(5)?,
        level: row.get(6)?,
        title: row.get(7)?,
        summary: row.get(8)?,
        body: row.get(9)?,
        created_at: time_from_millis(row.get(10)?),
        read_at: row.get::<_, Option<i64>>(11)?.map(time_from_millis),
    })
}

fn has_active_schedule_run(conn: &Connection, schedule_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM schedule_runs
         WHERE schedule_id = ?1 AND status IN ('waiting', 'running'))",
        params![schedule_id],
        |row| row.get(0),
    )?)
}

fn insert_schedule_run(conn: &Connection, run: &ScheduleRun) -> Result<()> {
    conn.execute(
        "INSERT INTO schedule_runs (id, schedule_id, trigger, status, due_at, finished_at, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run.id,
            run.schedule_id,
            run.trigger,
            run.status,
            run.due_at.timestamp_millis(),
            run.finished_at.map(|time| time.timestamp_millis()),
            run.error,
        ],
    )?;
    Ok(())
}

impl Storage {
    pub fn save_schedule(&self, schedule: &Schedule) -> Result<()> {
        self.with_connection(|conn| {
            conn.execute(
                "INSERT INTO schedules (id, user_id, name, prompt, project_path, provider, model,
                     effort, days, time_of_day, access, allowed_tools, notify, time_limit_minutes,
                     if_missed, enabled, next_run_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                     ?17, ?18, ?19)
                 ON CONFLICT(id) DO UPDATE SET
                     name = excluded.name, prompt = excluded.prompt,
                     project_path = excluded.project_path, provider = excluded.provider,
                     model = excluded.model, effort = excluded.effort, days = excluded.days,
                     time_of_day = excluded.time_of_day, access = excluded.access,
                     allowed_tools = excluded.allowed_tools, notify = excluded.notify,
                     time_limit_minutes = excluded.time_limit_minutes,
                     if_missed = excluded.if_missed, enabled = excluded.enabled,
                     -- Keep the due time unless its timing changed, so an edit
                     -- can neither repeat nor lose a run the ticker is claiming.
                     next_run_at = CASE
                         WHEN schedules.days = excluded.days
                             AND schedules.time_of_day = excluded.time_of_day
                             AND schedules.enabled = excluded.enabled
                         THEN schedules.next_run_at ELSE excluded.next_run_at END,
                     updated_at = excluded.updated_at
                 WHERE schedules.user_id = excluded.user_id",
                params![
                    schedule.id,
                    schedule.user_id,
                    schedule.name,
                    schedule.prompt,
                    schedule.project_path,
                    schedule.provider,
                    schedule.model,
                    schedule.effort,
                    schedule.days,
                    schedule.time_of_day,
                    schedule.access,
                    serde_json::to_string(&schedule.allowed_tools)?,
                    schedule.notify,
                    schedule.time_limit_minutes,
                    schedule.if_missed,
                    schedule.enabled,
                    schedule.next_run_at.map(|time| time.timestamp_millis()),
                    schedule.created_at.timestamp_millis(),
                    schedule.updated_at.timestamp_millis(),
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_schedules(&self, user_id: &str) -> Result<Vec<Schedule>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE user_id = ?1
                 ORDER BY created_at, id"
            ))?;
            let rows = stmt.query_map(params![user_id], map_schedule_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn get_schedule(&self, user_id: &str, id: &str) -> Result<Option<Schedule>> {
        self.with_connection(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id = ?1 AND user_id = ?2"
                    ),
                    params![id, user_id],
                    map_schedule_row,
                )
                .optional()?)
        })
    }

    pub fn delete_schedule(&self, user_id: &str, id: &str) -> Result<bool> {
        self.with_connection(|conn| {
            Ok(conn.execute(
                "DELETE FROM schedules WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
            )? > 0)
        })
    }

    /// Adds one tool without rewriting settings a concurrent edit may change.
    pub fn allow_schedule_tool(&self, user_id: &str, id: &str, tool: &str) -> Result<()> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            let stored: Option<String> = transaction
                .query_row(
                    "SELECT allowed_tools FROM schedules WHERE id = ?1 AND user_id = ?2",
                    params![id, user_id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(stored) = stored {
                let mut tools: Vec<String> = serde_json::from_str(&stored).unwrap_or_default();
                if !tools.iter().any(|known| known == tool) {
                    tools.push(tool.to_string());
                }
                transaction.execute(
                    "UPDATE schedules SET allowed_tools = ?1, updated_at = ?2 WHERE id = ?3",
                    params![
                        serde_json::to_string(&tools)?,
                        Utc::now().timestamp_millis(),
                        id
                    ],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
    }

    pub fn due_schedules(&self, now: DateTime<Utc>) -> Result<Vec<Schedule>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_COLUMNS} FROM schedules
                 WHERE enabled = 1 AND next_run_at <= ?1 ORDER BY next_run_at, id"
            ))?;
            let rows = stmt.query_map(params![now.timestamp_millis()], map_schedule_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Records a due time and moves the schedule on in one transaction, so a
    /// crash can interrupt a run but never repeat it. `skip` records the due
    /// time without running it. Returns `None` when another caller claimed it.
    pub fn claim_due_run(
        &self,
        schedule: &Schedule,
        next_run_at: DateTime<Utc>,
        now: DateTime<Utc>,
        skip: Option<&str>,
    ) -> Result<Option<ScheduleRun>> {
        let Some(due_at) = schedule.next_run_at else {
            return Ok(None);
        };
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            let claimed = transaction.execute(
                "UPDATE schedules SET next_run_at = ?1
                 WHERE id = ?2 AND enabled = 1 AND next_run_at = ?3",
                params![
                    next_run_at.timestamp_millis(),
                    schedule.id,
                    due_at.timestamp_millis()
                ],
            )?;
            if claimed == 0 {
                return Ok(None);
            }
            let skip = if has_active_schedule_run(&transaction, &schedule.id)? {
                Some("The previous run was still active.")
            } else {
                skip
            };
            let mut run = ScheduleRun::new(&schedule.id, "time", "waiting", due_at);
            if let Some(reason) = skip {
                run.status = "skipped".to_string();
                run.finished_at = Some(now);
                run.error = Some(reason.to_string());
            }
            insert_schedule_run(&transaction, &run)?;
            transaction.commit()?;
            Ok(Some(run))
        })
    }

    /// Returns `None` when the schedule already has an active run.
    pub fn claim_manual_run(
        &self,
        schedule_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<ScheduleRun>> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            if has_active_schedule_run(&transaction, schedule_id)? {
                return Ok(None);
            }
            let run = ScheduleRun::new(schedule_id, "manual", "waiting", now);
            insert_schedule_run(&transaction, &run)?;
            transaction.commit()?;
            Ok(Some(run))
        })
    }

    pub fn start_schedule_run(&self, run_id: &str, now: DateTime<Utc>) -> Result<bool> {
        self.with_connection(|conn| {
            Ok(conn.execute(
                "UPDATE schedule_runs SET status = 'running', started_at = ?1
                 WHERE id = ?2 AND status = 'waiting'",
                params![now.timestamp_millis(), run_id],
            )? > 0)
        })
    }

    /// Returns false when the run is gone or already finished.
    pub fn finish_schedule_run(&self, run: &ScheduleRun) -> Result<bool> {
        self.with_connection(|conn| {
            Ok(conn.execute(
                "UPDATE schedule_runs SET status = ?1, finished_at = ?2, summary = ?3,
                     output = ?4, blocked_tools = ?5, error = ?6, cost_usd = ?7
                 WHERE id = ?8 AND status IN ('waiting', 'running')",
                params![
                    run.status,
                    run.finished_at.map(|time| time.timestamp_millis()),
                    run.summary,
                    run.output,
                    serde_json::to_string(&run.blocked_tools)?,
                    run.error,
                    run.cost_usd,
                    run.id,
                ],
            )? > 0)
        })
    }

    /// Newest first by when they were recorded: a late run has an old due time.
    pub fn list_schedule_runs(&self, schedule_id: &str, limit: usize) -> Result<Vec<ScheduleRun>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_RUN_COLUMNS} FROM schedule_runs WHERE schedule_id = ?1
                 ORDER BY rowid DESC LIMIT ?2"
            ))?;
            let rows =
                stmt.query_map(params![schedule_id, limit as i64], map_schedule_run_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn get_schedule_run(&self, run_id: &str) -> Result<Option<ScheduleRun>> {
        self.with_connection(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {SCHEDULE_RUN_COLUMNS} FROM schedule_runs WHERE id = ?1"),
                    params![run_id],
                    map_schedule_run_row,
                )
                .optional()?)
        })
    }

    /// Runs left active by a server that stopped, with their schedules.
    pub fn active_schedule_runs(&self) -> Result<Vec<(Schedule, ScheduleRun)>> {
        let runs: Vec<(String, ScheduleRun)> = self.with_connection(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_RUN_COLUMNS},
                     (SELECT user_id FROM schedules WHERE schedules.id = schedule_id)
                 FROM schedule_runs WHERE status IN ('waiting', 'running')"
            ))?;
            let rows = stmt.query_map([], |row| Ok((row.get(12)?, map_schedule_run_row(row)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        let mut active = Vec::new();
        for (user_id, run) in runs {
            if let Some(schedule) = self.get_schedule(&user_id, &run.schedule_id)? {
                active.push((schedule, run));
            }
        }
        Ok(active)
    }

    /// Replaces the unread entry with the same key, so repeats do not pile up.
    pub fn put_notification(&self, notification: &InboxNotification) -> Result<()> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            transaction.execute(
                "DELETE FROM notifications WHERE user_id = ?1 AND key = ?2 AND read_at IS NULL",
                params![notification.user_id, notification.key],
            )?;
            transaction.execute(
                "INSERT INTO notifications (id, user_id, source, source_id, run_id, key, level,
                     title, summary, body, created_at, read_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    notification.id,
                    notification.user_id,
                    notification.source,
                    notification.source_id,
                    notification.run_id,
                    notification.key,
                    notification.level,
                    notification.title,
                    notification.summary,
                    notification.body,
                    notification.created_at.timestamp_millis(),
                    notification.read_at.map(|time| time.timestamp_millis()),
                ],
            )?;
            transaction.commit()?;
            Ok(())
        })
    }

    pub fn list_notifications(&self, user_id: &str, limit: usize) -> Result<Vec<InboxNotification>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {NOTIFICATION_COLUMNS} FROM notifications WHERE user_id = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT ?2"
            ))?;
            let rows = stmt.query_map(params![user_id, limit as i64], map_notification_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn unread_notification_count(&self, user_id: &str) -> Result<usize> {
        self.with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND read_at IS NULL",
                params![user_id],
                |row| row.get::<_, i64>(0),
            )? as usize)
        })
    }

    pub fn get_notification(&self, user_id: &str, id: &str) -> Result<Option<InboxNotification>> {
        self.with_connection(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {NOTIFICATION_COLUMNS} FROM notifications
                         WHERE id = ?1 AND user_id = ?2"
                    ),
                    params![id, user_id],
                    map_notification_row,
                )
                .optional()?)
        })
    }

    /// Marks one entry read, or every entry when `id` is `None`.
    pub fn mark_notifications_read(&self, user_id: &str, id: Option<&str>) -> Result<usize> {
        self.with_connection(|conn| {
            Ok(conn.execute(
                "UPDATE notifications SET read_at = ?1
                 WHERE user_id = ?2 AND read_at IS NULL AND (?3 IS NULL OR id = ?3)",
                params![Utc::now().timestamp_millis(), user_id, id],
            )?)
        })
    }

    pub fn delete_notification(&self, user_id: &str, id: &str) -> Result<bool> {
        self.with_connection(|conn| {
            Ok(conn.execute(
                "DELETE FROM notifications WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
            )? > 0)
        })
    }

    /// Deletes finished runs and notifications older than `before`.
    pub fn purge_schedule_history(&self, before: DateTime<Utc>) -> Result<()> {
        self.with_connection(|conn| {
            conn.execute(
                "DELETE FROM schedule_runs WHERE finished_at < ?1",
                params![before.timestamp_millis()],
            )?;
            conn.execute(
                "DELETE FROM notifications WHERE created_at < ?1",
                params![before.timestamp_millis()],
            )?;
            Ok(())
        })
    }
}
