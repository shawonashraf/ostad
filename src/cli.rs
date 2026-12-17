//! Command-line surface: clap definitions plus the `key=value` argument
//! parsing used by `ostad call` and `ostad list`.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "ostad",
    version,
    about = "Director CLI that launches coding-agent shagreds (claude, codex, vibe) with per-profile model configs",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Interactive wizard to create or update a shagred configuration
    Setup,
    /// Launch a shagred with the resolved profile configuration
    Call {
        /// Configuration selectors: shagred=<name> and optional profile=<name>
        #[arg(value_name = "KEY=VALUE")]
        pairs: Vec<String>,
        /// Arguments forwarded verbatim to the shagred binary (after `--`)
        #[arg(last = true, allow_hyphen_values = true)]
        extra: Vec<String>,
    },
    /// Make <profile> the default profile for future launches
    Default {
        /// Profile name to make default (e.g. default, local, cloud)
        profile: String,
    },
    /// List configured profiles, scopes, base URLs and models
    List {
        /// Optional selector: profile=<name>
        #[arg(value_name = "KEY=VALUE")]
        args: Vec<String>,
    },
}

/// Selectors parsed from `ostad call`'s KEY=VALUE arguments.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CallArgs {
    pub shagred: Option<String>,
    pub profile: Option<String>,
}

/// Parse `key=value` pairs for `ostad call`.
pub fn parse_call_pairs(pairs: &[String]) -> Result<CallArgs> {
    let mut out = CallArgs::default();
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .with_context(|| format!("expected KEY=VALUE, got '{pair}'"))?;
        let key = key.trim();
        let value = value.trim();
        if value.is_empty() {
            bail!("'{key}=' must not be empty");
        }
        match key {
            "shagred" => set_once(&mut out.shagred, value, "shagred")?,
            "profile" => set_once(&mut out.profile, value, "profile")?,
            other => bail!(
                "unknown argument '{other}=...'; expected shagred=<name> and/or profile=<name>"
            ),
        }
    }
    Ok(out)
}

fn set_once(slot: &mut Option<String>, value: &str, name: &str) -> Result<()> {
    if slot.is_some() {
        bail!("{name}= was specified more than once");
    }
    *slot = Some(value.to_string());
    Ok(())
}

/// Parse the optional `profile=<name>` selector for `ostad list`.
pub fn parse_list_args(args: &[String]) -> Result<Option<String>> {
    let mut profile: Option<String> = None;
    for arg in args {
        let (key, value) = arg
            .split_once('=')
            .with_context(|| format!("expected KEY=VALUE, got '{arg}'"))?;
        if key.trim() != "profile" {
            bail!("unknown argument '{key}=...'; `ostad list` only accepts profile=<name>");
        }
        let value = value.trim();
        if value.is_empty() {
            bail!("'profile=' must not be empty");
        }
        if profile.is_some() {
            bail!("profile= was specified more than once");
        }
        profile = Some(value.to_string());
    }
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    #[test]
    fn parses_shagred_and_profile() {
        let args = parse_call_pairs(&s(&["shagred=claude", "profile=local"])).unwrap();
        assert_eq!(args.shagred.as_deref(), Some("claude"));
        assert_eq!(args.profile.as_deref(), Some("local"));
    }

    #[test]
    fn shagred_only_is_allowed() {
        let args = parse_call_pairs(&s(&["shagred=codex"])).unwrap();
        assert_eq!(args.shagred.as_deref(), Some("codex"));
        assert_eq!(args.profile, None);
    }

    #[test]
    fn missing_shagred_is_reported_by_caller() {
        let args = parse_call_pairs(&s(&["profile=local"])).unwrap();
        assert_eq!(args.shagred, None);
    }

    #[test]
    fn unknown_keys_rejected() {
        assert!(parse_call_pairs(&s(&["shagred=claude", "model=x"])).is_err());
    }

    #[test]
    fn duplicates_rejected() {
        assert!(parse_call_pairs(&s(&["shagred=claude", "shagred=codex"])).is_err());
    }

    #[test]
    fn malformed_pairs_rejected() {
        assert!(parse_call_pairs(&s(&["shagred"])).is_err());
        assert!(parse_call_pairs(&s(&["shagred="])).is_err());
    }

    #[test]
    fn call_command_splits_args_at_double_dash() {
        let cli = Cli::try_parse_from([
            "ostad",
            "call",
            "shagred=claude",
            "profile=local",
            "--",
            "-p",
            "fix tests",
        ])
        .unwrap();
        match cli.command {
            Command::Call { pairs, extra } => {
                assert_eq!(pairs, s(&["shagred=claude", "profile=local"]));
                assert_eq!(extra, s(&["-p", "fix tests"]));
            }
            other => panic!("expected call command, got {other:?}"),
        }
    }

    #[test]
    fn call_command_without_double_dash() {
        let cli = Cli::try_parse_from(["ostad", "call", "shagred=claude"]).unwrap();
        match cli.command {
            Command::Call { pairs, extra } => {
                assert_eq!(pairs, s(&["shagred=claude"]));
                assert!(extra.is_empty());
            }
            other => panic!("expected call command, got {other:?}"),
        }
    }

    #[test]
    fn default_command_takes_profile() {
        let cli = Cli::try_parse_from(["ostad", "default", "local"]).unwrap();
        match cli.command {
            Command::Default { profile } => assert_eq!(profile, "local"),
            other => panic!("expected default command, got {other:?}"),
        }
    }

    #[test]
    fn list_command_accepts_optional_profile() {
        let cli = Cli::try_parse_from(["ostad", "list", "profile=local"]).unwrap();
        match cli.command {
            Command::List { args } => {
                let profile = parse_list_args(&args).unwrap();
                assert_eq!(profile.as_deref(), Some("local"));
            }
            other => panic!("expected list command, got {other:?}"),
        }
    }

    #[test]
    fn verify_cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}