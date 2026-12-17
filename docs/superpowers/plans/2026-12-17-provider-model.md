# Ostad Provider-Model Redesign — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to execute this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace ostad's SQLite (profile, scope) config store with a single TOML providers file, let the user pick a model from the provider's live `/v1/models` listing in a TUI, and launch coding agents with the existing per-agent env injection.

**Architecture:** New `src/config.rs` owns all persistent state (`~/.config/ostad/config.toml`, mode 0600, atomic writes). `src/endpoint.rs` grows `list_models` returning real errors. New `src/tui/picker.rs` is a provider → model selection TUI built on a testable state machine. `src/tui/wizard.rs` (split out of `tui/mod.rs`) becomes the provider setup wizard. `main.rs` wires `ostad setup | list | call <agent> | remove <name>`; the SQLite layer (`src/db.rs`, rusqlite) is deleted in the switch task.

**Tech Stack:** Rust edition 2024; clap 4 (derive), ratatui 0.29 + crossterm 0.28, ureq 3.6, toml 0.8, serde 1 (derive), serde_json, anyhow, dirs 5, tempfile (dev).

**Spec:** `docs/superpowers/specs/2026-12-17-provider-model-design.md`

## Global Constraints

- Rust edition 2024. `cargo test` and `cargo clippy --all-targets -- -D warnings` must pass before every commit (existing project bar).
- Dependencies: add `serde = { version = "1", features = ["derive"] }` in task 1; remove `rusqlite` in task 6. No other dependency changes.
- API keys are stored in plaintext in `config.toml` with file mode 0600 and masked in every display via the existing `mask_api_key` in `main.rs`.
- Provider names: trimmed, non-empty, no `/`, not `.` or `..` (spec decisions log #9).
- Per-agent launch logic in `shagred.rs` is unchanged except its input type: claude's seven env vars with trailing-`/v1` stripping and `ANTHROPIC_API_KEY`/`ANTHROPIC_MODEL` removal; codex/vibe runtime `config.toml` under `runtime/<provider-name>/<agent>/`.
- TUI visual language (both screens): bordered box, `>` highlight on the selection, ↑/↓ plus j/k to move, Enter/Tab to select, Shift+Tab back, Esc/Ctrl+C cancels. Non-TTY stdin fails fast with a clear error before any TUI starts.
- No model-list caching anywhere; no migration of the old `ostad.db`; the old db file and old per-profile runtime directories are left on disk untouched.
- Commit messages: plain imperative sentences matching the repo's existing style (no `feat:` prefixes, no AI attribution trailers).

## Review Focus

Input classes the spec implies but no task's happy-path tests exercise. Each line gets its test in the owning task.

1. **Hand-edited or truncated `config.toml`** (malformed TOML, missing fields, wrong types) — `ostad list` / `call` / `setup` must fail with an error naming the file, never panic. Test: task 1 `malformed_toml_is_a_load_error`.
2. **Duplicate provider names in a hand-edited file** — `ostad remove litellm` would be ambiguous; loading must reject it. Test: task 1 `duplicate_names_are_a_load_error`.
3. **Pasted URL or API key with trailing whitespace/newline** — must be trimmed on save so a stray newline can never ride along in a request header. Test: task 1 `provider_new_trims_all_fields`.
4. **Provider reachable but lists zero models** — must be a clear error, not an empty picker. Test: task 4 `empty_listing_is_an_error_not_an_empty_picker`.
5. **`ostad call` with no providers configured, or an unknown agent** — must error with guidance (`run ostad setup` / list of known agents) instead of opening an empty TUI or panicking. Verified at the binary level in task 6.

---

### Task 1: TOML provider store (`src/config.rs`)

**Files:**
- Create: `src/config.rs`
- Modify: `src/main.rs` (add `mod config;`), `Cargo.toml` (add serde derive)

**Interfaces:**
- Consumes: nothing (foundation task).
- Produces (later tasks rely on these exact names):
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] pub struct Provider { pub name: String, pub base_url: String, pub api_key: String }`
  - `impl Provider { pub fn new(name: &str, base_url: &str, api_key: &str) -> Result<Self, String> }` — trims all three fields; name must be non-empty, contain no `/`, and not be `.` or `..`; `base_url` and `api_key` must be non-empty after trimming. `Err(String)` carries a plain-language message.
  - `#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub struct Config { #[serde(rename = "provider", default)] pub providers: Vec<Provider> }`
  - `impl Config { pub fn upsert(&mut self, p: Provider); pub fn get(&self, name: &str) -> Option<&Provider>; pub fn remove(&mut self, name: &str) -> bool; }` — `upsert` replaces the same-name provider in place or appends; `remove` returns false when the name is unknown.
  - `pub fn load() -> Result<Config>` / `pub fn save(cfg: &Config) -> Result<()>` — default path; `save` creates the parent directory first.
  - `pub fn load_at(path: &Path) -> Result<Config>` / `pub fn save_at(path: &Path, cfg: &Config) -> Result<()>` — missing file loads as `Config::default()`; malformed TOML or duplicate names error with context naming the path.
  - `pub fn config_path() -> Result<PathBuf>` / `pub fn runtime_root() -> Result<PathBuf>` — same resolution as the old `db::` versions (`dirs::config_dir()/ostad`, plus `/runtime`).

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp_cfg(providers: &[(&str, &str, &str)]) -> Config {
        let mut c = Config::default();
        for (n, u, k) in providers {
            c.upsert(Provider::new(n, u, k).unwrap());
        }
        c
    }

    #[test]
    fn save_then_load_round_trips() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        let cfg = tmp_cfg(&[("litellm", "http://h:2023/litellm/v1", "sk-1"),
                            ("office", "http://o:4000/v1", "sk-2")]);
        save_at(&path, &cfg).unwrap();
        assert_eq!(load_at(&path).unwrap(), cfg);
    }

    #[test]
    fn missing_and_empty_files_load_as_empty() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        assert_eq!(load_at(&path).unwrap(), Config::default());
        std::fs::write(&path, "").unwrap();
        assert_eq!(load_at(&path).unwrap(), Config::default());
    }

    #[test]
    fn upsert_replaces_same_name_appends_otherwise() {
        let mut c = Config::default();
        c.upsert(Provider::new("a", "u1", "k1").unwrap());
        c.upsert(Provider::new("b", "u2", "k2").unwrap());
        c.upsert(Provider::new("a", "u3", "k3").unwrap());
        assert_eq!(c.providers.len(), 2);
        assert_eq!(c.get("a").unwrap().base_url, "u3");
        assert_eq!(c.get("missing"), None);
    }

    #[test]
    fn remove_drops_the_provider() {
        let mut c = tmp_cfg(&[("a", "u", "k")]);
        assert!(c.remove("a"));
        assert!(!c.remove("a"));
        assert!(c.providers.is_empty());
    }

    #[test]
    fn provider_new_trims_all_fields() {
        let p = Provider::new("  name ", " http://h ", " key\n").unwrap();
        assert_eq!(p.name, "name");
        assert_eq!(p.base_url, "http://h");
        assert_eq!(p.api_key, "key");
    }

    #[test]
    fn provider_new_rejects_bad_names_and_empty_fields() {
        assert!(Provider::new("", "u", "k").is_err());
        assert!(Provider::new("   ", "u", "k").is_err());
        assert!(Provider::new("a/b", "u", "k").is_err());
        assert!(Provider::new("..", "u", "k").is_err());
        assert!(Provider::new(".", "u", "k").is_err());
        assert!(Provider::new("ok", "", "k").is_err());
        assert!(Provider::new("ok", "u", "").is_err());
    }

    #[test]
    fn malformed_toml_is_a_load_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[[provider]] name = 42").unwrap();
        let err = load_at(&path).unwrap_err().to_string();
        assert!(err.contains(&path.display().to_string()), "{err}");
    }

    #[test]
    fn duplicate_names_are_a_load_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, concat!(
            "[[provider]]\nname = \"a\"\nbase_url = \"u\"\napi_key = \"k\"\n\n",
            "[[provider]]\nname = \"a\"\nbase_url = \"v\"\napi_key = \"k\"\n",
        )).unwrap();
        let err = load_at(&path).unwrap_err().to_string();
        assert!(err.to_lowercase().contains("duplicate"), "{err}");
    }

    #[test]
    fn saved_file_is_mode_0600_and_no_temp_file_remains() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        save_at(&path, &tmp_cfg(&[("a", "u", "k")])).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!path.with_file_name("config.toml.tmp").exists());
    }

    #[test]
    fn runtime_root_is_under_config_dir() {
        let root = runtime_root().unwrap();
        assert!(root.ends_with("ostad/runtime"));
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test config`
Expected: compile error — module `config` not found / `Provider` unknown.

- [ ] **Step 3: Implement `src/config.rs`**

Signatures exactly as in the Interfaces block. Implementation notes:

- `load_at`: read the file; missing → `Ok(Config::default())`. Parse with `toml::from_str`; wrap parse errors with context naming the path. After parsing, reject duplicate names — the error message must contain the word "duplicate" and the offending name.
- `save_at`: serialize with `toml::to_string_pretty`. Write to `<path>.tmp` in the same directory, set mode 0600 via `std::os::unix::fs::PermissionsExt` **before** renaming into place, then `std::fs::rename`. On any failure, remove the temp file.
- `save`/`load` wrap `save_at`/`load_at` with `config_path()`; `save` runs `create_dir_all` on the parent first.
- TOML shape on disk must match the spec exactly:

```toml
[[provider]]
name     = "litellm-local"
base_url = "http://192.168.0.166:2023/litellm/v1"
api_key  = "sk-…"
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test config` → all pass. Then `cargo test && cargo clippy --all-targets -- -D warnings` clean.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs src/main.rs Cargo.toml Cargo.lock
git commit -m "Store providers in a TOML file instead of SQLite configs"
```

---

### Task 2: Model listing with real errors (`src/endpoint.rs`)

**Files:**
- Modify: `src/endpoint.rs` (replace `max_input_tokens`/`parse_max_input_tokens`; keep `fetch_models`/`models_url`)

**Interfaces:**
- Consumes: nothing new.
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct ModelInfo { pub id: String, pub context_window: Option<i64> }`
  - `pub fn list_models(base_url: &str, api_key: &str) -> Result<Vec<ModelInfo>>` — anyhow; every error names the base URL and the cause. Timeouts unchanged: 2s connect / 4s global.
  - `pub(crate) fn parse_models(body: &str) -> Result<Vec<ModelInfo>>` — pure parse; entries without a string `id` are skipped; `context_window` from `max_input_tokens`, falling back to `max_tokens`; a missing or non-array `data` is an error; an empty `data` array is a valid empty listing.
  - `pub fn max_input_tokens(base_url: &str, api_key: &str, model: &str) -> Option<i64>` — **transitional wrapper**, identical behaviour to today (any failure → None), deleted in task 5 when the wizard stops calling it.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn parses_litellm_listing() {
    let body = r#"{"data":[
        {"id":"other","object":"model"},
        {"id":"Qwen4-35B-A3B-oQ8e-mtp","object":"model",
         "max_input_tokens":1048576,"max_output_tokens":1048576}]}"#;
    assert_eq!(parse_models(body).unwrap(), vec![
        ModelInfo { id: "other".into(), context_window: None },
        ModelInfo { id: "Qwen4-35B-A3B-oQ8e-mtp".into(), context_window: Some(1048576) },
    ]);
}

#[test]
fn falls_back_to_max_tokens() {
    assert_eq!(
        parse_models(r#"{"data":[{"id":"m","max_tokens":202752}]}"#).unwrap(),
        vec![ModelInfo { id: "m".into(), context_window: Some(202752) }]
    );
}

#[test]
fn skips_entries_without_id() {
    assert_eq!(parse_models(r#"{"data":[{"object":"model"}]}"#).unwrap(), vec![]);
}

#[test]
fn bad_json_or_shape_is_an_error() {
    assert!(parse_models("not json").is_err());
    assert!(parse_models("{}").is_err());
    assert!(parse_models(r#"{"data":{}}"#).is_err());
}

#[test]
fn empty_listing_is_ok_and_empty() {
    assert_eq!(parse_models(r#"{"data":[]}"#).unwrap(), vec![]);
}

#[test]
fn unreachable_endpoint_is_a_fast_clear_error() {
    let err = list_models("http://127.0.0.1:1", "k").unwrap_err().to_string();
    assert!(err.contains("127.0.0.1:1"), "{err}");
}
```

Keep the existing `models_url_follows_openai_convention` test unchanged. Port the old `max_input_tokens` tests (`bad_or_bare_responses_are_none`, `unreachable_endpoint_is_none_and_quick`) to the wrapper's behaviour: bare/unreachable responses still yield `None`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test endpoint`
Expected: compile errors for `ModelInfo` / `list_models` / `parse_models`.

- [ ] **Step 3: Implement**

- Keep `fetch_models` and `models_url` as-is (same ureq agent config and timeouts).
- `parse_models` as specified in Interfaces.
- `list_models`: `fetch_models` then `parse_models`; wrap errors with context naming the base URL and what failed ("could not reach", "endpoint returned", "could not parse the model listing").
- `max_input_tokens` wrapper: `list_models(...).ok()?`, find the entry whose `id == model`, return its `context_window`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test endpoint` → pass; then `cargo test && cargo clippy --all-targets -- -D warnings` clean.

- [ ] **Step 5: Commit**

```bash
git add src/endpoint.rs
git commit -m "List a provider's models with clear errors instead of best-effort lookup"
```

---

### Task 3: `LaunchSpec` launch input (`src/shagred.rs`)

**Files:**
- Modify: `src/shagred.rs`, `src/main.rs` (transitional shim in `cmd_call`)

**Interfaces:**
- Consumes: nothing new (the transitional shim still reads the old `db::ConfigRow`).
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct LaunchSpec { pub provider_name: String, pub base_url: String, pub api_key: String, pub model: String, pub context_window: Option<i64> }`
  - `pub fn prepare(shagred: &str, spec: &LaunchSpec, runtime_root: &Path) -> Result<EnvSpec>` — signature change only; all per-agent behaviour identical. Runtime dirs keyed by `spec.provider_name` (transitionally: the old profile value).
  - After this task `shagred.rs` no longer imports or references `db.rs`.

- [ ] **Step 1: Write the failing tests (port existing ones)**

Replace the `cfg()` helper with:

```rust
fn spec(provider_name: &str) -> LaunchSpec {
    LaunchSpec {
        provider_name: provider_name.into(),
        base_url: "http://localhost:2023/litellm".into(),
        api_key: "sk-…4321".into(),
        model: "Qwen4-35B-A3B-oQ8e-mtp".into(),
        context_window: None,
    }
}
```

Port every existing test with assertions unchanged: `claude_env_has_all_seven_variables`, `claude_strips_hijacking_inherited_variables`, `claude_base_url_strips_trailing_v1`, `claude_base_url_strips_trailing_slash_and_v1`, `claude_base_url_without_v1_is_unchanged`, `codex_base_url_keeps_trailing_v1`, `codex_writes_provider_isolated_config_and_sets_codex_home` (renamed from `..._profile_isolated_...`), `codex_config_includes_context_window_when_set`, `codex_config_omits_context_window_when_unset`, `vibe_writes_provider_isolated_config_and_sets_vibe_home` (renamed likewise), `providers_do_not_collide` (renamed from `profiles_do_not_collide`), `unknown_shagred_is_rejected`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test shagred`
Expected: compile errors for `LaunchSpec` / new `prepare` signature.

- [ ] **Step 3: Implement**

- Add `LaunchSpec` with the exact fields above; change `prepare` to take `&LaunchSpec`; drop the `crate::db` import.
- `codex_prepare`/`vibe_prepare`: `runtime_root.join(&spec.provider_name).join("codex" | "vibe")`; the TOML builders read `spec.model` / `spec.base_url` / `spec.api_key` / `spec.context_window`.
- Transitional shim in `main.rs` `cmd_call`: build `LaunchSpec { provider_name: cfg.profile.clone(), base_url: cfg.base_url, api_key: cfg.api_key, model: cfg.model_name, context_window: cfg.context_window }` from the resolved `ConfigRow` and pass it to `prepare`. End-to-end behaviour is unchanged; the picker does not exist yet.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test shagred` → pass; `cargo test && cargo clippy --all-targets -- -D warnings` clean; `cargo build` succeeds.

- [ ] **Step 5: Commit**

```bash
git add src/shagred.rs src/main.rs
git commit -m "Take a LaunchSpec at launch instead of a stored config row"
```

---

### Task 4: Split the TUI module and add the model picker (`src/tui/`)

**Files:**
- Create: `src/tui/picker.rs`
- Create: `src/tui/wizard.rs` — a **mechanical move** of the current wizard code from `tui/mod.rs`, logic unchanged
- Modify: `src/tui/mod.rs` — keeps only shared helpers, made `pub(crate)`: `setup_terminal`, `teardown_terminal`, `install_panic_hook`, `render_list`
- Modify: `src/main.rs` (wizard call path)

**Interfaces:**
- Consumes: `config::Provider`, `endpoint::ModelInfo` (tasks 1–2).
- Produces:
  - `tui::wizard::run_wizard(db: Db) -> Result<Outcome>` and `Outcome::Saved { profile, scope }` — **unchanged in this task**; the mechanical move must not alter behaviour. (Task 5 rewrites the signature.)
  - `tui::picker::Selection`:
    - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct Selection { pub provider: Provider, pub model: ModelInfo }`
    - `pub fn run_picker(providers: Vec<Provider>, fetch: impl Fn(&Provider) -> Result<Vec<ModelInfo>>) -> Result<Option<Selection>>` — opens the terminal, runs the state machine, returns `Ok(None)` on cancel, `Err` on fetch failure or an empty listing (messages name the provider's base URL). Cancel and error paths always tear the terminal down. An empty `providers` vec returns `Err` (callers check first, but the picker must not panic or open a blank screen).
    - `pub(crate) struct Picker` — pure state machine, testable without a terminal:
      - `fn new(providers: Vec<Provider>) -> Self` — starts at `Step::ProviderList` when `providers.len() > 1`, else straight to `Step::Fetching` (spec decision #4); an empty vec also starts at `Fetching` and `finish_fetch(Ok(vec![]))` produces the "no models" failure, so `run_picker` never panics on empty input.
      - `fn handle_key(&mut self, key: KeyEvent) -> PickerEvent`
      - `fn begin_fetch(&self) -> Option<&Provider>` — the provider being fetched; None outside the fetch step.
      - `fn finish_fetch(&mut self, result: Result<Vec<ModelInfo>, anyhow::Error>) -> PickerEvent`
      - `fn selection(&self) -> Option<&Selection>`
      - `pub(crate) enum Step { ProviderList, Fetching, ModelList }`
      - `pub(crate) enum PickerEvent { Stay, Cancelled, Failed(String), Selected(Selection) }`

- [ ] **Step 1: The mechanical move**

Move all wizard code from `src/tui/mod.rs` to `src/tui/wizard.rs`. In `mod.rs` keep the four shared helpers listed above, made `pub(crate)`, plus the `row_text` test helper if it stays useful. Update `main.rs` (or re-export) for the new path. This commit contains zero behaviour changes: `cargo test && cargo clippy --all-targets -- -D warnings` must pass.

- [ ] **Step 2: Write the failing picker tests**

```rust
use crate::config::Provider;
use crate::endpoint::ModelInfo;

fn providers(n: usize) -> Vec<Provider> {
    (0..n)
        .map(|i| Provider::new(&format!("p{i}"), &format!("http://p{i}"), &format!("k{i}")).unwrap())
        .collect()
}

fn models() -> Vec<ModelInfo> {
    vec![
        ModelInfo { id: "alpha".into(), context_window: Some(128000) },
        ModelInfo { id: "beta".into(), context_window: None },
    ]
}

#[test]
fn single_provider_skips_the_provider_step() {
    let p = Picker::new(providers(1));
    assert!(matches!(p.step, Step::Fetching));
    assert!(p.begin_fetch().is_some());
}

#[test]
fn multiple_providers_start_at_the_provider_list() {
    let p = Picker::new(providers(2));
    assert!(matches!(p.step, Step::ProviderList));
    assert!(p.begin_fetch().is_none());
}

#[test]
fn selecting_a_provider_then_models_yields_the_selection() {
    let mut p = Picker::new(providers(2));
    // Down (or 'j') to p1, Enter -> step is Fetching and begin_fetch() is p1.
    // finish_fetch(Ok(models())) -> step is ModelList.
    // Enter on alpha -> selection is Some(Selection { provider: p1, model: alpha }).
    // Write the key driving out fully with handle_key(KeyCode::Down / Char('j') / Enter).
}

#[test]
fn fetch_failure_propagates_as_an_error() {
    let mut p = Picker::new(providers(1));
    let ev = p.finish_fetch(Err(anyhow::anyhow!("boom")));
    assert!(matches!(ev, PickerEvent::Failed(msg) if msg.contains("boom")));
}

#[test]
fn empty_listing_is_an_error_not_an_empty_picker() {
    let mut p = Picker::new(providers(1));
    let ev = p.finish_fetch(Ok(vec![]));
    assert!(matches!(ev, PickerEvent::Failed(msg) if msg.contains("no models")));
}

#[test]
fn cancel_returns_no_selection() {
    let mut p = Picker::new(providers(2));
    assert!(matches!(p.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                     PickerEvent::Cancelled));
    assert!(p.selection().is_none());
}

#[test]
fn model_rows_show_context_window_when_reported() {
    // Render the ModelList step via TestBackend, mirroring the wizard's
    // list_marks_the_selected_item test and row_text helper: assert the
    // alpha row contains "128000" and the beta row contains no context
    // number. Exact row formatting is the builder's call.
}
```

The two comment-sketches above are the only steps left to the implementer; write them out fully following the wizard's existing patterns.

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test picker`
Expected: compile errors for `Picker` / `Selection` / `run_picker` / `PickerEvent`.

- [ ] **Step 4: Implement `Picker` + `run_picker`**

- `handle_key` in `ProviderList`: ↑/k up, ↓/j down (clamped like the wizard), Enter/Tab → `Fetching`, Esc/Ctrl+C → `Cancelled`.
- `handle_key` in `Fetching`: ignore all keys (the fetch is synchronous, ≤4s).
- `handle_key` in `ModelList`: ↑/k, ↓/j clamped; Enter/Tab → `Selected(Selection { provider: <current provider clone>, model: <models[model_idx] clone> })`; Esc/Ctrl+C → `Cancelled`; BackTab → `ProviderList` only when `providers.len() > 1`.
- `finish_fetch`: `Ok(non-empty)` → store models, step `ModelList`, return `Stay`; `Ok(empty)` → `Failed("provider <name> (<base_url>) lists no models")`; `Err(e)` → `Failed` with the underlying message (it already names the URL).
- `run_picker` loop shape: install the panic hook once; then loop { draw; if step == Fetching { draw the "Fetching models from <base_url>…" state, call `fetch(begin_fetch())`, `finish_fetch` }; poll/read events like the wizard's `run_loop` }. On `Failed(msg)` → tear down, `Err(anyhow!(msg))`; on `Selected(sel)` → tear down, `Ok(Some(sel))`; on `Cancelled` → tear down, `Ok(None)`.
- The Fetching screen must be drawn **before** blocking on the network call, so the single-provider case still shows progress during the ≤4s wait.

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test picker` → pass; `cargo test && cargo clippy --all-targets -- -D warnings` clean.

- [ ] **Step 6: Commit**

```bash
git add src/tui/ src/main.rs
git commit -m "Add a provider and model picker TUI"
```

Note: step 1's mechanical move may be committed separately as "Split the TUI module ahead of the picker" if that keeps the diff cleaner; either grouping is acceptable.

---

### Task 5: Rewrite the setup wizard for providers (`src/tui/wizard.rs`)

**Files:**
- Modify: `src/tui/wizard.rs`
- Modify: `src/main.rs` (`cmd_setup`), `src/endpoint.rs` (delete the transitional `max_input_tokens` and its tests)

**Interfaces:**
- Consumes: `config::{Config, Provider, save}`, `endpoint::list_models`, task 4's shared helpers.
- Produces:
  - `pub fn run_wizard(config: Config) -> Result<Outcome>` — takes the loaded config, upserts on save, persists with `config::save`.
  - `pub enum Outcome { Saved { name: String }, Cancelled }`
  - `endpoint::max_input_tokens` deleted; nothing calls it after this task.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn review_masks_the_api_key() {
    // Build a Wizard at the Review step with api_key = "sk-…3b4c",
    // draw to a TestBackend, assert the rendered review shows
    // "sk-...9f0e" and never the full key.
}

#[test]
fn saving_upserts_by_name() {
    // Config pre-loaded with provider "litellm" (old url/key). Drive the
    // wizard: pick the existing "litellm" (editing mode, pre-filled fields),
    // change the base URL, save. Assert: still exactly one "litellm"
    // provider, new url stored.
}

#[test]
fn connection_test_failure_never_blocks_saving() {
    // With a fetch closure returning Err, the wizard still reaches Review
    // and saving still succeeds; the Review shows the failure note.
    // Pin the ApiKey -> ConnTest -> Review transition happens regardless
    // of the list_models outcome.
}
```

To keep these testable, factor the wizard's state machine like the picker: the terminal loop is thin, and the steps/key handling/commit logic live in testable functions. The connection test runs through an injectable closure `fetch: &dyn Fn(&str, &str) -> Result<Vec<ModelInfo>>` defaulting to `endpoint::list_models` in `run_wizard` — this mirrors task 4's `run_picker` injection and keeps the wizard tests offline.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test wizard`
Expected: compile errors (new `run_wizard` signature / `Outcome::Saved { name }`).

- [ ] **Step 3: Implement**

- Steps: provider list (existing names + "+ New provider…"; skipped straight to the name input when none exist) → name (new only) → base URL → API key → connection test → review and save. Header progress numbering follows the wizard's existing `progress()` pattern.
- Picking an existing provider pre-fills base URL and API key and shows the editing/overwrite note (old wizard behaviour).
- Text steps: required-field validation and trimming as today; the name step validates through `Provider::new`'s rules and shows its error message inline.
- Connection test step: on entry, run the injected fetch once. Success → show "N models found" plus up to three example ids. Failure → show the warning and the error, Enter continues to Review. Saving is never blocked.
- Review shows name, base URL, masked API key, and the connection-test outcome; y/Enter saves (`Provider::new` → `Config::upsert` → `config::save`), n/Esc cancels.
- `Outcome::Saved { name }`; `cmd_setup` prints "Saved provider '<name>'." / "Setup cancelled; nothing was saved." and keeps its TTY fail-fast check.
- Delete `endpoint::max_input_tokens` and the tests that only covered it.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test` → all pass; `cargo clippy --all-targets -- -D warnings` clean.

- [ ] **Step 5: Commit**

```bash
git add src/tui/wizard.rs src/main.rs src/endpoint.rs
git commit -m "Set up providers with a four-field wizard and a live connection test"
```

---

### Task 6: Switch the CLI to the provider model (delete SQLite)

**Files:**
- Modify: `src/cli.rs`, `src/main.rs`, `Cargo.toml` (remove rusqlite; update `description`)
- Delete: `src/db.rs`

**Interfaces:**
- Consumes: everything from tasks 1–5.
- Produces:
  - `cli::Command::Setup` (no args), `Command::Call { agent: String, extra: Vec<String> }` (`extra` is `#[arg(last = true, allow_hyphen_values = true)]`), `Command::List` (no args), `Command::Remove { name: String }`.
  - Deleted: `parse_call_pairs`, `CallArgs`, `parse_list_args`, `set_once`, `cmd_default`, `mod db`, the whole profile/scope/default-profile surface.

- [ ] **Step 1: Write the failing CLI tests**

```rust
#[test]
fn call_takes_positional_agent_and_extra_args() {
    let cli = Cli::try_parse_from(["ostad", "call", "claude", "--", "-p", "fix tests"]).unwrap();
    match cli.command {
        Command::Call { agent, extra } => {
            assert_eq!(agent, "claude");
            assert_eq!(extra, vec!["-p".to_string(), "fix tests".to_string()]);
        }
        other => panic!("expected call command, got {other:?}"),
    }
}

#[test]
fn call_without_double_dash() {
    let cli = Cli::try_parse_from(["ostad", "call", "codex"]).unwrap();
    match cli.command {
        Command::Call { agent, extra } => {
            assert_eq!(agent, "codex");
            assert!(extra.is_empty());
        }
        other => panic!("expected call command, got {other:?}"),
    }
}

#[test]
fn call_requires_an_agent() {
    assert!(Cli::try_parse_from(["ostad", "call"]).is_err());
}

#[test]
fn remove_takes_a_name() {
    let cli = Cli::try_parse_from(["ostad", "remove", "litellm"]).unwrap();
    match cli.command {
        Command::Remove { name } => assert_eq!(name, "litellm"),
        other => panic!("expected remove command, got {other:?}"),
    }
}

#[test]
fn list_takes_no_arguments() {
    assert!(Cli::try_parse_from(["ostad", "list"]).is_ok());
    assert!(Cli::try_parse_from(["ostad", "list", "profile=local"]).is_err());
}

#[test]
fn old_surface_is_gone() {
    // "default" is no longer a command. ("call shagred=claude" still parses
    // at the CLI layer as an agent named "shagred=claude"; the
    // unknown-agent check in cmd_call rejects it at runtime.)
    assert!(Cli::try_parse_from(["ostad", "default", "local"]).is_err());
}
```

Keep `verify_cli_definition_is_valid`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cli`
Expected: compile errors for the new `Command` variants.

- [ ] **Step 3: Implement**

- `cli.rs`: new `Command` enum as in Interfaces; delete the pair-parsing code and its tests; update the `about` string to describe provider-based configurations.
- `main.rs`:
  - `cmd_call(pairs)` becomes `cmd_call(agent: &str, extra: &[String])` with this exact order of checks (pinned by Review Focus #5): (1) `shagred::is_known` — unknown → error listing `KNOWN_SHAGREDS`; (2) `config::load` — no providers → error telling the user to run `ostad setup`; (3) TTY check on stdin with the existing `cmd_setup` error message; (4) `tui::picker::run_picker(providers, |p| endpoint::list_models(&p.base_url, &p.api_key))` — `Ok(None)` → print "Cancelled; nothing launched."; `Some(sel)` → build `LaunchSpec { provider_name: sel.provider.name, base_url: sel.provider.base_url, api_key: sel.provider.api_key, model: sel.model.id, context_window: sel.model.context_window }`, then `shagred::prepare` and `runner::run` as today.
  - `cmd_list`: load providers; none → "No providers yet. Run `ostad setup` to add one."; else a three-column table NAME / BASE URL / API KEY (masked) reusing `print_table` and `mask_api_key`.
  - `cmd_remove(name)`: load; `Config::remove`; false → error "no provider named '<name>'"; true → `config::save` and print "Removed provider '<name>'." (runtime directories stay on disk, per spec).
  - `cmd_setup`: pass the loaded `Config` to the new `run_wizard`; print from `Outcome::Saved { name }`.
  - Delete `cmd_default` and its arm; delete `mod db;`.
- Delete `src/db.rs`. Remove `rusqlite` from `Cargo.toml`; update `description` to "Director CLI that launches coding-agent shagreds (claude, codex, vibe) with provider-based model configurations".

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo build` — all clean.

- [ ] **Step 5: Verify the error paths at the binary level (Review Focus #5)**

```bash
export XDG_CONFIG_HOME=$(mktemp -d)
cargo run -q -- list          # expect: "No providers yet. Run `ostad setup` to add one."
cargo run -q -- call claude   # expect: an error telling the user to run `ostad setup` (the provider check precedes the TTY check, so this works piped)
cargo run -q -- call gemini   # expect: "unknown shagred 'gemini'" listing the known agents
cargo run -q -- remove ghost  # expect: "no provider named 'ghost'"
cargo run -q -- list profile=local   # expect: clap error, list takes no arguments
rm -rf "$XDG_CONFIG_HOME"
```

Expected: each line prints exactly the message in the comment, exit code 1.

- [ ] **Step 6: Commit**

```bash
git add src/cli.rs src/main.rs src/db.rs Cargo.toml Cargo.lock
git commit -m "Switch the CLI to providers and delete the SQLite config store"
```

(`git add src/db.rs` stages the deletion; everything is named explicitly, no `-A`/`.`.)

---

### Task 7: README and quality gate

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Rewrite the README for the provider model**

Replace every profile/scope/`ostad default`/KEY=VALUE passage. Cover: what ostad is (unchanged intro), the provider model (provider = base URL + API key; models listed live from the provider, never stored), storage location and format (`~/.config/ostad/config.toml`, 0600), the four commands with the exact syntax from task 6 (`ostad setup`, `ostad list`, `ostad call <agent> -- <args>`, `ostad remove <name>`), the picker flow, and a note that codex/vibe runtime configs live under `~/.config/ostad/runtime/<provider>/<agent>/`. Keep the existing ostad/shagred framing.

- [ ] **Step 2: Full quality gate**

Run: `cargo fmt --check` (if the repo uses rustfmt; otherwise skip), `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo build --release`.
Expected: all clean.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "Document the provider model in the README"
```

---

### Task 8: Manual end-to-end smoke (runbook)

Not automated test code — a manual runbook per spec decision #8, executed once against the user's real LiteLLM instance. The API key comes from the user's environment (e.g. `$ANTHROPIC_AUTH_TOKEN`) or from the user directly; the old `ostad.db` is **not** read.

Preconditions: `cargo build --release`; LiteLLM reachable at `http://192.168.0.166:2023/litellm/v1` (confirm with the user if it moved); a scratch `XDG_CONFIG_HOME` so the real config is untouched. TUI steps run under a pty (the technique used in earlier sessions of this project).

- [ ] **Step 1: Setup**

`ostad setup` under a pty: add provider `litellm` with the real URL and key. The connection test must report the number of models found. Save.
Expected: "Saved provider 'litellm'." and `config.toml` exists with mode 0600.

- [ ] **Step 2: List**

`ostad list` → one row: NAME `litellm`, the base URL, masked key (`sk-...xxxx`, never the full key).

- [ ] **Step 3: Launch claude**

`ostad call claude -- --definitely-not-a-flag` under a pty: the picker shows (single provider → straight to the model list), select any model; claude must exit non-zero immediately on the bad flag.
Expected: ostad's exit code equals claude's. (Ctrl+C is not a valid check — `runner.rs` maps signal deaths to exit 1.)

- [ ] **Step 4: Launch codex and vibe**

`ostad call codex -- --version` and `ostad call vibe -- --version` under a pty (adjust the flag if an agent lacks `--version`; any invalid flag works).
Expected: exit codes pass through; `runtime/litellm/codex/config.toml` and `runtime/litellm/vibe/config.toml` exist; the codex config carries `model_context_window` when the listing reported one.

- [ ] **Step 5: Remove**

`ostad remove litellm` → "Removed provider 'litellm'."; `ostad list` → empty message; the runtime directories remain on disk.

- [ ] **Step 6: Old data untouched**

The real `~/.config/ostad/ostad.db` (if present) is neither read nor modified by the new binary.

- [ ] **Step 7: Record results**

If every step passed, no code changes. Any failure: fix forward with its own task-scoped commit, then re-run the failing step. Report the runbook results to the user.

---

## Self-review notes (author)

- Spec coverage: storage (task 1), listing (task 2), launch input (task 3), picker + TUI split (task 4), wizard + connection test + max_input_tokens removal (task 5), CLI switch + db deletion + rusqlite removal + error paths (task 6), README + quality gate (task 7), manual runbook incl. exit-code passthrough via bad flag (task 8). Non-goals (no cache, no migration, old files untouched) are constraints, verified in tasks 6 and 8.
- Transitional code is intentional and bounded: `max_input_tokens` wrapper (task 2 → deleted task 5), the `cmd_call` shim (task 3 → replaced task 6), wizard-on-DB during the mechanical move (task 4 → rewritten task 5). Every commit compiles and passes tests.
- Type consistency checked across tasks: `Provider::new -> Result<Self, String>`, `load_at/save_at`, `ModelInfo { id, context_window }`, `list_models -> Result<Vec<ModelInfo>>`, `LaunchSpec` fields, `Selection { provider, model }`, `PickerEvent { Stay, Cancelled, Failed, Selected }`, `Outcome::Saved { name }`.