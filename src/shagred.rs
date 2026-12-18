//! Shagred launch specifications: the environment variables and ephemeral
//! runtime config files each coding agent needs before it is spawned.

use std::path::Path;

use anyhow::{Context, Result};

/// The coding agents ("shagreds") ostad knows how to launch.
///
/// The enum is the single source of truth: the CLI parses `shagred=<name>`
/// into it, and `prepare` / `runner` take it directly, so an unknown agent
/// name can never reach runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shagred {
    Claude,
    Codex,
    Vibe,
}

impl Shagred {
    /// All known shagreds, in canonical order.
    pub const ALL: [Shagred; 3] = [Shagred::Claude, Shagred::Codex, Shagred::Vibe];

    /// The binary name, also used in user-facing messages.
    pub fn name(&self) -> &'static str {
        match self {
            Shagred::Claude => "claude",
            Shagred::Codex => "codex",
            Shagred::Vibe => "vibe",
        }
    }

    /// Comma-separated list of known names, for error messages.
    pub fn known() -> String {
        Self::ALL
            .iter()
            .map(|shagred| shagred.name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl std::str::FromStr for Shagred {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|shagred| shagred.name() == s)
            .ok_or_else(|| format!("unknown shagred '{s}'; ostad knows: {}", Self::known()))
    }
}

/// Environment variables to inject on top of the current process environment.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnvSpec {
    pub vars: Vec<(String, String)>,
    /// Inherited variables to drop before spawning, so stale values in the
    /// caller's shell cannot hijack ostad's resolved configuration.
    pub removes: Vec<String>,
}

impl EnvSpec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.vars.push((key.to_string(), value.into()));
    }

    pub fn remove(&mut self, key: &str) {
        self.removes.push(key.to_string());
    }

    /// Look up a variable (last write wins, like a real environment).
    #[cfg(test)]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Everything a launch needs, resolved from a provider and a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub provider_name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub context_window: Option<i64>,
}

/// Build the launch environment for `shagred` from a launch spec.
///
/// claude only needs env vars. codex and vibe additionally get a
/// provider-isolated runtime directory under `runtime_root` holding their
/// config.toml, and CODEX_HOME / VIBE_HOME pointing at it.
pub fn prepare(shagred: Shagred, spec: &LaunchSpec, runtime_root: &Path) -> Result<EnvSpec> {
    let mut env = EnvSpec::new();
    match shagred {
        Shagred::Claude => claude_env(&mut env, spec),
        Shagred::Codex => codex_prepare(&mut env, spec, runtime_root)?,
        Shagred::Vibe => vibe_prepare(&mut env, spec, runtime_root)?,
    }
    Ok(env)
}

fn claude_env(env: &mut EnvSpec, spec: &LaunchSpec) {
    env.set("ANTHROPIC_BASE_URL", anthropic_base_url(&spec.base_url));
    env.set("ANTHROPIC_AUTH_TOKEN", &spec.api_key);
    env.set("ANTHROPIC_DEFAULT_OPUS_MODEL", &spec.model);
    env.set("ANTHROPIC_DEFAULT_SONNET_MODEL", &spec.model);
    env.set("ANTHROPIC_DEFAULT_HAIKU_MODEL", &spec.model);
    env.set("API_TIMEOUT_MS", "3000000");
    env.set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    // A stale ANTHROPIC_API_KEY is sent by claude as an extra x-api-key
    // header alongside ostad's bearer token, and a stale ANTHROPIC_MODEL
    // overrides the model ostad resolved; both must not leak in.
    env.remove("ANTHROPIC_API_KEY");
    env.remove("ANTHROPIC_MODEL");
}

/// Claude Code appends `/v1/messages` to `ANTHROPIC_BASE_URL` itself, while
/// codex appends `/responses` to the base URL it is given. A stored URL that
/// already ends in `/v1` (the shape codex wants) would therefore make claude
/// request `/v1/v1/messages`, so strip a single trailing `/v1` for claude.
fn anthropic_base_url(base_url: &str) -> &str {
    let trimmed = base_url.trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed)
}

fn codex_prepare(env: &mut EnvSpec, spec: &LaunchSpec, runtime_root: &Path) -> Result<()> {
    let home = runtime_root.join(&spec.provider_name).join("codex");
    write_runtime_config(&home, &codex_config_toml(spec))?;
    env.set("OPENAI_API_KEY", &spec.api_key);
    env.set("OPENAI_BASE_URL", &spec.base_url);
    env.set("CODEX_HOME", home.display().to_string());
    Ok(())
}

fn vibe_prepare(env: &mut EnvSpec, spec: &LaunchSpec, runtime_root: &Path) -> Result<()> {
    let home = runtime_root.join(&spec.provider_name).join("vibe");
    write_runtime_config(&home, &vibe_config_toml(spec))?;
    env.set("OSTAD_VIBE_API_KEY", &spec.api_key);
    env.set("VIBE_HOME", home.display().to_string());
    Ok(())
}

