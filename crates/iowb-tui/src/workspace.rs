use serde_json::Value;

use crate::sections::Section;

#[derive(Debug, Default)]
pub struct SectionPage {
    pub loaded: bool,
    pub loading: bool,
    pub data: Option<Value>,
    pub detail: Option<Value>,
    pub detail_title: Option<String>,
    pub context: Option<String>,
    pub path: String,
    /// Feature-specific navigation scope, such as a database table and its
    /// active filters/sort, retained while moving between details.
    pub scope: Option<Value>,
    /// Vertical position for long detail results, kept with the section while
    /// the user switches to another destination.
    pub detail_scroll: usize,
    pub error: Option<String>,
    pub selected: usize,
    pub generation: u64,
}

#[derive(Debug, Default)]
pub struct WorkspaceState {
    pages: [SectionPage; 7],
}

impl WorkspaceState {
    pub fn page(&self, section: Section) -> &SectionPage {
        &self.pages[section.index()]
    }

    pub fn page_mut(&mut self, section: Section) -> &mut SectionPage {
        &mut self.pages[section.index()]
    }

    pub fn begin_load(&mut self, section: Section) -> u64 {
        let page = self.page_mut(section);
        page.generation = page.generation.wrapping_add(1);
        page.loading = true;
        page.error = None;
        page.generation
    }

    pub fn finish_load(
        &mut self,
        section: Section,
        generation: u64,
        result: Result<Value, String>,
    ) -> bool {
        let page = self.page_mut(section);
        if generation != page.generation {
            return false;
        }
        page.loading = false;
        page.loaded = true;
        match result {
            Ok(data) => {
                let count = workspace_items(section, Some(&data)).len();
                page.data = Some(data);
                page.error = None;
                page.selected = page.selected.min(count.saturating_sub(1));
            }
            Err(error) => page.error = Some(error),
        }
        true
    }

    pub fn move_selection(&mut self, section: Section, delta: isize, item_count: usize) {
        let page = self.page_mut(section);
        if item_count == 0 {
            page.selected = 0;
            return;
        }
        page.selected = (page.selected as isize + delta).clamp(0, item_count as isize - 1) as usize;
    }

    pub fn clear_detail(&mut self, section: Section) {
        let page = self.page_mut(section);
        page.detail = None;
        page.detail_title = None;
        page.selected = 0;
        page.scope = None;
        page.detail_scroll = 0;
    }
}

pub fn initial_route(section: Section) -> Option<&'static [&'static str]> {
    match section {
        Section::Projects => Some(&["api", "projects"]),
        Section::Terminal => Some(&["api", "terminal", "workspace"]),
        Section::Database => Some(&["api", "database", "connections"]),
        // IO-Gateway is a separate service and must use its own client/session.
        Section::IoGateway => None,
        Section::Settings => Some(&["api", "settings", "mobile-overview"]),
        Section::Schedule => Some(&["api", "schedules"]),
        Section::Notifications => Some(&["api", "notifications"]),
    }
}

pub fn workspace_record(section: Section, data: Option<&Value>, index: usize) -> Option<&Value> {
    let data = data?;
    let array = match section {
        Section::Projects => data
            .get("projects")
            .or_else(|| data.get("sessions"))
            .or_else(|| data.get("files"))
            .or_else(|| data.get("branches"))
            .or_else(|| data.get("commits"))
            .or_else(|| data.get("tags"))
            .or_else(|| data.get("stashes"))
            .or_else(|| data.get("remotes"))
            .or_else(|| data.get("conflicts")),
        Section::Terminal => data.get("tabs"),
        Section::Database => data
            .get("connections")
            .or_else(|| data.get("nodes"))
            .or_else(|| data.get("objects"))
            .or_else(|| data.get("jobs"))
            .or_else(|| data.get("data").and_then(|value| value.get("rows"))),
        Section::IoGateway => data
            .get("items")
            .or_else(|| data.get("accounts"))
            .or_else(|| data.get("apiKeys"))
            .or_else(|| data.get("keys"))
            .or_else(|| data.get("models"))
            .or_else(|| data.get("customModels"))
            .or_else(|| data.get("providers"))
            .or_else(|| data.get("quotas")),
        Section::Schedule => data.get("schedules").or_else(|| data.get("runs")),
        Section::Notifications => data.get("notifications"),
        Section::Settings => data
            .get("profiles")
            .or_else(|| data.get("documentation"))
            .or_else(|| data.get("apiKeys"))
            .or_else(|| data.get("credentials")),
    }
    .and_then(Value::as_array)
    .or_else(|| data.as_array());
    array?.get(index)
}

