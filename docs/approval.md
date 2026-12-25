# Approval and user-input interactions

## Goal

Allow a user to continue a Codex or Claude Code CLI session from Workbench when
the CLI pauses for an approval or a question. Web, Android, and TUI clients must
be able to display the request and return a deliberate answer to the same live
CLI request. The feature must not require bypass-permissions mode, weaken the
configured sandbox, or silently change the provider runtime.

This plan covers provider requests that the Workbench-owned runtime can
intercept. It does not promise that Workbench can answer prompts displayed by
an unrelated private CLI process. A CLI session must be connected through a
supported Workbench integration to be remotely controllable.

## Current gap

- Codex app-server sends correlated JSON-RPC server requests for command/file
  approvals, permission grants, user input, and MCP elicitation. The managed
  live-turn path currently answers several of these immediately with a decline
  or an empty result in `crates/iowb-core/src/codex_app_server/live_turn.rs`.
  The shared path can warn that the attached CLI needs input, but does not
  provide a general Workbench decision flow.
- The app-server reader and writer are currently coupled to request handling.
  Waiting for a person must not block reading turn updates or prevent other
  clients from observing session state.
- There is no common pending-interaction protocol/state model or complete
  approval-and-answer UI across the web, mobile, and TUI clients.
- Claude Code is not a Codex JSON-RPC peer. Its CLI documents
  `--permission-prompt-tool` for routing permission prompts, while the Agent
  SDK offers callback-based control with different runtime/session semantics.
  These mechanisms must be verified separately; SDK adoption is not a
  drop-in replacement for the existing CLI session.
- Existing runtime permission modes, including bypass, remain user-selected.
  Adding a UI must not change their defaults or conflate approval with sandbox
  access.

## Design principles

1. **Keep the CLI runtime authoritative.** Preserve its authentication, native
   session/thread ID, model, cwd, history, and configured permission policy.
2. **Fail closed.** Never infer approval from a timeout, reconnect, malformed
   response, stale UI, or missing client. If a provider requires a response,
   send an explicit provider-specific denial/cancel and show that it expired.
3. **Approve one request at a time.** Initial release offers only clearly
   labeled per-request actions. Do not add a persistent “always allow” rule or
   silently widen a permission grant.
4. **Separate permissions from sandboxing.** An approval only answers the
   provider's current request; it cannot change the filesystem/network sandbox
   or the session's configured permission mode.
5. **Validate on the server.** Clients receive display-safe structured data,
   never authority to send arbitrary provider methods, request IDs, or raw
   protocol responses.
6. **Keep one response owner.** A correlated provider request is resolved at
   most once. Shared CLI sessions need explicit ownership/arbitration so a TTY
   prompt and a Workbench action cannot race or duplicate an operation.

## Target architecture

### Shared interaction broker

Add a typed, provider-neutral interaction model in the protocol layer and a
server-side broker scoped to the authenticated session/runtime. A pending item
should contain:

- Workbench interaction ID, session ID, provider, runtime, and turn/thread
  correlation identifiers where available.
- Kind: command approval, file-change approval, permission request, structured
  user question, or MCP elicitation.
- A concise title and explanation, plus typed, bounded display fields such as
  command/cwd, proposed diff, requested capability, question, and allowed
  choices. Keep provider-specific payloads private to the adapter.
- Creation time, state (`pending`, `answered`, `denied`, `expired`, or
  `cancelled`), and the terminal outcome. Only include an expiry when the
  provider/runtime supports a meaningful deadline.

The provider adapter retains the original protocol request ID and a response
channel/writer. The app-server reader must continue processing notifications
while a decision is pending; a serialized writer sends the validated response
back to the same connection. Never hold a mutex or block the reader while
waiting for user input.

Expose pending/resolved events over the existing authenticated session
transport and an authenticated decision action. On reconnect, re-send only
requests that the live adapter still owns and can answer. A lost provider
connection marks its requests cancelled/uncertain; it must not replay an answer
or restart the tool. Persist only the metadata needed to restore visible state
and diagnose outcomes, and avoid storing secrets or opaque payloads without a
retention need.

Decision handling must atomically verify the authenticated user, session,
runtime owner, pending state, interaction ID, allowed action, and typed answer
schema. The first valid decision wins; duplicate submissions are idempotent or
return an explicit already-resolved conflict. Other subscribed clients receive
the resolution event. Provider responses are mapped from the server's stored
request, never from client-supplied JSON.

Bound the number and size of pending requests, fields, choices, and displayed
command/diff data. Define limits before implementation. At a limit, reject or
cancel the new provider request using an explicit safe provider response where
available, and tell the user; never silently drop an interaction or allocate
unbounded memory. Give each interaction a server revision so clients can ignore
out-of-order state events.

### Provider adapters

**Codex app-server**

- Normalize `item/commandExecution/requestApproval`,
  `item/fileChange/requestApproval`, `item/permissions/requestApproval`,
  `item/tool/requestUserInput`, and `mcpServer/elicitation/request` into the
  shared model, using the official schema for each method/version.
- Map approve, deny/cancel, and structured answers to each method's exact
  response shape. Grant only the requested permission and only for the scope
  the provider explicitly supports. Unknown methods fail closed with a
  visible unsupported-request error rather than an empty success.
