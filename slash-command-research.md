# Slash-command research for io-workbench mobile

Research date: 2026-11-20. Scope: native mobile UX and the backend necessary to execute Claude Code and Codex commands correctly. No application implementation, provider/model requests, APK build, or deployment was performed for this research.

## Executive conclusion

Implement a **provider-aware command catalog and dispatcher**, not an autocomplete list that forwards every `/word` as chat text.

The strongest references for this project are:

1. **T3 Code**: workspace-scoped capabilities, native-mobile command selection, and different Claude/Codex execution adapters.
2. **Happy**: typed command descriptors, a dedicated invocation API, catalog invalidation, and explicit busy/unknown-command handling.
3. **HAPI**: Kotlin autocomplete, session metadata plus host-side discovery, and explicit Codex command translation.
4. **Vibe Kanban**: Rust provider adapters and native Codex app-server operations.

Importantly, Workbench already implements native Codex compaction. Its `/compact` command should call that existing operation, not start another compaction implementation or ask the model to summarize.

## Method and boundaries

I cloned and inspected the relevant discovery, composer, transport, execution, and result paths in nine competitor projects. I also inspected the separate Happy Agent runtime and upstream Codex source. This is a targeted source audit, not a claim to have read every file or run every competitor.

The revisions below are the checked-out snapshots, not floating `main` references. Source links throughout this report pin the complete commit IDs.

