# Mobile terminal recovery validation

Validated on 2026-11-23 (Asia/Jakarta).

## Scope note

These results cover the earlier single-terminal text-stream recovery path.
They are useful evidence for process startup, reconnect ordering, and replay
deduplication, but they do not validate the full Ghostty tabs-and-panes
workspace or arbitrary Base64 PTY bytes. Newer emulator checks at the end
include retained output recovery and one replay-gap case; the remaining limits
are listed there.

## Changes and regression coverage

| Problem | Behavior after the fix | Verification |
|---|---|---|
| Firebase configuration is absent from the APK | Skip optional push registration and continue connecting | Android emulator log confirms registration was skipped; terminal and WebSocket work |
| WebSocket is unavailable when opening Terminal | Create the PTY through HTTP and subscribe when the stream recovers | Native Android UI created exactly one process with WebSockets blocked; restored connection recovered its prompt |
| Socket connects before the delayed process-start response supplies its ID | Refresh the subscription after receiving the ID, including an already healthy socket | Native Android UI with a five-second delayed POST response; initial prompt appeared without another reconnect |
| Replay overlaps live output or a replacement connection | Merge by immutable per-process sequence, retaining order and real repeated output | Server PTY/WebSocket integration test, shared controller tests, native command input and reconnect |
| Replay includes chunks already cleared or trimmed | Keep a sequence floor and reject discarded chunks | Shared controller tests exercise clear, the 1,000-chunk limit, and subsequent new output |
| Service account advertises `nologin` | Fall back to a usable `sh`; retain valid configured shells | Actual Oracle Linux PTYs as the service user, with valid Bash and `nologin`, in a directory containing spaces |
| Shell path has spaces, is missing, is nonexecutable, names a directory, or contains shell syntax | Quote executable paths, fall back for unusable paths, and avoid evaluating the value as commands | JVM subprocess test; Termux retains its `bash -l` arguments |
| Another chat subscription is active while a terminal starts | Preserve that subscription when adding the terminal ID | Shared controller delayed-start test |
| Older servers omit output sequences | Decode legacy frames and retain repeated unsequenced text | Protocol and shared controller tests |

The delayed-start Android test observed the socket connecting at 18:45:54.660
UTC and the held successful POST response at 18:45:59.462 UTC. The prompt
appeared after that response without forcing a reconnect. Commands entered
through the native terminal (`echo FIXED_REPLAY_ONCE` and `pwd`) succeeded in
the selected project. Screenshots before and after reconnect showed the same
transcript without duplicate replay.

## Automated results

| Suite | Passed | Failed |
|---|---:|---:|
| Rust core, protocol, server, storage, TUI, UI | 1,085 | 0 |
| Rust process | 9 | 0 |
| Web and browser | 76 | 0 |
| Server integration, including terminal replay | 33 | 0 |
| Mobile shared JVM | 807 | 0 |
| Total | 2,010 | 0 |

The full acceptance runner completed successfully. The process tests were run
separately because the active runner started before its package list was
extended; future runs include them. One pre-existing Rust test remains ignored
and the pre-existing Git `FETCH_HEAD` compatibility test remains explicitly
excluded. Neither is included in the passed total. Android compilation and
`assembleDebug` also succeeded.

Reproduce with JDK 21, Android SDK 36, Gradle, Rust 1.93.1, and Playwright with
Chromium installed:

```sh
PLAYWRIGHT_MODULE=/path/to/playwright node scripts/test-provider-acceptance.mjs
cd apps/mobile
gradle --offline :shared:jvmTest :androidApp:assembleDebug
```

Manual Android checks used an Android 16/API 36 ARM64 emulator, the native UI,
an isolated actual Workbench server, and a proxy controlling WebSocket
availability and HTTP response timing. Linux checks used temporary PTYs on
Oracle; the deployed Workbench service was not changed or restarted. These
checks cover terminal recovery, not the remaining provider onboarding/device
cases recorded in `plan.md`.

## Delivered build and compatibility