- Keep the app-server read loop alive while waiting. Correlate all responses
  by the original JSON-RPC ID and ensure a late/stale response cannot affect a
  later turn.
- For shared daemon sessions, verify which client receives and owns each
  server request. If the CLI and Workbench can both present it, elect or lock a
  single responder and surface ownership to the other client. Do not claim
  remote approval for a private CLI process Workbench does not control.

**Claude Code CLI**

- First validate the installed CLI's documented
  `--permission-prompt-tool` protocol with a small adapter/MCP tool that can
  pause, create a Workbench interaction, and return a permission result to the
  same Claude process. Verify supported CLI versions and behavior before
  enabling it by default.
- Keep the existing Claude CLI process and native session as the runtime.
  Verify auth, history, model selection, working directory, and resume behavior
  with the prompt integration enabled.
- Treat permission prompts and user questions as separate capabilities. The
  documented `--permission-prompt-tool` handles permission decisions; it does
  not intercept the built-in `AskUserQuestion`. For Workbench-managed CLI runs,
  expose a separate `ask_user_question` MCP tool, direct Claude to use it, and
  disable the built-in question tool that cannot be answered through this
  print-mode host. This is a Workbench MCP substitute, not interception of
  Claude's native tool or an Agent SDK runtime. Keep that distinction visible,
  validate the question schema/answer on the server, and do not claim live
  provider compatibility until a real question round-trip is exercised.
- If a Claude request type cannot be bridged safely, show a clear limitation
  and preserve the CLI's own interaction path rather than fabricating an
  answer.

Gateway/direct model requests that do not execute local tools are outside this
broker's permission scope. Route an interaction only from the actual CLI/runtime
that owns the tool execution; do not mistake a model's textual request for a
trusted permission event.

### Client experience

- Add one shared interaction component/state pattern for web, Android, and TUI.
  Show the session/provider, action or question, relevant bounded details, and
  explicit outcomes. Make deny/cancel as accessible as approve.
- For questions, render provider-provided typed fields and choices, validate
  required answers locally for usability and again on the server, and preserve
  the draft if submission fails.
- Show pending, submitting, resolved, expired, and disconnected states. Disable
  controls after resolution; report stale or competing decisions without
  implying that the operation ran.
- Keep the normal chat composer/history usable where possible, but make clear
  that the provider turn is waiting. Do not hide pending requests in a transient
  toast or discard them when navigating between sessions.
- Keep sensitive details scoped to authorized subscribers. Present the exact
  requested action and scope; do not redact details in a way that makes the
  approval misleading.

## Implementation phases

1. **Protocol audit and capability gate.** Pin the supported Codex app-server
   request schemas and Claude CLI versions. Build fixtures from documented
   request/response examples. Confirm how private/shared CLI ownership works
   and which Claude questions can be bridged. Keep unsupported combinations
   disabled with an explicit explanation.
2. **Backend broker and lifecycle.** Define typed protocol messages, pending
   state, authenticated decision validation, correlation, single-winner
   semantics, reconnect delivery, timeout/disconnect behavior, and audit-safe
   persistence. Keep provider payloads inside adapters.
3. **Codex managed-runtime adapter.** Replace immediate decline/empty responses
   with pending broker requests and validated responses. Keep the JSON-RPC
   read loop active. Cover all supported approval, permission, question, and
   elicitation request shapes; explicitly reject unsupported shapes.
4. **Claude CLI adapter.** Prototype `--permission-prompt-tool` independently,
   prove native CLI/session continuity, then connect it to the broker. Add
   structured user questions only through a confirmed supported CLI mechanism.
   Do not substitute the Agent SDK without a separate product decision.
5. **Web, Android, and TUI controls.** Implement the same pending/resolved
   state transitions in each client, including reconnect handling, typed
   question input, stale-state messaging, keyboard/screen-reader support, and
   mobile-sized layouts.
6. **Shared-session arbitration and rollout.** Test concurrent CLI/Workbench
   connections, lock down one responder, add feature/version capability checks,
   and enable providers only after their manual and automated gates pass.

## Safety and failure behavior

- A permission prompt is not a reason to change session mode, sandbox, model,
  cwd, or runtime. Keep existing modes (including bypass) explicit and intact.
- On a configured response deadline, expire the interaction and send only the
  provider's explicit deny/cancel response if required. Never turn expiry into
  approval. If there is no safe provider response, close/interrupt the request
  and tell the user that the outcome is unresolved.
- On client disconnect, keep a request pending only while the owning adapter
  remains alive. Reconnect may redisplay that exact pending request, not create
  a new request or replay a prior decision.
- On runtime restart or ambiguous write outcome, do not automatically resubmit
  the command, tool call, or approval. Mark the result uncertain and require
  inspection/recovery.
- Log interaction IDs, method/kind, state transitions, and result codes for
  diagnostics; do not log secrets, full environment variables, or unnecessary
  user-provided answer contents.
- Treat a multi-client response race as a conflict: the first accepted answer
  wins, and later clients see who/what resolved it without being able to
  override the result.
