//! TOML provider store: all persistent state lives in one readable,
//! hand-editable file at `<config dir>/ostad/config.toml` (mode 0600),
//! written atomically through a temp file plus rename.

use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// One launch target: a name, an OpenAI-compatible base URL, and the key
/// used to reach it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    pub api_key: String,
}

impl Provider {
    /// Build a provider from user input. Trims all fields; the name must be
    /// non-empty, contain no `/`, and not be `.` or `..`, because it becomes
    /// a runtime directory name and the CLI argument for `ostad remove <name>`.
    pub fn new(name: &str, base_url: &str, api_key: &str) -> Result<Self, String> {
        let name = name.trim();
        let base_url = base_url.trim();
        let api_key = api_key.trim();
        validate_name(name)?;
        if base_url.is_empty() {
            return Err("base URL must not be empty".to_string());
        }
        if api_key.is_empty() {
            return Err("API key must not be empty".to_string());
        }
        Ok(Self {
            name: name.to_string(),
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
        })
    }
}

/// Name rules for providers: the name becomes a runtime directory name and
/// the CLI argument for `ostad remove <name>`, so it must be non-empty,
/// trimmed, contain no `/`, and not be `.` or `..`. `Provider::new` trims
/// user input before calling this; `load_at` passes the stored string
/// unchanged, so a hand-edited padded name is rejected rather than becoming
/// a provider the CLI can never address.
fn validate_name(name: &str) -> Result<(), String> {
    if name != name.trim() {
        return Err(format!(
            "provider name '{name}' must not have leading or trailing whitespace"
        ));
    }
    if name.is_empty() {
        return Err(format!("provider name '{name}' must not be empty"));
    }
    if name.contains('/') {
        return Err(format!("provider name '{name}' must not contain '/'"));
    }
    if name == "." || name == ".." {
        return Err(format!("provider name '{name}' must not be '.' or '..'"));
    }
    Ok(())
}

/// Re-check a provider read from disk against the invariants `Provider::new`
/// guarantees for CLI input. A hand-edited file that breaks them could store
/// an empty key or a URL with stray whitespace that no launch could use.
fn validate_stored_provider(provider: &Provider) -> Result<(), String> {
    validate_name(&provider.name)?;
    for (field, value) in [
        ("base_url", provider.base_url.as_str()),
        ("api_key", provider.api_key.as_str()),
    ] {
        if value.trim().is_empty() {
            return Err(format!("provider '{}' has an empty {field}", provider.name));
        }
        if value != value.trim() {
            return Err(format!(
                "provider '{}' has a {field} with leading or trailing whitespace",
                provider.name
            ));
        }
    }
    Ok(())
}

/// Every stored provider, serialized as a `[[provider]]` array of tables.
/// Unknown top-level keys are rejected so a hand-edit typo (for example a
/// plural `[[providers]]` table) cannot load as an empty config and then
/// silently overwrite the file on the next save.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(rename = "provider", default)]
    pub providers: Vec<Provider>,
}

impl Config {
    /// Insert `p`, replacing any provider with the same name in place.
    pub fn upsert(&mut self, p: Provider) {
        match self.providers.iter_mut().find(|e| e.name == p.name) {
            Some(slot) => *slot = p,
            None => self.providers.push(p),
        }
    }

    /// The provider with this exact name, if any. The CLI reaches providers
    /// by iteration; `get` exists for the wizard's edit-flow tests.
    #[allow(dead_code)]
    pub fn get(&self, name: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.name == name)
    }

    /// Drop the provider with this exact name; false when there is none.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.providers.len();
        self.providers.retain(|p| p.name != name);
        self.providers.len() != before
    }
}

/// Root ostad directory: `$XDG_CONFIG_HOME/ostad` (`~/.config/ostad` by
/// default), holding `config.toml` and the per-provider `runtime` tree.
fn ostad_dir() -> Result<PathBuf> {
    let base = dirs::config_dir().context("could not determine the system config directory")?;
    Ok(base.join("ostad"))
}

/// Path to the provider store file.
pub fn config_path() -> Result<PathBuf> {
    Ok(ostad_dir()?.join("config.toml"))
}

/// Root for per-provider ephemeral runtime files (codex/vibe config.toml).
pub fn runtime_root() -> Result<PathBuf> {
    Ok(ostad_dir()?.join("runtime"))
}

/// Load the config from the default path.
pub fn load() -> Result<Config> {
    load_at(&config_path()?)
}

