# ostad

A small CLI that launches coding agents with per-profile model configurations.

**Ostad** (the leader) is the director: it resolves which model endpoint,
API key, and model name to use, prepares the environment the agent needs,
and spawns it. A **shagred** (the apprentice) is the underlying coding agent
CLI — `claude`, `codex`, or `vibe`.

One machine, several model endpoints (a local MLX box, a cloud LiteLLM
proxy, ...). Instead of hand-editing each agent's config or exporting a wall
of environment variables, keep named profiles in a small SQLite database and
let ostad do the wiring.

## Build

```sh
cargo build --release
# binary lands in target/release/ostad — put it on your PATH
```

Requires a recent stable Rust toolchain (2024 edition).

## Usage

### `ostad setup`

Interactive wizard (ratatui). Pick or create a profile, pick a scope
(`global`, `claude`, `codex`, `vibe`, or a custom name), then enter base URL,
API key (typed input is masked), model name, and optionally a context window
in tokens. Existing values are pre-filled when you edit a configuration that
already exists.

Keys: `Up`/`Down` move, `Enter`/`Tab` advance, `Shift+Tab` goes back,
`Esc`/`Ctrl+C` cancels without saving.

### `ostad call`

```sh
ostad call shagred=claude                # default profile, interactive
ostad call shagred=claude profile=local
ostad call shagred=codex profile=local   # runs codex interactively
```

ostad just spawns the agent. stdin/stdout/stderr are inherited, so
interactive agents behave normally, and the agent's exit code is
propagated. If the agent binary is missing from `$PATH`, ostad says so and
exits 127.

Any arguments after `--` are forwarded verbatim to the agent, e.g.
`ostad call shagred=claude -- --continue`.

Config resolution picks the exact `(profile, shagred)` row first, then falls
back to `(profile, global)`.

### `ostad default`

```sh
ostad default local    # make 'local' the default profile
```

Refuses profiles that have no configurations yet.

### `ostad list`

```sh
ostad list                 # everything
ostad list profile=local   # one profile
```

Aligned table with masked API keys (`sk-...xxxx`, or `****` for short keys).
The default profile is marked with `*`.

## Where things live

- Database: `$HOME/.config/ostad/ostad.db` (respects `XDG_CONFIG_HOME`).
- Runtime files: `$HOME/.config/ostad/runtime/<profile>/<shagred>/`.
  codex and vibe get an isolated `config.toml` there, pointed at by
  `CODEX_HOME` / `VIBE_HOME`, so your agents' own home directories stay
  untouched.

API keys are stored in plaintext in the SQLite database (file permissions
apply) and are only ever displayed masked.

## How each shagred is launched

- **claude** — pure environment injection: `ANTHROPIC_BASE_URL`,
  `ANTHROPIC_AUTH_TOKEN`, the three `ANTHROPIC_DEFAULT_*_MODEL` overrides,
  `API_TIMEOUT_MS`, and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`.
- **codex** — writes `config.toml` (model, provider, optional
  `model_context_window`) into a per-profile `CODEX_HOME`. Needed because
  codex v0.119+ ignores `OPENAI_BASE_URL` and reads providers from its
  config file.
- **vibe** — writes `config.toml` (custom provider + active model) into a
  per-profile `VIBE_HOME`.

### A note on the codex "Model metadata not found" warning

codex has no built-in metadata for custom model names and prints a warning
while using fallback limits. Setting a context window in `ostad setup` makes
ostad emit `model_context_window`, which codex honors — the warning is then
cosmetic. Fully silencing it would require a codex model-catalog file with
per-model base instructions, which ostad deliberately does not guess.

## Development

```sh
cargo test
cargo clippy -- -D warnings
```