- If a provider write fails or its acknowledgement is ambiguous, distinguish
  “decision recorded” from “provider confirmed.” Do not blindly retry a
  potentially delivered allow response; reconcile from provider state where
  supported, otherwise report an uncertain outcome and require inspection.
- Namespace provider request IDs by runtime/process generation and session.
  Deduplicate repeated notifications, reject conflicting reuse, and ensure a
  response from an old turn cannot resolve a new request with a reused ID.
- Bound payload sizes and pending-request counts. Sanitize rendered text as
  data (never HTML, shell, or terminal control instructions) while preserving
  enough exact detail to make approval informed.

## Automated verification gates

- Unit-test schema conversion, every supported provider decision, malformed or
  unknown requests, scope validation, expiry, cancellation, duplicate replies,
  and answer validation.
- Test that a pending Codex request does not stall the JSON-RPC read loop and
  that its response uses the exact original request ID and connection.
- Test session/user isolation, concurrent clients, reconnect, runtime loss,
  and shared CLI response ownership with fake provider processes/servers.
- Test multiple and out-of-order pending requests, duplicate/conflicting
  provider IDs, old-turn responses, event revisions, queue limits, and
  notification deduplication.
- Inject provider write failures both before and after a simulated delivery;
  verify the broker never replays an ambiguous allow and distinguishes accepted
  decisions from provider-confirmed outcomes.
- Test deadline races, provider exit during a prompt, Workbench restart, client
  logout, session deletion, permission revocation, and reconnect to a different
  runtime generation.
- Fuzz or property-test typed answers and provider payload parsing, including
  missing/extra fields, wrong types, oversized values, Unicode, control
  characters, and unknown future enum values.
- Verify bounded memory/queue behavior under a burst of simultaneous requests
  and that over-limit requests fail visibly and safely.
- Test Claude CLI protocol and resume/history continuity against supported
  versions without paid model requests; do not count SDK-only tests as proof
  that CLI sessions work.
- Add client tests for pending/resolved/expired states, questions, draft
  preservation, stale events, multiple tabs/devices, mobile layout, and TUI
  keyboard operation.
- Preserve regression coverage for bypass, read-only/plan modes, ordinary
  prompts, Codex session switching, Claude history, and gateway runtimes.

## Manual test cases

Use a disposable project and fake or harmless provider tools first. Do not test
destructive commands, real credentials, production sessions, or paid model
requests until the fixture tests pass. Run each supported case in web, Android,
and TUI where applicable.

1. **Codex command approval — deny:** Start a non-bypass Codex session, trigger
   a harmless command requiring approval, verify the exact command and working
   directory are shown, deny it, and confirm it did not execute and the turn
   reports denial.
2. **Codex command approval — allow once:** Repeat with a harmless fixture
   command, allow once, confirm it runs exactly once, and verify a later
   matching command prompts again rather than inheriting an unrequested grant.
3. **Codex file-change approval:** Request a fixture edit, inspect the proposed
   change, deny and verify the file is unchanged; repeat and allow, verifying
   only the displayed change is applied.
4. **Codex permission request:** Request one narrowly scoped permission and
   verify the UI names its scope. Deny, then allow where supported; confirm no
   broader permission or sandbox change is granted.
5. **Codex structured question:** Trigger a user-input request with multiple
   required fields/choices, submit valid answers, and verify the same turn
   receives them. Try a missing/invalid answer and confirm it is rejected
   without resolving the request.
6. **Codex MCP elicitation:** Exercise accept and cancel paths with a fixture
   server; confirm cancel is not interpreted as approval and the response
   matches the requested elicitation schema.
7. **Codex event-loop responsiveness:** Leave a request pending while the
   provider emits turn/status updates; confirm the client remains connected,
   updates continue, and the decision returns to the matching request ID.
8. **Claude permission prompt:** With the documented prompt-tool integration
   enabled, trigger a harmless permission request, deny then allow in separate
   runs, and verify the same Claude CLI process receives the result and keeps
   its native session/history.
9. **Claude user question:** Trigger `AskUserQuestion` or another supported
   structured question. Verify fields and choices map correctly. If the
   supported CLI mechanism does not expose it, confirm Workbench clearly says
   it is CLI-only/unsupported and does not invent an answer or switch to SDK.
10. **Shared CLI and Workbench:** Keep a supported Codex CLI attached, produce a
    pending request, and verify exactly one response owner is shown. Resolve
    from Workbench and confirm the CLI and Workbench observe one outcome; try
    simultaneous responses and confirm the second is rejected as stale.
11. **Multiple Workbench clients:** Open the same session on web and mobile,
    resolve on one, and confirm the other receives the terminal state and
    cannot submit a second decision.
12. **Reconnect while pending:** Disconnect/reload a client while the provider
    request is still live. Reconnect and verify the same request reappears;
    submit once and confirm it resolves normally.
13. **Expired or lost request:** Let a request expire or stop its disposable
    runtime. Verify the state is explicit, never approved, and no command/tool
    is automatically replayed after reconnect or restart.
14. **Cross-session isolation:** Attempt to view or answer another user's or
    another session's interaction. Confirm authorization rejects it and the
    provider request remains unchanged.
15. **Protocol tampering:** Submit an unknown action, altered request ID,
    unsupported permission scope, malformed answer, and duplicate decision.
    Confirm each is rejected safely and produces no provider-side action.
