# Ostad redesign: provider-based storage and a model picker

Date: 2026-12-17
Status: approved 2026-12-17

## Intent and why

Ostad is a director CLI that launches coding agents ("shagreds": claude,
codex, vibe) against an OpenAI-compatible endpoint such as LiteLLM. Today it
stores one SQLite row per (profile, scope). The base URL and API key are
repeated for every agent scope, a "global" scope acts as a fallback, a
default-profile mechanism picks between profiles, and the setup wizard has
seven steps mirroring all of it. The user's verdict: the implementation is
messy and the CLI is complicated.

The redesign stores only providers. A provider is a named endpoint — base
URL plus API key (a LiteLLM instance, say). Models belong to a provider but
are not stored: when an agent is launched, ostad asks the provider for its
model listing and the user picks a model in a TUI. At launch ostad injects
whatever env vars and config files each agent needs.

## Goals

- One flat list of providers; each is a name, base URL, and API key.
- Profiles, scopes, the global fallback, and the default profile are gone.
- The model list is fetched live from the provider's OpenAI-compatible
  `/v1/models` endpoint. Nothing model-related is stored.
- `ostad call <agent>` presents a TUI: pick a provider (only when there is
  more than one), then pick a model, then the agent launches.
- All of ostad's state becomes one human-readable TOML file; SQLite goes.
- Context window comes from the model listing when the provider reports it
  (LiteLLM adds `max_input_tokens` / `max_tokens`). It feeds codex's
  `model_context_window`. There is no manual entry anymore.

## Non-goals

- No caching of model listings. A provider that is unreachable at pick time
  produces a clear error. Caching would mean storing model data, which is
  exactly what this redesign avoids.
- No migration of the old SQLite `configs` rows. Old data is discarded (one
  row exists today).
- No per-agent model mapping: the picked model serves whichever agent is
  being launched.
- No non-interactive or scripted selection. `call` always goes through the
  TUI. (My call — the user chose the TUI as the selection mechanism. If a
  scripting need appears later, `model=` override pairs can be added.)
- No automatic removal of the old `ostad.db` or old per-profile runtime
  directories. The new code simply never reads them; the user can delete
  them by hand.

## Constraints

- Rust, edition 2024. Existing dependencies stay: clap, ratatui, crossterm,
  ureq, toml, serde_json, anyhow, dirs. rusqlite is removed.
- The per-agent launch logic in `src/shagred.rs` is proven and stays:
  claude's seven env vars with trailing-`/v1` stripping and hijack-var
  removal; codex/vibe runtime `config.toml` files in isolated directories.
  Only its input type changes.
- API keys are stored in plaintext (as today) in a file with mode 0600, and
  are masked in every display via the existing `mask_api_key`.
- The TUIs need a TTY. Without one, fail fast with a clear error (the
  existing pattern in `cmd_setup`).

## Approaches

Two ways to build it were considered:

- **A. Keep SQLite, swap the tables.** A `providers` table replaces
  `configs`. Smallest diff, keeps the tested DB layer. Rejected: the whole
  state is three columns per provider locked in a binary file, and the
  complaint that started this was storage complexity.
- **B. One small TOML file (chosen).** All state lives in one readable,
  hand-editable file. No SQLite dependency. The TUI, launch, and listing
  code are untouched by the choice.

The user picked B and approved the two accompanying calls: old data is
discarded, and an unreachable provider means a clear error.

## Design

### Storage — `src/config.rs` (replaces `src/db.rs`)

Path: `$XDG_CONFIG_HOME/ostad/config.toml`, resolved through the existing
`dirs::config_dir()` logic, so `~/.config/ostad/config.toml` by default.
Created with mode 0600.

Format:

```toml
[[provider]]
name     = "litellm-local"
base_url = "http://192.168.0.166:2023/litellm/v1"
api_key  = "sk-…"
```

The module exposes load/save over a `Config { providers: Vec<Provider> }`
type with `Provider { name, base_url, api_key }` (exact API is the builder's
call). Writes go through a temp file plus rename so a crash mid-write cannot
corrupt the file. Provider names are unique; saving a provider whose name
already exists updates that row, matching the old wizard's edit behaviour.

Provider names are trimmed and must be non-empty, but may not contain `/`
or a `..` path segment. A name becomes a runtime directory name and the CLI
argument for `ostad remove`, so separators and traversal would break both;
spaces and unicode stay allowed. (My call, settled during the builder
review — the doc previously stated uniqueness but no format rule.)

The old `ostad.db` and `runtime/<profile>/…` directories are ignored by the
new code and left on disk.

### CLI — `src/cli.rs`

- `ostad setup` — wizard to add or update a provider.
- `ostad list` — provider table: NAME, BASE URL, API KEY (masked). No
  filter arguments; profiles no longer exist.
- `ostad call <agent> [-- args…]` — the agent is a positional argument
  instead of `shagred=<name>` pairs. Arguments after `--` forward verbatim
  to the agent binary, as today.
- `ostad remove <name>` — delete a provider. (My call: keeps the CLI
  self-contained instead of requiring hand-edits to the TOML. Errors when
  the name is unknown.)

The KEY=VALUE pair parsing, `ostad default`, and profile filtering all go
away.

### Launch flow — `ostad call <agent>`

1. Validate the agent is known (claude / codex / vibe).
2. Load providers. None exist → error pointing at `ostad setup`.
3. More than one provider → TUI step to pick one. Exactly one → skipped.
4. Fetch the model listing from the provider, using the existing
   `models_url` convention (`/v1/models`, or `/models` when the base URL
   already ends in `/v1`). Failure → clear error naming the URL and the
   cause; no picker appears.
