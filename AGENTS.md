# AGENTS.md

Guidance for coding agents working in this repository.

## What ostad is

A Rust CLI ("director") that launches coding agents — the project calls them
shagreds: `claude`, `codex`, `vibe` — against user-configured LLM providers.

A **provider** is a name + base URL + API key, stored in
`~/.config/ostad/config.toml` (TOML, mode 0600, atomic writes). Models are
never stored: at launch, ostad queries the provider's `/v1/models` listing and
the user picks a model in a TUI. The agent gets its configuration through
injected environment variables plus a per-provider runtime config file.

## Commands

| Task | Command |
|------|---------|
| Build | `cargo build` |
| Test | `cargo test` (all offline: fixtures + an unreachable port) |
| Lint | `cargo clippy --all-targets -- -D warnings` |
| Release | `cargo build --release` |

**Commit bar:** `cargo test` and clippy clean before every commit.

Do NOT run `cargo fmt` repo-wide — this repo has never enforced rustfmt, and
formatting everything would create a huge unrelated diff.

## Layout

Stack: Rust edition 2024; clap, ratatui, crossterm, ureq, toml, serde,
serde_json, anyhow, dirs. The dependency set is deliberately small — prefer
existing deps.

- `src/main.rs` — command wiring (`setup` / `list` / `call` / `remove`), `mask_api_key`, `print_table`
- `src/cli.rs` — clap definitions
- `src/config.rs` — the TOML store: `Provider` / `Config`, `load` / `save`, provider-name validation
- `src/endpoint.rs` — `list_models` against the provider's `/v1/models` → `ModelInfo { id, context_window }`
- `src/shagred.rs` — per-agent launch env: `LaunchSpec` → `EnvSpec`; claude's env vars; codex/vibe runtime `config.toml` under `runtime/<provider>/<agent>/`
- `src/runner.rs` — spawns the agent; inherited stdio; the agent's exit code passes through
- `src/tui/mod.rs` — shared terminal helpers (setup / teardown / panic hook, `render_list`)
- `src/tui/wizard.rs` — `ostad setup`: provider name → base URL → API key → connection test → review
- `src/tui/picker.rs` — `ostad call`: provider pick (only when there are 2+), then model
- `docs/superpowers/` — historical design specs and implementation plans

## TUI conventions

- TUIs are **state machines + thin terminal loops + injectable fetch closures**,
  so the logic stays testable without a pty. New TUI code follows the
  `picker.rs` pattern: pure key handling, `TestBackend` render tests.
- Visual language: bordered box, `>` highlight, ↑/↓ plus j/k, Enter/Tab to
  select, Shift+Tab back, Esc/Ctrl+C cancels. Only advertise Shift+Tab on
  screens that actually have a BackTab handler.
- Non-TTY stdin fails fast with a clear error before any TUI opens.

## Errors and secrets

- `main` prints errors with `{err:#}`; anyhow chains join with `": "`. Make
  the top-level context self-explanatory; network errors name the provider's
  base URL and the cause.
- API keys live in plaintext in `config.toml` by design (0600). Never log,
  echo, or print them; mask in every display (`mask_api_key`). Runtime
  codex/vibe `config.toml` files must never contain keys — keys travel via
  environment variables only.
- Do not probe agent binary names with `which` / `type` / `alias` /
  `command -v` in the shell: the user's zsh aliases may embed secrets. Launch
  agents through ostad, or use `command <agent>` / an explicit binary path.
- When handling scratch files or transcripts that might contain secrets, scan
  with `grep -qF` and report only YES/NO — never print matches.

## Testing guidance

- `cargo test` must stay offline. Live-endpoint end-to-end verification is a
  manual runbook: ask the user for the current provider URL (the endpoint
  moves), run against a scratch `XDG_CONFIG_HOME` so the real config is never
  touched (hash the real `ostad.db` before and after), and drive TUI steps
  under a pty.
- For exit-code checks, forward an invalid flag after `--` so the agent exits
  non-zero immediately. Ctrl+C is not a valid check — `runner.rs` maps signal
  deaths to exit 1.

## Git conventions

- Commit messages: plain imperative subject describing why. No
  conventional-commit prefixes (`feat:` etc.), no AI attribution trailers.
- Stage specific files by name; never `git add -A` / `git add .`.
- Never create, rename, delete, or switch branches, merge, or rebase without
  an explicit user request.
- Always ask before `git push`.
- No destructive git commands (`reset --hard`, `clean -fd`, `branch -D`,
  force-push) without explicit instruction.