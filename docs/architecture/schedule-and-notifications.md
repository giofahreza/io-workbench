# Schedule and Notifications

Status: implemented in the worktree and installed on this machine's
`io-workbench-8100.service`. The running binary matches the release build and
the service health check returned HTTP 200 on 2026-12-26. The schedule and
notification flows below were exercised against isolated servers and the
Android emulator. This is a local integration deployment, not a production
release.

## Purpose

Run an agent prompt at a set time without anyone at the keyboard, and deliver
the result to a page the user can read later. The first real job is a morning
brief that runs the `work-start-day` skill and reports open Jira tickets.

Chat is the wrong home for this. A daily run would fill the session list, and a
phone alert is too short and disappears when tapped.

### Goals

- Create, edit, pause, test and delete schedules from the Android app.
- Configure every schedule separately.
- Keep each full result on a Notifications page, with a short push to the phone.
- Leave no Claude or Codex chat session behind.
- Never fail silently: failed, blocked and interrupted runs are always reported.

### Not in the first version

- Raw cron syntax, more than one time per day, job chains, automatic retries
- Heartbeat or webhook triggers
- Replying to or approving from a notification
- Creating durable inbox entries from arbitrary external scripts; the existing
  notification push and test tool routes are separate
- Codex and IO Gateway runs, iOS, web and TUI screens
- Custom notification layouts, templates or categories

## Approaches considered

| Approach | Advantage | Why not |
|---|---|---|
| systemd timers plus a script | No scheduler to build | Cannot be managed from the phone; results and jobs live apart |
| Scheduled run as a normal chat | Reuses the chat runtime; the user can reply | Creates the session history the user does not want |
| **Scheduler inside io-workbench (chosen)** | Jobs, results and settings in one place | We own missed runs, restarts and time limits |

Being inside the server does not improve uptime: it runs on the same computer a
systemd timer would. The gain is management and reporting.

## What the user sees

### Schedule page

```
Schedule                                [+ New]
──────────────────────────────────────────────
Morning brief     weekdays 08:00        [on]
  last: today 08:00, OK     next: Mon 08:00

PR check          every day 17:00       [off]
  last: failed yesterday    [Run now]
```

Opening a schedule shows its form, recent runs and allowed tools.

| Setting | Choices | Default |
|---|---|---|
| Name, prompt, project | Required | |
| Repeat | Every day, weekdays, chosen days | Every day |
| Time | Hour and minute, in the server's timezone (shown on the form) | Required |
| Agent | Claude; Codex shown but disabled | Claude |
| Model, effort | Values available to Native Claude | CLI default |
| Access | Read only, can edit project, full access | Read only |
| Notify me | Always, only when needed, only on failure | Only when needed |
| Time limit | 5 to 60 minutes | 15 minutes |
| If missed | Run when the server is back, skip | Run when back |

Full access shows a warning: the job runs unattended and may read text written
by other people, such as Jira comments.

### Notifications page

A newest-first list with title, summary, source, time and unread state. Tapping
an entry, or its push, opens the full report as Markdown. The header shows an
unread count. The user can mark all read and delete entries.

The existing **Config > Notifications** screen remains the preferences screen.

## Rules for running

1. **One loop.** The server checks for due schedules every 30 seconds by wall
   clock, so a computer waking from sleep is handled like a late start.
2. **Claim before running.** One transaction creates the run row and advances
   `next_run_at`. A crash can therefore interrupt a run but not repeat it.
3. **Missed runs.** A run more than 2 minutes late follows the schedule's *If
   missed* setting. Any number of missed days produces at most one catch-up run.
4. **No overlap.** A schedule never runs twice at once. A due time that arrives
   during a run is recorded as skipped. **Run now** returns a conflict.
5. **At most two runs at once** across all schedules; others wait. The time
   limit starts when the agent starts, not while waiting.
6. **Time limit.** On expiry the whole process group is stopped.
7. **Restart.** Stopping the service kills its child processes. On startup, any
   run still marked running becomes `interrupted` and is reported. It is not
   rerun automatically, because an editing job may be half done.
8. **Run now** works on a paused schedule and does not change its next time.
9. **Clock changes.** A local time that does not exist moves to the next valid
   minute. A repeated local time runs once.

## How Claude is started

Native CLI, in the project folder, without a shell. The prompt is sent on stdin,
so a prompt that starts with `--` cannot be read as an option:

```
claude --print --no-session-persistence --output-format json
       --disallowedTools AskUserQuestion [--model M] [--effort E] <access flags>
```

It uses the same executable lookup, augmented `PATH` and environment cleanup as
chat runs, including removal of `IO_WORKBENCH_TOKEN`.

| Access | Flags |
|---|---|
| Read only | `--permission-mode dontAsk --allowedTools Read,Grep,Glob,Skill` plus this schedule's allowed tools |
| Can edit project | `--permission-mode acceptEdits`, with the same allowed list |
| Full access | Same bypass flags as chat |

Permission rules in the user's or project's own Claude settings still apply, so
"Read only" cannot remove a tool already allowed there. The form says so.

### Allowing a blocked tool

A run with blocked tools still exits successfully, so exit status is not enough.
The result's `permission_denials` lists every blocked call; if it is not empty,
the run's status is `blocked`.

The report names the blocked tools and offers **Allow for this schedule** for
MCP tools, `WebFetch` and `WebSearch`. `Bash`, `Edit` and `Write` are not
offered, because allowing them by name is far broader than the blocked call. The
user changes Access instead.

### Deciding whether to notify

An appended system prompt asks for this start to the final answer:

```
STATUS: needs_you | nothing
SUMMARY: one line for the phone alert
```

The server removes these lines and keeps the rest as the report. If they are
missing or malformed, the run counts as `needs_you`: an unneeded alert is better
than a lost one.

| Outcome | Always | Only when needed | Only on failure |
|---|---|---|---|
| OK, `needs_you` | Alert | Alert | None |
| OK, `nothing` | Quiet | None | None |
| Blocked, failed, timed out, interrupted | Alert | Alert | Alert |

Every run is recorded whether or not it notifies. The Schedule page shows the
last run, so "nothing to report" can be told apart from "did not run".

## Data

New tables in the existing SQLite database, all owned by a user and removed with
that user.

- **schedules**: id, user_id, name, prompt, project_path, provider, model,
  effort, days (weekday set), time_of_day, access, allowed_tools (JSON), notify,
  time_limit_minutes, if_missed, enabled, next_run_at (UTC), created_at,
  updated_at
- **schedule_runs**: id, schedule_id, trigger (`time` or `manual`), status,
  due_at, started_at, finished_at, summary, output, blocked_tools (JSON), error,
  cost_usd
- **notifications**: id, user_id, source, source_id, run_id, key, level
  (`needs_you`, `info` or `failed`), title, summary, body, created_at, read_at

Run status is one of `waiting`, `running`, `ok`, `blocked`, `failed`,
`timed_out`, `interrupted` or `skipped`. A partial unique index allows only one
waiting or running row per schedule.

A notification's key is `schedule:<id>`. A new one replaces an unread entry
with the same key instead of adding another. Read entries remain, and all run
results stay in the schedule's history.

Limits: output and body are cut at 64 KB with a visible note. Runs and
notifications are deleted after 30 days. Deleting a schedule stops its current
run and deletes its runs, but keeps its notifications.

## API

All routes use existing authentication and return only the caller's data.

| Route | Purpose |
|---|---|
| `GET, POST /api/schedules` | List, create |
| `PUT, DELETE /api/schedules/{id}` | Edit or pause, delete |
| `POST /api/schedules/{id}/run` | Run now |
| `GET /api/schedules/{id}/runs` | Recent runs |
| `POST /api/schedules/{id}/allow-tool` | Allow a tool that a run reported as blocked |
| `GET /api/notifications` | List with unread count |
| `GET, DELETE /api/notifications/{id}` | Detail, delete |
| `POST /api/notifications/{id}/read`, `/api/notifications/read-all` | Mark read |

The server validates project access, times, limits, model and effort, and does
not rely on the form. One new WebSocket event, `inbox_changed`, tells open
clients to refresh. Installed apps fail on event types they do not know, so it is
sent only to clients that subscribe to the `inbox` topic.

## Push delivery

- The push carries title, summary, notification id and server id. The report is
  fetched from the server. The server is the only store, because Android does
  not call the app's message handler for background notification messages.
- A new tap action, `io.workbench.mobile.OPEN_NOTIFICATION`, opens the detail
  page on the right server. Chat pushes keep their current action.
- `info` uses a new low-importance Android channel without sound.
- Schedule pushes respect the existing `channels.fcm` preference.
- When Firebase reports a token as `UNREGISTERED`, the server deletes it. Stale
  tokens have already caused failed sends here.
