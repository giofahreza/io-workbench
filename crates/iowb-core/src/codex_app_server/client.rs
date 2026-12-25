impl CodexAppServerClient {
    pub(crate) async fn list_skills(&self, cwd: &std::path::Path) -> Result<Value> {
        self.request(
            "skills/list",
            json!({"cwds": [cwd], "forceReload": true}),
            None,
        )
        .await
    }

    pub(crate) async fn list_mcp_status(&self) -> Result<Value> {
        self.request(
            "mcpServerStatus/list",
            json!({"detail": "toolsAndAuthOnly"}),
            None,
        )
        .await
    }

    pub(crate) async fn start_thread_for_goal(
        &self,
        params: Value,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<String> {
        let result = self.request("thread/start", params, launch_options).await?;
        result
            .pointer("/thread/id")
            .or_else(|| result.get("threadId"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    "Codex app-server started a goal thread without returning its id".into(),
                )
            })
    }

    pub(crate) async fn get_thread_goal(
        &self,
        thread_id: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
        gateway_runtime_key: Option<&str>,
    ) -> Result<Option<Value>> {
        if let Some(key) = gateway_runtime_key {
            if let Some(result) = self
                .request_on_gateway_goal_runtime(
                    key,
                    "thread/goal/get",
                    json!({"threadId": thread_id}),
                )
                .await
            {
                let goal = goal_from_result(&result?)?;
                if goal
                    .as_ref()
                    .is_some_and(|goal| goal_status(goal) != Some("active"))
                {
                    self.stop_gateway_goal_runtime(key).await;
                }
                return Ok(goal);
            }
            let (result, _) = self
                .gateway_goal_request_and_retain(
                    key,
                    thread_id,
                    "thread/goal/get",
                    json!({"threadId": thread_id}),
                    launch_options,
                )
                .await?;
            return goal_from_result(&result);
        }
        let result = self
            .request_with_experimental_api(
                "thread/goal/get",
                json!({"threadId": thread_id}),
                launch_options,
                true,
            )
            .await?;
        Ok(result.get("goal").filter(|goal| !goal.is_null()).cloned())
    }

    pub(crate) async fn set_thread_goal(
        &self,
        thread_id: &str,
        objective: Option<&str>,
        status: Option<&str>,
        token_budget: Option<i64>,
        launch_options: Option<&CodexAppServerLaunchOptions>,
        gateway_runtime_key: Option<&str>,
    ) -> Result<Value> {
        let mut params = json!({"threadId": thread_id});
        if let Some(objective) = objective {
            params["objective"] = json!(objective);
        }
        if let Some(status) = status {
            params["status"] = json!(status);
        }
        if let Some(token_budget) = token_budget {
            params["tokenBudget"] = json!(token_budget);
        }
        if let Some(key) = gateway_runtime_key {
            if let Some(result) = self
                .request_on_gateway_goal_runtime(key, "thread/goal/set", params.clone())
                .await
            {
                let goal = goal_from_set_result(&result?)?;
                if goal_status(&goal) != Some("active") {
                    self.stop_gateway_goal_runtime(key).await;
                }
                return Ok(goal);
            }
            let (result, retained) = self
                .gateway_goal_request_and_retain(
                    key,
                    thread_id,
                    "thread/goal/set",
                    params,
                    launch_options,
                )
                .await?;
            if !retained {
                self.stop_gateway_goal_runtime(key).await;
            }
            return goal_from_set_result(&result);
        }
        let result = self
            .request_with_experimental_api("thread/goal/set", params, launch_options, true)
            .await?;
        result.get("goal").cloned().ok_or_else(|| {
            CoreError::InvalidInput(
                "Codex app-server updated a goal without returning its state".into(),
            )
        })
    }

    pub(crate) async fn clear_thread_goal(
        &self,
        thread_id: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
        gateway_runtime_key: Option<&str>,
    ) -> Result<bool> {
        if let Some(key) = gateway_runtime_key {
            if let Some(result) = self
                .request_on_gateway_goal_runtime(
                    key,
                    "thread/goal/clear",
                    json!({"threadId": thread_id}),
                )
                .await
            {
                let cleared = goal_cleared_result(&result?)?;
                self.stop_gateway_goal_runtime(key).await;
                return Ok(cleared);
            }
            let result = self
                .request_with_experimental_api(
                    "thread/goal/clear",
                    json!({"threadId": thread_id}),
                    launch_options,
                    true,
                )
                .await?;
            let cleared = goal_cleared_result(&result)?;
            self.stop_gateway_goal_runtime(key).await;
            return Ok(cleared);
        }
        let result = self
            .request_with_experimental_api(
                "thread/goal/clear",
                json!({"threadId": thread_id}),
                launch_options,
                true,
            )
            .await?;
        result
            .get("cleared")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    "Codex app-server cleared a goal without confirming the result".into(),
                )
            })
    }

    pub(crate) fn new(command: impl Into<OsString>, request_timeout: Duration) -> Self {
        Self {
            command: command.into(),
            request_timeout,
            gateway_goal_runtimes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn request_on_gateway_goal_runtime(
        &self,
        key: &str,
        method: &str,
        params: Value,
    ) -> Option<Result<Value>> {
        let sender = {
            let mut runtimes = self.gateway_goal_runtimes.lock().await;
            if runtimes
                .get(key)
                .is_some_and(|runtime| runtime.task.as_ref().is_none_or(|task| task.is_finished()))
            {
                runtimes.remove(key);
            }
            runtimes.get(key).map(|runtime| runtime.requests.clone())
        }?;
        let (response, receive) = oneshot::channel();
        if sender
            .send(GatewayGoalRuntimeRequest {
                method: method.to_string(),
                params,
                response,
            })
            .await
            .is_err()
        {
            self.stop_gateway_goal_runtime(key).await;
            return None;
        }
        let response = match timeout(self.request_timeout, receive).await {
            Err(_) => Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Codex app-server goal request timed out after {} ms",
                    self.request_timeout.as_millis()
                ),
            ))),
            Ok(Err(_)) => Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Codex Gateway goal process stopped before replying",
            ))),
            Ok(Ok(response)) => response,
        };
        Some(response)
    }

    async fn gateway_goal_request_and_retain(
        &self,
        key: &str,
        thread_id: &str,
        method: &str,
        params: Value,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<(Value, bool)> {
        let launch_options = launch_options.cloned().unwrap_or_default();
        if launch_options.transport != CodexAppServerTransport::Stdio
            || !launch_options
                .env
                .iter()
                .any(|(name, _)| name == "IOWB_IO_GATEWAY_API_KEY")
            || !launch_options
                .args
                .iter()
                .any(|arg| arg == "model_provider=iowb_gateway")
        {
            return Err(CoreError::InvalidInput(
                "Persistent Codex goals require the selected IO Gateway configuration.".into(),
            ));
        }

        let (mut connection, mut stdin, mut lines) = self
            .connect(&launch_options, "Gateway goal runtime")
            .await?;
        let stderr = connection.stderr.clone();
        let result = timeout(self.request_timeout, async {
            write_json_line(
                &mut stdin,
                &json!({
                    "method": "initialize",
                    "id": 1,
                    "params": {
                        "clientInfo": {
                            "name": "io_workbench",
                            "title": "io_workbench",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": {
                            "experimentalApi": true,
                            "optOutNotificationMethods": ["thread/started"],
                        },
                    },
                }),
            )
            .await?;
            let initialized = read_gateway_goal_response(&mut stdin, &mut lines, 1).await?;
            if connection.shared {
                validate_shared_codex_home(&initialized, launch_options.codex_home.as_deref())?;
            }
            write_json_line(&mut stdin, &json!({ "method": "initialized" })).await?;

            write_json_line(
                &mut stdin,
                &json!({
                    "method": "thread/resume",
                    "id": 2,
                    "params": { "threadId": thread_id, "excludeTurns": true },
                }),
            )
            .await?;
            let _ = read_gateway_goal_response(&mut stdin, &mut lines, 2).await?;

            write_json_line(
                &mut stdin,
                &json!({ "method": method, "id": 3, "params": params }),
            )
            .await?;
            read_gateway_goal_response(&mut stdin, &mut lines, 3).await
        })
        .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Codex Gateway goal setup timed out after {} ms",
                    self.request_timeout.as_millis()
                ),
            ))),
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                log_captured_stderr(&stderr, "Gateway goal runtime setup").await;
                let _ = stdin.shutdown().await;
                connection.close().await;
                return Err(error);
            }
        };
        let retain = result
            .get("goal")
            .and_then(|goal| goal.get("status"))
            .and_then(Value::as_str)
            == Some("active");
        if retain {
            self.spawn_gateway_goal_runtime(key, thread_id.to_string(), connection, stdin, lines)
                .await;
        } else {
            let _ = stdin.shutdown().await;
            connection.close().await;
        }
        Ok((result, retain))
    }

    async fn spawn_gateway_goal_runtime(
        &self,
        key: &str,
        thread_id: String,
        connection: AppServerConnection,
        stdin: AppServerWriter,
        lines: AppServerLines,
    ) {
        self.stop_gateway_goal_runtime(key).await;
        let (requests, requests_rx) = mpsc::channel(8);
        let (shutdown, shutdown_rx) = oneshot::channel();
        let request_timeout = self.request_timeout;
        let task = tokio::spawn(async move {
            run_gateway_goal_runtime(
                connection,
                stdin,
                lines,
                thread_id,
                requests_rx,
                shutdown_rx,
                request_timeout,
            )
            .await;
        });
        self.gateway_goal_runtimes.lock().await.insert(
            key.to_string(),
            GatewayGoalRuntime {
                requests,
                shutdown: Some(shutdown),
                task: Some(task),
            },
        );
    }

    async fn stop_gateway_goal_runtime(&self, key: &str) {
        let Some(mut runtime) = self.gateway_goal_runtimes.lock().await.remove(key) else {
            return;
        };
        if let Some(shutdown) = runtime.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = runtime.task.take() {
            let _ = timeout(Duration::from_secs(2), task).await;
        }
    }

    pub(crate) async fn read_thread(&self, thread_id: &str) -> Result<CodexThreadSnapshot> {
        self.read_thread_with_options(thread_id, None).await
    }

    pub(crate) async fn read_thread_with_options(
        &self,
        thread_id: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<CodexThreadSnapshot> {
        let result = self
            .request(
                "thread/read",
                json!({"threadId": thread_id}),
                launch_options,
            )
            .await?;
        let id = parse_thread_id(&result)?;
        if id != thread_id {
            return Err(CoreError::Conflict(
                "Codex thread/read returned a different thread id".into(),
            ));
        }
        let turns = match self
            .list_thread_history(
                "thread/turns/list",
                json!({
                    "threadId": thread_id,
                    "limit": 100,
                    "sortDirection": "asc",
                    "itemsView": "notLoaded",
                }),
                launch_options,
            )
            .await
        {
            Ok(turns) => turns,
            Err(error) if codex_app_server_method_not_supported(&error) => {
                return self
                    .read_thread_with_embedded_turns(thread_id, launch_options)
                    .await;
            }
            Err(error) => return Err(error),
        };
        let items = match self
            .list_thread_history(
                "thread/items/list",
                json!({
                    "threadId": thread_id,
                    "limit": 100,
                    "sortDirection": "asc",
                }),
                launch_options,
            )
            .await
        {
            Ok(items) => items,
            Err(error) if codex_app_server_method_not_supported(&error) => {
                return self
                    .read_thread_with_embedded_turns(thread_id, launch_options)
                    .await;
            }
            Err(error) => return Err(error),
        };
        parse_thread_snapshot(id, &turns, &items)
    }

    async fn read_thread_with_embedded_turns(
        &self,
        thread_id: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<CodexThreadSnapshot> {
        let result = self
            .request(
                "thread/read",
                json!({"threadId": thread_id, "includeTurns": true}),
                launch_options,
            )
            .await?;
        let id = parse_thread_id(&result)?;
        if id != thread_id {
            return Err(CoreError::Conflict(
                "Codex thread/read returned a different thread id".into(),
            ));
        }
        let turns = result
            .pointer("/thread/turns")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    "Codex thread/read response omitted turns when includeTurns was requested".into(),
                )
            })?;
        parse_thread_snapshot_with_embedded_items(id, turns)
    }

    async fn list_thread_history(
        &self,
        method: &str,
        base_params: Value,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<Vec<Value>> {
        let mut data = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        loop {
            let mut params = base_params.clone();
            if let Some(cursor) = cursor.as_deref() {
                params["cursor"] = json!(cursor);
            }
            let result = self.request(method, params, launch_options).await?;
            let page = result
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    CoreError::InvalidInput(format!(
                        "Codex {method} response omitted its data page"
                    ))
                })?;
            data.extend(page.iter().cloned());
            let Some(next_cursor) = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                break;
            };
            if !seen_cursors.insert(next_cursor.clone()) {
                return Err(CoreError::InvalidInput(format!(
                    "Codex {method} repeated a pagination cursor"
                )));
            }
            cursor = Some(next_cursor);
        }
        Ok(data)
    }

    pub(crate) async fn fork_thread(&self, thread_id: &str, last_turn_id: &str) -> Result<String> {
        self.fork_thread_with_options(thread_id, last_turn_id, None)
            .await
    }

    pub(crate) async fn steer_active_turn_with_options(
        &self,
        thread_id: &str,
        expected_turn_id: &str,
        request_id: &str,
        prompt: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<()> {
        let launch_options = launch_options.cloned().unwrap_or_default();
        let (mut connection, mut stdin, mut lines) =
            self.connect(&launch_options, "steer active turn").await?;
        let stderr = connection.stderr.clone();

        let result = timeout(self.request_timeout, async {
            write_json_line(
                &mut stdin,
                &json!({
                    "method": "initialize",
                    "id": 1,
                    "params": {
                        "clientInfo": {
                            "name": "io_workbench",
                            "title": "io_workbench",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": {
                            "optOutNotificationMethods": ["thread/started", "item/agentMessage/delta"],
                        },
                    },
                }),
            )
            .await?;
            let initialized = read_response(&mut lines, 1).await?;
            if connection.shared {
                validate_shared_codex_home(&initialized, launch_options.codex_home.as_deref())?;
            }
            write_json_line(&mut stdin, &json!({ "method": "initialized" })).await?;

            write_json_line(
                &mut stdin,
                &json!({ "method": "thread/loaded/list", "id": 2 }),
            )
            .await?;
            let loaded_threads = read_response(&mut lines, 2).await?;
            let thread_is_loaded = loaded_threads
                .get("data")
                .and_then(Value::as_array)
                .is_some_and(|threads| threads.iter().any(|id| id.as_str() == Some(thread_id)));
            if !thread_is_loaded {
                return Err(CoreError::Conflict(
                    "The Codex app-server no longer has this thread loaded for a live turn; no steer prompt was sent. Use Queue next instead.".into(),
                ));
            }

            write_json_line(
                &mut stdin,
                &json!({
                    "method": "turn/steer",
                    "id": 3,
                    "params": {
                        "threadId": thread_id,
                        "expectedTurnId": expected_turn_id,
                        "clientUserMessageId": request_id,
                        "input": [{
                            "type": "text",
                            "text": prompt,
                        }],
                    },
                }),
            )
            .await?;
            let accepted = read_response(&mut lines, 3).await?;
            if accepted.get("turnId").and_then(Value::as_str) != Some(expected_turn_id) {
                return Err(CoreError::Conflict(
                    "Codex did not confirm the expected active turn; no steer prompt was confirmed as delivered.".into(),
                ));
            }
            Ok(())
        })
        .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Codex app-server steer timed out after {} ms",
                    self.request_timeout.as_millis()
                ),
            ))),
        };
        if result.is_err() {
            log_captured_stderr(&stderr, "steer active turn").await;
        }
        let _ = stdin.shutdown().await;
        connection.close().await;
        result
    }

    pub(crate) async fn fork_thread_with_options(
        &self,
        thread_id: &str,
        last_turn_id: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<String> {
        let result = self
            .request(
                "thread/fork",
                json!({
                    "threadId": thread_id,
                    "lastTurnId": last_turn_id,
                }),
                launch_options,
            )
            .await?;
        result
            .get("thread")
            .and_then(|thread| thread.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    "Codex app-server returned a fork without a thread id".to_string(),
                )
            })
    }

    pub(crate) async fn delete_thread(&self, thread_id: &str) -> Result<()> {
        self.request("thread/delete", json!({ "threadId": thread_id }), None)
            .await?;
        Ok(())
    }

    pub(crate) async fn compact_thread_and_wait_with_options(
        &self,
        thread_id: &str,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<()> {
        let thread_id = thread_id.trim().to_string();
        if thread_id.is_empty() {
            return Err(CoreError::InvalidInput(
                "Codex thread id is required for compaction".to_string(),
            ));
        }
        let launch_options = launch_options.cloned().unwrap_or_default();
        let compact_timeout = self.request_timeout.max(Duration::from_secs(120));
        let (mut connection, mut stdin, mut lines) =
            self.connect(&launch_options, "compaction").await?;
        let stderr = connection.stderr.clone();

        let result = timeout(compact_timeout, async {
            write_json_line(
                &mut stdin,
                &json!({
                    "method": "initialize",
                    "id": 1,
                    "params": {
                        "clientInfo": {
                            "name": "io_workbench",
                            "title": "io-workbench",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": {
                            "optOutNotificationMethods": ["thread/started", "item/agentMessage/delta"],
                        },
                    },
                }),
            )
            .await?;
            let initialized = read_response(&mut lines, 1).await?;
            if connection.shared {
                validate_shared_codex_home(&initialized, launch_options.codex_home.as_deref())?;
            }
            write_json_line(&mut stdin, &json!({ "method": "initialized" })).await?;
            write_json_line(
                &mut stdin,
                &json!({
                    "method": "thread/resume",
                    "id": 2,
                    "params": { "threadId": &thread_id },
                }),
            )
            .await?;
            let _ = read_response(&mut lines, 2).await?;
            write_json_line(
                &mut stdin,
                &json!({
                    "method": "thread/compact/start",
                    "id": 3,
                    "params": { "threadId": &thread_id },
                }),
            )
            .await?;
            let _ = read_response(&mut lines, 3).await?;
            let result = wait_for_context_compaction(&mut lines, &thread_id).await;
            result
        })
        .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Codex app-server compaction timed out after {} ms",
                    compact_timeout.as_millis()
                ),
            ))),
        };
        if result.is_err() {
            log_captured_stderr(&stderr, "compaction").await;
        }
        let _ = stdin.shutdown().await;
        connection.close().await;
        result
    }

    pub(crate) async fn run_live_turn_with_options(
        &self,
        params: CodexAppServerLiveTurnParams,
        launch_options: Option<&CodexAppServerLaunchOptions>,
        abort_rx: oneshot::Receiver<()>,
        events: mpsc::Sender<CodexAppServerLiveTurnEvent>,
    ) -> Result<CodexAppServerLiveTurnOutcome> {
        let (steer_tx, steer_rx) = mpsc::channel(1);
        drop(steer_tx);
        self.run_live_turn_with_steering(params, launch_options, abort_rx, events, steer_rx)
            .await
    }

    pub(crate) async fn run_live_turn_with_steering(
        &self,
        mut params: CodexAppServerLiveTurnParams,
        launch_options: Option<&CodexAppServerLaunchOptions>,
        abort_rx: oneshot::Receiver<()>,
        events: mpsc::Sender<CodexAppServerLiveTurnEvent>,
        mut steer_rx: mpsc::Receiver<CodexAppServerSteerRequest>,
    ) -> Result<CodexAppServerLiveTurnOutcome> {
        let launch_options = launch_options.cloned().unwrap_or_default();
        let request_timeout = self.request_timeout;
        let mut abort_rx = abort_rx;
        let (mut connection, mut stdin, mut lines) =
            self.connect(&launch_options, "live turn").await?;
        let stderr = connection.stderr.clone();

        let result = async {
            timeout(
                request_timeout,
                initialize_app_server(&mut stdin, &mut lines, &events, connection.shared, launch_options.codex_home.as_deref()),
            )
            .await
            .map_err(|_| live_turn_setup_timeout("initialize", request_timeout))??;
            // Loading a large persisted rollout and starting its MCP servers
            // can take longer than an ordinary protocol request.
            let thread_timeout = if params
                .thread_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
            {
                request_timeout.max(Duration::from_secs(120))
            } else {
                request_timeout
            };
            let thread_id = timeout(
                thread_timeout,
                start_or_resume_thread(&mut stdin, &mut lines, &mut params, &events, connection.shared),
            )
            .await
            .map_err(|_| live_turn_setup_timeout("start or resume thread", thread_timeout))??;
            let _ = events
                .send(CodexAppServerLiveTurnEvent::ThreadAssociated {
                    thread_id: thread_id.clone(),
                })
                .await;
            if params.recovery.is_some() {
                let recovered = timeout(request_timeout.max(Duration::from_secs(120)),
                    recover_existing_turn(&mut stdin, &mut lines, &params, &thread_id, &events, request_timeout)).await
                    .map_err(|_| live_turn_setup_timeout("reconcile native turn", request_timeout.max(Duration::from_secs(120))))??;
                if let Some(turn) = recovered {
                    let turn_id = replay_recovered_turn(&turn, &thread_id, &events).await?;
                    return Ok::<_, CoreError>((thread_id, Some(turn_id), Some(turn)));
                }
                if !connection.shared && params.recovery.as_ref().is_some_and(|recovery| recovery.submission_started) {
                    return Err(CoreError::Conflict("Codex submission outcome is uncertain. No matching native turn was found; Workbench did not resend the message.".into()));
                }
            }
            if !matches!(abort_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                return Ok::<_, CoreError>((thread_id, None, Some(json!({"status":"interrupted", "items":[]}))));
            }
            let start = start_turn(&mut stdin, &mut lines, &params, &thread_id, &events, connection.shared, request_timeout, &mut abort_rx);
            let (turn_id, recovered) = if connection.shared {
                start.await?
            } else {
                timeout(request_timeout, start).await
                    .map_err(|_| live_turn_setup_timeout("start turn", request_timeout))??
            };
            if let Some(turn) = recovered.as_ref().filter(|turn| turn.get("id").is_some()) {
                replay_recovered_turn(turn, &thread_id, &events).await?;
            } else if let Some(turn_id) = turn_id.as_deref() {
                let _ = events
                    .send(CodexAppServerLiveTurnEvent::TurnAssociated {
                        turn_id: turn_id.to_string(),
                    })
                    .await;
            }
            Ok::<_, CoreError>((thread_id, turn_id, recovered))
        }
        .await;

        let (thread_id, mut turn_id, recovered) = match result {
            Ok(value) => value,
            Err(error) => {
                log_captured_stderr(&stderr, "live turn setup").await;
                let _ = stdin.shutdown().await;
                connection.close().await;
                return Err(error);
            }
        };

        if let Some(turn) = recovered.as_ref()
            && turn.get("status").and_then(Value::as_str) != Some("inProgress")
        {
            let status = match turn.get("status").and_then(Value::as_str) {
                Some("completed") => CodexAppServerTurnTerminalStatus::Completed,
                Some("interrupted") => CodexAppServerTurnTerminalStatus::Interrupted,
                _ => CodexAppServerTurnTerminalStatus::Failed,
            };
            if connection.shared
                && let Err(error) = unsubscribe_completed_shared_thread(
                    &mut stdin,
                    &mut lines,
                    &thread_id,
                )
                .await
            {
                tracing::warn!(%thread_id, %error, "failed to unsubscribe completed Codex thread");
            }
            let _ = stdin.shutdown().await;
            connection.close().await;
            return Ok(CodexAppServerLiveTurnOutcome {
                thread_id,
                turn_id,
                status,
                turn: recovered,
            });
        }

        let mut interrupt_request_id = 4_i64;
        let mut steer_request_id = 5_i64;
        let mut pending_steers = HashMap::new();
        let mut abort_deadline: Option<std::pin::Pin<Box<Sleep>>> = None;
        let mut abort_requested = false;
        let mut saw_current_turn_notification = false;
        let outcome = loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Some(line) = line? else {
                        break Err(CoreError::Io(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "Codex app-server closed before the turn completed",
                        )));
                    };
                    if let Some(outcome) = handle_live_jsonrpc_line(
                        &line,
                        &mut stdin,
                        &thread_id,
                        &mut turn_id,
                        &mut saw_current_turn_notification,
                        &events,
                        connection.shared,
                        &mut pending_steers,
                    ).await? {
                        break Ok(outcome);
                    }
                }
                Some(steer_request) = steer_rx.recv() => {
                    if abort_requested {
                        let _ = steer_request.accepted.send(Err(CoreError::Conflict(
                            "Codex is stopping; no steer prompt was sent.".into(),
                        )));
                        continue;
                    }
                    if steer_request.expected_thread_id != thread_id {
                        let _ = steer_request.accepted.send(Err(CoreError::Conflict(
                            "The active Codex thread changed before the steer was delivered; no prompt was sent.".into(),
                        )));
                        continue;
                    }
                    let Some(active_turn_id) = turn_id.as_deref() else {
                        let _ = steer_request.accepted.send(Err(CoreError::Conflict(
                            "Codex has not confirmed the active turn id; no steer prompt was sent.".into(),
                        )));
                        continue;
                    };
                    let protocol_request_id = steer_request_id;
                    steer_request_id += 1;
                    let request = json!({
                        "method": "turn/steer",
                        "id": protocol_request_id,
                        "params": {
                            "threadId": thread_id,
                            "expectedTurnId": active_turn_id,
                            "clientUserMessageId": steer_request.request_id,
                            "input": [{"type": "text", "text": steer_request.prompt}],
                        },
                    });
                    if let Err(error) = write_json_line(&mut stdin, &request).await {
                        let _ = steer_request.accepted.send(Err(CoreError::Io(
                            std::io::Error::other(error.to_string()),
                        )));
                        break Err(error);
                    }
                    pending_steers.insert(protocol_request_id, steer_request.accepted);
                }
                _ = &mut abort_rx, if !abort_requested => {
                    abort_requested = true;
                    if let Some(active_turn_id) = turn_id.as_deref() {
                        write_json_line(
                            &mut stdin,
                            &json!({
                                "method": "turn/interrupt",
                                "id": interrupt_request_id,
                                "params": {
                                    "threadId": &thread_id,
                                    "turnId": active_turn_id,
                                },
                            }),
                        )
                        .await?;
                        interrupt_request_id += 1;
                        abort_deadline = Some(Box::pin(tokio::time::sleep_until(
                            Instant::now() + Duration::from_secs(2),
                        )));
                    } else {
                        break Ok(CodexAppServerLiveTurnOutcome {
                            thread_id: thread_id.clone(),
                            turn_id: None,
                            status: CodexAppServerTurnTerminalStatus::Interrupted,
                            turn: None,
                        });
                    }
                }
                _ = async {
                    if let Some(deadline) = abort_deadline.as_mut() {
                        deadline.as_mut().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if abort_deadline.is_some() => {
                    break Ok(CodexAppServerLiveTurnOutcome {
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                        status: CodexAppServerTurnTerminalStatus::Interrupted,
                        turn: None,
                    });
                }
            }
        };

        for (_, accepted) in pending_steers.drain() {
            let _ = accepted.send(Err(CoreError::Io(std::io::Error::other(
                "Codex ended before confirming steer delivery; do not resend until the chat is checked.",
            ))));
        }
        if connection.shared
            && matches!(&outcome, Ok(outcome) if outcome.turn.is_some())
            && let Err(error) = unsubscribe_completed_shared_thread(
                &mut stdin,
                &mut lines,
                &thread_id,
            )
            .await
        {
            tracing::warn!(%thread_id, %error, "failed to unsubscribe completed Codex thread");
        }
        if outcome.is_err() {
            log_captured_stderr(&stderr, "live turn").await;
        }
        let _ = stdin.shutdown().await;
        connection.close().await;
        outcome
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        launch_options: Option<&CodexAppServerLaunchOptions>,
    ) -> Result<Value> {
        self.request_with_experimental_api(method, params, launch_options, false)
            .await
    }

    async fn request_with_experimental_api(
        &self,
        method: &str,
        params: Value,
        launch_options: Option<&CodexAppServerLaunchOptions>,
        experimental_api: bool,
    ) -> Result<Value> {
        let method = method.to_string();
        let launch_options = launch_options.cloned().unwrap_or_default();
        let (mut connection, mut stdin, mut lines) =
            self.connect(&launch_options, "request").await?;
        let stderr = connection.stderr.clone();

        let result = timeout(self.request_timeout, async {
            write_json_line(
                &mut stdin,
                &json!({
                    "method": "initialize",
                    "id": 1,
                    "params": {
                        "clientInfo": {
                            "name": "io_workbench",
                            "title": "io-workbench",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": {
                            "experimentalApi": experimental_api,
                            "optOutNotificationMethods": ["thread/started"],
                        },
                    },
                }),
            )
            .await?;
            let initialized = read_response(&mut lines, 1).await?;
            if connection.shared {
                validate_shared_codex_home(&initialized, launch_options.codex_home.as_deref())?;
            }
            write_json_line(&mut stdin, &json!({ "method": "initialized" })).await?;
            write_json_line(
                &mut stdin,
                &json!({
                    "method": method,
                    "id": 2,
                    "params": params,
                }),
            )
            .await?;
            let result = read_response(&mut lines, 2).await;
            result
        })
        .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Codex app-server request timed out after {} ms",
                    self.request_timeout.as_millis()
                ),
            ))),
        };
        if result.is_err() {
            log_captured_stderr(&stderr, "request").await;
        }
        let _ = stdin.shutdown().await;
        connection.close().await;
        result
    }
}