- ARM64 APK: `0.1.89-terminal-recovery`, version code `100016`.
- Download: https://gofile.io/d/XW040TQe
- Size: 11,495,373 bytes; upload size and MD5 matched the local tested APK.
- SHA-256: `cc260955baf686255b2f75042faae53eb8ecd7edfb4d5512dc73867f20d8dbab`.
- Signing certificate SHA-256: `e11d4f88ea8d840b84f3e4621df12cbffec99ba7a1d13df084d9e82bb5231961`.

The original Linux signing key was unavailable. The user explicitly authorized
uninstalling the previous app and reinstalling a build signed with the existing
Mac key. This APK cannot update an installation signed with the original key;
that installation requires uninstall/reinstall. An update over the emulator's
same-key build was also verified and retained its connection preferences.

Deploy both the updated server and mobile app for sequence-based replay
deduplication. Wire fields remain backward compatible, but older servers do not
provide chunk identities and cannot support this deduplication guarantee.

Local evidence is retained in `/tmp/iowb-terminal-fixed/` (screenshots, proxy
timings, Linux PTY results, and tested APK). Automated logs are
`/tmp/iowb-terminal-fix-regression.log`,
`/tmp/iowb-terminal-fix-process-tests.log`, and
`/tmp/iowb-terminal-fix-mobile.log`.

## Terminal workspace and Ghostty checks

The earlier results above cover the single-terminal text-stream recovery path.
The following newer checks cover only part of the terminal workspace feature.

Validated on 2026-12-26 using an Android 15 x86_64 emulator and a local
Workbench host:

- Created a terminal tab, split it into panes, and confirmed that Ghostty
  rendered the panes. Also checked tab switching and renaming, both split
  directions, and keyboard input against the live terminal.
- Confirmed the tab-close prompt and close action, then closed the last tab and
  saw the empty-workspace create action. Confirmed the pane-close prompt and
  that closing one of two panes leaves the other pane running. Long-pressing
  Terminal opened its page without a renderer picker.
- Force-stopped and reopened the Android client while the isolated host stayed
  running; the pane restored its local checkpoint and displayed retained host
  output after the saved sequence.
- For a replay-gap check, produced about 1.2 MB of PTY output while the app was
  stopped, exceeding the host's 1 MiB replay tail. After reopening, the pane
  showed `Needs attention · output gap` instead of claiming a complete restore.
- Restarted the host and confirmed that the saved workspace and split layout
  returned with the panes stopped.
- Restarted one stopped pane in its saved folder.
- Passed Android checkpoint-store instrumentation, including checkpoint
  round-trip and namespace isolation.
- Fixed split-ratio JSON deserialization; passed the targeted AC-002 workspace
  core test and protocol regression test.
- Fixed a workspace load/mutation race and added a regression test so a delayed
  initial load cannot overwrite a newly created tab.
- Added a Terminal keyboard show/hide action and restored the terminal shortcut
  toolbar. Keyboard input was manually checked with a live PTY.
- Widened the split divider touch target to 32dp and changed drag calculations
  to use screen coordinates after emulator gestures failed to persist the
  requested ratio. Added `TerminalSplitPaneViewTest`; its latest pointer-event
  adjustment exposed that the drag callback returned the initial ratio. Fixed
  the callback to commit the updated ratio, then passed the focused Android
  instrumentation test for horizontal and vertical divider drags.
- Later emulator divider drags changed the saved ratio. `stty size` confirmed
  that the host PTY received the corresponding columns/rows resize, and the
  earlier truncated resize error toast did not recur.
- Added host tracking for interactive shell folder changes on Linux/Android.
  The host reads `/proc/<pid>/cwd`, validates that the changed directory stays
  inside the workspace root, saves it, and sends the update with process output
  so the mobile pane label can follow it. These focused checks passed:

  ```sh
  cargo test -p iowb-process pty_working_directory_tracks_interactive_shell_changes
  cargo test -p iowb-core ac_003_terminal_workspace_tracks_live_shell_cwd_for_restart -- --nocapture
  cargo test -p iowb-core terminal_workspace
  cargo test -p iowb-protocol
  gradle :shared:jvmTest --tests io.workbench.mobile.shared.TerminalRecoveryTest
  cargo test -p iowb-server --no-run
  cargo build -p iowb-cli
  ```

  The first emulator attempt used an older server binary, so the shell changed
  folders but the client label did not. After rebuilding the CLI/server binary
  and restarting only the isolated host on port 18988, the Android 15 x86_64
  emulator check passed: `mkdir` and `cd` changed the pane label, and the
  authenticated workspace response contained the new folder. Restarting the
  host preserved that folder and marked the pane stopped. Restarting the pane
  launched a shell in the saved folder; `pwd` confirmed it. The temporary
  account was used only on the isolated 18988 host; service port 8100 was not
  changed.