- If a push fails, the entry is still on the Notifications page.

## Safety

- Reports can contain text from Jira or web pages. Render them as Markdown
  without raw HTML or remote images, and open links only when tapped.
- Summaries pass through Google's push service and can appear on the lock
  screen. The appended prompt asks for counts rather than ticket contents.
- Prompts go through stdin and tool names are separate arguments, never a shell.

## Claude process ownership

`private_owner` ignores processes started with `--no-session-persistence`.
Scheduled runs use this flag and cannot own a saved session, so they do not
block a new Native CLI chat in the same project. A Linux regression test covers
the distinction between an ordinary `--print` process and a no-session process.

## Build order

1. **Notifications**: table, routes, push, stale-token cleanup, Android list and
   detail page.
2. **Schedule**: tables, scheduler loop, Claude runner, routes, Android list and
   form.
3. **Morning brief**: created through the app as the first real schedule.

The Android update must be installed before the server sends the new tap action.

## Acceptance checks

- A schedule fires at its time and its report opens from the push.
- No new entry appears in Claude's saved sessions or the app's chat list.
- With the server stopped over multiple due times, startup creates at most one
  catch-up run when set to run; with skip, it records a skipped run and starts
  no agent.
- Restarting the server mid-run reports `interrupted` and does not rerun it.
- A hung run is stopped at its limit with no child process left behind.
- A blocked Jira tool is named; after **Allow for this schedule** and **Run
  now**, a subsequent run succeeds.
- `STATUS: nothing` sends no alert under *Only when needed* but shows as run.
- A Native CLI chat can start in a project while its schedule runs.
- One user cannot read or change another user's schedules or notifications.

Time calculation, claiming, status parsing and the notify table get unit tests.

## Manual testing and when work is done

Passing unit tests is not enough. Whoever implements this must run the real
server and Android app and use the feature as a user would, after each build
step and again at the end.

Use an isolated server with its own config folder, port and database, plus the
Android emulator. Never test against the live server or its database. Use real
Claude runs with a small model and short prompts.

### Manual test list

Every acceptance check above, plus:

1. **Form**: create, edit, pause, resume and delete. Try empty fields, a very
   long prompt, no chosen days, and a project that has since been deleted.
2. **Each setting**: confirm every choice changes the real run, including all
   three Access levels, all three Notify choices and both If missed choices.
3. **Access**: ask a read-only job to edit a file and confirm nothing changed.
   Ask an edit job to write outside its project and record what happens.
4. **Failures**: missing Claude command, signed-out Claude, invalid model, time
   limit reached, server stopped mid-run, and no network.
5. **Notifications**: open from the list and from the push, with the app open,
   in the background and fully closed. Check unread count, mark all read,
   delete, a long report, tables, links, and a report with HTML or an image.
6. **Repeats**: tap Run now twice quickly, and make three schedules due at once.
7. **Phone conditions**: rotation, dark mode, large text, lost connection, and
   two servers configured in the app.
8. **Existing features**: normal chats and chat-finished pushes still work in
   Native CLI and IO Gateway; question and approval cards still work in Native
   CLI.
9. **Real job**: the morning brief runs on its schedule, and its ticket count
   matches Jira.

### Manual verification record (partial)

- Form validation, schedule create/edit/pause/resume/delete, manual runs, report
  viewing, read/delete actions, one timed run, and the quick double-tap case
  were exercised against isolated servers.
- A 3,384-character prompt saved successfully. A run whose project directory
  had been moved away failed with a clear path-not-found report.
- Real Haiku runs exercised all three Notify choices: a `nothing` result created
  a notification under **Always**, and created none under **Only when needed**
  or **Only on failure**. A failed run and blocked runs still generated an
  alert under **Only on failure**.
- Access behavior was exercised with real runs: **Read only** blocked a `Write`
  and left the marker absent; **Can edit project** wrote inside the project and
  blocked an outside write; **Full access** wrote to a designated scratchpad
  path outside the project. Test files were removed afterward.
- Foreground, background, and killed-process FCM delivery were exercised with
  Firebase and the Android emulator. After a push arrived while the app process
  was killed, tapping it opened the corresponding full report. Reopening the
  app after leaving that report restored the schedule editor without replaying
  the old notification intent.