| Project | Repository | Reviewed revision | Relevance | Root license observed |
| --- | --- | --- | --- | --- |
| Happy | [slopus/happy](https://github.com/slopus/happy) | `8eca0f14ee88` | Native Android/iOS and original Claude/Codex CLI bridge | MIT |
| Happy Agent, supporting runtime | [slopus/happy-agent](https://github.com/slopus/happy-agent) | `cf4455fb3d37` | Current module-owned command API used by Happy mobile | See repository/component licenses before reuse |
| HAPI | [tiann/hapi](https://github.com/tiann/hapi) | `6cbefbb619ab` | Native Kotlin app and remote CLI orchestration | AGPL-3.0 |
| CloudCLI / Claude Code UI | [siteboon/claudecodeui](https://github.com/siteboon/claudecodeui) | `b6959148ec00` | Remote multi-provider UI with command and skill discovery | AGPL-3.0 |
| Opcode | [winfunc/opcode](https://github.com/winfunc/opcode) | `c24004d3bbc9` | Rust/Tauri Claude wrapper and custom-command management | AGPL-3.0 |
| Crystal | [stravu/crystal](https://github.com/stravu/crystal) | `1e18e0bc9812` | Parallel Claude/Codex sessions; older Claude slash implementation | MIT |
| CodePilot | [op7418/CodePilot](https://github.com/op7418/CodePilot) | `1ae6d76de699` | SDK capabilities and explicit command/skill UI types | Business Source License 1.1 |
| T3 Code | [pingdotgg/t3code](https://github.com/pingdotgg/t3code) | `3ea709e8bd95` | Native mobile, desktop, and provider adapters | MIT |
| Vibe Kanban | [BloopAI/vibe-kanban](https://github.com/BloopAI/vibe-kanban) | `3f095f0186f6` | Rust executors and Claude/Codex discovery | Apache-2.0 |
| OpenCode | [anomalyco/opencode](https://github.com/anomalyco/opencode) | `789f310a4afb` | Adjacent competitor: owns its command engine, not a CLI-wrapper compatibility layer | MIT |

Crystal's README says it has become Nimbalyst; the public Crystal snapshot is an older architectural reference, not evidence of current Nimbalyst internals. OpenCode is included as a registry-design comparison, not evidence that Claude/Codex terminal commands are portable. This is a curated comparison, not an exhaustive competitor census.

License observation is not permission to copy implementations. In particular, do not paste AGPL or BSL code into Workbench without reviewing the applicable obligations. The recommendations below describe architecture rather than copied code.

## First distinction: four different things use `/`

| Kind | Examples | Correct execution owner |
| --- | --- | --- |
| App action | Open model picker, show help, start a fresh chat | Mobile/controller or Workbench session API |
| Provider session operation | Compact native context, inspect provider state | Provider-specific CLI/SDK/app-server adapter |
| Skill or custom prompt | Claude `/plugin:review`; Codex skill selection or legacy `/prompts:draftpr` | Native skill invocation or provider-specific prompt expansion |
| Terminal-only UI action | Theme, terminal setup, terminal exit | Not automatically available in a mobile/headless session |

The same spelling can belong to different owners. `/clear` can mean reset context, create a new native thread, clear a terminal, or delete an app's database messages. These are not interchangeable.

### Official provider baseline

**Codex:** the terminal has its own command enum and dispatcher. For example, `/model` opens a TUI picker; `/compact` triggers a compaction operation. The `codex exec` entry point instead constructs text input for a user turn. Sending `/model` to `codex exec --json` therefore does not invoke that picker. App-server exposes structured operations, including `thread/compact/start`, `skills/list`, and typed skill input. `skills/changed` is an invalidation signal. Legacy custom prompts are now documented as deprecated in favor of skills.

Sources: [official command documentation](https://learn.chatgpt.com/docs/developer-commands), [official app-server documentation](https://learn.chatgpt.com/docs/app-server), [official custom-prompt documentation](https://learn.chatgpt.com/docs/custom-prompts), [TUI dispatcher](https://github.com/openai/codex/blob/e787cf7024fa66e4ec26c6c2ba9c122e045dedb9/codex-rs/tui/src/chatwidget/slash_dispatch.rs#L332), [headless text input](https://github.com/openai/codex/blob/e787cf7024fa66e4ec26c6c2ba9c122e045dedb9/codex-rs/exec/src/lib.rs#L1068).

**Claude:** commands that work without an interactive terminal can be dispatched through the SDK as leading slash prompts. The actual `system/init.slash_commands` list is the primary session-level availability signal; it mixes built-ins, bundled skills, user skills, legacy command files, and potentially MCP prompts. Terminal-only built-ins are not universally available. Current documentation says an unknown, non-built-in slash name may become an ordinary model turn rather than a hard command error. That makes blindly forwarding unknown commands particularly undesirable.

Claude custom commands and skills also have native frontmatter, invocation restrictions, substitutions, namespaces, and dynamic-context semantics. Do not replace these with a shared, simplified Markdown expander intended for Codex.

Sources: [official Claude SDK commands and skills](https://code.claude.com/docs/en/agent-sdk/skills#commands-in-agent-sdk-sessions), [official Claude skills](https://code.claude.com/docs/en/skills).

Locally installed versions observed during research: Claude Code `2.1.329`; Codex CLI `0.158.0`. These are not necessarily identical to every reviewed competitor's bundled SDK or upstream HEAD. Capability probing and version-aware fallbacks are necessary; documentation alone is not a runtime compatibility test.

## 1. Happy

Happy has **two distinct paths**, which should not be confused.

### Current Happy Agent mode

- The agent runtime builds a per-agent catalog from module contributors. Descriptors include `name`, `description`, `hasArguments`, and `kind`; skills and compaction are different kinds.
- The Kotlin client groups ordinary commands before skills. A draft must match an offered leading command; pasted paths are not automatically treated as commands.
- Selecting an ordinary command invokes it; selecting a skill inserts `/name ` for additional instructions.
- Ordinary commands use `POST /v0/agents/:id/slash-commands/:name` with arguments, composer mode, and a mutation ID. The server refreshes and validates the catalog before dispatching to the owning module.
- Unknown commands return 404; a busy compaction returns 409. The mobile client reports these separately. Catalog fingerprints suppress redundant updates and drive `slash_commands.updated` events.
- Skills are deliberately sent as user messages with an explicit skill-read request, rather than pretending that every command is a native CLI management operation.

### Original Claude/Codex CLI bridge

- Claude initialization metadata supplies slash-command and skill names. `/compact` and `/clear` get isolated queue treatment; remote `/mcp` and `/skills` are answered using captured metadata.
- Codex skill names are discovered from filesystem roots, including plugin caches. The original runner explicitly handles operations such as clear and goal; its normal turn path still sends text to Codex.

**Critical assessment:** the modern typed API is an excellent design reference, but it represents Happy Agent's module-owned surface, not automatic one-to-one support for all Claude/Codex terminal commands. Likewise, an item in the legacy mobile defaults is not proof that each provider transport implements it natively.

Source trail: [Android descriptor and parser](https://github.com/slopus/happy/blob/8eca0f14ee8833663baa95aab33f57318e35de5e/packages/happy-android/app/src/main/kotlin/com/slopus/happy/conversation/SlashCommands.kt#L17), [Android execution](https://github.com/slopus/happy/blob/8eca0f14ee8833663baa95aab33f57318e35de5e/packages/happy-android/app/src/main/kotlin/com/slopus/happy/conversation/Conversation.kt#L1013), [runtime registry and validation](https://github.com/slopus/happy-agent/blob/cf4455fb3d37b1a084c47016ba9469adbf923d11/packages/happy-agent-modules/sources/slashCommands/SlashCommandsModule.ts#L68), [API dispatch and mutation ID](https://github.com/slopus/happy-agent/blob/cf4455fb3d37b1a084c47016ba9469adbf923d11/packages/happy-agent-modules/sources/api/ApiModule.ts#L5567), [original Claude bridge](https://github.com/slopus/happy/blob/8eca0f14ee8833663baa95aab33f57318e35de5e/packages/happy-cli/src/claude/runClaude.ts#L774), [original Codex turn path](https://github.com/slopus/happy/blob/8eca0f14ee8833663baa95aab33f57318e35de5e/packages/happy-cli/src/codex/runCodex.ts#L905).

## 2. HAPI

- Commands come from session metadata, provider-specific built-in definitions, and host-side filesystem discovery. The scanner reads user, plugin, and project command files; project definitions override same-name global entries.
- A session-scoped HTTP request reaches the host through RPC. The phone does not scan its own filesystem for commands installed on the remote machine.
- Claude discovery captures `system/init` metadata and classifies command names separately from skills. Its probe runs a minimal query and aborts after initialization.
- Native Kotlin autocomplete merges metadata names with richer fetched descriptors, deduplicates case-insensitively, and ranks exact, prefix, then substring matches. A tap inserts `/name `; it does not immediately execute arbitrary text.
- Codex has an explicit resolver with results such as handled, replacement text, settings updates, and goal operations. The shared-thread runner maps `/compact` to `thread/compact/start` and `/clear` or `/new` to creation of a new conversation.
- Known unsupported Codex terminal commands get explanatory messages rather than being passed to the model. Custom Codex prompt files are expanded into content plus appended user arguments.
- Claude clear/compact use dedicated queue and result handling; compact summaries/boundaries are treated separately from ordinary reply text.

**Critical assessment:** strong reference for native Kotlin and explicit routing. However, its custom Codex command expansion is not full Codex placeholder parity: the reviewed resolver appends `User arguments:` rather than reproducing all native substitutions. The unsupported-command set is finite; unknown commands can still pass through. Its Android composer explicitly defers the separate `$` skill-mention surface, so web and Android capability presentation are not identical.

Source trail: [Kotlin merge/filter/parser](https://github.com/tiann/hapi/blob/6cbefbb619ab4a3270a0ecbd2c070e589ece1409/android/app/src/main/kotlin/app/hapi/companion/feature/chat/composer/SlashCommands.kt#L13), [host command discovery](https://github.com/tiann/hapi/blob/6cbefbb619ab4a3270a0ecbd2c070e589ece1409/cli/src/modules/common/slashCommands.ts#L58), [Claude native catalog extraction](https://github.com/tiann/hapi/blob/6cbefbb619ab4a3270a0ecbd2c070e589ece1409/cli/src/claude/sdk/metadataExtractor.ts#L50), [Codex resolver](https://github.com/tiann/hapi/blob/6cbefbb619ab4a3270a0ecbd2c070e589ece1409/cli/src/codex/utils/slashCommands.ts#L67), [native Codex operations](https://github.com/tiann/hapi/blob/6cbefbb619ab4a3270a0ecbd2c070e589ece1409/cli/src/codex/shared/root.ts#L856).

## 3. CloudCLI / Claude Code UI

- The client combines app built-ins, provider skill discovery, and custom Markdown commands. A shared hook supplies both the composer and settings command lists.
- Claude skills use `/` invocation; its plugin discovery considers enabled plugins. Codex skills use `$`, with several repository, user, system, and admin search roots.
- The composer filters namespaced prefixes and tracks per-project usage to surface frequently used commands.
- Skills are inserted into the composer for native submission. Non-skill commands use `/api/commands/execute`.
- That endpoint executes app-owned handlers for commands such as help, models, cost, settings, and clear. `/clear` routes to the app's clear-context callback rather than simply submitting the word to the CLI.
- Custom command files are read under allowed `.claude/commands` directories, have frontmatter removed, and receive a one-pass `$ARGUMENTS` / positional substitution. The returned content goes through the normal send path.
- The custom-command endpoint flags file includes and bash-like content; it explicitly does not execute those shell snippets itself.

**Critical assessment:** useful separation of app actions, skills, and templates, but this is **its own command system**, not complete native CLI parity. Custom-command discovery remains Claude-directory-centric even in a multi-provider app. Whitespace-split positional arguments and a limited substitution engine do not reproduce all native quoting/frontmatter/dynamic-context behavior. The execution path's lexical path check should not be copied as a complete symlink-safe security boundary.

Source trail: [shared catalog](https://github.com/siteboon/claudecodeui/blob/b6959148ec006f258d737e72bb630ff2e5e84672/src/shared/hooks/useProjectSlashCommands.ts#L78), [composer selection and ranking](https://github.com/siteboon/claudecodeui/blob/b6959148ec006f258d737e72bb630ff2e5e84672/src/modules/chat/hooks/useSlashCommands.ts#L39), [server discovery and execution](https://github.com/siteboon/claudecodeui/blob/b6959148ec006f258d737e72bb630ff2e5e84672/server/modules/commands/commands.routes.ts#L480), [composer result dispatch](https://github.com/siteboon/claudecodeui/blob/b6959148ec006f258d737e72bb630ff2e5e84672/src/modules/chat/hooks/useChatComposerState.ts#L527), [Codex skill roots](https://github.com/siteboon/claudecodeui/blob/b6959148ec006f258d737e72bb630ff2e5e84672/server/modules/providers/list/codex/codex-skills.provider.ts#L16).

## 4. Opcode

- A Rust/Tauri backend recursively scans project and user `.claude/commands` Markdown files.
- It extracts frontmatter and builds colon-separated namespaces from nested directories. Descriptors include allowed tools and whether the body contains arguments, shell snippets, or file references.
- It adds three static default entries: `/add-dir`, `/init`, and `/review`.
- A picker separates custom/default commands, supports name/description search and keyboard navigation, and loads the filesystem list when opened.
- Selection inserts the command text and leaves space for arguments. The normal session launcher submits the raw prompt through `claude -p ... --output-format stream-json`.
- It also offers command-file create/edit/delete management.

**Critical assessment:** a useful Rust metadata/editor reference, but the reviewed slash system is Claude-specific and mostly a file browser plus pass-through. It does not establish dynamic SDK capabilities or native Codex slash support. A static `/add-dir` menu item is not evidence that this interactive command works under its headless transport. The metadata flag for shell snippets is not a permission or execution boundary.

Source trail: [Rust discovery and management](https://github.com/winfunc/opcode/blob/c24004d3bbc910bd30b49d402daec254dac26ab2/src-tauri/src/commands/slash_commands.rs#L85), [picker](https://github.com/winfunc/opcode/blob/c24004d3bbc910bd30b49d402daec254dac26ab2/src/components/SlashCommandPicker.tsx#L87), [insertion](https://github.com/winfunc/opcode/blob/c24004d3bbc910bd30b49d402daec254dac26ab2/src/components/FloatingPromptInput.tsx#L588), [headless launch](https://github.com/winfunc/opcode/blob/c24004d3bbc910bd30b49d402daec254dac26ab2/src-tauri/src/commands/claude.rs#L1224).

## 5. Crystal

- Claude's `system/init.slash_commands` becomes the autocomplete catalog.
- The Claude panel finds an initialization message in its accumulated JSON messages and stores the names in browser local storage keyed by session.
- The shared autocomplete component reads that list, performs case-insensitive substring filtering, and inserts `/command` into the text.
- The Claude manager builds a streaming CLI invocation and uses native resume for continued sessions. Command interpretation is left to Claude rather than recreated in the autocomplete UI.

**Critical assessment:** the smallest useful dynamic-discovery pattern, but it depends on receiving an initialization message first. The panel uses the first matching init message, and the autocomplete catalog is names-only and locally cached; neither fresh command metadata nor invalidation is demonstrated by that flow. Although Crystal supports Codex sessions, I did not find an equivalent slash implementation in its Codex panel/manager paths. Do not assume Claude autocomplete implies Codex management-command parity.

Source trail: [Claude init capture and local-storage cache](https://github.com/stravu/crystal/blob/1e18e0bc981225f75b5226f82a300fa741970c6f/frontend/src/components/panels/claude/ClaudePanel.tsx#L43), [autocomplete discovery/filter/insertion](https://github.com/stravu/crystal/blob/1e18e0bc981225f75b5226f82a300fa741970c6f/frontend/src/components/FilePathAutocomplete.tsx#L183), [provider launch and resume](https://github.com/stravu/crystal/blob/1e18e0bc981225f75b5226f82a300fa741970c6f/main/src/services/panels/claude/claudeCodeManager.ts#L65).

## 6. CodePilot

- The composer combines static built-ins, `/api/skills` discovery, and initialization metadata. SDK-reported capabilities can filter filesystem entries and add commands not found on disk.
- Commands carry explicit kinds: `agent_skill`, `slash_command`, `sdk_command`, and `codepilot_command`.
- Help, clear, and cost execute immediately. Other commands become badges so the user can add context before sending.
- SDK/slash command badges send the slash syntax; an agent-skill badge asks the model to use a named skill; CodePilot-owned commands can expand to ordinary natural-language instructions.
- For example, its `/doctor` and `/terminal-setup` are prompt substitutions, not execution of the corresponding CLI management UI.
- A capability cache calls SDK control methods including `supportedCommands()` and is scoped by provider ID with a five-minute freshness window.
- It blocks immediate commands and command badges during streaming. `/compact` also has an application/runtime-policy-specific API branch, rather than one universal native behavior.

**Critical assessment:** good explicit typing, but some familiar command names are approximations. Its `/clear` actually deletes database messages and resets the SDK session ID. That behavior conflicts with preserving Workbench history and should not be copied. Also, a provider-scoped capability cache alone cannot establish that commands match every project/session with different plugins or cwd. Empty initialization arrays are not always treated as an authoritative empty catalog by the UI filter.

Source trail: [catalog and streaming gates](https://github.com/op7418/CodePilot/blob/1ae6d76de6993377dab961eacf04927babd99eb1/src/hooks/useSlashCommands.ts#L92), [command kinds and prompt substitutions](https://github.com/op7418/CodePilot/blob/1ae6d76de6993377dab961eacf04927babd99eb1/src/lib/constants/commands.ts#L11), [kind-specific submission](https://github.com/op7418/CodePilot/blob/1ae6d76de6993377dab961eacf04927babd99eb1/src/lib/message-input-logic.ts#L191), [SDK capability cache](https://github.com/op7418/CodePilot/blob/1ae6d76de6993377dab961eacf04927babd99eb1/src/lib/agent-sdk-capabilities.ts#L112), [destructive clear implementation](https://github.com/op7418/CodePilot/blob/1ae6d76de6993377dab961eacf04927babd99eb1/src/lib/db.ts#L4118).

## 7. T3 Code

- Provider snapshots distinguish commands from skills and include workspace-specific discovery state. Refresh logic tracks completeness, freshness, pending scans, and bounded retries.
- Claude capabilities come from SDK initialization, including descriptions and argument hints. Codex skills come from app-server `skills/list`; Codex's management-command list is a deliberately curated subset.
- Native mobile has its own command popover and selection logic, backed by the shared contracts rather than a desktop-only menu.
- `/model` opens the mobile picker. `/clear` uses an app-owned fresh-session action. Provider commands are offered at the start of a prompt, while skills get their own representation.
- Selection generally inserts text with a trailing space; app actions such as opening the model picker execute locally.
- The server's Codex adapter maps manual compaction to `thread/compact/start`. The Claude adapter invokes a `/compact` turn through its own session transport.
- Mobile queue delivery deliberately queues compaction instead of steering it into an active turn. Command IDs and socket-loss handling are part of delivery semantics.
- The web menu explicitly describes fresh-session clear as keeping earlier messages visible; the mobile menu also overrides provider clear with the app-owned action.

**Critical assessment:** the closest overall architecture reference for Workbench mobile. The important lesson is capability ownership and lifecycle, not copying its much larger orchestration framework. Its curated Codex commands still do not constitute the complete terminal menu, and native SDK methods/protocol behavior must be checked against Workbench's installed versions.

Source trail: [mobile catalog and selection](https://github.com/pingdotgg/t3code/blob/3ea709e8bd95ac784dc711ff68fac62bccedb0c4/apps/mobile/src/features/threads/use-composer-command-menu.ts#L108), [workspace cache/refresh](https://github.com/pingdotgg/t3code/blob/3ea709e8bd95ac784dc711ff68fac62bccedb0c4/packages/client-runtime/src/providerSkills.ts#L1), [Claude capability extraction](https://github.com/pingdotgg/t3code/blob/3ea709e8bd95ac784dc711ff68fac62bccedb0c4/apps/server/src/provider/ClaudeProvider.ts#L393), [Codex curated commands](https://github.com/pingdotgg/t3code/blob/3ea709e8bd95ac784dc711ff68fac62bccedb0c4/apps/server/src/provider/CodexProvider.ts#L1162), [Codex compaction adapter](https://github.com/pingdotgg/t3code/blob/3ea709e8bd95ac784dc711ff68fac62bccedb0c4/apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts#L8126), [mobile compaction queue](https://github.com/pingdotgg/t3code/blob/3ea709e8bd95ac784dc711ff68fac62bccedb0c4/apps/mobile/src/state/threadOutboxDelivery.ts#L971).

## 8. Vibe Kanban

- A shared Rust executor-discovery interface returns slash-command descriptors. The UI's Lexical typeahead inserts `/name `, supports asynchronous discovery, and refreshes results when the catalog arrives.
- Claude starts with a hardcoded subset, then launches a bounded discovery process using `claude -p ... /`, reads the init message, stops the process, and enriches descriptions from project/user/plugin Markdown files.
- Codex exposes a curated static list. A dedicated Rust enum parses supported management commands instead of treating the Codex terminal's menu as available over text input.
- `/compact` forks the stored Codex thread and calls app-server compaction on the fork. `/status` and `/mcp` query structured information and emit static replies. `/init` uses a purpose-built prompt with an existing-file safeguard. `/fast` reads/writes Codex configuration.
- Its prompt builder deliberately avoids prefixing slash invocations with ordinary workspace context. This protects the leading command token from being displaced by injected prose.

**Critical assessment:** useful Rust reference, but inspect both catalog and executor. The catalog advertises `/model`, while the reviewed Codex slash parser has no model variant; I did not find a corresponding frontend slash handler. That is an apparent advertisement/dispatch mismatch, not runtime-tested confirmation. Also, `/compact` parses optional instructions but its execution match ignores them. File-based description scanning is shallower than the full native Claude discovery semantics. Do not reproduce these gaps.

Source trail: [Claude discovery](https://github.com/BloopAI/vibe-kanban/blob/3f095f0186f6e68d67143d38b02da2238f6524d8/crates/executors/src/executors/claude/slash_commands.rs#L142), [Codex command catalog](https://github.com/BloopAI/vibe-kanban/blob/3f095f0186f6e68d67143d38b02da2238f6524d8/crates/executors/src/executors/codex.rs#L386), [Codex parser and execution](https://github.com/BloopAI/vibe-kanban/blob/3f095f0186f6e68d67143d38b02da2238f6524d8/crates/executors/src/executors/codex/slash_commands.rs#L28), [typeahead](https://github.com/BloopAI/vibe-kanban/blob/3f095f0186f6e68d67143d38b02da2238f6524d8/packages/ui/src/components/SlashCommandTypeaheadPlugin.tsx#L97), [slash-safe prompt construction](https://github.com/BloopAI/vibe-kanban/blob/3f095f0186f6e68d67143d38b02da2238f6524d8/packages/web-core/src/shared/lib/promptMessage.ts#L11).

## 9. OpenCode

- OpenCode owns its command engine. Its registry contains command descriptors and executable definitions; it exposes a command-list API and a separate session-command execution path.
- Contributions come from built-ins, configuration/Markdown command files, plugins, and MCP prompts. Registry changes publish update events.
- The configuration contributor supports positional/all-argument substitution, quoted arguments, shell interpolation, optional agent/model overrides, and subagent execution.
- MCP prompts become namespaced commands. Changes in MCP prompt availability trigger registry reloads.
- The TUI combines client-owned actions with server-owned commands. Server commands are sent as structured `session.command` requests, not undifferentiated chat text; some local commands run directly on selection.
- Missing registered commands and execution failures have explicit typed errors.

**Critical assessment:** clean registry/transport separation, but it is not a drop-in adapter for either requested CLI. Shell interpolation executes code on the host, so importing that feature would add a trust boundary, not just UI functionality. Workbench should delegate native Claude preprocessing where possible rather than reimplementing a new generic command language.

Source trail: [registry, updates, and typed errors](https://github.com/anomalyco/opencode/blob/789f310a4afb9ec0e173fedd60dd228eae00a695/packages/core/src/command.ts#L23), [Markdown/config execution and interpolation](https://github.com/anomalyco/opencode/blob/789f310a4afb9ec0e173fedd60dd228eae00a695/packages/core/src/config/plugin/command.ts#L49), [built-ins and MCP prompts](https://github.com/anomalyco/opencode/blob/789f310a4afb9ec0e173fedd60dd228eae00a695/packages/core/src/plugin/command.ts#L13), [structured TUI dispatch](https://github.com/anomalyco/opencode/blob/789f310a4afb9ec0e173fedd60dd228eae00a695/packages/tui/src/component/prompt/index.tsx#L1324).

## What Workbench already has

These findings change the implementation recommendation: this is not a greenfield command runtime.

| Existing path | Verified behavior | Implication |
| --- | --- | --- |
| `crates/iowb-core/src/core/agent_commands/command_resolution.rs:81` | Claude slash text is unchanged; Codex CLI fallback expands `/prompts:name` and converts some filesystem-discovered `/skill` names to `$skill` | Preserve compatibility, but do not mistake this for a full catalog/dispatcher |
| `crates/iowb-core/src/core/agent_commands/launch_arguments.rs:28` | Claude uses headless streaming; Codex CLI fallback uses `exec --json` | Command support must match transport, not the selected display label |
| `crates/iowb-core/src/core/agent_runtime/manager.rs:26` | Feature-gated Codex live app-server path runs before CLI command resolution | Put shared command routing before transport selection; otherwise fallback-only expansion misses live mode |
| `crates/iowb-core/src/core/agent_commands/launch_arguments.rs:316` | Live app-server is feature-gated and can be disabled by CLI argument/stdin overrides | Include effective runtime/configuration in capability decisions |
| `crates/iowb-core/src/core/app_state/compaction.rs:492` | Manual Codex compaction already has request-ID reuse, busy checks, durable operation state, and native thread lookup | Route Codex `/compact` here |
| `crates/iowb-core/src/codex_app_server/client.rs:71` | Existing compaction client initializes app-server, resumes the native thread, calls `thread/compact/start`, and waits for completion | No second Codex compaction backend is needed |
| `crates/iowb-server/src/server/recovery_and_routing.rs:275` | Existing `POST /api/sessions/{session_id}/compact` and separate compact-and-retry operation | Keep manual compaction distinct from failed-turn recovery |
| `apps/mobile/shared/src/commonMain/kotlin/io/workbench/mobile/shared/controller/chat.kt:1205` | `compactChatContext` already exposes Codex manual compaction and its state to mobile | Reuse this controller path, including idle/no-history/recovery guards |
| `crates/iowb-server/src/server/tools_and_compat.rs:228` | `/api/commands/run` delegates to a separately configured external commands integration | It is not already a native chat command catalog |
| `apps/mobile/androidApp/src/main/kotlin/io/workbench/mobile/ui/chat-screen.kt:504` | Native Android `EditText` composer persists drafts through a text watcher | Implement native suggestions here, not a web-only menu |
| `apps/mobile/androidApp/src/main/kotlin/io/workbench/mobile/ui/connection-and-notifications.kt:1574` | Normal send creates an optimistic user bubble before execution | Intercept app/control commands before normal-send preparation |

The reviewed Rust/mobile paths do not currently expose a shared provider-native command catalog. Claude normalization captures session/results but does not retain a `slash_commands` catalog or a dedicated compact-boundary command model. Those are targeted extension points, not reasons to replace the existing transcript system.

## Recommended Workbench mobile design

### 1. One catalog; explicit command ownership

Use a shared backend descriptor with an opaque ID, invocation spelling, description, argument hint, source/scope, provider/effective runtime, kind, session requirement, availability/reason, and busy policy. Suggested kinds: app action, native operation, skill, legacy prompt, unavailable terminal action.

The phone renders this catalog. The server revalidates the selected ID when executing; it does not trust a file path or command owner supplied by the phone.

Cache by actual host/user, effective CLI/provider, cwd/project, runtime/configuration, and relevant session capability revision. Invalidate on workspace, provider settings, plugins/skills, or native catalog changes. Distinguish unknown, loading, failed, and authoritatively empty catalogs.

### 2. Discovery must not require a first chat prompt

- Immediately offer app-owned actions whose implementation exists.
- Offer filesystem-discovered extensions as provisional candidates when native metadata is not yet available, honoring invocation restrictions and namespaces.
- Prefer actual Claude initialization/control metadata and Codex `skills/list` when supported by the configured runtime. Reuse capabilities from real sessions rather than spawning a probe on each `/` keystroke.
- Any explicit discovery process must be bounded, cancellable, and launched with the same cwd/environment/settings as execution. Do not silently send `hello` to a model to populate a menu. Startup can still run hooks or create local state even when aborted after init.
- Commands requiring context, such as compaction, remain unavailable in an empty chat. Do not manufacture a first message just to enable them.

### 3. Route by operation, not by a blanket slash rule

| Invocation | Recommended mobile behavior |
| --- | --- |
| `/help` | Show Workbench's supported command help, without a model request |
| `/model`, `/permissions` | Open/update existing app controls; label them as app-owned |
| `/new`, `/clear` | Explicit fresh-context/session operation that retains prior history; never delete chat rows implicitly |
| Codex `/compact` | Call existing `compactChatContext` / session compact API; do not send `/compact` as `exec` text |
| Claude `/compact [instructions]` | Run an actual native command against the established native Claude session, process command completion and compaction metadata, preserve visible history |
| Claude custom command/skill | Submit the native leading invocation with raw argument text; let Claude handle its native semantics |
| Codex skill | Prefer discovered native skill identity/path with app-server; preserve `$skill` support in the CLI fallback |
| Codex `/prompts:name` | Retain the existing legacy expansion with compatibility tests; prefer skills for new reusable workflows |
| Unsupported terminal-only command | Explain why it is unavailable; do not pretend to execute it |
| Unknown command-shaped token | Explain/offer literal-text send; do not silently spend a model turn. Pasted paths and ordinary slash prose must remain usable |

The first implementation should advertise only operations with verified handlers. Additional Codex commands such as status, MCP inspection, review, and goal can be added when their exact app-server/CLI semantics and result projection are implemented. A complete copy of either terminal menu is not an honest initial feature set.

Keep invocation routing above both Codex live app-server and CLI fallback branches. Do not prepend retrieved context, attachment prose, or app instructions before a native slash token; carry compatible attachments/context separately or reject unsupported combinations clearly.

### 4. Native composer behavior

- Show a small anchored native suggestion surface from the existing `EditText`, preserving its selection, IME state, and draft.
- Group app actions, provider operations, and skills/prompts; show source and argument hints.
- Tapping a prompt/skill inserts `/name ` and waits for Send. Tapping an app picker can open that picker. Destructive/reset actions need an explicit confirmation path.
- Restrict provider-command recognition to a valid leading invocation, with namespace and pasted-path tests. Do not treat every slash in a sentence or path as a command.
- Update the suggestion surface without rebuilding the transcript or jumping to latest. In an ongoing Claude session, opening or filtering commands must not recreate the chat list or undo the scroll-stability fixes.

### 5. Durable lifecycle and history

- Start with a conservative busy policy: informational/local picker actions can work during a run; context mutation waits for idle or an explicit queued operation. Never steer `/clear` or `/compact` into a normal active reply.
- Give side-effecting command requests stable IDs. Retrying after a network timeout must not compact/reset a session twice. Existing Codex compaction request IDs are a useful precedent.
- Keep command accepted, running, succeeded, failed, and unknown-outcome states distinct. A successful HTTP acknowledgment is not proof compaction finished.
- Project command results as explicit status/activity items, not fabricated assistant answers or normal prompt text injected into future context.
- Preserve all historical messages across command completion, reconnect, pagination, and app restart. A context boundary is not deletion. History deletion remains a separate explicit operation.
- Preserve native session identity unless the operation intentionally starts/forks a session, and persist any new native ID atomically with that operation.

```mermaid
flowchart TD
    Draft[Native mobile composer] --> Slash{Leading command token?}
    Slash -->|No| Chat[Existing normal chat send]
    Slash -->|Yes| Catalog[Load cached provider and workspace catalog]
    Catalog --> Pick[Filter and show native suggestions]
    Pick --> Choose{Command kind}
    Choose -->|App picker| Local[Open existing mobile control]
    Choose -->|Skill or prompt| Insert[Insert invocation and preserve raw arguments]
    Choose -->|Native operation| Invoke[Submit typed operation with stable request ID]
    Insert --> Send[User presses Send]
    Send --> Validate[Server resolves and revalidates command]
    Invoke --> Validate
    Validate --> Ready{Available and safe now?}
    Ready -->|No| Explain[Show unsupported or busy reason; retain draft]
    Ready -->|Yes| Provider{Effective provider and operation}
    Provider -->|Codex compact| Existing[Existing native compaction API]
    Provider -->|Claude native command| Claude[Native Claude command with correct resume ID]
    Provider -->|Skill or legacy prompt| Extension[Provider-specific invocation or expansion]
    Existing --> Events[Durable command lifecycle and result events]
    Claude --> Events
    Extension --> Events
    Events --> View[Update status without resetting transcript or scroll]
```

### Suggested implementation order

1. Add catalog/dispatch contracts and reuse app-owned model/help/new-session actions plus existing Codex compaction.
2. Retain Claude command metadata and implement native command results/boundaries without changing normal reply history behavior.
3. Add native-mobile suggestions and argument entry, with no web changes required.
4. Complete skill discovery and Codex live/fallback parity; add more native management commands only after dedicated handlers exist.
5. Run provider-specific integration and native-mobile tests before declaring compatibility.

## Validation required before shipping

This research does not claim those tests have passed. They are the acceptance criteria for implementation:

- An empty chat offers useful commands without issuing a model request or manufacturing history.
- Two projects with different commands/plugins do not share stale catalogs; a real empty catalog is not replaced by stale entries.
- Same-name app, built-in, project, user, and plugin commands have documented precedence and correct invocation IDs.
- Namespaced commands, Unicode arguments, quoted text, multiline arguments, dollars, and pasted absolute paths behave correctly.
- Native Claude compaction with instructions, no-op compaction, unsupported built-ins, and unknown-command behavior are tested against the installed CLI.
- Codex compaction calls the existing native API and never becomes ordinary `exec` prompt text; skills/templates work in both enabled live mode and CLI fallback.
- Starting, running, aborted, completed, failed, and disconnected operations retain correct IDs and do not execute twice after retries.
- Clear/new preserves history; compaction preserves visible history and pagination; reopening the app reconstructs command outcomes.
- Native Android tests cover selection, IME Enter, tap insertion, keyboard dismissal, ongoing-stream popup updates, and unchanged scroll position.
- Commands do not bypass provider permission rules. Any explicit permission relaxation remains a visible user choice.
- File discovery is bounded and honors real roots, symlinks, settings overrides, disabled plugins, and user-invocable restrictions. Merely listing commands never executes their shell snippets.

## Bottom line

Use **T3's capability separation**, **Happy's typed dispatch and invalidation**, **HAPI's Kotlin interaction**, and **Vibe Kanban's provider-specific Rust adapters**. Keep the implementation smaller than any of them by extending Workbench's existing compaction, runtime, controller, and history infrastructure.

Do not copy a static terminal menu, do not turn unavailable commands into vaguely similar prompts, and do not let `/clear` recreate the history-loss behavior this app has just fixed.