pub fn safe_json_text(value: &Value) -> String {
    fn redact(value: &Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .iter()
                    .map(|(key, value)| {
                        let normalized = key
                            .chars()
                            .filter(char::is_ascii_alphanumeric)
                            .flat_map(char::to_lowercase)
                            .collect::<String>();
                        let secret = normalized == "key"
                            || normalized == "tokens"
                            || [
                                "password",
                                "passwd",
                                "token",
                                "secret",
                                "cookie",
                                "credential",
                                "apikey",
                                "privatekey",
                                "authorization",
                                "otp",
                            ]
                            .iter()
                            .any(|suffix| normalized.ends_with(suffix))
                            || normalized.starts_with("otp");
                        (
                            key.clone(),
                            if secret && !value.is_null() && !value.is_boolean() {
                                Value::String("[masked]".into())
                            } else {
                                redact(value)
                            },
                        )
                    })
                    .collect(),
            ),
            Value::Array(values) => Value::Array(values.iter().map(redact).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string_pretty(&redact(value)).unwrap_or_else(|_| "{}".into())
}

/// A deliberately small, secret-safe summary for list navigation. Feature
/// screens can use their typed protocol data directly as richer controls land.
pub fn workspace_items(section: Section, data: Option<&Value>) -> Vec<(String, String)> {
    let Some(data) = data else { return Vec::new() };
    let array = match section {
        Section::Projects => data
            .get("projects")
            .or_else(|| data.get("sessions"))
            .or_else(|| data.get("files"))
            .or_else(|| data.get("branches"))
            .or_else(|| data.get("commits"))
            .or_else(|| data.get("tags"))
            .or_else(|| data.get("stashes"))
            .or_else(|| data.get("remotes"))
            .or_else(|| data.get("conflicts"))
            .and_then(Value::as_array),
        Section::Terminal => data.get("tabs").and_then(Value::as_array),
        Section::Database => data
            .get("connections")
            .or_else(|| data.get("nodes"))
            .or_else(|| data.get("objects"))
            .or_else(|| data.get("jobs"))
            .or_else(|| data.get("data").and_then(|value| value.get("rows")))
            .and_then(Value::as_array),
        Section::IoGateway => data
            .get("items")
            .or_else(|| data.get("accounts"))
            .or_else(|| data.get("apiKeys"))
            .or_else(|| data.get("keys"))
            .or_else(|| data.get("models"))
            .or_else(|| data.get("customModels"))
            .or_else(|| data.get("providers"))
            .or_else(|| data.get("quotas"))
            .and_then(Value::as_array),
        Section::Schedule => data
            .get("schedules")
            .or_else(|| data.get("runs"))
            .and_then(Value::as_array),
        Section::Notifications => data.get("notifications").and_then(Value::as_array),
        Section::Settings => data
            .get("profiles")
            .or_else(|| data.get("documentation"))
            .or_else(|| data.get("apiKeys"))
            .or_else(|| data.get("credentials"))
            .and_then(Value::as_array),
    };
    if let Some(array) = array {
        return array
            .iter()
            .enumerate()
            .map(|(index, item)| match section {
                Section::Projects => {
                    if let Some(branch) = item.as_str() {
                        let remote = data
                            .get("remoteBranches")
                            .and_then(Value::as_array)
                            .is_some_and(|branches| {
                                branches.iter().any(|value| value.as_str() == Some(branch))
                            });
                        (
                            branch.to_string(),
                            if remote {
                                "remote branch"
                            } else {
                                "local branch"
                            }
                            .into(),
                        )
                    } else if let Some(hash) = item.get("hash").and_then(Value::as_str) {
                        let short_hash = hash.chars().take(12).collect::<String>();
                        (
                            string(item, &["message"], "Commit"),
                            format!(
                                "{} · {} · {}",
                                short_hash,
                                string(item, &["author"], "Unknown author"),
                                string(item, &["date", "stats"], "")
                            ),
                        )
                    } else {
                        (
                            string(
                                item,
                                &["name", "repoName", "title", "path", "id"],
                                "Project",
                            ),
                            string(item, &["path", "projectPath", "summary", "status"], ""),
                        )
                    }
                }
                Section::Terminal => {
                    let panes = item
                        .get("panes")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    let cwd = item
                        .get("panes")
                        .and_then(Value::as_array)
                        .and_then(|panes| panes.first())
                        .and_then(|pane| pane.get("cwd"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    (
                        string(item, &["title", "name", "id"], "Terminal tab"),
                        format!("{panes} pane(s) · {cwd}"),
                    )
                }
                Section::Database => {
                    let kind = string(item, &["type"], "database object");
                    let name = string(item, &["name", "id"], "");
                    let endpoint = string(
                        item,
                        &[
                            "filePath",
                            "databaseName",
                            "host",
                            "schemaName",
                            "description",
                        ],
                        "",
                    );
                    if name.is_empty() {
                        let row_summary = item
                            .as_object()
                            .into_iter()
                            .flat_map(|object| object.iter())
                            .take(3)
                            .map(|(key, value)| {
                                let value = value
                                    .as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| value.to_string());
                                format!("{key}={}", crate::text::truncate(&value, 30))
                            })
                            .collect::<Vec<_>>()
                            .join(" · ");
                        (format!("Row {}", index + 1), row_summary)
                    } else {
                        (name, format!("{kind} · {endpoint}"))
                    }
                }
                Section::IoGateway => (
                    string(
                        item,
                        &["label", "name", "keyName", "provider", "id"],
                        "Gateway item",
                    ),
                    format!(
                        "{} · {}",
                        string(item, &["summary", "status", "detail", "type"], ""),
                        string(item, &["path"], "")
                    )
                    .trim_matches('·')
                    .trim()
                    .to_string(),
                ),
                Section::Schedule => (
                    string(item, &["name", "id"], "Schedule"),
                    format!(
                        "{} · {}",
                        string(item, &["cron", "schedule"], "Schedule"),
                        if item
                            .get("enabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            "enabled"
                        } else {
                            "paused"
                        }
                    ),
                ),
                Section::Notifications => (
                    string(item, &["title", "id"], "Notification"),
                    format!(
                        "{} · {}",
                        string(item, &["createdAt", "timestamp"], ""),
                        if item.get("readAt").is_some_and(|value| !value.is_null()) {
                            "read"
                        } else {
                            "unread"
                        }
                    ),
                ),
                Section::Settings => (
                    string(item, &["title", "name", "url"], "Settings item"),
                    string(item, &["summary", "url"], ""),
                ),
            })
            .collect();
    }
    if let Some(array) = data.as_array() {
        return array
            .iter()
            .map(|item| match section {
                Section::Projects => (
                    string(item, &["name", "path"], "File"),
                    format!(
                        "{} · {} bytes",
                        string(item, &["type"], "file"),
                        item.get("size").and_then(Value::as_u64).unwrap_or(0)
                    ),
                ),
                _ => (
                    string(item, &["name", "id", "path"], "Item"),
                    string(item, &["type", "status", "description"], ""),
                ),
            })
            .collect();
    }
    if section == Section::Settings {
        if data.get("apiKeys").and_then(Value::as_array).is_some()
            || data.get("credentials").and_then(Value::as_array).is_some()
        {
            return data
                .get("apiKeys")
                .or_else(|| data.get("credentials"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|item| {
                    (
                        string(
                            item,
                            &["keyName", "credentialName", "name", "id"],
                            "Credential",
                        ),
                        format!(
                            "{} · {}",
                            string(item, &["keyPrefix", "credentialType"], ""),
                            if item
                                .get("isActive")
                                .and_then(Value::as_bool)
                                .unwrap_or(true)
                            {
                                "active"
                            } else {
                                "inactive"
                            }
                        ),
                    )
                })
                .collect();
        }
        return [
            (
                "Server status and profile",
                "Server health, version, endpoint",
            ),
            (
                "Direct AI and IO-Gateway",
                "Connection settings and model access",
            ),
            ("Notification preferences", "Inbox and delivery preferences"),
            ("Agents", "Accounts, permissions, and MCP"),
            ("Appearance", "TUI-local theme and display options"),
            ("Git identity", "Name and email used for commits"),
            ("API keys", "Create, inspect, toggle, and revoke"),
            ("Credentials", "Stored provider and integration credentials"),
            ("Documentation", "Browse and search server documentation"),
        ]
        .into_iter()
        .map(|(title, detail)| (title.to_string(), detail.to_string()))
        .collect();
    }
    if section == Section::IoGateway
        && data.get("configured").and_then(Value::as_bool) == Some(false)
    {
        return vec![(
            "Separate admin service".into(),
            "Configure its URL and credentials in IO-Gateway settings".into(),
        )];
    }
    Vec::new()
}

/// A compact terminal edition of the Android app's built-in documentation.
/// Keeping the source in the binary makes search available when connected to a
/// remote server that does not publish its local documentation directory.
pub fn documentation_topics() -> Vec<Value> {
    [
        (
            "Getting started",
            "Connect to a Workbench server, open Projects, and select a project before using Files, Git, or Chat.",
        ),
        (
            "Chat",
            "Open a session from the project and send prompts. The project/session switcher includes pinned sessions, history, and available providers.",
        ),
        (
            "Files and Git",
            "Browse and edit project files, search and replace text, then inspect Git status and diffs before staging, committing, or pushing changes.",
        ),
        (
            "Terminal",
            "Terminal tabs and panes run on the connected Workbench host. Check the working directory before running commands that change files.",
        ),
        (
            "Database and IO-Gateway",
            "Database connections and queries run through Workbench. IO-Gateway administration uses a separate host, session, and credential boundary.",
        ),
        (
            "Settings",
            "Settings includes server status and profiles, Direct AI, notification preferences, agent permissions and MCP status, local appearance, Git identity, API keys, credentials, and this guide.",
        ),
        (
            "Schedule and Notifications",
            "Schedules run prompts on the server and publish reports to the inbox. Opening a notification marks it read; inbox changes refresh over WebSocket.",
        ),
        (
            "Key mappings · Navigation",
            "Alt+1 through Alt+7 switch Projects, Terminal, Database, IO-Gateway, Settings, Schedule, and Notifications. F1 opens help except while Terminal owns input; Ctrl+Shift+F1 opens help there. Typed question marks remain available in text input and the shell.",
        ),
        (
            "Key mappings · Projects",
            "Ctrl+K opens the project/session switcher. In the Projects section, f opens Files, g opens Git, n adds a project, c clones a workspace, e renames, and d removes the selected project.",
        ),
        (
            "Key mappings · Terminal",
            "Terminal uses direct Ctrl+Shift chords with no prefix. Ctrl+Shift+F2 creates a tab; Ctrl+Shift+F3/F4 switch tabs; Ctrl+Shift+F5/F6 split; Ctrl+Shift+F7 closes a pane; Ctrl+Shift+F8 restarts; Ctrl+Shift+F9 renames; Ctrl+Shift+F10 closes a tab; Ctrl+Shift+arrows navigate panes and tabs; Ctrl+Shift+F12 changes cwd. Unmodified F1–F12, Alt+D, PageUp/PageDown, and typed ? pass through to the shell. Ctrl+Shift+F1 opens help.",
        ),
        (
            "Key mappings · Database",
            "Enter explores, q runs SQL, n adds a connection, t tests it, PageUp/PageDown or brackets page table rows, f sets filter/sort, e edits, d deletes, p pastes rows, and x exports.",
        ),
        (
            "Key mappings · Schedule",
            "Enter shows recent runs, n creates, e edits, Space pauses or resumes, r asks for confirmation before run-now, d deletes, and a allows a reported blocked tool for that schedule.",
        ),
        (
            "Key mappings · Notifications",
            "Enter opens a report and marks it read, m marks selected read, R marks all read, d deletes, and p toggles desktop notifications when the local adapter is available.",
        ),
    ]
    .into_iter()
    .map(|(title, body)| serde_json::json!({"title":title,"summary":body,"body":body}))
    .collect()
}

fn string(item: &Value, keys: &[&str], fallback: &str) -> String {
    keys.iter()
        .find_map(|key| item.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_loads_keep_selection_and_ignore_stale_responses() {
        let mut state = WorkspaceState::default();
        let first = state.begin_load(Section::Database);
        let second = state.begin_load(Section::Database);
        assert!(!state.finish_load(
            Section::Database,
            first,
            Ok(serde_json::json!({"old": true}))
        ));
        assert!(state.finish_load(
            Section::Database,
            second,
            Ok(serde_json::json!({"connections": []}))
        ));
        state.move_selection(Section::Database, 3, 5);
        let page = state.page(Section::Database);
        assert_eq!(page.selected, 3);
        assert_eq!(
            page.data.as_ref().unwrap()["connections"],
            serde_json::json!([])
        );
    }

    #[test]
    fn gateway_has_no_workbench_bearer_route() {
        assert_eq!(initial_route(Section::IoGateway), None);
        assert_eq!(
            initial_route(Section::Database),
            Some(&["api", "database", "connections"][..])
        );
    }

    #[test]
    fn documentation_and_server_profiles_have_keyboard_rows_without_secret_values() {
        let docs = serde_json::json!({"documentation": documentation_topics()});
        assert!(
            workspace_items(Section::Settings, Some(&docs))
                .iter()
                .any(|(title, _)| title == "Key mappings · Terminal")
        );

        let profiles = serde_json::json!({
            "profiles":[{
                "name":"Private",
                "url":"https://server.example",
                "hasSavedSignIn":true,
                "token":"profile-secret"
            }]
        });
        assert_eq!(
            workspace_items(Section::Settings, Some(&profiles)),
            [("Private".into(), "https://server.example".into())]
        );
        let displayed = safe_json_text(&profiles);
        assert!(!displayed.contains("profile-secret"));
        assert!(displayed.contains("[masked]"));
    }

    #[test]
    fn git_branch_and_commit_lists_render_names_instead_of_generic_projects() {
        let branches = serde_json::json!({
            "branches": ["main", "origin/topic/ui"],
            "localBranches": ["main"],
            "remoteBranches": ["origin/topic/ui"]
        });
        assert_eq!(
            workspace_items(Section::Projects, Some(&branches)),
            [
                ("main".into(), "local branch".into()),
                ("origin/topic/ui".into(), "remote branch".into())
            ]
        );
        assert_eq!(
            workspace_record(Section::Projects, Some(&branches), 1),
            Some(&serde_json::json!("origin/topic/ui"))
        );

        let commits = serde_json::json!({
            "commits": [{
                "hash": "0123456789abcdef0123456789abcdef01234567",
                "message": "Keep the branch context",
                "author": "Ada",
                "date": "2026-12-28",
                "stats": "2 files changed"
            }]
        });
        let items = workspace_items(Section::Projects, Some(&commits));
        assert_eq!(items[0].0, "Keep the branch context");
        assert!(items[0].1.contains("0123456789ab"));
        assert_eq!(
            workspace_record(Section::Projects, Some(&commits), 0)
                .and_then(|item| item.get("hash"))
                .and_then(Value::as_str),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
    }

    #[test]
    fn safe_json_text_redacts_credentials_without_hiding_usage_counters() {
        let value = serde_json::json!({
            "input_tokens": 1200,
            "output_tokens": 3400,
            "token_count": 4600,
            "api_key": "gateway-secret",
            "refresh_token": "refresh-secret",
            "password": "db-secret",
            "hasPassword": true,
            "api_key_required": true
        });

        let displayed = safe_json_text(&value);
        assert!(displayed.contains("1200"), "{displayed}");
        assert!(displayed.contains("3400"), "{displayed}");
        assert!(displayed.contains("4600"), "{displayed}");
        assert!(displayed.contains("\"hasPassword\": true"), "{displayed}");
        assert!(
            displayed.contains("\"api_key_required\": true"),
            "{displayed}"
        );
        for secret in ["gateway-secret", "refresh-secret", "db-secret"] {
            assert!(!displayed.contains(secret), "{displayed}");
        }
        assert_eq!(displayed.matches("[masked]").count(), 3, "{displayed}");
    }
}
