# Schedule and Notifications Implementation Plan

> Executed natively in one session. The user set the spec as the goal and asked
> not to pause between steps. No commits unless the user asks.

**Goal:** Run agent prompts at set times and deliver results to an in-app
Notifications page with a phone push, without creating chat sessions.

**Architecture:** SQLite holds schedules, runs and notifications. A server loop
claims due schedules in one transaction and runs Claude through a small core
runner. Android reads everything over HTTP and refreshes on one opt-in
WebSocket event.

**Spec:** `docs/architecture/schedule-and-notifications.md`

## Global constraints

- Native Claude only. `--no-session-persistence` on every run.
- 30-second tick; 2-minute lateness; 2 concurrent runs; 5-60 minute limit;
  64 KB output; 30-day retention.
- Existing installed apps fail on unknown WebSocket event types, so the new
  event goes only to clients that subscribe to the `inbox` topic.
- No new Rust or Gradle dependencies.
- Do not touch the live server or its database.

## Review focus

1. Two ticks, or a tick and **Run now**, race for one schedule: one run.
2. The project folder was deleted: the run fails with a clear message.
3. The model omits or decorates the `STATUS` line: the report is still shown.
4. A schedule is deleted mid-run: process stops, no late notification.
5. Another user guesses an id: 404 on every route.

## Tasks

- [x] **1. Ownership check** - `claude_bridge/client.rs`: skip processes with
  `--no-session-persistence`. Test in `claude_bridge/tests.rs`.
- [x] **2. Storage** - create `storage/schedules_and_notifications.rs` with
  `Schedule`, `ScheduleRun`, `InboxNotification`, `claim_due_run`,
  `claim_manual_run`, `finish_schedule_run`, `interrupt_active_schedule_runs`,
  `put_notification`, `purge_inbox_before`. Tests: one claim per due time, one
  active run, unread replacement, owner isolation, cascade, purge.
- [x] **3. Runner** - create `core/agent_runtime/unattended.rs` with
  `run_unattended_claude(UnattendedClaude, cancel) -> UnattendedOutcome`, plus
  argument building. Tests: flags per access level, timeout kills the process
  group, blocked tools parsed.
- [x] **4. Notifications server** - create `server/notification_inbox.rs`:
  routes, `InboxChanged` event, push with its own tap action, removal of
  unregistered tokens. Tests: payload, event visibility.
- [x] **5. Schedule server** - create `server/schedules.rs`: validation,
  `next_due`, status parsing, loop, startup recovery, routes. Tests: weekdays,
  clock changes, missed runs, notify table, status parsing, full run with a fake
  `claude`.
- [x] **6. Shared Kotlin** - models, client calls, event type, `inbox` topic.
- [x] **7. Android** - Notifications list and detail, Schedule list, form and
  runs, entry points with unread count, push routing, quiet channel.
- [ ] **8. Manual test loop** - partial evidence is recorded in the spec; the
  full list has not had one clean pass on the final build.