16. **Mode and runtime regression:** Repeat ordinary chat in bypass and
    read-only/plan modes, plus a gateway-backed chat. Confirm defaults and
    existing behavior remain unchanged and no fake CLI approval prompt appears.
17. **Client usability:** On a narrow Android screen, web keyboard-only
   navigation, and TUI keyboard flow, verify long commands/diffs are readable,
   deny is easy to reach, the pending state survives navigation, and errors
   preserve typed answers.
18. **Several requests in one turn:** Have a fixture issue two distinct
    requests, then resolve them in reverse order. Verify each card has a unique
    identity, answers reach only their matching provider request, and the turn
    completes only after the provider's own state says it is complete.
19. **Duplicate provider notification:** Replay an identical pending
    notification and verify the UI shows one interaction. Reuse its provider
    ID with different content and verify the adapter fails closed and records
    a protocol error rather than replacing the visible request.
20. **Late answer after a new request:** Resolve or expire a request, then
    create another request (including a fixture that reuses the provider ID).
    Submit the old response and verify it cannot answer the new request.
21. **Deadline boundary race:** Race an allow submission against expiry.
    Verify one atomic outcome wins, an expired request can never be approved,
    and all subscribed clients converge on the same terminal state.
22. **Provider disconnect while pending:** Terminate the fake provider before
    answering. Verify the request becomes cancelled/uncertain, controls disable,
    no tool runs, and reconnect does not recreate or replay the request.
23. **Provider response write failure:** Inject a failure before delivery and
    another after simulated delivery but before acknowledgement. Verify the UI
    reports the distinct failure/uncertain states and no implicit retry occurs.
24. **Workbench restart:** Restart the server with a request pending. Verify a
    request is redisplayed only if the original provider adapter still owns a
    live answer channel; otherwise it is marked interrupted/uncertain and
    cannot be approved from stale persisted metadata.
25. **Mobile process death/backgrounding:** Background Android during a
    pending request, kill/reopen the app, and verify state comes from the live
    server, not a stale local approval button. Submit once and confirm it is
    correlated to the original session.
26. **Switch sessions while pending:** Navigate to another chat and submit an
    unrelated prompt. Verify the pending interaction remains attached to its
    original session and no answer is applied to the selected chat by mistake.
27. **Logout or access revocation:** Remove the user's authorization while a
    prompt is visible. Verify subsequent reads and decisions fail, no cached
    client can answer, and provider state follows the documented safe
    cancellation behavior.
28. **Private CLI limitation:** Start an ordinary private CLI not managed by
    Workbench and trigger a prompt. Verify Workbench does not show a fake
    actionable request or claim that remote approval is available; its normal
    terminal prompt remains authoritative.
29. **Shared CLI ownership conflict:** Cause the CLI and Workbench to attempt
    to own the same underlying interaction. Verify a single owner is selected
    before either can respond, the other sees the owner/status, and no duplicate
    command or tool execution occurs.
30. **Schema compatibility:** Run fixtures for every supported Codex app-server
    and Claude CLI version. Send an unknown method, enum, or added optional
    field; verify known safe fields still parse where allowed and unknown
    approval semantics fail closed with a visible unsupported-version/error
    state.
31. **Question answer boundaries:** Exercise required and optional fields,
    single/multi-select choices, empty answers, Unicode, multiline text, and
    values at/over configured size limits. Verify the provider receives only
    schema-valid values and rejected submissions preserve the user's draft.
32. **Untrusted display content:** Use fixture command names, questions, paths,
    and diffs containing HTML/script text, terminal escape sequences, newlines,
    bidi controls, and very long data. Verify clients render inert text, label
    truncation, and provide a safe way to inspect the full bounded payload.
33. **Concurrent burst and limit:** Generate more pending requests than the
    configured cap. Verify memory remains bounded, each accepted request is
    visible, rejected requests get an explicit safe outcome, and no request is
    silently lost.
34. **Delayed/out-of-order client events:** Deliver pending, resolved, and
    stale pending events out of order to a client. Verify revision/state rules
    keep the final state resolved and do not re-enable an old action.
35. **Turn cancellation and session deletion:** Cancel a turn or delete/archive
    its session while a request is pending. Verify the provider request is
    cancelled if supported, otherwise marked unresolved; no stale control can
    approve it afterward.
36. **Settings changed while pending:** Attempt to change provider, runtime,
    permission mode, sandbox, or project while an approval is pending. Verify
    the existing request remains bound to its original runtime/policy, or is
    explicitly cancelled before settings take effect; it must not inherit the
    new settings implicitly.
37. **Audit and privacy:** Inspect server/client logs and persisted interaction
    records after approvals and questions. Verify no credential, full
    environment, or unnecessary answer content is logged, while IDs and state
    transitions are sufficient to diagnose the request.

## Exit criteria

- **Capability truth:** A versioned provider/runtime matrix lists every
  supported interaction kind and response shape. Every unsupported kind or
  version produces a visible, non-actionable explanation; none is silently
  converted to an empty answer, decline, or approval.
- **Single-use decisions:** For any interaction ID, at most one terminal
  provider response is written. Duplicate, stale, cross-session, and concurrent
  submissions cannot cause a second side effect; clients converge on the same
  terminal state.
