# ostad

CLI that launches coding agents (`claude`, `codex`, `vibe`) with per-profile model configs stored in SQLite.

## Build

```sh
cargo build --release   # Rust 2024 edition
```

## Commands

### `ostad setup`

ratatui wizard: profile, scope (`global` / `claude` / `codex` / `vibe` / custom), base URL, API key (masked input), model name, optional context window. Existing configs are pre-filled. The context window is pre-filled with the model's maximum input context when the endpoint reports it (LiteLLM-style `/v1/models` with `max_input_tokens`); otherwise the field starts empty. Needs an interactive terminal. Keys: up/down, Enter/Tab next, Shift+Tab back, Esc/Ctrl+C cancel.

### `ostad call`

```sh
ostad call shagred=claude
ostad call shagred=claude profile=local
ostad call shagred=codex -- --continue
```

- Spawns the agent with inherited stdio, propagates its exit code.
- Exits 127 if the agent binary is not on `$PATH`.
- Args after `--` are forwarded to the agent.
- Config resolution: exact `(profile, shagred)` row, fallback `(profile, global)`.

### `ostad default <profile>`

Sets the default profile. Refuses profiles with no configs.

### `ostad list [profile=<name>]`

Table with masked keys (`sk-...xxxx`, `****` if shorter than 8 chars). Default profile marked `*`.

## Storage

- DB: `$HOME/.config/ostad/ostad.db` (respects `XDG_CONFIG_HOME`).
- Runtime: `$HOME/.config/ostad/runtime/<profile>/<shagred>/config.toml` for codex and vibe.
- API keys: plaintext in the DB, displayed masked only.

## Launch details per shagred

**claude** — env vars only:
`ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL`,
`API_TIMEOUT_MS`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`.

- claude appends `/v1/messages` to the base URL, codex appends `/responses`, so a
  trailing `/v1` in the stored URL is stripped for claude.
- `ANTHROPIC_API_KEY` and `ANTHROPIC_MODEL` are removed from the environment before
  spawn so shell values can't override ostad's.

**codex** — writes `config.toml` (`model`, `model_provider`, `model_providers.ostad`
with `wire_api = "responses"`, optional `model_context_window`) into a per-profile
`CODEX_HOME`; sets `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `CODEX_HOME`. Needed because
codex v0.119+ ignores `OPENAI_BASE_URL`.

**vibe** — writes `config.toml` (`active_model`, `providers.ostad`) into a per-profile
`VIBE_HOME`; sets `OSTAD_VIBE_API_KEY`, `VIBE_HOME`.

## Known cosmetic warnings

- codex: `Model metadata not found` for custom model names. Setting a context window
  makes ostad emit `model_context_window`, which codex honors. Full silence would
  require a per-model catalog file.
- claude: `[claude-code:unrecognized_model]` for custom model names.

## Development

```sh
cargo test
cargo clippy -- -D warnings
```