5. TUI step listing model ids, with the context window shown beside the id
   when the listing reports one (e.g. `qwen4-30b   1048576 ctx`). An empty
   listing is an error, not an empty picker.
6. Build a launch spec (provider + model + optional context window) and
   call `shagred::prepare`.
7. Spawn the agent with inherited stdio and exit-code passthrough (the
   existing runner is unchanged).

Non-TTY stdin fails fast before any TUI starts.

### Model listing — `src/endpoint.rs`

`max_input_tokens` is replaced by `list_models(base_url, api_key)`
returning `Vec<ModelInfo>` where `ModelInfo { id: String, context_window:
Option<i64> }`, parsed from `data[].id` plus `data[].max_input_tokens` /
`data[].max_tokens`. Unlike the old best-effort API that swallowed every
problem into `None`, this one returns real errors (unreachable, bad HTTP
status, unparseable body) because the picker must show a clear message.
Timeouts stay at 2s connect / 4s global. The picked model's context window
comes from the same listing — no second fetch.

### Per-agent launch — `src/shagred.rs`

`prepare` takes a `LaunchSpec { provider_name, base_url, api_key, model,
context_window }` instead of `ConfigRow`. Everything else stays:

- claude: `ANTHROPIC_BASE_URL` (trailing `/v1` stripped),
  `ANTHROPIC_AUTH_TOKEN`, the three `ANTHROPIC_DEFAULT_*_MODEL` vars,
  `API_TIMEOUT_MS`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`; removes
  `ANTHROPIC_API_KEY` and `ANTHROPIC_MODEL`.
- codex: `runtime/<provider-name>/codex/config.toml` plus `CODEX_HOME`,
  `OPENAI_API_KEY`, `OPENAI_BASE_URL`; `model_context_window` written only
  when the listing reported one.
- vibe: `runtime/<provider-name>/vibe/config.toml` plus `VIBE_HOME` and
  `OSTAD_VIBE_API_KEY`.

Runtime directories are keyed by provider name instead of profile name.

### Setup wizard — `src/tui/`

Steps shrink from seven to four: provider name → base URL → API key →
review and save. Between the API key and the review, a best-effort
connection test fetches the model listing: on success it shows "N models
found" with a few example ids; on failure it shows a warning but still
allows saving. (My call: the provider may not be up yet, and blocking would
make setup fail over a URL that is about to be fixed.) The manual
context-window step is gone. Editing an existing provider happens by
picking its name in step one, which upserts on save.

### New: the model picker — `src/tui/`

A second small TUI, or a mode of the existing wizard module — the builder's
call. It shows the provider list (only when there is more than one), then
the model list, in the same visual language as the setup wizard: bordered
box, `>` highlight, ↑/↓ plus j/k to move, Enter to select, Shift+Tab back,
Esc/Ctrl+C cancels. Cancelling exits without launching the agent.

### Removals

`src/db.rs`, the rusqlite dependency, the profile/scope/global/
default-profile concepts, `ostad default`, KEY=VALUE parsing, manual
context-window entry, and `endpoint::max_input_tokens`.

### Tests

- config.rs: round-trip, 0600 permissions, upsert-by-name, atomic write,
  duplicate-name handling.
- endpoint.rs: existing parse fixtures adapted to `list_models`, plus error
  variants for unreachable and bad-body responses.
- shagred.rs: existing env-var tests ported to `LaunchSpec`; every
  per-agent assertion stays.
- cli.rs: parse tests for the new surface.
- tui: TestBackend render tests for the picker lists (existing pattern).

All automated tests stay offline — fixtures plus an unreachable port, as
the existing endpoint tests do. The end-to-end smoke is a manual runbook,
run once on this machine against the user's real LiteLLM instance
(My call, settled during the builder review; it matches how this project
has been verified so far, and there is no CI to host a mock server):

1. `ostad setup` adds a provider; the connection test reports the number
   of models found.
2. `ostad list` shows the provider with a masked key.
3. `ostad call <agent>` shows the picker; selecting a model launches the
   agent.
4. Exit-code passthrough: forward a deliberately invalid flag after `--`
   so the agent exits non-zero immediately, and verify ostad exits with
   the same code. Ctrl+C is not a valid check — `runner.rs` maps signal
   deaths to exit 1.
5. codex/vibe runtime directories appear under `runtime/<provider-name>/`.
6. `ostad remove <name>` deletes the provider; its runtime directory
   stays on disk.

## Decisions log

Calls made by the agent during the design conversation; the user approved
the ones marked ✓.

1. ✓ Storage: one TOML file (user chose B).
2. ✓ Old `configs` data discarded, no migration.
3. ✓ Unreachable provider → clear error, no cache.
4. ✓ Exactly one provider → skip the provider-pick step.
5. `ostad remove <name>` is part of the CLI.
6. The setup wizard's connection test is best-effort and never blocks saving.
7. `call` is TUI-only; no scripted bypass for now.
8. Automated tests stay offline; the end-to-end smoke is a manual runbook
   against the user's real LiteLLM instance.
9. Provider-name rule: trimmed, non-empty, no `/` or `..` segments;
   spaces and unicode allowed.

## Left to the builder

- Exact module split for the two TUIs (shared list rendering vs separate
  files).
- Whether the connection test runs as its own visible step or inline before
  the review.
- Error-message wording.