fn goal_from_result(result: &Value) -> Result<Option<Value>> {
    Ok(result.get("goal").filter(|goal| !goal.is_null()).cloned())
}

fn goal_from_set_result(result: &Value) -> Result<Value> {
    result.get("goal").cloned().ok_or_else(|| {
        CoreError::InvalidInput(
            "Codex app-server updated a goal without returning its state".into(),
        )
    })
}

fn goal_cleared_result(result: &Value) -> Result<bool> {
    result
        .get("cleared")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            CoreError::InvalidInput(
                "Codex app-server cleared a goal without confirming the result".into(),
            )
        })
}

fn goal_status(goal: &Value) -> Option<&str> {
    goal.get("status").and_then(Value::as_str)
}

async fn read_gateway_goal_response(
    stdin: &mut AppServerWriter,
    lines: &mut AppServerLines,
    expected_id: i64,
) -> Result<Value> {
    while let Some(line) = lines.next_line().await? {
        let value: Value = serde_json::from_str(&line)?;
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            if let Some(id) = value.get("id").cloned() {
                respond_to_server_request(stdin, id, method).await?;
            }
            continue;
        }
        if value.get("id").and_then(Value::as_i64) != Some(expected_id) {
            continue;
        }
        if let Some(error) = value.get("error") {
            return Err(app_server_response_error(error));
        }
        return value.get("result").cloned().ok_or_else(|| {
            CoreError::InvalidInput("Codex app-server response did not contain a result".into())
        });
    }
    Err(CoreError::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "Codex app-server closed before replying to a Gateway goal request",
    )))
}

