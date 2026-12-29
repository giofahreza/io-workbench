// Core runtime state, sessions, provider execution, and recovery are split
// by responsibility below while remaining one private module namespace.
mod chat_commands;
#[path = "core/chat_goals.rs"]
mod chat_goals;
pub mod claude_approval;
pub mod claude_bridge;
mod codex_app_server;
mod external_sessions;

include!("core/preamble.rs");
include!("core/session_lifecycle.rs");
include!("core/app_state/mod.rs");
include!("core/terminal_workspace.rs");
include!("core/auth.rs");
include!("core/sessions/mod.rs");
include!("core/session_helpers.rs");
include!("core/agent_runtime/mod.rs");
include!("core/managers.rs");
include!("core/direct_ai.rs");
include!("core/agent_commands/mod.rs");
include!("core/codex_normalizer.rs");
include!("core/claude_gemini_normalizers.rs");
include!("core/runtime_and_auth_utils.rs");

#[cfg(test)]
mod tests {
    // Agent command settings are process-wide; tests that replace them must not overlap.
    static ENVIRONMENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    include!("core/tests/fixtures_and_sessions.rs");
    include!("core/tests/normalizers.rs");
    include!("core/tests/canonical_final_output.rs");
    include!("core/tests/claude_history.rs");
    include!("core/tests/chat_commands.rs");
    include!("core/tests/context_rollover.rs");
    include!("core/tests/history_windows.rs");
    include!("core/tests/session_recovery.rs");
    include!("core/tests/runtime_and_models.rs");
    include!("core/tests/codex_configuration_and_usage.rs");
    include!("core/tests/unattended.rs");
    include!("core/tests/terminal_workspace.rs");
}
