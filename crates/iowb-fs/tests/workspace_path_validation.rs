use iowb_fs::WorkspacePathValidator;

// The paths below do not exist on disk, so these tests only exercise path rules.
fn validator() -> WorkspacePathValidator {
    WorkspacePathValidator::new("/home/iowb-test-root/work")
}

// AC-001: a folder outside the workspace root is reported as outside the root,
// not as a system-critical directory.
#[tokio::test]
async fn ac_001_folder_outside_workspace_root_reports_outside_root() {
    let error = validator()
        .validate_path("/home/iowb-test-root/other", false)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("must be within the allowed workspace root"));
    assert!(!error.contains("system-critical"));
}

// AC-002: system-critical directories are still rejected as system-critical.
#[tokio::test]
async fn ac_002_system_critical_directory_is_still_rejected() {
    let error = validator()
        .validate_path("/etc/passwd", false)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("system-critical"));
}

// AC-003: a folder inside the workspace root is still accepted.
#[tokio::test]
async fn ac_003_folder_inside_workspace_root_is_accepted() {
    let resolved = validator()
        .validate_path("/home/iowb-test-root/work/project", false)
        .await
        .unwrap();

    assert_eq!(
        resolved,
        std::path::PathBuf::from("/home/iowb-test-root/work/project")
    );
}

// AC-001: resolving an outside symlink to a path inside the workspace remains accepted.
#[cfg(unix)]
#[tokio::test]
async fn ac_001_symlink_alias_resolving_inside_workspace_remains_accepted() {
    let temp_root = std::env::current_dir().unwrap().join(format!(
        ".iowb-fs-link-test-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
    ));
    let workspace_root = temp_root.join("workspace");
    let target = workspace_root.join("project");
    let alias = temp_root.join("project-alias");
    tokio::fs::create_dir_all(&target).await.unwrap();
    std::os::unix::fs::symlink(&target, &alias).unwrap();

    let result = WorkspacePathValidator::new(&workspace_root)
        .validate_path(&alias, false)
        .await;

    tokio::fs::remove_dir_all(temp_root).await.unwrap();
    assert_eq!(result.unwrap(), target);
}
