// Agent execution is grouped by state, lifecycle, usage persistence, and
// process ownership so each implementation file remains easy to navigate.
include!("types.rs");
include!("interactions.rs");
include!("manager.rs");
include!("claude.rs");
include!("usage.rs");
include!("codex_usage.rs");
include!("process_ownership.rs");
include!("process_control.rs");
include!("unattended.rs");
include!("defaults.rs");
