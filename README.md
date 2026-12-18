# ostad

> A cli which launches coding agents ("shagreds": claude, codex, vibe) with local or custom LLM configs.

![manna](./images/manna.png)

 Ostad is the Bangla word for a ring leader. Ostad calls his lackeys (shagreds) to get something done. This CLI is a caller for coding agents or shagreds with custom configs.


## Install

```bash
cargo install --git https://github.com/shawonashraf/ostad.git
```

## Commands

### `ostad setup`

Sets up your provider with a base url and api key. You can also run `setup` to add new providers.

### `ostad call shagred=<name>`

```sh
ostad call shagred=claude
ostad call shagred=codex -- --continue
```

- `shagred=<name>`: `name` is one of `claude`, `codex`, `vibe`; the `shagred=` prefix is required — a bare or unknown name is rejected at parse time.
- Spawns the agent with inherited stdio, propagates its exit code.
- Exits 127 if the agent binary is not on `$PATH`.
- Args after `--` are forwarded verbatim to the agent.
- Needs an interactive terminal: the picker is a TUI.

Picker flow: with more than one provider, pick one (exactly one provider skips this step); ostad fetches that provider's model listing live; pick a model; the agent launches. If the listing reports a context window it is shown beside the model id. An unreachable provider or an empty listing is a clear error, not an empty picker. Cancelling exits without launching.

### `ostad list`

Table with NAME, BASE URL, API KEY (masked: `sk-...xxxx`; `****` when the key is too short to hide at least half of its characters).

### `ostad remove <name>`

Deletes the provider named `<name>` (see `ostad list`). Errors when the name is unknown. The provider's runtime directory is left on disk.

## Storage

- Config: `$HOME/.config/ostad/config.toml` (respects `XDG_CONFIG_HOME`), mode 0600, written atomically. Each provider is one `[[provider]]` table:

  ```toml
  [[provider]]
  name     = "litellm-local"
  base_url = "http://192.168.0.166:2023/litellm/v1"
  api_key  = "sk-…"
  ```

- API keys: plaintext in the file, displayed masked only.
- Runtime: `$HOME/.config/ostad/runtime/<provider>/<agent>/config.toml` for codex and vibe.
- Every save rewrites the whole file, so hand-written comments and formatting in
  `config.toml` do not survive `ostad setup` or `ostad remove`. Hand-edited values
  are validated on load: names must be trimmed and traversal-free, and base URLs
  and keys must be non-empty with no stray whitespace.

## Launch details per shagred

**claude** — env vars only:
`ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL`,
`API_TIMEOUT_MS`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`.

- claude appends `/v1/messages` to the base URL, codex appends `/responses`, so a
  trailing `/v1` in the stored URL is stripped for claude.
- `ANTHROPIC_API_KEY` and `ANTHROPIC_MODEL` are removed from the environment before
  spawn so shell values can't override ostad's.

**codex** — writes `config.toml` (`model`, `model_provider`, `model_providers.ostad`
with `wire_api = "responses"`, optional `model_context_window`) into a per-provider
`CODEX_HOME`; sets `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `CODEX_HOME`. Needed because
codex v0.119+ ignores `OPENAI_BASE_URL`.

**vibe** — writes `config.toml` (`active_model`, `providers.ostad`) into a per-provider
`VIBE_HOME`; sets `OSTAD_VIBE_API_KEY`, `VIBE_HOME`.

## Known cosmetic warnings

- codex: `Model metadata not found` for custom model names. When the model listing
  reports a context window (LiteLLM adds `max_input_tokens`), ostad
  emits `model_context_window`, which codex honors. Full silence would require a
  per-model catalog file.
- claude: `[claude-code:unrecognized_model]` for custom model names.

## Development


### Build

```sh
cargo build --release
```

### Test
```sh
cargo test
cargo clippy --all-targets -- -D warnings
```
