//! Command-line surface: the clap definitions for `ostad setup`,
//! `ostad call`, `ostad list`, and `ostad remove`.

use clap::{Parser, Subcommand};

use crate::shagred::Shagred;

#[derive(Parser)]
#[command(
    name = "ostad",
    version,
    about = "Director CLI that launches coding-agent shagreds (claude, codex, vibe) with provider-based model configurations",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Interactive wizard to create or update a provider configuration
    Setup,
    /// Launch a shagred: pick a provider and model, then forward arguments after `--`
    Call {
        /// Shagred to launch, as shagred=<name>: claude, codex, or vibe
        #[arg(value_name = "shagred=<name>", value_parser = parse_shagred)]
        shagred: Shagred,
        /// Arguments forwarded verbatim to the shagred binary (after `--`)
        #[arg(last = true, allow_hyphen_values = true)]
        extra: Vec<String>,
    },
    /// List configured providers with their base URLs and API keys
    List,
    /// Remove a provider configuration
    Remove {
        /// Provider name to remove (see `ostad list`)
        name: String,
    },
}

/// Parse the `shagred=<name>` argument form into a [`Shagred`].
fn parse_shagred(raw: &str) -> Result<Shagred, String> {
    let name = raw.strip_prefix("shagred=").ok_or_else(|| {
        format!("expected shagred=<name> ({}), got '{raw}'", Shagred::known())
    })?;
    name.parse::<Shagred>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn call_takes_shagred_pair_and_extra_args() {
        let cli =
            Cli::try_parse_from(["ostad", "call", "shagred=claude", "--", "-p", "fix tests"]).unwrap();
        match cli.command {
            Command::Call { shagred, extra } => {
                assert_eq!(shagred, Shagred::Claude);
                assert_eq!(extra, vec!["-p".to_string(), "fix tests".to_string()]);
            }
            other => panic!("expected call command, got {other:?}"),
        }
    }

    #[test]
    fn call_without_double_dash() {
        let cli = Cli::try_parse_from(["ostad", "call", "shagred=codex"]).unwrap();
        match cli.command {
            Command::Call { shagred, extra } => {
                assert_eq!(shagred, Shagred::Codex);
                assert!(extra.is_empty());
            }
            other => panic!("expected call command, got {other:?}"),
        }
    }

    #[test]
    fn call_requires_a_shagred() {
        assert!(Cli::try_parse_from(["ostad", "call"]).is_err());
    }

    #[test]
    fn call_requires_the_shagred_prefix() {
        // A bare name without the `shagred=` prefix is rejected.
        assert!(Cli::try_parse_from(["ostad", "call", "claude"]).is_err());
    }

    #[test]
    fn call_rejects_unknown_shagreds() {
        assert!(Cli::try_parse_from(["ostad", "call", "shagred=gemini"]).is_err());
    }

    #[test]
    fn parse_shagred_messages() {
        assert_eq!(parse_shagred("shagred=claude").unwrap(), Shagred::Claude);
        assert_eq!(parse_shagred("shagred=vibe").unwrap(), Shagred::Vibe);
        let err = parse_shagred("claude").unwrap_err();
        assert!(err.contains("expected shagred=<name>"), "{err}");
        assert!(err.contains("claude, codex, vibe"), "{err}");
        let err = parse_shagred("shagred=gemini").unwrap_err();
        assert!(err.contains("gemini"), "{err}");
        assert!(err.contains("claude, codex, vibe"), "{err}");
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
        // "default" is no longer a command.
        assert!(Cli::try_parse_from(["ostad", "default", "local"]).is_err());
    }

    #[test]
    fn verify_cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}