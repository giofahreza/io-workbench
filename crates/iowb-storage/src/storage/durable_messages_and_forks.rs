impl Storage {
    pub fn enqueue_chat_prompt(
        &self,
        user_id: &str,
        session_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<StoredQueuedChatPrompt> {
        self.enqueue_chat_prompt_with_action(user_id, session_id, request_id, payload, "queue")
            .map(|(record, _)| record)
    }

    pub fn begin_steer_chat_prompt(
        &self,
        user_id: &str,
        session_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<(StoredQueuedChatPrompt, bool)> {
        self.enqueue_chat_prompt_with_action(user_id, session_id, request_id, payload, "steer")
    }

    fn enqueue_chat_prompt_with_action(
        &self,
        user_id: &str,
        session_id: &str,
        request_id: &str,
        payload: &Value,
        action: &str,
    ) -> Result<(StoredQueuedChatPrompt, bool)> {
        let payload = serde_json::to_string(payload)?;
        let now = Utc::now().to_rfc3339();
        let initial_status = if action == "steer" { "steering" } else { "queued" };
        self.with_connection(|conn| {
            let inserted = conn.execute(
                r#"INSERT OR IGNORE INTO queued_chat_prompts
                   (request_id, user_id, session_id, payload, action, status, created_at, updated_at)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)"#,
                params![request_id, user_id, session_id, payload, action, initial_status, now],
            )? > 0;
            let record = conn.query_row(
                r#"SELECT request_id, user_id, session_id, payload, action, status, error, created_at, updated_at
                   FROM queued_chat_prompts WHERE request_id = ?1"#,
                params![request_id],
                queued_chat_prompt_from_row,
            )?;
            Ok((record, inserted))
        })
    }

    pub fn claim_next_queued_chat_prompt(
        &self,
        session_id: &str,
    ) -> Result<Option<StoredQueuedChatPrompt>> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let candidate = tx
                .query_row(
                    r#"SELECT request_id FROM queued_chat_prompts
                       WHERE session_id = ?1 AND action = 'queue' AND status = 'queued'
                       ORDER BY created_at ASC, rowid ASC LIMIT 1"#,
                    params![session_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let Some(request_id) = candidate else {
                tx.commit()?;
                return Ok(None);
            };
            let now = Utc::now().to_rfc3339();
            tx.execute(
                "UPDATE queued_chat_prompts SET status = 'dispatching', error = NULL, updated_at = ?1 WHERE request_id = ?2 AND status = 'queued'",
                params![now, request_id],
            )?;
            let record = tx.query_row(
                r#"SELECT request_id, user_id, session_id, payload, action, status, error, created_at, updated_at
                   FROM queued_chat_prompts WHERE request_id = ?1"#,
                params![request_id],
                queued_chat_prompt_from_row,
            )?;
            tx.commit()?;
            Ok(Some(record))
        })
    }

    pub fn update_queued_chat_prompt(
        &self,
        request_id: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            Ok(conn.execute(
                "UPDATE queued_chat_prompts SET status = ?1, error = ?2, updated_at = ?3 WHERE request_id = ?4",
                params![status, error, now, request_id],
            )? > 0)
        })
    }

    pub fn list_queued_chat_prompts(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Vec<StoredQueuedChatPrompt>> {
        self.with_connection(|conn| {
            let mut statement = conn.prepare(
                r#"SELECT request_id, user_id, session_id, payload, action, status, error, created_at, updated_at
                   FROM (
                   SELECT request_id, user_id, session_id, payload, action, status, error, created_at, updated_at, rowid
                   FROM queued_chat_prompts
                   WHERE user_id = ?1 AND session_id = ?2
                         AND status IN ('queued', 'dispatching', 'steering', 'steered', 'uncertain', 'failed', 'delivered')
                       ORDER BY created_at DESC, rowid DESC
                       LIMIT 50
                   )
                   ORDER BY created_at ASC, rowid ASC"#,
            )?;
            let rows = statement.query_map(params![user_id, session_id], queued_chat_prompt_from_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(StorageError::from)
        })
    }

    pub fn list_queued_chat_prompt_sessions(&self) -> Result<Vec<(String, String)>> {
        self.with_connection(|conn| {
            let mut statement = conn.prepare(
                "SELECT DISTINCT user_id, session_id FROM queued_chat_prompts WHERE action = 'queue' AND status IN ('queued', 'dispatching') ORDER BY user_id, session_id",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(StorageError::from)
        })
    }

    pub fn reset_dispatching_chat_prompts(&self) -> Result<usize> {
        self.with_connection(|conn| {
            let queued = conn.execute(
                "UPDATE queued_chat_prompts SET status = 'queued', updated_at = ?1 WHERE status = 'dispatching'",
                params![Utc::now().to_rfc3339()],
            )?;
            let uncertain = conn.execute(
                "UPDATE queued_chat_prompts SET status = 'uncertain', error = 'Steer outcome could not be confirmed after server restart; inspect the chat before retrying.', updated_at = ?1 WHERE action = 'steer' AND status = 'steering'",
                params![Utc::now().to_rfc3339()],
            )?;
            Ok(queued + uncertain)
        })
    }

    pub fn native_run_submission(&self, run_id: &str) -> Result<Option<(String, Option<String>)>> {
        self.with_connection(|conn| {
            conn.query_row("SELECT transport, native_turn_id FROM native_run_submissions WHERE run_id = ?1", params![run_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional().map_err(StorageError::from)
        })
    }

    pub fn record_native_run_submission(&self, run_id: &str, transport: &str, turn_id: Option<&str>) -> Result<()> {
        self.with_connection(|conn| {
            conn.execute("INSERT INTO native_run_submissions (run_id, transport, native_turn_id, created_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(run_id) DO UPDATE SET native_turn_id = COALESCE(excluded.native_turn_id, native_run_submissions.native_turn_id)", params![run_id, transport, turn_id, Utc::now().to_rfc3339()])?;
            Ok(())
        })
    }

    pub fn codex_run_submission(&self, run_id: &str) -> Result<Option<(String, Option<String>)>> {
        self.with_connection(|conn| {
            conn.query_row("SELECT run_id, native_turn_id FROM codex_run_submissions WHERE run_id = ?1",
                params![run_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional().map_err(StorageError::from)
        })
    }

    pub fn active_codex_turn_id_for_session(&self, session_id: &str) -> Result<Option<String>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"SELECT submission.native_turn_id
                   FROM durable_chat_runs AS run
                   JOIN codex_run_submissions AS submission ON submission.run_id = run.id
                   WHERE run.session_id = ?1
                     AND run.provider = 'codex'
                     AND run.status IN ('running', 'recovering')
                     AND submission.native_turn_id IS NOT NULL
                   ORDER BY run.created_at DESC, run.id DESC
                   LIMIT 1"#,
                params![session_id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(StorageError::from)
        })
    }

    pub fn record_codex_run_submission(&self, run_id: &str, native_turn_id: Option<&str>) -> Result<()> {
        self.with_connection(|conn| {
            conn.execute(
                "INSERT INTO codex_run_submissions (run_id, native_turn_id, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(run_id) DO UPDATE SET native_turn_id = COALESCE(excluded.native_turn_id, codex_run_submissions.native_turn_id)",
                params![run_id, native_turn_id, Utc::now().to_rfc3339()],
            )?;
            Ok(())
        })
    }

    pub fn reject_codex_run_before_acceptance(&self, run_id: &str, error: &str) -> Result<bool> {
        self.reject_native_run_before_acceptance(run_id, error)
    }

    pub fn reject_native_run_before_acceptance(&self, run_id: &str, error: &str) -> Result<bool> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let accepted: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM codex_run_submissions WHERE run_id = ?1 AND native_turn_id IS NOT NULL)", params![run_id], |row| row.get(0))?;
            let native_accepted: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM native_run_submissions WHERE run_id = ?1 AND native_turn_id IS NOT NULL)", params![run_id], |row| row.get(0))?;
            if accepted || native_accepted { return Ok(false); }
            let run: Option<(String, Option<String>)> = tx.query_row(
                "SELECT session_id, user_message_id FROM durable_chat_runs WHERE id = ?1 AND status IN ('running', 'recovering')",
                params![run_id], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            let Some((session_id, user_message_id)) = run else { return Ok(false); };
            let removed = tx.execute("DELETE FROM messages WHERE id = ?1 AND session_id = ?2 AND role = 'user'", params![user_message_id, session_id])?;
            let now = Utc::now().to_rfc3339();
            tx.execute("UPDATE durable_chat_runs SET status = 'rejected', last_error = ?2, updated_at = ?3, completed_at = ?3 WHERE id = ?1", params![run_id, error, now])?;
            tx.execute("UPDATE sessions SET active = 0, message_count = MAX(0, message_count - ?2) WHERE id = ?1", params![session_id, removed])?;
            tx.commit()?;
            Ok(true)
        })
    }

    pub fn get_durable_chat_run(&self, run_id: &str) -> Result<Option<StoredDurableChatRun>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                SELECT id, user_id, session_id, native_session_id, provider, prompt,
                       project_path, model, effort, mode, thinking, status, auto_resume,
                       resume_attempts, last_error, created_at, updated_at, recovered_at,
                       completed_at, user_message_id, native_before_turn_id, fast
                FROM durable_chat_runs
                WHERE id = ?1
                "#,
                params![run_id],
                map_durable_chat_run_row,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn update_durable_chat_run_native_session_id(
        &self,
        run_id: &str,
        native_session_id: Option<&str>,
    ) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            let changed = conn.execute(
                r#"
                UPDATE durable_chat_runs
                SET native_session_id = ?1, updated_at = ?2
                WHERE id = ?3 AND status IN ('running', 'recovering')
                "#,
                params![native_session_id, now, run_id],
            )?;
            Ok(changed > 0)
        })
    }

    /// Return resumable runs in oldest-first order. Runs which disabled
    /// automatic recovery, exhausted their retry allowance, or reached a
    /// terminal status are omitted.
    pub fn list_recoverable_durable_chat_runs(
        &self,
        max_resume_attempts: u32,
        limit: usize,
    ) -> Result<Vec<StoredDurableChatRun>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, user_id, session_id, native_session_id, provider, prompt,
                       project_path, model, effort, mode, thinking, status, auto_resume,
                       resume_attempts, last_error, created_at, updated_at, recovered_at,
                       completed_at, user_message_id, native_before_turn_id, fast
                FROM durable_chat_runs
                WHERE status IN ('running', 'recovering')
                  AND auto_resume = 1
                  AND resume_attempts < ?1
                ORDER BY created_at ASC, id ASC
                LIMIT ?2
                "#,
            )?;
            let rows = stmt.query_map(
                params![i64::from(max_resume_attempts), limit],
                map_durable_chat_run_row,
            )?;
            let mut runs = Vec::new();
            for row in rows {
                runs.push(row?);
            }
            Ok(runs)
        })
    }

    /// Return every non-terminal run, including runs which opted out of
    /// recovery or exhausted their retry budget. Startup reconciliation can
    /// use this to explicitly mark those rows interrupted. Runs owned by
    /// retired sessions are excluded: they are never recovered.
    pub fn list_active_durable_chat_runs(&self) -> Result<Vec<StoredDurableChatRun>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, user_id, session_id, native_session_id, provider, prompt,
                       project_path, model, effort, mode, thinking, status, auto_resume,
                       resume_attempts, last_error, created_at, updated_at, recovered_at,
                       completed_at, user_message_id, native_before_turn_id, fast
                FROM durable_chat_runs
                WHERE status IN ('running', 'recovering')
                ORDER BY created_at ASC, id ASC
                "#,
            )?;
            let rows = stmt.query_map([], map_durable_chat_run_row)?;
            let mut runs = Vec::new();
            for row in rows {
                runs.push(row?);
            }
            Ok(runs)
        })
    }

    /// Atomically claim a run for recovery and increment its attempt count.
    /// Returns `None` if another server already made the run terminal, recovery
    /// is disabled, or the configured attempt limit has been reached.
    pub fn mark_durable_chat_run_recovering(
        &self,
        run_id: &str,
        max_resume_attempts: u32,
    ) -> Result<Option<StoredDurableChatRun>> {
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                UPDATE durable_chat_runs
                SET status = 'recovering',
                    resume_attempts = resume_attempts + 1,
                    last_error = NULL,
                    recovered_at = ?1,
                    updated_at = ?1
                WHERE id = ?2
                  AND status IN ('running', 'recovering')
                  AND auto_resume = 1
                  AND resume_attempts < ?3
                RETURNING id, user_id, session_id, native_session_id, provider, prompt,
                          project_path, model, effort, mode, thinking, status, auto_resume,
                          resume_attempts, last_error, created_at, updated_at, recovered_at,
                          completed_at, user_message_id, native_before_turn_id, fast
                "#,
                params![now, run_id, i64::from(max_resume_attempts)],
                map_durable_chat_run_row,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    /// Mark any run terminal. `status` is kept open-ended for provider-specific
    /// outcomes such as `completed`, `aborted`, `failed`, or `interrupted`.
    pub fn mark_durable_chat_run_terminal(
        &self,
        run_id: &str,
        status: &str,
        last_error: Option<&str>,
    ) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            let changed = conn.execute(
                r#"
                UPDATE durable_chat_runs
                SET status = ?1,
                    last_error = CASE
                        WHEN ?2 = 'provider run failed'
                             AND last_error IS NOT NULL
                             AND TRIM(last_error) <> ''
                        THEN last_error
                        ELSE ?2
                    END,
                    updated_at = ?3,
                    completed_at = ?3
                WHERE id = ?4
                "#,
                params![status, last_error, now, run_id],
            )?;
            Ok(changed > 0)
        })
    }

    pub fn mark_durable_chat_run_completed(&self, run_id: &str) -> Result<bool> {
        self.mark_durable_chat_run_terminal(run_id, "completed", None)
    }

    pub fn mark_durable_chat_run_interrupted(
        &self,
        run_id: &str,
        error: Option<&str>,
    ) -> Result<bool> {
        self.mark_durable_chat_run_terminal(run_id, "interrupted", error)
    }

    pub fn mark_durable_chat_run_failed(&self, run_id: &str, error: &str) -> Result<bool> {
        self.mark_durable_chat_run_terminal(run_id, "failed", Some(error))
    }

    pub fn update_durable_chat_run_error(&self, run_id: &str, error: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            let changed = conn.execute(
                "UPDATE durable_chat_runs SET last_error = ?1, updated_at = ?2 WHERE id = ?3",
                params![error, now, run_id],
            )?;
            Ok(changed > 0)
        })
    }

    pub fn append_message(&self, session_id: &str, message: &ChatMessage) -> Result<()> {
        self.with_connection(|conn| insert_message_conn(conn, session_id, message))
    }

    /// Save an error and (for a rejected send) its retry draft atomically.
    /// Stable message IDs make redelivery idempotent. Existing session routing
    /// and newer nonempty drafts must never be overwritten by an error.
    pub fn persist_chat_error(
        &self,
        session: &SessionSummary,
        message: &ChatMessage,
        draft: Option<(&str, &str)>,
    ) -> Result<()> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
                params![session.id], |row| row.get(0),
            )?;
            if !exists {
                upsert_session_conn(&tx, session)?;
            }
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO messages (id, session_id, role, content, timestamp, metadata) VALUES (?1, ?2, 'system', ?3, ?4, ?5)",
                params![message.id, session.id, message.content, message.timestamp.to_rfc3339(), serde_json::to_string(&message.metadata)?],
            )?;
            if inserted > 0 {
                tx.execute(
                    "UPDATE sessions SET message_count = (SELECT COUNT(*) FROM messages WHERE session_id = ?1), last_activity = MAX(last_activity, ?2) WHERE id = ?1",
                    params![session.id, message.timestamp.to_rfc3339()],
                )?;
                if let Some((user_id, content)) = draft {
                    tx.execute(
                        "INSERT INTO session_drafts (user_id, session_id, content, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(user_id, session_id) DO UPDATE SET content = excluded.content, updated_at = excluded.updated_at WHERE trim(session_drafts.content) = ''",
                        params![user_id, session.id, content, message.timestamp.to_rfc3339()],
                    )?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn materialize_session_messages(
        &self,
        session_id: &str,
        messages: &[ChatMessage],
    ) -> Result<usize> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            let mut inserted = 0usize;
            for message in messages {
                inserted += transaction.execute(
                    r#"
                    INSERT OR IGNORE INTO messages (
                        id, session_id, role, content, timestamp, metadata
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                    "#,
                    params![
                        message.id,
                        session_id,
                        role_to_str(message.role),
                        message.content,
                        message.timestamp.to_rfc3339(),
                        serde_json::to_string(&message.metadata)?,
                    ],
                )?;
            }
            transaction.execute(
                r#"
                UPDATE sessions
                SET message_count = (
                    SELECT COUNT(*) FROM messages WHERE session_id = ?1
                )
                WHERE id = ?1
                "#,
                params![session_id],
            )?;
            transaction.commit()?;
            Ok(inserted)
        })
    }

    pub fn replace_session_messages(
        &self,
        session_id: &str,
        messages: &[ChatMessage],
    ) -> Result<usize> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            transaction.execute(
                "DELETE FROM messages WHERE session_id = ?1",
                params![session_id],
            )?;
            let mut inserted = 0usize;
            for message in messages {
                insert_message_conn(&transaction, session_id, message)?;
                inserted += 1;
            }
            transaction.execute(
                r#"
                UPDATE sessions
                SET message_count = (
                    SELECT COUNT(*) FROM messages WHERE session_id = ?1
                )
                WHERE id = ?1
                "#,
                params![session_id],
            )?;
            transaction.commit()?;
            Ok(inserted)
        })
    }

    /// Patch the JSON metadata column for an existing message. Pass `Value::Null`
    /// to clear the metadata back to its default. Used by the chat session
    /// manager to stamp per-turn footer info (cli, model, sentAt, tokenUsage…)
    /// onto the user prompt and assistant reply rows so the UI can re-render
    /// them after a refresh or session switch.
    pub fn update_message_metadata(
        &self,
        session_id: &str,
        message_id: &str,
        metadata: Value,
    ) -> Result<bool> {
        self.with_connection(|conn| {
            let updated = conn.execute(
                r#"
                UPDATE messages
                SET metadata = ?1
                WHERE session_id = ?2 AND id = ?3
                "#,
                params![serde_json::to_string(&metadata)?, session_id, message_id,],
            )?;
            Ok(updated > 0)
        })
    }

    pub fn merge_message_metadata(
        &self,
        session_id: &str,
        message_id: &str,
        metadata: Value,
    ) -> Result<bool> {
        self.with_connection(|conn| {
            let current = conn
                .query_row(
                    r#"
                    SELECT metadata
                    FROM messages
                    WHERE session_id = ?1 AND id = ?2
                    "#,
                    params![session_id, message_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let Some(current) = current else {
                return Ok(false);
            };
            let mut merged = serde_json::from_str::<Value>(&current)
                .unwrap_or_else(|_| Value::Object(Default::default()));
            merge_metadata_patch(&mut merged, metadata);
            let updated = conn.execute(
                r#"
                UPDATE messages
                SET metadata = ?1
                WHERE session_id = ?2 AND id = ?3
                "#,
                params![serde_json::to_string(&merged)?, session_id, message_id],
            )?;
            Ok(updated > 0)
        })
    }

    /// Return the most recent assistant message id for a session so callers can
    /// patch its metadata once the streaming response is finished without
    /// having to look up the row themselves.
    pub fn latest_assistant_message_id(&self, session_id: &str) -> Result<Option<String>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id FROM messages
                WHERE session_id = ?1 AND role = 'assistant'
                ORDER BY timestamp DESC, id DESC
                LIMIT 1
                "#,
            )?;
            let mut rows = stmt.query(params![session_id])?;
            if let Some(row) = rows.next()? {
                Ok(Some(row.get(0)?))
            } else {
                Ok(None)
            }
        })
    }

    /// Return the most recent user message id for a session. Used to stamp
    /// the "sent at" / cli / model footer onto the freshly-persisted prompt
    /// row after the agent context has been attached.
    pub fn latest_user_message_id(&self, session_id: &str) -> Result<Option<String>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id FROM messages
                WHERE session_id = ?1 AND role = 'user'
                ORDER BY timestamp DESC, id DESC
                LIMIT 1
                "#,
            )?;
            let mut rows = stmt.query(params![session_id])?;
            if let Some(row) = rows.next()? {
                Ok(Some(row.get(0)?))
            } else {
                Ok(None)
            }
        })
    }

    pub fn latest_user_message_content(&self, session_id: &str) -> Result<Option<String>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                SELECT content FROM messages
                WHERE session_id = ?1 AND role = 'user'
                ORDER BY timestamp DESC, id DESC
                LIMIT 1
                "#,
                params![session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn message_by_id(&self, session_id: &str, message_id: &str) -> Result<Option<ChatMessage>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                SELECT id, role, content, timestamp, metadata
                FROM messages
                WHERE session_id = ?1 AND id = ?2
                "#,
                params![session_id, message_id],
                |row| {
                    let metadata_raw: String = row.get(4)?;
                    Ok(ChatMessage {
                        id: row.get(0)?,
                        role: parse_role(&row.get::<_, String>(1)?),
                        content: row.get(2)?,
                        timestamp: parse_time_sql(row.get::<_, String>(3)?)?,
                        metadata: serde_json::from_str(&metadata_raw).unwrap_or(Value::Null),
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn get_session_draft(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<SessionDraftResponse> {
        self.with_connection(|conn| {
            let row = conn
                .query_row(
                    r#"
                    SELECT content, updated_at
                    FROM session_drafts
                    WHERE user_id = ?1 AND session_id = ?2
                    "#,
                    params![user_id, session_id],
                    |row| {
                        let updated_at = parse_time_sql(row.get::<_, String>(1)?)?;
                        Ok((row.get::<_, String>(0)?, updated_at))
                    },
                )
                .optional()?;
            let row = match row {
                Some(row) => Some(row),
                None => conn
                    .query_row(
                        r#"
                        SELECT content, updated_at
                        FROM external_session_drafts
                        WHERE user_id = ?1 AND session_id = ?2
                        "#,
                        params![user_id, session_id],
                        |row| {
                            let updated_at = parse_time_sql(row.get::<_, String>(1)?)?;
                            Ok((row.get::<_, String>(0)?, updated_at))
                        },
                    )
                    .optional()?,
            };
            Ok(match row {
                Some((content, updated_at)) => SessionDraftResponse {
                    session_id: session_id.to_string(),
                    content,
                    updated_at: Some(updated_at),
                },
                None => SessionDraftResponse {
                    session_id: session_id.to_string(),
                    content: String::new(),
                    updated_at: None,
                },
            })
        })
    }

    pub fn set_session_draft(
        &self,
        user_id: &str,
        session_id: &str,
        content: &str,
    ) -> Result<SessionDraftResponse> {
        let now = Utc::now();
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            let is_internal_session = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
                params![session_id],
                |row| row.get::<_, bool>(0),
            )?;
            if is_internal_session {
                transaction.execute(
                    r#"
                    INSERT INTO session_drafts (user_id, session_id, content, updated_at)
                    VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT(user_id, session_id) DO UPDATE SET
                        content = excluded.content,
                        updated_at = excluded.updated_at
                    "#,
                    params![user_id, session_id, content, now.to_rfc3339()],
                )?;
                transaction.execute(
                    "DELETE FROM external_session_drafts WHERE user_id = ?1 AND session_id = ?2",
                    params![user_id, session_id],
                )?;
            } else {
                transaction.execute(
                    r#"
                    INSERT INTO external_session_drafts (user_id, session_id, content, updated_at)
                    VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT(user_id, session_id) DO UPDATE SET
                        content = excluded.content,
                        updated_at = excluded.updated_at
                    "#,
                    params![user_id, session_id, content, now.to_rfc3339()],
                )?;
            }
            transaction.commit()?;
            Ok(SessionDraftResponse {
                session_id: session_id.to_string(),
                content: content.to_string(),
                updated_at: Some(now),
            })
        })
    }

    pub fn delete_session_draft(&self, user_id: &str, session_id: &str) -> Result<()> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            transaction.execute(
                "DELETE FROM session_drafts WHERE user_id = ?1 AND session_id = ?2",
                params![user_id, session_id],
            )?;
            transaction.execute(
                "DELETE FROM external_session_drafts WHERE user_id = ?1 AND session_id = ?2",
                params![user_id, session_id],
            )?;
            transaction.commit()?;
            Ok(())
        })
    }

    pub fn upsert_fcm_token(
        &self,
        user_id: &str,
        token: &str,
        platform: Option<&str>,
        device_id: Option<&str>,
        app_id: Option<&str>,
    ) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            conn.execute(
                r#"
                INSERT INTO fcm_device_tokens (
                    token, user_id, platform, device_id, app_id,
                    created_at, updated_at, last_seen_at
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6)
                ON CONFLICT(token) DO UPDATE SET
                    user_id = excluded.user_id,
                    platform = excluded.platform,
                    device_id = excluded.device_id,
                    app_id = excluded.app_id,
                    updated_at = excluded.updated_at,
                    last_seen_at = excluded.last_seen_at
                "#,
                params![token, user_id, platform, device_id, app_id, now],
            )?;
            self.count_fcm_tokens_for_user_conn(conn, user_id)
        })
    }

    pub fn delete_fcm_token(&self, user_id: &str, token: &str) -> Result<usize> {
        self.with_connection(|conn| {
            conn.execute(
                "DELETE FROM fcm_device_tokens WHERE user_id = ?1 AND token = ?2",
                params![user_id, token],
            )?;
            self.count_fcm_tokens_for_user_conn(conn, user_id)
        })
    }

    pub fn list_fcm_tokens_for_user(&self, user_id: &str) -> Result<Vec<StoredFcmToken>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT token, user_id, platform, device_id, app_id,
                       created_at, updated_at, last_seen_at
                FROM fcm_device_tokens
                WHERE user_id = ?1
                ORDER BY updated_at DESC
                "#,
            )?;
            let rows = stmt.query_map(params![user_id], map_fcm_token_row)?;
            let mut tokens = Vec::new();
            for row in rows {
                tokens.push(row?);
            }
            Ok(tokens)
        })
    }

    pub fn list_all_fcm_tokens(&self) -> Result<Vec<StoredFcmToken>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT token, user_id, platform, device_id, app_id,
                       created_at, updated_at, last_seen_at
                FROM fcm_device_tokens
                ORDER BY updated_at DESC
                "#,
            )?;
            let rows = stmt.query_map([], map_fcm_token_row)?;
            let mut tokens = Vec::new();
            for row in rows {
                tokens.push(row?);
            }
            Ok(tokens)
        })
    }

    pub fn latest_durable_chat_run_for_session(
        &self,
        session_id: &str,
    ) -> Result<Option<StoredDurableChatRun>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                SELECT id, user_id, session_id, native_session_id, provider, prompt,
                       project_path, model, effort, mode, thinking, status, auto_resume,
                       resume_attempts, last_error, created_at, updated_at, recovered_at,
                       completed_at, user_message_id, native_before_turn_id, fast
                FROM durable_chat_runs
                WHERE session_id = ?1
                ORDER BY created_at DESC, id DESC
                LIMIT 1
                "#,
                params![session_id],
                map_durable_chat_run_row,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn durable_chat_run_for_user_message(
        &self,
        session_id: &str,
        user_message_id: &str,
    ) -> Result<Option<StoredDurableChatRun>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                SELECT id, user_id, session_id, native_session_id, provider, prompt,
                       project_path, model, effort, mode, thinking, status, auto_resume,
                       resume_attempts, last_error, created_at, updated_at, recovered_at,
                       completed_at, user_message_id, native_before_turn_id, fast
                FROM durable_chat_runs
                WHERE session_id = ?1 AND user_message_id = ?2
                ORDER BY created_at DESC, id DESC
                LIMIT 1
                "#,
                params![session_id, user_message_id],
                map_durable_chat_run_row,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn get_session_fork(
        &self,
        user_id: &str,
        source_session_id: &str,
        request_id: &str,
    ) -> Result<Option<StoredSessionFork>> {
        self.with_connection(|conn| {
            conn.query_row(
                r#"
                SELECT before_message_id, destination_session_id, replaces_source
                FROM session_forks
                WHERE user_id = ?1 AND source_session_id = ?2 AND request_id = ?3
                "#,
                params![user_id, source_session_id, request_id],
                |row| {
                    Ok(StoredSessionFork {
                        before_message_id: row.get(0)?,
                        destination_session_id: row.get(1)?,
                        replaces_source: row.get::<_, i64>(2)? != 0,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn is_session_fork_destination(&self, session_id: &str) -> Result<bool> {
        self.with_connection(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM session_forks WHERE destination_session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )?;
            Ok(count > 0)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_session_fork(
        &self,
        user_id: &str,
        source_session_id: &str,
        before_message_id: &str,
        request_id: &str,
        destination: &SessionSummary,
        messages: &[ChatMessage],
        draft: &str,
        require_source_inactive: bool,
        replaces_source: bool,
    ) -> Result<CreateSessionForkOutcome> {
        self.with_connection(|conn| {
            let transaction = conn.unchecked_transaction()?;
            let existing = transaction
                .query_row(
                    r#"
                    SELECT before_message_id, destination_session_id, replaces_source
                    FROM session_forks
                    WHERE user_id = ?1 AND source_session_id = ?2 AND request_id = ?3
                    "#,
                    params![user_id, source_session_id, request_id],
                    |row| {
                        Ok(StoredSessionFork {
                            before_message_id: row.get(0)?,
                            destination_session_id: row.get(1)?,
                            replaces_source: row.get::<_, i64>(2)? != 0,
                        })
                    },
                )
                .optional()?;
            if let Some(existing) = existing {
                return Ok(CreateSessionForkOutcome::Existing(existing));
            }

            if require_source_inactive {
                let source_active = transaction
                    .query_row(
                        "SELECT active FROM sessions WHERE id = ?1",
                        params![source_session_id],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?;
                if source_active == Some(1) {
                    return Ok(CreateSessionForkOutcome::SourceActive);
                }
            }

            upsert_session_conn(&transaction, destination)?;
            for message in messages {
                insert_message_conn(&transaction, &destination.id, message)?;
            }
            let now = Utc::now().to_rfc3339();
            let usage_baseline = fork_usage_baseline_conn(
                &transaction,
                source_session_id,
                before_message_id,
                destination,
                messages,
            )?;
            transaction.execute(
                r#"
                INSERT INTO session_usage_baselines (
                    session_id, source_session_id, before_message_id,
                    total_tokens, input_tokens, output_tokens,
                    cache_creation_tokens, cache_read_tokens, reasoning_tokens,
                    cost_usd, partial_attempts, missing_attempts, created_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13
                )
                "#,
                params![
                    destination.id,
                    source_session_id,
                    before_message_id,
                    usage_baseline.total as i64,
                    usage_baseline.input as i64,
                    usage_baseline.output as i64,
                    usage_baseline.cache_creation as i64,
                    usage_baseline.cache_read as i64,
                    usage_baseline.reasoning as i64,
                    usage_baseline.cost_usd,
                    usage_baseline.partial_attempts as i64,
                    usage_baseline.missing_attempts as i64,
                    now,
                ],
            )?;
            transaction.execute(
                r#"
                INSERT INTO session_drafts (user_id, session_id, content, updated_at)
                VALUES (?1, ?2, ?3, ?4)
                "#,
                params![user_id, destination.id, draft, now],
            )?;
            transaction.execute(
                r#"
                INSERT INTO session_forks (
                    user_id, source_session_id, before_message_id, request_id,
                    destination_session_id, replaces_source, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                "#,
                params![
                    user_id,
                    source_session_id,
                    before_message_id,
                    request_id,
                    destination.id,
                    i64::from(replaces_source),
                    now,
                ],
            )?;
            transaction.commit()?;
            Ok(CreateSessionForkOutcome::Created)
        })
    }

}

fn queued_chat_prompt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredQueuedChatPrompt> {
    let payload: String = row.get(3)?;
    Ok(StoredQueuedChatPrompt {
        request_id: row.get(0)?,
        user_id: row.get(1)?,
        session_id: row.get(2)?,
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
        action: row.get(4)?,
        status: row.get(5)?,
        error: row.get(6)?,
        created_at: parse_time_sql(row.get(7)?)?,
        updated_at: parse_time_sql(row.get(8)?)?,
    })
}
