use iowb_fs::WorkspacePathValidator;

async fn wait_for_terminal_process_exit(processes: &ProcessManager, process_id: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if matches!(
                processes.terminal_snapshot(process_id, 0).await,
                Ok(snapshot) if !snapshot.running
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("wait for terminal process to stop");
}

fn terminal_workspace_manager(
    storage: Storage,
    processes: ProcessManager,
) -> TerminalWorkspaceManager {
    TerminalWorkspaceManager::new(
        storage,
        processes,
        WorkspacePathValidator::new(std::env::current_dir().expect("current directory")),
    )
}

#[tokio::test]
async fn ac_002_terminal_workspace_tabs_and_panes_are_user_scoped_and_host_restart_stops_shells() {
    let storage = Storage::open(":memory:").expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    storage
        .create_user("terminal-other", "terminal-other", "hash")
        .expect("create second user");
    let processes = ProcessManager::new();
    let manager = terminal_workspace_manager(storage.clone(), processes.clone());
    let cwd = std::env::current_dir()
        .expect("current directory")
        .to_string_lossy()
        .into_owned();

    let created = manager
        .create_tab(
            "terminal-owner",
            iowb_protocol::TerminalTabCreateRequest {
                title: "Project shell".into(),
                cwd: cwd.clone(),
                cols: 80,
                rows: 24,
            },
        )
        .await
        .expect("create tab");
    let tab = created.tabs.first().expect("created tab");
    let tab_id = tab.id.clone();
    let first_pane_id = tab.panes[0].id.clone();
    let first_process_id = tab.panes[0].process_id.clone().expect("first pane process");
    assert!(tab.panes[0].running);

    assert!(
        manager
            .load_workspace("terminal-other")
            .await
            .expect("load other user's workspace")
            .tabs
            .is_empty()
    );
    assert!(
        manager
            .process_for_pane("terminal-other", &first_pane_id)
            .await
            .is_err()
    );

    let split = manager
        .split_pane(
            "terminal-owner",
            &tab_id,
            iowb_protocol::TerminalPaneSplitRequest {
                pane_id: first_pane_id.clone(),
                direction: iowb_protocol::TerminalSplitDirection::Vertical,
                cols: 40,
                rows: 24,
            },
        )
        .await
        .expect("split pane");
    assert_eq!(split.tabs[0].panes.len(), 2);
    let second_pane_id = split.tabs[0].panes[1].id.clone();
    let second_process_id = split.tabs[0].panes[1]
        .process_id
        .clone()
        .expect("second pane process");
    assert!(
        manager
            .owns_process("terminal-owner", &second_process_id)
            .await
    );
    assert!(
        !manager
            .owns_process("terminal-other", &second_process_id)
            .await
    );

    let renamed = manager
        .rename_tab("terminal-owner", &tab_id, "Renamed shell")
        .await
        .expect("rename tab");
    assert_eq!(renamed.tabs[0].title, "Renamed shell");

    let invalid_layout = iowb_protocol::TerminalPaneLayout::Pane {
        pane_id: first_pane_id.clone(),
    };
    assert!(
        manager
            .set_layout(
                "terminal-owner",
                &tab_id,
                iowb_protocol::TerminalPaneLayoutRequest {
                    layout: invalid_layout,
                },
            )
            .await
            .is_err()
    );

    let after_pane_close = manager
        .close_pane("terminal-owner", &tab_id, &second_pane_id)
        .await
        .expect("close second pane");
    assert_eq!(after_pane_close.tabs[0].panes.len(), 1);
    assert!(matches!(
        after_pane_close.tabs[0].layout,
        iowb_protocol::TerminalPaneLayout::Pane { .. }
    ));

    let restarted = terminal_workspace_manager(storage, ProcessManager::new())
        .load_workspace("terminal-owner")
        .await
        .expect("load workspace after host runtime restart");
    assert_eq!(restarted.tabs[0].title, "Renamed shell");
    assert_eq!(restarted.tabs[0].panes[0].cwd, cwd);
    assert_eq!(restarted.tabs[0].panes.len(), 1);
    assert_eq!(restarted.tabs[0].panes[0].process_id, None);
    assert!(!restarted.tabs[0].panes[0].running);

    let _ = processes.abort(&first_process_id).await;
    let _ = processes.abort(&second_process_id).await;
}

#[tokio::test]
async fn ac_003_terminal_pane_split_close_and_restart_preserve_workspace() {
    let storage = Storage::open(":memory:").expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    let processes = ProcessManager::new();
    let manager = terminal_workspace_manager(storage, processes.clone());
    let initial_cwd = std::env::current_dir()
        .expect("current directory")
        .to_string_lossy()
        .into_owned();

    let created = manager
        .create_tab(
            "terminal-owner",
            iowb_protocol::TerminalTabCreateRequest {
                title: "Pane lifecycle".into(),
                cwd: initial_cwd.clone(),
                cols: 80,
                rows: 24,
            },
        )
        .await
        .expect("create tab");
    let tab_id = created.tabs[0].id.clone();
    let first_pane_id = created.tabs[0].panes[0].id.clone();
    let first_process_id = created.tabs[0].panes[0]
        .process_id
        .clone()
        .expect("first process");

    let horizontal = manager
        .split_pane(
            "terminal-owner",
            &tab_id,
            iowb_protocol::TerminalPaneSplitRequest {
                pane_id: first_pane_id.clone(),
                direction: iowb_protocol::TerminalSplitDirection::Horizontal,
                cols: 80,
                rows: 12,
            },
        )
        .await
        .expect("split horizontally");
    assert!(matches!(
        horizontal.tabs[0].layout,
        iowb_protocol::TerminalPaneLayout::Split {
            direction: iowb_protocol::TerminalSplitDirection::Horizontal,
            ..
        }
    ));
    let second_pane_id = horizontal.tabs[0].panes[1].id.clone();
    let second_process_id = horizontal.tabs[0].panes[1]
        .process_id
        .clone()
        .expect("second process");

    let vertical = manager
        .split_pane(
            "terminal-owner",
            &tab_id,
            iowb_protocol::TerminalPaneSplitRequest {
                pane_id: second_pane_id.clone(),
                direction: iowb_protocol::TerminalSplitDirection::Vertical,
                cols: 40,
                rows: 12,
            },
        )
        .await
        .expect("split vertically");
    assert_eq!(vertical.tabs[0].panes.len(), 3);
    assert!(matches!(
        vertical.tabs[0].layout,
        iowb_protocol::TerminalPaneLayout::Split { ref second, .. }
            if matches!(**second, iowb_protocol::TerminalPaneLayout::Split {
                direction: iowb_protocol::TerminalSplitDirection::Vertical,
                ..
            })
    ));
    let third_pane_id = vertical.tabs[0].panes[2].id.clone();
    let third_process_id = vertical.tabs[0].panes[2]
        .process_id
        .clone()
        .expect("third process");

    let resized = manager
        .resize_pane("terminal-owner", &first_pane_id, 120, 40)
        .await
        .expect("resize first pane");
    let resized_pane = resized.tabs[0]
        .panes
        .iter()
        .find(|pane| pane.id == first_pane_id)
        .expect("resized pane");
    assert_eq!((resized_pane.cols, resized_pane.rows), (120, 40));

    let saved_folder = std::env::temp_dir().to_string_lossy().into_owned();
    manager
        .set_pane_cwd("terminal-owner", &second_pane_id, &saved_folder)
        .await
        .expect("save second pane folder");
    processes
        .abort(&second_process_id)
        .await
        .expect("stop second pane shell");
    wait_for_terminal_process_exit(&processes, &second_process_id).await;
    let restarted = manager
        .restart_pane("terminal-owner", &second_pane_id, 90, 30)
        .await
        .expect("restart second pane in its saved folder");
    let restarted_pane = restarted.tabs[0]
        .panes
        .iter()
        .find(|pane| pane.id == second_pane_id)
        .expect("restarted pane");
    let restarted_process_id = restarted_pane
        .process_id
        .clone()
        .expect("restarted process");
    assert!(restarted_pane.running);
    assert_eq!(restarted_pane.cwd, saved_folder);
    assert_eq!((restarted_pane.cols, restarted_pane.rows), (90, 30));
    assert_ne!(restarted_process_id, second_process_id);

    let after_pane_close = manager
        .close_pane("terminal-owner", &tab_id, &third_pane_id)
        .await
        .expect("close third pane");
    assert_eq!(after_pane_close.tabs[0].panes.len(), 2);
    wait_for_terminal_process_exit(&processes, &third_process_id).await;

    let after_tab_close = manager
        .close_tab("terminal-owner", &tab_id)
        .await
        .expect("close tab");
    assert!(after_tab_close.tabs.is_empty());
    for process_id in [first_process_id, restarted_process_id] {
        wait_for_terminal_process_exit(&processes, &process_id).await;
    }
}

#[tokio::test]
async fn ac_005_terminal_host_restart_restores_stopped_panes() {
    let storage = Storage::open(":memory:").expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    let original_processes = ProcessManager::new();
    let original_manager = terminal_workspace_manager(storage.clone(), original_processes.clone());
    let cwd = std::env::current_dir()
        .expect("current directory")
        .to_string_lossy()
        .into_owned();
    let created = original_manager
        .create_tab(
            "terminal-owner",
            iowb_protocol::TerminalTabCreateRequest {
                title: "Restart check".into(),
                cwd: cwd.clone(),
                cols: 80,
                rows: 24,
            },
        )
        .await
        .expect("create tab");
    let pane = &created.tabs[0].panes[0];
    let pane_id = pane.id.clone();
    let old_process_id = pane.process_id.clone().expect("running process id");

    let restarted_processes = ProcessManager::new();
    let restarted_manager = terminal_workspace_manager(storage, restarted_processes.clone());
    let restored = restarted_manager
        .load_workspace("terminal-owner")
        .await
        .expect("load workspace after host restart");
    let stopped = &restored.tabs[0].panes[0];
    assert_eq!(stopped.id, pane_id);
    assert_eq!(stopped.cwd, cwd);
    assert_eq!(stopped.process_id, None);
    assert!(!stopped.running);

    let running = restarted_manager
        .restart_pane("terminal-owner", &pane_id, 100, 32)
        .await
        .expect("start a new shell in the saved folder");
    let pane = &running.tabs[0].panes[0];
    assert_eq!(pane.cwd, cwd);
    assert!(pane.running);
    assert_ne!(pane.process_id.as_deref(), Some(old_process_id.as_str()));
    let new_process_id = pane.process_id.clone().expect("new process id");

    let _ = original_processes.abort(&old_process_id).await;
    let _ = restarted_processes.abort(&new_process_id).await;
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[tokio::test]
async fn ac_003_terminal_workspace_tracks_live_shell_cwd_for_restart() {
    let root = std::env::temp_dir().join(format!("iowb-workspace-cwd-{}", Uuid::new_v4()));
    let start = root.join("projects").join("start");
    let next = root.join("projects").join("next");
    std::fs::create_dir_all(&start).expect("create starting folder");
    std::fs::create_dir_all(&next).expect("create next folder");
    let start = start.canonicalize().expect("resolve starting folder");
    let next = next.canonicalize().expect("resolve next folder");

    let storage = Storage::open(":memory:").expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    let processes = ProcessManager::new();
    let manager = TerminalWorkspaceManager::new(
        storage,
        processes.clone(),
        WorkspacePathValidator::new(root.clone()),
    );
    let created = manager
        .create_tab(
            "terminal-owner",
            iowb_protocol::TerminalTabCreateRequest {
                title: "Working folder check".into(),
                cwd: start.to_str().expect("UTF-8 starting folder").into(),
                cols: 80,
                rows: 24,
            },
        )
        .await
        .expect("create terminal tab");
    let pane = &created.tabs[0].panes[0];
    let pane_id = pane.id.clone();
    let process_id = pane.process_id.clone().expect("running process id");

    processes
        .write_input(&process_id, format!("cd {}\n", next.display()).into_bytes())
        .await
        .expect("send cd to shell");
    let observed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(cwd) = manager
                .observe_process_cwd(&process_id)
                .await
                .expect("observe shell folder")
            {
                break cwd;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("save current shell folder");
    assert_eq!(observed, next.to_str().expect("UTF-8 next folder"));
    let saved = manager
        .load_workspace("terminal-owner")
        .await
        .expect("reload saved workspace");
    assert_eq!(saved.tabs[0].panes[0].cwd, observed);

    processes
        .abort(&process_id)
        .await
        .expect("stop original shell");
    wait_for_terminal_process_exit(&processes, &process_id).await;
    let restarted = manager
        .restart_pane("terminal-owner", &pane_id, 80, 24)
        .await
        .expect("restart terminal in saved folder");
    let restarted_process_id = restarted.tabs[0].panes[0]
        .process_id
        .clone()
        .expect("new process id");
    assert_eq!(restarted.tabs[0].panes[0].cwd, observed);
    assert_eq!(
        processes
            .terminal_working_directory(&restarted_process_id)
            .await
            .as_deref(),
        Some(observed.as_str()),
    );
    processes
        .abort(&restarted_process_id)
        .await
        .expect("stop restarted shell");
    wait_for_terminal_process_exit(&processes, &restarted_process_id).await;
    std::fs::remove_dir_all(root).expect("remove test workspace");
}

#[tokio::test]
async fn terminal_cwd_event_after_pane_removal_is_ignored_and_stops_orphaned_pty() {
    let storage = Storage::open(":memory:").expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    let processes = ProcessManager::new();
    let manager = terminal_workspace_manager(storage.clone(), processes.clone());
    let cwd = std::env::current_dir()
        .expect("current directory")
        .to_string_lossy()
        .into_owned();

    let created = manager
        .create_tab(
            "terminal-owner",
            iowb_protocol::TerminalTabCreateRequest {
                title: "Close race check".into(),
                cwd,
                cols: 80,
                rows: 24,
            },
        )
        .await
        .expect("create tab");
    let process_id = created.tabs[0].panes[0]
        .process_id
        .clone()
        .expect("running process id");

    let stored = storage
        .load_terminal_workspace("terminal-owner")
        .expect("load stored workspace")
        .expect("workspace was saved");
    storage
        .save_terminal_workspace("terminal-owner", stored.revision, r#"{"tabs":[]}"#)
        .expect("remove the pane as a close request would");

    assert!(
        manager
            .observe_process_cwd(&process_id)
            .await
            .expect("late cwd event is ignored")
            .is_none()
    );
    wait_for_terminal_process_exit(&processes, &process_id).await;
    assert!(
        manager
            .load_workspace("terminal-owner")
            .await
            .expect("load cleaned workspace")
            .tabs
            .is_empty()
    );
}