- **Fail-closed outcomes:** Timeout, disconnection, malformed input, unknown
  schema, access revocation, process restart, and ambiguous writes never result
  in an allow. Uncertain delivery is explicitly distinguishable from provider
  confirmation and is never retried automatically.
- **Correct correlation:** Interleaved notifications and multiple pending
  requests remain responsive and map to the right session, process generation,
  turn, and provider request ID. Waiting for a person never blocks the Codex
  reader or causes a lost notification.
- **Bounded operation:** Pending counts and payload sizes have documented
  limits; load tests show the broker stays within those limits and rejects
  overflow visibly without losing already accepted requests.
- **Authorization and privacy:** Negative tests prove session/user boundaries
  on every read and write. Provider payloads are not client-authoritative,
  rendered content is inert, and logs/storage meet the stated minimization
  policy.
- **Runtime continuity:** Codex native thread/settings and Claude CLI
  authentication/history remain intact for every enabled integration. SDK
  behavior is not used as evidence for CLI compatibility.
- **Client parity:** Web, Android, and TUI pass the same applicable state,
  decision, reconnect, stale-event, and question-answer scenarios. Accessibility
  and narrow-screen/keyboard checks pass on the supported platforms.
- **No regressions:** Existing bypass, read-only/plan modes, ordinary prompts,
  sandbox boundaries, Codex session switching, Claude history, and gateway
  behavior remain unchanged.
- **Release evidence:** Every supported provider version and client platform
  has a recorded manual result for the applicable cases above. Any skipped or
  unsupported case is documented with its limitation; the feature is not
  declared complete based only on unit tests.

## Current implementation and verification

Status recorded 2026-12-04. This is the implemented boundary, not a claim that
all manual exit criteria have passed.

| Runtime | Supported interactions | Conditions and explicit limits |
| --- | --- | --- |
| Workbench-managed Codex app-server | Command approval, file-change approval, scoped permission approval, structured user input, and supported MCP form elicitation. Legacy `execCommandApproval` and `applyPatchApproval` are normalized too. | The active app-server connection and matching thread/turn must own the request. The installed CLI here is `codex-cli 0.158.0`; there is no separate runtime version gate yet. Unknown or incomplete schemas are non-actionable and fail closed. Codex only asks structured questions in its Plan collaboration mode, which Workbench selects when the chat mode is `plan`. |
| Workbench-managed Claude Code CLI | One-request permission allow/deny through `--permission-prompt-tool`; structured single- and multi-select questions through the Workbench `ask_user_question` MCP tool. | Requires Claude Code `2.1.335+`, native CLI runtime, and default CLI arguments. The built-in `AskUserQuestion` is disabled and the appended system instruction directs Claude to the Workbench MCP substitute. This is not native-tool interception or Agent SDK behavior. Permission prompts are only enabled outside bypass mode; questions work in bypass mode too. Custom agent args and non-Workbench CLI processes do not get this integration. The helper uses a private `0600` config file; its short-lived broker token is not placed in process arguments. |
| IO Gateway/direct model request | None. | These requests do not own local CLI tool execution, so they do not produce actionable approval cards. |
| Private CLI process outside Workbench | None. | Workbench cannot observe or answer another process's TTY prompt. The CLI remains the response owner; no shared-process arbitration is claimed. |
| Web, Android, and TUI | Pending/resolved cards, per-request allow/deny/cancel, typed Codex and Claude answers, single/multi-select choices, “Other” text, reconnect/stale-state handling, and safe display of bounded details. | Clients do not decide provider support; the authenticated backend remains authoritative. |

The broker currently caps pending interactions at 64 globally and 8 per
session, provider request payloads at 128 KiB, questions/fields at 24, choices
at 48, display text at 8 KiB per value, and answers at 32 KiB. Claude's helper
also bounds bridge connections/prompts at 64 and MCP messages at 128 KiB.
Pending provider response channels are runtime-only: a server restart cannot
restore an answer channel, and persisted session history is not treated as
authority to approve a stale request.

On WebSocket subscription, the server queues the bounded pending-interaction
snapshot before replaying queued-prompt notifications. This keeps approval
cards and the snapshot-complete marker from being crowded out by prompt replay.

Codex provider request IDs are tracked per runtime response using a SHA-256
fingerprint of the method, request parameters, and file preview. An identical
replay is suppressed without creating another card or writing a second JSON-RPC
response. Reuse with changed content cancels the existing pending request with
a safe denial and publishes a visible, non-actionable request-ID conflict; a
terminal request ID cannot be reopened.

### Verification run

- `cargo test --locked -p iowb-server -- --quiet --test-threads=1`: 292 passed,
  including the max-capacity subscription snapshot regression and a real
  WebSocket regression that closes a socket immediately after its auth token is
  logged out. A separate token-isolation test confirms that revoking one token
  does not revoke another valid login for the same user. An earlier parallel
  run's readiness assertion failed once; it passed alone and the full serial run
  passed.
- `cargo test -p iowb-tui -- --quiet`: 167 passed, including keyboard approval,
  typed-answer, incomplete-review, and stale-event tests.
