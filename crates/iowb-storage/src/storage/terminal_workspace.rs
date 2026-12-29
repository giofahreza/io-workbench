const TERMINAL_WORKSPACE_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTerminalWorkspace {
    pub revision: u64,
    pub workspace_json: String,
}

impl Storage {
    pub fn load_terminal_workspace(
        &self,
        user_id: &str,
    ) -> Result<Option<StoredTerminalWorkspace>> {
        self.with_connection(|conn| {
            conn.query_row(
                "SELECT revision, workspace_json FROM terminal_workspaces WHERE user_id = ?1",
                params![user_id],
                |row| {
                    let revision: i64 = row.get(0)?;
                    let workspace_json: String = row.get(1)?;
                    Ok((revision, workspace_json))
                },
            )
            .optional()?
            .map(|(revision, workspace_json)| {
                u64::try_from(revision)
                    .map(|revision| StoredTerminalWorkspace {
                        revision,
                        workspace_json,
                    })
                    .map_err(|_| StorageError::Conflict)
            })
            .transpose()
        })
    }

    /// Saves the entire user's small layout document with optimistic revision
    /// checking. The core workspace manager serializes normal in-process
    /// mutations; the SQL condition also prevents a second server process from
    /// silently overwriting a newer workspace.
    pub fn save_terminal_workspace(
        &self,
        user_id: &str,
        expected_revision: u64,
        workspace_json: &str,
    ) -> Result<u64> {
        if workspace_json.len() > TERMINAL_WORKSPACE_MAX_BYTES {
            return Err(StorageError::Conflict);
        }
        let expected_revision =
            i64::try_from(expected_revision).map_err(|_| StorageError::Conflict)?;
        let next_revision = expected_revision
            .checked_add(1)
            .ok_or(StorageError::Conflict)?;
        let now = Utc::now().to_rfc3339();
        self.with_connection(|conn| {
            let changed = conn.execute(
                r#"
                INSERT INTO terminal_workspaces
                    (user_id, revision, workspace_json, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?4)
                ON CONFLICT(user_id) DO UPDATE SET
                    revision = excluded.revision,
                    workspace_json = excluded.workspace_json,
                    updated_at = excluded.updated_at
                WHERE terminal_workspaces.revision = ?5
                "#,
                params![user_id, next_revision, workspace_json, now, expected_revision],
            )?;
            if changed != 1 {
                return Err(StorageError::Conflict);
            }
            Ok(next_revision as u64)
        })
    }
}