fn write_runtime_config(dir: &Path, contents: &str) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("could not create runtime directory {}", dir.display()))?;
    let path = dir.join("config.toml");
    std::fs::write(&path, contents)
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(())
}

/// codex v0.119+ reads providers from $CODEX_HOME/config.toml.
fn codex_config_toml(spec: &LaunchSpec) -> String {
    let mut doc = toml::Table::new();
    doc.insert(
        "model".into(),
        toml::Value::String(spec.model.clone()),
    );
    doc.insert(
        "model_provider".into(),
        toml::Value::String("ostad".into()),
    );
    if let Some(window) = spec.context_window {
        doc.insert("model_context_window".into(), toml::Value::Integer(window));
    }
    let mut provider = toml::Table::new();
    provider.insert("name".into(), toml::Value::String("Ostad".into()));
    provider.insert(
        "base_url".into(),
        toml::Value::String(spec.base_url.clone()),
    );
    provider.insert(
        "wire_api".into(),
        toml::Value::String("responses".into()),
    );
    provider.insert(
        "env_key".into(),
        toml::Value::String("OPENAI_API_KEY".into()),
    );
    let mut providers = toml::Table::new();
    providers.insert("ostad".into(), toml::Value::Table(provider));
    doc.insert("model_providers".into(), toml::Value::Table(providers));
    toml::to_string_pretty(&doc).expect("static TOML document always serializes")
}