- `cargo test -p iowb-protocol -- --quiet`: 14 passed.
- `cargo test -p iowb-storage -- --quiet`: 36 passed, 2 ignored.
- `cargo test -p iowb-ui -- --quiet`: 24 passed after correcting stale shell,
  icon, and stylesheet cache versions. The CSS imports now use the same release
  version as `app.js`, the HTML shell, and the service worker.
- `cargo test --locked -p iowb-core interaction_tests -- --nocapture`: 21 passed,
  including replay suppression, conflicting ID reuse, pending limits, reconnect
  snapshot isolation, suppression of a second JSON-RPC response, the actual
  Claude `input` field shape, and fail-closed handling of an unknown Claude
  input schema. MCP string arrays without bounded enum choices are now rejected
  instead of exposing an actionable but impossible-to-answer form; boundary
  tests cover Unicode, multiline, optional/required answers, multi-select, and
  per-value and aggregate size limits;
  `cargo test --locked -p iowb-core claude_approval::tests -- --nocapture`: 8
  passed; `pending_approval_does_not_block_live_event_reader`: 1 passed.
- `cargo test --locked -p iowb-cli claude_permission_mcp_helper_is_hidden_but_parsable -- --nocapture`: 1 passed.
  A fake MCP client also completed initialize, tool discovery, a permission
  relay, delivery acknowledgment, and helper-start config cleanup.
- A reverse-order broker test resolves two pending Codex requests and confirms
  each response uses only its original provider request ID. The server drains
  queued subscription snapshots before processing buffered live events, and
  queues interaction snapshots before prompt replays; tests cover both stale
  event ordering and a saturated direct-event queue.
- Claude Code `2.1.335` was manually exercised through the real permission
  prompt-tool bridge in a disposable project: denying a harmless `touch` kept
  its marker absent; allowing a separate one-time `touch` created the marker
  exactly once, and the CLI continued the same native session ID. This proves
  a narrow live CLI allow/deny/resume path, not every supported CLI version or
  client platform. No destructive command or production project was used.
- Claude Code `2.1.336` completed a live Workbench question round-trip: the CLI
  called `mcp__workbench__ask_user_question`, received the answer `Blue`, and
  continued with that answer in the same CLI session. This validates the
  documented Workbench MCP substitute, not interception of Claude's native
  `AskUserQuestion` tool.
- `PLAYWRIGHT_MODULE=... CHROME_EXECUTABLE=... node --test
  crates/iowb-ui/tests/chat-interactions-browser.test.cjs`: 5 passed against
  Chromium, using synthetic provider events. Coverage includes inert markup,
  inspect-before-allow, stale-event protection, typed-answer draft preservation,
  incomplete-review controls, and keyboard denial without horizontal overflow
  at a 360 px viewport. Claude multi-select now uses a semantic fieldset, and
  the test asserts accessible names for each option and the “Other” choice
  before verifying the submitted answer shape.
- Android's `InteractionControllerTest` passed all 8 JVM tests, and the
  explicitly filtered `ChatInteractionCardTest` passed on the connected Android
  15 emulator (1 instrumentation test, version code `100050`). The ARM64
  release APK (version code `100051`) was signed with the requested key,
  verified against the installed certificate, installed, and launched. Its
  Gofile upload reports the same size and MD5 as the local artifact:
  https://gofile.io/d/iylRnVTB. The full Kotlin
  shared suite is not green: 21 existing chat,
  recovery, and state tests failed in a 589-test run; the focused approval
  controller test passes separately. The complete connected instrumentation
  suite is also not green: existing Mermaid gesture tests reproducibly fail
  when Android rejects injected touch events as targeting a window owned by
  another UID; one gateway-device test also failed during the full run.
  `WorkspaceWebSocketIntegrationTest` was skipped because no test server URL
  was configured.
- The new mobile persistence regression confirms pending request details and
  typed-answer drafts are not written to the persisted chat cache. After
  process restart, an authoritative server `InteractionRequired` event is
  required to restore an actionable card; the focused controller suite passes.
- The latest serial full `iowb-core` run had 224 passed and one failure in
  `codex_context_limit_toggle_controls_preflight_and_existing_recovery`; it
  also fails when run alone and is outside this approval feature. A prior full
  run timed out in `claude_streaming_cli_delivers_and_acknowledges_active_steer`,
  which passed when isolated. Do not treat the full core suite as green.
- Transition audit logs record interaction/session IDs, provider, kind, action,
  and state without recording answer contents. A captured-tracing test now runs
  the Codex stderr diagnostic logger and confirms provider-supplied token and
  answer text are absent. It does not yet capture every server/client log sink.
- Aborting a live run now removes its pending interactions before signaling the
  runtime to stop, sends a provider-specific safe denial/error, publishes
  cancelled state, and rejects new interaction requests while shutdown is in
  progress. A decision is also rejected immediately after the run enters its
  stopping state, before cleanup removes the pending card. Regression tests
  verify a stale Codex allow cannot reach the provider and a cancelled Claude
  question receives no fabricated answer. The HTTP session-delete path itself
  has not been exercised live.