- The killed-process case exposed a lifecycle guard that skipped a new push
  when Android restored saved activity state. Routing now skips only the same
  notification id already handled by that activity, with a focused regression
  test.
- The killed-process regression test passed with
  `gradle :androidApp:testDebugUnitTest --tests io.workbench.mobile.NotificationOpenRestoreTest`.
  The end-to-end pass used signed emulator build 100064. The current Android
  worktree was later rebuilt as ARM64 and x86_64 debug APKs at version 100065;
  the x86_64 build upgraded the emulator with the same signing certificate.
  Report and restored-state screenshots are in the session scratchpad under
  `e2e/shots/`.
- Three isolated schedules due together started two runs concurrently. When
  both finished, the third waiting run started; all three returned `ok` with
  the expected summary. The recorded starts were 20:00:19 for the first pair
  and 20:00:45 for the waiting run.
- With the isolated server stopped across a 20:15 WIB due time and restarted
  at 20:18:27, a schedule set to **Run when the server is back** ran once and
  returned `ok`; a schedule set to **Skip** recorded `skipped` with the
  expected server-was-down reason.
- On 2026-12-26, two schedules were created in the Android app, then the
  isolated server was stopped. With the server stopped, both `next_run_at`
  values were set to 2026-12-24 01:00 UTC, representing the missed daily
  08:00 WIB times on 2026-12-24 and 2026-12-25. After startup, **Run when the
  server is back** produced exactly one `ok` run; **Skip** recorded one
  `skipped` history row with no agent start. Both schedules advanced to the
  next 08:00 WIB time. The schedules and histories were deleted; the isolated
  database returned to zero schedules, runs, notifications and FCM tokens.
  Port 18101 was closed and the main server on 8100 remained healthy. The
  sanitized record is in `e2e/missed-startup-two-due-times-2026-12-26.json`,
  with the Android result in `e2e/shots/missed-startup-runs.png`.
- The isolated server reused this machine's configured Firebase service
  account. After registering the emulator's FCM token, an **Always** run
  delivered a push titled with the schedule name. Tapping it opened the
  matching full report in the app.
- Repeated the end-to-end Firebase check on 2026-12-26 with the same machine
  credential. A short **Always** schedule completed successfully while the app
  was in the background. The emulator showed the `FCM push test` notification;
  tapping it opened the matching full report. The temporary schedule, run
  history, and notifications were deleted. Screenshots and the run record are
  in `e2e/shots/fcm-background-push-2026-12-26.*`.
- Stopping the isolated server during a live 30-second run and restarting it
  marked the single run `interrupted` with the server-restart explanation. It
  did not create a replacement run.
- A 5,922-character Haiku report was opened from Notifications. Its two-row
  table and example hyperlink rendered, raw HTML tags remained visible as
  literal text, and a missing sample image showed its alt text. Screenshots
  are in the session scratchpad under `e2e/shots/rich-report-*.png`.
- With the Claude executable missing from the isolated server's `PATH`, a run
  failed with `Claude could not be started: No such file or directory (os
  error 2)`. The Notifications list displayed the failure. Its test schedule
  and notification were removed afterward.
- With the Claude executable available but the isolated server using a fresh
  `HOME` with no Claude credentials, **Run now** failed with `Not logged in ·
  Please run /login`. The schedule's Recent runs section and Notifications
  list showed the failure. The temporary schedule, notification and test home
  were removed afterward. Screenshots are in the session scratchpad under
  `e2e/shots/signed-out-run-list.png` and
  `e2e/shots/failure-notifications-before-cleanup.png`.
- The isolated API accepted exactly 20,000 prompt characters and returned the
  full saved length. It rejected 20,001 with HTTP 400 and the 20,000-character
  limit message. Both temporary schedules were removed. Emulator text injection
  delivered only 8,768 characters. A later form attempt with chunked emulator
  input saved 8,484 characters, but the emulator dropped part of the larger
  input batches and the smaller-batch attempt was stopped before saving. On
  2026-12-26, a paced entry through the form initially saved 19,844 characters;
  after entering the remaining 156 in edit mode, the isolated database
  contained exactly 20,000. The schedule was not run and was removed. Evidence
  is in `e2e/shots/prompt-limit-form-2026-12-26.*` and the earlier
  `e2e/shots/prompt-limit-form.log`.