fn goal_notification_is_terminal(value: &Value, thread_id: &str) -> bool {
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = value.get("params").unwrap_or(&Value::Null);
    if params
        .get("threadId")
        .or_else(|| params.get("thread_id"))
        .and_then(Value::as_str)
        .is_some_and(|id| id != thread_id)
    {
        return false;
    }
    match method {
        "thread/goal/cleared" => true,
        "thread/goal/updated" => params
            .get("goal")
            .and_then(goal_status)
            .is_some_and(|status| status != "active"),
        _ => false,
    }
}

async fn run_gateway_goal_runtime(
    mut connection: AppServerConnection,
    mut stdin: AppServerWriter,
    mut lines: AppServerLines,
    thread_id: String,
    mut requests: mpsc::Receiver<GatewayGoalRuntimeRequest>,
    mut shutdown: oneshot::Receiver<()>,
    request_timeout: Duration,
) {
    let mut next_id = 4_i64;
    let mut poll = tokio::time::interval(Duration::from_secs(3));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    poll.tick().await;
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            request = requests.recv() => {
                let Some(request) = request else { break; };
                let id = next_id;
                next_id += 1;
                let method = request.method;
                let is_clear = method == "thread/goal/clear";
                let result = gateway_goal_runtime_request(
                    &mut stdin,
                    &mut lines,
                    id,
                    &method,
                    request.params,
                    request_timeout,
                ).await;
                let should_stop = match &result {
                    Ok(_) if is_clear => true,
                    Ok(result) => result
                        .get("goal")
                        .filter(|goal| !goal.is_null())
                        .is_none_or(|goal| goal_status(goal) != Some("active")),
                    Err(_) => false,
                };
                let _ = request.response.send(result);
                if should_stop {
                    break;
                }
            }
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        match serde_json::from_str::<Value>(&line) {
                            Ok(value) if value.get("method").is_some() => {
                                if let Some(method) = value.get("method").and_then(Value::as_str)
                                    && let Some(id) = value.get("id").cloned()
                                {
                                    if respond_to_server_request(&mut stdin, id, method).await.is_err() {
                                        break;
                                    }
                                } else if goal_notification_is_terminal(&value, &thread_id) {
                                    break;
                                }
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            _ = poll.tick() => {
                let id = next_id;
                next_id += 1;
                let result = gateway_goal_runtime_request(
                    &mut stdin,
                    &mut lines,
                    id,
                    "thread/goal/get",
                    json!({"threadId": thread_id}),
                    request_timeout.min(Duration::from_secs(10)),
                ).await;
                match result {
                    Ok(result) => {
                        let active = result
                            .get("goal")
                            .filter(|goal| !goal.is_null())
                            .and_then(goal_status)
                            == Some("active");
                        if !active {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
    let _ = stdin.shutdown().await;
    connection.close().await;
}

async fn gateway_goal_runtime_request(
    stdin: &mut AppServerWriter,
    lines: &mut AppServerLines,
    id: i64,
    method: &str,
    params: Value,
    request_timeout: Duration,
) -> Result<Value> {
    timeout(request_timeout, async {
        write_json_line(
            stdin,
            &json!({"method": method, "id": id, "params": params}),
        )
        .await?;
        read_gateway_goal_response(stdin, lines, id).await
    })
    .await
    .map_err(|_| {
        CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Codex Gateway goal request timed out",
        ))
    })?
}
