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

- Web and native Android both suggest `/goal`, dispatch Codex goal operations through the dedicated endpoint, and preserve the draft when the user cancels or an operation fails.
- Workbench does not send an ordinary prompt or create a chat turn for Codex goal management. Codex may start its own goal run when `thread/goal/set` activates a goal; this is provider-owned execution, separate from Workbench calling `turn/start`.
- Claude's native `/goal` remains a normal provider command in both clients.
- Tests: browser slash-command tests, KMP API tests, and Android composer UI tests.

## AC-005: Manual verification

- Exercise Codex set/view/edit/pause/resume/clear through an isolated/fake app-server without model requests.
- Exercise Claude command forwarding with a fake CLI, and exercise the web and Android composer flows against a local test server.
- Record exact commands and observed results before completion.

## Verification record — 2026-12-09

### Research note

Codex app-server documentation describes `thread/goal/get`, `thread/goal/set`,
and `thread/goal/clear` as the API for the same persisted state managed by
`/goal`; the goal objective must be non-empty and no longer than 4,000
characters. `turn/start` remains a separate method. An isolated Codex CLI
0.158.0 experiment on a persisted thread showed that setting a goal to `active`
can emit `turn/started` without Workbench sending `turn/start`. The app therefore
owns goal state through the goal API while Codex owns any execution that follows
activation. Sources: [Codex app-server goal API](https://learn.chatgpt.com/docs/app-server#manage-a-thread-goal)
and [built-in slash commands](https://learn.chatgpt.com/docs/developer-commands#built-in-slash-commands).

- `cargo test -p iowb-core -p iowb-server -p iowb-protocol -p iowb-tui` — passed.
- `cargo test -p iowb-core codex_goal_lifecycle_uses_native_app_server_and_preserves_thread_settings -- --nocapture` — passed; the fake app-server observed native thread creation and the complete goal lifecycle, including stale edit/replacement rejection, with no model request.
- `cargo test -p iowb-core claude_goal_command_reaches_the_native_cli_unchanged -- --nocapture` — passed; the fake Claude CLI received `/goal review this project` unchanged.
- `node --test crates/iowb-ui/tests/chat-slash-commands.test.cjs` — 15 passed, 0 failed; includes goal input, replacement cancellation, created-session adoption, errors, and draft retention.
- `gradle :shared:jvmTest --tests 'io.workbench.mobile.shared.ChatCommandsTest'` — passed.
- `gradle :webHarness:compileKotlinJs` — passed.
- `gradle :androidApp:assembleDebug -Piowb.release.versionCode=100062 -Piowb.release.versionName=0.1.96-goal-support` — passed. The ARM64 APK certificate SHA-256 is `813207432b2bf5d20f92c3f20c8f331926cc8ae557bf6f2964abe370da770859`, version code `100062`; uploaded size and MD5 match the local artifact.
- The current `gradle :shared:jvmTest` run completed 597 tests and failed 21 in `MobileControllerChatTest`, `MobileControllerRecoveryTest`, and `MobileControllerStateTest`. At the pre-feature baseline `8fa8477`, the same 21 tests failed among 596 tests; the new `ChatCommandsTest` goal case passed in isolation. These failures predate the goal implementation.
- On Android emulator `emulator-5554` (API 35), the app was connected to the isolated server with `adb reverse tcp:18101 tcp:18101`. The composer suggested `/goal`. In an existing chat, `/goal` set `Verify Android goal objective`; `/goal` displayed it; `/goal edit` changed it to `Edited on Android`; `/goal pause` and `/goal resume` changed status; `/goal Replaced on Android` was first cancelled (the draft remained) and then confirmed; `/goal clear` removed it. A fresh chat then ran `/goal` with `Create a goal from new Android chat`; the app adopted the returned session, which had zero messages and linked `thread-manual-goal-android-new`. `/goal clear` removed that goal too. The fake app-server log contains no `turn/start` request and the goal-state file was absent at the end.
- The web composer exercised Codex set, view, edit (`Review the README for key points` → `Review the README and list risks`), pause, resume, replacement confirmation/cancellation, and clear against the same fake app-server. The separate fake-Claude regression test received `/goal review this project` unchanged.
- In a fresh web chat against the isolated server and fake Claude CLI, selecting Claude and sending `/goal review this project` completed successfully. The fake CLI log recorded a Claude user event whose content was exactly `/goal review this project`, and the UI displayed `Fake Claude completed`; no real model was called.
- In a fresh Android chat on `emulator-5554`, selected Claude and sent `/goal review mobile Claude flow`. The fake CLI log recorded that exact user event, and the app displayed `Fake Claude completed`; no real model was called. After the run, restored the emulator to its saved `127.0.0.1:18137` server profile and removed the temporary `18101` ADB reverse mapping. The saved server was offline at cleanup.
- During Android setup, a test entry containing the literal text `/goal%20edit` was treated as ordinary text and failed against the fake CLI. It did not reach a real model; the intended slash-command lifecycle was then completed with actual spaces and the fixture goal was cleared.
- The earlier Android install attempt opened a different app; the later API 35 run installed and launched `io.workbench.mobile` version `0.1.96-goal-support` and completed the isolated composer flow above.

APK: [ARM64 debug build on Gofile](https://gofile.io/d/Ff1i1HwX). Local SHA-256: `6795d485a61189be053832dee2ee859b823ed9e8031851ddd2eac5272b6764cf`.
