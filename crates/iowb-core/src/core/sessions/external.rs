impl SessionManager {
    pub async fn get(&self, session_id: &str) -> Result<SessionSummary> {
        // Refresh can await external discovery and read the session map again.
        // Drop this guard before that await: a queued writer otherwise makes
        // the recursive read deadlock on Tokio's write-preferring RwLock.
        let cached_session = {
            let sessions = self.sessions.read().await;
            sessions.get(session_id).cloned()
        };
        if let Some(mut session) = cached_session {
            self.refresh_summary_message_count(&mut session).await?;
            return Ok(session);
        }

        if let Some(mut session) = self.storage.get_session(session_id)? {
            self.refresh_summary_message_count(&mut session).await?;
            return Ok(session);
        }
        if let Some(record) = self.external_record(session_id, None, None).await {
            let mut session = record.summary.clone();
            session.message_count = self.external_record_message_count(&record).await;
            return Ok(session);
        }
        Err(CoreError::SessionNotFound(session_id.to_string()))
    }

    pub async fn remember_persisted_session(&self, session: SessionSummary) -> Result<()> {
        let mut sessions = self.sessions.write().await;
        sessions.insert(session.id.clone(), session);
        self.evict_if_needed(&mut sessions)
    }

    fn get_stored(&self, session_id: &str) -> Option<SessionSummary> {
        self.storage.get_session_summary(session_id).ok().flatten()
    }

    async fn external_records(&self) -> Vec<ExternalSessionRecord> {
        const CACHE_TTL: Duration = Duration::from_secs(30);
        let cached = {
            let cache = self.external_cache.read().await;
            cache
                .loaded_at
                .is_some_and(|loaded_at| loaded_at.elapsed() < CACHE_TTL)
                .then(|| cache.records.clone())
        };
        let mut records = if let Some(records) = cached {
            records
        } else {
            // Only one request may refresh provider indexes at a time. Recheck
            // after acquiring the guard so concurrent mobile/web connections
            // reuse the first completed synchronization.
            let _sync_guard = self.external_sync.lock().await;
            let refreshed = {
                let cache = self.external_cache.read().await;
                cache
                    .loaded_at
                    .is_some_and(|loaded_at| loaded_at.elapsed() < CACHE_TTL)
                    .then(|| cache.records.clone())
            };
            if let Some(records) = refreshed {
                records
            } else {
                let stale_records = self.external_cache.read().await.records.clone();
                let external_home = self.external_home.clone();
                let storage = self.storage.clone();
                let records = match tokio::task::spawn_blocking(move || {
                    sync_external_sessions(&external_home, &storage)
                })
                .await
                {
                    Ok(Ok(records)) => records,
                    Ok(Err(error)) => {
                        warn!(%error, "external session synchronization failed");
                        stale_records
                    }
                    Err(error) => {
                        warn!(%error, "external session discovery worker failed");
                        stale_records
                    }
                };
                let mut cache = self.external_cache.write().await;
                cache.loaded_at = Some(Instant::now());
                cache.records = records.clone();
                records
            }
        };

        {
            let cache = self.external_cache.read().await;
            for record in &mut records {
                let key = external_session_cache_key(record);
                let modified_at = std::fs::metadata(&record.file_path)
                    .and_then(|metadata| metadata.modified())
                    .ok();
                if let Some(cached) = cache
                    .messages
                    .get(&key)
                    .filter(|cached| cached.modified_at == modified_at)
                {
                    record.summary.message_count = cached.total_count;
                }
            }
        }

        let mut mapped_native_ids = match self.storage.list_internal_native_session_ids() {
            Ok(session_ids) => session_ids.into_iter().collect::<HashSet<_>>(),
            Err(error) => {
                warn!(%error, "failed to load persisted native session mappings");
                HashSet::new()
            }
        };
        mapped_native_ids.extend(
            self.sessions
                .read()
                .await
                .values()
                .filter(|session| !session.external)
                .filter_map(|session| session.native_session_id.clone()),
        );
        let deleted_sessions = match self.storage.list_deleted_sessions() {
            Ok(sessions) => sessions.into_iter().collect::<HashSet<_>>(),
            Err(error) => {
                warn!(%error, "failed to load deleted external session tombstones");
                HashSet::new()
            }
        };
        let replaced_source_ids = match self.storage.list_replaced_source_session_ids() {
            Ok(session_ids) => session_ids.into_iter().collect::<HashSet<_>>(),
            Err(error) => {
                warn!(%error, "failed to load replaced source session ids");
                HashSet::new()
            }
        };
        records
            .into_iter()
            .filter(|record| !mapped_native_ids.contains(&record.summary.id))
            .filter(|record| !replaced_source_ids.contains(&record.summary.id))
            .filter(|record| {
                !deleted_sessions.contains(&(record.summary.provider, record.summary.id.clone()))
            })
            .collect()
    }

    async fn external_record(
        &self,
        session_id: &str,
        provider: Option<Provider>,
        project_path: Option<&str>,
    ) -> Option<ExternalSessionRecord> {
        self.external_records().await.into_iter().find(|record| {
            record.summary.id == session_id
                && provider.is_none_or(|provider| record.summary.provider == provider)
                && project_path.is_none_or(|project_path| {
                    same_project_path(&record.summary.project_path, project_path)
                })
        })
    }

    async fn external_record_for_messages(
        &self,
        session_id: &str,
    ) -> Option<ExternalSessionRecord> {
        if let Some(record) = self.external_record(session_id, None, None).await {
            return Some(record);
        }

        let session = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .or_else(|| self.storage.get_session_summary(session_id).ok().flatten())?;
        if !matches!(session.provider, Provider::Codex | Provider::Claude) {
            return None;
        }
        let native_session_id = session.native_session_id.as_deref()?;

        // Populate the discovery cache even though normal listing hides native
        // rollouts already mapped to a Workbench session.
        let _ = self.external_records().await;
        let find_record = || async {
            self.external_cache
                .read()
                .await
                .records
                .iter()
                .find(|record| {
                    record.summary.id == native_session_id
                        && record.summary.provider == session.provider
                        && same_project_path(&record.summary.project_path, &session.project_path)
                })
                .cloned()
        };
        if let Some(record) = find_record().await {
            return Some(record);
        }

        // The native rollout may have been created after the last discovery.
        // Force one refresh so a just-finished external continuation appears
        // immediately instead of waiting for the normal cache TTL.
        self.external_cache.write().await.loaded_at = None;
        let _ = self.external_records().await;
        find_record().await
    }

    async fn native_rollout_size(&self, session_id: &str) -> Option<u64> {
        let record = self.external_record_for_messages(session_id).await?;
        std::fs::metadata(record.file_path)
            .ok()
            .map(|metadata| metadata.len())
    }

    /// Resolve the provider-owned transcript through the existing discovery
    /// index/cache. Callers should use this instead of recursively walking the
    /// entire CLI history tree for a known session id.
    pub async fn external_session_file(&self, session_id: &str) -> Option<PathBuf> {
        self.external_record_for_messages(session_id)
            .await
            .map(|record| record.file_path)
    }

    /// Normalize transcripts already mapped to Workbench-owned Claude sessions
    /// so the native CLI `/resume` picker can list them without a user sync.
    /// External Claude sessions remain untouched.
    pub async fn ensure_internal_claude_transcripts_resume_visible(&self) -> Result<()> {
        let native_session_ids = self
            .storage
            .list_internal_native_session_ids()?
            .into_iter()
            .collect::<HashSet<_>>();
        if native_session_ids.is_empty() {
            return Ok(());
        }

        let external_home = self.external_home.clone();
        let storage = self.storage.clone();
        let records = tokio::task::spawn_blocking(move || {
            crate::external_sessions::sync_claude_sessions(&external_home, &storage)
        })
        .await
        .map_err(|error| CoreError::Io(std::io::Error::other(error)))??;
        let paths = records
            .into_iter()
            .filter(|record| {
                record.summary.provider == Provider::Claude
                    && native_session_ids.contains(&record.summary.id)
            })
            .map(|record| record.file_path)
            .collect::<HashSet<_>>();
        if paths.is_empty() {
            return Ok(());
        }

        let outcomes = tokio::task::spawn_blocking(move || {
            paths
                .into_iter()
                .map(|path| {
                    let result =
                        crate::external_sessions::mark_claude_transcript_cli_resumable(&path);
                    (path, result)
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|error| CoreError::Io(std::io::Error::other(error)))?;
        let mut changed = false;
        for (path, result) in outcomes {
            match result {
                Ok(true) => {
                    changed = true;
                    info!(transcript = %path.display(), "made Workbench Claude transcript visible to /resume");
                }
                Ok(false) => {}
                Err(error) => {
                    warn!(error = %error, transcript = %path.display(), "could not normalize Workbench Claude transcript for /resume");
                }
            }
        }
        if changed {
            self.invalidate_external_history_cache().await;
        }
        Ok(())
    }

    /// Ensure a completed native Claude CLI turn is visible to the native
    /// `/resume` picker. The caller must pass a Workbench-owned session id.
    pub async fn ensure_claude_session_resume_visible(&self, session_id: &str) -> Result<bool> {
        let Some(session) = self.get_stored(session_id) else {
            return Ok(false);
        };
        if session.provider != Provider::Claude
            || session.external
            || session.native_session_id.is_none()
        {
            return Ok(false);
        }
        let Some(path) = self.external_session_file(session_id).await else {
            return Ok(false);
        };
        let changed = tokio::task::spawn_blocking(move || {
            crate::external_sessions::mark_claude_transcript_cli_resumable(&path)
        })
        .await
        .map_err(|error| CoreError::Io(std::io::Error::other(error)))??;
        if changed {
            self.invalidate_external_history_cache().await;
        }
        Ok(changed)
    }

    async fn invalidate_external_history_cache(&self) {
        let mut cache = self.external_cache.write().await;
        cache.loaded_at = None;
        cache.messages.clear();
        cache.message_bytes = 0;
        cache.history_windows.clear();
    }

    async fn external_messages_for_session(
        &self,
        session_id: &str,
    ) -> Result<Option<Vec<ChatMessage>>> {
        if self.has_provider_owned_native_rollout(session_id).await? {
            return Ok(None);
        }
        let Some(record) = self.external_record_for_messages(session_id).await else {
            return Ok(None);
        };
        let external = self.external_messages(&record).await;
        if external.is_empty() {
            return Ok(None);
        }
        let shared_native = self.get_stored(session_id).filter(|session| {
            session.provider == Provider::Codex
                && session.runtime == Some(ChatRuntime::NativeCli)
                && session.native_rollout_owned_by_provider
        });
        if record.summary.id == session_id
            && shared_native.is_none()
            && record.summary.provider != Provider::Claude
        {
            return Ok(Some(external.as_ref().clone()));
        }

        let stored = self.messages(session_id)?;
        if let Some(session) = shared_native {
            return Ok(Some(merge_shared_codex_messages(
                stored,
                external.as_ref().clone(),
                session.external,
            )));
        }
        let merge = if record.summary.provider == Provider::Claude {
            merge_mapped_claude_messages
        } else {
            merge_mapped_external_messages
        };
        Ok(Some(merge(stored, external.as_ref().clone())))
    }

    async fn active_context_messages_including_external(
        &self,
        session_id: &str,
    ) -> Result<Vec<ChatMessage>> {
        let stored = sanitize_context_materialization_messages(self.messages(session_id)?);
        let compacted_at = match self.storage.latest_active_context_rollover(session_id)? {
            Some(rollover) => self
                .storage
                .context_compaction_marker_timestamp(session_id, &rollover.id)?
                .or(rollover.activated_at),
            None => latest_context_compaction_marker_timestamp(&stored),
        };
        let Some(record) = self.external_record_for_messages(session_id).await else {
            return Ok(stored);
        };
        let external = self.external_messages(&record).await;
        if external.is_empty() {
            return Ok(stored);
        }
        Ok(merge_active_context_external_messages(
            stored,
            external.as_ref().clone(),
            compacted_at,
        ))
    }

    async fn active_context_messages_page_including_external(
        &self,
        session_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Option<(Vec<ChatMessage>, usize)>> {
        self.active_context_messages_window_including_external(
            session_id,
            limit.clamp(1, 500),
            Some(offset),
        )
        .await
    }

    async fn active_context_messages_tail_including_external(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Option<(Vec<ChatMessage>, usize)>> {
        self.active_context_messages_window_including_external(session_id, limit, None)
            .await
    }

    async fn active_context_messages_window_including_external(
        &self,
        session_id: &str,
        limit: usize,
        offset: Option<usize>,
    ) -> Result<Option<(Vec<ChatMessage>, usize)>> {
        for attempt in 0..2 {
            if let Some(window) = self
                .active_context_messages_window_once(session_id, limit, offset)
                .await?
            {
                return Ok(Some(window));
            }
            if attempt == 0 {
                warn!(
                    session_id,
                    "active context transcript changed while building a snapshot; retrying"
                );
            }
        }
        Ok(None)
    }

    async fn active_context_messages_window_once(
        &self,
        session_id: &str,
        limit: usize,
        offset: Option<usize>,
    ) -> Result<Option<(Vec<ChatMessage>, usize)>> {
        let Some(rollover) = self.storage.latest_active_context_rollover(session_id)? else {
            return Ok(None);
        };
        let compacted_at = self
            .storage
            .context_compaction_marker_timestamp(session_id, &rollover.id)?
            .or(rollover.activated_at);

        let version = self.storage.message_history_version(session_id)?;
        let Some(stored) = self
            .stored_context_history(session_id, compacted_at, &version)
            .await?
        else {
            return Ok(None);
        };

        let mut external = Vec::new();
        let mut external_descriptors = None;
        let mut external_record = None;
        let mut external_fingerprint = None;
        let mut parsed_external = None;
        let mut used_persisted_external = false;

        if compacted_at.is_some()
            && let Some(record) = self.external_record_for_messages(session_id).await
        {
            let file_path = record.file_path.display().to_string();
            let fingerprint = external_file_fingerprint(&record.file_path);
            let descriptor_key = format!(
                "external-descriptors:{}",
                external_session_cache_key(&record)
            );
            if fingerprint.is_some()
                && let Some(cached) = self.cached_history_window(&descriptor_key).await
                && cached.fingerprint == fingerprint
                && let HistoryWindowValue::Descriptors(descriptors) = cached.value
            {
                external_descriptors = Some(descriptors);
                used_persisted_external = true;
            }
            if !used_persisted_external && let Some(fingerprint) = fingerprint.as_ref() {
                let storage_fingerprint = ExternalHistoryFingerprint {
                    file_identity: fingerprint.file_identity.as_deref(),
                    file_size: fingerprint.file_size,
                    modified_nanos: fingerprint.modified_nanos,
                    parser_version: EXTERNAL_MESSAGE_PARSER_VERSION,
                };
                used_persisted_external = self.storage.visit_external_messages_if_current(
                    record.summary.provider,
                    &record.summary.id,
                    &file_path,
                    &storage_fingerprint,
                    |sequence, message| {
                        external.push(ActiveContextMessageDescriptor::from_message(
                            ActiveContextMessageSource::External(sequence),
                            &message,
                        ));
                    },
                )?;
            }
            if !used_persisted_external {
                let messages = self.external_messages(&record).await;
                for (sequence, message) in messages.iter().enumerate() {
                    external.push(ActiveContextMessageDescriptor::from_message(
                        ActiveContextMessageSource::External(sequence),
                        message,
                    ));
                }
                if fingerprint.is_some()
                    && external_file_fingerprint(&record.file_path) != fingerprint
                {
                    return Ok(None);
                }
                parsed_external = Some(messages);
            }
            if external_descriptors.is_none() {
                let descriptors = Arc::new(external);
                if fingerprint.is_some()
                    && external_file_fingerprint(&record.file_path) == fingerprint
                {
                    self.remember_history_window(
                        descriptor_key,
                        None,
                        fingerprint.clone(),
                        HistoryWindowValue::Descriptors(descriptors.clone()),
                    )
                    .await;
                }
                external_descriptors = Some(descriptors);
            }
            external_record = Some((record, file_path));
            external_fingerprint = fingerprint;
        }

        let window_key = format!(
            "context:{session_id}:{}:{compacted_at:?}:{}",
            rollover.id,
            external_record
                .as_ref()
                .map(|(record, _)| external_session_cache_key(record))
                .unwrap_or_default()
        );
        let cached_window = self.cached_history_window(&window_key).await;
        let merged = if let Some(cached) = cached_window
            && cached.version.as_ref() == Some(&version)
            && cached.fingerprint == external_fingerprint
            && (external_record.is_none() || external_fingerprint.is_some())
            && let HistoryWindowValue::Descriptors(descriptors) = cached.value
        {
            descriptors
        } else {
            Arc::new(merge_active_context_message_descriptors(
                stored.as_ref().clone(),
                external_descriptors
                    .map(|descriptors| descriptors.as_ref().clone())
                    .unwrap_or_default(),
                compacted_at,
            ))
        };
        let total = merged.len();
        let start = offset
            .map(|offset| offset.min(total))
            .unwrap_or_else(|| total.saturating_sub(limit));
        let end = start.saturating_add(limit).min(total);
        let selected = &merged[start..end];

        let stored_ids = selected
            .iter()
            .filter_map(|message| match &message.source {
                ActiveContextMessageSource::Stored(id) => Some(id.clone()),
                ActiveContextMessageSource::External(_) => None,
            })
            .collect::<Vec<_>>();
        let external_sequences = selected
            .iter()
            .filter_map(|message| match &message.source {
                ActiveContextMessageSource::Stored(_) => None,
                ActiveContextMessageSource::External(sequence) => Some(*sequence),
            })
            .collect::<Vec<_>>();
        let mut stored_messages = self.storage.messages_by_ids(session_id, &stored_ids)?;
        let mut external_messages = if external_sequences.is_empty() {
            HashMap::new()
        } else if let Some(messages) = parsed_external {
            external_sequences
                .iter()
                .filter_map(|sequence| {
                    messages
                        .get(*sequence)
                        .cloned()
                        .map(|message| (*sequence, message))
                })
                .collect()
        } else {
            let Some((record, file_path)) = external_record.as_ref() else {
                return Ok(None);
            };
            let Some(fingerprint) = external_fingerprint.as_ref() else {
                return Ok(None);
            };
            if external_file_fingerprint(&record.file_path).as_ref() != Some(fingerprint) {
                return Ok(None);
            }
            let storage_fingerprint = ExternalHistoryFingerprint {
                file_identity: fingerprint.file_identity.as_deref(),
                file_size: fingerprint.file_size,
                modified_nanos: fingerprint.modified_nanos,
                parser_version: EXTERNAL_MESSAGE_PARSER_VERSION,
            };
            let Some(messages) = self.storage.external_messages_by_sequences_if_current(
                record.summary.provider,
                &record.summary.id,
                file_path,
                &storage_fingerprint,
                &external_sequences,
            )?
            else {
                return Ok(None);
            };
            messages
        };

        let mut messages = Vec::with_capacity(selected.len());
        for descriptor in selected {
            let message = match &descriptor.source {
                ActiveContextMessageSource::Stored(id) => stored_messages.remove(id),
                ActiveContextMessageSource::External(sequence) => {
                    external_messages.remove(sequence)
                }
            };
            let Some(message) = message else {
                return Ok(None);
            };
            messages.push(message);
        }
        if self.storage.message_history_version(session_id)? != version
            || self
                .storage
                .latest_active_context_rollover(session_id)?
                .is_none_or(|current| current.id != rollover.id)
            || external_record.as_ref().is_some_and(|(record, _)| {
                external_file_fingerprint(&record.file_path) != external_fingerprint
            })
        {
            return Ok(None);
        }
        if external_record.is_none() || external_fingerprint.is_some() {
            self.remember_history_window(
                window_key,
                Some(version),
                external_fingerprint,
                HistoryWindowValue::Descriptors(merged),
            )
            .await;
        }
        Ok(Some((messages, total)))
    }

    async fn external_messages_tail(
        &self,
        record: &ExternalSessionRecord,
        limit: usize,
    ) -> (Vec<ChatMessage>, usize) {
        let key = external_session_cache_key(record);
        let modified_at = std::fs::metadata(&record.file_path)
            .and_then(|metadata| metadata.modified())
            .ok();
        {
            let mut cache = self.external_cache.write().await;
            if let Some(cached) = cache.messages.get_mut(&key) {
                if cached.modified_at == modified_at {
                    cached.last_access = Instant::now();
                    let start = cached.messages.len().saturating_sub(limit);
                    return (cached.messages[start..].to_vec(), cached.total_count);
                }
                if let Some(stale) = cache.messages.remove(&key) {
                    cache.message_bytes = cache.message_bytes.saturating_sub(stale.estimated_bytes);
                }
            }
        }

        if let Some(fingerprint) = external_file_fingerprint(&record.file_path) {
            let file_path = record.file_path.display().to_string();
            let storage_fingerprint = ExternalHistoryFingerprint {
                file_identity: fingerprint.file_identity.as_deref(),
                file_size: fingerprint.file_size,
                modified_nanos: fingerprint.modified_nanos,
                parser_version: EXTERNAL_MESSAGE_PARSER_VERSION,
            };
            match self.storage.external_messages_tail_if_current(
                record.summary.provider,
                &record.summary.id,
                &file_path,
                &storage_fingerprint,
                limit,
            ) {
                Ok(Some(messages)) => return messages,
                Ok(None) => {}
                Err(error) => warn!(
                    %error,
                    session_id = %record.summary.id,
                    "failed to read persisted external message tail"
                ),
            }
        }

        let messages = self.external_messages(record).await;
        let total = messages.len();
        let start = total.saturating_sub(limit);
        (messages[start..].to_vec(), total)
    }

    async fn external_messages(&self, record: &ExternalSessionRecord) -> Arc<Vec<ChatMessage>> {
        let key = external_session_cache_key(record);
        let modified_at = std::fs::metadata(&record.file_path)
            .and_then(|metadata| metadata.modified())
            .ok();
        {
            let mut cache = self.external_cache.write().await;
            if let Some(cached) = cache.messages.get_mut(&key) {
                if cached.modified_at == modified_at && cached.complete {
                    cached.last_access = Instant::now();
                    return cached.messages.clone();
                } else if let Some(stale) = cache.messages.remove(&key) {
                    cache.message_bytes = cache.message_bytes.saturating_sub(stale.estimated_bytes);
                }
            }
        }

        let cache_warning_session_id = record.summary.id.clone();
        let cache_warning_provider = record.summary.provider;
        let fingerprint_before = external_file_fingerprint(&record.file_path);
        let file_path = record.file_path.display().to_string();
        let persisted = fingerprint_before.as_ref().and_then(|fingerprint| {
            let storage_fingerprint = ExternalHistoryFingerprint {
                file_identity: fingerprint.file_identity.as_deref(),
                file_size: fingerprint.file_size,
                modified_nanos: fingerprint.modified_nanos,
                parser_version: EXTERNAL_MESSAGE_PARSER_VERSION,
            };
            match self.storage.external_messages_if_current(
                record.summary.provider,
                &record.summary.id,
                &file_path,
                &storage_fingerprint,
            ) {
                Ok(messages) => messages,
                Err(error) => {
                    warn!(
                        %error,
                        session_id = %record.summary.id,
                        "failed to read persisted external messages"
                    );
                    None
                }
            }
        });
        let messages = if let Some(messages) = persisted {
            Arc::new(messages)
        } else {
            let parse_record = record.clone();
            let messages =
                match tokio::task::spawn_blocking(move || load_external_messages(&parse_record))
                    .await
                {
                    Ok(messages) => Arc::new(messages),
                    Err(error) => {
                        warn!(%error, "external session parser worker failed");
                        return Arc::new(Vec::new());
                    }
                };
            let fingerprint_after = external_file_fingerprint(&record.file_path);
            if fingerprint_before == fingerprint_after
                && let Some(fingerprint) = fingerprint_after.as_ref()
            {
                let storage_fingerprint = ExternalHistoryFingerprint {
                    file_identity: fingerprint.file_identity.as_deref(),
                    file_size: fingerprint.file_size,
                    modified_nanos: fingerprint.modified_nanos,
                    parser_version: EXTERNAL_MESSAGE_PARSER_VERSION,
                };
                if let Err(error) = self.storage.replace_external_messages(
                    record.summary.provider,
                    &record.summary.id,
                    &file_path,
                    &storage_fingerprint,
                    messages.as_ref(),
                ) {
                    warn!(
                        %error,
                        session_id = %record.summary.id,
                        "failed to persist external messages"
                    );
                }
            }
            messages
        };
        let estimated_bytes = estimate_external_messages_bytes(&messages);
        let total_count = messages.len();
        let mut cache = self.external_cache.write().await;
        if let Some(stale) = cache.messages.remove(&key) {
            cache.message_bytes = cache.message_bytes.saturating_sub(stale.estimated_bytes);
        }
        let (cached_messages, cached_bytes, complete) =
            if estimated_bytes <= EXTERNAL_MESSAGE_CACHE_MAX_BYTES {
                (messages.clone(), estimated_bytes, true)
            } else {
                let tail = bounded_external_message_tail(
                    &messages,
                    EXTERNAL_MESSAGE_TAIL_CACHE_MAX_MESSAGES,
                    EXTERNAL_MESSAGE_CACHE_MAX_BYTES,
                );
                let cached_bytes = estimate_external_messages_bytes(&tail);
                (Arc::new(tail), cached_bytes, false)
            };
        if cached_bytes <= EXTERNAL_MESSAGE_CACHE_MAX_BYTES {
            cache.messages.insert(
                key,
                CachedExternalMessages {
                    modified_at,
                    estimated_bytes: cached_bytes,
                    last_access: Instant::now(),
                    total_count,
                    complete,
                    messages: cached_messages,
                },
            );
            cache.message_bytes = cache.message_bytes.saturating_add(cached_bytes);
            evict_external_message_cache(&mut cache);
        }
        if !complete {
            warn!(
                session_id = %cache_warning_session_id,
                provider = cache_warning_provider.as_str(),
                estimated_bytes,
                max_bytes = EXTERNAL_MESSAGE_CACHE_MAX_BYTES,
                cached_tail_messages = total_count.min(EXTERNAL_MESSAGE_TAIL_CACHE_MAX_MESSAGES),
                "external session messages exceed full-cache budget; retained a bounded tail"
            );
        }
        messages
    }
}