- A one-off Chromium run at 360 px rendered and inspected an 8,192-character
  bounded command, confirmed no horizontal overflow, and submitted denial.
  The focused TUI pagination test also confirms the whole detail payload must
  be reviewed before allowing. Long-payload inspection is still missing on a
  live Android screen.
- Focused reruns passed: 27 core broker interaction tests, 38 Codex app-server
  tests, 12 Claude approval tests, 292 server tests, 5 browser interaction
  tests, the targeted Android shared controller suite, and the long-detail TUI
  test. The complete core/TUI/Android suites retain unrelated failures already
  listed above.
- `cargo fmt --all -- --check` reports formatting differences already present
  in other modified worktree files and an older adjacent broker test. New code
  was checked and formatted without mass-formatting unrelated changes.

### Manual acceptance case ledger

`PASS` means the safety property was exercised with a fake provider or synthetic
events and the relevant client tests. It does not imply a live model request or
every client/version combination. `PARTIAL` records a specific missing end-to-end
check; `UNSUPPORTED` and `N/A` are intentional capability boundaries, not passes.

Latest check on 2026-12-05: `codex login status` reported ChatGPT login, but a
no-tools request through the default native route failed with HTTP 401
(`workspace routing discovery unauthorized`). The explicit `iowb_gateway`
route with `cod:gpt-5.6-luna` returned `READY`; this was a CLI-only smoke test,
not an approval interaction or a Workbench-managed session. Port 18137 still
uses the fake Codex provider, so its successful replies are fixture evidence.
No authentication files were changed. Android emulator-5558 is online, but its
launcher has an active ANR dialog; no UI acceptance case was run against it.

| Case | Result | Evidence and remaining limit |
| --- | --- | --- |
| 1. Codex deny | PARTIAL | Fake app-server response mapping plus Web/TUI denial controls pass; no live Codex command marker run through Workbench. A separate direct CLI default-model request returned HTTP 401; the successful gateway smoke did not request tools. |
| 2. Codex allow once | PARTIAL | Single-use response and stale-decision checks pass; no live command executed exactly once through Workbench. The gateway `READY` smoke is not approval evidence. |
| 3. File-change approval | PARTIAL | Preview validation and inspect-before-allow UI pass; no live provider applied a real fixture diff through Workbench. A separate direct CLI default-model request returned HTTP 401. |
| 4. Scoped permission | PARTIAL | Response echoes only the requested turn-scoped profile; no live Codex permission request through Workbench. A separate direct CLI default-model request returned HTTP 401. |
| 5. Codex structured question | PASS | Exact provider answer shape, validation, draft retention, and Web/Android/TUI controls exercised with fixtures. |
| 6. MCP elicitation | PARTIAL | Form schema and response validation pass; no separate live MCP server/client acceptance session. |
| 7. Event-loop responsiveness | PASS | Fake app-server approval remains pending while live notifications continue; original request ID is preserved. |
| 8. Claude permission prompt | PASS, LIMITED | Live Claude Code `2.1.335` deny/allow and same native session continuation passed in a disposable project; not repeated on installed `2.1.336`. |
| 9. Claude user question | PASS, LIVE CLI / MCP SUBSTITUTE | Claude Code `2.1.336` called `mcp__workbench__ask_user_question`, received `Blue`, and completed the same CLI session. This is not native `AskUserQuestion` interception. |
| 10. Shared CLI and Workbench | PARTIAL | Managed Codex app-server response path and atomic broker decision pass; no live CLI-plus-Workbench arbitration run. A separate direct CLI default-model request returned HTTP 401; direct gateway smoke does not exercise Workbench ownership. |
| 11. Multiple Workbench clients | PARTIAL | Two authenticated live WebSocket clients both received one request and raced allow/deny; one decision won, the other was rejected, and the fixture provider received exactly one response. Actual simultaneous Web and Android app clients remain untested. |
| 12. Reconnect while pending | PASS, FIXTURE | Pending snapshots restore only live, owner-scoped requests; mobile controller restores from authoritative server events. |
| 13. Expired or lost request | PASS, LOST-PROVIDER / EXPIRY N/A | Provider loss becomes non-actionable and is never retried in tests. No supported adapter supplies a meaningful interaction deadline, so expiry is intentionally not configured. |
| 14. Cross-session isolation | PASS | Broker owner/session checks and WebSocket user/session filtering reject foreign reads and decisions. |
| 15. Protocol tampering | PASS | Unsupported actions, wrong owner/session, malformed schema, stale IDs, and invalid answers fail closed in tests. |
| 16. Mode/runtime regression | PASS, FIXTURE | Bypass, plan/read-only, Claude bridge eligibility, and gateway routing checks pass without model calls. |
| 17. Client usability | PARTIAL | Web long-command review/denial at 360 px and TUI long-detail pagination pass; Android accessible short-card controls pass, but long-payload review has not been checked on a live Android screen. The isolated emulator currently shows a launcher ANR. |
| 18. Multiple requests in one turn | PASS | Reverse-order requests resolve only their original provider IDs. |
| 19. Duplicate provider notification | PASS | Identical notifications deduplicate; changed-content ID reuse fails closed and cannot replace the original. |
| 20. Late answer after new request | PASS | Terminal provider IDs cannot reopen; stale client events cannot restore actionable state. |
| 21. Deadline boundary race | N/A | No configured deadline is available from the supported Codex/Claude interaction adapters; the design exposes expiry only when a runtime provides a meaningful deadline. |
| 22. Provider disconnect while pending | PASS | Codex/Claude disconnect paths become non-actionable and are not recreated or retried. |
| 23. Provider response write failure | PASS, SIMULATED | Closed-before-send and failed/ambiguous post-send acknowledgements become uncertain; automatic retry is suppressed. |
| 24. Workbench restart | PASS, LIVE WORKBENCH + FIXTURE | Restarted the disposable server while a fake Codex app-server request was pending. The client disconnected, the session recovered inactive, and a fresh subscription returned an empty pending-interaction snapshot; no stale answer was replayed. |
| 25. Mobile process death | PARTIAL | JVM persistence test proves pending details/drafts are not restored as actionable; no Android kill/reopen with a live server request. Emulator-5558 responds to ADB but currently has a launcher ANR dialog, so no process-death test was attempted; emulator-5554 was left untouched. |
| 26. Switch sessions while pending | PARTIAL | Live authenticated WebSocket switching excludes the pending request from the other session and restores it when the original session is reselected. Actual UI navigation plus unrelated prompt submission remains untested. |
| 27. Logout/access revocation | PASS | Live WebSocket logout/revocation test closes access; revoked tokens cannot resolve approval actions. |
| 28. Private CLI limitation | UNSUPPORTED BY DESIGN | Workbench does not manage a private terminal process and offers no remote approval control for it. |
| 29. Shared CLI ownership conflict | UNSUPPORTED BY DESIGN | No shared ownership is claimed for a private unmanaged CLI; only its own terminal remains authoritative. |
| 30. Schema compatibility | PARTIAL | Unknown methods/input shapes fail closed; only Codex CLI `0.158.0` and Claude Code `2.1.336` are installed/tested here. No historical or newer-version compatibility matrix was run. |
| 31. Question answer boundaries | PASS | Required/optional, blank, Unicode, multiline, exact/over text limits, multi-select choices, duplicates, and aggregate limits pass fixture tests. |
| 32. Untrusted display content | PASS, FIXTURE | Script markup stays inert; ANSI/control/bidi and oversized data are scrubbed, truncated, or made non-actionable. |
| 33. Concurrent burst and limit | PASS, LIVE WORKBENCH + FIXTURE | A fixture app-server sent nine requests against the eight-per-session cap. Eight remained actionable, the ninth appeared as unsupported with a visible denial reason, and the provider logged a decline for request 109; deletion safely declined the remaining eight. |
| 34. Delayed/out-of-order events | PASS | Revision/state rules prevent stale pending events from reopening resolved cards across clients. |
| 35. Cancel/delete while pending | PASS, LIVE WORKBENCH + FIXTURE | Deleted a session over HTTP while its fake Codex approval was pending. The provider logged the correlated decline before deletion returned HTTP 200; stale decisions remain rejected by broker tests. |
| 36. Settings changed while pending | PASS, LIVE WORKBENCH + FIXTURE | Changed the temporary Codex permission setting while an approval was pending, then denied it. The original request received one confirmed decline; the temporary setting was restored afterward. |
| 37. Audit and privacy | PASS, LIVE WORKBENCH + FIXTURE | Answered a synthetic MCP form with a unique marker. The marker was absent from WebSocket events, captured server logs, and the disposable database; the fake provider log recorded only answer keys. |

