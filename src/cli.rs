//! Command-line surface: the clap definitions for `ostad setup`,
//! `ostad call`, `ostad list`, and `ostad remove`.

use clap::{Parser, Subcommand};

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
        /// Shagred to launch (claude, codex, or vibe)
        agent: String,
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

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

    #[test]
    fn verify_cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}