# `/goal` command acceptance

## AC-001: Provider-native execution

- Codex `/goal` uses the Codex app-server thread goal API and is never sent as ordinary prompt text.
- Claude Code `/goal` is forwarded unchanged to the native Claude CLI, where the CLI owns goal evaluation and continuation.
- Tests: Rust chat-command catalog/preparation and Codex app-server protocol tests; Claude provider forwarding test.

## AC-002: Goal lifecycle

- Codex supports viewing, setting, editing, pausing, resuming, replacing, and clearing a goal.
- Objectives are non-empty and limited to 4,000 Unicode characters. Replacing an unfinished goal requires confirmation and detects stale confirmation.
- Tests: Rust goal command parsing/dispatch tests and server endpoint tests.

## AC-003: Native state and session safety

- Goal state stays in the provider's native session; Codex native thread IDs remain linked to the Workbench session.
- Operations validate provider, project, session, command identity, and supported runtime. They do not relax model permissions or sandbox settings.
- Tests: Rust session-boundary tests and Codex thread-start/sandbox assertions.

## AC-004: Web and mobile behavior

- Web and native Android both suggest `/goal`, dispatch Codex operations without creating chat turns, and preserve the draft when the user cancels or an operation fails.
- Claude's native `/goal` remains a normal provider command in both clients.
- Tests: browser slash-command tests, KMP API tests, and Android composer UI tests.

## AC-005: Manual verification

- Exercise Codex set/view/edit/pause/resume/clear through an isolated/fake app-server without model requests.
- Exercise Claude command forwarding with a fake CLI, and exercise the web and Android composer flows against a local test server.
- Record exact commands and observed results before completion.

## Verification record — 2026-12-09

- `cargo test -p iowb-core -p iowb-server -p iowb-protocol -p iowb-tui` — passed.
- `cargo test -p iowb-core codex_goal_lifecycle_uses_native_app_server_and_preserves_thread_settings -- --nocapture` — passed; the fake app-server observed native thread creation and the complete goal lifecycle, including stale edit/replacement rejection, with no model request.
- `cargo test -p iowb-core claude_goal_command_reaches_the_native_cli_unchanged -- --nocapture` — passed; the fake Claude CLI received `/goal review this project` unchanged.
- `node --test crates/iowb-ui/tests/chat-slash-commands.test.cjs` — 15 passed, 0 failed; includes goal input, replacement cancellation, created-session adoption, errors, and draft retention.
- `gradle :shared:jvmTest --tests 'io.workbench.mobile.shared.ChatCommandsTest'` — passed.
- `gradle :webHarness:compileKotlinJs` — passed.
- `gradle :androidApp:assembleDebug -Piowb.release.versionCode=100062 -Piowb.release.versionName=0.1.96-goal-support` — passed. The ARM64 APK certificate SHA-256 is `813207432b2bf5d20f92c3f20c8f331926cc8ae557bf6f2964abe370da770859`, version code `100062`; uploaded size and MD5 match the local artifact.
- The broader `gradle :shared:jvmTest` run completed 597 tests and failed 21 in `MobileControllerChatTest`, `MobileControllerRecoveryTest`, and `MobileControllerStateTest`; the focused `ChatCommandsTest` passed.
- The emulator installed the APK but opened a separate Paperclip sign-in activity at `http://localhost:8765`; the native Workbench composer could not be exercised against an isolated test server. Android goal dialogs still need a connected end-to-end UI check.

APK: [ARM64 debug build on Gofile](https://gofile.io/d/Ff1i1HwX). Local SHA-256: `6795d485a61189be053832dee2ee859b823ed9e8031851ddd2eac5272b6764cf`.
