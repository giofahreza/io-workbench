#[test]
fn ac_002_terminal_workspace_documents_are_user_scoped_and_revision_checked() {
    let storage = Storage::open(":memory:").expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    storage
        .create_user("terminal-other", "terminal-other", "hash")
        .expect("create second user");

    assert_eq!(
        storage.load_terminal_workspace("terminal-owner").unwrap(),
        None
    );
    assert_eq!(
        storage.load_terminal_workspace("terminal-other").unwrap(),
        None
    );

    let revision = storage
        .save_terminal_workspace("terminal-owner", 0, r#"{"tabs":[]}"#)
        .expect("create the owner's workspace");
    assert_eq!(revision, 1);
    assert_eq!(
        storage.load_terminal_workspace("terminal-other").unwrap(),
        None
    );

    assert_eq!(
        storage.load_terminal_workspace("terminal-owner").unwrap(),
        Some(StoredTerminalWorkspace {
            revision: 1,
            workspace_json: r#"{"tabs":[]}"#.to_string(),
        })
    );

    let next = storage
        .save_terminal_workspace("terminal-owner", revision, r#"{"tabs":[1]}"#)
        .expect("update workspace with the current revision");
    assert_eq!(next, 2);
    assert!(matches!(
        storage.save_terminal_workspace("terminal-owner", revision, r#"{"tabs":[]}"#),
        Err(StorageError::Conflict)
    ));
}

#[test]
fn ac_002_terminal_workspace_is_restored_when_storage_reopens() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "iowb-terminal-workspace-{}-{nonce}",
        std::process::id()
    ));
    let path = root.join("storage.sqlite");
    let storage = Storage::open(&path).expect("open storage");
    storage
        .create_user("terminal-owner", "terminal-owner", "hash")
        .expect("create owner");
    storage
        .save_terminal_workspace("terminal-owner", 0, r#"{"tabs":[{"id":"tab-a"}]}"#)
        .expect("save workspace");
    drop(storage);

    let reopened = Storage::open(&path).expect("reopen storage");
    let restored = reopened
        .load_terminal_workspace("terminal-owner")
        .expect("load workspace")
        .expect("workspace row");
    assert_eq!(restored.revision, 1);
    assert_eq!(restored.workspace_json, r#"{"tabs":[{"id":"tab-a"}]}"#);

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}
