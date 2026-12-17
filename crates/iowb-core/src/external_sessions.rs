// Provider-owned session discovery and transcript normalization are organized
// by source and message lifecycle.
mod resume_visibility;

pub(crate) use resume_visibility::mark_claude_transcript_cli_resumable;

include!("external_sessions/preamble.rs");
include!("external_sessions/discovery.rs");
include!("external_sessions/provider_sources.rs");
include!("external_sessions/messages.rs");
include!("external_sessions/gemini_and_formatting.rs");
include!("external_sessions/message_utils.rs");

#[cfg(test)]
mod tests {
    include!("external_sessions/tests.rs");
}