- On the emulator, the schedule list and form remained scrollable in landscape
  and at 1.3x font size. Toggling Android night mode left the app's existing
  dark appearance unchanged. During an isolated-server restart, Notifications
  showed **Could not reach the server**; tapping **Try again** after the server
  returned loaded the empty list. The isolated database ended with no schedules
  or notifications.
- A Gateway-only model sent to the Native CLI schedule route was rejected at
  creation with HTTP 400. No schedule row was created.
- On 2026-12-26, a fresh isolated API rejected an empty name, an empty prompt,
  no selected days, and an unavailable Claude model with HTTP 400 and a
  field-specific message. A follow-up list was empty. The synthetic user and
  isolated database were removed; port 18103 closed and the main server on
  8100 returned HTTP 200. Sanitized responses are in
  `e2e/schedule-form-model-validation-2026-12-26.json`.
- On 2026-12-26, the Android form was set to **Chosen days** and all seven day
  chips were cleared. Tapping **Save** showed `Choose at least one day.`; the
  schedule remained unchanged in the isolated database. This reproduced the
  intended validation and did not reveal a code defect. The sanitized record
  is in `e2e/zero-days-form-validation-2026-12-26.json`; emulator screenshots
  are in `e2e/shots/zero-days-form-no-days-before-save-2026-12-26.png` and
  `e2e/shots/zero-days-form-validation-2026-12-26.png`.
- With the isolated server's `HTTPS_PROXY` set to an unreachable loopback port,
  a real Haiku run failed with `API Error: Connection refused` and `ECONNREFUSED`.
  Its failure notification and schedule were removed afterward.
- The emulator connected to a second isolated server, showed both saved server
  profiles, and switched back to the original isolated server. The temporary
  profile was removed afterward. Screenshots are in `e2e/shots/` as
  `phone-two-server-switcher.png`, `phone-two-server-connected.png` and
  `phone-two-server-primary-restored.png`.
- A scheduled Jira morning brief fired at 22:12:10 WIB and returned 32
  assigned tickets. Its report showed a `Count check` heading without the
  numeric reconciliation and the run was `blocked` on `Bash`, so this run did
  not verify the ticket count against Jira. Its schedule and notification were
  removed afterward. The earlier interactive `work-start-day` run above did
  match Jira.
- A later scheduled, read-only Jira count check completed at 01:00 WIB on
  2026-12-26. It reported `totalCount=32`, returned 32 rows in one complete
  page, and confirmed the counts matched, with no Bash call or Jira changes.
  The report is in `e2e/shots/jira-run-ok-detail-2026-12-26.png`.
- The Jira allow flow was exercised on the emulator on 2026-12-26. The first
  read-only JQL run named `mcp__atlassian__getAccessibleAtlassianResources` and
  `mcp__atlassian__searchJiraIssuesUsingJql` as blocked. After allowing both
  with **Allow for this schedule**, the retry completed `ok` with no blocked
  tools, no Bash call and no Jira changes. The four-run test schedule and its
  notifications were deleted; the isolated database returned to zero
  schedules, runs and notifications. Evidence is in
  `e2e/shots/jira-allow-first-run-blocked-2026-12-26.png`,
  `e2e/shots/jira-allow-first-tool-allowed.png` and
  `e2e/shots/jira-allow-run-ok-2026-12-26.png`.
- The isolated server reused this machine's existing Firebase credential for
  fresh push checks. Tapping the background and foreground emulator pushes
  opened the matching notification report. One earlier tap of the blocked-run
  push returned to the Schedule list; launching the same notification action
  directly opened its report, and fresh push taps in both app states succeeded.
  That initial mismatch did not reproduce. The isolated server was stopped
  afterward, port 18101 was closed, and the main server on 8100 remained
  healthy. Push evidence is in `e2e/shots/jira-allow-fcm-background-push-visible.png`
  and `e2e/shots/jira-allow-fcm-foreground-push.png`.
- On 2026-12-26, a schedule set for 06:19 WIB fired from the timer, completed
  `ok` at 06:19:20, and sent its **Always** push while the emulator app was in
  the background. Android showed `Scheduled-push-check` and
  `Scheduled run completed, 0 items need action`. Tapping it opened the
  matching report containing `SCHEDULED_PUSH_OK`. The isolated database was
  restored to its pre-test snapshot (29 sessions, four projects, zero
  schedules, runs, notifications and FCM tokens), the temporary project was
  removed, port 18101 closed, and the main server on 8100 returned HTTP 200.
  Screenshots and the sanitized record are in
  `e2e/shots/scheduled-time-push-2026-12-26-notification.png`,
  `e2e/shots/scheduled-time-push-2026-12-26-report.png` and
  `e2e/scheduled-time-push-2026-12-26.json`.
