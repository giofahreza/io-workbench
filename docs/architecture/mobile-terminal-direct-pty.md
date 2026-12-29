# Mobile terminal: Rex-style direct PTY architecture

## Purpose

This note records the architecture shown in the provided Rex diagram and
compares it with Workbench. The decision is to use one Ghostty renderer on
mobile and keep Workbench's existing host PTY. The host workspace API and
Android tabs-and-panes screen exist. Emulator checks have covered tab actions,
both split directions, Ghostty rendering, keyboard input, force-stop/reopen with
retained output replay, a replay-gap attention state, and restoring saved layout
after a host restart. Focused Android instrumentation now covers Ghostty
scrollback restore, non-UTF-8 output, corrupt and oversized checkpoints, and
rejection of a checkpoint from a replaced process. Exact limits and remaining
lifecycle gaps are listed below.

The product goal is to make **Terminal** open a workspace of named terminal
sessions. Each session has a saved pane layout and its own folder and pane
processes. The mobile overview presents named session cards with a preview of
that pane layout, following RexPocket's session and pane navigation pattern.
Every pane uses the same Ghostty renderer; there is no renderer picker. xterm
was an earlier preference because it performed well on the user's device. The
current choice is Ghostty on mobile, while Workbench continues to run each
shell in its existing host PTY. Rex is a reference for the client attach and
snapshot flow, not a server implementation that Workbench needs to adopt.

This is a split of responsibilities: Ghostty is the phone-side terminal
renderer, and Workbench's existing `portable-pty` process manager remains the
host-side shell and PTY owner. A Ghostty view can use that PTY through the
current input, output, resize, and snapshot APIs. Replacing the host PTY is not
required to get Ghostty rendering. Rex-style recovery is a separate protocol
and lifecycle concern.

This separates two jobs: Workbench starts and owns the shell/PTy, while
Ghostty parses terminal output and draws the screen on the phone. Choosing
Ghostty changes the client renderer. It does not by itself change host PTY
CPU, memory, or shell behavior. It also does not by itself add a durable
terminal snapshot or guarantee that a command can resume after the host dies.

For this app, the answer is yes: the mobile app can use Ghostty with
Workbench's existing host PTY. The host still starts the process, forwards
input, and sends PTY output; the phone feeds that output to Ghostty. This is a
renderer choice, not a replacement of the host's PTY implementation. Any
Rex-style snapshot/reconnect behavior needs a separate state-recovery path.

## Implementation status

The host and Android foundations are in place:

- `iowb-storage` persists a user's terminal workspace in SQLite with a
  revision check. The saved document contains tabs, pane layout, folders, and
  dimensions; it does not persist live process IDs.
- `iowb-core` has a workspace manager that coordinates saved tabs and panes
  with `ProcessManager`. Live pane-to-process associations remain in memory,
  so panes appear stopped after the Workbench host restarts.
- Authenticated server routes exist for workspace loading, tab and pane
  changes, layout, folder updates, pane restart, input, resize, and the current
  terminal text snapshot.
- Workspace-created PTYs carry their user ID in process events, and the
  WebSocket path filters those owned events by authenticated user. The latest
  working tree also filters live output by the subscribed process IDs, but the
  subscription contract is not yet attached to durable pane IDs.
- Shared mobile code now has terminal workspace models, API calls, controller
  actions, and pane output subscriptions.
- The Android Terminal screen now presents saved workspace items as named
  terminal sessions in a two-column card grid. Each card previews its saved
  pane split, folder, pane count, and running/stopped/disconnected status.
  Selecting a card opens that session's saved pane layout; a Sessions action
  and system Back return to the grid. The grid supports create, rename, and
  close actions, loading and retry states, and shows cached sessions while the
  host is disconnected. The session workspace supports switching, splitting,
  resizing, and closing panes, and restarting stopped panes in their saved
  folders. Its pane views use `GhosttyTerminalView`; the renderer picker is
  gone. It also exposes a keyboard show/hide action and the existing terminal
  shortcut toolbar.
- On Linux/Android, the host now reads `/proc/<pid>/cwd` for the interactive
  shell, validates that the folder remains under the workspace root, persists
  changes, and includes the changed folder in process output events. Shared
  mobile state updates the matching pane folder. Focused process, core
  workspace, protocol, and shared recovery tests pass for this path. On
  2026-12-26, the Android 15 x86_64 emulator confirmed that `cd` updates the
  pane label and saved workspace. After restarting the host, the pane returned
  stopped with the saved folder; restarting it and running `pwd` confirmed the
  new shell started there. The first attempt used a host binary built before
  cwd tracking; rebuilding and restarting only the isolated host on port 18988
  made the end-to-end check pass.
- The current working tree adds optional Base64 input/output fields while
  retaining the older text fields, increases the in-memory PTY replay limit
  from 64 KiB to 1 MiB per process, and filters WebSocket process events by the
  requested process IDs. Targeted protocol and workspace tests passed after a
  split-layout JSON deserialization fix. Android instrumentation also feeds
  non-UTF-8 output bytes through Ghostty without a UTF-8 round trip. Replay-gap
  boundaries beyond the tested overflow case and every snapshot/live-event
  interleaving still need broader coverage.
