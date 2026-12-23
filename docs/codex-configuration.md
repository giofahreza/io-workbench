# Codex model settings and token accounting

Native CLI Codex launches use the service user's base `$CODEX_HOME/config.toml`
(`~/.codex/config.toml` when `CODEX_HOME` is unset). With no selection, Workbench
does not load `default.config.toml` or a process-wide profile. An authenticated
user can select a profile in the mobile Agents settings; the choice is stored in
that user's `codex-settings` and applies only to Native CLI launches.

Profile files are named `NAME.config.toml` in the effective Codex home. Workbench
passes only these model settings from a selected profile: `model`,
`model_provider`, `model_reasoning_effort`, `model_reasoning_summary`,
`model_verbosity`, `service_tier`, `model_catalog_json`, `model_context_window`,
and `model_auto_compact_token_limit`. Provider definitions, credentials, MCP
servers, hooks, permissions, and other settings are not copied. The selected
provider must already exist in the base config. The profile list exposed to
mobile contains filenames without contents.

For IO Gateway Codex sessions, provider routing and credentials still come from
Workbench's gateway configuration. `IO_WORKBENCH_CODEX_PROFILE` remains an
optional process-wide model-default profile for IO Gateway; when unset, an
existing `default.config.toml` is used if present. Set it to an empty value to
disable that profile. Restart the server after changing the environment.

This imports these model defaults through explicit `-c` arguments for both
`codex exec` and `codex app-server`:

- `model`, `model_provider`, `model_catalog_json`
- `model_reasoning_effort`, `model_reasoning_summary`, `model_verbosity`
- `service_tier`, `model_context_window`, `model_auto_compact_token_limit`

The installed app-server does not accept `--profile`. This is a limited import
of model defaults, not a full profile merge: authentication, provider definitions,
MCP servers, hooks, permissions, and other profile settings are not copied.
Native provider definitions must already be available in Codex's base config.
Gateway authentication and provider routing continue to come from Workbench's
gateway settings. Custom `*_ARGS_JSON` launch templates retain full control of
their arguments and do not receive these defaults.

The provider credential referenced by the base config's `env_key` must be
available to the Workbench service process. For systemd, keep it in a protected
environment file owned by root, for example `/etc/io-workbench/io-workbench.env`
with mode `0600`, and add a service drop-in containing:

```ini
[Service]
EnvironmentFile=/etc/io-workbench/io-workbench.env
```

Reload systemd and restart the service after changing the drop-in. Do not put
the credential in Workbench settings, mobile storage, or the repository.

Chat selections for model, effort, and fast mode take precedence over profile
defaults. Live turns also pass these defaults through the thread and turn APIs
so saved resume settings do not silently override them.
Turning Thinking on preserves the selected Codex effort. When effort
is omitted, Codex uses its configured default. A model catalog can change tools
and instructions; new threads are the clearest way to compare a changed catalog,
since resumed threads retain their saved history and instructions.

App-server usage saved for a run sums its inference requests using changes in
the thread's cumulative counters. The previous thread total is subtracted on
resume, and repeated updates do not add usage twice. Usage observed before a
failure or interruption is retained. Missing resume baselines, legacy last-only
reports, and counter regressions are marked partial. Missing usage stays missing.
Existing historical usage rows are not recalculated.

Input totals already include cached input, and output totals already include
reasoning. Those subsets must not be added again when comparing token totals.
Corrected accounting may increase the usage shown by Workbench because the old
implementation retained only the last inference request of each turn.

These changes align settings and improve reporting. The token savings for a
particular workload still require a comparison with the same model, effort,
tools, instructions, and starting context. A process restart alone does not
establish a prompt-cache miss; app-server process lifetime is unchanged here.