- During the 22:34:41 WIB run of `timeout-child-and-chat-overlap`, a new chat
  in the same project used Claude with **Native CLI** and replied
  `overlap-ok` in about one second while the schedule remained `running`. The
  temporary chat was deleted afterward. Run
  `run_f24d649c2f344f809cda198e1d07b3f3` reached `timed_out` at 22:39:41 WIB;
  its `sleep 600` child (PID 2772227) and shell wrapper were both gone
  immediately afterward. The temporary schedule and its notification were
  deleted, and the isolated database ended with zero schedules and
  notifications. Prompt config position was temporarily set to **Right panel +
  above prompt** for this check and restored to **Right panel only**. Evidence
  is in `e2e/shots/native-cli-chat-overlap.log` and
  `e2e/shots/prompt-config-restored.png`.
- Repeated the Native CLI overlap check on 2026-12-26. Schedule run
  `run_b29dd30a5dfc47818eff9bc5de056d9e` started at 01:22:23 WIB. At
  01:22:25 WIB, a fresh chat in the same project submitted `Reply only:
  overlap-ok`; it returned `overlap-ok` while the schedule row was still
  `running`. The schedule finished `ok` at 01:22:44 WIB with the expected
  `Quiet overlap test.` summary. The notification count stayed at one during
  the run. The temporary schedule data, notification, chat rows and exact
  Claude transcript files were removed afterward; the isolated database now
  has zero schedules, runs and notifications. The isolated server was stopped.
  Evidence is in `e2e/shots/continuation-native-chat-overlap-result.png`.
- On 2026-12-26, a fresh Native Claude chat in a disposable project under the
  isolated server's workspace root exercised the interactive question and
  approval cards. The Workbench question card offered Amber and Blue; selecting
  Amber resumed the CLI and produced exactly `QUESTION_OK`. A second prompt
  requested Write permission for `approval-check.txt`. Inspecting the request
  showed the disposable project directory and exact `APPROVAL_OK` content;
  **Allow once** created the file with that exact content. The chat and project
  entry were deleted, the marker file and empty project directory were removed,
  and the prompt config preference was restored to **Right panel only**. The
  isolated database had zero schedules, runs, notifications and test-project
  rows afterward, with the original 29 sessions remaining. An initial send
  from a scratchpad project outside the configured workspace root was blocked
  before Claude started; repeating inside the workspace root passed. Evidence
  is in `e2e/shots/native-chat-question-card.png`,
  `e2e/shots/native-chat-question-final.png`,
  `e2e/shots/native-chat-approval-inspect.png`,
  `e2e/shots/native-chat-approval-result.png` and
  `e2e/shots/prompt-config-restored-2026-12-26-continuation.png`.
- On 2026-12-26, a fresh Native Claude chat completed with the app in the
  background while the isolated server used this machine's existing Firebase
  service-account file. Android displayed `chat-completion-test | claude` and
  the matching finished summary. Tapping the push opened that chat with the
  exact `CHAT_COMPLETION_PUSH_OK` reply. The test session, durable run,
  project, FCM token, Claude transcript, workspace and isolated config were
  removed; the isolated server stopped, port 18101 closed, and the main server
  on 8100 remained healthy. The screenshot is in
  `e2e/shots/native-chat-completion-push-2026-12-26.png`; the sanitized record
  is in `e2e/native-chat-completion-push-2026-12-26.json`.
- On 2026-12-26, a fresh Claude chat ran with `chat_run_attempts.runtime` set
  to `io_gateway` against a local Anthropic-compatible stand-in using a
  synthetic local key. The Claude CLI returned exactly
  `IO_GATEWAY_CHAT_PUSH_OK`. With the app in the background, Android displayed
  `chat-completion-test-gateway | claude`; tapping the push opened the matching
  chat and reply. The test run, project, FCM token, synthetic credential,
  Claude transcript, workspace, isolated config and local CLI config were
  removed. Ports 18101 and 18102 closed; the main server on 8100 remained
  healthy. Push and report screenshots are in
  `e2e/shots/io-gateway-chat-completion-push-2026-12-26-notification.png` and
  `e2e/shots/io-gateway-chat-completion-push-2026-12-26-report.png`; the
  sanitized record is in `e2e/io-gateway-chat-completion-push-2026-12-26.json`.
