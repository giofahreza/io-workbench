# Mobile Terminal Multiplexer Features

## Goal

When I tap **Terminal**, I want to manage terminal sessions and their panes, instead of being sent straight into one terminal.

## Features from the user's perspective

1. **See my named terminal sessions**
   - Terminal opens to a two-column grid of saved sessions instead of immediately opening a new shell.
   - Each card shows the session name, a small preview of its saved pane arrangement, its folder, and whether its panes are running, disconnected, or stopped.
   - I can open a session from this grid or create a new named session.

2. **Use named sessions**
   - I can create, switch between, rename, and close terminal sessions.
   - Switching sessions returns me to that session's previous pane layout and folders.
   - Closing the app does not close my sessions; closing a session is an explicit action.

3. **Use panes inside a session**
   - I can split a session horizontally or vertically.
   - I can focus, resize, and close panes.
   - Each pane has its own terminal and remembers its current folder, including when I run `cd` in the shell.

4. **Return to my sessions after closing the app**
   - If the app is force closed while the host terminal service is still running, I can reopen it and reconnect to the same live terminals.
   - My sessions, panes, and folders return. The app saves a Ghostty checkpoint on the phone and replays host output after its sequence. A force-stop/reopen with output replay was manually checked. If the host has trimmed required output, the pane shows “Needs attention · output gap.”

5. **Restore my workspace after the host machine restarts**
   - The app restores my terminal sessions, pane layout, and folders after the machine is available again.
   - Commands that were running during shutdown are shown as stopped. I can start a new shell in the saved folder.

6. **Understand session status**
   - I can tell which sessions reconnected, which are still reconnecting, and which stopped or need attention.

7. **Use one consistent terminal**
   - Every pane uses the same Ghostty terminal renderer on the phone, so switching tabs does not change how typing, scrolling, or terminal output works.
   - Shells and commands continue to run on the connected Workbench host; Ghostty only handles the terminal screen and input on the phone.
   - Holding the Terminal button does not open a renderer picker.

## Expected recovery behavior

The host-restart path, same-phone force-stop/reopen with retained output, and a
replay gap after output exceeded the host's 1 MiB tail were manually checked on
an Android emulator. The gap showed as “Needs attention · output gap.” Focused
Android instrumentation now checks full Ghostty scrollback restore,
non-UTF-8 output, corrupt and oversized checkpoints, and a stale checkpoint
after process replacement.

| Situation | What I see when I return |
|---|---|
| The app closes, but the host keeps running | My sessions, panes, and folders return. If the phone has a valid Ghostty checkpoint and the host still has every output chunk after its saved sequence, the same screen and retained scrollback return. If chunks are missing, the pane tells me it needs attention. |
| The host machine shuts down or restarts | My tabs, pane layout, and folders are restored. Commands that did not survive shutdown are marked stopped, and I can start a new shell in the saved folder. |

## Renderer and session ownership

- **Ghostty runs on the phone.** It interprets terminal output and draws each
  pane. The app sends keyboard input and resize requests to the host.
- **Workbench keeps running the shell on its existing host PTY.** Its
  `ProcessManager` remains responsible for starting and managing each shell.
  Ghostty replaces the mobile display/input renderer, not the host PTY engine.
- This uses the same broad client-side pattern as Rex: a mobile terminal
  renderer attached to a host PTY. It does not require Rex's server. A matched
  16-pane client/server run is recorded in the architecture note. It does not
  isolate Ghostty versus xterm: Workbench rendered 16 panes while Rex streamed
  its selected pane.
- Every pane uses the same Ghostty renderer. Long-pressing Terminal does not
  offer a renderer picker.
- Each pane has its own host PTY. Tabs and pane layout are saved workspace
  metadata; a live process ID is only a temporary handle for a running PTY.
- Closing the phone app can reconnect to live terminals only while the host
  service and its PTYs are still running. If force closing the app also stops
  a host service running inside that app, the saved panes return as stopped.
- Force closing the Android client does not by itself stop PTYs on a separate,
  still-running Workbench host. If the host service is hosted inside a local
  app or runtime that Android also kills, those PTYs stop too.
- After a host restart, the folder and pane layout return, but a shell or app
  such as Codex cannot be resumed by the terminal itself. It may offer its own
  session recovery.
- The Android app contains a device-local Ghostty checkpoint store and attach
  logic that restores a checkpoint, then asks the host for output after its
  saved sequence. A force-stop/reopen with retained output replay was manually
  checked. A replay gap after the host tail was exceeded also showed the
  attention status. Focused instrumentation checks corrupt and oversized
  checkpoints, stale process IDs, scrollback, and raw output bytes.
  The checkpoint lives on that phone; it does not survive clearing the app's
  data or move to another device.