- Android's current working tree adds a device-local Ghostty checkpoint store
  keyed by server/user namespace and pane. A checkpoint records the process ID,
  PTY sequence, and Ghostty snapshot; attach restores it and requests later
  output. Checkpoints are capped at 16 MiB and checked with a CRC. This is
  intended to recover the renderer after Android kills the app while the same
  host PTY remains alive. Force-stop/reopen with retained host output replay was
  manually checked on the Android emulator. Instrumentation now verifies
  restored scrollback, corruption and size-limit rejection, and discarding a
  checkpoint when its process ID no longer matches. It does not make the
  checkpoint shared between devices, and it cannot restore a process that died
  with the host.
- The mobile tree has pinned Ghostty source, a build script, a JNI bridge, and
  Gradle wiring for ARM64 and x86_64. Shared Kotlin metadata and Android Kotlin
  compilation passed, and the native Ghostty build succeeded for both ABIs.
  The Android 15 x86_64 emulator rendered Ghostty panes, restored saved layout
  after a host restart, restarted one stopped pane, and replayed retained output
  after the client app was force-stopped and reopened. The focused recovery
  instrumentation run passed six tests. Full feature validation remains
  outstanding for other lifecycle and tab/pane cases.

The feature is not complete:

- The new Base64 fields preserve PTY bytes at the host protocol boundary, but
  they travel in JSON alongside the legacy text field. Focused instrumentation
  verifies non-UTF-8 output reaches Ghostty without text conversion. This is a
  transitional wire format, not a measured or finalized binary stream; every
  snapshot/live-event interleaving is not covered yet.
- The device checkpoint and sequence replay path is wired up, and a
  same-device force-stop/reopen with retained output replay was manually
  checked. Instrumentation covers full Ghostty scrollback restore, corrupt and
  oversized checkpoints, and stale process IDs. A replay gap after the host's
  1 MiB tail was exceeded showed the attention status. Crash timing and
  compatibility across app versions still need dedicated end-to-end tests.
  The checkpoint does not live on the host and is not available on another
  phone.
- WebSocket filtering is by process IDs requested on the connection. A
  logical pane attach/detach contract, multi-device input/resize ownership,
  and complete authorization checks for legacy generic process APIs remain
  separate concerns.
- Emulator checks cover Ghostty rendering, tab create/switch/rename/close, both
  split directions, keyboard input, pane close, the empty-workspace state,
  long-press Terminal without a renderer picker, app force-stop recovery while
  the host stays alive, and saved-workspace restoration after host restart. A
  1.2 MB output burst while the app was stopped exceeded the host replay tail;
  after reopening, the pane showed “Needs attention · output gap.”
  Later divider drags changed the saved ratio, and `stty size` confirmed the
  host PTY received the corresponding column/row resize. The earlier resize
  error toast did not recur. A matched 16-pane client/server resource run is
  now recorded below; its Rex and Workbench client scopes differ because Rex
  streams only the selected pane while Workbench renders all 16.

Earlier backend checks, completed before the latest byte/checkpoint edits:

- Terminal workspace storage tests: 2 passed.
- Terminal workspace core test: 1 passed.
- `iowb-process` tests: 16 passed.
- `cargo check -p iowb-server`: passed, with existing dead-code warnings.

These checks do not establish that the Ghostty Android native library builds
and runs correctly, that authenticated WebSocket output is isolated by pane,
or that screen and scrollback recovery work in the mobile app.

## What “direct terminal” means here

The server owns and runs the PTY. The phone attaches to it, sends input to the
server, and receives its output. Ghostty on the phone parses terminal control
sequences and draws the screen; it does not start or own the shell. These are
separate jobs, so using Ghostty does not require replacing Workbench's
`portable-pty` process manager or adopting Rex's server.

RexPocket provides a concrete Android client reference. Its pane data WebSocket
starts with a `GHOSTSNP` terminal snapshot and then carries output bytes. The
client restores the snapshot into `libghostty-vt`, feeds later output into that
same terminal, and resumes a dropped stream from the last byte received when
the server allows it. If that byte offset cannot be resumed, the client gets a
fresh snapshot. Control and terminal data use separate WebSockets. The Android
app builds the official `libghostty-vt` for Android and calls it through a JNI
shim; its renderer is a native Android view, not xterm.js in a WebView.