- The schedule form showed Claude enabled and Codex disabled as
  **Codex (not available yet)**. Evidence is in
  `e2e/shots/continuation-provider-choices.png`.
- On 2026-12-26, a fresh Codex Native CLI chat in the app failed with
  `Missing environment variable: IOGW_GATEWAY_KEY`. The session metadata still
  recorded `native_cli`; the machine's Codex config selects the `aiproxy`
  provider, which expects that environment variable. A second fresh chat failed
  the same way. Both exact test chats were deleted through the app. The error
  screen is in
  `e2e/shots/codex-app-native-cli-missing-gateway-key-2026-12-26.png`.
- The separate direct Codex CLI check passed with `codex exec --ephemeral
  --sandbox read-only`: the reply matched, a write attempt was denied, the
  probe file was absent, and the Codex session-file index was unchanged. This
  does not verify the app's Codex route or its tool controls. The sanitized
  result is in `e2e/codex-check/result-summary.json`.
- Repeated the Firebase push check on 2026-12-26 using the machine's existing
  service-account file by path in the isolated server. After removing two
  stale FCM registrations from the isolated database, the emulator registered
  one current token. A temporary **Always** schedule completed `ok` while the
  app was in the background. Android displayed a Workbench push titled
  `FCM-push-check`; tapping it opened the matching notification report. The
  schedule, run history, notification, and test token were deleted afterward;
  those isolated tables returned to zero rows. The isolated server was stopped,
  port 18101 closed, and the main server on 8100 remained healthy. Evidence is
  in `e2e/shots/fcm-background-push-2026-12-26-confirmed.png`,
  `e2e/shots/fcm-background-report-2026-12-26-confirmed.png`, and
  `e2e/shots/prompt-config-restored-2026-12-26.png`; the sanitized run record is
  in `e2e/fcm-run-2026-12-26.json`.
- On 2026-12-26, the isolated server used the Firebase settings from the
  running io-workbench instance on this machine. A manual **Always** schedule
  run completed `ok` while the Android app was in the background. Android
  received the `zero-days-form-check` push with `Push check completed, 0 items
  need action`; tapping it opened the matching report with
  `FCM_PUSH_CHECK_OK`. The temporary schedule, run, notification and test FCM
  token were removed by restoring the pre-test database snapshot. The test
  project was deleted, the isolated port 18101 closed, and port 8100 returned
  HTTP 200. Evidence is in
  `e2e/shots/fcm-machine-credential-check-2026-12-26-notification.png`,
  `e2e/shots/fcm-machine-credential-check-2026-12-26-report.png` and
  `e2e/fcm-machine-credential-check-2026-12-26.json`.
- The focused owner-isolation test passed on 2026-12-26. A second user could
  not list, update, run, allow tools on, or delete the owner's schedule, and
  could not read the owner's notification. The sanitized test record is in
  `e2e/schedule-owner-isolation-2026-12-26.json`.
- A real `session-persistence-check` schedule ran through Native Claude on
  2026-12-26 and returned `ok`. The app session count stayed at 29, and the
  test project's Claude saved-session file count stayed at zero before and
  after the run. The matching notification appeared in Notifications. The
  schedule and notification were deleted; the isolated database returned to
  zero schedules, runs, notifications and FCM tokens. Port 18101 was closed
  and the main server on 8100 remained healthy. The run screenshot is in
  `e2e/shots/session-persistence-run-2026-12-26.png`; the sanitized record is
  in `e2e/session-persistence-run-2026-12-26.json`.
- The in-app Codex Native CLI check completed in Plan mode on 2026-12-26. It
  attempted to write `codex-plan-check.txt`; Plan mode blocked the command and
  returned `CODEX_PLAN_BLOCKED`, the file was absent, and the session metadata
  recorded `native_cli`. This verifies the app route and its Plan-mode tool
  restriction. Evidence is in `e2e/shots/live-codex-native-result-bottom.png`
  and `e2e/codex-native-cli-app-check-2026-12-26.json`.