/// vibe reads custom providers and the active model from $VIBE_HOME/config.toml.
fn vibe_config_toml(spec: &LaunchSpec) -> String {
    let mut doc = toml::Table::new();
    doc.insert(
        "active_model".into(),
        toml::Value::String(spec.model.clone()),
    );
    let mut provider = toml::Table::new();
    provider.insert(
        "api_base".into(),
        toml::Value::String(spec.base_url.clone()),
    );
    provider.insert(
        "api_key_env_var".into(),
        toml::Value::String("OSTAD_VIBE_API_KEY".into()),
    );
    let mut providers = toml::Table::new();
    providers.insert("ostad".into(), toml::Value::Table(provider));
    doc.insert("providers".into(), toml::Value::Table(providers));
    toml::to_string_pretty(&doc).expect("static TOML document always serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn spec(provider_name: &str) -> LaunchSpec {
        LaunchSpec {
            provider_name: provider_name.into(),
            base_url: "http://localhost:2023/litellm".into(),
            api_key: "sk-…4321".into(),
            model: "Qwen4-35B-A3B-oQ8e-mtp".into(),
            context_window: None,
        }
    }

    #[test]
    fn claude_env_has_all_seven_variables() {
        let env = prepare(Shagred::Claude, &spec("local"), Path::new("/tmp/unused")).unwrap();
        let expected = [
            ("ANTHROPIC_BASE_URL", "http://localhost:2023/litellm"),
            ("ANTHROPIC_AUTH_TOKEN", "sk-…4321"),
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", "Qwen4-35B-A3B-oQ8e-mtp"),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", "Qwen4-35B-A3B-oQ8e-mtp"),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", "Qwen4-35B-A3B-oQ8e-mtp"),
            ("API_TIMEOUT_MS", "3000000"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ];
        assert_eq!(env.vars.len(), expected.len());
        for (key, value) in expected {
            assert_eq!(env.get(key), Some(value), "missing or wrong {key}");
        }
    }

    #[test]
    fn claude_strips_hijacking_inherited_variables() {
        let env = prepare(Shagred::Claude, &spec("local"), Path::new("/tmp/unused")).unwrap();
        assert_eq!(env.removes, vec!["ANTHROPIC_API_KEY", "ANTHROPIC_MODEL"]);
    }

    #[test]
    fn claude_base_url_strips_trailing_v1() {
        let mut row = spec("local");
        row.base_url = "http://localhost:2023/litellm/v1".into();
        let env = prepare(Shagred::Claude, &row, Path::new("/tmp/unused")).unwrap();
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL"),
            Some("http://localhost:2023/litellm")
        );
    }

    #[test]
    fn claude_base_url_strips_trailing_slash_and_v1() {
        let mut row = spec("local");
        row.base_url = "http://localhost:2023/litellm/v1/".into();
        let env = prepare(Shagred::Claude, &row, Path::new("/tmp/unused")).unwrap();
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL"),
            Some("http://localhost:2023/litellm")
        );
    }

    #[test]
    fn claude_base_url_without_v1_is_unchanged() {
        let mut row = spec("local");
        row.base_url = "http://localhost:2023/litellm/v1beta".into();
        let env = prepare(Shagred::Claude, &row, Path::new("/tmp/unused")).unwrap();
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL"),
            Some("http://localhost:2023/litellm/v1beta")
        );
    }

    #[test]
    fn codex_base_url_keeps_trailing_v1() {
        let tmp = TempDir::new().unwrap();
        let mut row = spec("local");
        row.base_url = "http://localhost:2023/litellm/v1".into();
        let env = prepare(Shagred::Codex, &row, tmp.path()).unwrap();
        assert_eq!(
            env.get("OPENAI_BASE_URL"),
            Some("http://localhost:2023/litellm/v1")
        );
    }

    #[test]
    fn codex_writes_provider_isolated_config_and_sets_codex_home() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let env = prepare(Shagred::Codex, &spec("local"), root).unwrap();

        let home = root.join("local").join("codex");
        assert_eq!(env.get("CODEX_HOME"), Some(home.to_str().unwrap()));
        assert_eq!(env.get("OPENAI_API_KEY"), Some("sk-…4321"));
        assert_eq!(
            env.get("OPENAI_BASE_URL"),
            Some("http://localhost:2023/litellm")
        );

        let contents = std::fs::read_to_string(home.join("config.toml")).unwrap();
        let doc: toml::Table = toml::from_str(&contents).unwrap();
        assert_eq!(
            doc["model"].as_str().unwrap(),
            "Qwen4-35B-A3B-oQ8e-mtp"
        );
        assert_eq!(doc["model_provider"].as_str().unwrap(), "ostad");
        let provider = &doc["model_providers"]["ostad"];
        assert_eq!(provider["name"].as_str().unwrap(), "Ostad");
        assert_eq!(
            provider["base_url"].as_str().unwrap(),
            "http://localhost:2023/litellm"
        );
        assert_eq!(provider["wire_api"].as_str().unwrap(), "responses");
        assert_eq!(provider["env_key"].as_str().unwrap(), "OPENAI_API_KEY");
    }

    #[test]
    fn codex_config_includes_context_window_when_set() {
        let tmp = TempDir::new().unwrap();
        let mut row = spec("local");
        row.context_window = Some(1048576);
        prepare(Shagred::Codex, &row, tmp.path()).unwrap();
        let contents =
            std::fs::read_to_string(tmp.path().join("local").join("codex").join("config.toml"))
                .unwrap();
        let doc: toml::Table = toml::from_str(&contents).unwrap();
        assert_eq!(doc["model_context_window"].as_integer(), Some(1048576));
    }

    #[test]
    fn codex_config_omits_context_window_when_unset() {
        let tmp = TempDir::new().unwrap();
        prepare(Shagred::Codex, &spec("local"), tmp.path()).unwrap();
        let contents =
            std::fs::read_to_string(tmp.path().join("local").join("codex").join("config.toml"))
                .unwrap();
        let doc: toml::Table = toml::from_str(&contents).unwrap();
        assert!(doc.get("model_context_window").is_none());
    }

    #[test]
    fn vibe_writes_provider_isolated_config_and_sets_vibe_home() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let env = prepare(Shagred::Vibe, &spec("local"), root).unwrap();

        let home = root.join("local").join("vibe");
        assert_eq!(env.get("VIBE_HOME"), Some(home.to_str().unwrap()));
        assert_eq!(env.get("OSTAD_VIBE_API_KEY"), Some("sk-…4321"));

        let contents = std::fs::read_to_string(home.join("config.toml")).unwrap();
        let doc: toml::Table = toml::from_str(&contents).unwrap();
        assert_eq!(
            doc["active_model"].as_str().unwrap(),
            "Qwen4-35B-A3B-oQ8e-mtp"
        );
        let provider = &doc["providers"]["ostad"];
        assert_eq!(
            provider["api_base"].as_str().unwrap(),
            "http://localhost:2023/litellm"
        );
        assert_eq!(
            provider["api_key_env_var"].as_str().unwrap(),
            "OSTAD_VIBE_API_KEY"
        );
    }

    #[test]
    fn providers_do_not_collide() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        prepare(Shagred::Codex, &spec("local"), root).unwrap();
        prepare(Shagred::Codex, &spec("cloud"), root).unwrap();
        assert!(root.join("local").join("codex").join("config.toml").exists());
        assert!(root.join("cloud").join("codex").join("config.toml").exists());
        let local: toml::Table = toml::from_str(
            &std::fs::read_to_string(root.join("local").join("codex").join("config.toml"))
                .unwrap(),
        )
        .unwrap();
        let cloud: toml::Table = toml::from_str(
            &std::fs::read_to_string(root.join("cloud").join("codex").join("config.toml"))
                .unwrap(),
        )
        .unwrap();
        // same model, separate isolated files
        assert_eq!(local["model"].as_str(), cloud["model"].as_str());
    }

    #[test]
    fn known_names_parse() {
        assert_eq!("claude".parse::<Shagred>().unwrap(), Shagred::Claude);
        assert_eq!("codex".parse::<Shagred>().unwrap(), Shagred::Codex);
        assert_eq!("vibe".parse::<Shagred>().unwrap(), Shagred::Vibe);
    }

    #[test]
    fn unknown_shagred_is_rejected() {
        let err = "gemini".parse::<Shagred>().unwrap_err();
        assert!(err.contains("gemini"));
        assert!(err.contains("claude, codex, vibe"), "{err}");
    }
}