- The host's current replay tail is bounded. If the phone was offline long
  enough for required output to be trimmed, the screen cannot be reconstructed
  from that checkpoint alone.

## Current implementation status

The host saves workspace metadata and exposes authenticated tab, pane, layout,
folder, and pane-process operations. In the mobile UI, each saved workspace tab
is presented as one named terminal session with a pane tree inside it. Android
opens Terminal to a two-column grid of session cards. Each card previews the
saved split arrangement and shows its name, folder, pane count, and running,
stopped, reconnecting, attention, or disconnected status. Opening a card shows
that session's focused live pane and its saved pane layout controls. Users can create, rename, switch between, and
close sessions; cached cards remain available while the host is disconnected.
On a phone, the open session shows one focused pane at a time, with a compact
pane dock for switching and horizontal swipes for adjacent panes. Switching
panes shows a small layout map briefly. Each pane retains its own Ghostty
renderer state and host PTY, while only the focused pane is visible. The split
tree remains saved and can be resized. Long-pressing the bottom navigation does
not open a renderer picker. Workbench continues to run each shell in its
existing host PTY.

On 2026-12-26, Android 15 x86_64 emulator checks confirmed session creation,
switching and renaming sessions, horizontal and vertical pane splits, keyboard
input, Ghostty rendering, force-stop/reopen with host output replay, closing a
session, returning to the empty-workspace create screen, closing one pane, and
long-pressing Terminal without a renderer picker. A 1.2 MB output burst while
the app was stopped exceeded the host's 1 MiB replay tail; after reopening,
the pane displayed “Needs attention · output gap.” Workspace recovery after a
host restart showed panes stopped, and a pane could be restarted in its saved
folder. Running, stopped, and replay-gap attention states were observed.
Android checkpoint-store and recovery instrumentation also passed, including
corrupt/oversized checkpoints, a replaced process, full scrollback, and raw
non-UTF-8 output. A focused workspace
controller test and the Rust core, process, protocol, server, and storage
suites passed; Android builds succeeded for ARM64 and x86_64. The focused
`TerminalPaneHeaderTest` instrumentation run passed for folder-label updates
and the visible reconnecting state while a running pane attaches. A focused
Android instrumentation test passed for the 32dp split-divider target and
saved ratio in both directions. Later emulator drags changed the saved ratio,
and `stty size` confirmed that the host PTY received the corresponding
column/row resize. The earlier resize error toast did not recur.

On 2026-12-27, Android 15 emulator instrumentation verified the new Terminal
landing page: saved tab names and full folder paths, pane counts, running and
stopped status, the empty-workspace create affordance, row entry to the pane
workspace, restored split layout, return to the session list, and cached rows
with a disconnected status. These checks use deterministic workspace state in
the Android UI test process; they do not depend on a live host.

A separate live emulator run against the local Workbench host on port 8100
created a terminal session, renamed it, split it into two running panes, and
confirmed that the session card showed the name, folder, status, and saved
left/right layout preview. Closing the temporary session returned the list to
its empty state. This run exposed an empty-state create button that stretched
to the height of the screen; the button now wraps its content, and
`TerminalSessionListTest.AC_001_empty_terminal_workspace_offers_session_creation`
checks that size.

The host tracks interactive shell folder changes on Linux/Android, validates
that the new folder stays inside the workspace root, saves it, and sends the
change to the mobile client. Focused process, core workspace, protocol, and
shared recovery tests pass for this path. On 2026-12-26, the Android 15 x86_64
emulator was signed into the isolated test host on port 18988 with a temporary
account. After rebuilding and restarting that host with the current cwd-tracking
code, `mkdir` followed by `cd` in a pane updated the visible folder label and
the saved workspace API response. Restarting the host preserved that folder
while marking the pane stopped. Restarting the pane then opened a new shell in
the saved folder; `pwd` confirmed the working directory. The first attempt had
used an older host binary, which did not send cwd updates.

The current host protocol carries optional Base64 PTY bytes and keeps a bounded
1 MiB raw-byte replay tail. Android stores local Ghostty checkpoints with a
sequence watermark. Focused tests pass for split-layout serialization, live
folder tracking, checkpoint edge cases, scrollback restore, and non-UTF-8
output. Normal input/output, retained output replay, and PTY resizing have been
exercised on-device. Other replay-gap boundaries, crash timing, and app-version
compatibility still need coverage. The matched Rex/Workbench client/server run
is in the architecture note; it does not establish which mobile renderer
performs better than xterm.