- On 2026-12-26, the app selected Codex **IO Gateway**, discovered the live
  catalog, and completed a chat with `gpt-6-luna`, returning
  `LIVE_GATEWAY_CHAT_OK`. A background completion push was then sent through
  Firebase using the machine's existing service-account configuration. The
  first push attempt found FCM disabled in the isolated process; after
  restarting only that process with the authorized machine Firebase settings,
  the retry delivered `LIVE_GATEWAY_PUSH_OK`, and tapping the notification
  opened the matching chat. The isolated clone initially had a stale user
  gateway URL pointing at port 9; only the cloned user settings were corrected
  for this test. The prompt config position was restored to **Right panel
  only**. The cloned database and workspace were removed, port 18101 closed,
  and the main server on 8100 remained healthy. Evidence is in
  `e2e/shots/live-gateway-chat-2026-12-26.png`,
  `e2e/shots/live-gateway-chat-completion-push-2026-12-26-notification.png`,
  `e2e/shots/live-gateway-chat-completion-push-2026-12-26-report.png` and
  `e2e/shots/live-gateway-prompt-config-restored-2026-12-26.png`. The
  sanitized run record is in `e2e/live-gateway-codex-chat-2026-12-26.json`.
- Reran `cargo test -p iowb-server -p iowb-core -p iowb-storage` on
  2026-12-26: 273 core, 313 server and 41 storage tests passed, with no
  failures. One earlier parallel run had failed once in
  `fake_cli_checks_executable_version_and_status_without_returning_secrets`
  while checking the fake CLI's installed state; that test passed alone and
  the full package test command passed on rerun. The focused Android
  notification restore test also passed again from `apps/mobile` against the
  current worktree (1 test, 0 failures) with
  `gradle :androidApp:testDebugUnitTest --tests io.workbench.mobile.NotificationOpenRestoreTest --rerun-tasks`.
  Sanitized results are in `e2e/final-test-results-2026-12-26.json`.

This is not a complete pass of the list above. Native Claude question,
approval, normal chat and background chat-completion push flows were exercised.
Codex Native CLI Plan-mode tool restrictions and live IO Gateway chat plus its
background completion push were also exercised. The direct Codex CLI check
passed. Firebase delivery to a physical Android phone is untested; the
configured machine credential was used for the emulator push tests above.

### Loop until clean

1. Run the whole list and write down every problem, including small ones.
2. Find the root cause, fix it, and add a regression test where practical.
3. Rerun the failed check and everything the fix could affect.
4. When the list looks clean, run all of it once more on the final build. If
   that run finds a problem, return to step 2.

**Do not stop or report the work as done** until one complete pass on the final
build finds no problems, the relevant automated tests pass, and no known bug in
these changes is left open. Do not weaken a check or relabel a bug as a
limitation to get there.

If a check needs the user, such as a push to their own phone or a new Jira
login, finish everything else and ask for it. Report it as **not tested**, never
as passed.

The final report lists each check with its result and evidence (screenshot, log
or database row), the bugs found and fixed, and anything not tested.

## Evidence and open risks

Tested on 2026-12-25 with Claude Code 2.1.358:

- `--no-session-persistence` left no transcript or prompt-history entry.
- With `dontAsk`, blocked MCP and Bash calls appeared in `permission_denials`
  while the run reported success.
- With `atlassianUserInfo` in `--allowedTools`, that Jira call succeeded
  unattended.

- `work-start-day` on Sonnet took about 3.5 minutes and $2.11, and its 32 tickets
  matched Jira. It needed `getAccessibleAtlassianResources`,
  `searchJiraIssuesUsingJql` and `listJiraIssueComments`. It also tried `Bash`,
  so under Read only it finishes but reports `blocked`.
- `acceptEdits` wrote inside the project and reported the write outside it as
  blocked.

- With a local MCP server that rejects its login, Haiku and Sonnet both finished
  as `ok` with `needs_you` and a "needs sign-in" summary. *Always* and *Only when
  needed* therefore alert; *Only on failure* does not.
- IO Gateway chat messages work against a local stand-in gateway. Question and
  approval cards exist only for Native CLI chats, as before this change.

Additional device check not run:

- Firebase delivery to a physical Android phone. Only `emulator-5580` was
  connected; emulator delivery, including a live IO Gateway chat completion,
  passed as recorded above. iOS Settings validation is outside this version's
  Android-only scope.

## Decisions made while writing

These were not discussed and are easy to change: 30-day retention, the 64 KB
limit, two runs at once, no automatic rerun after a restart, and not offering
one-tap approval for `Bash`, `Edit` and `Write`.