### Not yet accepted

- Cases marked `PARTIAL` still need the exact end-to-end runs listed in the
  ledger; fixture coverage is not a substitute. In particular, actual Codex
  command/file/permission execution, a separate live MCP server/client,
  simultaneous Web and Android app clients, Android kill/reopen with a live
  request, UI-level session switching with an unrelated prompt, long-payload
  review on Android, and a provider-version compatibility matrix remain open.
  The Codex CLI reports a logged-in ChatGPT account, but its default native
  request route returned HTTP 401; the separate `iowb_gateway` model smoke
  succeeded but cannot substitute for a Workbench approval run. No auth files
  were changed.
- Case 21 is not applicable until a supported provider exposes a meaningful
  interaction deadline. Do not invent a local expiry and present it as provider
  cancellation.
- Case 9 is supported only through the live-tested Workbench MCP question
  substitute, not native Claude `AskUserQuestion` interception. Cases 28–29
  remain explicit capability limitations. Case 30 also remains incomplete until
  a provider version matrix is exercised.
- The active Android app process was deliberately left untouched. Emulator-5558
  remains ADB-reachable but shows a launcher ANR under host memory pressure, so
  Android process-death and live mobile UI cases still need a stable isolated
  device.
- The full Android instrumentation suite and the full core suite still have
  unrelated failures listed above. The full Kotlin shared suite also has 21
  unrelated chat/recovery/state failures; targeted approval tests pass. The
  release-evidence exit criterion is therefore not met; do not describe the
  complete manual matrix as passed.

## References

- [Codex app-server protocol](https://learn.chatgpt.com/docs/app-server)
- [Claude Code CLI reference](https://code.claude.com/docs/en/cli-reference)
- [Claude Agent SDK: handling user input](https://platform.claude.com/docs/en/agent-sdk/user-input)