The RexPocket repository was inspected at commit
[`f4b5647`](https://github.com/leizhiyuan/rexpocket/tree/f4b5647f290a1fdd5e4379d5b8a88487e94a5bfa),
including its README, `StreamDecoder`, `TerminalStream`, and Ghostty JNI
implementation. The installed Rex 1.0.1 binary also identifies `creack/pty`
and `libghostty` in its build metadata and contains terminal snapshot and
reader/writer symbols. This supports the PTY-plus-Ghostty architecture, though
the Rex server implementation itself was not available as source here.

This is different from running a shell on the phone. The shell and CLI tools
run on the Workbench host. The phone renders and controls the host PTY.

For Workbench, Ghostty is the client-side renderer while the current
`portable-pty` host process remains responsible for the shell. A server-side
terminal emulator is not needed just to parse and draw live output. A server
terminal state tracker or compatible snapshot producer is needed if Workbench
must send a complete screen snapshot after the phone has lost its local
renderer state. This is the main extra server-side requirement for Rex-style
screen recovery; simply choosing Ghostty does not add it.

## Current Workbench behavior

The current implementation has the direct-PTY ownership model and the saved
terminal workspace UI:

- `ProcessManager` starts and owns host processes and PTYs. They are managed
  independently of a WebSocket connection.
- Terminal opens to the saved-tab list. Opening one loads its saved pane
  workspace; new panes go through `TerminalWorkspaceManager`, which validates
  the requested or saved working directory before starting a pane PTY. The
  separate `POST /api/terminal` route remains available for other terminal
  callers.
- PTY output is read by the host and published as process output events. The
  current worktree now includes an optional Base64 byte field but continues to
  use JSON WebSocket text frames and the legacy string field.
- The current worktree keeps a bounded 1 MiB raw-byte tail per active process.
  Its replay chunks include both legacy text and Base64 data, so active output
  history can use substantially more memory than the raw-byte cap suggests.
  Finished-process snapshots are kept in memory for up to five minutes, with a
  limit of 64 processes.
- A snapshot contains sequenced output chunks and process status. It is not a
  server-serialized terminal screen state. It also carries optional Base64
  bytes in the working tree. A device-local Ghostty checkpoint followed by
  retained output replay was manually verified after an app force-stop. The
  expected attention state after a replay gap was also checked. Focused
  instrumentation covers non-UTF-8 output and checkpoint restore/rejection;
  other replay-gap boundaries remain unverified.
- The host still derives a legacy `String::from_utf8_lossy` field, but also
  encodes the original bytes as Base64. Normal terminal input/output and
  replay were exercised on-device. Focused Android instrumentation verifies
  raw non-UTF-8 output through Ghostty; all input, snapshot, and live-event
  variants are not covered by that one test.
- WebSocket `Subscribe.processIds` requests replay and, in the latest working
  tree, filters live output to those process IDs. Workspace-owned process
  output and exit events are filtered by user. The generic process list and
  controls still have no per-user ownership check in `ProcessManager`.
- A WebSocket subscription replays at most four process IDs. This is enough for
  a small visible split, but it is a server limit the pane-attach design must
  either preserve deliberately or replace with an explicit active-pane policy.
- Shared mobile state now models workspace tabs, pane layout, active tab/pane,
  runtime status, and process IDs for running panes. The workspace UI can
  create, switch, rename, and close tabs; split, resize, and close panes; and
  restart a stopped pane in its saved cwd.
- Android's terminal screen uses one `GhosttyTerminalView` backed by
  `libghostty-vt` for each displayed pane. The long-press renderer picker was
  removed. Older `NativeTerminalView` and `XtermTerminalView` source files and
  xterm assets remain in the repository, but the current workspace screen does
  not instantiate them.
- Android has a local checkpoint store in the current worktree. It can save a
  Ghostty snapshot with a process ID and output sequence and restore it before
  requesting replay. This only helps when the same host process still exists
  and the host retains every subsequent sequence. If replay has a gap, the
  pane is marked as needing attention instead of claiming an exact restore.
- Ghostty source, a build script, JNI bindings, and Gradle integration exist
  for ARM64 and x86_64. Shared Kotlin metadata and Android Kotlin compilation
  passed, and the native build produced both JNI libraries. Android 15 x86_64
  emulator checks confirmed rendering, workspace restore after host restart,
  and retained output replay after force-stopping the client. Full feature
  validation remains outstanding.
- The Android UI obtains a pane snapshot over HTTP, then applies buffered and
  live process events. It saves Ghostty checkpoints on the phone and uses their
  sequence as the replay starting point. The checkpoint is device-local; it is
  not saved to the host. Checkpoint-store instrumentation and a real
  force-stop/reopen with retained host output replay both passed. The expected
  replay-gap attention state was also seen. Corrupt, oversized, process-stale,
  scrollback, and raw-byte paths now have focused Android instrumentation.
- When the host detects an interactive shell `cd`, it updates the pane's saved
  folder and includes the change in a process output event. Automated process,
  core workspace, protocol, and shared recovery tests cover tracking and
  persistence. The Android emulator check with a temporary account on the
  isolated host confirmed the visible label change, saved workspace response,
  host-restart recovery, and a restarted shell's `pwd` output.
- Process records and output buffers are in memory. Restarting the Workbench
  server ends those processes and discards their output buffers.

Relevant implementation locations:

- `crates/iowb-process/src/lib.rs` — PTY ownership, output buffering, and PTY
  reader
- `crates/iowb-process/src/snapshots.rs` and
  `crates/iowb-server/src/server/terminals.rs` — sequenced text snapshots
- `crates/iowb-core/src/core/terminal_workspace.rs` and
  `crates/iowb-storage/src/storage/terminal_workspace.rs` — runtime workspace
  manager and durable user-scoped workspace storage
- `apps/mobile/shared/src/commonMain/kotlin/io/workbench/mobile/shared/TerminalWorkspaceClient.kt`
  and `controller/terminal-workspace.kt` — workspace API and controller
- `apps/mobile/androidApp/src/main/kotlin/io/workbench/mobile/ui/terminal-screen.kt`
  — tabs, pane actions, snapshot attachment, and renderer binding
- `apps/mobile/androidApp/src/main/kotlin/io/workbench/mobile/GhosttyTerminalView.kt`
  and `TerminalSplitPaneView.kt` — native renderer and resizable pane layout
- `apps/mobile/androidApp/src/main/kotlin/io/workbench/mobile/GhosttyVt.kt`
  and `TerminalFrame.kt` — JNI wrapper and native frame decoding
- `apps/mobile/androidApp/tools/build-ghostty.py` and
  `androidApp/build.gradle.kts` — Ghostty source build and Android packaging
- `apps/mobile/androidApp/src/main/kotlin/io/workbench/mobile/XtermTerminalView.kt`
  and `apps/mobile/androidApp/src/main/assets/xterm_terminal.html` — xterm
  WebView bridge and parser setup retained from the older terminal screen
- `apps/mobile/shared/src/commonMain/kotlin/io/workbench/mobile/shared/git/GitClient.kt`
  — generic process HTTP methods still used by legacy terminal flows
- `crates/iowb-protocol/src/protocol/auth_and_process.rs` and
  `crates/iowb-protocol/src/protocol/websocket.rs` — process, terminal
  snapshot, and WebSocket event contracts
- `crates/iowb-server/src/server/processes_and_websocket.rs` and
  `notifications_and_watch.rs` — process WebSocket commands, replay, and live
  output bridge
- `crates/iowb-core/src/core/app_state/initialization.rs` and
  `crates/iowb-storage/src/storage/lifecycle_and_auth.rs` — current runtime
  initialization and durable SQLite schema/migration entry point

The user-facing session, tab, pane, and recovery requirements are also recorded
in [`mobile-terminal-multiplexer-features.md`](../mobile-terminal-multiplexer-features.md).

## Current call path

The current workspace UI loads saved tabs instead of opening a new shell
automatically:

1. Selecting Terminal calls `refreshTerminalPage`, starts the shared process
   event stream, and asks `MobileController.loadTerminalWorkspace` for the
   authenticated saved workspace.
2. The screen renders the active tab's split layout with a
   `GhosttyTerminalView` for each pane. Tab and pane actions call the workspace
   REST routes, which update SQLite metadata and the runtime manager.
3. For each running pane, Android restores its device-local Ghostty checkpoint
   when it belongs to the same process, then requests the host snapshot after
   that checkpoint's sequence. It applies the returned chunks and later
   WebSocket events by sequence. A replay gap marks the pane as needing
   attention. Normal output replay after a client force-stop and the expected
   attention status after replay-tail overflow were manually checked. Focused
   instrumentation now covers process replacement, corrupted and oversized
   checkpoints, scrollback, and raw output bytes. Other replay-gap boundaries
   and complete snapshot/live-event interleaving coverage remain.
4. Input and resize use authenticated pane HTTP routes. The host routes them
   to the pane's `ProcessManager` PTY. Input can be sent as Base64 bytes, and
   output includes Base64 in the host data model. Normal input/output and
   retained output replay were exercised on-device. Focused instrumentation
   verifies non-UTF-8 output reaches Ghostty; raw non-UTF-8 input and every
   snapshot/live-event path still need focused verification. The host also
   reports interactive shell folder changes, which update the saved
   pane folder; Android end-to-end verification confirmed the label and saved folder
   update and restart behavior.
5. A stopped pane stays in the saved layout and offers a restart in its saved
   folder. A Workbench host restart has no old process to reattach; the saved
   workspace returns with stopped panes.

`POST /api/terminal` remains available to other callers. Workspace pane starts
use `ProcessManager.start_terminal_for_owner`, with the saved cwd and pane
dimensions. Before retiring the older single-terminal path, verify that the
workspace startup preserves its paired-Termux login behavior and remote-host
shell selection.

## Recorded resource measurements

The first table is older server-only data. It predates the current byte and
checkpoint work and uses different process scopes. A later matched emulator
run measures both client and server processes; that run is recorded after the
historical table.

| Run | Workbench PTY manager | Rex daemon | What the result supports |
|---|---|---|---|
| 32 idle PTYs, each running the same `sleep 600` child | 2.84 MiB baseline PSS; 7.32 MiB with PTYs and children; +4.48 MiB (about 0.14 MiB per PTY); about 0.5% of one host core | 35.76 MiB baseline PSS; 54.26 MiB with 32 sessions and children; +18.5 MiB (about 0.58 MiB per pane); 0% CPU in a 10-second sample | Both were idle and had no attached terminal data clients. The Workbench figure covers its PTY manager, while Rex includes its full daemon, so these totals are not a fair head-to-head comparison. |
| 32 panes in one Rex session | Not measured in this run | 56.05 MiB total PSS; no matching fresh baseline | This is a total, not a per-pane delta. |
| One active Workbench output stream | 625,214 PTY output bytes produced about 751–753 KiB of server-to-client TCP traffic and about 1% of one host core | Matching Rex active-output run not completed | Client-side received bytes and mobile CPU/memory were not separately captured. |

These are historical server-side measurements. They predate the current 1 MiB
raw-byte replay cap and the JSON Base64 field. The idle run did not fill output
buffers, and the active-stream run used the older text event shape. They do
not predict the memory or network cost of the current in-progress byte path.
Base64 alone adds about one third to the byte payload; the current transitional
event also retains the legacy text field, so measure actual wire traffic rather
than applying that one-third estimate to the full event. These historical
figures do not represent the current protocol or client behavior.

There is not enough evidence here to claim Ghostty uses less client CPU or
memory than xterm on this phone. A fair renderer comparison needs the same
device, terminal size, scrollback, output workload, and visible panes, with
client and server CPU, memory, and network counters collected separately.

The Ghostty choice changes the mobile terminal parser and drawing path; it does
not by itself change the host shell or the PTY that carries its input and
output. A host-side VT tracker for durable screen checkpoints would add server
CPU and memory and needs its own many-pane benchmark.

### Matched 16-pane Android run (2026-12-26)

The same Android 15 x86_64 emulator ran Workbench and Rex Pocket against
separate isolated host servers. Each server had 16 active panes. Each pane
ran the same loop: write the deterministic 1,024-byte block
`BENCH ` + 1,016 `A` bytes + CRLF every 250 ms. Only one client was in the
foreground for each run. Each run used a 30-second warmup followed by one
60-second measurement window.

CPU is the average percent of one logical CPU core, computed from process CPU
ticks. Host CPU and memory include the server process plus all its descendants,
including shells and workload processes. Android CPU and PSS include the app's
Android process. PSS was sampled every five seconds and averaged across 12
samples. Workbench and Rex server PSS include their different child-process
models, so the numbers describe each complete server workload rather than an
isolated PTY library.

| Stack | Server CPU | Server PSS | Android client CPU | Android client PSS | Server → client TCP payload | Client → server TCP payload |
|---|---:|---:|---:|---:|---:|---:|
| Workbench (`io-workbench` 0.1.6; mobile 0.1.101-terminal-recovery, code 100071) | 6.97% of one core (0.070 core) | 53.18 MiB average (20.50–68.72 MiB) | 54.53% of one core (0.545 core) | 151.25 MiB average (139.95–164.36 MiB) | 9,764,854 bytes; 9.31 MiB total; 158.93 KiB/s | 0 bytes during the no-input sample |
| Rex (`rex` Go build `fd6318a2a8b1`; Pocket 0.2.3, code 44, app source `f4b5647`) | 3.00% of one core (0.030 core) | 60.89 MiB average (58.14–63.80 MiB) | 15.15% of one core (0.152 core) | 105.37 MiB average (102.19–108.35 MiB) | 5,294 bytes; 5.17 KiB total; 0.09 KiB/s | 38 bytes during the no-input sample |

The emulator was `google/sdk_gphone64_x86_64`, Android 15/API 35, 1080×1920,
with four virtual CPUs. The host was an Intel Core Ultra 5 225U machine with 14
online logical CPUs. Workbench used the isolated host on port 18988. Rex used
the isolated local server on port 18989. The existing Workbench service on
8100 and the pre-existing Rex servers were not used for this run.

TCP payload counters came from `ss -tinp` on the host's accepted server
sockets. The client-side values mirror those same transfers: server sent is
client received, and server received is client sent. Android's network
accounting did not include this ADB-reverse loopback traffic, so it could not
provide a separate client counter. The reported network volume is not Wi-Fi
radio usage and excludes IP/TCP headers.

This is the same server-side workload, but the client workloads are not
equivalent. At the time of this run, Workbench's screen displayed all 16
Ghostty panes and received their output. Rex displayed the selected `bench-15` pane; Rex Pocket's
`PocketSession.watchPane` collects the shown pane's stream. Its stream meter
reported about 4 KiB/s of decoded output for that pane. The low Rex TCP count
is consistent with compression of the repeated `A` block, and represents one
selected pane rather than all 16 streams. The payload is highly compressible,
so these network results should not be generalized to arbitrary command output.
The 16-pane client measurements describe the earlier tiled Workbench screen;
they do not describe the current phone UI, which displays one focused pane at a
time and keeps the other pane surfaces hidden.

In this run, Workbench's client used about 3.6 times the CPU and 1.4 times the
PSS of Rex Pocket. That is not evidence that Ghostty is inherently heavier:
Workbench drew and received 16 panes while Rex drew and streamed one. Server
CPU was lower for Rex, while its server process tree used about 7.7 MiB more
PSS. This is one 60-second sample for each app, so treat small server CPU and
memory differences as indicative rather than a multi-run benchmark result.

To repeat the workload, run this in each pane on each server:

```python
import sys, time
block = b'BENCH ' + b'A' * 1016 + b'\r\n'
while True:
    sys.stdout.buffer.write(block)
    sys.stdout.buffer.flush()
    time.sleep(0.25)
```

Host CPU comes from the delta in `/proc/<pid>/stat` for each process tree;
PSS comes from each process's `/proc/<pid>/smaps_rollup`; client CPU/PSS use
the same counters inside the emulator. Network counters are the accepted
socket deltas from `ss -tinp`. The active client versions and server builds
are listed in the table so the run can be repeated against later builds.

There is still not enough evidence to claim Ghostty uses less client CPU or
memory than xterm on this phone. A renderer comparison needs both renderers to
show the same visible panes with the same scrollback and output, then measure
them separately.

## Code ownership for the multiplexer

Keep three different kinds of state separate:

| State | Recommended owner | Reason |
|---|---|---|
| Workspace, tab order, pane tree, folder, and user names | Host SQLite through `iowb-storage` | These are the durable workspace the user expects to see after app or host restart and should be shared across devices for the same account. |
| Live PTY and process ID | Host runtime manager built around `ProcessManager` | A process ID is only valid while that server process is alive; it must not be treated as durable identity. |
| Latest terminal checkpoint and bytes after its sequence watermark | The current design stores a Ghostty checkpoint on the Android device and keeps a bounded replay tail in the host runtime. Move checkpoints to the host only if cross-device screen restoration becomes a requirement. | This lets the same phone rebuild a pane while its host PTY is alive. Persisting every output byte adds storage writes and needs its own retention policy. |
| Active tab, focused pane, and local viewport choices | Mobile client state, with local preference storage if needed | Different devices can focus different tabs without rewriting the shared workspace. |

The repository now has this arrangement: a terminal-workspace manager in
`iowb-core`, storage methods in `iowb-storage`, protocol DTOs in
`iowb-protocol`, and authenticated routes in `iowb-server`. `ProcessManager`
remains the low-level PTY owner; it does not own tab layout or SQLite. The
workspace manager is wired into `AppState` beside `Storage` and
`ProcessManager`. The Android screen now calls the workspace routes for its
tabs, panes, status, snapshot, input, and resize operations.

The manager owns the runtime association `pane_id -> process_id`, and the
workspace REST routes use the authenticated user for pane operations. Persist
layout and folders; treat process status as live data. At server startup, stale
runtime associations are absent, so panes return stopped while their tabs,
layout, and folders remain saved. The remaining ownership gap is live WebSocket
subscription scope, described below.

Use the existing host `Storage` database as the durable source of truth rather
than making Android SharedPreferences the only workspace store. Keep only
device-specific selection such as active tab in Android preferences. The
workspace screen now uses stable logical pane IDs; the older single-terminal
and paired-Termux process-ID paths may remain for compatibility until they are
removed safely.

## Implementation path and remaining work

### 1. Finish Ghostty build and define terminal recovery

The Android screen and native view use `libghostty-vt`, while `iowb-process`
continues to use `portable-pty`. The native build task and JNI bridge are
present, and builds succeeded for ARM64 and x86_64. Emulator checks confirmed
Ghostty rendering and app-restart replay. Checkpoint compatibility across app
versions and alternate replay-gap boundaries still need verification. The
ARM64 release APK was built and its signing certificate was verified; its
download and checksums are recorded in the recovery validation document.

Live rendering and reconnect recovery are separate requirements. The existing
host PTY can run shells and deliver live output without a server-side terminal
emulator. The current worktree takes a client-checkpoint approach: Android
saves a Ghostty snapshot locally with the process ID and output sequence, then
asks the host for output after that sequence on reconnect. This avoids adding a
server-side VT tracker, but it works only on the same device, for the same
still-running PTY, and while the host retains a complete sequence tail. If
those conditions fail, the pane must show a gap or stopped status. A future
server-produced Ghostty-compatible snapshot remains an alternative if shared
cross-device screen recovery is required.

Validate the checkpoint version, pane dimensions, sequence boundary,
scrollback retention, replay-tail limits, and gap behavior. If older
scrollback is sent separately after live output, mark it as history and
prepend it without feeding it through the active terminal parser. The current
client checkpoint has a 16 MiB file limit; the current host tail has a 1 MiB
raw-byte limit per process. Benchmark their real multi-pane storage and memory
costs before setting production limits.

### 2. Workspace storage and Android UI: first pass implemented

User-scoped SQLite records, stable logical tab/pane IDs, the runtime manager,
authenticated workspace routes, and the initial Android tab/pane screen now
exist. Continue with migration/reopen, ownership, lifecycle, and UI tests. Keep
PTY process IDs as temporary runtime handles. Continue using the generic
`/api/process` routes for unrelated process-running features.

Pane startup currently calls the terminal-specific host process method with
the saved cwd, dimensions, and normal shell profile. Check the local Termux
profile and remote-host login-shell behavior against the older single-terminal
flow before removing its compatibility path.

### 3. Complete and harden the byte-preserving attach protocol

The current WebSocket server and Ktor client still use JSON text frames; they
do not implement a binary data frame. The working tree adds Base64 bytes to
input, snapshots, and process events while retaining legacy text fields. Normal
input, output, and retained replay were exercised end to end on Android. Focused
instrumentation confirms non-UTF-8 output reaches Ghostty; raw Android input,
additional replay-gap boundaries, and every failure path still need focused
verification. The JSON/Base64 shape also adds network and allocation overhead.
A renderer change alone does not define this protocol.

Keep control messages for attach, detach, pane resize, status, and ownership
checks. Carry PTY input/output as bytes with pane/process identity and sequence
number. A binary WebSocket frame is a good fit for a raw stream if its header
is versioned and unambiguous. Update
`crates/iowb-server/src/server/processes_and_websocket.rs`, the process event
bridge, `iowb-protocol`, and `IowbClient.streamWorkspaceEvents` together.

Track terminal subscriptions per connection. The current working tree filters
live process events by the subscribed process IDs and checks workspace process
ownership during replay. The API still subscribes by process ID rather than
durable pane ID. Validate every attachment through the owner-scoped workspace
manager, deliver output only to authorized subscribers, and add an explicit
rule for which attached device may send input or resize a shared pane. Keep
one server writer per PTY.

### 4. Shared state and Android screen: initial implementation exists

Shared mobile code now has terminal workspace state alongside the existing
single-terminal state. It models tabs, split layout, active tab/pane, and
per-pane runtime status. Keep Ghostty screen contents in the renderer or the
Android device-local checkpoint; keep durable tab/pane metadata in host
storage. The shared model is also used by `webHarness`, so preserve or update a
compatible adapter when changing common state further.

The Android phone screen loads the workspace and displays one focused
Ghostty-backed pane at a time, following RexPocket's phone interaction model.
A compact dock switches among the tab's panes, horizontal swipes move to the
adjacent pane, and a short-lived split map shows the focused pane's place in
the saved layout after a switch. Each pane still has its own PTY and renderer
state; switching views does not close the other PTYs. Continue checking
event-before-response ordering, pane switching, input focus, process output
routing, and offscreen renderer lifecycle. Do not keep an unbounded emulator
instance for every background tab.

### 5. Keep close and restart behavior explicit

Detaching the Android UI should leave host PTYs running. If the Workbench host
restarts, preserve layout and cwd, mark old processes stopped, and offer a new
shell in the saved folder. Closing a pane remains distinct from client detach.
Do not report arbitrary CLI processes as resumable after host shutdown; a CLI
such as Codex may provide its own recovery only if that process or its own
session data survived.

## Security and multi-device constraints

Workspace reads, pane starts/closes, snapshots, input, and resize now go
through the authenticated workspace manager. Workspace-created process events
also carry the user ID and are filtered by user. The missing boundary is
per-connection pane attachment: a connection can still receive live output for
all of that user's workspace-owned PTYs rather than only the panes it attached
to. Legacy generic process list/control APIs also do not have per-user
ownership checks. Filtering only in `MobileController` would not close either
gap.

Every PTY has one size. Two devices attaching to the same pane can issue
conflicting resize requests, and two writers can interleave input. Pick a clear
control-lease or single-controller rule before supporting simultaneous
multi-device editing. For an initial single-device workflow, the server can
allow multiple readers but grant input and resize control to one attached
client at a time.

## Validation status and remaining work

On 2026-12-26, an Android 15 x86_64 emulator confirmed tab creation, switching
and renaming, both pane split directions, keyboard input, Ghostty rendering,
and force-stop/reopen with retained host output replay. A 1.2 MB output burst
while the app was stopped exceeded the host's 1 MiB replay tail; after
reopening, the pane showed “Needs attention · output gap.” After a Workbench
host restart, the saved workspace and layout returned with panes stopped, and a
stopped pane restarted in its saved folder. Checkpoint-store instrumentation
and the focused split-divider instrumentation test also passed. Corrupt
checkpoints and some process-replacement cases remain unchecked.

The latest Rust run passed core (277), process (18), protocol (19), server
(315), and storage (41) tests. The focused
`TerminalWorkspaceControllerTest` and
`TerminalSplitPaneViewTest.AC_003_terminal_split_divider_has_touch_target_and_commits_ratio`
also passed. The divider test covers the 32dp touch target and saved ratios in
both directions. Later emulator drags also changed the saved ratio, and
`stty size` confirmed that the host PTY received updated columns/rows. The
previous pane-resize error toast did not recur.

Focused tests for interactive cwd tracking passed in `iowb-process`,
`iowb-core`, `iowb-protocol`, and shared JVM recovery. The server compiled and
  built successfully. The live shell `cd` label/save/restart path was manually
  verified on the Android 15 x86_64 emulator. The later focused recovery run
  passed six Android instrumentation tests for checkpoint round-trip and
  namespace isolation, corrupt and oversized snapshots, process replacement,
  full scrollback restore, and non-UTF-8 output. Some multi-pane edge cases,
  crash timing, and app-version compatibility remain unchecked.

Broader checks still have failures outside the terminal feature: three chat
tests in `:shared:jvmTest` and `ChatSendOptionsMenuTest` in Android
instrumentation. `WorkspaceWebSocketIntegrationTest` was skipped. Do not treat
those outcomes as terminal regressions without a causal link.

Still to verify:

- Restart every pane and check other tab/pane edge cases in the emulator.
- Verify other replay-gap boundaries, incompatible snapshots, clipboard, and
  JNI lifecycle.
- Restart every pane and check the remaining tab/pane edge cases in the
  emulator.
- The matched 16-pane Rex/Workbench CPU, memory, and network run is recorded in
  `Recorded resource measurements` below. It compares real app behavior, but
  Rex streams only its selected pane while Workbench renders all 16; the
  client results therefore do not isolate renderer efficiency.

## Proposed workspace shape

Keep process ownership on the host and make the session model explicit:

- A **workspace** contains persistent tab and pane metadata.
- A **tab** stores its name, order, and pane layout.
- A **pane** stores its stable logical ID, working directory, and optional live
  PTY process ID.
- Each live pane has its own host PTY. Splitting a pane creates another pane
  and PTY; it does not split one shell process into two independent terminals.
- The process ID is a temporary handle for a running PTY. The tab and pane IDs
  are durable UI identity and can still exist after the process has stopped.
- The Android client attaches to pane PTYs and renders their output with one
  Ghostty-backed terminal view.
  Detaching the app should not stop a PTY. Closing a pane is an explicit action
  that can stop its process.

```mermaid
flowchart LR
    UI[Mobile tabs and panes] -->|attach, input, resize| API[Workbench terminal session API]
    API -->|controls| PTY[Host PTY per pane]
    PTY -->|raw output bytes| API
    API -->|state bootstrap and live output| GHOSTTY[Mobile Ghostty renderer]
    GHOSTTY --> UI
    META[(Durable workspace metadata)] <--> API
```

The high-level attach flow should be:

1. The client loads the saved tabs and pane layout.
2. For each visible pane, it asks the host whether that pane's PTY is still
   running and attaches to it when possible.
3. The host supplies a terminal state bootstrap, followed by ordered live
   output. Input and resize commands go through the host's PTY control path.
4. If a process no longer exists, the pane remains in the workspace with its
   last known folder and a stopped status. The user can start a new shell in
   that folder.

The bootstrap needs a clear boundary with live output, such as a sequence
watermark, so bytes cannot be lost or applied twice between snapshot and
subscription. A reconnect should resume from that boundary or request a fresh
state bootstrap.

## Recovery semantics

| Event | Expected behavior |
|---|---|
| Mobile UI is force-closed while the host terminal service stays alive | The PTY and any CLI running inside it continue. On reopen, the client loads the saved workspace and reattaches to the same live PTYs. |
| The host or Workbench terminal service restarts | PTYs and their child commands end. Restore tab and pane metadata, reopen folders, and show affected panes as stopped. A new shell can be started there. |
| A pane is explicitly closed | Stop that pane's PTY and remove or close the pane according to the user's action. |

Saving a folder path does not resume a process that died with the host. A CLI
such as Codex may have its own session-resume feature, but the terminal layer
cannot promise to reconstruct arbitrary interactive process state. If force
closing the mobile app also stops the local host service on a particular
installation, the first row does not apply; the host process must remain alive
for PTY continuity.

## Critical design points

### A recent output tail cannot restore every terminal screen

Terminal output is a stream of control sequences, not a log of plain text.
Replaying only a bounded output tail may start in the middle of an escape
sequence or omit earlier screen changes. The current cap is 1 MiB of raw bytes
per process, but size alone does not guarantee a safe sequence boundary or
complete scrollback. A tail also may not recover cursor position, terminal
modes, alternate-screen contents, or the user's full scrollback.
Therefore, a reconnect bootstrap must have a defined guarantee. The Rex diagram
shows a binary state frame. RexPocket's inspected client expects a `GHOSTSNP`
snapshot followed by output and restores that snapshot with `libghostty-vt`.
The app's README describes it as a snapshot of the whole pane. Workbench still
needs to specify snapshot versioning, dimensions, retained scrollback, and the
exact sequence boundary between the snapshot and subsequent bytes.

The shared diagram also depicts older scrollback arriving as a separate
backfill. The inspected RexPocket stream instead begins with a whole-pane
snapshot and then streams output; the client source does not establish that it
uses a separate post-live backfill. If Workbench adds separate history pages,
they must be distinguishable from the live stream and must not be fed through
the active parser as if they were new output. Otherwise they can move the
cursor or redraw over the current screen.

If the server does not parse terminal output, it cannot create a complete
terminal emulator checkpoint by itself. A mobile-only Ghostty instance loses
its in-memory state when Android destroys the app process. The current
worktree persists a compatible checkpoint on the device, then relies on
ordered host replay after its watermark. This design needs explicit behavior
when the checkpoint is corrupt, the process ID changed, or history is too old
to replay. A host-owned checkpoint could support multiple devices, but would
require a compatible producer or host-side terminal state tracker.

### Preserve PTY bytes end to end

PTY output can contain arbitrary bytes and control sequences. Converting each
read to lossy UTF-8 text can replace invalid sequences and break terminal
parsing. The host now retains the original bytes as Base64 alongside the old
text field, and input accepts the same encoded form. Verify that every mobile
snapshot and live-event path decodes the original bytes before treating this
as byte-preserving end to end. A versioned binary WebSocket frame could reduce
JSON and Base64 overhead later; it is not implemented now. Sequence numbers
remain necessary for replay and gap detection.

### A PTY has one size and one input stream

Each PTY has one current row and column size. If two devices attach to the same
pane, their resize requests can conflict; resizing for a narrow phone can
change the layout shown on a tablet. Multiple clients can also send input at
once. The implementation needs a policy for the active writer and resize
owner, or a clear rule that one client controls a pane at a time. This should
be settled before promising seamless multi-device attachment.

### Persist workspace metadata separately from running processes

Persist stable workspace, tab, and pane IDs, order, layout, and each pane's
last known folder. Treat the live PTY process ID as a replaceable runtime
handle. This lets the app restore its workspace after a host restart without
pretending that the old shell or CLI survived.

### Keep output and scrollback bounded

Direct streaming avoids buffering the entire live output in the host, but
reconnect history and terminal scrollback still consume memory or storage.
Define per-pane limits, eviction behavior, and a visible indication when some
history is unavailable. The current 1 MiB in-memory tail per process is a
bounded replay aid, not durable scrollback. The local Ghostty checkpoint is
capped at 16 MiB per file; neither limit has been validated under many panes
or long-running output.

## Selected direction

Use one Ghostty renderer on mobile, one existing Workbench host PTY per pane,
and persistent workspace metadata independent of PTY lifetime. Keep a mobile
app disconnect separate from closing a pane. Reconnect to live host PTYs when
they remain available; after a host restart, restore the workspace and mark
lost processes stopped. The latest implementation direction uses a device
checkpoint plus ordered host replay for app-close recovery. Before shipping,
verify the byte path and checkpoint contract, retention limits, APK packaging
on ARM64 and x86_64, and the multi-client input/resize policy. Live Ghostty
rendering can use the current Workbench PTY. Rex-style recovery does not
require replacing that PTY with an unverified Rex server implementation.