- Added `TerminalPaneHeaderTest` coverage for the visible folder-label update
  and the brief reconnecting status while a running pane attaches. Both focused
  Android instrumentation tests passed with:

  ```sh
  cd apps/mobile
  gradle --offline -Piowb.release.versionCode=100070 \
    -Piowb.release.versionName=0.1.100-terminal-cwd-header \
    -Pandroid.testInstrumentationRunnerArguments.class=io.workbench.mobile.TerminalPaneHeaderTest \
    :androidApp:connectedDebugAndroidTest
  ```
- The latest package run passed Rust core (277), process (18), protocol (19),
  server (315), and storage (41) tests, plus the focused
  `TerminalWorkspaceControllerTest`. Android builds succeeded for ARM64 and
  x86_64.

The focused Ghostty recovery instrumentation added after these checks passed
six tests for checkpoint round-trip and namespace isolation, corrupted and
oversized checkpoints, stale process replacement, full scrollback restoration,
and non-UTF-8 output. Restarting every pane and the less common tab/pane cases
remain to be checked.
Broader checks still have three chat-test failures in
`:shared:jvmTest` and one `ChatSendOptionsMenuTest` failure in Android
instrumentation; `WorkspaceWebSocketIntegrationTest` was skipped. No evidence
links those failures to terminal changes. Treat the earlier single-terminal
test totals and APK details above as historical results, not as validation of
this workspace feature. A matched Rex/Workbench client/server measurement is
recorded in `docs/architecture/mobile-terminal-direct-pty.md`. It does not
compare Ghostty with xterm because Rex streamed only its selected pane while
Workbench rendered all 16.

## Current Android artifact

- ARM64 APK: `0.1.101-terminal-recovery`, version code `100071`.
- Download: <https://gofile.io/d/1KtU5zUi>
- Local and Gofile-reported size: 10,908,726 bytes.
- Local SHA-256: `0d678a29609853e9df90777da1c068cf35e278a4907945136ea8633962155393`.
- Local and Gofile-reported MD5: `95074eb56884799dbb02466be0e10eca`.
- Signing certificate SHA-256: `813207432b2bf5d20f92c3f20c8f331926cc8ae557bf6f2964abe370da770859`.

The release build completed successfully. Its package metadata, version code,
and signing certificate were verified locally. Gofile's upload response
reported the matching file size and MD5. This build can update installations
signed with the same certificate and an equal or lower version code. The older
`0.1.6` APK (version code `102011`) uses a different release certificate and a
higher version code, so it must be uninstalled before installing this build.

## Focused Ghostty recovery instrumentation

Validated on 2026-12-26 on the Android 15 x86_64 emulator. The focused run
passed six tests:

- `TerminalWorkspaceCheckpointStoreTest`: checkpoint round-trip and namespace
  isolation, corruption rejection, oversized checkpoint rejection, and
  process-ID replacement.
- `GhosttyTerminalRecoveryTest`: scrollback restore after renderer recreation
  and non-UTF-8 PTY output reaching Ghostty without a text round trip.

Reproduce the focused run with:

```sh
cd apps/mobile
gradle --offline -Piowb.release.versionCode=100071 \
  -Piowb.release.versionName=0.1.101-terminal-recovery \
  -Pandroid.testInstrumentationRunnerArguments.class=io.workbench.mobile.TerminalWorkspaceCheckpointStoreTest,io.workbench.mobile.GhosttyTerminalRecoveryTest \
  :androidApp:connectedDebugAndroidTest
```