/// Load the config from `path`. A missing file loads as the default (empty)
/// config; malformed TOML, unknown top-level keys, invalid provider names or
/// fields, and duplicate provider names are errors that name the path.
pub fn load_at(path: &Path) -> Result<Config> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Config::default());
        }
        Err(err) => {
            return Err(err).context(format!("could not read {}", path.display()));
        }
    };
    let cfg: Config = toml::from_str(&text)
        .with_context(|| format!("could not parse {}", path.display()))?;
    let mut seen = HashSet::new();
    for provider in &cfg.providers {
        if let Err(err) = validate_stored_provider(provider) {
            bail!("invalid provider in {}: {err}", path.display());
        }
        if !seen.insert(provider.name.as_str()) {
            bail!(
                "duplicate provider name '{}' in {}",
                provider.name,
                path.display()
            );
        }
    }
    Ok(cfg)
}

/// Save the config to the default path.
pub fn save(cfg: &Config) -> Result<()> {
    save_at(&config_path()?, cfg)
}

/// Write `cfg` to `path` atomically: serialize, write a `.tmp` sibling with
/// mode 0600, then rename into place. The temp file is removed on any
/// failure, and the parent directory is created if needed.
pub fn save_at(path: &Path, cfg: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    let text = toml::to_string_pretty(cfg).context("could not serialize the config")?;
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("could not create {}", tmp.display()))?;
        // `mode` is masked by the umask and ignored when the temp file
        // already exists, so tighten the mode on the open handle before any
        // key material is written.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("could not set permissions on {}", tmp.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("could not write {}", tmp.display()))?;
        drop(file);
        std::fs::rename(&tmp, path)
            .with_context(|| format!("could not move {} into place", tmp.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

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
    fn unknown_top_level_keys_are_rejected() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        // A hand-edited `[[providers]]` (plural) must be an error, not a
        // silent empty config that the next save would overwrite.
        std::fs::write(&path, "[[providers]]\nname = \"a\"\nbase_url = \"u\"\napi_key = \"k\"\n").unwrap();
        let err = format!("{:#}", load_at(&path).unwrap_err());
        assert!(err.contains("unknown field"), "{err}");
        assert!(err.contains("providers"), "{err}");
        // The singular `[[provider]]` spelling is the on-disk format.
        std::fs::write(&path, "[[provider]]\nname = \"a\"\nbase_url = \"u\"\napi_key = \"k\"\n").unwrap();
        assert_eq!(load_at(&path).unwrap().providers.len(), 1);
    }

    #[test]
    fn hand_edited_bad_provider_names_are_rejected() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        for bad in ["../../evil", "work/laptop", ".", "..", "   ", " padded", "padded "] {
            std::fs::write(&path, format!(
                "[[provider]]\nname = \"{bad}\"\nbase_url = \"u\"\napi_key = \"k\"\n"
            )).unwrap();
            let err = format!("{:#}", load_at(&path).unwrap_err());
            assert!(err.contains(&path.display().to_string()), "{err}");
            assert!(err.contains(bad), "{err}");
        }
        std::fs::write(&path, "[[provider]]\nname = \"ok\"\nbase_url = \"u\"\napi_key = \"k\"\n").unwrap();
        assert_eq!(load_at(&path).unwrap().providers.len(), 1);
    }

    #[test]
    fn hand_edited_empty_or_padded_fields_are_rejected() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        let cases = [
            ("base_url = \"\"", "empty base_url"),
            ("base_url = \"   \"", "empty base_url"),
            ("api_key = \"\"", "empty api_key"),
            ("base_url = \" http://h\"", "base_url with leading or trailing whitespace"),
            ("api_key = \"k \"", "api_key with leading or trailing whitespace"),
        ];
        for (field, needle) in cases {
            let other = if field.starts_with("base_url") {
                "api_key = \"k\""
            } else {
                "base_url = \"u\""
            };
            std::fs::write(&path, format!("[[provider]]\nname = \"ok\"\n{field}\n{other}\n")).unwrap();
            let err = format!("{:#}", load_at(&path).unwrap_err());
            assert!(err.contains(&path.display().to_string()), "{err}");
            assert!(err.contains(needle), "{err}");
        }
        std::fs::write(&path, "[[provider]]\nname = \"ok\"\nbase_url = \"u\"\napi_key = \"k\"\n").unwrap();
        assert_eq!(load_at(&path).unwrap().providers.len(), 1);
    }

    #[test]
    fn serialized_format_pins_the_on_disk_wire_format() {
        let cfg = tmp_cfg(&[("litellm", "http://h:2023/litellm/v1", "sk-1")]);
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert!(text.contains("[[provider]]"), "{text}");
        assert!(text.contains("name = \"litellm\""), "{text}");
        assert!(text.contains("base_url = \"http://h:2023/litellm/v1\""), "{text}");
        assert!(text.contains("api_key = \"sk-1\""), "{text}");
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
